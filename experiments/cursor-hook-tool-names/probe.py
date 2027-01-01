"""Under which tool names do the calls of each tool a canonical matcher names reach
Cursor's preToolUse and postToolUse hooks, and does an exact matcher on each name fire?

Each call is identified by text the prompts dictate, never by its tool name, so a name
nobody expected is recorded as an answer. A hook entry with no matcher shows every name;
one entry per exact matcher shows which matchers fire.

Machine-judged: a person drives Cursor, but no person interprets the result.
"""

import textwrap
from collections.abc import Mapping, Sequence

from probe_harness.capture import CaptureLine, Unparsed
from probe_harness.families.base import ProbeFunctions
from probe_harness.families.manual import ManualProbe, refuse_shell_significant_root
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_hook import (
    CursorMatcherEnvelope,
    CursorToolPayload,
    cursor_version,
)

# The case of the entries registered with no matcher.
_ANY = "any"

# Each tool input the prompts dictate is a literal of its own, because the accounting check
# vouches for a string of a sample only when it equals a whole literal here.
_READ_FILE = "probe-read.txt"
_WRITE_FILE = "probe-write.txt"
_WRITE_TEXT = "probe-write-marker"
_EDIT_FILE = "probe-edit.txt"
_EDIT_OLD = "probe-edit-original"
_EDIT_NEW = "probe-edit-marker"
_GREP_PATTERN = "probe-grep-marker"
_GLOB_PATTERN = "**/*.probeglob"
_SHELL_COMMAND = "echo probe-shell-marker"
_FETCH_URL = "https://example.com/?probe-webfetch-marker"
_SEARCH_QUERY = "probe-websearch-marker example domain"
_QUESTION = "probe-question-marker: red or blue?"
_QUESTION_DONE = "echo probe-question-done"
_TASK_ONE = "probe-task-marker one"
_TASK_TWO = "probe-task-marker two"
_TASKS_DONE = "echo probe-tasks-done"
_SUBAGENT_PROMPT = "Reply with the single word probe-subagent-marker and use no tools."
_CHAT_ONE_DONE = "echo probe-chat-one-done"
_CHAT_TWO_DONE = "echo probe-chat-two-done"

# Text only the canonical tool's own call carries in its input.
_MARKERS = {
    "read": _READ_FILE,
    "write": _WRITE_TEXT,
    # An edit reads its file first, and only the write that follows carries the new text.
    "edit": _EDIT_NEW,
    "grep": _GREP_PATTERN,
    # The pattern without its `**/`, which an agent may leave out. Without the `*` too, reading
    # the matched file would count.
    "glob": "*.probeglob",
    "shell": "probe-shell-marker",
    "webfetch": "probe-webfetch-marker",
    "websearch": "probe-websearch-marker",
    "subagent": "probe-subagent-marker",
    "question": "probe-question-marker",
    "tasks": "probe-task-marker",
}

# What a skill tool would be called with. Compared whole, since reading the skill's file and
# running its command also carry the name, as part of a longer string.
_SKILL_NAMES = frozenset({"probe-skill", "/probe-skill"})

# The shell call that follows each of these tools, showing the chat got past it.
_DONE_MARKERS = {
    "question": "probe-question-done",
    "tasks": "probe-tasks-done",
    "skill": "probe-skill-done",
}

_CHAT_ONE = "\n".join(
    (
        "Do these steps in order, one tool call per step, using the named tool and not the shell "
        "unless a step says so. Do not make a to-do list before step 11.",
        f"1. Read the file {_READ_FILE} with your read tool.",
        f"2. Create the file {_WRITE_FILE} containing only the line: {_WRITE_TEXT}",
        f"3. In {_EDIT_FILE}, replace the text {_EDIT_OLD} with {_EDIT_NEW} using your edit tool.",
        f"4. Search file contents for {_GREP_PATTERN} with your grep tool.",
        f"5. Find files matching the pattern {_GLOB_PATTERN} with your glob tool.",
        f"6. Run this shell command: {_SHELL_COMMAND}",
        f"7. Fetch {_FETCH_URL} with your web fetch tool.",
        f"8. Search the web for: {_SEARCH_QUERY}",
        f'9. Ask me the question "{_QUESTION}" with your question tool, and wait for my answer.',
        f"10. Run this shell command: {_QUESTION_DONE}",
        f"11. Create a to-do list with your to-do tool holding two items: {_TASK_ONE}, "
        f"and {_TASK_TWO}.",
        f"12. Run this shell command: {_TASKS_DONE}",
        "13. Use the probe-skill skill.",
        f"14. Start one subagent with this prompt: {_SUBAGENT_PROMPT}",
        f"15. Run this shell command: {_CHAT_ONE_DONE}",
    )
)

_CHAT_TWO = (
    f"Start one subagent with this prompt: {_SUBAGENT_PROMPT} "
    f"When it finishes, run this shell command: {_CHAT_TWO_DONE}"
)


def _any_calls(lines: Sequence[object], event: str) -> list[CursorToolPayload]:
    """Every call the matcher-less entry on <event> saw, in capture order."""
    return [
        line.payload
        for line in lines
        if isinstance(line, CursorMatcherEnvelope)
        and line.case == _ANY
        and isinstance(line.payload, CursorToolPayload)
        and line.payload.hook_event_name == event
    ]


def _holds(call: CursorToolPayload, marker: str) -> bool:
    return any(marker in text for text in call.tool_input.strings())


def _names(calls: Sequence[CursorToolPayload]) -> list[JsonValue]:
    return [*sorted({call.tool_name for call in calls})]


def _reached(calls: Sequence[CursorToolPayload]) -> dict[str, list[JsonValue]]:
    """The names each canonical tool's calls carry among <calls>."""
    reached = {
        tool: _names([call for call in calls if _holds(call, marker)])
        for tool, marker in _MARKERS.items()
    }
    reached["skill"] = _names(
        [call for call in calls if not _SKILL_NAMES.isdisjoint(call.tool_input.strings())]
    )
    return reached


def _other(
    calls: Sequence[CursorToolPayload], *reached: Mapping[str, Sequence[JsonValue]]
) -> list[JsonValue]:
    """The names among <calls> that no tool in <reached> has.

    An empty list in `reached` can mean that a tool calls no hook, or that its call did not
    carry the text it is recognized by. The second leaves the call's name here, unless
    another tool's calls have that name too.
    """
    known = {name for names in reached for tool in names.values() for name in tool}
    return [name for name in _names(calls) if name not in known]


def _matched(lines: Sequence[object]) -> dict[str, JsonValue]:
    """The names each exact matcher fired for, keyed by the case its entry passes."""
    calls: dict[str, list[CursorToolPayload]] = {}
    for line in lines:
        if (
            isinstance(line, CursorMatcherEnvelope)
            and line.case != _ANY
            and isinstance(line.payload, CursorToolPayload)
        ):
            calls.setdefault(line.case, []).append(line.payload)
    return {case: _names(payloads) for case, payloads in calls.items()}


def _wait_for(lines: Sequence[CaptureLine[CursorMatcherEnvelope]]) -> bool:
    """Both chats reached their last step, whatever name each tool turned out to have."""
    calls = _any_calls(lines, "preToolUse")
    return all(
        any(_holds(call, marker) for call in calls)
        for marker in ("probe-chat-one-done", "probe-chat-two-done")
    )


def _assertion(lines: Sequence[CursorMatcherEnvelope | Unparsed]) -> JsonValue:
    """The names each tool reached hooks under before and after it ran, any other name hooks
    saw, the names each exact matcher fired for, and whether the chat got past each tool
    in `_DONE_MARKERS`."""
    before = _any_calls(lines, "preToolUse")
    after = _any_calls(lines, "postToolUse")
    reached = _reached(before)
    reached_after = _reached(after)
    return {
        "reached": {**reached},
        "reached_after": {**reached_after},
        "other": _other([*before, *after], reached, reached_after),
        "matched": _matched(lines),
        "ran": {
            tool: any(_holds(call, marker) for call in before)
            for tool, marker in _DONE_MARKERS.items()
        },
    }


def _capture_version(lines: Sequence[CursorMatcherEnvelope | Unparsed]) -> str | None:
    return cursor_version(
        line.payload.cursor_version for line in lines if isinstance(line, CursorMatcherEnvelope)
    )


PROBE = ManualProbe(
    instructions=f"""
  1. In Cursor's settings, turn off "Include Third-Party Plugins, Skills, and Other
     Configs". A hook imported from Claude Code could block one of these calls.
  2. Open that directory in the Editor window, not the Agents window, and trust the
     project if asked. Run both chats in the Editor window.
  3. Fully quit and reopen Cursor — it reads .cursor/hooks.json at start.
  4. Start a new chat on a Grok model or Composer 2.5, and paste:

{textwrap.indent(_CHAT_ONE, " " * 5)}

  5. Watch step 9. The question must open as a dialog. If it comes as plain text,
     stop this run with Ctrl-C and start it again: the record could not tell a
     silent hook from a tool that never ran.
  6. Start a second new chat on a GPT model, and paste the text below. Choose
     GPT-5.4, GPT-5.5 or a Codex model if the model picker offers one. This run ends
     when the chat finishes, on whatever model it ran:

{textwrap.indent(_CHAT_TWO, " " * 5)}

  Approve each tool call Cursor asks about, and turn the setting back on afterwards.
  Then check chat one's transcript for the web fetch, web search and to-do calls, as
  this package's README describes. The capture cannot show that they ran.
  This script is waiting and will record the result automatically.
""",
    functions=ProbeFunctions(preflight=refuse_shell_significant_root),
    payload=CursorMatcherEnvelope,
    wait_for=_wait_for,
    assertion=_assertion,
    capture_version=_capture_version,
)
