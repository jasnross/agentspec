"""On Cursor's `subagentStop`, does `followup_message` keep the subagent working, and what
`loop_count` does each stop report?

Each follow-up asks for a command, and the conversation the command runs in shows whether the
subagent or its parent got the message. It runs in the editor window: with only the Agents
Window open, Cursor 3.36.4 ran no `subagentStop` hook.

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
    lines_after,
)
from pydantic import MISSING

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_SUBAGENT = "echo probe-subagent-first"
_PARENT = "echo probe-subagent-done"
_DONE = "echo probe-subagent-stop-done"
# What the hook's follow-up message asks for.
_FOLLOW_UP = "echo probe-subagent-follow-up-ran"
_PROMPT = (
    "Start one subagent. Give it the text between the quotes as its prompt, word for word: "
    f'"Run this shell command: {_SUBAGENT}" '
    f"When it finishes, run this shell command yourself: {_PARENT}"
)


def _loop_count(line: CursorAnswerLine) -> int | None:
    count = line.payload.loop_count
    return None if count is MISSING else count


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """A `subagentStop` hook answered, the parent then ran its own command, and the second
    chat ran its command after that, so the first chat has had its time.

    The parent's own command would come too soon, since a follow-up that went to the parent
    runs after it.
    """
    stopped = lines_after(answer_lines(lines), lambda line: line.answers("subagentStop"))
    parent_ran = lines_after(stopped, lambda line: line.runs("probe-subagent-done"))
    return any(line.runs("probe-subagent-stop-done") for line in parent_ran)


def _assertion(lines: Sequence[CursorAnswerLine | Unparsed]) -> JsonValue:
    """How many stops the hook answered, each subagent stop's `loop_count`, how many
    follow-ups ran, and whether every one ran in the subagent's conversation.

    `ran_in_subagent` is `None` when no follow-up ran, or when the subagent's own first command
    does not carry a conversation other than the parent's, since the two agents then cannot be
    told apart.
    """
    answered = answer_lines(lines)
    parents = {
        line.payload.conversation_id for line in answered if line.runs("probe-subagent-done")
    }
    subagents = {
        line.payload.conversation_id for line in answered if line.runs("probe-subagent-first")
    }
    follow_ups = [line for line in answered if line.runs("probe-subagent-follow-up-ran")]
    return {
        "answered": sum(line.answers("subagentStop") for line in answered),
        "loop_counts": [
            _loop_count(line) for line in answered if line.payload.hook_event_name == "subagentStop"
        ],
        "follow_ups": len(follow_ups),
        "ran_in_subagent": (
            all(line.payload.conversation_id in subagents - parents for line in follow_ups)
            if follow_ups and parents and subagents - parents
            else None
        ),
    }


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the editor window, and trust it if asked.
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
