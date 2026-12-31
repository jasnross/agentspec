"""The sessions `cursor-subagent-type-names` refuses to record, and what its answer rests on.

Each case makes one slip in the committed sample that gives `expected`. The probe would
otherwise record the slip as a change in Cursor.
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

PACKAGE = EXPERIMENTS_DIR / "cursor-subagent-type-names"

# The one that gives `expected`.
SAMPLE = PACKAGE / "samples" / "confirming.json"

type Line = dict[str, Any]
type Edit = Callable[[list[Line]], None]

WINDOWS = ("agents", "editor")
CASES = ("any", "general", "explore")
PROMPTS = {
    kind: f"Reply with the single word probe-{kind}-marker and use no tools."
    for kind in ("general", "explore", "plan")
}


def chat_ids() -> dict[str, str]:
    """Each window's chat, by the steps' name for it."""
    document: Any = parse_sample_file(SAMPLE).input
    return {o["name"]: o["id"] for o in document["observations"] if o["kind"] == "chat"}


def judged(edit: Edit) -> tuple[CursorAppProbe[Any], AppRun[Any]]:
    """The probe, and <SAMPLE>'s run after <edit> to its lines."""
    definition, _ = load_package(PACKAGE)
    assert isinstance(definition, CursorAppProbe)
    document: Any = copy.deepcopy(parse_sample_file(SAMPLE).input)
    edit(document["lines"])
    return definition, parse_sample(document, "the edited sample", definition)


def judge(definition: CursorAppProbe[Any], run: AppRun[Any]) -> None:
    assert definition.functions.judge is not None
    # A capture `wait_for` rejects never reaches the judge.
    assert definition.wait_for(run)
    definition.functions.judge(run)


def refusal(edit: Edit) -> str:
    definition, run = judged(edit)
    with pytest.raises(GateFailure) as refused:
        judge(definition, run)
    return " ".join(refused.value.lines)


def answer(edit: Edit) -> Any:
    """What the probe gives for the edited sample, which its judge has to accept."""
    definition, run = judged(edit)
    judge(definition, run)
    return definition.assertion(run)


def unedited(lines: list[Line]) -> None:
    """The edit that changes nothing."""


def of_chat(lines: list[Line], window: str) -> list[Line]:
    own = chat_ids()[window]
    return [line for line in lines if line["payload"]["conversation_id"] == own]


def running(lines: list[Line], window: str, word: str) -> list[Line]:
    """The lines of the chat of <window> whose shell command holds <word>."""
    found = [
        line
        for line in of_chat(lines, window)
        if word in (line["payload"].get("tool_input") or {}).get("command", "")
    ]
    assert found
    return found


def launching(lines: list[Line], window: str, kind: str) -> list[Line]:
    """The lines of the call that starts the <kind> step's subagent in the chat of <window>."""
    found = [
        line
        for line in of_chat(lines, window)
        if (line["payload"].get("tool_input") or {}).get("prompt") == PROMPTS[kind]
    ]
    assert found
    return found


def events(lines: list[Line], window: str, event: str, kind: str) -> list[Line]:
    """The <event> lines of the <kind> step's subagent in the chat of <window>."""
    found = [
        line
        for line in of_chat(lines, window)
        if line["payload"]["hook_event_name"] == event and line["payload"]["task"] == PROMPTS[kind]
    ]
    assert found
    return found


def before_first_start(lines: list[Line], window: str) -> list[Line]:
    chat = of_chat(lines, window)
    starts = (i for i, e in enumerate(chat) if e["payload"]["hook_event_name"] == "subagentStart")
    return chat[: next(starts)]


def remove(lines: list[Line], removed: list[Line]) -> None:
    assert removed
    lines[:] = [line for line in lines if not any(line is gone for gone in removed)]


def test_the_sample_is_accepted() -> None:
    judge(*judged(unedited))


@pytest.mark.parametrize("window", WINDOWS)
@pytest.mark.parametrize("which", ["start", "done"])
def test_a_command_the_agent_quoted_is_recognized(window: str, which: str) -> None:
    def quote(lines: list[Line]) -> None:
        word = f"probe-{window}-window-{which}"
        for line in running(lines, window, word):
            line["payload"]["tool_input"]["command"] = f'echo "{word}"'

    assert answer(quote) == answer(unedited)


@pytest.mark.parametrize("window", WINDOWS)
def test_a_last_command_that_never_ran_leaves_the_session_unfinished(window: str) -> None:
    def skip(lines: list[Line]) -> None:
        remove(lines, running(lines, window, f"probe-{window}-window-done"))

    definition, run = judged(skip)
    assert not definition.wait_for(run)


@pytest.mark.parametrize("kind", ["general", "explore"])
def test_a_missing_editor_window_stop_leaves_the_session_unfinished(kind: str) -> None:
    def lose_the_stop(lines: list[Line]) -> None:
        remove(lines, events(lines, "editor", "subagentStop", kind))

    definition, run = judged(lose_the_stop)
    assert not definition.wait_for(run)


def test_a_payload_the_hook_could_not_read_is_refused() -> None:
    assert "could not read 1 payload(s)" in refusal(lambda lines: lines.append({"unparsed": ""}))


@pytest.mark.parametrize("window", WINDOWS)
def test_a_first_command_that_another_chat_ran_too_is_refused(window: str) -> None:
    def run_elsewhere(lines: list[Line]) -> None:
        first = running(lines, window, f"probe-{window}-window-start")[0]
        lines.insert(0, {**first, "payload": {**first["payload"], "conversation_id": "another"}})

    assert f"not the only one that ran `echo probe-{window}-window-start`" in refusal(run_elsewhere)


@pytest.mark.parametrize("window", WINDOWS)
def test_a_first_command_that_no_hook_captured_is_refused_as_a_late_approval(window: str) -> None:
    def approve_late(lines: list[Line]) -> None:
        remove(lines, running(lines, window, f"probe-{window}-window-start"))

    refused = refusal(approve_late)
    assert f"no hook captured `echo probe-{window}-window-start`" in refused
    assert "approved too late" in refused


@pytest.mark.parametrize("window", WINDOWS)
@pytest.mark.parametrize("case", CASES)
def test_a_hook_that_had_not_run_before_the_first_subagent_is_refused(
    case: str, window: str
) -> None:
    def approve_late(lines: list[Line]) -> None:
        remove(lines, [e for e in before_first_start(lines, window) if e["case"] == case])

    assert f"the {case} hook had not run before the first subagent" in refusal(approve_late)


@pytest.mark.parametrize("window", WINDOWS)
@pytest.mark.parametrize("kind", PROMPTS)
def test_a_subagent_that_never_started_is_refused(kind: str, window: str) -> None:
    def never_start(lines: list[Line]) -> None:
        remove(lines, events(lines, window, "subagentStart", kind))

    assert f"no subagent started with the prompt `{PROMPTS[kind]}`" in refusal(never_start)


@pytest.mark.parametrize("window", WINDOWS)
@pytest.mark.parametrize(("kind", "other"), [("general", "explore"), ("explore", "generalPurpose")])
def test_a_step_that_asked_for_another_type_is_refused(kind: str, other: str, window: str) -> None:
    def ask_for_another(lines: list[Line]) -> None:
        for line in launching(lines, window, kind):
            line["payload"]["tool_input"]["subagent_type"] = other
        for line in events(lines, window, "subagentStart", kind):
            line["payload"]["subagent_type"] = other

    refused = refusal(ask_for_another)
    assert f"did not ask exactly once for the {kind} subagent" in refused
    assert f"It asked for: {other}." in refused


@pytest.mark.parametrize("window", WINDOWS)
@pytest.mark.parametrize("kind", ["general", "explore"])
def test_a_step_that_asked_twice_is_refused(kind: str, window: str) -> None:
    def ask_again(lines: list[Line]) -> None:
        call = launching(lines, window, kind)[0]
        again = {**call, "payload": {**call["payload"], "tool_use_id": "another-call"}}
        lines.insert(lines.index(call), again)

    assert f"did not ask exactly once for the {kind} subagent" in refusal(ask_again)


@pytest.mark.parametrize("window", WINDOWS)
def test_one_name_for_both_types_is_an_answer(window: str) -> None:
    def rename(lines: list[Line]) -> None:
        for line in events(lines, window, "subagentStart", "explore"):
            line["payload"]["subagent_type"] = "generalPurpose"

    started = answer(rename)[f"{window}_window"]["start"]
    assert started == {"general": ["generalPurpose"], "explore": ["generalPurpose"]}


def test_an_agents_window_chat_continued_in_the_editor_window_is_refused() -> None:
    definition, _ = load_package(PACKAGE)
    assert isinstance(definition, CursorAppProbe)
    document: Any = copy.deepcopy(parse_sample_file(SAMPLE).input)
    ids = chat_ids()
    for line in of_chat(document["lines"], "editor"):
        line["payload"]["conversation_id"] = ids["agents"]
    for observation in document["observations"]:
        if observation.get("id") == ids["editor"]:
            observation["id"] = ids["agents"]

    with pytest.raises(GateFailure, match="continued the Agents Window's chat"):
        judge(definition, parse_sample(document, "the edited sample", definition))


def test_an_agents_window_stop_after_the_editor_window_s_chat_began_is_refused() -> None:
    def stop_late(lines: list[Line]) -> None:
        stop = events(lines, "editor", "subagentStop", "general")[0]
        own = chat_ids()["agents"]
        lines.append({**stop, "payload": {**stop["payload"], "conversation_id": own}})

    assert "stopped after the editor window's chat began" in refusal(stop_late)


@pytest.mark.parametrize("event", ["subagentStart", "subagentStop"])
@pytest.mark.parametrize(
    "unknown",
    [
        {"conversation_id": "the-subagent"},
        {"task": "Another prompt."},
        {"task": None},
        {"subagent_type": None},
    ],
    ids=["another conversation", "another prompt", "no prompt", "no type"],
)
def test_a_subagent_hook_that_the_answer_would_leave_out_is_refused(
    unknown: dict[str, str | None], event: str
) -> None:
    def run_for_an_unknown(lines: list[Line]) -> None:
        # Before the editor window's chat, so that nothing but the unknown field is wrong.
        own = chat_ids()["agents"]
        known = events(lines, "editor", event, "general")[0]["payload"]
        payload = {**known, "conversation_id": own, "cursor_version": "headless", **unknown}
        payload = {key: value for key, value in payload.items() if value is not None}
        done = running(lines, "agents", "probe-agents-window-done")[0]
        lines.insert(lines.index(done), {"case": "any", "payload": payload})

    assert f"a {event} hook ran for a subagent that cannot be tied" in refusal(run_for_an_unknown)


@pytest.mark.parametrize("window", WINDOWS)
def test_a_planning_type_is_an_answer(window: str) -> None:
    def start_a_planner(lines: list[Line]) -> None:
        for line in events(lines, window, "subagentStart", "plan"):
            line["payload"]["subagent_type"] = "Plan"

    given = answer(start_a_planner)
    assert {name: given[f"{name}_window"]["starts_a_plan_type"] for name in WINDOWS} == {
        name: name == window for name in WINDOWS
    }


def test_start_hooks_that_ran_twice_leave_the_answer_unchanged() -> None:
    def repeat(lines: list[Line]) -> None:
        lines[:] = [
            line
            for one in lines
            for line in [one] * (2 if one["payload"]["hook_event_name"] == "subagentStart" else 1)
        ]

    assert answer(repeat) == answer(unedited)
