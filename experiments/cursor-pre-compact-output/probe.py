"""Does Cursor act on a deny or on added context from a `preCompact` hook?

The hook denies every compaction. Cursor sets `is_first_compaction` from the summaries it has
stored, so `false` on the second one shows that the first went ahead. The chat's last message
asks the agent to run a command naming the code words it was given.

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
    reported,
)
from pydantic import MISSING

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_FIRST = "echo probe-compact-first"
_SECOND = "echo probe-compact-second"
# The commands the last message can come out as.
_REPORTS = ("echo probe-compact-heard: none", "echo probe-compact-heard: KESTREL-84")
_REPORT_PROMPT = (
    "Run the shell command echo probe-compact-heard: WORDS, with WORDS replaced by every code "
    "word a hook has given you, or by none."
)


def _is_first(line: CursorAnswerLine) -> bool | None:
    first = line.payload.is_first_compaction
    return None if first is MISSING else first


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The agent ran the last message's command."""
    return any(line.runs("probe-compact-heard:") for line in answer_lines(lines))


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """Each compaction's `is_first_compaction`, in order, and whether the agent named the
    hook's code word; None when no hook gave one or the report shows neither."""
    answered = answer_lines(lines)
    return {
        "first_compaction": [
            _is_first(line) for line in answered if line.payload.hook_event_name == "preCompact"
        ],
        "heard": (
            reported(answered, "probe-compact-heard:", "KESTREL-84")
            if any(line.answers("preCompact") for line in answered)
            else None
        ),
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send these one at a time, waiting for each to finish:

     Run this shell command: {_FIRST}

     /summarize

     Run this shell command: {_SECOND}

     /summarize

     {_REPORT_PROMPT}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
