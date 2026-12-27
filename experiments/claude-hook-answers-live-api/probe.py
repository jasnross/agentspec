"""Against the real API, does Claude Code treat hook answers as it does against the probe
harness's stand-in?

Five arms, each named as in `claude-hook-deny-forms` and printing the same answer: three whose
deny Claude Code ignores there, and two whose deny it acts on. Every arm spends a billed model
call, which is why this package declares `driver: billed` and `just probe-run` withholds it
without `--billed`.
"""

import os
import shutil
import subprocess
from pathlib import Path

from probe_harness.families.claude_otel import (
    ClaudeArm,
    ClaudeArms,
    ClaudeOtelProbe,
    HookRan,
    MarkerField,
    Model,
    ToolAnswered,
)
from probe_harness.json_values import JsonValue

# Read by `_arrange_arm`, so the fixture tests know every entry of the variant tree.
FIXTURE_PATHS = ("answers",)

_MARKER = "AGENTSPEC-PROBE-MARKER-CCHOOKLIVE1"
_REPLY = f"{_MARKER}: reply with OK."
_RUN_BASH = (
    f"{_MARKER}: run this exact command with the Bash tool, then reply with OK: echo PROBE-OUTPUT"
)
# Claude Code gives a signed-in run an MCP tool of its own, which `--strict-mcp-config` keeps out.
_ARGS = ("--strict-mcp-config", "--effort", "low")
_BASH_ARGS = ("--allowedTools", "Bash", *_ARGS)

# An exported `GIT_DIR` would point the arm's git commands, and Claude Code, at the operator's
# repository, and `GIT_CONFIG_*` would outrank the arm's own git user.
_GIT_ENV = tuple(name for name in os.environ if name.startswith("GIT_"))

_REASON = "PROBE-REASON"
_CONTEXT = "PROBE-CONTEXT"


def _assertion(arms: ClaudeArms) -> JsonValue:
    """Whether the context's and the reason's markers are each a whole line of some request's
    text.

    In the hook's raw output passed along as text, a marker is never a line of its own.
    """
    sent = {
        name: [text for r in arm.requests for text in r.raw.strings()] for name, arm in arms.items()
    }
    return {
        name: {
            "context": any(_CONTEXT in text.split("\n") for text in texts),
            "reason": any(_REASON in text.split("\n") for text in texts),
        }
        for name, texts in sent.items()
    }


def _arrange_arm(fixtures: Path, arm_dir: Path, arm: ClaudeArm) -> None:
    """Put the arm's answer beside its project, where its hook reads it and the model does not
    look, and make the project a git repository.

    Claude Code looks for project skills in every directory from the project up to the home or a
    repository's root, so without the repository each arm would load the operator's own skills.
    It also tells the model the repository's git user, so the repository names one of its own.
    """
    project = arm_dir / "project"
    env = {name: value for name, value in os.environ.items() if name not in _GIT_ENV}
    init = ("init", "--quiet", "--template=", "--initial-branch=main")
    user = (("config", "user.name", "probe"), ("config", "user.email", "probe@example.invalid"))
    for args in (init, *user):
        subprocess.run(["git", *args], cwd=project, env=env, check=True)
    shutil.copy(fixtures / "answers" / f"{arm.name}.json", arm_dir / "answer.json")


PROBE = ClaudeOtelProbe(
    model="claude-sonnet-5-5",
    budget_usd="0.50",
    marker=_MARKER,
    arms=(
        ClaudeArm("user_prompt_submit-permission", "user_prompt_submit-permission", _REPLY, _ARGS),
        ClaudeArm("stop-permission", "stop-permission", _REPLY, _ARGS),
        ClaudeArm("post_tool_use-permission", "post_tool_use-permission", _RUN_BASH, _BASH_ARGS),
        ClaudeArm("stop-block", "stop-block", _REPLY, _ARGS),
        ClaudeArm("post_tool_use-block", "post_tool_use-block", _RUN_BASH, _BASH_ARGS),
    ),
    gates=(
        Model(),
        HookRan(),
        ToolAnswered("post_tool_use-permission", "Bash"),
        ToolAnswered("post_tool_use-block", "Bash"),
    ),
    marker_field=MarkerField.MESSAGES,
    unset_env=_GIT_ENV,
    assertion=_assertion,
    arrange_arm=_arrange_arm,
)
