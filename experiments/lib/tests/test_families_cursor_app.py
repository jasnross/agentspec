"""The VM family: arranging a workspace for the VM, and judging one that a run has finished."""

import json
import os
from collections.abc import Mapping
from pathlib import Path
from typing import Any

import pytest
from probe_harness.capture import line_document
from probe_harness.contract import Manifest
from probe_harness.cursor_app import session as session_module
from probe_harness.cursor_app.driver import Driver, Limits
from probe_harness.cursor_app.session import GuestWorkspace
from probe_harness.families import cursor_app, load_package, record_package
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.gates import GateFailure
from probe_harness.record import JudgeResult, Observed
from probe_harness.source import source_map, write_source

from tests.conftest import (
    EXPERIMENTS_DIR,
    STUBS,
    VM_CHAT,
    VM_SIGHTING,
    GrokVm,
    finish_vm_run,
    put_vm_package,
)


@pytest.fixture
def package(tree: Path) -> Path:
    return put_vm_package(tree)


@pytest.fixture
def ws(package: Path) -> Path:
    """An arranged workspace, whose run has not finished."""
    return cursor_app.arrange(package, "vm-pkg", "assertion")


def _loaded(package: Path) -> tuple[CursorAppProbe[Any], Manifest]:
    definition, manifest = load_package(package)
    assert isinstance(definition, CursorAppProbe)
    return definition, manifest


def _judge(package: Path, ws: Path) -> JudgeResult:
    definition, manifest = _loaded(package)
    return cursor_app.judge(manifest, ws, definition)


def _refusal(package: Path, ws: Path) -> tuple[str, ...]:
    with pytest.raises(GateFailure) as exc:
        _judge(package, ws)
    return exc.value.lines


def _stop(**fields: Any) -> dict[str, Any]:
    return {"hook_event_name": "stop", **fields}


def _arranged_texts(ws: Path) -> dict[str, str]:
    return {
        path.relative_to(ws).as_posix(): path.read_text(encoding="utf-8")
        for folder in ("project", "capture")
        for path in (ws / folder).rglob("*")
        if path.is_file()
    }


def test_arranging_fills_in_the_paths_of_the_vm(ws: Path, tmp_path: Path) -> None:
    guest = f"/Users/admin/agentspec-probes/vm-pkg/{ws.name}"
    texts = _arranged_texts(ws)

    assert texts["capture/dump-hook.sh"] == (
        f"#!/bin/sh\n# {guest}/capture /usr/bin/jq /usr/bin/python3 {guest}/stubs/fx_server.py\n"
        f'. "{guest}/stubs/cursor-answer-hook.sh" >> "{guest}/capture/payloads.jsonl"\n'
    )
    config = json.loads(texts["project/.cursor/hooks.json"])
    assert config["hooks"]["stop"] == [{"command": f"{guest}/capture/dump-hook.sh"}]
    assert config["args"] == ["/usr/bin/python3", f"{guest}/stubs/fx_server.py", f"{guest}/capture"]
    for name, text in texts.items():
        assert "{{" not in text, name
        assert str(tmp_path) not in text, name
        assert str(EXPERIMENTS_DIR) not in text, name
    assert os.access(ws / "capture" / "dump-hook.sh", os.X_OK)


def test_arranging_brings_the_stubs_along(ws: Path) -> None:
    assert sorted(path.name for path in (ws / "stubs").iterdir()) == [
        "cursor-answer-hook.sh",
        "fx_server.py",
    ]
    for path in (ws / "stubs").iterdir():
        assert path.read_bytes() == (STUBS / path.name).read_bytes()


def test_a_package_without_a_capture_hook_is_refused(
    package: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    (package / "fixtures" / "capture" / "dump-hook.sh").unlink()

    with pytest.raises(SystemExit) as exc:
        cursor_app.arrange(package, "vm-pkg", "assertion")
    assert exc.value.code == 1
    assert "vm-pkg has no fixtures/capture/dump-hook.sh" in capsys.readouterr().err


def _committed_variants() -> list[tuple[str, str]]:
    """Every committed VM package with each of its variants."""
    found: list[tuple[str, str]] = []
    for path in sorted(EXPERIMENTS_DIR.glob("*/probe.json")):
        definition, _ = load_package(path.parent)
        if isinstance(definition, CursorAppProbe):
            found += [(path.parent.name, variant) for variant in definition.variants]
    return found


@pytest.mark.parametrize(("name", "variant"), _committed_variants())
def test_every_vm_package_arranges(name: str, variant: str) -> None:
    ws = cursor_app.arrange(EXPERIMENTS_DIR / name, name, variant)
    assert os.access(ws / "capture" / "dump-hook.sh", os.X_OK)


def test_acting_leaves_a_capture_that_never_satisfies_wait_for_to_the_judge(
    package: Path, ws: Path, grok_vm: GrokVm, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(cursor_app, "WAIT_FOR_SECONDS", 0.05)
    monkeypatch.setattr(session_module, "_POLL_SECONDS", 0.01)
    grok_vm.configure(sends=[{"lines": [{"hook_event_name": "start"}]}])
    definition, _ = _loaded(package)
    driver, guest = Driver.from_environment(), GuestWorkspace.of("vm-pkg", ws)
    driver.start("3.36.19", definition.limits, ("Grok 4.7 High",))
    used: list[Limits] = []

    cursor_app.act(driver, ws, guest, definition, "3.36.19")
    assert cursor_app.end_run(driver, ws, guest, count=used.append)

    assert used == [Limits(chats=1, messages=1)]
    assert (ws / "tool_version").read_text(encoding="utf-8") == "3.36.19\n"
    (ws / "unfinished").unlink()
    assert _refusal(package, ws)[0] == "the run does not satisfy the wait_for of vm-pkg"


def test_the_hooks_named_for_approval_are_the_project_s_each_once(ws: Path) -> None:
    config = {"hooks": {"stop": [{"command": "b"}, {"command": "a"}], "start": [{"command": "b"}]}}
    path = ws / "project" / ".cursor" / "hooks.json"
    path.write_text(json.dumps(config), encoding="utf-8")
    assert cursor_app._hook_commands(ws) == ("b", "a")

    path.unlink()
    assert cursor_app._hook_commands(ws) == ()


def test_a_finished_run_is_judged_from_its_capture_and_its_observations(
    package: Path, ws: Path
) -> None:
    finish_vm_run(ws)

    assert _judge(package, ws) == JudgeResult(Observed(True))
    assert json.loads((ws / "view.json").read_text(encoding="utf-8")) == {
        "lines": [_stop()],
        "observations": [VM_CHAT, VM_SIGHTING],
    }


def test_an_unfinished_run_is_refused_with_what_its_file_says(package: Path, ws: Path) -> None:
    says = (ws / "unfinished").read_text(encoding="utf-8")
    assert says == "the run did not finish\n"
    finish_vm_run(ws)
    (ws / "unfinished").write_text("the step failed\nand why\n", encoding="utf-8")

    assert _refusal(package, ws) == (
        f"{ws} holds a run that gave no result:",
        "  the step failed",
        "  and why",
    )


def test_an_unrecognized_capture_line_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [_stop(), {"other": 1}])

    assert _refusal(package, ws)[:2] == (
        "the capture holds 1 line(s) the payload model does not recognize:",
        "  line 2: hook_event_name: Field required",
    )


@pytest.mark.parametrize(
    ("line", "problem"),
    [
        ("{not json", "is not JSON: "),
        ('{"kind":"chat"}', "is not an observation: chat.name: Field required"),
        ('{"kind":"other"}', "is not an observation: Input tag 'other' found"),
        ("[]", "is not an observation: "),
    ],
)
def test_a_line_that_is_no_observation_is_refused_by_its_number(
    package: Path, ws: Path, line: str, problem: str
) -> None:
    finish_vm_run(ws)
    session = ws / "session.jsonl"
    session.write_text(session.read_text(encoding="utf-8") + line + "\n", encoding="utf-8")

    assert _refusal(package, ws)[0].startswith(f"{session} line 3 {problem}")


def test_a_run_without_observations_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws)
    (ws / "session.jsonl").unlink()

    assert _refusal(package, ws)[0] == f"no observations at {ws / 'session.jsonl'}"


@pytest.mark.parametrize(
    "line",
    [
        _stop(cursor_version="3.36.4"),
        # As a hook writes it that wraps the payload.
        _stop(payload={"cursor_version": "3.36.4"}),
    ],
    ids=["in the payload", "in an envelope"],
)
def test_a_payload_of_another_version_is_refused(
    package: Path, ws: Path, line: Mapping[str, Any]
) -> None:
    finish_vm_run(ws, [_stop(cursor_version="3.36.19"), line])

    assert _refusal(package, ws) == (
        "the capture holds payloads of app version 3.36.4, but the run was on 3.36.19",
    )


def test_the_run_s_own_version_and_headless_are_accepted(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [_stop(cursor_version="3.36.19"), _stop(cursor_version="headless")])

    assert _judge(package, ws) == JudgeResult(Observed(True))


def test_a_run_that_does_not_satisfy_wait_for_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [{"hook_event_name": "start"}])

    assert _refusal(package, ws)[0] == "the run does not satisfy the wait_for of vm-pkg"
    # Written before `wait_for` is checked, so it is there to look into the refusal.
    assert (ws / "view.json").is_file()


def test_a_number_of_lines_cuts_the_capture_and_keeps_every_observation(
    package: Path, ws: Path
) -> None:
    finish_vm_run(ws, [{"hook_event_name": "start"}, _stop()])
    definition, _ = _loaded(package)

    run = cursor_app.parse(ws, definition, lines=1)

    assert [line_document(line) for line in run.lines] == [{"hook_event_name": "start"}]
    assert run.said("word", "KESTREL-41") is True
    assert run.chat("word").window == "agents"


@pytest.mark.parametrize(
    "document",
    [
        [],
        {"lines": []},
        {"lines": [], "observations": {}},
        {"lines": [], "observations": [], "more": []},
    ],
    ids=repr,
)
def test_a_sample_of_another_shape_is_refused(package: Path, document: Any) -> None:
    definition, _ = _loaded(package)

    with pytest.raises(GateFailure, match="t: input must hold a list of lines and one of"):
        cursor_app.parse_sample(document, "t", definition)


def test_a_sample_s_bad_observation_is_refused_by_its_place(package: Path) -> None:
    definition, _ = _loaded(package)
    document: Any = {"lines": [], "observations": [VM_CHAT, {"kind": "setting"}]}

    with pytest.raises(GateFailure) as exc:
        cursor_app.parse_sample(document, "t", definition)
    assert exc.value.lines == (
        "t: observations[1] is not an observation: setting.setting: Field required",
    )


def test_probe_record_records_a_finished_workspace(package: Path, ws: Path, tree: Path) -> None:
    finish_vm_run(ws)
    write_source(ws, source_map(package))

    assert record_package("vm-pkg", ws, None, dry_run=False, experiments_dir=tree) == 0

    (path,) = (package / "results").glob("*.json")
    written = json.loads(path.read_text(encoding="utf-8"))
    assert written["status"] == "confirmed"
    assert written["tool_version"] == "3.36.19"
    assert written["vm_driver"] == {"grok-vm.sh": "2" * 40}


@pytest.mark.parametrize("dry_run", [False, True])
def test_probe_record_refuses_an_unfinished_workspace(
    package: Path, ws: Path, tree: Path, capsys: pytest.CaptureFixture[str], dry_run: bool
) -> None:
    write_source(ws, source_map(package))

    assert record_package("vm-pkg", ws, None, dry_run=dry_run, experiments_dir=tree) == 1

    assert "  the run did not finish\n" in capsys.readouterr().err
    assert not (package / "results").exists()
