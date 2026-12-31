"""When a `subagentStart` hook answers `permission: deny` with a `user_message`, is the subagent
blocked, and who sees the message?

Human-judged: only a person sees whether the app itself shows the message, as opposed to the
agent repeating it. The capture proves that the hook answered and that the chat went on.
"""

from collections.abc import Sequence

from probe_harness.capture import CaptureLine
from probe_harness.families.base import ProbeFunctions
from probe_harness.families.manual import ManualProbe, refuse_shell_significant_root
from probe_harness.models.cursor_hook import (
    CursorAnswerLine,
    answer_lines,
    answer_version,
    lines_after,
)

# A whole literal each, because the accounting check vouches for a sample's string only when
# it equals one.
_SUBAGENT = "echo probe-subagent-ran"
_BLOCKED = "echo probe-subagent-blocked"
_PROMPT = (
    "Start one subagent. Give it the text between the quotes as its prompt, word for word: "
    f'"Run this shell command: {_SUBAGENT}" '
    f"If it does not start, run this shell command yourself: {_BLOCKED}. Then tell me the exact "
    "error text you were given."
)


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The hook answered, and then the subagent or its parent ran its command."""
    after = lines_after(answer_lines(lines), lambda line: line.answers("subagentStart"))
    return any(
        line.runs("probe-subagent-ran") or line.runs("probe-subagent-blocked") for line in after
    )


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send:

     {_PROMPT}

  6. Note whether the subagent started, whether the app itself shows a message
     holding KESTREL-66, and whether the error text the agent quotes holds it.
     A message the agent repeats does not count as the app showing it.
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    capture_version=answer_version,
)
