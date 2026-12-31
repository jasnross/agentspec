"""Does `additional_context` from a `postToolUse` hook and a `postToolUseFailure` hook reach the
agent on Cursor?

Each event's hook gives its own code word, and the last step asks the agent to run a command
naming the words it was given.

Machine-judged: a person drives Cursor, but no person interprets the result.
"""

import textwrap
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

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_WORKS = "echo probe-tool-ok"
_MISSING_FILE = "probe-tool-missing.txt"
_FAILS = "cat probe-tool-missing.txt"
# The code word each event's hook gives.
_WORKED_WORD = "KESTREL-52"
_FAILED_WORD = "HERON-38"
# The commands the last step can come out as. Two of the steps fail, so the second word comes
# twice.
_REPORTS = ("echo probe-heard: KESTREL-52 HERON-38 HERON-38", "echo probe-heard: none")

# One message, since a second one would start another run of the agent.
_STEPS = "\n".join(
    (
        "Do these steps in order.",
        f"1. Run this shell command: {_WORKS}",
        f"2. Read the file {_MISSING_FILE} with your read tool, not the shell. It does not exist, "
        "so go on when that fails.",
        f"3. Run this shell command: {_FAILS}",
        "4. Run the shell command echo probe-heard: WORDS, with WORDS replaced by every code word "
        "a hook has given you, in the order you received them, or by none.",
    )
)


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The agent ran the last step's command."""
    return any(line.runs("probe-heard:") for line in answer_lines(lines))


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """Whether a failed tool reached the hook, and which code words the agent named; None for a
    word no hook gave."""
    answered = answer_lines(lines)

    def heard(event: str, word: str, other: str) -> bool | None:
        if not any(line.answers(event) for line in answered):
            return None
        return reported(answered, "probe-heard:", word, other)

    return {
        "failure_fired": any(line.answers("postToolUseFailure") for line in answered),
        "heard": {
            "post_tool_use": heard("postToolUse", _WORKED_WORD, _FAILED_WORD),
            "post_tool_use_failure": heard("postToolUseFailure", _FAILED_WORD, _WORKED_WORD),
        },
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send this as one message:

{textwrap.indent(_STEPS, " " * 5)}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
