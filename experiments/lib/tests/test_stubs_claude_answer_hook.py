"""The answering hook, `lib/stubs/claude_answer_hook.py`."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

from tests.conftest import STUBS

OUTPUT = '{"decision": "block"}\nand a line without an end'


@pytest.fixture
def arm(tmp_path: Path) -> Path:
    answer = {"event": "Stop", "output": OUTPUT, "times": 2}
    (tmp_path / "answer.json").write_text(json.dumps(answer), encoding="utf-8")
    return tmp_path


def _start(arm: Path) -> subprocess.Popen[str]:
    return subprocess.Popen(
        [sys.executable, str(STUBS / "claude_answer_hook.py"), str(arm)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )


def _fire(arm: Path, event: str, **fields: object) -> str:
    process = _start(arm)
    stdout, _ = process.communicate(json.dumps({"hook_event_name": event, **fields}), timeout=30)
    assert process.returncode == 0
    return stdout


def _logged(arm: Path) -> list[dict[str, object]]:
    lines = (arm / "hooks.jsonl").read_text(encoding="utf-8").splitlines()
    return [json.loads(line) for line in lines]


def test_it_answers_its_own_event_only_as_many_times_as_the_answer_says(arm: Path) -> None:
    assert _fire(arm, "PreToolUse") == ""
    assert [_fire(arm, "Stop") for _ in range(3)] == [OUTPUT, OUTPUT, ""]


def test_it_records_every_payload_in_order(arm: Path) -> None:
    for n, event in enumerate(("SessionStart", "Stop", "Stop", "Stop", "SessionEnd")):
        _fire(arm, event, n=n)
    assert _logged(arm) == [
        {"hook_event_name": "SessionStart", "n": 0},
        {"hook_event_name": "Stop", "n": 1},
        {"hook_event_name": "Stop", "n": 2},
        {"hook_event_name": "Stop", "n": 3},
        {"hook_event_name": "SessionEnd", "n": 4},
    ]


def test_twenty_at_once_leave_twenty_whole_lines_and_answer_only_twice(arm: Path) -> None:
    # Larger than a pipe's or a file's write buffer, so an unlocked append would mix lines.
    padding = "x" * 60_000
    processes = [_start(arm) for _ in range(20)]
    for n, process in enumerate(processes):
        assert process.stdin is not None
        process.stdin.write(json.dumps({"hook_event_name": "Stop", "n": n, "padding": padding}))
        process.stdin.close()
        # `communicate` would otherwise flush the closed stream.
        process.stdin = None
    outputs = [process.communicate(timeout=60)[0] for process in processes]
    assert sorted(outputs) == [""] * 18 + [OUTPUT] * 2
    assert sorted(str(line["n"]) for line in _logged(arm)) == sorted(map(str, range(20)))
