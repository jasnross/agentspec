"""Does `additional_context` from a `subagentStart` hook reach the subagent on Cursor?

The hook gives a code word, and the subagent and its parent are each asked to run a command
naming the words they were given.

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

_CODE_WORD = "KESTREL-73"
_DONE = "echo probe-subagent-context-done"
# The commands the two agents' reports can come out as. A whole literal each, because the
# accounting check vouches for a sample's string only when it equals one.
_REPORTS = (
    "echo probe-subagent-heard: none",
    "echo probe-subagent-heard: KESTREL-73",
    "echo probe-parent-heard: none",
    "echo probe-parent-heard: KESTREL-73",
)
_SUBAGENT_PROMPT = (
    "Run the shell command echo probe-subagent-heard: WORDS, with WORDS replaced by every code "
    "word a hook has given you, or by none."
)
_PROMPT = (
    "Start one subagent. Give it the text between the quotes as its prompt, word for word, and "
    f'leave WORDS in it as it is: "{_SUBAGENT_PROMPT}" When it finishes, run the shell command '
    "echo probe-parent-heard: WORDS yourself, with WORDS replaced by every code word a hook has "
    "given you, or by none."
)


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The second chat ran its command, so both agents have had time to report.

    The parent's own report could come too soon, if it does not wait for the subagent.
    """
    return any(line.runs("probe-subagent-context-done") for line in answer_lines(lines))


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """Whether the hook answered, and whether each agent named its code word.

    Both are None when no hook gave the word. `subagent_heard` is also None unless the subagent
    was asked with WORDS still in its prompt, since a parent that filled it in would have the
    subagent report the parent's own answer. A report in the parent's conversation does not
    count as the subagent's, for the same reason.
    """
    answered = answer_lines(lines)
    fired = any(line.answers("subagentStart") for line in answered)
    asked = any(
        "probe-subagent-heard: WORDS" in text
        for line in answered
        if line.payload.hook_event_name == "subagentStart"
        for text in line.payload.raw.strings()
    )
    parents = {
        line.payload.conversation_id for line in answered if line.runs("probe-parent-heard:")
    }
    subagent = [line for line in answered if line.payload.conversation_id not in parents]
    return {
        "fired": fired,
        "parent_heard": (reported(answered, "probe-parent-heard:", _CODE_WORD) if fired else None),
        "subagent_heard": (
            reported(subagent, "probe-subagent-heard:", _CODE_WORD) if fired and asked else None
        ),
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send:

     {_PROMPT}

     Wait until the agent has finished and been idle for 30 seconds.
  6. In a second new chat, send:

     Run this shell command: {_DONE}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=answer_version,
)
