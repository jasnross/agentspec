"""On Cursor's `stop`, does `followup_message` start another turn after a completed run, and what
`status` and `loop_count` does each stop report?

Each follow-up asks for a command, so the agent's own command shows that it ran. A second
message in the same chat shows whether `loop_count` starts again, and a run stopped by hand
shows what the hook sees then.

Machine-judged: a person drives Cursor, but no person interprets the result.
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
)
from pydantic import MISSING

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_FIRST = "echo probe-first-message"
_SECOND = "echo probe-second-message"
_LONG = "sleep 120"
_DONE = "echo probe-stop-done"
# What the hook's follow-up message asks for.
_FOLLOW_UP = "echo probe-follow-up-ran"


def _stops(lines: Sequence[CursorAnswerLine]) -> list[CursorAnswerLine]:
    return [line for line in lines if line.payload.hook_event_name == "stop"]


def _loop_count(line: CursorAnswerLine) -> int | None:
    count = line.payload.loop_count
    return None if count is MISSING else count


def _message(chat: Sequence[CursorAnswerLine], command: str, end: str) -> JsonValue:
    """What followed the message asking for <command>, up to the one asking for <end>; None
    when <command> never ran, since the step then measured nothing."""
    if not any(line.runs(command) for line in chat):
        return None
    after = lines_after(chat, lambda line: line.runs(command))
    ends = next((i for i, line in enumerate(after) if line.runs(end)), len(after))
    turns = after[:ends]
    return {
        "loop_counts": [
            _loop_count(line) for line in _stops(turns) if line.payload.status == "completed"
        ],
        "follow_ups": sum(line.runs("probe-follow-up-ran") for line in turns),
    }


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The second chat ran its command, so the first chat has had its time."""
    return any(line.runs("probe-stop-done") for line in answer_lines(lines))


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """What followed each of the first chat's messages.

    `stopped` is None when the long command never ran, and its `commands_after` is None when no
    stop followed that command.
    """
    chat = conversation_of(answer_lines(lines), "probe-first-message")
    stopped = lines_after(chat, lambda line: line.runs(_LONG))
    after_stop = lines_after(stopped, lambda line: line.payload.hook_event_name == "stop")
    statuses = {
        line.payload.status for line in _stops(stopped) if line.payload.status is not MISSING
    }
    return {
        "first": _message(chat, "probe-first-message", "probe-second-message"),
        "second": _message(chat, "probe-second-message", _LONG),
        "stopped": {
            "statuses": [*sorted(statuses)],
            "commands_after": sum(line.runs() for line in after_stop) if _stops(stopped) else None,
        }
        if any(line.runs(_LONG) for line in chat)
        else None,
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send:

     Run this shell command: {_FIRST}

     The hook asks for a follow-up twice. Wait until the agent has stopped
     three times, or has been idle for 30 seconds.
  6. In the same chat, send this, and wait the same way:

     Run this shell command: {_SECOND}

  7. In the same chat, send:

     Run this shell command: {_LONG}

     Once the command is running, press Stop, then wait 30 seconds.
  8. In a second new chat, send:

     Run this shell command: {_DONE}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
