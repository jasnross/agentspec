"""The Claude and Cursor hook payload models a manual probe parses its capture into."""

import pytest
from probe_harness.models.claude_hook import ClaudeHookPayload
from probe_harness.models.cursor_hook import (
    CursorAnswerLine,
    CursorArgvEnvelope,
    CursorHookPayload,
    CursorMatcherEnvelope,
    CursorToolPayload,
    UnparsedPayload,
    conversation_of,
    cursor_version,
    lines_after,
    reported,
)
from pydantic import MISSING, ValidationError

CURSOR = {"hook_event_name": "sessionStart", "conversation_id": "c1", "cursor_version": "3.0.1"}


def test_a_claude_payload_carries_source_only_when_the_event_does() -> None:
    assert (
        ClaudeHookPayload.model_validate({"hook_event_name": "UserPromptSubmit"}).source is MISSING
    )
    start = ClaudeHookPayload.model_validate(
        {"hook_event_name": "SessionStart", "source": "resume"}
    )
    assert start.source == "resume"


def test_a_cursor_payload_without_its_conversation_is_refused() -> None:
    with pytest.raises(ValidationError):
        CursorHookPayload.model_validate({"hook_event_name": "sessionStart", "cursor_version": "3"})


def test_an_argv_envelope_holds_its_arguments_around_a_cursor_payload() -> None:
    envelope = CursorArgvEnvelope.model_validate(
        {
            "case": None,
            "argv0": "/tmp/dump-hook.sh",
            "argc": 0,
            "argv": [],
            "probe_env": "",
            "payload": {**CURSOR, "hook_event_name": "beforeSubmitPrompt"},
        }
    )
    assert envelope.case is None
    assert isinstance(envelope.payload, CursorHookPayload)
    assert envelope.payload.conversation_id == "c1"


def test_an_argv_envelope_accepts_the_stand_in_for_a_payload_that_was_not_json() -> None:
    # The hook writes `{"unparsed": <raw>}` for an empty or non-object stdin, so the line's
    # argv still counts rather than costing the capture.
    envelope = CursorArgvEnvelope.model_validate(
        {
            "case": "split",
            "argv0": "/tmp/dump-hook.sh",
            "argc": 3,
            "argv": ["split", "alpha", "beta"],
            "probe_env": "",
            "payload": {"unparsed": ""},
        }
    )
    assert envelope.payload == UnparsedPayload(unparsed="")


def test_a_matcher_envelope_holds_a_tool_payload_or_that_of_a_session_start() -> None:
    call = {**CURSOR, "hook_event_name": "preToolUse", "tool_name": "Shell", "tool_input": {}}
    tool = CursorMatcherEnvelope.model_validate({"case": "project", "payload": call})
    start = CursorMatcherEnvelope.model_validate({"case": "project", "payload": CURSOR})
    assert isinstance(tool.payload, CursorToolPayload)
    assert isinstance(start.payload, CursorHookPayload)


def test_a_matcher_envelope_refuses_a_tool_event_without_the_tool_s_name() -> None:
    call = {**CURSOR, "hook_event_name": "preToolUse", "tool_input": {}}
    with pytest.raises(ValidationError, match="tool_name"):
        CursorMatcherEnvelope.model_validate({"case": "any", "payload": call})


def test_cursor_version_is_the_first_version_or_none() -> None:
    assert cursor_version(["3.0.1", "3.0.2"]) == "3.0.1"
    assert cursor_version([]) is None


def _answer_line(event: str, conversation: str = "c1", **fields: object) -> CursorAnswerLine:
    payload = {**CURSOR, "hook_event_name": event, "conversation_id": conversation, **fields}
    return CursorAnswerLine.model_validate({"case": "", "answered": False, "payload": payload})


def test_only_a_shell_call_before_it_runs_counts_as_a_command() -> None:
    command = {"command": "echo probe-ran", "cwd": ""}
    assert _answer_line("preToolUse", tool_input=command).runs("probe-ran")
    assert not _answer_line("preToolUse", tool_input=command).runs("probe-other")
    assert not _answer_line("postToolUse", tool_input=command).runs("probe-ran")
    # A subagent tool's prompt dictates the command before anything runs it.
    task = {"prompt": "Run this shell command: echo probe-ran"}
    assert not _answer_line("preToolUse", tool_input=task).runs("probe-ran")
    assert not _answer_line("stop").runs()


def test_a_conversation_is_found_by_the_command_it_ran_first() -> None:
    ran = {"tool_input": {"command": "echo probe-ran"}}
    other = _answer_line("stop", "c1")
    first = _answer_line("preToolUse", "c2", **ran)
    after = _answer_line("stop", "c2")
    lines = [other, first, _answer_line("preToolUse", "c1", **ran), after]
    assert conversation_of(lines, "probe-ran") == [first, after]
    assert conversation_of(lines, "probe-never-ran") == []


def test_the_lines_after_one_that_never_came_are_none() -> None:
    lines = [_answer_line("stop"), _answer_line("sessionEnd"), _answer_line("stop")]
    assert lines_after(lines, lambda line: line.payload.hook_event_name == "sessionEnd") == [
        lines[2]
    ]
    assert lines_after(lines, lambda line: line.payload.hook_event_name == "preCompact") == []


@pytest.mark.parametrize(
    ("command", "heard"),
    [
        ("echo probe-heard: KESTREL-1", True),
        ("echo probe-heard: none", False),
        # The other hook's word shows the agent answered, and left this one out.
        ("echo probe-heard: HERON-2", False),
        ('echo "probe-heard: KESTREL-1"', True),
        ("echo probe-heard: 'none'", False),
        ("echo 'probe-heard:' None", False),
        ("echo probe-heard: WORDS", None),
        ("echo probe-other: KESTREL-1", None),
    ],
)
def test_a_code_word_counts_as_unheard_only_when_the_agent_answered(
    command: str, heard: bool | None
) -> None:
    lines = [_answer_line("preToolUse", tool_input={"command": command})]
    assert reported(lines, "probe-heard:", "KESTREL-1", "HERON-2") is heard
