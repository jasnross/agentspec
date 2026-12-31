"""The VM family: a script carries out the probe in the Grok Build desktop app, in a VM.

Packages here differ in their fixtures, their steps, and the expressions that read the run. The
steps act on the app through a `Session` (`cursor_app/session.py`), so no definition calls the
VM's driver itself.

A run leaves these in its workspace for the judge:

    <ws>/capture/payloads.jsonl   what the hooks captured, copied out of the VM
    <ws>/session.jsonl            what the steps observed, one observation a line
    <ws>/tool_version             the app's version, as the driver reported it
    <ws>/unfinished               only when the run gave no result; it says why

`project/` and `capture/` are arranged on this Mac and copied into the VM, so the paths in them
are the VM's.
"""

import shutil
from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from probe_harness import json_values, views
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
from probe_harness.cursor_app.driver import DriverAbility, Limits
from probe_harness.cursor_app.session import GuestWorkspace, ModelNames, Session
from probe_harness.families.base import (
    GateFailure,
    JudgeResult,
    ProbeFunctions,
    WrongVersion,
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
        probe.functions.judge(run)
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
        {sent for line in lines for sent in _sent_versions(line_document(line))}
        - {version, _HEADLESS}
    )
    if others:
        raise GateFailure(
            f"the capture holds payloads of app version {', '.join(others)}, but the run was on "
            f"{version}"
        )


def _sent_versions(value: JsonValue) -> Iterator[str]:
    """Every `cursor_version` in <value>, however deep: a hook may wrap the payload it got."""
    match value:
        case dict():
            for key, item in value.items():
                if key == "cursor_version" and isinstance(item, str):
                    yield item
                else:
                    yield from _sent_versions(item)
        case list():
            for item in value:
                yield from _sent_versions(item)
        case _:
            pass
