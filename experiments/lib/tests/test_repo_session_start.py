"""The captures `cursor-session-start` refuses, because their count could be wrong.

The probe's finding is that no `sessionStart` fires on a resume. A hidden one would confirm that
falsely, and the chat's own one, arriving late, would refute it falsely.
"""

from typing import Any

import pytest
from probe_harness.families import load_package
from probe_harness.families.base import GateFailure
from probe_harness.families.cursor_app import CursorAppProbe, parse_sample
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_session import AppRun

from tests.conftest import EXPERIMENTS_DIR

type Line = dict[str, Any]


def event(name: str, **fields: Any) -> Line:
    return {
        "hook_event_name": name,
        "conversation_id": "c0",
        "cursor_version": "headless",
        **fields,
    }


def command(text: str) -> Line:
    return event("preToolUse", tool_input={"command": text})


START = event("sessionStart")
PROMPT = event("beforeSubmitPrompt")
FIRST = command("echo probe-before-resume")
SECOND = command("echo probe-after-resume")


def captured(*lines: Line) -> tuple[CursorAppProbe[Any], AppRun[Any]]:
    """The probe, and a run whose capture holds <lines>."""
    definition, _ = load_package(EXPERIMENTS_DIR / "cursor-session-start")
    assert isinstance(definition, CursorAppProbe)
    document: Any = {"lines": list(lines), "observations": []}
    return definition, parse_sample(document, "the capture", definition)


def judged(*lines: Line) -> JsonValue:
    """The probe's answer for a capture of <lines>, once its judge has accepted it."""
    definition, run = captured(*lines)
    # A capture `wait_for` rejects never reaches the judge.
    assert definition.wait_for(run)
    assert definition.functions.judge is not None
    definition.functions.judge(run)
    return definition.assertion(run)


@pytest.mark.parametrize(
    "lines",
    [(START, PROMPT, PROMPT, SECOND), (START, PROMPT, FIRST, PROMPT)],
    ids=["the first", "the second"],
)
def test_a_command_that_never_ran_leaves_the_run_unfinished(lines: tuple[Line, ...]) -> None:
    definition, run = captured(*lines)
    assert not definition.wait_for(run)


@pytest.mark.parametrize("opening", [(START, PROMPT), (PROMPT, START)], ids=["start", "prompt"])
def test_the_chat_s_own_session_start_is_not_counted(opening: tuple[Line, Line]) -> None:
    answer = judged(*opening, FIRST, PROMPT, SECOND)
    assert answer == {"resumed": True, "fired": True, "after_resume": 0}


def test_a_session_start_of_the_resume_is_counted() -> None:
    answer = judged(START, PROMPT, FIRST, START, PROMPT, SECOND)
    assert answer == {"resumed": True, "fired": True, "after_resume": 1}


def test_a_command_the_agent_quoted_is_recognized() -> None:
    quoted = [command('echo "probe-before-resume"'), command("echo 'probe-after-resume'")]
    answer = judged(START, PROMPT, quoted[0], PROMPT, quoted[1])
    assert answer == {"resumed": True, "fired": True, "after_resume": 0}


def test_a_payload_the_hook_could_not_read_is_refused() -> None:
    with pytest.raises(GateFailure, match=r"could not read 1 payload\(s\)"):
        judged(START, PROMPT, FIRST, {"unparsed": ""}, PROMPT, SECOND)


def test_a_session_start_of_the_chat_itself_that_ran_late_is_refused() -> None:
    another = {**START, "conversation_id": "another"}
    with pytest.raises(GateFailure, match="did not run before the first prompt's command"):
        judged(another, PROMPT, FIRST, START, PROMPT, SECOND)


def test_a_first_command_that_ran_only_after_the_resume_is_refused() -> None:
    with pytest.raises(GateFailure, match="did not run before the second prompt"):
        judged(START, PROMPT, START, PROMPT, FIRST, SECOND)
