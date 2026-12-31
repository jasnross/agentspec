"""What the user approved for a list of VM probes, and what it has used so far.

`probe request` saves an `Approval` that holds what it asks for, and the first
`probe run --approval` adds what the user granted. Each try is saved with its probe's full
limits before its VM starts, so a harness that is killed can never leave chats uncounted.
"""

import fcntl
import os
import re
import secrets
from collections.abc import Iterable, Iterator
from contextlib import contextmanager
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import Annotated

from pydantic import Field

from probe_harness import json_values
from probe_harness.contract import HarnessModel, NonEmpty
from probe_harness.cursor_app.driver import Limits
from probe_harness.workspace import state_dir

# How many tries may give no result before a probe needs a new request.
_MOST_TRIES = 2

_ID = re.compile(r"[0-9]{8}-[0-9]{6}-[0-9a-f]{4}")


class ApprovalError(Exception):
    """An approval that can't be used; a `console.Refusal`."""

    def __init__(self, *lines: str, detail: tuple[str, ...] = ()) -> None:
        super().__init__("\n".join(lines))
        self.lines = lines
        self.detail = detail


class Outcome(StrEnum):
    # Saved before the VM starts, so what a killed harness leaves behind reads as cut off.
    RUNNING = "running"
    RESULT = "result"
    NO_RESULT = "no-result"
    CUT_OFF = "cut-off"


type _Names = Annotated[tuple[NonEmpty, ...], Field(strict=False)]


class Entry(HarnessModel):
    """One probe setup the user is asked about, with what its definition said then."""

    package: NonEmpty
    variant: NonEmpty
    models: Annotated[tuple[_Names, ...], Field(strict=False)]
    subagent_models: _Names
    limits: Limits


class Grant(HarnessModel):
    """What the user said yes to."""

    limits: Limits
    models: _Names


class Attempt(HarnessModel):
    package: NonEmpty
    variant: NonEmpty
    workspace: NonEmpty
    outcome: Annotated[Outcome, Field(strict=False)]
    # The entry's full limits until the driver's own count replaces them.
    used: Limits
    # Whether its VM was kept on purpose, with PROBE_KEEP_VM.
    kept: bool = False


class Approval(HarnessModel):
    id: NonEmpty
    app_version: NonEmpty
    entries: Annotated[tuple[Entry, ...], Field(strict=False)]
    grant: Grant | None = None
    attempts: Annotated[tuple[Attempt, ...], Field(strict=False)] = ()

    def left(self) -> Limits:
        """What is granted and not used; never below zero, though a run that passed its limits
        can have used more than was granted."""
        granted = Limits(chats=0, messages=0) if self.grant is None else self.grant.limits
        used = total(attempt.used for attempt in self.attempts)
        return Limits(
            chats=max(0, granted.chats - used.chats),
            messages=max(0, granted.messages - used.messages),
        )

    def attempts_of(self, entry: Entry) -> tuple[Attempt, ...]:
        """<entry>'s attempts, oldest first."""
        return tuple(
            attempt
            for attempt in self.attempts
            if (attempt.package, attempt.variant) == (entry.package, entry.variant)
        )

    def tries(self, entry: Entry) -> int:
        """How many of <entry>'s attempts gave no result. One that was cut off is no try."""
        return sum(attempt.outcome == Outcome.NO_RESULT for attempt in self.attempts_of(entry))

    def has_result(self, entry: Entry) -> bool:
        return any(attempt.outcome == Outcome.RESULT for attempt in self.attempts_of(entry))

    def first_tries(self) -> tuple[Entry, ...]:
        """The entries still owed their first try."""
        return self._owed(range(1))

    def repeats(self) -> tuple[Entry, ...]:
        """The entries whose first try gave no result, and that may be tried once more."""
        return self._owed(range(1, _MOST_TRIES))

    def with_attempt(self, attempt: Attempt) -> Approval:
        """This approval with <attempt> in place of the one with its workspace, or added."""
        attempts = tuple(attempt if a.workspace == attempt.workspace else a for a in self.attempts)
        if attempt not in attempts:
            attempts = (*attempts, attempt)
        return self.model_copy(update={"attempts": attempts})

    def _owed(self, tries: range) -> tuple[Entry, ...]:
        return tuple(
            entry
            for entry in self.entries
            if not self.has_result(entry) and self.tries(entry) in tries
        )


def total(limits: Iterable[Limits]) -> Limits:
    counted = tuple(limits)
    return Limits(
        chats=sum(limit.chats for limit in counted),
        messages=sum(limit.messages for limit in counted),
    )


def covers(have: Limits, need: Limits) -> bool:
    """Whether <have> is enough for <need>, in chats and in messages."""
    return have.chats >= need.chats and have.messages >= need.messages


def new_id() -> str:
    return f"{datetime.now(UTC).strftime('%Y%m%d-%H%M%S')}-{secrets.token_hex(2)}"


def save(approval: Approval) -> None:
    """Replace the saved approval; a crash leaves the old one or the new one, never a part."""
    path = _path(approval.id)
    path.parent.mkdir(parents=True, exist_ok=True)
    unfinished = path.with_suffix(".json.next")
    with unfinished.open("w", encoding="utf-8") as file:
        file.write(json_values.dumps(approval.model_dump(mode="json")) + "\n")
        file.flush()
        os.fsync(file.fileno())
    unfinished.replace(path)


def load(approval_id: str) -> Approval:
    """The saved approval <approval_id>; `ApprovalError` when there is none."""
    _refuse_unknown(approval_id)
    path = _path(approval_id)
    try:
        return Approval.model_validate(json_values.loads(path.read_text(encoding="utf-8")))
    except (OSError, ValueError) as e:
        # `ValidationError` is a `ValueError`.
        raise ApprovalError(
            f"the approval can't be read: {path}", detail=tuple(str(e).splitlines())
        ) from None


@contextmanager
def locked(approval_id: str) -> Iterator[None]:
    """Hold <approval_id> for this command alone; `ApprovalError` when another command has it."""
    _refuse_unknown(approval_id)
    with _path(approval_id).with_suffix(".lock").open("w") as file:
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise ApprovalError(f"another command is using approval {approval_id}") from None
        yield


def _refuse_unknown(approval_id: str) -> None:
    # The ID comes from the command line, so its shape is checked before it names a file.
    if not _ID.fullmatch(approval_id) or not _path(approval_id).is_file():
        raise ApprovalError(
            f"there is no approval {approval_id}",
            "ask for one with: experiments/probe request <name>... --app-version <version>",
        )


def _path(approval_id: str) -> Path:
    return state_dir() / "probe-approvals" / f"{approval_id}.json"
