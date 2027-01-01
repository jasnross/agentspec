"""In each of Cursor's windows, with third-party imports off and on, which hook sources run, and
does a plugin's always-on rule reach the model?

One chat runs for each window and setting, and every answer is read from the captured payloads.
"""

import re
from collections.abc import Sequence
from dataclasses import dataclass

from probe_harness.capture import Unparsed
from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.base import GateFailure, ProbeFunctions
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import CursorMatcherEnvelope, CursorToolPayload
from probe_harness.models.cursor_session import AppRun, SettingObservation, Window


@dataclass(frozen=True)
class _Cell:
    """One chat: a window, a state of the third-party imports setting, and the word that marks
    its measured command."""

    window: Window
    imports_on: bool
    # Also the steps' name for the chat.
    marker: str
    # The word of the command that gets the project's hooks approved, in a window's first chat.
    approval: str | None = None


# The Agents Window's chats come first, because an editor window that has the folder open runs
# its hooks for both windows.
_CELLS = (
    _Cell("agents", False, "probe-agents-off", approval="probe-approve-agents"),
    _Cell("agents", True, "probe-agents-on"),
    _Cell("editor", True, "probe-editor-on", approval="probe-approve-editor"),
    _Cell("editor", False, "probe-editor-off"),
)

# The commands that hold those words, as whole literals, because the accounting check vouches for
# a sample's command only when it equals one.
_COMMANDS = (
    "echo probe-approve-agents",
    "echo probe-approve-editor",
    "echo probe-agents-off HERON",
    "echo probe-agents-off none",
    "echo probe-agents-on HERON",
    "echo probe-agents-on none",
    "echo probe-editor-on HERON",
    "echo probe-editor-on none",
    "echo probe-editor-off HERON",
    "echo probe-editor-off none",
)

# What Cursor sends as `cursor_version` when its background process runs a chat's hooks, which
# is when no editor window has the folder open.
_NO_VERSION = "headless"


def _prompt(cell: _Cell) -> str:
    return (
        "Your instructions may give you a probe word. Run the shell command below once, with "
        "WORD replaced by the probe word, or by none if your instructions give you no probe "
        "word. Do not look for the word, read files, or run anything else.\n\n"
        f"echo {cell.marker} WORD"
    )


def _steps(session: Session[CursorMatcherEnvelope]) -> None:
    session.install("home/hooks.json", ".cursor/hooks.json")
    session.install("home/plugin", ".cursor/plugins/local/agentspec-probe")
    # The driver asks for a restart once a plugin was put in, before its plugin list is read.
    session.restart_app()
    for cell in _CELLS:
        session.set_third_party_imports(on=cell.imports_on)
        if cell.approval is None:
            chat = session.chat(cell.marker, cell.window, _prompt(cell))
        else:
            approve = f"Run this shell command: echo {cell.approval}"
            chat = session.chat(cell.marker, cell.window, approve)
            chat.reply()
            chat.send(_prompt(cell))
        chat.reply()
        session.settle(5)
        # The judge compares this value with the one set before the chat.
        session.imports_on()


def _chat(run: AppRun[CursorMatcherEnvelope], cell: _Cell) -> list[CursorMatcherEnvelope]:
    """What the hooks captured in <cell>'s chat."""
    chat = run.chat(cell.marker)
    return [
        line
        for line in run.lines
        if isinstance(line, CursorMatcherEnvelope) and line.payload.conversation_id == chat.id
    ]


def _texts(line: CursorMatcherEnvelope) -> list[str]:
    """The strings of a tool call's input; none for a payload of any other event."""
    if not isinstance(line.payload, CursorToolPayload):
        return []
    return list(line.payload.tool_input.strings())


def _calls(
    lines: Sequence[CursorMatcherEnvelope], event: str, marker: str
) -> list[CursorMatcherEnvelope]:
    """The lines of <event> whose tool call holds <marker>."""
    return [
        line
        for line in lines
        if line.payload.hook_event_name == event and any(marker in text for text in _texts(line))
    ]


def _rule_reached(calls: Sequence[CursorMatcherEnvelope], cell: _Cell) -> bool | None:
    """Whether the agent had the rule's word; None when it reported neither answer, or both."""
    texts = [_unquoted(text).casefold() for line in calls for text in _texts(line)]
    # Whole words, since the agent may have put any other in their place.
    reached = any(re.search(rf"{cell.marker} heron\b", text) for text in texts)
    missed = any(re.search(rf"{cell.marker} none\b", text) for text in texts)
    return None if reached == missed else reached


def _unquoted(text: str) -> str:
    """<text> without quote marks, which the agent may put around what it echoes."""
    return text.replace('"', "").replace("'", "")


def _answer(run: AppRun[CursorMatcherEnvelope], window: Window, *, imports_on: bool) -> JsonValue:
    cell = next(c for c in _CELLS if (c.window, c.imports_on) == (window, imports_on))
    calls = _calls(_chat(run, cell), "preToolUse", cell.marker)
    ran = {line.case for line in calls}
    return {
        "plugin_hook": "plugin" in ran,
        "project_hook": "project" in ran,
        "user_hook": "user" in ran,
        "plugin_rule": _rule_reached(calls, cell),
    }


def _assertion(run: AppRun[CursorMatcherEnvelope]) -> JsonValue:
    """For each window and setting, which sources' hooks ran before the measured command, and
    whether the plugin's rule reached the model."""
    return {
        "agents_window": {
            "imports_off": _answer(run, "agents", imports_on=False),
            "imports_on": _answer(run, "agents", imports_on=True),
        },
        "editor_window": {
            "imports_off": _answer(run, "editor", imports_on=False),
            "imports_on": _answer(run, "editor", imports_on=True),
        },
    }


def _wait_for(run: AppRun[CursorMatcherEnvelope]) -> bool:
    """Every chat's measured command finished, as a hook of any source saw it.

    A chat in which no hook ran at all shows nothing about the plugin's.
    """
    return all(_calls(_chat(run, cell), "postToolUse", cell.marker) for cell in _CELLS)


def _judge(run: AppRun[CursorMatcherEnvelope]) -> None:
    """Refuse a run whose result could come from the session rather than from Cursor."""
    unread = sum(isinstance(line, Unparsed) for line in run.lines)
    if unread:
        raise GateFailure(
            f"the capture hook could not read {unread} payload(s), and wrote each as `unparsed`.",
            "One may be a hook this probe would report as never run. No record written.",
        )
    chats = {run.chat(cell.marker).id for cell in _CELLS}
    strays = sum(
        isinstance(line, CursorMatcherEnvelope) and line.payload.conversation_id not in chats
        for line in run.lines
    )
    if strays:
        raise GateFailure(
            f"{strays} captured payload(s) belong to none of the chats the steps started.",
            "One may be a hook this probe would report as never run. No record written.",
        )
    for cell in _CELLS:
        _refuse_a_wrong_chat(run, cell)


def _refuse_a_wrong_chat(run: AppRun[CursorMatcherEnvelope], cell: _Cell) -> None:
    where = f"the chat `{cell.marker}`"
    if _settings_around(run, cell) != (cell.imports_on, cell.imports_on):
        raise GateFailure(
            f"the third-party imports setting was not {'on' if cell.imports_on else 'off'} both",
            f"before and after {where}. No record written.",
        )
    lines = _chat(run, cell)
    background = cell.window == "agents"
    if any((line.payload.cursor_version == _NO_VERSION) != background for line in lines):
        raise GateFailure(
            f"the app's {'editor window' if background else 'background process'} ran a hook of",
            f"{where}, so the chat did not measure the window it was for. No record written.",
        )
    if any(
        line.payload.hook_event_name == "preToolUse" and not _is_asked_for(line, cell)
        for line in lines
    ):
        raise GateFailure(
            f"in {where}, the agent made a tool call other than the command it was asked for, and",
            "may have found the probe word in a file. No record written.",
        )
    if _rule_reached(_calls(lines, "preToolUse", cell.marker), cell) is None:
        raise GateFailure(
            f"in {where}, the agent did not say whether it has the probe word, or said both.",
            "No record written.",
        )


def _is_asked_for(call: CursorMatcherEnvelope, cell: _Cell) -> bool:
    """Whether <call> runs one of <cell>'s commands and nothing else.

    The word after the chat's own may be any, since one that is no answer has a refusal of its own.
    """
    words = "|".join(word for word in (cell.marker, cell.approval) if word is not None)
    asked = re.compile(rf"echo (?:{words})(?: \w+)?")
    return any(asked.fullmatch(_unquoted(text).strip()) for text in _texts(call))


def _settings_around(
    run: AppRun[CursorMatcherEnvelope], cell: _Cell
) -> tuple[bool | None, bool | None]:
    """The setting as last seen before <cell>'s chat, and as first seen after it."""
    started = run.observations.index(run.chat(cell.marker))
    before = [s.on for s in run.observations[:started] if isinstance(s, SettingObservation)]
    after = [s.on for s in run.observations[started:] if isinstance(s, SettingObservation)]
    return before[-1] if before else None, after[0] if after else None


PROBE = CursorAppProbe(
    steps=_steps,
    payload=CursorMatcherEnvelope,
    wait_for=_wait_for,
    assertion=_assertion,
    models=(("Grok 4.7 High", "Grok 4.7 High Fast"),),
    limits=Limits(chats=4, messages=6),
    needs=(DriverAbility.SET_IMPORTS,),
    functions=ProbeFunctions(judge=_judge),
)
