"""`probe request`, `probe run --approval` and `probe stop`, end to end with the stand-in driver."""

import fcntl
import json
import os
import shlex
import shutil
import signal
import subprocess
import time
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from probe_harness.cursor_app import approval as approvals
from probe_harness.cursor_app.approval import Approval, Outcome
from probe_harness.cursor_app.driver import Limits
from probe_harness.workspace import state_dir

from tests.conftest import (
    EXPERIMENTS_DIR,
    Cli,
    GitRepo,
    GrokVm,
    Result,
    put_vm_package,
    workspaces,
)

USAGE = [
    "Usage: grok-vm.sh run status",
    "       grok-vm.sh app plugins",
    "       grok-vm.sh app new-chat --window agents|editor --model <name>...",
]

# A send that answers the package's probe, one whose steps fail, and one that never ends.
GOOD = {"lines": [{"hook_event_name": "stop"}], "reply": "The word is KESTREL-41."}
FAILS = {"blocked": True}
HANGS = {**GOOD, "hangs": True}

NO_PLUGINS: list[dict[str, Any]] = []
FOREIGN = [{"name": "their-plugin", "folder": "/Users/admin/.x/their-plugin", "loaded": True}]

ONE = Limits(chats=1, messages=1)
TWO = Limits(chats=2, messages=2)
NOTHING = Limits(chats=0, messages=0)


@dataclass(frozen=True)
class Asked:
    """A request the CLI saved, and the command it printed for running it."""

    id: str
    text: str
    # `run --approval …`, without the program's name.
    command: list[str]

    def exactly(self, chats: int, messages: int) -> list[str]:
        """The command with these totals."""
        changed = list(self.command)
        changed[changed.index("--max-chats") + 1] = str(chats)
        changed[changed.index("--max-messages") + 1] = str(messages)
        return changed

    def saved(self) -> Approval:
        return approvals.load(self.id)

    def outcomes(self) -> list[tuple[str, Outcome]]:
        return [(attempt.package, attempt.outcome) for attempt in self.saved().attempts]


type Ask = Callable[..., Asked]
type Start = Callable[[list[str]], subprocess.Popen[str]]


@pytest.fixture
def ask(cli: Cli, tree: Path) -> Ask:
    def request(*names: str) -> Asked:
        result = cli("request", *names, "--app-version", "3.36.19")
        assert result.returncode == 0, result.output
        command = shlex.split(result.stdout.splitlines()[-1])
        assert command[0] == "experiments/probe"
        return Asked(command[command.index("--approval") + 1], result.stdout, command[1:])

    return request


@pytest.fixture
def start() -> Iterator[Start]:
    """Run `experiments/probe` without waiting for it."""
    started: list[subprocess.Popen[str]] = []

    def run(args: list[str]) -> subprocess.Popen[str]:
        process = subprocess.Popen(
            [str(EXPERIMENTS_DIR / "probe"), *args],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            # So that a test waiting for a line that is never printed fails within a minute.
            env={**os.environ, "PROBE_TIMEOUT_SECONDS": "60"},
        )
        started.append(process)
        return process

    yield run
    for process in started:
        if process.poll() is None:
            process.kill()
            process.communicate()


def _configure(grok_vm: GrokVm, *sends: dict[str, Any], **config: Any) -> None:
    grok_vm.configure(**{"usage": USAGE, "sends": sends, **config})


def _wait_for_command(grok_vm: GrokVm, *command: str) -> None:
    deadline = time.monotonic() + 30
    while not grok_vm.commands(*command):
        assert time.monotonic() < deadline, f"{command} was never called"
        time.sleep(0.02)


def _wait_for_output(process: subprocess.Popen[str], text: str) -> None:
    assert process.stdout is not None
    read = []
    for line in process.stdout:
        read.append(line)
        if text in line:
            return
    raise AssertionError(f"never printed {text!r}: {read}")


def _run_file() -> Path:
    return state_dir().parent / "grok-build-vm" / "run.json"


def _someone_s_run() -> Path:
    path = _run_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text('{"id": "someone-s", "limits": {"chats": 1, "messages": 1}}', encoding="utf-8")
    return path


def _records(tree: Path, name: str) -> list[dict[str, Any]]:
    return [
        json.loads(path.read_text(encoding="utf-8"))
        for path in sorted((tree / name / "results").glob("*.json"))
    ]


def _packages_of(grok_vm: GrokVm) -> list[str]:
    """The package of each chat the driver was asked for, in order."""
    chats = grok_vm.commands("app", "new-chat")
    return [Path(chat[chat.index("--project") + 1]).parts[-3] for chat in chats]


def test_a_request_prints_what_the_user_decides_on_and_starts_nothing(
    tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a", limits="Limits(chats=1, messages=2)")
    package = put_vm_package(
        tree,
        name="vm-longer",
        models='(("Grok 4.7 High", "Grok 4.7 High Fast"),)',
        limits="Limits(chats=2, messages=4)",
        variants='("assertion", "discriminator")',
        fields='subagent_models=("Composer 3",),',
    )
    shutil.copytree(package / "fixtures" / "assertion", package / "fixtures" / "discriminator")

    asked = ask("vm-a", "vm-longer", "vm-longer:discriminator")

    assert asked.text == (
        f"Request {asked.id}, for app version 3.36.19:\n"
        "  vm-a                        1 chat, 2 messages\n"
        "  vm-longer                   2 chats, 4 messages\n"
        "  vm-longer:discriminator     2 chats, 4 messages, dry run only\n"
        "Models: Grok 4.7 High, Grok 4.7 High Fast, Composer 3 (subagent)\n"
        "Most it can use: 5 chats, 10 messages\n"
        "With room to repeat each once: 10 chats, 20 messages\n"
        "Grok Build must stay closed on this Mac until the run ends.\n"
        "Once the user has said yes, run this with the totals and models they agreed to:\n"
        f"  experiments/probe run --approval {asked.id} --max-chats 10 --max-messages 20 "
        '--model "Grok 4.7 High" --model "Grok 4.7 High Fast" --model "Composer 3"\n'
    )
    assert asked.saved().grant is None
    assert grok_vm.commands() == []


@pytest.mark.parametrize(
    ("names", "refusal"),
    [
        (["plain"], "plain does not run in a VM; run it with: experiments/probe run plain"),
        (["gone"], "gone has no probe.py"),
        (["vm-pkg:other"], "vm-pkg declares no fixture variant 'other', only assertion"),
        (["vm-pkg:"], "vm-pkg declares no fixture variant '', only assertion"),
        (["vm-pkg", "vm-pkg:assertion"], "vm-pkg is listed twice"),
        (["vm-pkg", "vm-pkg/"], "vm-pkg/ is not a package's name"),
    ],
    ids=str,
)
def test_a_request_that_can_not_be_run_is_refused_and_saves_nothing(
    cli: Cli, tree: Path, put_package: Callable[..., Path], names: list[str], refusal: str
) -> None:
    put_vm_package(tree)
    put_package("plain", "unattended")

    result = cli("request", *names, "--app-version", "3.36.19")

    assert result.returncode == 1
    assert result.stdout == ""
    assert result.stderr == f"probe request: {refusal}\n"
    assert not (state_dir() / "probe-approvals").exists()


def test_a_list_of_two_records_both_each_within_its_own_limits(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a", fields='subagent_models=("Composer 3",),')
    put_vm_package(
        tree, name="vm-b", models='(("Grok 4.7 Low",),)', limits="Limits(chats=2, messages=3)"
    )
    _configure(grok_vm, GOOD, GOOD)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.command)

    assert result.returncode == 0, result.output
    assert grok_vm.commands("run", "start") == [
        [
            *("run", "start", "--master", "3.36.19", "--max-chats", "1", "--max-messages", "1"),
            *("--model", "Grok 4.7 High"),
        ],
        [
            *("run", "start", "--master", "3.36.19", "--max-chats", "2", "--max-messages", "3"),
            *("--model", "Grok 4.7 Low"),
        ],
    ]
    assert result.stdout.endswith(
        "\nvm-a     result: observed true\nvm-b     result: observed true\n"
    )
    for name in ("vm-a", "vm-b"):
        (record,) = _records(tree, name)
        assert record["status"] == "confirmed"
        assert record["tool_version"] == "3.36.19"
        assert sorted(record["vm_driver"]) == ["_common/app.sh", "grok-vm.sh"]
    # The driver's own count, not the limits.
    assert [attempt.used for attempt in asked.saved().attempts] == [ONE, ONE]
    assert not _run_file().exists()


def test_a_run_leaves_its_evidence_and_its_capture_in_the_workspace(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    assert cli(*asked.command).returncode == 0

    (ws,) = workspaces("vm-pkg")
    assert json.loads((ws / "vm_run.json").read_text(encoding="utf-8")) == {
        "run": "20261231-120000",
        "approval": asked.id,
    }
    assert (ws / "evidence" / "run.json").is_file()
    assert (ws / "capture" / "payloads.jsonl").read_text(encoding="utf-8").count("\n") == 1
    assert (ws / "prompts" / "word-1.txt").is_file()
    assert not (ws / "unfinished").exists()
    guest = f"/Users/admin/agentspec-probes/vm-pkg/{ws.name}"
    # A hook can send until the stop closes the app, so nothing comes between count and stop.
    assert [command[1] for command in grok_vm.commands("run")][-2:] == ["status", "stop"]
    puts = [command[3] for command in grok_vm.commands("run", "put")]
    assert puts == [f"{guest}/project", f"{guest}/capture", f"{guest}/stubs"]
    # The project's one hook, which the first chat gets approved.
    (chat,) = grok_vm.commands("app", "new-chat")
    assert chat[chat.index("--approve-hook") + 1] == f"{guest}/capture/dump-hook.sh"


def test_a_repeat_comes_after_every_first_try_and_a_third_try_never(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, FAILS, GOOD, FAILS)
    asked = ask("vm-a", "vm-b")

    first = cli(*asked.exactly(9, 9))
    assert first.returncode == 1
    assert _packages_of(grok_vm) == ["vm-a", "vm-b", "vm-a"]
    assert asked.outcomes() == [
        ("vm-a", Outcome.NO_RESULT),
        ("vm-b", Outcome.RESULT),
        ("vm-a", Outcome.NO_RESULT),
    ]
    assert f"vm-a     no result: {workspaces('vm-a')[-1]}\n" in first.stdout

    again = cli(*asked.exactly(9, 9))
    assert again.returncode == 1
    assert len(_packages_of(grok_vm)) == 3
    assert f"vm-b     result, from an earlier command: {workspaces('vm-b')[0]}\n" in again.stdout


def test_a_failed_entry_can_not_use_up_what_a_later_one_was_approved_for(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, FAILS, GOOD)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.exactly(2, 2))

    assert result.returncode == 1
    assert asked.outcomes() == [("vm-a", Outcome.NO_RESULT), ("vm-b", Outcome.RESULT)]
    why = "0 chats and 0 messages are left, and it may use 1 chat and 1 message"
    assert f"probe run: vm-a was not started: {why}\n" in result.stderr
    (ws,) = workspaces("vm-a")
    assert f"vm-a     no result: {ws} (not started again: {why})\n" in result.stdout


def test_the_same_command_starts_nothing_once_every_entry_has_a_result(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    assert cli(*asked.command).returncode == 0

    again = cli(*asked.command)

    assert again.returncode == 0, again.output
    assert len(grok_vm.commands("run", "start")) == 1
    assert len(_records(tree, "vm-pkg")) == 1


def test_an_interruption_ends_the_vm_and_the_same_command_finishes_the_list(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, HANGS, GOOD)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "app", "wait-reply")

    process.send_signal(signal.SIGTERM)
    process.communicate(timeout=60)

    assert process.returncode == 128 + signal.SIGTERM
    assert not _run_file().exists()
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, ONE)

    assert cli(*asked.command).returncode == 0
    assert asked.outcomes() == [("vm-pkg", Outcome.CUT_OFF), ("vm-pkg", Outcome.RESULT)]


def test_the_command_after_a_killed_one_ends_its_vm_and_goes_on(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, HANGS, GOOD)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "app", "wait-reply")

    process.kill()
    process.communicate()

    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.RUNNING, Limits(chats=2, messages=3))
    assert _run_file().exists()

    result = cli(*asked.command)

    assert result.returncode == 0, result.output
    cut_off, repeated = asked.saved().attempts
    assert (cut_off.outcome, cut_off.used) == (Outcome.CUT_OFF, ONE)
    assert repeated.outcome == Outcome.RESULT
    assert f"ending the run that a command cut short left in {cut_off.workspace}" in result.stderr
    assert (Path(cut_off.workspace) / "evidence").is_dir()


def test_a_killed_command_s_vm_is_ended_even_when_the_next_one_is_refused(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    package = put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, HANGS)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "app", "wait-reply")
    process.kill()
    process.communicate()
    shutil.rmtree(package)
    put_vm_package(tree, limits="Limits(chats=1, messages=1)")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert "vm-pkg changed since the request; make a new one\n" in result.stderr
    assert not _run_file().exists()
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, ONE)


def test_a_killed_command_s_vm_that_can_not_be_ended_is_named_until_it_is(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, HANGS, GOOD)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "app", "wait-reply")
    process.kill()
    process.communicate()
    _configure(grok_vm, HANGS, GOOD, stop_fails=True)
    (ws,) = workspaces("vm-pkg")

    first, second = cli(*asked.command), cli(*asked.command)

    assert (first.returncode, second.returncode) == (1, 1)
    assert "no other run can start while that VM is there\n" in first.stderr
    end_it = f"end it with: experiments/probe stop {ws}\n"
    assert end_it in first.stderr
    assert second.stderr == f"probe run: the VM of {ws} could not be ended; {end_it}"
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, ONE)
    assert len(grok_vm.commands("run", "start")) == 1


@pytest.mark.parametrize(
    ("config", "sends", "says"),
    [
        ({"plugins": [FOREIGN]}, 0, "the app loaded a plugin that the probe didn't install"),
        ({"plugins": [NO_PLUGINS, FOREIGN]}, 1, "the app loaded a plugin that the probe didn't"),
        (
            {"versions": {"app": "3.37.0", "daemon": {"version": "3.36.19"}}},
            0,
            "the run was to be on app version 3.36.19, but the app is on 3.37.0 and its "
            "background program is on 3.36.19",
        ),
        (
            {"versions": {"app": "3.37.0", "daemon": None}},
            0,
            "the run was to be on app version 3.36.19, but the app is on 3.37.0\n",
        ),
        ({"versions": None}, 0, "the driver reports no app version: "),
        ({"start_exit": 1}, 0, "the run could not be started:"),
    ],
    ids=[
        "a plugin at the first check",
        "a plugin at the last",
        "a version",
        "a version beside a missing one",
        "an older driver",
        "a failed start",
    ],
)
def test_a_problem_every_entry_would_meet_ends_the_list_with_no_repeat(
    cli: Cli,
    tree: Path,
    grok_vm: GrokVm,
    ask: Ask,
    config: dict[str, Any],
    sends: int,
    says: str,
) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, GOOD, GOOD, **config)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert f"probe run: {says}" in result.stderr
    assert len(grok_vm.commands("run", "start")) == 1
    (attempt,) = asked.saved().attempts
    assert attempt.outcome == Outcome.CUT_OFF
    assert attempt.used == Limits(chats=sends, messages=sends)
    assert "vm-b     not started: the list ended before it\n" in result.stdout
    assert not _run_file().exists()
    assert says in (Path(attempt.workspace) / "unfinished").read_text(encoding="utf-8")


def test_a_failed_start_shows_the_driver_s_own_words(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, start_exit=1)

    result = cli(*ask("vm-pkg").command)

    assert "probe run: grok-vm.sh run start: exited 1\nError: the run could not start\n" in (
        result.stderr
    )


def test_a_run_past_its_limits_is_counted_as_what_it_really_used(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    # Closing the app leaves its background program with no version, and the count stands.
    _configure(grok_vm, {**GOOD, "uses": {"chats": 2, "messages": 2}}, GOOD)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.exactly(2, 2))

    assert result.returncode == 1
    (attempt,) = asked.saved().attempts
    assert (attempt.package, attempt.outcome, attempt.used) == ("vm-a", Outcome.NO_RESULT, TWO)
    assert "vm-b     not started: 0 chats and 0 messages are left, and" in result.stdout
    assert len(grok_vm.commands("run", "start")) == 1


@pytest.mark.parametrize(
    ("versions", "program"),
    [
        ({"app": "3.36.19", "daemon": None}, "its background program"),
        ({"app": None, "daemon": {"version": "3.36.19"}}, "the app"),
    ],
    ids=["no background program", "no app"],
)
def test_a_missing_version_gives_no_result_and_sends_nothing(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, versions: Any, program: str
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD, versions=versions)
    asked = ask("vm-pkg")

    result = cli(*asked.exactly(1, 1))

    assert result.returncode == 1
    assert (
        f"probe run: the driver reports no version of {program}: it isn't running, or the "
        "driver is older than this probe needs\n"
    ) in result.stderr
    # It used nothing, so what was approved covers the repeat too.
    assert asked.outcomes() == [("vm-pkg", Outcome.NO_RESULT)] * 2
    assert grok_vm.commands("app", "new-chat") == []


def test_someone_else_s_run_is_waited_for_and_never_ended(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    theirs = _someone_s_run()

    process = start(asked.command)
    _wait_for_output(process, "waiting for run someone-s to end")
    assert grok_vm.commands("run", "start") == []
    theirs.unlink()
    output, _ = process.communicate(timeout=60)

    assert process.returncode == 0, output


def test_someone_else_s_run_is_named_when_the_time_is_up(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    theirs = _someone_s_run()
    monkeypatch.setenv("PROBE_TIMEOUT_SECONDS", "2")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert "probe run: run someone-s was still active after 2s.\n" in result.stderr
    assert "this command never ends a run it did not start." in result.stderr
    assert theirs.exists()
    assert grok_vm.commands("run", "stop") == grok_vm.commands("run", "start") == []
    assert asked.saved().attempts == ()
    assert workspaces("vm-pkg") == []


def test_a_vm_with_no_run_record_is_said_to_be_left_over(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD, start_exit=3)
    asked = ask("vm-pkg")
    monkeypatch.setenv("PROBE_TIMEOUT_SECONDS", "2")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert "after 2s there was still a VM in the way that has no run record." in result.stderr
    assert "remove it with: grok-vm.sh run stop" in result.stderr
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, NOTHING)


def test_a_command_waits_while_another_one_has_the_vm(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    with (state_dir() / "probe-vm.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        process = start(asked.command)
        _wait_for_output(process, "waiting for another probe command to be done with the VM")
        assert grok_vm.commands("run", "start") == []
        assert asked.saved().attempts == ()
    output, _ = process.communicate(timeout=60)

    assert process.returncode == 0, output


def test_two_commands_take_turns(tree: Path, grok_vm: GrokVm, ask: Ask, start: Start) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, GOOD, GOOD)

    processes = [start(ask(name).command) for name in ("vm-a", "vm-b")]
    outputs = [process.communicate(timeout=90)[0] for process in processes]

    assert [process.returncode for process in processes] == [0, 0], outputs
    turns = [c[1] for c in grok_vm.commands("run") if c[1] in ("start", "stop")]
    assert turns == ["start", "stop", "start", "stop"]


def test_a_second_command_with_the_same_approval_is_refused(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    with approvals.locked(asked.id):
        result = cli(*asked.command)

    assert result.returncode == 1
    assert result.stderr == f"probe run: another command is using approval {asked.id}\n"


def test_a_driver_that_changes_during_the_run_gives_no_result(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    part = grok_vm.script.parent / "_common" / "app.sh"
    _configure(grok_vm, {**GOOD, "appends_to": str(part)}, GOOD)
    asked = ask("vm-pkg")

    result = cli(*asked.command)

    assert result.returncode == 0, result.output
    assert "the driver changed during the run" in result.stderr
    assert asked.outcomes() == [("vm-pkg", Outcome.NO_RESULT), ("vm-pkg", Outcome.RESULT)]
    assert len(_records(tree, "vm-pkg")) == 1


def test_the_list_ends_before_a_try_whose_code_changed(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a")
    changed = put_vm_package(tree, name="vm-b") / "probe.py"
    _configure(grok_vm, {**GOOD, "appends_to": str(changed)}, GOOD)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert "probe run: vm-b was not started:\n" in result.stderr
    assert "probe run:   experiments/vm-b/probe.py\n" in result.stderr
    assert asked.outcomes() == [("vm-a", Outcome.RESULT)]
    assert len(grok_vm.commands("run", "start")) == 1

    # A new command reads the code as it is now.
    assert cli(*asked.command).returncode == 0


def test_a_run_whose_code_changed_is_not_repeated(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    package = put_vm_package(tree)
    _configure(grok_vm, {**GOOD, "appends_to": str(package / "probe.py")}, GOOD)
    asked = ask("vm-pkg")

    assert cli(*asked.command).returncode == 1

    assert asked.outcomes() == [("vm-pkg", Outcome.NO_RESULT)]
    # It needs no new chat to be recorded.
    assert cli("record", "vm-pkg", *workspaces("vm-pkg")).returncode == 0


def test_a_dry_run_goes_on_when_the_code_changes(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    put_vm_package(tree, name="vm-a")
    changed = put_vm_package(tree, name="vm-b") / "probe.py"
    _configure(grok_vm, {**GOOD, "appends_to": str(changed)}, GOOD)
    asked = ask("vm-a", "vm-b")
    monkeypatch.setenv("PROBE_DRY_RUN", "1")

    assert cli(*asked.command).returncode == 0


def test_steps_that_raise_give_no_result_with_their_traceback(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    package = put_vm_package(tree)
    probe = package / "probe.py"
    probe.write_text(
        probe.read_text(encoding="utf-8").replace(
            "    session.chat(", "    1 / 0\n    session.chat("
        ),
        encoding="utf-8",
    )
    _configure(grok_vm)
    asked = ask("vm-pkg")

    result = cli(*asked.command)

    assert result.returncode == 1
    assert "probe run: the steps raised ZeroDivisionError: division by zero\n" in result.stderr
    assert "\nTraceback (most recent call last):\n" in result.stderr
    assert asked.outcomes() == [("vm-pkg", Outcome.NO_RESULT)] * 2


def test_a_run_the_judge_refuses_gives_no_result(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, {**GOOD, "lines": [{"hook_event_name": "stop"}, {"other": 1}]}, GOOD)
    asked = ask("vm-pkg")

    result = cli(*asked.command)

    assert result.returncode == 0, result.output
    assert "line 2: hook_event_name: Field required" in result.stderr
    refused, _ = workspaces("vm-pkg")
    # So the workspace can be recorded once the definition is right.
    assert not (refused / "unfinished").exists()
    assert asked.outcomes() == [("vm-pkg", Outcome.NO_RESULT), ("vm-pkg", Outcome.RESULT)]


def test_a_failed_run_s_workspace_can_not_be_recorded_and_a_dry_run_s_can(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, FAILS, GOOD)
    asked = ask("vm-pkg")
    with monkeypatch.context() as env:
        env.setenv("PROBE_DRY_RUN", "1")
        result = cli(*asked.command)
    assert result.returncode == 0, result.output
    assert "vm-pkg     result: observed true\n" in result.stdout
    assert _records(tree, "vm-pkg") == []
    failed, dry = workspaces("vm-pkg")

    refused = cli("record", "vm-pkg", failed)
    assert refused.returncode == 1
    assert "holds a run that gave no result:" in refused.stderr
    assert "Error: a hook blocked the message" in refused.stderr

    assert cli("record", "vm-pkg", dry).returncode == 0
    (record,) = _records(tree, "vm-pkg")
    assert record["tool_version"] == "3.36.19"


def test_a_kept_vm_stays_until_probe_stop_ends_it(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, FAILS, GOOD)
    asked = ask("vm-pkg")
    with monkeypatch.context() as env:
        env.setenv("PROBE_KEEP_VM", "1")
        kept = cli(*asked.command)

    assert kept.returncode == 1
    (ws,) = workspaces("vm-pkg")
    end_it = f"end it with: experiments/probe stop {ws}"
    assert f"probe run: the VM is kept; {end_it}\n" in kept.stderr
    assert _run_file().exists()
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.kept) == (Outcome.NO_RESULT, True)
    assert attempt.used == Limits(chats=2, messages=3)

    early = cli(*asked.command)
    assert early.returncode == 1
    assert early.stderr == f"probe run: the VM of {ws} was kept; {end_it}\n"

    # A relative path names the same workspace.
    stopped = cli("stop", ws.name, cwd=ws.parent)
    assert stopped.returncode == 0, stopped.output
    assert not _run_file().exists()
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.kept, attempt.used) == (Outcome.NO_RESULT, False, ONE)
    assert (ws / "evidence").is_dir()

    assert cli(*asked.command).returncode == 0


def test_probe_stop_ends_the_run_of_a_killed_command(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, HANGS)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "app", "wait-reply")
    process.kill()
    process.communicate()

    assert cli("stop", *workspaces("vm-pkg")).returncode == 0

    assert not _run_file().exists()
    assert asked.outcomes() == [("vm-pkg", Outcome.CUT_OFF)]


def test_probe_stop_ends_only_the_workspace_s_own_run(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    assert cli(*asked.command).returncode == 0
    (ws,) = workspaces("vm-pkg")

    none = cli("stop", ws)
    theirs = _someone_s_run()
    other = cli("stop", ws)

    of_run = f"probe stop: {ws} is of run 20261231-120000, but"
    assert (none.returncode, other.returncode) == (1, 1)
    assert none.stderr == f"{of_run} no run is active; nothing was ended\n"
    assert other.stderr == f"{of_run} the active run is someone-s; nothing was ended\n"
    assert theirs.exists()
    assert len(grok_vm.commands("run", "stop")) == 1


def test_probe_stop_refuses_a_folder_that_is_of_no_run(cli: Cli, tmp_path: Path) -> None:
    result = cli("stop", tmp_path)
    assert result.returncode == 1
    assert result.stderr == f"probe stop: {tmp_path} names no run of a VM (vm_run.json)\n"


def test_a_second_setup_runs_dry_and_counts_as_a_result(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    package = put_vm_package(tree, variants='("assertion", "discriminator")')
    shutil.copytree(package / "fixtures" / "assertion", package / "fixtures" / "discriminator")
    _configure(grok_vm, {**GOOD, "reply": "No idea."})
    asked = ask("vm-pkg:discriminator")

    result = cli(*asked.command)

    assert result.returncode == 0, result.output
    assert "dry run — refuted — observed false (no file written)" in result.stderr
    assert "vm-pkg:discriminator     result: observed false\n" in result.stdout
    assert _records(tree, "vm-pkg") == []


def test_a_vm_that_can_not_be_ended_ends_the_list_once_its_entry_is_judged(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, name="vm-a")
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, GOOD, GOOD, stop_fails=True)
    asked = ask("vm-a", "vm-b")

    result = cli(*asked.command)

    assert result.returncode == 1
    (ws,) = workspaces("vm-a")
    assert f"the VM is still there; end it with: experiments/probe stop {ws}\n" in result.stderr
    assert "vm-a     result: observed true\n" in result.stdout
    assert "vm-b     not started: the list ended before it\n" in result.stdout

    # Until that VM is gone, no other run could start.
    assert f"the VM of {ws} could not be ended" in cli(*asked.command).stderr
    _configure(grok_vm, GOOD, GOOD)
    assert cli("stop", ws).returncode == 0
    assert asked.outcomes() == [("vm-a", Outcome.RESULT)]
    assert cli(*asked.command).returncode == 0


def _refused(cli: Cli, grok_vm: GrokVm, command: list[str], code: int = 1) -> Result:
    result = cli(*command)
    assert result.returncode == code, result.output
    assert grok_vm.commands("run", "start") == []
    assert workspaces("vm-pkg") == []
    return result


def test_an_unknown_approval_is_refused(cli: Cli, tree: Path, grok_vm: GrokVm) -> None:
    command = ["run", "--approval", "20261231-181500-a1b2", "--max-chats", "1"]
    result = _refused(cli, grok_vm, [*command, "--max-messages", "1", "--model", "m"])
    assert "probe run: there is no approval 20261231-181500-a1b2\n" in result.stderr


@pytest.mark.parametrize(
    ("change", "refusal"),
    [
        (lambda asked: asked.exactly(0, 1), "may use 1 chat and 1 message, more than the 0 chats"),
        (lambda asked: asked.exactly(1, 0), "may use 1 chat and 1 message, more than the 1 chat"),
        (
            lambda asked: asked.command[:-2],
            "vm-pkg may use the model Composer 3, which no --model names",
        ),
    ],
    ids=["chats", "messages", "a subagent's model"],
)
def test_a_grant_that_does_not_cover_the_request_is_refused(
    cli: Cli,
    tree: Path,
    grok_vm: GrokVm,
    ask: Ask,
    change: Callable[[Asked], list[str]],
    refusal: str,
) -> None:
    put_vm_package(tree, fields='subagent_models=("Composer 3",),')
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    assert refusal in _refused(cli, grok_vm, change(asked)).stderr
    assert asked.saved().grant is None


def test_other_totals_or_models_than_the_granted_ones_are_refused(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    assert cli(*asked.command).returncode == 0

    for command in (asked.exactly(9, 9), [*asked.command, "--model", "Grok 5"]):
        result = cli(*command)
        assert result.returncode == 1
        assert result.stderr == (
            f"probe run: approval {asked.id} was given for 2 chats and 2 messages, on Grok 4.7 "
            "High; more needs a new request\n"
        )


@pytest.mark.parametrize(
    "changed",
    [
        {"limits": "Limits(chats=1, messages=2)"},
        {"models": '(("Grok 5",),)'},
        {"fields": 'subagent_models=("Composer 3",),'},
    ],
    ids=str,
)
def test_a_definition_that_changed_since_the_request_is_refused(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, changed: dict[str, str]
) -> None:
    package = put_vm_package(tree)
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")
    shutil.rmtree(package)
    put_vm_package(tree, **changed)

    result = _refused(cli, grok_vm, asked.command)
    assert result.stderr == "probe run: vm-pkg changed since the request; make a new one\n"


def test_an_entry_s_own_preflight_can_refuse(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    package = put_vm_package(tree, fields="functions=ProbeFunctions(preflight=_preflight),")
    probe = package / "probe.py"
    probe.write_text(
        probe.read_text(encoding="utf-8").replace(
            "class Line(",
            "from probe_harness.families.base import GateFailure, ProbeFunctions\n\n\n"
            "def _preflight() -> None:\n    raise GateFailure('not today')\n\n\nclass Line(",
        ),
        encoding="utf-8",
    )
    _configure(grok_vm, GOOD)

    result = _refused(cli, grok_vm, ask("vm-pkg").command)
    assert result.stderr == "probe run: not today\n"


def test_source_that_is_not_committed_is_refused_unless_nothing_is_recorded(
    cli: Cli,
    grok_vm: GrokVm,
    ask: Ask,
    git_repo: GitRepo,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    tree = git_repo.root / "experiments"
    monkeypatch.setenv("PROBE_EXPERIMENTS_DIR", str(tree))
    package = put_vm_package(tree)
    git_repo.commit()
    with (package / "probe.py").open("a", encoding="utf-8") as probe:
        probe.write("# edited\n")
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    result = _refused(cli, grok_vm, asked.command)
    assert "the probe's source differs from HEAD" in result.stderr
    assert "  modified: experiments/vm-pkg/probe.py\n" in result.stderr

    monkeypatch.setenv("PROBE_DRY_RUN", "1")
    assert cli(*asked.command).returncode == 0


def test_a_missing_or_older_driver_is_refused(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, monkeypatch: pytest.MonkeyPatch
) -> None:
    fields = "needs=(DriverAbility.TEXTS,),"
    package = put_vm_package(tree, fields=fields)
    probe = package / "probe.py"
    probe.write_text(
        probe.read_text(encoding="utf-8").replace("import Limits", "import DriverAbility, Limits"),
        encoding="utf-8",
    )
    _configure(grok_vm, GOOD)
    asked = ask("vm-pkg")

    older = _refused(cli, grok_vm, asked.command)
    assert "this version of the driver lacks app texts" in older.stderr

    monkeypatch.delenv("PROBE_GROK_VM")
    missing = _refused(cli, grok_vm, asked.command)
    assert "set PROBE_GROK_VM to the absolute path of grok-vm.sh" in missing.stderr


@pytest.mark.parametrize(
    ("name", "value", "code", "refusal"),
    [
        ("PROBE_FIXTURE", "assertion", 2, "PROBE_FIXTURE does not apply to an approved run"),
        ("PROBE_KEEP_VM", "yes", 2, "PROBE_KEEP_VM must be 0 or 1 (got: yes)"),
        ("PROBE_KEEP_VM", "1", 1, "PROBE_KEEP_VM=1 applies only to an approval of one probe"),
        ("PROBE_TIMEOUT_SECONDS", "0", 2, "PROBE_TIMEOUT_SECONDS must be a positive integer"),
    ],
)
def test_a_variable_that_does_not_apply_is_refused(
    cli: Cli,
    tree: Path,
    grok_vm: GrokVm,
    ask: Ask,
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    value: str,
    code: int,
    refusal: str,
) -> None:
    put_vm_package(tree)
    put_vm_package(tree, name="vm-b")
    _configure(grok_vm, GOOD, GOOD)
    asked = ask("vm-pkg", "vm-b")
    monkeypatch.setenv(name, value)

    result = _refused(cli, grok_vm, asked.command, code)
    assert result.stderr.startswith(f"probe run: {refusal}")


def test_a_start_that_finds_another_run_is_tried_again_with_the_full_limits_saved(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, GOOD, start_exit=3)
    asked = ask("vm-pkg")

    process = start(asked.command)
    _wait_for_output(process, "waiting for another run to end")
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.RUNNING, Limits(chats=2, messages=3))
    _configure(grok_vm, GOOD)
    output, _ = process.communicate(timeout=60)

    assert process.returncode == 0, output
    assert len(grok_vm.commands("run", "start")) >= 2
    assert asked.outcomes() == [("vm-pkg", Outcome.RESULT)]


def test_code_and_driver_are_looked_at_again_after_a_wait(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    probe = put_vm_package(tree) / "probe.py"
    _configure(grok_vm, GOOD, start_exit=3)
    asked = ask("vm-pkg")

    updated = start(asked.command)
    _wait_for_output(updated, "waiting for another run to end")
    with (grok_vm.script.parent / "_common" / "app.sh").open("a", encoding="utf-8") as part:
        part.write("# updated\n")
    _configure(grok_vm, GOOD)
    output, _ = updated.communicate(timeout=60)
    assert updated.returncode == 0, output

    asked = ask("vm-pkg")
    _configure(grok_vm, GOOD, start_exit=3)
    edited = start(asked.command)
    _wait_for_output(edited, "waiting for another run to end")
    with probe.open("a", encoding="utf-8") as file:
        file.write("# edited\n")
    output, _ = edited.communicate(timeout=60)
    assert edited.returncode == 1
    assert "vm-pkg was not started:" in output
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, NOTHING)


def test_an_interrupted_start_counts_as_nothing_used(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, start_hangs=True)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "run", "start")

    process.send_signal(signal.SIGTERM)
    process.communicate(timeout=60)

    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.CUT_OFF, NOTHING)
    assert not _run_file().exists()


def test_a_run_that_a_killed_command_was_starting_is_named_by_the_next_one(
    tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD, start_hangs=True)
    asked = ask("vm-pkg")
    killed = start(asked.command)
    _wait_for_command(grok_vm, "run", "start")
    killed.kill()
    # The start goes on without it.
    _configure(grok_vm, GOOD)
    killed.communicate(timeout=60)
    deadline = time.monotonic() + 30
    while not _run_file().exists():
        assert time.monotonic() < deadline, "the start left behind never finished"
        time.sleep(0.02)

    process = start(asked.command)
    _wait_for_output(process, "run 20261231-120000 is active, and may be this approval's.")
    _wait_for_output(process, "waiting for run 20261231-120000 to end")
    assert grok_vm.commands("run", "stop") == []
    # As when somebody ends it with the driver.
    _run_file().unlink()
    output, _ = process.communicate(timeout=60)

    assert process.returncode == 0, output
    # It can't be known that nothing was sent, so the full limits stay counted.
    assert [attempt.used for attempt in asked.saved().attempts] == [ONE, ONE]


def test_an_interruption_while_the_vm_is_ended_says_how_to_end_it(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask, start: Start
) -> None:
    put_vm_package(tree)
    _configure(grok_vm, GOOD, GOOD, stop_hangs=True)
    asked = ask("vm-pkg")
    process = start(asked.command)
    _wait_for_command(grok_vm, "run", "stop")

    process.send_signal(signal.SIGTERM)
    output, _ = process.communicate(timeout=60)

    (ws,) = workspaces("vm-pkg")
    assert f"and so does: experiments/probe stop {ws}\n" in output
    assert _run_file().exists()
    _configure(grok_vm, GOOD, GOOD)
    assert cli(*asked.command).returncode == 0
    assert asked.outcomes() == [("vm-pkg", Outcome.CUT_OFF), ("vm-pkg", Outcome.RESULT)]


def test_a_run_that_took_the_place_of_the_harness_s_own_is_left_alone(
    cli: Cli, tree: Path, grok_vm: GrokVm, ask: Ask
) -> None:
    put_vm_package(tree, limits="Limits(chats=2, messages=3)")
    _configure(grok_vm, {**FAILS, "replaced_by": "someone-s"})
    asked = ask("vm-pkg")

    result = cli(*asked.exactly(2, 3))

    assert result.returncode == 1
    (ws,) = workspaces("vm-pkg")
    assert f"the run of {ws} is no longer active, so its full limits count\n" in result.stderr
    assert _run_file().exists()
    assert grok_vm.commands("run", "stop") == []
    (attempt,) = asked.saved().attempts
    assert (attempt.outcome, attempt.used) == (Outcome.NO_RESULT, Limits(chats=2, messages=3))
