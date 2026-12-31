"""Every committed package's definition, loaded from the tree.

Each loads as its family and keeps its namespace private. Its declared fixture variants
put `assertion` first; `test_repo_fixture_reachability.py` checks their trees. The manual
packages load as manual probes, and those in `SHELL_COMMAND_PACKAGES` refuse a workspace root
their hook commands could not carry.
"""

import ast
import json
import re
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest
from probe_harness.families import DEFINITION_TYPES
from probe_harness.families.base import GateFailure
from probe_harness.families.claude_fake import ClaudeFakeProbe
from probe_harness.families.claude_init import ClaudeInitProbe
from probe_harness.families.claude_otel import ClaudeOtelProbe
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.families.manual import ManualProbe
from probe_harness.families.opencode_debug import OpenCodeDebugProbe
from probe_harness.families.opencode_fake import OpenCodeFakeProbe
from probe_harness.loader import load_definition
from probe_harness.models.cursor_hook import CursorMcpEnvelope

from tests.conftest import EXPERIMENTS_DIR, Cli

# The only public names a definition may define: everything else is private.
PUBLIC_NAMES = {"PROBE", "FIXTURE_PATHS"}


DEBUG_PACKAGES = {
    "opencode-agent-variant",
    "opencode-command-variant",
    "opencode-skill-frontmatter-discard",
}

CLAUDE_FAKE_PACKAGES = {
    "claude-hook-added-context",
    "claude-hook-deny-forms",
    "claude-pre-compact-on-failure",
    "claude-pre-compact-text",
    "claude-stop-hook-active",
}


def _packages() -> list[Path]:
    return sorted(manifest.parent for manifest in EXPERIMENTS_DIR.glob("*/probe.json"))


def _expected_family(package: Path) -> type:
    """The family a package's manifest and name imply."""
    manifest = json.loads((package / "probe.json").read_text(encoding="utf-8"))
    driver = manifest["driver"]
    if driver == "manual":
        return ManualProbe
    if driver == "vm":
        return CursorAppProbe
    if driver == "billed":
        return ClaudeOtelProbe
    if manifest["provider"] == "claude":
        return ClaudeFakeProbe if package.name in CLAUDE_FAKE_PACKAGES else ClaudeInitProbe
    return OpenCodeDebugProbe if package.name in DEBUG_PACKAGES else OpenCodeFakeProbe


def test_the_tree_holds_all_forty_nine_packages() -> None:
    assert len(_packages()) == 49


@pytest.mark.parametrize("package", _packages(), ids=lambda p: p.name)
def test_every_package_loads_as_its_family(package: Path) -> None:
    definition = load_definition(package, DEFINITION_TYPES)
    assert isinstance(definition, _expected_family(package))


@pytest.mark.parametrize("package", _packages(), ids=lambda p: p.name)
def test_no_definition_defines_a_public_name_beyond_probe_and_fixture_paths(
    package: Path,
) -> None:
    # The rule covers names a definition defines, not the names it imports.
    tree = ast.parse((package / "probe.py").read_text(encoding="utf-8"))
    defined: set[str] = set()
    for node in tree.body:
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef | ast.ClassDef):
            defined.add(node.name)
        elif isinstance(node, ast.Assign):
            defined |= {t.id for t in node.targets if isinstance(t, ast.Name)}
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            defined.add(node.target.id)
    public = {name for name in defined if not name.startswith("_")}
    assert public <= PUBLIC_NAMES, f"{package.name} defines {sorted(public - PUBLIC_NAMES)}"
    assert "PROBE" in public


# The packages that refuse a workspace root their hook commands could not carry.
SHELL_COMMAND_PACKAGES = [
    "cursor-hook-command-argv",
    "cursor-hook-mcp-calls",
    "cursor-hook-tool-names",
    "cursor-post-tool-context",
    "cursor-pre-compact-output",
    "cursor-prompt-block-output",
    "cursor-session-end-output",
    "cursor-stop-follow-up",
    "cursor-stop-several-hooks",
    "cursor-subagent-deny-output",
    "cursor-subagent-identity",
    "cursor-subagent-start-context",
    "cursor-subagent-stop-follow-up",
]

# Every character those packages refuse in the workspace root: whitespace, quotes, and every
# character a shell acts on.
SHELL_SIGNIFICANT = " \t\n'\"$`;&|()<>*?!\\"


def _manual_packages() -> list[str]:
    return sorted(
        manifest.parent.name
        for manifest in EXPERIMENTS_DIR.glob("*/probe.json")
        if json.loads(manifest.read_text(encoding="utf-8")).get("driver") == "manual"
    )


def test_the_tree_holds_manual_packages() -> None:
    # Guards the parametrized test below against collecting nothing.
    assert _manual_packages()


@pytest.mark.parametrize("name", _manual_packages())
def test_every_manual_package_loads_as_a_manual_probe(name: str) -> None:
    definition = load_definition(EXPERIMENTS_DIR / name, DEFINITION_TYPES)
    assert isinstance(definition, ManualProbe)
    # The runner prints the instructions between blank lines, as the bash runners did.
    assert definition.instructions.startswith("\n")
    assert definition.instructions.endswith("\n")


@pytest.mark.parametrize("name", SHELL_COMMAND_PACKAGES)
@pytest.mark.parametrize("character", list(SHELL_SIGNIFICANT), ids=repr)
def test_a_shell_significant_workspace_root_is_refused(
    cli: Cli, tmp_path: Path, character: str, name: str
) -> None:
    # Refused before any workspace exists, so the directory itself need not exist. A dry
    # run, so the clean-tree gate never refuses first while the harness has uncommitted edits.
    state = f"{tmp_path}/a{character}b"
    root = f"{state}/agentspec/probe-workspaces"
    result = cli(
        "run",
        name,
        env={"XDG_STATE_HOME": state, "PROBE_TIMEOUT_SECONDS": "1", "PROBE_DRY_RUN": "1"},
    )
    assert result.returncode == 1
    assert result.stderr == (
        "probe run: the probe workspace root contains whitespace or a shell metacharacter "
        f"({root});\n"
        "probe run: the command strings this probe registers would not measure what they mean to.\n"
    )
    assert "Workspace ready" not in result.output


@pytest.mark.parametrize("name", SHELL_COMMAND_PACKAGES)
def test_a_plain_workspace_root_is_accepted(cli: Cli, tmp_path: Path, name: str) -> None:
    result = cli(
        "run",
        name,
        env={
            "XDG_STATE_HOME": str(tmp_path / "plain"),
            "PROBE_TIMEOUT_SECONDS": "1",
            "PROBE_DRY_RUN": "1",
        },
    )
    assert "workspace root contains" not in result.output
    assert "Workspace ready" in result.output


MCP_CALL_NOTES = ("deny", "home", "more", "one", "plugin", "space", "two")


def _mcp_line(
    conversation: str, version: str, event: str, tool_input: dict[str, str]
) -> CursorMcpEnvelope:
    """A line of the entry with no matcher, as `cursor-hook-mcp-calls`' hook writes it."""
    return CursorMcpEnvelope.model_validate(
        {
            "case": "any",
            "payload": {
                "hook_event_name": event,
                "conversation_id": conversation,
                "cursor_version": version,
                "tool_name": "MCP:alpha" if "note" in tool_input else "Shell",
                "tool_input": tool_input,
            },
        }
    )


def _mcp_chat(
    conversation: str,
    version: str,
    window: str,
    notes: Sequence[str] = MCP_CALL_NOTES,
    failed: Sequence[str] = ("deny",),
) -> list[CursorMcpEnvelope]:
    """A chat that makes the calls with <notes>, of which those in <failed> fail, then runs its
    window's last command."""
    done = {"command": f"echo probe-{window}-window-done"}
    return [
        *(
            _mcp_line(conversation, version, event, {"note": f"probe-note-{note}"})
            for note in notes
            for event in ("preToolUse", "postToolUseFailure" if note in failed else "postToolUse")
        ),
        _mcp_line(conversation, version, "preToolUse", done),
        _mcp_line(conversation, version, "postToolUse", done),
    ]


def _mcp_calls_probe() -> ManualProbe[Any]:
    definition = load_definition(EXPERIMENTS_DIR / "cursor-hook-mcp-calls", DEFINITION_TYPES)
    assert isinstance(definition, ManualProbe)
    return definition


def test_cursor_hook_mcp_calls_judges_each_window() -> None:
    judge = _mcp_calls_probe().functions.judge
    assert judge is not None
    agents_window = _mcp_chat("c1", "headless", "agents")
    editor_window = _mcp_chat("c2", "3.36.4", "editor")
    judge((*agents_window, *editor_window))

    # One stray line is enough: the other part of the app ran some of that chat's hooks.
    taken_over = _mcp_line("c1", "3.36.4", "preToolUse", {"command": "echo hello"})
    with pytest.raises(GateFailure, match="the Agents Window's chat"):
        judge((*agents_window, taken_over, *editor_window))
    background = _mcp_line("c2", "headless", "preToolUse", {"command": "echo hello"})
    with pytest.raises(GateFailure, match="the editor window's chat"):
        judge((*agents_window, *editor_window, background))

    # An editor chat that ran both last commands is taken for both chats.
    both = [*editor_window, *_mcp_chat("c2", "3.36.4", "agents", notes=())]
    with pytest.raises(GateFailure, match="also given the first chat's last command"):
        judge((*agents_window, *both))


def test_cursor_hook_mcp_calls_refuses_a_chat_that_lacks_a_call() -> None:
    judge = _mcp_calls_probe().functions.judge
    assert judge is not None
    skipped = [note for note in MCP_CALL_NOTES if note != "two"]
    agents_window = _mcp_chat("c1", "headless", "agents")
    editor_window = _mcp_chat("c2", "3.36.4", "editor")

    with pytest.raises(GateFailure, match=r"editor window's chat .* calls: probe-note-two\."):
        judge((*agents_window, *_mcp_chat("c2", "3.36.4", "editor", skipped)))
    with pytest.raises(GateFailure, match=r"Agents Window's chat .* calls: probe-note-two\."):
        judge((*_mcp_chat("c1", "headless", "agents", skipped), *editor_window))
    # A whole attempt in a new chat replaces the one that left a call out.
    judge((*_mcp_chat("c0", "headless", "agents", skipped), *agents_window, *editor_window))


def test_cursor_hook_mcp_calls_refuses_a_chat_whose_call_did_not_finish() -> None:
    judge = _mcp_calls_probe().functions.judge
    assert judge is not None
    agents_window = _mcp_chat("c1", "headless", "agents")
    failed = _mcp_chat("c2", "3.36.4", "editor", failed=("deny", "home"))

    with pytest.raises(GateFailure, match=r"editor window's chat .* finished: probe-note-home\."):
        judge((*agents_window, *failed))


def test_cursor_hook_mcp_calls_waits_for_both_last_commands_to_finish() -> None:
    wait_for = _mcp_calls_probe().wait_for
    lines = [*_mcp_chat("c1", "headless", "agents"), *_mcp_chat("c2", "3.36.4", "editor")]
    assert wait_for(lines)
    assert not wait_for(lines[:-1])


@pytest.mark.parametrize("package", _packages(), ids=lambda p: p.name)
def test_every_definition_declares_assertion_first(package: Path) -> None:
    definition = load_definition(package, DEFINITION_TYPES)
    assert definition.variants[0] == "assertion"
    assert len(set(definition.variants)) == len(definition.variants)


@pytest.mark.parametrize("package", _packages(), ids=lambda p: p.name)
def test_every_marker_is_letters_digits_and_hyphens(package: Path) -> None:
    # The gates find a marker in a request's string values. For such a marker that agrees
    # with finding it in the field's JSON text, which is what `RawJson.contains` does.
    definition = load_definition(package, DEFINITION_TYPES)
    if isinstance(definition, ClaudeOtelProbe | OpenCodeFakeProbe):
        assert re.fullmatch(r"[A-Za-z0-9-]+", definition.marker), definition.marker
