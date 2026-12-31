"""Which IDs do Cursor's hook payloads give a subagent and the conversation that started it?

Human-driven, machine-observed: a person runs one chat in each of Cursor's windows, and every
answer is read from the captured payloads.
"""

from collections.abc import Sequence

from probe_harness.capture import CaptureLine, Unparsed
from probe_harness.families.base import GateFailure, ProbeFunctions
from probe_harness.families.manual import ManualProbe, refuse_shell_significant_root
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import CursorSubagentPayload, cursor_version
from pydantic import MISSING

# The Agents Window asks about a hook only while the agent works, so this command comes first
# and the approval is in place before the measured ones.
_APPROVE = "echo probe-approve-hooks"

# Each window's chat runs this command first, which marks where that chat's payloads start.
_AGENTS_WINDOW = "echo probe-agents-window-start"
_EDITOR_WINDOW = "echo probe-editor-window-start"
_AGENTS_WINDOW_DONE = "echo probe-agents-window-done"
_EDITOR_WINDOW_DONE = "echo probe-editor-window-done"

_OUTER_RAN = "echo probe-outer-ran"
_MISSING_FILE = "ls probe-missing-file"
_INNER_RAN = "echo probe-inner-ran"

_TASK = 'Use the id-outer subagent with the prompt "Do your steps." and wait for it to finish.'

# What Cursor sends as `cursor_version` when its background process runs a chat's hooks, which
# is when no editor window has the folder open.
_NO_VERSION = "headless"


def _payloads(lines: Sequence[object]) -> list[CursorSubagentPayload]:
    return [line for line in lines if isinstance(line, CursorSubagentPayload)]


def _chat(
    payloads: Sequence[CursorSubagentPayload], start: str, other: str
) -> list[CursorSubagentPayload]:
    """The payloads from the first one running <start> up to the one running <other>, the other
    window's first command."""
    first = next((i for i, p in enumerate(payloads) if p.runs(start)), None)
    if first is None:
        return []
    rest = payloads[first:]
    end = next((i for i, p in enumerate(rest) if p.runs(other)), len(rest))
    return list(rest[:end])


def _conversation(chat: Sequence[CursorSubagentPayload], command: str) -> str | None:
    return next((p.conversation_id for p in chat if p.runs(command)), None)


def _of(
    chat: Sequence[CursorSubagentPayload], event: str, subagent: str
) -> list[CursorSubagentPayload]:
    return [p for p in chat if p.hook_event_name == event and p.subagent_type == subagent]


def _kind(value: object, conversation: str | None, launches: set[object]) -> str:
    """Which of a subagent's two IDs <value> is."""
    if value is MISSING or not value:
        return "missing"
    if value == conversation:
        return "conversation"
    return "launch" if value in launches else "other"


def _one(kinds: Sequence[str]) -> str | None:
    """The one value every event gave; `mixed` when they disagree, None for no event."""
    distinct = set(kinds)
    if len(distinct) > 1:
        return "mixed"
    return distinct.pop() if distinct else None


def _all(answers: Sequence[bool]) -> bool | None:
    """Whether every event agrees; None for no event, which shows nothing."""
    return all(answers) if answers else None


def _subagent(
    chat: Sequence[CursorSubagentPayload], name: str, ran: str, starter: str | None
) -> JsonValue:
    """How many times <name>'s start and stop hooks ran, and which IDs its events carry for
    itself and for the conversation that started it."""
    own = _conversation(chat, ran)
    starts = _of(chat, "subagentStart", name)
    stops = _of(chat, "subagentStop", name)
    calls = [p for p in chat if p.conversation_id == own and p.tool_input is not MISSING]
    launches: set[object] = {p.tool_call_id for p in starts if p.tool_call_id is not MISSING}
    events: list[JsonValue] = [*sorted({p.hook_event_name for p in calls})]
    return {
        "starts": len(starts),
        "start_id": _one([_kind(p.subagent_id, own, launches) for p in starts]),
        "start_names_starter": _all([_names(p, starter) for p in starts]),
        "calls": events,
        "calls_name_starter": _all([p.parent_agent_id == starter for p in calls]),
        "calls_name_self": _all([p.agent_id == own for p in calls]),
        "stops": len(stops),
        "stop_id": _one([_kind(p.child_conversation_id, own, launches) for p in stops]),
        "stop_launch_id": _one([_kind(p.subagent_id, own, launches) for p in stops]),
        "stop_names_starter": _all([_names(p, starter) for p in stops]),
    }


def _names(event: CursorSubagentPayload, starter: str | None) -> bool:
    """Whether a start or stop gives <starter> as its conversation and as its parent."""
    return event.conversation_id == event.parent_conversation_id == starter


def _window(chat: Sequence[CursorSubagentPayload], start: str) -> JsonValue:
    main = _conversation(chat, start)
    outer = _conversation(chat, _OUTER_RAN)
    return {
        "sends_version": any(p.cursor_version != _NO_VERSION for p in chat),
        "main_calls_name_a_parent": any(
            p.parent_agent_id is not MISSING
            for p in chat
            if p.conversation_id == main and p.tool_input is not MISSING
        ),
        "outer": _subagent(chat, "id-outer", _OUTER_RAN, main),
        "inner": _subagent(chat, "id-inner", _INNER_RAN, outer),
    }


def _chats(lines: Sequence[object]) -> tuple[list[CursorSubagentPayload], ...]:
    payloads = _payloads(lines)
    return (
        _chat(payloads, _AGENTS_WINDOW, _EDITOR_WINDOW),
        _chat(payloads, _EDITOR_WINDOW, _AGENTS_WINDOW),
    )


def _wait_for(lines: Sequence[CaptureLine[CursorSubagentPayload]]) -> bool:
    """Both chats ran every command they were given, and the editor window's chat has both
    stops.

    A subagent that skipped a command would otherwise read as one whose hooks never ran. The
    Agents Window's chat is not held to its stops, because Cursor may run none there.
    """
    agents, editor = _chats(lines)
    steps = (_OUTER_RAN, _MISSING_FILE, _INNER_RAN)
    return (
        _ran_all(agents, *steps, _AGENTS_WINDOW_DONE)
        and _ran_all(editor, *steps, _EDITOR_WINDOW_DONE)
        and all(_of(editor, "subagentStop", name) for name in ("id-outer", "id-inner"))
    )


def _ran_all(chat: Sequence[CursorSubagentPayload], *commands: str) -> bool:
    return all(any(p.runs(command) for p in chat) for command in commands)


def _judge(lines: Sequence[CaptureLine[CursorSubagentPayload]]) -> None:
    """Refuse a capture whose result could come from the session rather than from Cursor."""
    unread = sum(isinstance(line, Unparsed) for line in lines)
    if unread:
        raise GateFailure(
            f"the capture hook could not read {unread} payload(s), and wrote each as `unparsed`.",
            "One may be a hook this probe would report as never run. No record written.",
        )
    payloads = _payloads(lines)
    for start in (_AGENTS_WINDOW, _EDITOR_WINDOW):
        if len({p.conversation_id for p in payloads if p.runs(start)}) > 1:
            raise GateFailure(
                f"more than one chat ran `{start}`, so their subagents cannot be told apart.",
                "Run the probe again, in the new directory it prints. No record written.",
            )
    agents, editor = _chats(lines)
    if _ran_by(agents, _AGENTS_WINDOW) & _ran_by(editor, _EDITOR_WINDOW):
        raise GateFailure(
            "the editor window continued the Agents Window's chat, so the two cannot be told",
            "apart. Run the probe again, and start a new chat there. No record written.",
        )
    _refuse_a_wrong_run(agents, "the Agents Window's chat", _AGENTS_WINDOW, _AGENTS_WINDOW_DONE)
    _refuse_a_wrong_run(editor, "the editor window's chat", _EDITOR_WINDOW, _EDITOR_WINDOW_DONE)
    agents_conversations = {p.conversation_id for p in agents}
    if any(
        p.hook_event_name == "subagentStop" and p.conversation_id in agents_conversations
        for p in editor
    ):
        raise GateFailure(
            "a subagent of the Agents Window's chat stopped after the editor window's chat began,",
            "so neither window's stops can be counted. Run the probe again, and wait the full",
            "30 seconds between the chats. No record written.",
        )


def _refuse_a_wrong_run(
    chat: Sequence[CursorSubagentPayload], where: str, start: str, done: str
) -> None:
    """Refuse a chat that started a subagent twice, in which one agent did another's step, or in
    which the command that has to fail was changed.

    Cursor's own repeated start hooks carry one launch ID, so they are not taken for a second
    subagent.
    """
    for name in ("id-outer", "id-inner"):
        starts = _of(chat, "subagentStart", name)
        launches = {p.tool_call_id for p in starts if p.tool_call_id is not MISSING}
        if len(launches) > 1:
            raise GateFailure(
                f"{where} started `{name}` {len(launches)} times, so its hooks cannot be counted.",
                "Run the probe again. No record written.",
            )
    outer_launched_by = _launched_by(chat, "id-outer")
    inner_launched_by = _launched_by(chat, "id-inner")
    agents = [
        _ran_by(chat, start, done) | outer_launched_by,
        _ran_by(chat, _OUTER_RAN, _MISSING_FILE) | inner_launched_by,
        _ran_by(chat, _INNER_RAN),
    ]
    if (
        not (outer_launched_by and inner_launched_by)
        or any(len(did) != 1 for did in agents)
        or len(set.union(*agents)) != len(agents)
    ):
        raise GateFailure(
            f"in {where}, the main agent and the two subagents did not each do their own",
            "steps, and only those. Run the probe again. No record written.",
        )
    # Text after the command, such as `|| true`, can make it succeed, and Cursor then has no
    # failure to report. Text before it, such as `cd … &&`, leaves the failure in place.
    if any(
        _MISSING_FILE in text and not text.rstrip().endswith(_MISSING_FILE)
        for p in chat
        if p.runs(_MISSING_FILE) and p.tool_input is not MISSING
        for text in p.tool_input.strings()
    ):
        raise GateFailure(
            f"in {where}, `{_MISSING_FILE}` was run with more after it, which can hide that it",
            "fails. Run the probe again. No record written.",
        )


def _ran_by(chat: Sequence[CursorSubagentPayload], *commands: str) -> set[str]:
    """The conversations that ran any of <commands>."""
    return {p.conversation_id for p in chat if any(p.runs(command) for command in commands)}


def _launched_by(chat: Sequence[CursorSubagentPayload], name: str) -> set[str]:
    """The conversations that called the tool that starts the <name> subagent."""
    return {
        p.conversation_id
        for p in chat
        if p.hook_event_name == "preToolUse"
        and p.tool_input is not MISSING
        and "subagent_type" in p.tool_input.keys()  # noqa: SIM118
        and name in p.tool_input.strings()
    }


def _assertion(lines: Sequence[CursorSubagentPayload | Unparsed]) -> JsonValue:
    """For each window, the IDs each subagent's events carry."""
    agents, editor = _chats(lines)
    return {
        "agents_window": _window(agents, _AGENTS_WINDOW),
        "editor_window": _window(editor, _EDITOR_WINDOW),
    }


def _capture_version(lines: Sequence[CursorSubagentPayload | Unparsed]) -> str | None:
    """The first real version, which only the editor window's chat sends."""
    return cursor_version(
        p.cursor_version for p in _payloads(lines) if p.cursor_version != _NO_VERSION
    )


PROBE = ManualProbe(
    instructions=f"""
  1. In Cursor's settings, turn off "Include Third-Party Plugins, Skills, and Other
     Configs", so that the record shows what happens without imported hooks.
  2. Fully quit and reopen Cursor. It reads .cursor/hooks.json at start.
  3. Open that directory in the Agents Window, and trust it if asked. It must not be
     open in an editor window before step 6, because an editor window would then run
     the hooks of this chat too.
  4. Start a new chat on a Grok model or Composer 2.5. Approve each hook and each
     command the app asks about, here and below. Send:

     Run this shell command: {_APPROVE}

  5. In the same chat, send the text below, and wait until the agent has finished and
     been idle for 30 seconds:

     Do these steps in order, one at a time.
     1. Run this shell command: {_AGENTS_WINDOW}
     2. {_TASK}
     3. Run this shell command: {_AGENTS_WINDOW_DONE}

  6. Leave the Agents Window open, and open the same directory in an editor window. Start a
     new chat there on the same model, send the text below, and wait until the agent has
     finished and been idle for 30 seconds:

     Do these steps in order, one at a time.
     1. Run this shell command: {_EDITOR_WINDOW}
     2. {_TASK}
     3. Run this shell command: {_EDITOR_WINDOW_DONE}

  One command in each chat lists a missing file, and is meant to fail. If a chat goes wrong
  in any other way, do not send its text again: run the probe again, and do both chats in
  the new directory it prints. Turn the setting back on afterwards.
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root, judge=_judge),
    payload=CursorSubagentPayload,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=_capture_version,
)
