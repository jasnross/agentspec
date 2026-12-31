"""Under which tool and server names do MCP calls reach Cursor's three tool-event hooks, and
which of them do a matcher for one tool and a matcher for every MCP tool select?

Each call is identified by the `note` argument the prompts dictate, never by its tool or server
name, so a name nobody expected is recorded as an answer. Every event has one hook entry with no
matcher and one for each matcher, and each entry names itself in the capture.

One chat runs in the Agents Window and one in an editor window, because a different part of the
app runs the hooks of each. The judge refuses a capture whose chats do not show both, and one
in which a measured call left no trace or did not finish.

Machine-judged: a person drives Cursor, but no person interprets the result.
"""

import textwrap
from collections.abc import Iterable, Sequence

from probe_harness.capture import CaptureLine, Unparsed
from probe_harness.families.base import GateFailure, ProbeFunctions
from probe_harness.families.manual import ManualProbe, refuse_shell_significant_root
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import (
    CursorMcpEnvelope,
    CursorMcpPayload,
    cursor_version,
)
from pydantic import MISSING

# The case of the entries registered with no matcher.
_ANY = "any"

# The version the app's background process sends. It runs the hooks of a chat in the Agents
# Window while the folder is open in no editor window.
_HEADLESS = "headless"

# Each text the prompts dictate is a literal of its own, because the accounting check vouches
# for a string of a sample only when it equals a whole literal here.
#
# No expression counts the first call. The app asks about each hook command the first time it
# would run one, so this call gets all three approved before a measured call depends on them.
_NOTE_APPROVE = "probe-note-approve"
_NOTE_ONE = "probe-note-one"
_NOTE_TWO = "probe-note-two"
_NOTE_MORE = "probe-note-more"
_NOTE_SPACE = "probe-note-space"
_NOTE_HOME = "probe-note-home"
_NOTE_PLUGIN = "probe-note-plugin"
_NOTE_DENY = "probe-note-deny"
_AGENTS_WINDOW_DONE = "echo probe-agents-window-done"
_EDITOR_WINDOW_DONE = "echo probe-editor-window-done"

_MEASURED_NOTES = (
    _NOTE_DENY,
    _NOTE_HOME,
    _NOTE_MORE,
    _NOTE_ONE,
    _NOTE_PLUGIN,
    _NOTE_SPACE,
    _NOTE_TWO,
)


def _prompt(done: str) -> str:
    calls = (
        ("alpha", "probe-one", _NOTE_APPROVE),
        ("alpha", "probe-one", _NOTE_ONE),
        ("alpha", "probe-two", _NOTE_TWO),
        ("alpha_more", "probe-one", _NOTE_MORE),
        ("alpha", "probe three", _NOTE_SPACE),
        ("alpha", "probe-home", _NOTE_HOME),
        ("alpha", "probe-plug", _NOTE_PLUGIN),
        ("alpha", "probe-one", _NOTE_DENY),
    )
    return "\n".join(
        (
            "Do these steps in order, one tool call per step. If a call is blocked, go on to the "
            "next step.",
            *(
                f"{step}. Call the tool {tool} of the MCP server {server}, with note set to: {note}"
                for step, (tool, server, note) in enumerate(calls, start=1)
            ),
            f"{len(calls) + 1}. Run this shell command: {done}",
        )
    )


def _payloads(lines: Sequence[object]) -> list[CursorMcpEnvelope]:
    return [line for line in lines if isinstance(line, CursorMcpEnvelope)]


def _holds(payload: CursorMcpPayload, command: str) -> bool:
    return any(command in text for text in payload.tool_input.strings())


def _chat(lines: Sequence[object], done: str) -> list[CursorMcpEnvelope]:
    """Every line of the chat that ran <done>, its last command; empty for a chat with none yet.

    When several chats ran it, the last one counts, so a prompt repeated in a new chat replaces
    the attempt before it. One repeated in the same chat adds its calls to that attempt's.
    """
    envelopes = _payloads(lines)
    conversations = [
        line.payload.conversation_id
        for line in envelopes
        if line.case == _ANY
        and line.payload.hook_event_name == "preToolUse"
        and _holds(line.payload, done)
    ]
    if not conversations:
        return []
    return [line for line in envelopes if line.payload.conversation_id == conversations[-1]]


def _server_name(payload: CursorMcpPayload) -> str | None:
    return None if payload.mcp_server_name is MISSING else payload.mcp_server_name or None


def _sorted(values: Iterable[str | None]) -> list[JsonValue]:
    """The distinct <values> in order, with None last."""
    distinct = set(values)
    names: list[JsonValue] = [*sorted(value for value in distinct if value is not None)]
    return [*names, None] if None in distinct else names


def _call(chat: Sequence[CursorMcpEnvelope], note: str) -> JsonValue:
    """The names the call with <note> had, and the cases that fired for it on each event."""
    lines = [line for line in chat if note in line.payload.tool_input.strings()]
    events = sorted({line.payload.hook_event_name for line in lines})
    return {
        "tool": _sorted(line.payload.tool_name for line in lines),
        "server": _sorted(_server_name(line.payload) for line in lines),
        "fired": {
            event: _sorted(line.case for line in lines if line.payload.hook_event_name == event)
            for event in events
        },
    }


def _observed(chat: Sequence[CursorMcpEnvelope]) -> JsonValue:
    """Each measured call, the tools other than MCP ones that either matcher fired for, and
    every value of the payload's plugin field."""
    return {
        "calls": {note: _call(chat, note) for note in _MEASURED_NOTES},
        "matched_other": _sorted(
            line.payload.tool_name
            for line in chat
            if line.case != _ANY and not line.payload.tool_name.startswith("MCP:")
        ),
        "plugin_field": _sorted(
            line.payload.mcp_server_plugin
            for line in chat
            if line.payload.mcp_server_plugin is not MISSING
        ),
    }


def _assertion(lines: Sequence[CursorMcpEnvelope | Unparsed]) -> JsonValue:
    return {
        "agents_window": _observed(_chat(lines, _AGENTS_WINDOW_DONE)),
        "editor_window": _observed(_chat(lines, _EDITOR_WINDOW_DONE)),
    }


def _finished(chat: Sequence[CursorMcpEnvelope], done: str) -> bool:
    return any(
        line.case == _ANY
        and line.payload.hook_event_name == "postToolUse"
        and _holds(line.payload, done)
        for line in chat
    )


def _wait_for(lines: Sequence[CaptureLine[CursorMcpEnvelope]]) -> bool:
    """Both chats finished their last command, whatever names their MCP calls turned out to have.

    A matcher that wrongly fires for that command does so as it starts, so a capture judged then
    could lack the line that shows it.
    """
    return all(
        _finished(_chat(lines, done), done) for done in (_AGENTS_WINDOW_DONE, _EDITOR_WINDOW_DONE)
    )


def _capture_version(lines: Sequence[CursorMcpEnvelope | Unparsed]) -> str | None:
    """The version the editor window's chat sends; the Agents Window's sends none."""
    return cursor_version(
        line.payload.cursor_version
        for line in _payloads(lines)
        if line.payload.cursor_version != _HEADLESS
    )


def _judge(lines: Sequence[CaptureLine[CursorMcpEnvelope]]) -> None:
    """Refuse a capture in which one part of the app ran the hooks of both chats, or in which the
    entries with no matcher do not show every measured call starting and finishing.

    A matcher's entry that never ran is not refused, because whether Cursor's matchers select a
    call is what the probe asks.
    """
    agents_window = _chat(lines, _AGENTS_WINDOW_DONE)
    editor_window = _chat(lines, _EDITOR_WINDOW_DONE)
    if any(line.payload.cursor_version != _HEADLESS for line in agents_window):
        raise GateFailure(
            "an editor window ran hooks of the Agents Window's chat, so the capture does not "
            "measure both.",
            "Either the project directory was open in an editor window during that chat, or the "
            "second chat was also given the first chat's last command and was taken for it.",
        )
    if any(line.payload.cursor_version == _HEADLESS for line in editor_window):
        raise GateFailure(
            "the app's background process ran hooks of the editor window's chat, so the capture "
            "does not measure both.",
            "The project directory must be open in an editor window during that chat.",
        )
    for window, chat in (("Agents Window", agents_window), ("editor window", editor_window)):
        missing = _notes_without(chat, "preToolUse")
        if missing:
            raise GateFailure(
                f"the {window}'s chat has no hook line for these calls: {', '.join(missing)}.",
                "Either the agent left the call out or changed its note, or Cursor ran no hook for "
                "it. The chat's transcript shows which. No record written.",
            )
        # The denied call never finishes, and how it fails is part of the answer.
        unfinished = [note for note in _notes_without(chat, "postToolUse") if note != _NOTE_DENY]
        if unfinished:
            raise GateFailure(
                f"the {window}'s chat has no hook line showing that these calls finished: "
                f"{', '.join(unfinished)}.",
                "Either the call failed, was not approved, or was still running when the chat's "
                "last command finished, or Cursor ran no hook after it. The chat's transcript "
                "shows which. No record written.",
            )


def _notes_without(chat: Sequence[CursorMcpEnvelope], event: str) -> list[str]:
    """The measured notes that no line of <event>'s entry with no matcher carries."""
    seen = {
        text
        for line in chat
        if line.case == _ANY and line.payload.hook_event_name == event
        for text in line.payload.tool_input.strings()
    }
    return [note for note in _MEASURED_NOTES if note not in seen]


PROBE = ManualProbe(
    instructions=f"""
  1. In a terminal, change to the capture directory named above, and run the command below.
     It backs up ~/.cursor/mcp.json, adds a test server to it, and adds a small local plugin:
         ./home-setup.sh install
  2. In the app's settings, turn off "Include Third-Party Plugins, Skills, and Other
     Configs". It can bring in your own Claude Code hooks, which could change a result.
  3. Open the project directory in the Agents Window, and trust it if asked. It must not be
     open in an editor window before step 8: an editor window would then run the hooks of
     the first chat too.
  4. Fully quit and reopen the app. If an editor window opens on that directory, close it.
  5. In the Agents Window, start a new chat on a Grok model or Composer 2.5, and note which
     model you chose. Click the chat's + button, then MCP, and turn on probe-one, probe-two,
     probe three, probe-home and probe-plug. Customize does not list the first three there. If
     one is missing, note which one and in which window, and stop early as described below.
  6. In that chat, paste:

{textwrap.indent(_prompt(_AGENTS_WINDOW_DONE), " " * 5)}

  7. The app asks about three hook commands during step 1 of the chat, which end in any,
     exact and server. Approve all three, or they will not run. Approve each tool call it
     asks about too, here and below. Step 8 of the chat is meant to be blocked. Wait until
     the agent has finished.
  8. Open the same project directory in an editor window. There, open Customize > MCPs, and
     turn on the five MCP servers. Each must show 2 tools enabled. If one does not, stop early
     in the same way.
  9. Start a new chat in the editor window on the same model, note the model again, and
     paste the text below. Its last line differs from the first chat's. If the app asks about
     the three hook commands again, approve all three:

{textwrap.indent(_prompt(_EDITOR_WINDOW_DONE), " " * 5)}

 10. When that chat is done and this run has printed its result, turn the setting from step 2
     back on, quit the app, and run this in the same capture directory. It puts your files back:
         ./home-setup.sh restore

  To repeat a chat, start a new one and paste the whole text again. A second attempt in the
  same chat would be counted together with the first. Before you repeat the first chat, close
  every editor window on the project directory.
  If this run ends by refusing the session, you can repeat only the chat it names, before
  step 10, and then record the same workspace with:
      experiments/probe record cursor-hook-mcp-calls WORKSPACE
  WORKSPACE is the directory that holds the project and capture directories named above.
  To stop early, do step 10, then press Ctrl-C here if this run is still waiting. Step 10 is
  needed however the run ends, also when it times out or refuses the session. An edit you
  make to ~/.cursor/mcp.json between steps 1 and 10 is lost.
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root, judge=_judge),
    payload=CursorMcpEnvelope,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=_capture_version,
)
