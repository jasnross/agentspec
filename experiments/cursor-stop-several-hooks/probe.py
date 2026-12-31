"""When two `stop` hooks answer at once on Cursor, whose `followup_message` arrives?

Two entries on `stop` reach the same hook under the cases `first` and `second`, and each
answers with a command naming its case, so the agent's own command shows whose message it got.

`preToolUse` registers the same two commands, because the Agents Window runs a project's hook
command only once the user has approved it, and can ask only while the agent is working. A
command seen first on `stop`, after the agent has finished, is skipped without a word.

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
)

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_START = "echo probe-several-start"
_DONE = "echo probe-several-done"
# What each case's follow-up message asks for.
_FOLLOW_UPS = {"first": "echo probe-from-first", "second": "echo probe-from-second"}


def _answered(lines: Sequence[CursorAnswerLine]) -> set[str]:
    """The cases that answered a stop in the first chat."""
    chat = conversation_of(lines, "probe-several-start")
    return {line.case for line in chat if line.answers("stop")}


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """Both `stop` hooks answered in the first chat, and the second chat ran its command, so
    the first chat has had its time."""
    answered = answer_lines(lines)
    return _answered(answered) == set(_FOLLOW_UPS) and any(
        line.runs("probe-several-done") for line in answered
    )


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """The cases that answered in the first chat, and those whose command the agent ran."""
    chat = conversation_of(answer_lines(lines), "probe-several-start")
    return {
        "answered": [*sorted(_answered(chat))],
        "ran": [
            case
            for case in sorted(_FOLLOW_UPS)
            if any(line.runs(f"probe-from-{case}") for line in chat)
        ],
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked. Do not also
     open it in an editor window, which would then run the hooks itself.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send:

     Run this shell command: {_START}

     The hooks may start it again once or twice. Wait until it has been idle
     for 30 seconds.
  6. In a second new chat, send:

     Run this shell command: {_DONE}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
