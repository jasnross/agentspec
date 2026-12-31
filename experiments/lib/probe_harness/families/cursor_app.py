"""The VM family: a script carries out the probe in the Grok Build desktop app, in a VM.

Packages here differ in their fixtures, their steps, and the expressions that read the run. The
steps act on the app through a `Session` (`cursor_app/session.py`), so no definition calls the
VM's driver itself.

A run leaves these in its workspace for the judge:

    <ws>/capture/payloads.jsonl   what the hooks captured, copied out of the VM
    <ws>/session.jsonl            what the steps observed, one observation a line
    <ws>/tool_version             the app's version, as the driver reported it
    <ws>/unfinished               only when the run gave no result; it says why

It also leaves its prompts, what each look read, and the evidence the driver saved, which only a
person reads. `probe run --approval` (`vm_runs.py`) starts the VM, and calls `arrange`, `act`,
`end_run` and `judge` in turn.

`project/` and `capture/` are arranged on this Mac and copied into the VM, so the paths in them
are the VM's.
"""

import contextlib
import shutil
from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from probe_harness import console, json_values, views
from probe_harness.capture import (
    CAPTURE_DIR,
    FX_SERVER,
    HOOK_LIB,
    Unparsed,
    capture_script,
    line_document,
    lines_of_sample,
    read_lines,
    recognized,
    refuse_unrecognized,
    template_tree,
)
from probe_harness.contract import Manifest
from probe_harness.cursor_app.driver import Driver, DriverAbility, DriverError, Limits
from probe_harness.cursor_app.session import (
    GuestWorkspace,
    ListEnded,
    ModelNames,
    Session,
    SessionSetup,
    StepFailed,
)
from probe_harness.families.base import (
    GateFailure,
    JudgeResult,
    ProbeFunctions,
    WrongVersion,
    call,
    decide,
    file_lines,
    kept_on_failure,
    run_wait_for,
)
from probe_harness.json_values import JsonValue
from probe_harness.models.cursor_session import OBSERVATION, AppRun, Observation
from probe_harness.models.raw import ProviderModel, field_path
from probe_harness.workspace import create_workspace

# The capture hook runs the VM's jq, so a run needs no tool of its own on this Mac.
FAMILY_TOOLS: tuple[str, ...] = ()

# How long `wait_for` is polled once the steps are done.
WAIT_FOR_SECONDS = 30

# The file that marks a workspace whose run gave no result. Arranging writes it and only a run
# that passed removes it, so a run that was killed leaves it in place.
UNFINISHED = "unfinished"

# Where a session writes its observations.
SESSION_FILE = "session.jsonl"

_GUEST_JQ = "/usr/bin/jq"
_GUEST_PYTHON = "/usr/bin/python3"

# What a hook sends as `cursor_version` when the Agents Window's background process runs it.
_HEADLESS = "headless"


@dataclass(frozen=True)
class CursorAppProbe[P: ProviderModel]:
    # Carries out the probe in the app.
    steps: Callable[[Session[P]], None]
    # The model one capture line is parsed against.
    payload: type[P]
    # Whether the run holds everything the judge needs; polled for `WAIT_FOR_SECONDS` once the
    # steps are done, then checked by the judge.
    wait_for: Callable[[AppRun[P]], bool]
    assertion: Callable[[AppRun[P]], JsonValue]
    # For each kind of chat, the menu names it may use, in order. The menu's name for one model
    # changes from day to day.
    models: tuple[ModelNames, ...]
    # The most one run may use, with messages that hooks send and restarted chats included.
    limits: Limits
    # Models its subagents name themselves, which the driver can't see or limit.
    subagent_models: tuple[str, ...] = ()
    # The driver abilities the steps use. The session refuses an operation needing any other.
    needs: tuple[DriverAbility, ...] = ()
    variants: tuple[str, ...] = ("assertion",)
    functions: ProbeFunctions[AppRun[P]] = field(default_factory=ProbeFunctions)
    # Wrong versions of the expressions; see `WrongVersion`.
    wrong_versions: tuple[WrongVersion, ...] = ()


def arrange(package: Path, name: str, variant: str) -> Path:
    """Create a workspace holding what the run copies into the VM, and return its root.

    It is marked `UNFINISHED` until the run removes the mark.
    """
    ws = create_workspace(name, variant)
    with kept_on_failure(ws):
        (ws / UNFINISHED).write_text("the run did not finish\n", encoding="utf-8")
        _materialize(package, ws, GuestWorkspace.of(name, ws), variant)
    return ws


def act(
    driver: Driver,
    ws: Path,
    guest: GuestWorkspace,
    probe: CursorAppProbe[Any],
    app_version: str,
) -> None:
    """Carry out the probe in the run that <driver> has started for <ws>.

    Raises `ListEnded` for a problem that every later probe would meet too, and `StepFailed`,
    `DriverError` or `GateFailure` for one that leaves only this run without a result. The run
    is still active afterwards; `end_run` ends it.
    """
    _record_app_version(driver, ws, app_version)
    session = Session(
        SessionSetup(
            driver=driver,
            ws=ws,
            guest=guest,
            payload=probe.payload,
            models=probe.models,
            needs=probe.needs,
            hook_commands=_hook_commands(ws),
        )
    )
    session.check_plugins()
    driver.put(ws / "project", guest.project)
    driver.put(ws / CAPTURE_DIR, guest.capture)
    driver.put(ws / "stubs", guest.stubs)

    call("steps", probe.steps, session, refusals=(StepFailed, DriverError, ListEnded))

    def arrived(run: AppRun[Any]) -> bool:
        try:
            return run_wait_for(probe.wait_for, run)
        except GateFailure:
            return False

    # The judge checks `wait_for` again and says what is missing, so time running out is no
    # failure here.
    with contextlib.suppress(StepFailed):
        session.wait_until(arrived, timeout=WAIT_FOR_SECONDS)
    session.check_plugins()


def end_run(
    driver: Driver, ws: Path, guest: GuestWorkspace, *, count: Callable[[Limits], None]
) -> bool:
    """End the run of <ws> and bring what it left into <ws>; return whether its VM is gone.

    <count> receives what the run used, and isn't called when the driver can't say. Each
    failure is printed, and the steps after it still run.
    """
    try:
        _fetch_capture(driver, ws, guest)
    except DriverError as e:
        _say_failure("the capture could not be copied out of the VM", e)
    try:
        # Read last before the stop, which closes the app: until then a hook can still send.
        # Whatever the versions beside it are, since the driver closes the app when a run passes
        # its limits, and the count matters most then.
        count(driver.status().used)
    except (DriverError, OSError) as e:
        _say_failure(
            "what the run used could not be read, so what the approval counts for it stays", e
        )
    try:
        evidence = driver.stop()
    except DriverError as e:
        _say_failure(f"the VM is still there; end it with: experiments/probe stop {ws}", e)
        return False
    try:
        shutil.copytree(evidence, ws / "evidence", dirs_exist_ok=True)
    except OSError as e:
        _say_failure(f"the evidence could not be copied from {evidence}", e)
    return True


def parse[P: ProviderModel](
    ws: Path, probe: CursorAppProbe[P], *, lines: int | None = None
) -> AppRun[P]:
    """The run <ws> holds, refusing an unrecognized capture line and a bad observation.

    <lines> reads only that many capture lines, and still every observation.
    """
    captured = read_lines(ws, probe.payload, lines=lines)
    refuse_unrecognized(ws, captured)
    return AppRun(tuple(recognized(captured)), _read_observations(ws / SESSION_FILE))


def parse_sample[P: ProviderModel](
    document: JsonValue, label: str, probe: CursorAppProbe[P]
) -> AppRun[P]:
    """A sample's input, `{"lines": […], "observations": […]}`, as `parse` would have read it."""
    match document:
        case {"lines": list() as lines, "observations": list() as observations, **rest} if not rest:
            return AppRun(
                tuple(recognized(lines_of_sample(lines, label, probe.payload))),
                tuple(
                    _observation(value, f"{label}: observations[{index}]")
                    for index, value in enumerate(observations)
                ),
            )
        case _:
            raise GateFailure(f"{label}: input must hold a list of lines and one of observations")


def judge(manifest: Manifest, ws: Path, probe: CursorAppProbe[Any]) -> JudgeResult:
    """Judge a run's workspace, for a live run and for `probe record` alike.

    Refuses a workspace whose run gave no result, one with a capture line or an observation that
    can't be read, one with a payload from another version of the app, and one that doesn't
    satisfy `wait_for`. Writes `view.json`.
    """
    unfinished = ws / UNFINISHED
    if unfinished.exists():
        raise GateFailure(
            f"{ws} holds a run that gave no result:",
            *(f"  {line}" for line in file_lines(unfinished)),
        )
    run = parse(ws, probe)
    _refuse_another_version(ws, run.lines)
    payloads = ws / CAPTURE_DIR / "payloads.jsonl"
    views.write_app_view(payloads, ws / SESSION_FILE, ws / "view.json")
    if not run_wait_for(probe.wait_for, run):
        raise GateFailure(
            f"the run does not satisfy the wait_for of {manifest.path.parent.name}",
            f"it lacks something this probe waits for; see {payloads} and {ws / SESSION_FILE}.",
        )
    if probe.functions.judge is not None:
        call("judge function", probe.functions.judge, run)
    return decide(probe.assertion, run)


def _materialize(package: Path, ws: Path, guest: GuestWorkspace, variant: str) -> None:
    """Fill in `project/`, `capture/` and `stubs/` as they are to be in the VM."""
    stubs = ws / "stubs"
    stubs.mkdir()
    for stub in (HOOK_LIB, FX_SERVER):
        shutil.copy(stub, stubs)

    capture = ws / CAPTURE_DIR
    shared = {
        "CAPTURE": guest.capture,
        "PYTHON": _GUEST_PYTHON,
        "FX_SERVER": f"{guest.stubs}/{FX_SERVER.name}",
    }
    template_tree(
        package / "fixtures" / CAPTURE_DIR,
        capture,
        JQ=_GUEST_JQ,
        PAYLOADS=guest.payloads,
        HOOK_LIB=f"{guest.stubs}/{HOOK_LIB.name}",
        **shared,
    )
    script = capture_script(package, capture)

    project = ws / "project"
    project.mkdir()
    template_tree(
        package / "fixtures" / variant,
        project,
        CAPTURE_SCRIPT=f"{guest.capture}/{script.name}",
        **shared,
    )


def _record_app_version(driver: Driver, ws: Path, app_version: str) -> None:
    """Write the app's version to `<ws>/tool_version`, refusing any but <app_version>."""
    status = driver.status()
    versions = {"the app": status.app_version, "its background program": status.daemon_version}
    if not any(versions.values()):
        raise ListEnded(
            "the driver reports no app version: Grok Build isn't running in the VM, or the driver "
            "is older than every VM probe needs"
        )
    # A wrong version comes first: every later run would meet it, whatever else is missing.
    known = {program: version for program, version in versions.items() if version is not None}
    if set(known.values()) != {app_version}:
        raise ListEnded(
            f"the run was to be on app version {app_version}, but "
            + " and ".join(f"{program} is on {version}" for program, version in known.items())
        )
    for program in versions.keys() - known.keys():
        raise GateFailure(
            f"the driver reports no version of {program}: it isn't running, or the driver is "
            "older than this probe needs"
        )
    (ws / "tool_version").write_text(f"{app_version}\n", encoding="utf-8")


def _hook_commands(ws: Path) -> tuple[str, ...]:
    """Every command that the arranged project's hooks run, each once, in the file's order."""
    path = ws / "project" / ".cursor" / "hooks.json"
    if not path.is_file():
        return ()
    config = json_values.loads(path.read_text(encoding="utf-8"))
    return tuple(dict.fromkeys(_texts_at("command", config)))


def _fetch_capture(driver: Driver, ws: Path, guest: GuestWorkspace) -> None:
    payloads = ws / CAPTURE_DIR / "payloads.jsonl"
    if payloads.exists():
        return
    found = driver.exec(
        *("sh", "-c", 'if test -f "$1"; then echo yes; fi', "find-capture", guest.payloads)
    )
    # A run in which no hook fired has none, which the judge then refuses.
    if found.strip():
        driver.get(guest.payloads, payloads)


def _say_failure(problem: str, failure: DriverError | OSError) -> None:
    console.say(problem)
    if isinstance(failure, DriverError):
        console.say_refusal(failure)
    else:
        console.say(str(failure))


def _read_observations(path: Path) -> tuple[Observation, ...]:
    if not path.is_file():
        raise GateFailure(f"no observations at {path}", "the run's steps noted nothing.")
    observations: list[Observation] = []
    for number, line in enumerate(path.read_text(encoding="utf-8").split("\n"), start=1):
        if not line.strip():
            continue
        where = f"{path} line {number}"
        try:
            value = json_values.loads(line)
        except ValueError as e:
            raise GateFailure(f"{where} is not JSON: {e}") from None
        observations.append(_observation(value, where))
    return tuple(observations)


def _observation(value: JsonValue, where: str) -> Observation:
    try:
        return OBSERVATION.validate_python(value)
    except ValidationError as e:
        first = e.errors()[0]
        path = field_path(first["loc"])
        problem = f"{path}: {first['msg']}" if path else first["msg"]
        raise GateFailure(f"{where} is not an observation: {problem}") from None


def _refuse_another_version(ws: Path, lines: Sequence[ProviderModel | Unparsed]) -> None:
    """Refuse a capture in which a hook ran under another version of the app than the run's."""
    recorded = ws / "tool_version"
    # Recording refuses a workspace without one, and a dry run may still judge it.
    if not recorded.is_file():
        return
    version = recorded.read_text(encoding="utf-8").rstrip("\n")
    others = sorted(
        # However deep, since a hook may wrap the payload it got.
        {sent for line in lines for sent in _texts_at("cursor_version", line_document(line))}
        - {version, _HEADLESS}
    )
    if others:
        raise GateFailure(
            f"the capture holds payloads of app version {', '.join(others)}, but the run was on "
            f"{version}"
        )


def _texts_at(key: str, value: JsonValue) -> Iterator[str]:
    """Every text that <key> holds in <value>, however deep, in document order."""
    match value:
        case dict():
            for name, item in value.items():
                if name == key and isinstance(item, str):
                    yield item
                else:
                    yield from _texts_at(key, item)
        case list():
            for item in value:
                yield from _texts_at(key, item)
        case _:
            pass
