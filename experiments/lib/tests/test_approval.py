"""The approval's arithmetic, its two passes, and its file."""

import os
from pathlib import Path

import pytest
from probe_harness.cursor_app import approval as approvals
from probe_harness.cursor_app.approval import (
    Approval,
    ApprovalError,
    Attempt,
    Entry,
    Grant,
    Outcome,
)
from probe_harness.cursor_app.driver import Limits
from probe_harness.workspace import state_dir

ID = "20261231-181500-a1b2"
MODELS = ("Grok 4.7 High",)


def _entry(package: str, chats: int = 1, messages: int = 2) -> Entry:
    return Entry(
        package=package,
        variant="assertion",
        models=(MODELS,),
        subagent_models=(),
        limits=Limits(chats=chats, messages=messages),
    )


FIRST, SECOND = _entry("first"), _entry("second")


def _approval(*attempts: Attempt, chats: int = 6, messages: int = 12) -> Approval:
    return Approval(
        id=ID,
        app_version="3.36.19",
        entries=(FIRST, SECOND),
        grant=Grant(limits=Limits(chats=chats, messages=messages), models=MODELS),
        attempts=attempts,
    )


def _attempt(entry: Entry, outcome: Outcome, used: Limits | None = None, ws: str = "") -> Attempt:
    return Attempt(
        package=entry.package,
        variant=entry.variant,
        workspace=ws or f"/ws/{entry.package}",
        outcome=outcome,
        used=used or entry.limits,
    )


@pytest.mark.parametrize("outcome", list(Outcome))
def test_what_an_attempt_used_is_no_longer_left_whatever_its_outcome(outcome: Outcome) -> None:
    approval = _approval(_attempt(FIRST, outcome))
    assert approval.left() == Limits(chats=5, messages=10)


def test_nothing_is_left_before_a_grant() -> None:
    approval = _approval().model_copy(update={"grant": None})
    assert approval.left() == Limits(chats=0, messages=0)


def test_nothing_is_left_when_more_was_used_than_granted() -> None:
    over = _attempt(FIRST, Outcome.NO_RESULT, Limits(chats=3, messages=3))
    assert _approval(over, chats=2, messages=4).left() == Limits(chats=0, messages=1)


@pytest.mark.parametrize(
    ("outcomes", "first_pass", "second_pass"),
    [
        ([], True, False),
        ([Outcome.NO_RESULT], False, True),
        ([Outcome.NO_RESULT, Outcome.NO_RESULT], False, False),
        ([Outcome.RESULT], False, False),
        ([Outcome.NO_RESULT, Outcome.RESULT], False, False),
        # What a cut-off try used counts, and the try doesn't.
        ([Outcome.CUT_OFF], True, False),
        ([Outcome.CUT_OFF, Outcome.CUT_OFF], True, False),
        ([Outcome.NO_RESULT, Outcome.CUT_OFF], False, True),
    ],
    ids=str,
)
def test_each_pass_holds_the_entries_owed_that_try(
    outcomes: list[Outcome], first_pass: bool, second_pass: bool
) -> None:
    approval = _approval(
        *(_attempt(FIRST, outcome, ws=f"/ws/{i}") for i, outcome in enumerate(outcomes))
    )
    assert (FIRST in approval.first_tries()) is first_pass
    assert (FIRST in approval.repeats()) is second_pass
    assert SECOND in approval.first_tries()


def test_an_attempt_replaces_the_one_with_its_workspace() -> None:
    running = _attempt(FIRST, Outcome.RUNNING)
    other = _attempt(SECOND, Outcome.RESULT)
    settled = _attempt(FIRST, Outcome.NO_RESULT, Limits(chats=1, messages=1))

    approval = _approval(running, other).with_attempt(settled)

    assert approval.attempts == (settled, other)
    assert approval.left() == Limits(chats=4, messages=9)


@pytest.mark.parametrize(
    ("have", "need", "enough"),
    [((2, 4), (2, 4), True), ((1, 9), (2, 4), False), ((9, 3), (2, 4), False)],
)
def test_limits_cover_only_what_is_enough_in_both(
    have: tuple[int, int], need: tuple[int, int], enough: bool
) -> None:
    limits = [Limits(chats=chats, messages=messages) for chats, messages in (have, need)]
    assert approvals.covers(*limits) is enough


def test_a_saved_approval_reads_back_the_same() -> None:
    approval = _approval(_attempt(FIRST, Outcome.CUT_OFF))
    approvals.save(approval)
    assert approvals.load(ID) == approval


def test_a_write_cut_short_leaves_the_file_as_it_was(monkeypatch: pytest.MonkeyPatch) -> None:
    good = _approval()
    approvals.save(good)

    def crash(fd: int) -> None:
        raise KeyboardInterrupt

    monkeypatch.setattr(os, "fsync", crash)
    with pytest.raises(KeyboardInterrupt):
        approvals.save(_approval(_attempt(FIRST, Outcome.RUNNING)))

    assert approvals.load(ID) == good


def test_a_second_command_is_refused_while_the_first_has_the_approval() -> None:
    approvals.save(_approval())
    with approvals.locked(ID):
        with pytest.raises(ApprovalError) as exc, approvals.locked(ID):
            pass
        assert exc.value.lines == (f"another command is using approval {ID}",)
    with approvals.locked(ID):
        pass


@pytest.mark.parametrize("unknown", [ID, "../probe-vm", ""], ids=repr)
def test_an_unknown_approval_is_refused_and_leaves_no_file(unknown: str) -> None:
    for use in (approvals.load, lambda name: approvals.locked(name).__enter__()):
        with pytest.raises(ApprovalError, match=f"there is no approval {unknown}"):
            use(unknown)
    assert list(state_dir().rglob("*")) == []


def test_a_file_that_is_no_approval_is_refused() -> None:
    approvals.save(_approval())
    path: Path = state_dir() / "probe-approvals" / f"{ID}.json"
    path.write_text('{"id": "x"}\n', encoding="utf-8")
    with pytest.raises(ApprovalError) as exc:
        approvals.load(ID)
    assert exc.value.lines == (f"the approval can't be read: {path}",)


def test_new_ids_differ_and_are_accepted() -> None:
    ids = {approvals.new_id() for _ in range(20)}
    assert len(ids) > 1
    for new in ids:
        approvals.save(_approval().model_copy(update={"id": new}))
        assert approvals.load(new).id == new
