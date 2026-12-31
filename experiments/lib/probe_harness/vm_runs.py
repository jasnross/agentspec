"""Run VM probes within what the user approved.

    request   print what the user decides on, and save it under an ID
    run       carry out the approved list, one VM at a time; the same command again continues it
    stop      end a run that was kept on purpose, or left behind by a crash

`run` gives each entry its first try, and only then repeats, once, each one whose try gave no
result, so a probe that fails can't use up what a later one was approved for. A try that was cut
off is not counted as one of the two, though what it used is.

`cursor_app/approval.py` keeps the approval's file, and `families/cursor_app.py` carries out and
judges each run. This module loads definitions, so nothing under `families/` may import it.
"""

import fcntl
import os
import time
from collections.abc import Callable, Iterator, Sequence
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from probe_harness import console, json_values
from probe_harness.contract import HarnessModel, Manifest, NonEmpty
from probe_harness.cursor_app import approval as approvals
from probe_harness.cursor_app.approval import (
    Approval,
    ApprovalError,
    Attempt,
    Entry,
    Grant,
    Outcome,
)
from probe_harness.cursor_app.driver import Driver, DriverError, Limits, RunExists
from probe_harness.cursor_app.session import GuestWorkspace, ListEnded, StepFailed
from probe_harness.families import cursor_app, load_package
from probe_harness.families.base import (
    GateFailure,
    Observed,
    RunOptions,
    record_result,
    refused,
    source_changed,
)
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.loader import DefinitionError
from probe_harness.preflight import (
    ASSERTION_VARIANT,
    PreflightError,
    dry_run_from_environment,
    entry_options,
    switch_from_environment,
    timeout_from_environment,
)
from probe_harness.source import SourceMapError, write_source
from probe_harness.workspace import state_dir

_POLL_SECONDS = 2.0

# How often a wait says what it waits for.
_SAY_SECONDS = 60.0

_NOTHING = Limits(chats=0, messages=0)


class VmRun(HarnessModel):
    """`<ws>/vm_run.json`: the driver's ID of the run that <ws> is of, and its approval's."""

    run: NonEmpty
    approval: NonEmpty


def request(names: Sequence[str], app_version: str, experiments_dir: Path) -> int:
    """`probe request`: save what <names>, each `<package>` or `<package>:<variant>`, may use,
    and print it for the user to decide on. Starts nothing."""
    return _exit_code(lambda: _request(names, app_version, experiments_dir))


def run(approval_id: str, limits: Limits, models: Sequence[str], experiments_dir: Path) -> int:
    """`probe run --approval`: carry out the request <approval_id> within <limits>, on <models>.

    Exits 0 only when every entry has a result, whether from this command or an earlier one.
    """
    return _exit_code(lambda: _run(approval_id, limits, models, experiments_dir))


def stop(ws: Path) -> int:
    """`probe stop`: end the run of <ws> and save what it used. Refuses when another run, or
    none, is active."""
    return _exit_code(lambda: _stop(ws))


def _exit_code(command: Callable[[], int]) -> int:
    try:
        return command()
    except PreflightError as e:
        console.say_refusal(e)
        return e.code
    except (ApprovalError, DriverError, GateFailure, ListEnded) as e:
        console.say_refusal(e)
    except DefinitionError as e:
        console.say(str(e))
    except SourceMapError as e:
        console.say(*e.lines)
    return 1


def _request(names: Sequence[str], app_version: str, experiments_dir: Path) -> int:
    entries: list[Entry] = []
    for name in names:
        package, named, variant = name.partition(":")
        variant = variant if named else ASSERTION_VARIANT
        # `vm-a/` would find the same package as `vm-a` under a second name.
        if Path(package).name != package:
            raise PreflightError(1, f"{package} is not a package's name")
        definition, _ = _load(experiments_dir / package, variant)
        entry = _entry(package, variant, definition)
        if entry in entries:
            raise PreflightError(1, f"{_name(entry)} is listed twice")
        entries.append(entry)
    asked = Approval(id=approvals.new_id(), app_version=app_version, entries=tuple(entries))
    approvals.save(asked)
    print("\n".join(_request_lines(asked)))
    return 0


def _request_lines(asked: Approval) -> Iterator[str]:
    """What the user decides on, and the command to run once they have said yes."""
    width = max(len(_name(entry)) for entry in asked.entries) + 5
    most = approvals.total(entry.limits for entry in asked.entries)
    repeated = approvals.total((most, most))
    chat_models = dict.fromkeys(name for entry in asked.entries for name in _chat_models(entry))
    models = dict.fromkeys(name for entry in asked.entries for name in _all_models(entry))
    marked = [name if name in chat_models else f"{name} (subagent)" for name in models]

    yield f"Request {asked.id}, for app version {asked.app_version}:"
    for entry in asked.entries:
        dry = "" if entry.variant == ASSERTION_VARIANT else ", dry run only"
        yield f"  {_name(entry):<{width}}{_amount(entry.limits, ', ')}{dry}"
    yield f"Models: {', '.join(marked)}"
    yield f"Most it can use: {_amount(most, ', ')}"
    yield f"With room to repeat each once: {_amount(repeated, ', ')}"
    yield "Grok Build must stay closed on this Mac until the run ends."
    yield "Once the user has said yes, run this with the totals and models they agreed to:"
    yield (
        f"  experiments/probe run --approval {asked.id} --max-chats {repeated.chats} "
        f"--max-messages {repeated.messages}" + "".join(f' --model "{name}"' for name in models)
    )


def _run(approval_id: str, limits: Limits, models: Sequence[str], experiments_dir: Path) -> int:
    if os.environ.get("PROBE_FIXTURE"):
        raise PreflightError(
            2, "PROBE_FIXTURE does not apply to an approved run: the request names each setup"
        )
    dry_run = dry_run_from_environment()
    keep_vm = switch_from_environment("PROBE_KEEP_VM")
    timeout = timeout_from_environment()
    grant = Grant(limits=limits, models=tuple(dict.fromkeys(models)))

    with approvals.locked(approval_id):
        approval = approvals.load(approval_id)
        _refuse_grant(approval, grant)
        driver = Driver.from_environment()
        progress = _Progress(approval)
        # Before the checks below, since one that refuses would leave that VM up unnoticed.
        _take_up(driver, progress, timeout)
        if keep_vm and len(approval.entries) > 1:
            raise PreflightError(
                1,
                "PROBE_KEEP_VM=1 applies only to an approval of one probe: a kept VM holds up "
                "every other run",
            )
        setups = _setups(progress.approval, experiments_dir, dry_run=dry_run)
        driver.require(dict.fromkeys(need for s in setups.values() for need in s.definition.needs))
        _refuse_kept_vm(driver, progress.approval)
        progress.give(grant)

        approved = _ApprovedList(driver, progress, setups, keep_vm=keep_vm)
        approved.carry_out()
        return approved.report()


def _refuse_grant(approval: Approval, grant: Grant) -> None:
    """Refuse a grant that is not the saved one, or that doesn't cover what was requested."""
    given = approval.grant
    if given is not None:
        if given.limits != grant.limits or set(given.models) != set(grant.models):
            raise PreflightError(
                1,
                f"approval {approval.id} was given for {_amount(given.limits)}, on "
                f"{', '.join(given.models)}; more needs a new request",
            )
        return
    need = approvals.total(entry.limits for entry in approval.entries)
    if not approvals.covers(grant.limits, need):
        raise PreflightError(
            1,
            f"the entries of approval {approval.id} may use {_amount(need)}, more than the "
            f"{_amount(grant.limits)} given",
        )
    for entry in approval.entries:
        for model in _all_models(entry):
            if model not in grant.models:
                raise PreflightError(
                    1, f"{_name(entry)} may use the model {model}, which no --model names"
                )


@dataclass(frozen=True)
class _Setup:
    """An entry that is owed a try, with what its package holds now."""

    entry: Entry
    package: Path
    manifest: Manifest
    definition: CursorAppProbe[Any]
    options: RunOptions


def _setups(approval: Approval, experiments_dir: Path, *, dry_run: bool) -> dict[Entry, _Setup]:
    """A setup for each entry that is owed a try, refusing one that could only fail later.

    Every entry's definition is compared with what was requested, whether it is owed a try or
    not.
    """
    owed = (*approval.first_tries(), *approval.repeats())
    setups: dict[Entry, _Setup] = {}
    for entry in approval.entries:
        package = experiments_dir / entry.package
        definition, manifest = _load(package, entry.variant)
        if _entry(entry.package, entry.variant, definition) != entry:
            raise PreflightError(1, f"{_name(entry)} changed since the request; make a new one")
        if entry not in owed:
            continue
        if definition.functions.preflight is not None:
            definition.functions.preflight()
        options = entry_options(package, entry.variant, dry_run=dry_run)
        setups[entry] = _Setup(entry, package, manifest, definition, options)
    return setups


def _refuse_kept_vm(driver: Driver, approval: Approval) -> None:
    """Refuse while the VM of an earlier attempt is still there: a kept one, or one that could
    not be ended. `_take_up` has ended that of a command that was killed."""
    active = driver.active_run()
    for attempt in approval.attempts:
        ws = Path(attempt.workspace)
        if active is not None and _run_id(ws) == active:
            why = "was kept" if attempt.kept else "could not be ended"
            raise PreflightError(
                1, f"the VM of {ws} {why}; end it with: experiments/probe stop {ws}"
            )


class _Progress:
    """An approval whose every change is saved at once."""

    def __init__(self, approval: Approval) -> None:
        self.approval = approval

    def give(self, grant: Grant) -> None:
        self._save(self.approval.model_copy(update={"grant": grant}))

    def begin(self, attempt: Attempt) -> None:
        self._save(self.approval.with_attempt(attempt))

    def change(self, ws: Path, **changes: Any) -> None:
        """Give the attempt of <ws> the values in <changes>."""
        attempt = next(a for a in self.approval.attempts if a.workspace == str(ws))
        self.begin(attempt.model_copy(update=changes))

    def end_run(self, driver: Driver, ws: Path, package: str) -> bool:
        """End the run of <ws> and save what it used; return whether its VM is gone.

        A run that someone else has started since is left alone.
        """
        try:
            run_id = _run_id(ws)
            if run_id is None or driver.active_run() != run_id:
                console.say(f"the run of {ws} is no longer active, so its full limits count")
                return True
            return cursor_app.end_run(
                driver,
                ws,
                GuestWorkspace.of(package, ws),
                count=lambda used: self.change(ws, used=used),
            )
        except DriverError as e:
            console.say_refusal(e)
            return False
        except BaseException:
            console.say(
                f"the VM may still be there. The command that was cut short ends it when it is "
                f"run again, and so does: experiments/probe stop {ws}"
            )
            raise

    def _save(self, approval: Approval) -> None:
        self.approval = approval
        approvals.save(approval)


def _take_up(driver: Driver, progress: _Progress, timeout: int) -> None:
    """Settle what a command that was killed left behind, ending its VM when it is still there."""
    for attempt in progress.approval.attempts:
        if attempt.outcome != Outcome.RUNNING:
            continue
        ws = Path(attempt.workspace)
        run_id = _run_id(ws)
        ended = True
        if run_id is None:
            # Killed before it learned the run's ID, while the start it had begun went on.
            _say_leftover(driver)
        elif driver.active_run() == run_id:
            console.say(f"ending the run that a command cut short left in {ws}")
            with _vm_turn(driver, _Wait(timeout), run_id):
                ended = progress.end_run(driver, ws, attempt.package)
        progress.change(ws, outcome=Outcome.CUT_OFF)
        if not ended:
            raise PreflightError(1, "no other run can start while that VM is there")


@dataclass
class _ApprovedList:
    """The approved entries, as one command carries them out."""

    driver: Driver
    progress: _Progress
    setups: dict[Entry, _Setup]
    keep_vm: bool
    # What this command observed, and why it left an entry out, for the report.
    observed: dict[Entry, str] = field(default_factory=dict)
    left_out: dict[Entry, str] = field(default_factory=dict)

    def carry_out(self) -> None:
        """Every first try, then every repeat, until the list is over or has to end."""
        try:
            # What is owed a repeat is known only once the first tries are over.
            for owed in (Approval.first_tries, Approval.repeats):
                for entry in owed(self.progress.approval):
                    left = self.progress.approval.left()
                    if not approvals.covers(left, entry.limits):
                        why = f"{_amount(left)} are left, and it may use {_amount(entry.limits)}"
                        console.say(f"{_name(entry)} was not started: {why}")
                        self.left_out[entry] = why
                    elif not self._try(self.setups[entry]):
                        return
        except ListEnded as e:
            console.say_refusal(e)

    def report(self) -> int:
        """Print one line for each entry; 0 when each has a result."""
        approval = self.progress.approval
        width = max(len(_name(entry)) for entry in approval.entries) + 5
        print()
        for entry in approval.entries:
            print(f"{_name(entry):<{width}}{self._standing(entry)}", flush=True)
        return 0 if all(map(approval.has_result, approval.entries)) else 1

    def _standing(self, entry: Entry) -> str:
        """How <entry> stands, once the command is over."""
        attempts = self.progress.approval.attempts_of(entry)
        if entry in self.observed:
            return f"result: observed {self.observed[entry]}"
        if self.progress.approval.has_result(entry):
            ws = next(a.workspace for a in attempts if a.outcome == Outcome.RESULT)
            return f"result, from an earlier command: {ws}"
        left_out = self.left_out.get(entry)
        if not attempts:
            return f"not started: {left_out or 'the list ended before it'}"
        last = attempts[-1]
        standing = "no result" if last.outcome == Outcome.NO_RESULT else "cut off"
        return f"{standing}: {last.workspace}" + (
            f" (not started again: {left_out})" if left_out else ""
        )

    def _try(self, setup: _Setup) -> bool:
        """Run <setup> once and settle its attempt; return whether the list goes on."""
        entry = setup.entry
        console.say(f"{_name(entry)}: starting")
        wait = _Wait(setup.options.timeout)
        failure: StepFailed | DriverError | GateFailure | ListEnded | None = None
        with _vm_turn(self.driver, wait, None):
            _refuse_changed_source(setup)
            ws = cursor_app.arrange(setup.package, entry.package, entry.variant)
            write_source(ws, setup.options.source)
            self.progress.begin(
                Attempt(
                    package=entry.package,
                    variant=entry.variant,
                    workspace=str(ws),
                    outcome=Outcome.RUNNING,
                    used=entry.limits,
                )
            )
            driver_ids = self._start(setup, ws, wait)
            try:
                cursor_app.act(
                    self.driver,
                    ws,
                    GuestWorkspace.of(entry.package, ws),
                    setup.definition,
                    self.progress.approval.app_version,
                )
            except (StepFailed, DriverError, GateFailure, ListEnded) as e:
                failure = e
            except BaseException:
                # An interruption, or a fault of the harness, which every later entry would meet.
                self.progress.end_run(self.driver, ws, entry.package)
                self.progress.change(ws, outcome=Outcome.CUT_OFF)
                raise
            if failure is not None and self.keep_vm:
                self.progress.change(ws, outcome=_refuse_run(ws, failure), kept=True)
                console.say(f"the VM is kept; end it with: experiments/probe stop {ws}")
                return False
            ended = self.progress.end_run(self.driver, ws, entry.package)

        if failure is None and self._driver_changed(driver_ids):
            failure = GateFailure(
                "the driver changed during the run, so a record could not name the files that "
                "ran it"
            )
        if failure is not None:
            outcome = _refuse_run(ws, failure)
        else:
            (ws / cursor_app.UNFINISHED).unlink()
            outcome = Outcome.RESULT if self._judge(setup, ws) else Outcome.NO_RESULT
        self.progress.change(ws, outcome=outcome)
        # A VM that is still there would hold up every later entry.
        return ended and not isinstance(failure, ListEnded)

    def _start(self, setup: _Setup, ws: Path, wait: _Wait) -> dict[str, str]:
        """Start <setup>'s run once no other is in the way, write the driver's ID of it to
        `<ws>/vm_run.json`, and return the ids of the driver's files, which `<ws>` also gets."""
        approval = self.progress.approval
        try:
            while True:
                # Again after each wait, which can be long enough for the driver to be updated.
                driver_ids = self.driver.file_ids()
                _write_json(ws / "vm_driver.json", dict(driver_ids))
                run_id = _start_unless_busy(self.driver, approval.app_version, setup.entry, wait)
                if run_id is not None:
                    break
                _refuse_changed_source(setup)
            vm_run = VmRun(run=run_id, approval=approval.id)
            _write_json(ws / "vm_run.json", vm_run.model_dump(mode="json"))
        except BaseException as e:
            # Nothing is sent before `run start` is over.
            self.progress.change(ws, outcome=Outcome.CUT_OFF, used=_NOTHING)
            if isinstance(e, ListEnded):
                _write_unfinished(ws, e)
            else:
                _say_leftover(self.driver)
            raise
        return driver_ids

    def _judge(self, setup: _Setup, ws: Path) -> bool:
        """Judge and record <ws>, or print the record for a dry run; whether it gave a result."""
        try:
            result = cursor_app.judge(setup.manifest, ws, setup.definition)
        except GateFailure as e:
            refused(e, ws)
            return False
        if record_result(setup.manifest, ws, result, setup.options) != 0:
            return False
        # A VM probe's answer is always computed.
        assert isinstance(result.outcome, Observed)
        self.observed[setup.entry] = json_values.dumps_line(result.outcome.value)
        return True

    def _driver_changed(self, ids: dict[str, str]) -> bool:
        try:
            return self.driver.file_ids() != ids
        except SourceMapError:
            # A file of the driver that can't be read any more.
            return True


def _stop(ws: Path) -> int:
    vm_run = _read_vm_run(ws)
    if vm_run is None:
        raise PreflightError(1, f"{ws} names no run of a VM (vm_run.json)")
    timeout = timeout_from_environment()
    driver = Driver.from_environment()
    with approvals.locked(vm_run.approval):
        progress = _Progress(approvals.load(vm_run.approval))
        attempts = progress.approval.attempts
        attempt = next((a for a in attempts if Path(a.workspace).resolve() == ws.resolve()), None)
        if attempt is None:
            raise PreflightError(1, f"approval {vm_run.approval} has no attempt in {ws}")
        active = driver.active_run()
        if active != vm_run.run:
            now = "no run is active" if active is None else f"the active run is {active}"
            raise PreflightError(1, f"{ws} is of run {vm_run.run}, but {now}; nothing was ended")
        # As the approval spells it, which a relative path or a symlink may not.
        ws = Path(attempt.workspace)
        with _vm_turn(driver, _Wait(timeout), vm_run.run):
            if not progress.end_run(driver, ws, attempt.package):
                return 1
        cut_off = attempt.outcome == Outcome.RUNNING
        progress.change(ws, outcome=Outcome.CUT_OFF if cut_off else attempt.outcome, kept=False)
    console.say(f"ended run {vm_run.run}")
    return 0


class _Wait:
    """A wait of at most <timeout> seconds, over every `pause`."""

    def __init__(self, timeout: int) -> None:
        self.timeout = timeout
        self._deadline = time.monotonic() + timeout
        self._say_at = 0.0

    def pause(self, awaited: str) -> bool:
        """Sleep until the next poll, saying about once a minute that this waits for <awaited>;
        False, at once, when the time is up."""
        now = time.monotonic()
        if now >= self._deadline:
            return False
        if now >= self._say_at:
            console.say(f"waiting for {awaited}, up to {self._deadline - now:.0f}s more")
            self._say_at = now + _SAY_SECONDS
        time.sleep(min(_POLL_SECONDS, self._deadline - now))
        return True


@contextmanager
def _vm_turn(driver: Driver, wait: _Wait, run_id: str | None) -> Iterator[None]:
    """Hold the VM for this command, with <run_id> as the active run, or none for None.

    `ListEnded` when the time is up first.
    """
    path = state_dir() / "probe-vm.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    while True:
        # Let go of before each pause, so that `probe stop` can end the run this one waits for.
        with path.open("w") as file:
            held = _try_lock(file.fileno())
            active = driver.active_run()
            if held and active == run_id:
                yield
                return
        if active is not None:
            awaited = f"run {active} to end"
        else:
            awaited = "another probe command to be done with the VM"
        if wait.pause(awaited):
            continue
        if active is not None:
            raise _still_busy(active, wait)
        raise ListEnded(f"another probe command still had the VM after {wait.timeout}s")


def _try_lock(fd: int) -> bool:
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return False
    return True


def _start_unless_busy(driver: Driver, app_version: str, entry: Entry, wait: _Wait) -> str | None:
    """Start <entry>'s run and return its ID; None after a pause when another run was in the way.

    `ListEnded` when it can't be started, or when the time is up.
    """
    try:
        # Not its subagents' models, which the driver can neither see nor limit.
        return driver.start(app_version, entry.limits, _chat_models(entry))
    except RunExists:
        pass
    except DriverError as e:
        _say_leftover(driver)
        raise ListEnded("the run could not be started:", *e.lines, detail=e.detail) from None
    active = driver.active_run()
    if not wait.pause("another run to end" if active is None else f"run {active} to end"):
        raise _still_busy(driver.active_run(), wait)
    return None


def _still_busy(active: str | None, wait: _Wait) -> ListEnded:
    if active is None:
        return ListEnded(
            f"after {wait.timeout}s there was still a VM in the way that has no run record.",
            "it is left over from an earlier start, or another start is still under way. If no "
            "start is under way, remove it with: grok-vm.sh run stop",
        )
    return ListEnded(
        f"run {active} was still active after {wait.timeout}s.",
        "this command never ends a run it did not start. If another probe command left it "
        "behind, end it with: experiments/probe stop <its workspace>",
        "once that run has ended, run the same command again.",
    )


def _say_leftover(driver: Driver) -> None:
    """Name a run that a start of this approval's, failed or cut off, may have left active."""
    try:
        active = driver.active_run()
    except DriverError:
        return
    if active is not None:
        console.say(
            f"run {active} is active, and may be this approval's. If nobody else started it, "
            "end it with: grok-vm.sh run stop"
        )


def _refuse_changed_source(setup: _Setup) -> None:
    """End the list when <setup>'s code changed since this command began, before a chat is spent
    on a run that could not be recorded. A dry run records nothing."""
    if setup.options.dry_run:
        return
    changed = source_changed(setup.options.source, setup.package)
    if changed is not None:
        raise ListEnded(
            f"{_name(setup.entry)} was not started:",
            *changed.lines,
            "once the files are settled, run the same command again.",
        )


def _refuse_run(ws: Path, failure: StepFailed | DriverError | GateFailure | ListEnded) -> Outcome:
    """Print why the run of <ws> gave no result, leave it there for the judge, and return the
    outcome."""
    _write_unfinished(ws, failure)
    refused(failure, ws)
    return Outcome.CUT_OFF if isinstance(failure, ListEnded) else Outcome.NO_RESULT


def _write_unfinished(ws: Path, failure: console.Refusal) -> None:
    text = "\n".join((*failure.lines, *failure.detail))
    (ws / cursor_app.UNFINISHED).write_text(text + "\n", encoding="utf-8")


def _load(package: Path, variant: str) -> tuple[CursorAppProbe[Any], Manifest]:
    """<package>'s definition and manifest, refused unless it is a VM probe with <variant>."""
    definition, manifest = load_package(package)
    if not isinstance(definition, CursorAppProbe):
        raise PreflightError(
            1,
            f"{package.name} does not run in a VM; run it with: experiments/probe run "
            f"{package.name}",
        )
    if variant not in definition.variants:
        raise PreflightError(
            1,
            f"{package.name} declares no fixture variant {variant!r}, only "
            f"{', '.join(definition.variants)}",
        )
    return definition, manifest


def _entry(package: str, variant: str, definition: CursorAppProbe[Any]) -> Entry:
    return Entry(
        package=package,
        variant=variant,
        models=definition.models,
        subagent_models=definition.subagent_models,
        limits=definition.limits,
    )


def _read_vm_run(ws: Path) -> VmRun | None:
    """`<ws>/vm_run.json`, or `None` when the workspace has none or it is invalid."""
    try:
        return VmRun.model_validate(
            json_values.loads((ws / "vm_run.json").read_text(encoding="utf-8"))
        )
    except ValueError, OSError:
        # `ValidationError` is a `ValueError`.
        return None


def _run_id(ws: Path) -> str | None:
    vm_run = _read_vm_run(ws)
    return None if vm_run is None else vm_run.run


def _write_json(path: Path, value: json_values.JsonValue) -> None:
    path.write_text(json_values.dumps(value) + "\n", encoding="utf-8")


def _chat_models(entry: Entry) -> tuple[str, ...]:
    """The names <entry>'s chats may use, each once."""
    return tuple(dict.fromkeys(name for names in entry.models for name in names))


def _all_models(entry: Entry) -> tuple[str, ...]:
    return tuple(dict.fromkeys((*_chat_models(entry), *entry.subagent_models)))


def _name(entry: Entry) -> str:
    """How `probe request` takes <entry>."""
    if entry.variant == ASSERTION_VARIANT:
        return entry.package
    return f"{entry.package}:{entry.variant}"


def _amount(limits: Limits, joined: str = " and ") -> str:
    chats = f"{limits.chats} chat{'' if limits.chats == 1 else 's'}"
    return f"{chats}{joined}{limits.messages} message{'' if limits.messages == 1 else 's'}"
