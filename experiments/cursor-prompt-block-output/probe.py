"""When a `beforeSubmitPrompt` hook answers `continue: false` with a `user_message`, is the
prompt blocked, and is the message shown?

Human-judged: only a person sees whether the app shows the message. The capture proves that
the hook answered, and that the chat went on to a prompt the hook let through.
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

# Whole literals, because the accounting check vouches for a sample's prompt only when it
# equals one.
_BLOCKED_PROMPT = "probe-block-this-prompt. Run this shell command: echo probe-blocked-ran"
_NEXT_PROMPT = "Run this shell command: echo probe-after-block"

# The commands those prompts dictate, for the same check.
_COMMANDS = ("echo probe-blocked-ran", "echo probe-after-block")


def _wait_for(lines: Sequence[CaptureLine[CursorAnswerLine]]) -> bool:
    """The hook blocked a prompt, and the agent then ran the next prompt's command."""
    after = lines_after(answer_lines(lines), lambda line: line.answers("beforeSubmitPrompt"))
    return any(line.runs("probe-after-block") for line in after)


PROBE = ManualProbe(
    instructions=f"""
  1. Open that directory in the Agents Window, and trust it if asked.
  2. Fully quit and reopen the app. It reads .cursor/hooks.json at start.
  3. Choose a Grok model or Composer 2.5 for every chat below.
  4. Approve each hook and each command the app asks about. Start each chat below in
     that directory.
  5. In a new chat, send:

     {_BLOCKED_PROMPT}

     Note whether the agent answers it, and whether the app shows a message
     holding KESTREL-41.
  6. In the same chat, clear the message box if it still holds that text, then
     send:

     {_NEXT_PROMPT}
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorAnswerLine,
    wait_for=_wait_for,
    capture_version=answer_version,
)
