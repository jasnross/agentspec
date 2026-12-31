"""Does Cursor's sessionStart hook fire again when a conversation is resumed?

The finding is an absence, so the assertion is a COUNT of `sessionStart` payloads. Each prompt
also runs a command, and the count starts at the first one: the app runs the `sessionStart` hook
and the first prompt's hook at the same time, so either can write its line first.
"""

from collections.abc import Callable, Sequence

from probe_harness.capture import Unparsed
from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.base import GateFailure, ProbeFunctions, WrongVersion
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import CursorHookPayload
from probe_harness.models.cursor_session import AppRun

# Each prompt's command holds one of these. Only the word is looked for, since the agent may
# quote it.
_FIRST = "probe-before-resume"
_SECOND = "probe-after-resume"

# The commands the prompts dictate, as whole literals, because the accounting check vouches for a
# sample's command only when it equals one.
_COMMANDS = ("echo probe-before-resume", "echo probe-after-resume")


def _payloads(run: AppRun[CursorHookPayload]) -> list[CursorHookPayload]:
    return [line for line in run.lines if isinstance(line, CursorHookPayload)]


def _prompt_conversations(payloads: Sequence[CursorHookPayload]) -> list[str]:
    """Each `beforeSubmitPrompt`'s conversation, in capture order, repeats kept."""
    return [p.conversation_id for p in payloads if p.hook_event_name == "beforeSubmitPrompt"]


def _session_starts(payloads: Sequence[CursorHookPayload], conversation: str | None) -> int:
    """How many `sessionStart` payloads among <payloads> belong to <conversation>."""
    return sum(
        p.hook_event_name == "sessionStart" and p.conversation_id == conversation for p in payloads
    )


def _resumed(conversations: Sequence[str]) -> bool:
    """Two prompts or more, all in one conversation: the session was resumed."""
    return len(conversations) >= 2 and len(set(conversations)) == 1


def _after(
    payloads: Sequence[CursorHookPayload], first: Callable[[CursorHookPayload], bool]
) -> Sequence[CursorHookPayload]:
    """The payloads after the first one <first> holds for; none when it holds for none."""
    index = next((i for i, p in enumerate(payloads) if first(p)), len(payloads))
    return payloads[index + 1 :]


def _steps(session: Session[CursorHookPayload]) -> None:
    chat = session.chat("resumed", "agents", f"Run this shell command: echo {_FIRST}")
    chat.reply()
    session.settle(5)
    session.restart_app()
    chat.reopen()
    chat.send(f"Run this shell command: echo {_SECOND}")
    chat.reply()
    session.settle(5)


def _wait_for(run: AppRun[CursorHookPayload]) -> bool:
    """The session was resumed, its `sessionStart` has fired, and both prompts' commands ran."""
    payloads = _payloads(run)
    conversations = _prompt_conversations(payloads)
    return (
        _resumed(conversations)
        and _session_starts(payloads, conversations[0]) > 0
        and all(any(p.runs(command) for p in payloads) for command in (_FIRST, _SECOND))
    )


def _judge(run: AppRun[CursorHookPayload]) -> None:
    """Refuse a capture in which a `sessionStart` of the resume could be missed, or the chat's own
    could be taken for one."""
    unread = sum(isinstance(line, Unparsed) for line in run.lines)
    if unread:
        raise GateFailure(
            f"the capture hook could not read {unread} payload(s), and wrote each as `unparsed`.",
            "One may be a `sessionStart` this probe would report as never run. No record written.",
        )
    payloads = _payloads(run)
    prompts = [i for i, p in enumerate(payloads) if p.hook_event_name == "beforeSubmitPrompt"]
    if not any(p.runs(_FIRST) for p in payloads[: prompts[1]]):
        raise GateFailure(
            "the first prompt's command did not run before the second prompt, so the count would",
            "start too late to see a `sessionStart` of the resume. No record written.",
        )
    first_command = next(i for i, p in enumerate(payloads) if p.runs(_FIRST))
    if not _session_starts(payloads[:first_command], payloads[prompts[0]].conversation_id):
        raise GateFailure(
            "the chat's own `sessionStart` did not run before the first prompt's command, so it",
            "would count as one of the resume. No record written.",
        )


def _answer(
    run: AppRun[CursorHookPayload], first: Callable[[CursorHookPayload], bool]
) -> JsonValue:
    """Whether the session resumed, whether its `sessionStart` fired, and how many times it fired
    after the first payload <first> holds for."""
    payloads = _payloads(run)
    conversations = _prompt_conversations(payloads)
    target = min(conversations, default=None)
    return {
        "resumed": _resumed(conversations),
        "fired": _session_starts(payloads, target) > 0,
        "after_resume": _session_starts(_after(payloads, first), target),
    }


def _assertion(run: AppRun[CursorHookPayload]) -> JsonValue:
    return _answer(run, lambda p: p.runs(_FIRST))


def _counted_from_the_first_prompt(run: AppRun[CursorHookPayload]) -> JsonValue:
    """Also counts the chat's own `sessionStart` when the first prompt's hook wrote first."""
    return _answer(run, lambda p: p.hook_event_name == "beforeSubmitPrompt")


PROBE = CursorAppProbe(
    steps=_steps,
    payload=CursorHookPayload,
    wait_for=_wait_for,
    assertion=_assertion,
    models=(("Grok 4.7 High", "Grok 4.7 High Fast"),),
    limits=Limits(chats=1, messages=2),
    needs=(DriverAbility.OPEN_CHAT,),
    functions=ProbeFunctions(judge=_judge),
    wrong_versions=(
        WrongVersion("counted-from-the-first-prompt", "assertion", _counted_from_the_first_prompt),
    ),
)
