"""The runs `cursor-plugin-hook-sources` refuses to record.

Each case makes one slip in the committed sample that gives `expected`. The probe would
otherwise record the slip as a change in Cursor, or as a rule that reached the model.
"""

import copy
from collections.abc import Callable
from typing import Any

import pytest
from probe_harness.contract import parse_sample_file
from probe_harness.families import load_package
from probe_harness.families.base import GateFailure
from probe_harness.families.cursor_app import CursorAppProbe, parse_sample
from probe_harness.models.cursor_session import AppRun

from tests.conftest import EXPERIMENTS_DIR

PACKAGE = EXPERIMENTS_DIR / "cursor-plugin-hook-sources"

# The one that gives `expected`.
SAMPLE = PACKAGE / "samples" / "confirming.json"

type Line = dict[str, Any]
type Run = dict[str, list[Any]]
type Edit = Callable[[Run], None]

CHATS = ["probe-agents-off", "probe-agents-on", "probe-editor-on", "probe-editor-off"]


def edited(edit: Edit) -> tuple[CursorAppProbe[Any], AppRun[Any]]:
    """The probe, and <SAMPLE>'s run after <edit>."""
    definition, _ = load_package(PACKAGE)
    assert isinstance(definition, CursorAppProbe)
    document: Any = copy.deepcopy(parse_sample_file(SAMPLE).input)
    edit(document)
    return definition, parse_sample(document, "the edited sample", definition)


def refusal(edit: Edit) -> str:
    definition, run = edited(edit)
    assert definition.functions.judge is not None
    # A run `wait_for` rejects never reaches the judge.
    assert definition.wait_for(run)
    with pytest.raises(GateFailure) as refused:
        definition.functions.judge(run)
    return " ".join(refused.value.lines)


def answer(edit: Edit) -> Any:
    """What the probe records for <SAMPLE>'s run after <edit>, once its judge has accepted it."""
    definition, run = edited(edit)
    assert definition.functions.judge is not None
    assert definition.wait_for(run)
    definition.functions.judge(run)
    return definition.assertion(run)


def lines_of(run: Run, chat: str) -> list[Line]:
    """The lines the hooks wrote in the chat the steps named <chat>."""
    (id,) = (seen["id"] for seen in run["observations"] if seen.get("name") == chat)
    return [line for line in run["lines"] if line["payload"]["conversation_id"] == id]


def running(run: Run, chat: str, word: str) -> list[Line]:
    """The lines in <chat> of the command that echoes <word>."""
    found = [
        line
        for line in lines_of(run, chat)
        if word in line["payload"].get("tool_input", {}).get("command", "")
    ]
    assert found
    return found


def measured_as(chat: str, command: str) -> Edit:
    """Makes the agent run <command> as the measured command of <chat>."""

    def edit(run: Run) -> None:
        for line in running(run, chat, chat):
            line["payload"]["tool_input"]["command"] = command

    return edit


def also_running(chat: str, command: str) -> Edit:
    """Makes the agent run <command> in <chat> too, before its measured command."""

    def edit(run: Run) -> None:
        first = running(run, chat, chat)[0]
        extra = copy.deepcopy(first)
        extra["payload"]["tool_input"]["command"] = command
        run["lines"].insert(run["lines"].index(first), extra)

    return edit


def test_the_sample_is_accepted() -> None:
    answer(lambda run: None)


@pytest.mark.parametrize("chat", CHATS)
def test_a_measured_command_no_hook_saw_leaves_the_run_unfinished(chat: str) -> None:
    def lose(run: Run) -> None:
        lost = running(run, chat, chat)
        run["lines"] = [line for line in run["lines"] if line not in lost]

    definition, run = edited(lose)
    assert not definition.wait_for(run)


def test_a_payload_the_hook_could_not_read_is_refused() -> None:
    assert "could not read 1 payload(s)" in refusal(
        lambda run: run["lines"].append({"unparsed": ""})
    )


def test_a_payload_that_belongs_to_no_chat_is_refused() -> None:
    def add_a_stray(run: Run) -> None:
        stray = copy.deepcopy(
            next(
                line
                for line in running(run, "probe-editor-on", "probe-editor-on")
                if line["case"] == "plugin"
            )
        )
        stray["payload"]["conversation_id"] = "another"
        run["lines"].append(stray)

    assert "1 captured payload(s) belong to none of the chats" in refusal(add_a_stray)


@pytest.mark.parametrize("side", ["before", "after"])
@pytest.mark.parametrize("chat", CHATS)
def test_a_chat_without_its_setting_on_both_sides_is_refused(chat: str, side: str) -> None:
    def nearest(run: Run) -> dict[str, Any]:
        seen = run["observations"]
        at = next(i for i, item in enumerate(seen) if item.get("name") == chat)
        found: dict[str, Any] = seen[at - 1 if side == "before" else at + 1]
        assert found["kind"] == "setting"
        return found

    def flip(run: Run) -> None:
        setting = nearest(run)
        setting["on"] = not setting["on"]

    assert f"both before and after the chat `{chat}`" in refusal(flip)


def test_a_chat_whose_setting_was_not_read_afterwards_is_refused() -> None:
    assert "both before and after the chat `probe-editor-off`" in refusal(
        lambda run: run["observations"].pop()
    )


@pytest.mark.parametrize(
    ("chat", "version", "ran"),
    [
        ("probe-agents-off", "3.36.19", "editor window"),
        ("probe-agents-on", "3.36.19", "editor window"),
        ("probe-editor-on", "headless", "background process"),
        ("probe-editor-off", "headless", "background process"),
    ],
)
def test_a_hook_the_other_window_s_process_ran_is_refused(
    chat: str, version: str, ran: str
) -> None:
    def run_elsewhere(run: Run) -> None:
        lines_of(run, chat)[-1]["payload"]["cursor_version"] = version

    assert f"the app's {ran} ran a hook of the chat `{chat}`" in refusal(run_elsewhere)


@pytest.mark.parametrize(
    "command",
    [
        "cat probe-word.mdc",
        # Holding the chat's own word makes a search no part of what was asked.
        "grep -rn 'probe word' . ; echo probe-agents-on WORD",
        "echo probe-agents-on HERON; cat probe-word.mdc",
        # The command of another chat.
        "echo probe-agents-off HERON",
    ],
)
def test_a_tool_call_that_was_not_asked_for_is_refused(command: str) -> None:
    assert "a tool call other than the command" in refusal(also_running("probe-agents-on", command))


# The last two begin with an answer, and are none.
@pytest.mark.parametrize("word", ["WORD", "nonexistent", "HERONS"])
@pytest.mark.parametrize("chat", CHATS)
def test_an_agent_that_did_not_say_whether_it_has_the_word_is_refused(chat: str, word: str) -> None:
    assert "did not say whether it has the probe word" in refusal(
        measured_as(chat, f"echo {chat} {word}")
    )


def test_an_agent_that_gave_both_answers_is_refused() -> None:
    assert "or said both" in refusal(also_running("probe-agents-on", "echo probe-agents-on none"))


@pytest.mark.parametrize(
    ("command", "reached"),
    [
        ('echo "probe-agents-on HERON"', True),
        ("echo 'probe-agents-on' heron", True),
        ("echo probe-agents-on none", False),
        ('echo probe-agents-on "None"', False),
    ],
)
def test_an_answer_counts_however_it_is_quoted_and_capitalized(command: str, reached: bool) -> None:
    observed = answer(measured_as("probe-agents-on", command))
    assert observed["agents_window"]["imports_on"]["plugin_rule"] is reached


def test_a_hook_that_ran_only_for_the_approval_command_does_not_count() -> None:
    def miss_the_measured_command(run: Run) -> None:
        chat = "probe-agents-off"
        missed = [line for line in running(run, chat, chat) if line["case"] == "project"]
        assert missed
        run["lines"] = [line for line in run["lines"] if line not in missed]
        approval = running(run, chat, "probe-approve-agents")
        assert any(line["case"] == "project" for line in approval)

    observed = answer(miss_the_measured_command)
    assert observed["agents_window"]["imports_off"]["project_hook"] is False
