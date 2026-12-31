"""Which IDs do Cursor's hook payloads give a subagent and the conversation that started it?

One chat runs in each of Cursor's windows, and every answer is read from the captured payloads.
"""

from collections.abc import Sequence

from probe_harness.capture import Unparsed
from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.base import GateFailure, ProbeFunctions
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import CursorSubagentPayload
from probe_harness.models.cursor_session import AppRun
from pydantic import MISSING

# The app asks about the hooks once in each window, while the agent works. Each chat therefore
# runs one of these first, so that the approval is in place before the measured commands.
_AGENTS_APPROVE = "probe-approve-hooks"
_EDITOR_APPROVE = "probe-approve-editor-hooks"

# A chat's task starts two subagents, one inside the other.
_TASK_SECONDS = 600

# How long no hook may run before a chat counts as over, so that a late stop still arrives.
_IDLE_SECONDS = 30

# Each window's task runs this command first, which marks where the measured payloads start.
_AGENTS_WINDOW = "probe-agents-window-start"
_EDITOR_WINDOW = "probe-editor-window-start"
_AGENTS_WINDOW_DONE = "probe-agents-window-done"
_EDITOR_WINDOW_DONE = "probe-editor-window-done"

_OUTER_RAN = "probe-outer-ran"
_MISSING_FILE = "ls probe-missing-file"
_INNER_RAN = "probe-inner-ran"

# The commands that hold the words above, as whole literals, because the accounting check vouches
# for a sample's command only when it equals one. Only the word of an `echo` is looked for, since
# the agent may quote it.
_COMMANDS = (
    "echo probe-approve-hooks",
    "echo probe-approve-editor-hooks",
    "echo probe-agents-window-start",
    "echo probe-editor-window-start",
    "echo probe-agents-window-done",
    "echo probe-editor-window-done",
    "echo probe-outer-ran",
    "echo probe-inner-ran",
)

_TASK = 'Use the id-outer subagent with the prompt "Do your steps." and wait for it to finish.'

# What Cursor sends as `cursor_version` when its background process runs a chat's hooks, which
# is when no editor window has the folder open.
_NO_VERSION = "headless"


def _payloads(lines: Sequence[object]) -> list[CursorSubagentPayload]:
    """The payloads to measure. `sessionStart` is registered only so that the app asks about the
    hook at once, before the agent's first tool call."""
    return [
        line
        for line in lines
        if isinstance(line, CursorSubagentPayload) and line.hook_event_name != "sessionStart"
    ]


def _from(payloads: Sequence[CursorSubagentPayload], command: str) -> int:
    """Where the first payload running <command> is; past the end when none does."""
    return next((i for i, p in enumerate(payloads) if p.runs(command)), len(payloads))


def _editor_start(payloads: Sequence[CursorSubagentPayload]) -> int:
    """Where the editor window's own conversation begins, whatever its first payload is.

    When that window continued the Agents Window's chat instead, it is where its task begins.
    """
    editor = _ran_by(payloads, _EDITOR_WINDOW) - _ran_by(payloads, _AGENTS_WINDOW)
    return next(
        (i for i, p in enumerate(payloads) if p.conversation_id in editor),
        _from(payloads, _EDITOR_WINDOW),
    )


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
    """Each window's part of the capture, from the first command of its task on."""
    payloads = _payloads(lines)
    split = _editor_start(payloads)
    agents, editor = payloads[:split], payloads[split:]
    return agents[_from(agents, _AGENTS_WINDOW) :], editor[_from(editor, _EDITOR_WINDOW) :]


def _task(start: str, done: str) -> str:
    return (
        "Do these steps in order, one at a time.\n"
        f"1. Run this shell command: echo {start}\n"
        f"2. {_TASK}\n"
        f"3. Run this shell command: echo {done}"
    )


def _steps(session: Session[CursorSubagentPayload]) -> None:
    # The record then shows what happens without imported hooks.
    session.set_third_party_imports(on=False)
    session.restart_app()

    agents = session.chat("agents", "agents", f"Run this shell command: echo {_AGENTS_APPROVE}")
    agents.reply()
    agents.send(_task(_AGENTS_WINDOW, _AGENTS_WINDOW_DONE))
    agents.reply(timeout=_TASK_SECONDS)
    session.settle(_IDLE_SECONDS)

    # From here on the editor window runs the folder's hooks, for both windows' chats.
    editor = session.chat("editor", "editor", f"Run this shell command: echo {_EDITOR_APPROVE}")
    editor.reply()
    editor.send(_task(_EDITOR_WINDOW, _EDITOR_WINDOW_DONE))
    editor.reply(timeout=_TASK_SECONDS)
    session.settle(_IDLE_SECONDS)


def _wait_for(run: AppRun[CursorSubagentPayload]) -> bool:
    """Both chats ran every command they were given, and the editor window's chat has both
    stops.

    A subagent that skipped a command would otherwise read as one whose hooks never ran. The
    Agents Window's chat is not held to its stops, because Cursor may run none there.
    """
    agents, editor = _chats(run.lines)
    steps = (_OUTER_RAN, _MISSING_FILE, _INNER_RAN)
    return (
        _ran_all(agents, *steps, _AGENTS_WINDOW_DONE)
        and _ran_all(editor, *steps, _EDITOR_WINDOW_DONE)
        and all(_of(editor, "subagentStop", name) for name in ("id-outer", "id-inner"))
    )


def _ran_all(chat: Sequence[CursorSubagentPayload], *commands: str) -> bool:
    return all(any(p.runs(command) for p in chat) for command in commands)


def _judge(run: AppRun[CursorSubagentPayload]) -> None:
    """Refuse a capture whose result could come from the session rather than from Cursor."""
    unread = sum(isinstance(line, Unparsed) for line in run.lines)
    if unread:
        raise GateFailure(
            f"the capture hook could not read {unread} payload(s), and wrote each as `unparsed`.",
            "One may be a hook this probe would report as never run. No record written.",
        )
    payloads = _payloads(run.lines)
    for start in (_AGENTS_WINDOW, _EDITOR_WINDOW):
        if len({p.conversation_id for p in payloads if p.runs(start)}) > 1:
            raise GateFailure(
                f"more than one chat ran `echo {start}`, so their subagents cannot be told apart.",
                "No record written.",
            )
    agents, editor = _chats(run.lines)
    if _ran_by(agents, _AGENTS_WINDOW) & _ran_by(editor, _EDITOR_WINDOW):
        raise GateFailure(
            "the editor window continued the Agents Window's chat, so the two cannot be told",
            "apart. No record written.",
        )
    _refuse_a_wrong_run(agents, "the Agents Window's chat", _AGENTS_WINDOW, _AGENTS_WINDOW_DONE)
    _refuse_a_wrong_run(editor, "the editor window's chat", _EDITOR_WINDOW, _EDITOR_WINDOW_DONE)
    agents_conversations = {p.conversation_id for p in agents}
    if any(
        p.hook_event_name == "subagentStop" and p.conversation_id in agents_conversations
        # From the approval on, so that a stop landing during it is caught too.
        for p in payloads[_editor_start(payloads) :]
    ):
        raise GateFailure(
            "a subagent of the Agents Window's chat stopped after the editor window's chat began,",
            "so neither window's stops can be counted. No record written.",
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
                "No record written.",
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
            "steps, and only those. No record written.",
        )
    # Text after the command, such as `|| true`, can make it succeed, and Cursor then has no
    # failure to report. Text before it, such as `cd … &&`, leaves the failure in place.
    if any(
        not p.tool_input.command.rstrip().endswith(_MISSING_FILE)
        for p in chat
        if p.runs(_MISSING_FILE)
        and p.tool_input is not MISSING
        and p.tool_input.command is not MISSING
    ):
        raise GateFailure(
            f"in {where}, `{_MISSING_FILE}` was run with more after it, which can hide that it",
            "fails. No record written.",
        )


def _ran_by(chat: Sequence[CursorSubagentPayload], *commands: str) -> set[str]:
    """The conversations that ran any of <commands>."""
    return {p.conversation_id for p in chat if any(p.runs(command) for command in commands)}


def _launched_by(chat: Sequence[CursorSubagentPayload], name: str) -> set[str]:
    """The conversations that called the tool that starts the <name> subagent."""
    return {p.conversation_id for p in chat if p.launches(name)}


def _assertion(run: AppRun[CursorSubagentPayload]) -> JsonValue:
    """For each window, the IDs each subagent's events carry."""
    agents, editor = _chats(run.lines)
    return {
        "agents_window": _window(agents, _AGENTS_WINDOW),
        "editor_window": _window(editor, _EDITOR_WINDOW),
    }


PROBE = CursorAppProbe(
    steps=_steps,
    payload=CursorSubagentPayload,
    wait_for=_wait_for,
    assertion=_assertion,
    models=(("Grok 4.7 High", "Grok 4.7 High Fast"),),
    limits=Limits(chats=2, messages=4),
    needs=(DriverAbility.SET_IMPORTS,),
    functions=ProbeFunctions(judge=_judge),
)
