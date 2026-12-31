"""Under which type names do Cursor's own subagents reach subagent hooks, and does an exact
matcher on each name fire?

One chat runs in each of Cursor's windows. Each subagent is recognized by the prompt it was
given, never by its type, so a name nobody expected is recorded as an answer. A hook entry with
no matcher shows every name; one entry per exact matcher shows which matchers fire.
"""

from collections.abc import Sequence

from probe_harness.capture import Unparsed
from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.base import GateFailure, ProbeFunctions
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import (
    CursorSubagentTypeEnvelope,
    CursorSubagentTypePayload,
)
from probe_harness.models.cursor_session import AppRun
from pydantic import MISSING

# The case of the entries registered with no matcher.
_ANY = "any"

# The steps' name for each window's chat.
_AGENTS = "agents"
_EDITOR = "editor"

# Each window's chat runs its own first and last command. Only the word is looked for, since the
# agent may quote it.
_AGENTS_WINDOW = "probe-agents-window-start"
_AGENTS_WINDOW_DONE = "probe-agents-window-done"
_EDITOR_WINDOW = "probe-editor-window-start"
_EDITOR_WINDOW_DONE = "probe-editor-window-done"

# The commands that hold the words above, as whole literals, because the accounting check vouches
# for a sample's command only when it equals one.
_COMMANDS = (
    "echo probe-agents-window-start",
    "echo probe-agents-window-done",
    "echo probe-editor-window-start",
    "echo probe-editor-window-done",
)

# Each prompt is a whole literal for the same reason.
_GENERAL_PROMPT = "Reply with the single word probe-general-marker and use no tools."
_EXPLORE_PROMPT = "Reply with the single word probe-explore-marker and use no tools."
_PLAN_PROMPT = "Reply with the single word probe-plan-marker and use no tools."

# The prompt of each subagent whose type names are measured. The keys are also the cases of the
# entries that carry those matchers.
_PROMPTS = {"general": _GENERAL_PROMPT, "explore": _EXPLORE_PROMPT}

# The types an agent asks for in the tool call when it follows the step for each prompt. The app's
# code takes either spelling of the first.
_ASKED_FOR = {"general": ("generalPurpose", "general-purpose"), "explore": ("explore",)}

# What Cursor sends as `cursor_version` when its background process runs a chat's hooks, which
# is when no editor window has the folder open.
_NO_VERSION = "headless"

# A chat starts three subagents, one after another.
_TASK_SECONDS = 600

# How long no hook may run before a chat counts as over, so that a late stop still arrives.
_IDLE_SECONDS = 30


def _task(start: str, done: str) -> str:
    return "\n".join(
        (
            "Do these steps in order, one at a time. Wait for each subagent to finish before the "
            "next step, and give each one exactly the prompt written here.",
            f"1. Run this shell command: echo {start}",
            f"2. Start one general-purpose subagent with this prompt: {_GENERAL_PROMPT}",
            f"3. Start one explore subagent with this prompt: {_EXPLORE_PROMPT}",
            "4. Start one planning subagent, of the type plan if you have one and of the closest "
            f"type you have if not, with this prompt: {_PLAN_PROMPT}",
            f"5. Run this shell command: echo {done}",
        )
    )


def _steps(session: Session[CursorSubagentTypeEnvelope]) -> None:
    # An imported hook could block a subagent.
    session.set_third_party_imports(on=False)
    session.restart_app()

    agents = session.chat(_AGENTS, "agents", _task(_AGENTS_WINDOW, _AGENTS_WINDOW_DONE))
    agents.reply(timeout=_TASK_SECONDS)
    session.settle(_IDLE_SECONDS)

    # From here on the editor window runs the folder's hooks, for both windows' chats.
    editor = session.chat(_EDITOR, "editor", _task(_EDITOR_WINDOW, _EDITOR_WINDOW_DONE))
    editor.reply(timeout=_TASK_SECONDS)
    session.settle(_IDLE_SECONDS)


def _envelopes(run: AppRun[CursorSubagentTypeEnvelope]) -> list[CursorSubagentTypeEnvelope]:
    return [line for line in run.lines if isinstance(line, CursorSubagentTypeEnvelope)]


def _chat(run: AppRun[CursorSubagentTypeEnvelope], name: str) -> list[CursorSubagentTypeEnvelope]:
    """The lines of the chat the steps named <name>, with the starts and stops of its subagents,
    which carry its ID."""
    own = run.chat(name).id
    return [e for e in _envelopes(run) if e.payload.conversation_id == own]


def _of(
    chat: Sequence[CursorSubagentTypeEnvelope], case: str, event: str, prompt: str
) -> list[CursorSubagentTypePayload]:
    """The <event> payloads the <case> entry got for the subagent given <prompt>."""
    return [
        e.payload
        for e in chat
        if e.case == case
        and e.payload.hook_event_name == event
        and e.payload.task is not MISSING
        and prompt in e.payload.task
    ]


def _launches(chat: Sequence[CursorSubagentTypeEnvelope], prompt: str) -> set[tuple[str, str]]:
    """The calls that start a subagent with <prompt>: each one's ID, and the type it asks for."""
    return {
        (str(e.payload.tool_use_id), str(e.payload.tool_input.subagent_type))
        for e in chat
        if e.payload.hook_event_name == "preToolUse"
        and e.payload.tool_input is not MISSING
        and e.payload.tool_input.prompt is not MISSING
        and prompt in e.payload.tool_input.prompt
    }


def _types(payloads: Sequence[CursorSubagentTypePayload]) -> list[JsonValue]:
    return [*sorted({p.subagent_type for p in payloads if p.subagent_type is not MISSING})]


def _names(chat: Sequence[CursorSubagentTypeEnvelope], event: str) -> dict[str, JsonValue]:
    """The type names each subagent reached <event> hooks under."""
    return {kind: _types(_of(chat, _ANY, event, prompt)) for kind, prompt in _PROMPTS.items()}


def _matched(chat: Sequence[CursorSubagentTypeEnvelope], event: str) -> dict[str, JsonValue]:
    """The subagents each exact matcher fired for on <event>, keyed by its entry's case."""
    return {
        case: [kind for kind, prompt in _PROMPTS.items() if _of(chat, case, event, prompt)]
        for case in _PROMPTS
    }


def _window(chat: Sequence[CursorSubagentTypeEnvelope]) -> JsonValue:
    asked_to_plan = _of(chat, _ANY, "subagentStart", _PLAN_PROMPT)
    return {
        "sends_version": any(e.payload.cursor_version != _NO_VERSION for e in chat),
        "start": _names(chat, "subagentStart"),
        "stop": _names(chat, "subagentStop"),
        "matched_at_start": _matched(chat, "subagentStart"),
        "matched_at_stop": _matched(chat, "subagentStop"),
        "starts_a_plan_type": any("plan" in str(name).casefold() for name in _types(asked_to_plan)),
    }


def _assertion(run: AppRun[CursorSubagentTypeEnvelope]) -> JsonValue:
    """For each window, the names each subagent had at its start and stop, the subagents each
    exact matcher fired for, and whether a planning type started."""
    return {
        "agents_window": _window(_chat(run, _AGENTS)),
        "editor_window": _window(_chat(run, _EDITOR)),
    }


def _wait_for(run: AppRun[CursorSubagentTypeEnvelope]) -> bool:
    """Both chats ran their last command, and the editor window's chat has both stops.

    The Agents Window's chat is not held to its stops, because Cursor may run none there.
    """
    agents = _chat(run, _AGENTS)
    editor = _chat(run, _EDITOR)
    return (
        any(e.payload.runs(_AGENTS_WINDOW_DONE) for e in agents)
        and any(e.payload.runs(_EDITOR_WINDOW_DONE) for e in editor)
        and all(_of(editor, _ANY, "subagentStop", prompt) for prompt in _PROMPTS.values())
    )


def _judge(run: AppRun[CursorSubagentTypeEnvelope]) -> None:
    """Refuse a capture whose result could come from the session rather than from Cursor."""
    unread = sum(isinstance(line, Unparsed) for line in run.lines)
    if unread:
        raise GateFailure(
            f"the capture hook could not read {unread} payload(s), and wrote each as `unparsed`.",
            "One may be a hook this probe would report as never run. No record written.",
        )
    if run.chat(_AGENTS).id == run.chat(_EDITOR).id:
        raise GateFailure(
            "the editor window continued the Agents Window's chat, so the two cannot be told",
            "apart. No record written.",
        )
    _refuse_a_wrong_chat(run, _AGENTS, "the Agents Window's chat", _AGENTS_WINDOW)
    _refuse_a_wrong_chat(run, _EDITOR, "the editor window's chat", _EDITOR_WINDOW)
    _refuse_a_late_stop(run)
    _refuse_an_unknown_subagent(run)


def _refuse_a_wrong_chat(
    run: AppRun[CursorSubagentTypeEnvelope], name: str, where: str, start: str
) -> None:
    ran_by = {e.payload.conversation_id for e in _envelopes(run) if e.payload.runs(start)}
    if not ran_by:
        raise GateFailure(
            f"in {where}, no hook captured `echo {start}`, so the hooks were probably approved",
            "too late. No record written.",
        )
    if ran_by != {run.chat(name).id}:
        raise GateFailure(
            f"{where} is not the only one that ran `echo {start}`, so its subagents cannot be told",
            "apart from another's. No record written.",
        )
    chat = _chat(run, name)
    first_start = next(
        (i for i, e in enumerate(chat) if e.payload.hook_event_name == "subagentStart"), len(chat)
    )
    missing = sorted({_ANY, *_PROMPTS} - {e.case for e in chat[:first_start]})
    if missing:
        raise GateFailure(
            f"in {where}, the {', '.join(missing)} hook had not run before the first subagent",
            "started, so a matcher that never fired would prove nothing. No record written.",
        )
    for prompt in (*_PROMPTS.values(), _PLAN_PROMPT):
        if not _of(chat, _ANY, "subagentStart", prompt):
            raise GateFailure(
                f"in {where}, no subagent started with the prompt `{prompt}`.",
                "No record written.",
            )
    for kind, prompt in _PROMPTS.items():
        asked_for = [asked for _, asked in _launches(chat, prompt)]
        if len(asked_for) != 1 or asked_for[0] not in _ASKED_FOR[kind]:
            raise GateFailure(
                f"in {where}, the agent did not ask exactly once for the {kind} subagent with the",
                f"prompt `{prompt}`. It asked for: {', '.join(sorted(asked_for)) or 'none'}.",
                "The names could then come from the agent's choice or from more than one subagent.",
                "No record written.",
            )


def _refuse_a_late_stop(run: AppRun[CursorSubagentTypeEnvelope]) -> None:
    """Refuse an Agents Window stop that the editor window ran."""
    agents, editor = run.chat(_AGENTS).id, run.chat(_EDITOR).id
    envelopes = _envelopes(run)
    editor_starts = next(i for i, e in enumerate(envelopes) if e.payload.conversation_id == editor)
    if any(
        e.payload.hook_event_name == "subagentStop" and e.payload.conversation_id == agents
        for e in envelopes[editor_starts:]
    ):
        raise GateFailure(
            "a subagent of the Agents Window's chat stopped after the editor window's chat began,",
            "so the editor window ran its hooks. No record written.",
        )


def _refuse_an_unknown_subagent(run: AppRun[CursorSubagentTypeEnvelope]) -> None:
    """Refuse a start or stop that names no type, or whose chat or prompt is none of this probe's.
    The answer would leave it out."""
    chats = {run.chat(_AGENTS).id, run.chat(_EDITOR).id}
    for e in _envelopes(run):
        if e.payload.hook_event_name not in ("subagentStart", "subagentStop"):
            continue
        task = e.payload.task
        known = task is not MISSING and any(p in task for p in (*_PROMPTS.values(), _PLAN_PROMPT))
        typed = e.payload.subagent_type is not MISSING
        if e.payload.conversation_id not in chats or not known or not typed:
            raise GateFailure(
                f"a {e.payload.hook_event_name} hook ran for a subagent that cannot be tied to one",
                "of the two chats, one of the three prompts, and a type, so it would count as",
                "never run. No record written.",
            )


PROBE = CursorAppProbe(
    steps=_steps,
    payload=CursorSubagentTypeEnvelope,
    wait_for=_wait_for,
    assertion=_assertion,
    models=(("Grok 4.7 High", "Grok 4.7 High Fast"),),
    # Cursor's code picks one of these for its explore subagent, or the chat's own model.
    subagent_models=(
        "cursor-grok-4.5-high-fast",
        "composer-2.5-fast",
        "cursor-grok-4.5-high",
        "composer-2.5",
    ),
    limits=Limits(chats=2, messages=2),
    needs=(DriverAbility.SET_IMPORTS,),
    functions=ProbeFunctions(judge=_judge),
)
