"""The caller of `grok-vm.sh`, against the stand-in driver and scripts a test writes."""

import os
import signal
import threading
import time
from pathlib import Path

import pytest
from probe_harness.cursor_app import driver as driver_module
from probe_harness.cursor_app.driver import (
    Driver,
    DriverAbility,
    DriverError,
    Limits,
    RunExists,
)

from tests.conftest import GrokVm

LIMITS = Limits(chats=2, messages=3)
MODELS = ("Grok 4.7 High", "Grok 4.7 High Fast")

# What the usage of a driver with nothing but what every run needs holds.
BASIC_USAGE = [
    "Usage: grok-vm.sh run start --master <version> --model <name>...",
    "       grok-vm.sh app new-chat --window agents|editor --model <name>... --prompt-file <file>",
    "       grok-vm.sh app plugins",
]


@pytest.fixture
def driver(grok_vm: GrokVm) -> Driver:
    return Driver.from_environment()


def _script(tmp_path: Path, text: str) -> Driver:
    script = tmp_path / "script.sh"
    script.write_text(f"#!/bin/sh\n{text}\n", encoding="utf-8")
    script.chmod(0o755)
    return Driver(script)


def test_the_driver_comes_from_the_environment(grok_vm: GrokVm) -> None:
    assert Driver.from_environment().script == grok_vm.script


@pytest.mark.parametrize("case", ["unset", "relative", "missing", "not executable"])
def test_an_unusable_probe_grok_vm_is_refused(
    grok_vm: GrokVm, monkeypatch: pytest.MonkeyPatch, case: str
) -> None:
    match case:
        case "unset":
            monkeypatch.delenv("PROBE_GROK_VM")
        case "relative":
            monkeypatch.chdir(grok_vm.script.parent)
            monkeypatch.setenv("PROBE_GROK_VM", "grok-vm.sh")
        case "missing":
            grok_vm.script.unlink()
        case _:
            grok_vm.script.chmod(0o644)
    with pytest.raises(DriverError, match="set PROBE_GROK_VM to the absolute path"):
        Driver.from_environment()


def test_a_driver_with_only_what_the_needs_call_for_is_accepted(
    grok_vm: GrokVm, driver: Driver
) -> None:
    grok_vm.configure(usage=[*BASIC_USAGE, "       grok-vm.sh app open-chat <chat-id>"])
    driver.require(())
    driver.require((DriverAbility.OPEN_CHAT,))


def test_every_missing_ability_is_named(grok_vm: GrokVm, driver: Driver) -> None:
    # `--model <name>...` on `run start`'s line says nothing about `app new-chat`.
    grok_vm.configure(
        usage=[BASIC_USAGE[0], "       grok-vm.sh app new-chat --model <name> --prompt-file <file>"]
    )
    with pytest.raises(DriverError) as exc:
        driver.require((DriverAbility.ALLOW_BLOCKED, DriverAbility.TEXTS))
    assert exc.value.lines == (
        "grok-vm.sh: this version of the driver lacks app plugins, app new-chat with "
        "--model <name>..., app new-chat with --allow-blocked, app texts",
    )


def test_every_ability_has_an_entry_in_the_usage_table(grok_vm: GrokVm, driver: Driver) -> None:
    grok_vm.configure(usage=BASIC_USAGE)
    for ability in DriverAbility:
        with pytest.raises(DriverError, match="lacks app"):
            driver.require((ability,))


def test_start_passes_the_limits_and_models_and_returns_the_run_s_id(
    grok_vm: GrokVm, driver: Driver
) -> None:
    run = driver.start("3.36.19", LIMITS, MODELS)
    assert driver.active_run() == run
    assert grok_vm.commands("run", "start") == [
        [
            *("run", "start", "--master", "3.36.19", "--max-chats", "2", "--max-messages", "3"),
            *("--model", MODELS[0], "--model", MODELS[1]),
        ]
    ]


def test_exit_code_3_of_run_start_means_that_another_run_exists(
    grok_vm: GrokVm, driver: Driver
) -> None:
    grok_vm.configure(start_exit=3)
    with pytest.raises(RunExists):
        driver.start("3.36.19", LIMITS, MODELS)

    grok_vm.configure(start_exit=1)
    with pytest.raises(DriverError) as exc:
        driver.start("3.36.19", LIMITS, MODELS)
    assert not isinstance(exc.value, RunExists)
    assert exc.value.lines == ("grok-vm.sh run start: exited 1",)
    assert exc.value.detail == ("Error: the run could not start",)


def test_exit_code_3_of_another_command_says_nothing_about_a_run(tmp_path: Path) -> None:
    with pytest.raises(DriverError) as exc:
        _script(tmp_path, "exit 3").status()
    assert not isinstance(exc.value, RunExists)


def test_status_gives_the_count_and_the_versions(driver: Driver) -> None:
    driver.start("3.36.19", LIMITS, MODELS)
    status = driver.status()
    assert status.used == Limits(chats=0, messages=0)
    assert (status.app_version, status.daemon_version) == ("3.36.19", "3.36.19")


@pytest.mark.parametrize(
    ("versions", "expected"),
    [
        ({"app": "3.36.19", "daemon": None}, ("3.36.19", None)),
        (None, (None, None)),
        ({"app": "3.36.19", "daemon": "x"}, ("3.36.19", None)),
        ([], (None, None)),
    ],
    ids=["null daemon", "absent", "another daemon", "another shape"],
)
def test_status_gives_the_count_whatever_the_versions_are(
    grok_vm: GrokVm, driver: Driver, versions: object, expected: tuple[str | None, str | None]
) -> None:
    grok_vm.configure(versions=versions)
    driver.start("3.36.19", LIMITS, MODELS)
    status = driver.status()
    assert status.used == Limits(chats=0, messages=0)
    assert (status.app_version, status.daemon_version) == expected


def test_a_run_past_its_limits_still_gives_its_count(
    grok_vm: GrokVm, driver: Driver, tmp_path: Path
) -> None:
    grok_vm.configure(sends=[{"uses": {"chats": 1, "messages": 9}}])
    driver.start("3.36.19", LIMITS, MODELS)
    prompt = tmp_path / "prompt.txt"
    prompt.write_text("hello", encoding="utf-8")
    driver.new_chat(
        "agents", "/Users/admin/run/project", MODELS, prompt, hooks=(), allow_blocked=False
    )

    status = driver.status()
    assert status.used == Limits(chats=1, messages=9)
    assert status.daemon_version is None
    with pytest.raises(DriverError):
        driver.wait_reply(1)


def test_a_new_chat_that_doesn_t_say_whether_it_was_blocked_fails_only_when_asked_to(
    grok_vm: GrokVm, driver: Driver, tmp_path: Path
) -> None:
    grok_vm.configure(sends=[{"blocked": None}, {"blocked": None}])
    driver.start("3.36.19", LIMITS, MODELS)
    prompt = tmp_path / "prompt.txt"
    prompt.write_text("hello", encoding="utf-8")
    project = "/Users/admin/run/project"

    sent = driver.new_chat("agents", project, MODELS, prompt, hooks=(), allow_blocked=False)
    assert (sent.model, sent.blocked) == (MODELS[0], False)
    with pytest.raises(DriverError, match="didn't say whether a hook blocked"):
        driver.new_chat("agents", project, MODELS, prompt, hooks=(), allow_blocked=True)


def test_the_imports_setting_is_set_then_read(grok_vm: GrokVm, driver: Driver) -> None:
    driver.start("3.36.19", LIMITS, MODELS)
    assert driver.set_imports(on=False) is False
    assert driver.imports_on() is False
    assert driver.set_imports(on=True) is True
    assert driver.imports_on() is True
    assert grok_vm.commands("app", "set-imports") == [
        ["app", "set-imports", "off"],
        ["app", "set-imports"],
        ["app", "set-imports", "on"],
        ["app", "set-imports"],
    ]


def test_a_text_holding_a_line_separator_is_one_text(grok_vm: GrokVm, driver: Driver) -> None:
    grok_vm.configure(texts=[[{"writer": "app", "text": "one\u2028two"}]])
    driver.start("3.36.19", LIMITS, MODELS)
    assert [text.text for text in driver.texts("agents")] == ["one\u2028two"]


@pytest.mark.parametrize("printed", ["", "not json", '{"id": ""}', "[]"], ids=repr)
def test_output_that_isn_t_as_documented_is_refused(tmp_path: Path, printed: str) -> None:
    driver = _script(tmp_path, f"printf '%s' '{printed}'")
    with pytest.raises(DriverError, match="run start: printed something it doesn't document"):
        driver.start("3.36.19", LIMITS, MODELS)


def test_a_missing_path_is_refused(tmp_path: Path) -> None:
    driver = _script(tmp_path, "echo")
    with pytest.raises(DriverError, match="run stop: printed no absolute path"):
        driver.stop()
    with pytest.raises(DriverError, match="app screen: printed no absolute path"):
        driver.screen()


def test_a_script_that_is_gone_is_a_driver_error(grok_vm: GrokVm, driver: Driver) -> None:
    grok_vm.script.unlink()
    with pytest.raises(DriverError, match="run status: could not be run"):
        driver.status()


def test_active_run_is_none_without_a_record(driver: Driver) -> None:
    assert driver.active_run() is None


def test_active_run_is_known_once_the_vm_has_stopped(grok_vm: GrokVm, driver: Driver) -> None:
    run = driver.start("3.36.19", LIMITS, MODELS)
    grok_vm.configure(stopped=True)
    with pytest.raises(DriverError):
        driver.status()
    assert driver.active_run() == run


def test_an_active_run_whose_record_can_t_be_read_is_refused(driver: Driver) -> None:
    record = Path(os.environ["XDG_STATE_HOME"]) / "grok-build-vm" / "run.json"
    record.parent.mkdir(parents=True)
    record.write_text("{", encoding="utf-8")
    with pytest.raises(DriverError, match="the active run's record can't be read"):
        driver.active_run()


def test_stop_returns_the_evidence_and_ends_the_run(driver: Driver) -> None:
    driver.start("3.36.19", LIMITS, MODELS)
    assert (driver.stop() / "run.json").is_file()
    assert driver.active_run() is None


def test_a_command_past_its_time_limit_is_ended_with_what_it_started(tmp_path: Path) -> None:
    started = tmp_path / "child"
    cleaned = tmp_path / "cleaned"
    driver = _script(
        tmp_path,
        f"trap 'touch {cleaned}; exit 143' TERM\nsleep 60 &\necho $! >{started}\nwait",
    )
    with pytest.raises(DriverError) as exc:
        driver._call("app", "restart", timeout=3)
    assert exc.value.lines == ("grok-vm.sh app restart: did not finish within 3s",)
    assert cleaned.exists()
    _assert_ends(started)


def test_an_interrupted_command_is_ended_and_the_interruption_goes_on(tmp_path: Path) -> None:
    started = tmp_path / "child"
    driver = _script(tmp_path, f"sleep 60 &\necho $! >{started}\nwait")

    def interrupt() -> None:
        while not (started.exists() and started.read_text(encoding="utf-8")):
            time.sleep(0.01)
        os.kill(os.getpid(), signal.SIGINT)

    interrupter = threading.Thread(target=interrupt)
    interrupter.start()
    with pytest.raises(KeyboardInterrupt):
        driver.restart()
    interrupter.join()
    _assert_ends(started)


def test_a_command_that_ignores_being_told_to_stop_is_killed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(driver_module, "_CLEAN_UP_SECONDS", 0.2)
    started = tmp_path / "child"
    # A child keeps ignoring the signal that its parent ignores.
    driver = _script(tmp_path, f"trap '' TERM\nsleep 60 &\necho $! >{started}\nwait")
    with pytest.raises(DriverError, match="did not finish within 3s"):
        driver._call("app", "restart", timeout=3)
    _assert_ends(started)


def _assert_ends(started: Path) -> None:
    """The process whose ID <started> holds is gone. Its parent is too, so the system may still
    have to collect it."""
    pid = int(started.read_text(encoding="utf-8"))
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.05)
    raise AssertionError(f"process {pid} still runs")


def test_file_ids_change_with_a_file_under_common(grok_vm: GrokVm, driver: Driver) -> None:
    before = driver.file_ids()
    assert list(before) == ["_common/app.sh", "grok-vm.sh"]

    (grok_vm.script.parent / "_common" / "app.sh").write_text("# changed\n", encoding="utf-8")
    after = driver.file_ids()
    assert after["_common/app.sh"] != before["_common/app.sh"]
    assert after["grok-vm.sh"] == before["grok-vm.sh"]


def test_file_ids_follow_a_link_to_the_script(
    grok_vm: GrokVm, driver: Driver, tmp_path: Path
) -> None:
    link = tmp_path / "linked.sh"
    link.symlink_to(grok_vm.script)
    assert Driver(link).file_ids() == driver.file_ids()
