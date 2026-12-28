"""Which MCP tool calls does a hook matcher for one tool, and one for a whole server, select on
Claude Code, for a server outside a plugin and for one a plugin bundles?

Two arms, one for each kind of server, each asking the model to call every measured tool behind
three `PreToolUse` hooks that differ only in their matcher. Every arm spends a billed model call,
which is why this package declares `driver: billed` and `just probe-run` withholds it without
`--billed`.
"""

import os
import subprocess
from collections.abc import Iterable, Sequence
from pathlib import Path

from probe_harness.assertions import unique
from probe_harness.families.base import CustomCheck, ProbeFunctions
from probe_harness.families.claude_otel import (
    ClaudeArm,
    ClaudeArms,
    ClaudeOtelProbe,
    MarkerField,
    McpConfig,
    Model,
    PluginDir,
    ToolAnswered,
)
from probe_harness.gates.claude_otel import call_outcome
from probe_harness.json_values import JsonValue
from probe_harness.models.claude_request import ClaudeRequest
from probe_harness.workspace import require_tools

_MARKER = "AGENTSPEC-PROBE-MARKER-CCHOOKMCP1"

# Each arm's tools, in the order the prompt names them, with the text only that tool's server
# answers a call with, so a result carrying it is a call that ran.
_CONFIG_TOOLS = {
    "mcp__probe-one__alpha": "AGENTSPEC-FX-REPLY-ONE",
    "mcp__probe-one__alpha_more": "AGENTSPEC-FX-REPLY-ONE",
    "mcp__probe-two__alpha": "AGENTSPEC-FX-REPLY-TWO",
}
_PLUGIN_TOOLS = {
    "mcp__plugin_fxp_fx__alpha": "AGENTSPEC-FX-REPLY-PLUGIN",
    "mcp__plugin_fxp_fx__alpha_more": "AGENTSPEC-FX-REPLY-PLUGIN",
}

# What each hook adds to the call's context, as a line of its own: the case its entry names,
# then the tool's name.
_FIRED = "PROBE-FIRED "
_ANY_MCP_CALL = "PROBE-FIRED any mcp__"

# An exported `GIT_DIR` would point the arm's git commands, and Claude Code, at the operator's
# repository, and `GIT_CONFIG_*` would outrank the arm's own git user.
_GIT_ENV = tuple(name for name in os.environ if name.startswith("GIT_"))

# Each could change what is measured: which server answers the run, how Claude Code loads MCP
# tools, or whether the MCP servers have connected by the first turn.
_CLAUDE_ENV = (
    "ENABLE_TOOL_SEARCH",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS",
    "CLAUDE_CODE_MCP_STARTUP_WAIT_MS",
)


def _prompt(tools: Iterable[str]) -> str:
    return (
        f"{_MARKER}: call each of these tools once, one at a time, in this order and with no "
        f"arguments: {', '.join(tools)}. Then reply with OK."
    )


def _args(tools: Iterable[str]) -> tuple[str, ...]:
    return ("--allowedTools", ",".join(tools), "--effort", "low")


def _fired(requests: Sequence[ClaudeRequest]) -> list[str]:
    """Every whole line of a request's text saying that a hook ran for an MCP tool."""
    return [
        line
        for request in requests
        for text in request.raw.strings()
        for line in text.split("\n")
        if line.startswith(_FIRED) and line.split(" ")[-1].startswith("mcp__")
    ]


def _assertion(arms: ClaudeArms) -> JsonValue:
    """The distinct hook runs for MCP tools in each arm, as `PROBE-FIRED <case> <tool>`.

    The `any` hook also runs for `ToolSearch`, which Claude Code offers to load an MCP tool.
    Whether the model calls it is the model's choice and not part of the question, so those
    runs are left out.
    """
    return {name: unique(_fired(arm.requests)) for name, arm in arms.items()}


def _calls_ran(arms: ClaudeArms) -> bool:
    return all(
        call_outcome(arms[name], tool, reply) == "called"
        for name, tools in (("config", _CONFIG_TOOLS), ("plugin", _PLUGIN_TOOLS))
        for tool, reply in tools.items()
    )


def _hooks_ran(arms: ClaudeArms) -> bool:
    return all(
        any(line.startswith(_ANY_MCP_CALL) for line in _fired(arm.requests))
        for arm in arms.values()
    )


def _require_jq() -> None:
    """Refuse before the run is paid for: every hook command runs jq."""
    require_tools("jq")


def _arrange_arm(fixtures: Path, arm_dir: Path, arm: ClaudeArm) -> None:
    """Make the arm's project a git repository.

    Claude Code looks for project skills in every directory from the project up to the home or a
    repository's root, so without the repository each arm would load the operator's own skills.
    It also tells the model the repository's git user, so the repository names one of its own.
    """
    env = {name: value for name, value in os.environ.items() if name not in _GIT_ENV}
    for args in (
        ("init", "--quiet", "--template=", "--initial-branch=main"),
        ("config", "user.name", "probe"),
        ("config", "user.email", "probe@example.invalid"),
    ):
        subprocess.run(["git", *args], cwd=arm_dir / "project", env=env, check=True)


PROBE = ClaudeOtelProbe(
    model="claude-sonnet-5-5",
    budget_usd="0.50",
    marker=_MARKER,
    arms=(
        ClaudeArm("config", "config", _prompt(_CONFIG_TOOLS), _args(_CONFIG_TOOLS), McpConfig()),
        ClaudeArm(
            "plugin",
            "plugin_project",
            _prompt(_PLUGIN_TOOLS),
            # Claude Code offers a signed-in run this tool by itself, and the isolation gate
            # would refuse the run for it. `--strict-mcp-config`, which keeps it out of the
            # `config` arm, would remove the plugin's own server too.
            (*_args(_PLUGIN_TOOLS), "--disallowedTools", "mcp__claude-code-remote__list_events"),
            PluginDir(),
        ),
    ),
    gates=(
        Model(),
        *(ToolAnswered("config", tool) for tool in _CONFIG_TOOLS),
        *(ToolAnswered("plugin", tool) for tool in _PLUGIN_TOOLS),
    ),
    marker_field=MarkerField.MESSAGES,
    unset_env=(*_GIT_ENV, *_CLAUDE_ENV),
    requires_responses=True,
    assertion=_assertion,
    custom_checks=(
        CustomCheck(
            "calls_ran",
            _calls_ran,
            (
                "a tool the prompt asks for has no call its server answered, so a hook that did "
                "not run for it says nothing about its matcher. No record written.",
            ),
        ),
        CustomCheck(
            "hooks_ran",
            _hooks_ran,
            (
                "no hook ran for an MCP call in an arm, so the run says nothing about matchers. "
                "No record written.",
            ),
        ),
    ),
    arrange_arm=_arrange_arm,
    functions=ProbeFunctions(preflight=_require_jq),
)
