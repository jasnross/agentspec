"""Does Cursor act on a deny or on added context from a `sessionEnd` hook?

The hook denies the end of a chat closed by hand, and a second chat is asked to run a command
naming the code words it was given. It runs in the editor window, whose code fires
`sessionEnd`.

Machine-judged, apart from one observation. A chat kept open but idle would leave no line, so
the person says whether its tab closed, and the README records it.
"""

from collections.abc import Sequence

from probe_harness.capture import CaptureLine, Unparsed
from probe_harness.families.base import ProbeFunctions
from probe_harness.families.manual import ManualProbe, refuse_shell_significant_root
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import (
    CursorAnswerLine,
    answer_lines,
    answer_version,
    conversation_of,
    lines_after,
    reported,
)
from pydantic import MISSING

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_FIRST = "echo probe-session-first"
# The commands the second chat's message can come out as.
_REPORTS = ("echo probe-session-heard: none", "echo probe-session-heard: KESTREL-95")
_REPORT_PROMPT = (
    "Run the shell command echo probe-session-heard: WORDS, with WORDS replaced by every code "
    "word a hook has given you, or by none."
)


def _ended(line: CursorAnswerLine) -> bool:
    return line.payload.hook_event_name == "sessionEnd"


def _reason(line: CursorAnswerLine) -> str | None:
    reason = line.payload.reason
    return None if reason is MISSING else reason


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """A session's end was answered, and a chat then ran the second message's command."""
    after = lines_after(answer_lines(lines), lambda line: line.answers("sessionEnd"))
    return any(line.runs("probe-session-heard:") for line in after)


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """Why the first chat ended, how many lines it left after that, and whether the second
    chat named the hook's code word; None for what the capture does not show."""
    answered = answer_lines(lines)
    chat = conversation_of(answered, "probe-session-first")
    ends = [line for line in chat if _ended(line)]
    return {
        "reasons": [_reason(line) for line in ends],
        "lines_after": len(lines_after(chat, _ended)) if ends else None,
        "heard": reported(answered, "probe-session-heard:", "KESTREL-95"),
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the editor window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send this, and wait for the agent to finish:

     Run this shell command: {_FIRST}

  6. Close that chat's tab. Note whether the tab closed and stayed closed.
  7. In a new chat, send:

     {_REPORT_PROMPT}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
