"""The sessions `cursor-subagent-identity` refuses to record.

Each case makes one slip in the committed sample that gives `expected`. The probe would
otherwise record the slip as a change in Cursor.
"""

import copy
from collections.abc import Callable
from typing import Any

import pytest
from probe_harness.contract import ExpectedAssertion, parse_sample_file
from probe_harness.families import load_package
from probe_harness.families.base import GateFailure
from probe_harness.families.cursor_app import CursorAppProbe, parse_sample
from probe_harness.models.cursor_hook import CursorSubagentPayload
from probe_harness.models.cursor_session import AppRun

from tests.conftest import EXPERIMENTS_DIR

PACKAGE = EXPERIMENTS_DIR / "cursor-subagent-identity"

# The one that gives `expected`.
SAMPLE = PACKAGE / "samples" / "confirming.json"

type Payload = dict[str, Any]
type Edit = Callable[[list[Payload]], None]

SUBAGENT_COMMANDS = ["echo probe-outer-ran", "ls probe-missing-file", "echo probe-inner-ran"]
WINDOW_STARTS = ["echo probe-agents-window-start", "echo probe-editor-window-start"]
EDITOR_APPROVAL = "echo probe-approve-editor-hooks"


def judged(edit: Edit) -> tuple[CursorAppProbe[Any], AppRun[Any]]:
    """The probe, and <SAMPLE>'s run after <edit> to its lines."""
    definition, _ = load_package(PACKAGE)
    assert isinstance(definition, CursorAppProbe)
    document: Any = copy.deepcopy(parse_sample_file(SAMPLE).input)
    edit(document["lines"])
    return definition, parse_sample(document, "the edited sample", definition)


def refusal(edit: Edit) -> str:
    definition, run = judged(edit)
    assert definition.functions.judge is not None
    # A capture `wait_for` rejects never reaches the judge.
    assert definition.wait_for(run)
    with pytest.raises(GateFailure) as refused:
        definition.functions.judge(run)
    return " ".join(refused.value.lines)


def command(payload: Payload) -> str | None:
    tool_input = payload.get("tool_input")
    return tool_input.get("command") if isinstance(tool_input, dict) else None


def running(payloads: list[Payload], text: str, window: int) -> list[Payload]:
    """The payloads of the shell command <text> in the chat of <window>, 0 for the Agents
    Window's and 1 for the editor window's."""
    split = next(i for i, p in enumerate(payloads) if command(p) == WINDOW_STARTS[1])
    chat = payloads[split:] if window else payloads[:split]
    return [p for p in chat if command(p) == text]


def approvals_in(run: AppRun[Any]) -> list[CursorSubagentPayload]:
    """The start of the editor window's approval command, wherever <run> holds it."""
    return [
        line
        for line in run.lines
        if isinstance(line, CursorSubagentPayload) and line.runs(EDITOR_APPROVAL)
    ]


def is_event(payload: Payload, event: str, name: str) -> bool:
    return payload["hook_event_name"] == event and payload.get("subagent_type") == name


def launches_of(payloads: list[Payload], name: str, window: int) -> list[Payload]:
    """The payloads of the tool call that starts <name> in the chat of <window>."""
    split = next(i for i, p in enumerate(payloads) if command(p) == WINDOW_STARTS[1])
    chat = payloads[split:] if window else payloads[:split]
    launches = [p for p in chat if (p.get("tool_input") or {}).get("subagent_type") == name]
    assert launches
    return launches


def move_to(payload: Payload, runner: Payload) -> None:
    """Make <payload> an event of the agent that <runner> belongs to."""
    for key in ("conversation_id", "agent_id", "parent_agent_id"):
        payload.pop(key, None)
        if key in runner:
            payload[key] = runner[key]


def test_the_sample_is_accepted() -> None:
    definition, run = judged(lambda payloads: None)
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)


@pytest.mark.parametrize("window", [0, 1])
@pytest.mark.parametrize("text", SUBAGENT_COMMANDS)
def test_a_skipped_step_leaves_the_session_unfinished(text: str, window: int) -> None:
    def skip(payloads: list[Payload]) -> None:
        skipped = running(payloads, text, window)
        assert skipped
        payloads[:] = [p for p in payloads if p not in skipped]

    definition, run = judged(skip)
    assert not definition.wait_for(run)


def test_a_last_command_that_never_ran_leaves_the_session_unfinished() -> None:
    def skip(payloads: list[Payload]) -> None:
        done = running(payloads, "echo probe-agents-window-done", 0)
        assert done
        payloads[:] = [p for p in payloads if p not in done]

    definition, run = judged(skip)
    assert not definition.wait_for(run)


@pytest.mark.parametrize("name", ["id-outer", "id-inner"])
def test_a_missing_editor_window_stop_leaves_the_session_unfinished(name: str) -> None:
    def lose_the_stop(payloads: list[Payload]) -> None:
        stop = next(p for p in payloads if is_event(p, "subagentStop", name))
        payloads.remove(stop)

    definition, run = judged(lose_the_stop)
    assert not definition.wait_for(run)


def test_a_payload_the_hook_could_not_read_is_refused() -> None:
    assert "could not read 1 payload(s)" in refusal(lambda p: p.append({"unparsed": ""}))


@pytest.mark.parametrize("window", [0, 1])
def test_a_restarted_chat_is_refused(window: int) -> None:
    def restart(payloads: list[Payload]) -> None:
        first = running(payloads, WINDOW_STARTS[window], window)[0]
        payloads.insert(payloads.index(first), {**first, "conversation_id": "abandoned"})

    assert f"more than one chat ran `{WINDOW_STARTS[window]}`" in refusal(restart)


@pytest.mark.parametrize("name", ["id-outer", "id-inner"])
@pytest.mark.parametrize("window", [0, 1])
def test_a_subagent_started_twice_in_one_chat_is_refused(window: int, name: str) -> None:
    def start_again(payloads: list[Payload]) -> None:
        starts = [p for p in payloads if is_event(p, "subagentStart", name)]
        start = starts[-1] if window else starts[0]
        again = {**start, "subagent_id": "another-launch", "tool_call_id": "another-launch"}
        payloads.insert(payloads.index(start) + 1, again)

    assert f"started `{name}` 2 times" in refusal(start_again)


@pytest.mark.parametrize("name", ["id-outer", "id-inner"])
def test_a_start_hook_that_ran_twice_for_one_subagent_is_accepted(name: str) -> None:
    def repeat_the_hook(payloads: list[Payload]) -> None:
        start = [p for p in payloads if is_event(p, "subagentStart", name)][-1]
        payloads.insert(payloads.index(start) + 1, {**start})

    definition, run = judged(repeat_the_hook)
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)


@pytest.mark.parametrize("window", [0, 1])
@pytest.mark.parametrize("text", SUBAGENT_COMMANDS)
def test_a_step_run_by_the_main_agent_is_refused(text: str, window: int) -> None:
    def run_in_main(payloads: list[Payload]) -> None:
        main = running(payloads, WINDOW_STARTS[window], window)[0]
        for payload in running(payloads, text, window):
            move_to(payload, main)

    assert "did not each do their own" in refusal(run_in_main)


@pytest.mark.parametrize("window", [0, 1])
def test_an_inner_step_run_by_the_outer_subagent_is_refused(window: int) -> None:
    def run_in_outer(payloads: list[Payload]) -> None:
        outer = running(payloads, "echo probe-outer-ran", window)[0]
        for payload in running(payloads, "echo probe-inner-ran", window):
            move_to(payload, outer)

    assert "did not each do their own" in refusal(run_in_outer)


@pytest.mark.parametrize("window", [0, 1])
def test_an_inner_subagent_started_by_the_main_agent_is_refused(window: int) -> None:
    def start_from_main(payloads: list[Payload]) -> None:
        main = running(payloads, WINDOW_STARTS[window], window)[0]
        for payload in launches_of(payloads, "id-inner", window):
            move_to(payload, main)

    assert "did not each do their own" in refusal(start_from_main)


@pytest.mark.parametrize("name", ["id-outer", "id-inner"])
def test_steps_done_by_a_subagent_of_another_type_are_refused(name: str) -> None:
    # Only the Agents Window's chat can get this far: `wait_for` needs the editor window's
    # stops to be of the named types.
    def use_another_type(payloads: list[Payload]) -> None:
        for payload in launches_of(payloads, name, 0):
            payload["tool_input"]["subagent_type"] = "generalPurpose"
        start = next(p for p in payloads if is_event(p, "subagentStart", name))
        start["subagent_type"] = "generalPurpose"

    assert "did not each do their own" in refusal(use_another_type)


@pytest.mark.parametrize("window", [0, 1])
def test_a_failing_step_that_was_made_to_succeed_is_refused(window: int) -> None:
    def hide_the_failure(payloads: list[Payload]) -> None:
        for payload in running(payloads, "ls probe-missing-file", window):
            payload["tool_input"]["command"] = "ls probe-missing-file || true"

    assert "was run with more after it" in refusal(hide_the_failure)


def test_a_call_that_only_mentions_the_other_subagent_does_not_count_as_starting_it() -> None:
    def describe_as_the_other(payloads: list[Payload]) -> None:
        for payload in launches_of(payloads, "id-outer", 0):
            payload["tool_input"]["description"] = "id-inner"

    definition, run = judged(describe_as_the_other)
    assert definition.functions.judge is not None
    definition.functions.judge(run)


def test_a_failing_step_run_from_another_directory_is_accepted() -> None:
    def change_directory(payloads: list[Payload]) -> None:
        for payload in running(payloads, "ls probe-missing-file", 0):
            payload["tool_input"]["command"] = "cd /tmp && ls probe-missing-file"

    definition, run = judged(change_directory)
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)


def test_an_agents_window_chat_continued_in_the_editor_window_is_refused() -> None:
    def continue_the_chat(payloads: list[Payload]) -> None:
        main = running(payloads, WINDOW_STARTS[0], 0)[0]["conversation_id"]
        editor = running(payloads, WINDOW_STARTS[1], 1)[0]["conversation_id"]
        for payload in payloads:
            for key, value in payload.items():
                if value == editor:
                    payload[key] = main

    assert "continued the Agents Window's chat" in refusal(continue_the_chat)


def test_a_stop_that_arrives_in_the_other_windows_chat_is_refused() -> None:
    def stop_late(payloads: list[Payload]) -> None:
        main = running(payloads, WINDOW_STARTS[0], 0)[0]["conversation_id"]
        stop = next(p for p in payloads if p["hook_event_name"] == "subagentStop")
        payloads.append({**stop, "conversation_id": main, "parent_conversation_id": main})

    assert "stopped after the editor window's chat began" in refusal(stop_late)


def test_the_editor_window_s_approval_is_no_part_of_the_agents_window_s_chat() -> None:
    definition, run = judged(lambda payloads: None)
    approvals = approvals_in(run)
    # A real version, which the Agents Window's part would report if it held the approval.
    assert [line.cursor_version == "headless" for line in approvals] == [False]

    answer: Any = definition.assertion(run)

    assert answer["agents_window"]["sends_version"] is False


def test_a_capture_with_the_editor_window_s_approval_gives_the_expected_answer() -> None:
    definition, manifest = load_package(PACKAGE)
    assert isinstance(definition, CursorAppProbe)
    _, run = judged(lambda payloads: None)
    assert approvals_in(run)

    assert isinstance(manifest.assertion, ExpectedAssertion)
    assert definition.assertion(run) == manifest.assertion.expected


def test_the_editor_window_s_part_begins_with_its_conversation_whatever_it_does_first() -> None:
    def do_something_else_first(payloads: list[Payload]) -> None:
        approval = running(payloads, EDITOR_APPROVAL, 0)
        for payload in approval:
            payload["tool_input"]["command"] = "pwd"
        # Some other chat's `sessionStart`, which belongs to neither part.
        start = {"hook_event_name": "sessionStart", "conversation_id": "another"}
        payloads.insert(payloads.index(approval[0]), {**approval[0], **start})

    definition, run = judged(do_something_else_first)
    assert approvals_in(run) == []
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)

    _, unchanged = judged(lambda payloads: None)
    assert definition.assertion(run) == definition.assertion(unchanged)


@pytest.mark.parametrize("window", [0, 1])
def test_a_command_the_agent_quoted_is_recognized(window: int) -> None:
    def quote(payloads: list[Payload]) -> None:
        plain = running(payloads, WINDOW_STARTS[window], window)
        assert plain
        for payload in plain:
            word = payload["tool_input"]["command"].removeprefix("echo ")
            payload["tool_input"]["command"] = f'echo "{word}"'

    definition, run = judged(quote)
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)


def test_a_stop_that_arrives_during_the_editor_window_s_approval_is_refused() -> None:
    def stop_during_the_approval(payloads: list[Payload]) -> None:
        main = running(payloads, WINDOW_STARTS[0], 0)[0]["conversation_id"]
        stop = next(p for p in payloads if p["hook_event_name"] == "subagentStop")
        approval = running(payloads, EDITOR_APPROVAL, 0)[0]
        payloads.insert(
            payloads.index(approval) + 1,
            {**stop, "conversation_id": main, "parent_conversation_id": main},
        )

    assert "stopped after the editor window's chat began" in refusal(stop_during_the_approval)
