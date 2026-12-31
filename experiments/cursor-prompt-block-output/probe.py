"""When a `beforeSubmitPrompt` hook answers `continue: false` with a `user_message`, is the
prompt blocked, and is the message shown?

The driver tells a blocked prompt from one that went through. What the app shows is read from the
window's own texts, right after the block.
"""

from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import CursorAnswerLine, answer_lines, lines_after
from probe_harness.models.cursor_session import AppRun

# Whole literals, because the accounting check vouches for a sample's prompt only when it
# equals one.
_BLOCKED_PROMPT = "probe-block-this-prompt. Run this shell command: echo probe-blocked-ran"
_NEXT_PROMPT = "Run this shell command: echo probe-after-block"

# The commands those prompts dictate, for the same check.
_COMMANDS = ("echo probe-blocked-ran", "echo probe-after-block")

# Begins the `user_message` in `fixtures/capture/dump-hook.sh`. No prompt holds it.
_REASON = "KESTREL-41"

# What the app writes above the reason, so it is on screen whenever a prompt was blocked.
_HEADING = "Submission blocked by hook"

_BLOCKED = "blocked"
_AFTER_BLOCK = "after-block"


def _steps(session: Session[CursorAnswerLine]) -> None:
    blocked = session.chat(_BLOCKED, "agents", _BLOCKED_PROMPT, may_be_blocked=True)
    if blocked.blocked:
        session.look(_AFTER_BLOCK, (_REASON,), anchor=_HEADING)
    else:
        blocked.reply()
    # The app opens no chat for a blocked first prompt, so the next prompt starts one.
    session.chat("next", "agents", _NEXT_PROMPT).reply()
    session.settle(5)


def _wait_for(run: AppRun[CursorAnswerLine]) -> bool:
    """The hook answered a prompt, and the agent then ran the next prompt's command."""
    after = lines_after(answer_lines(run.lines), lambda line: line.answers("beforeSubmitPrompt"))
    return any(line.runs("probe-after-block") for line in after)


def _assertion(run: AppRun[CursorAnswerLine]) -> JsonValue:
    """Whether the prompt was blocked, by the app's word and by its command never running, and
    whether the app showed the hook's message; null when nothing was blocked."""
    ran = any(line.runs("probe-blocked-ran") for line in answer_lines(run.lines))
    return {
        "blocked": run.chat(_BLOCKED).blocked and not ran,
        "message_shown": run.shown(_AFTER_BLOCK, _REASON),
    }


PROBE = CursorAppProbe(
    steps=_steps,
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    models=(("Grok 4.7 High", "Grok 4.7 High Fast"),),
    limits=Limits(chats=2, messages=2),
    needs=(DriverAbility.ALLOW_BLOCKED, DriverAbility.TEXTS),
)
