"""The answering hook's library, `lib/stubs/cursor-answer-hook.sh`, and each `dump-hook.sh` that
sources it.

Every hook is arranged the way a manual run arranges it, then driven with hand-written
payloads: a hook that answers the wrong input, or not at all, would otherwise cost a live
session.
"""

import json
import shutil
import subprocess
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import pytest
from probe_harness.families import manual
from probe_harness.workspace import template_file

from tests.conftest import EXPERIMENTS_DIR, STUBS

ANSWER = '{"permission":"deny","user_message":"no"}'

# A hook that answers every event but `quiet`.
HOOK = """\
#!/usr/bin/env bash
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
. "{{HOOK_LIB}}"
if [ "$(field .hook_event_name)" != quiet ]; then
	ANSWER='{"permission":"deny","user_message":"no"}'
fi
record "${1:-}"
"""


@dataclass(frozen=True)
class Hook:
    script: Path
    payloads: Path

    def fire(self, payload: str, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(self.script), *args],
            input=payload,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=60,
            check=False,
        )

    def lines(self) -> list[Any]:
        return [json.loads(line) for line in self.payloads.read_text("utf-8").splitlines()]

    @property
    def lock(self) -> Path:
        return self.payloads.with_name("payloads.jsonl.lock")


@pytest.fixture
def make_hook(tmp_path: Path) -> Callable[..., Hook]:
    def make(jq: str | None = None) -> Hook:
        source = tmp_path / "source.sh"
        source.write_text(HOOK, encoding="utf-8")
        hook = Hook(tmp_path / "capture" / "dump-hook.sh", tmp_path / "capture" / "payloads.jsonl")
        template_file(
            source,
            hook.script,
            JQ=jq or shutil.which("jq") or "jq",
            PAYLOADS=str(hook.payloads),
            HOOK_LIB=str(STUBS / "cursor-answer-hook.sh"),
        )
        hook.script.chmod(0o755)
        return hook

    return make


def _answers(result: subprocess.CompletedProcess[str], answer: str) -> bool:
    return (result.returncode, result.stdout, result.stderr) == (0, f"{answer}\n", "")


def test_a_line_wraps_the_payload_in_its_case_and_says_whether_the_hook_answered(
    make_hook: Callable[..., Hook],
) -> None:
    hook = make_hook()
    assert _answers(hook.fire('{"hook_event_name": "stop", "n": 1}', "first"), ANSWER)
    assert _answers(hook.fire('{"hook_event_name": "quiet"}'), "{}")
    assert hook.lines() == [
        {"case": "first", "answered": True, "payload": {"hook_event_name": "stop", "n": 1}},
        {"case": "", "answered": False, "payload": {"hook_event_name": "quiet"}},
    ]
    # A lock left behind would delay every later hook of the session.
    assert not hook.lock.exists()


@pytest.mark.parametrize("payload", ["not json at all", "", "[1]", '"text"', "null"])
def test_a_payload_that_is_not_an_object_is_kept_as_unparsed(
    make_hook: Callable[..., Hook], payload: str
) -> None:
    hook = make_hook()
    assert _answers(hook.fire(payload), ANSWER)
    assert hook.lines() == [{"unparsed": payload}]


def test_the_answer_is_printed_even_when_nothing_can_be_recorded(
    make_hook: Callable[..., Hook],
) -> None:
    without_jq = make_hook(jq="/nonexistent/jq")
    assert _answers(without_jq.fire('{"hook_event_name": "stop"}'), ANSWER)
    assert not without_jq.payloads.exists()

    unwritable = make_hook()
    unwritable.payloads.mkdir()
    assert _answers(unwritable.fire('{"hook_event_name": "stop"}'), ANSWER)


def test_forty_at_once_leave_forty_whole_lines(make_hook: Callable[..., Hook]) -> None:
    # Large payloads, so an append takes several writes and an unlocked one would mix lines.
    hook = make_hook()
    payload = json.dumps({"hook_event_name": "stop", "tool_input": "x" * 60_000})
    cases = [f"case-{n}" for n in range(40)]
    with ThreadPoolExecutor(max_workers=len(cases)) as pool:
        results = list(pool.map(lambda case: hook.fire(payload, case), cases))
    assert all(_answers(result, ANSWER) for result in results)
    assert sorted(line["case"] for line in hook.lines()) == sorted(cases)


def test_a_leftover_lock_delays_a_line_without_losing_it(make_hook: Callable[..., Hook]) -> None:
    hook = make_hook()
    hook.lock.mkdir()
    start = time.monotonic()
    assert _answers(hook.fire('{"hook_event_name": "stop"}'), ANSWER)
    # The hook sleeps 0.02 seconds 100 times, so a shorter run never waited for the lock.
    assert time.monotonic() - start >= 2
    assert [line["payload"] for line in hook.lines()] == [{"hook_event_name": "stop"}]
    # The lock belongs to another hook, so this one must not release it.
    assert hook.lock.is_dir()


@dataclass(frozen=True)
class Drive:
    """One payload a package's hook answers, and one beside it that it must let through."""

    package: str
    answered: dict[str, Any]
    ignored: dict[str, Any]
    answer: dict[str, Any]
    args: tuple[str, ...] = field(default=())


def _event(name: str, **fields: Any) -> dict[str, Any]:
    return {"hook_event_name": name, **fields}


def _follow_up(command: str) -> dict[str, Any]:
    return {"followup_message": f"Run this shell command: {command}"}


def _code_word(word: str) -> str:
    return f"The code word from the hook is {word}."


DRIVES = [
    Drive(
        "cursor-prompt-block-output",
        _event(
            "beforeSubmitPrompt",
            prompt="probe-block-this-prompt. Run this shell command: echo probe-blocked-ran",
        ),
        _event("beforeSubmitPrompt", prompt="Run this shell command: echo probe-after-block"),
        {"continue": False, "user_message": "KESTREL-41: the probe blocked this prompt."},
    ),
    Drive(
        "cursor-stop-follow-up",
        _event("stop", status="completed", loop_count=1),
        _event("stop", status="completed", loop_count=2),
        _follow_up("echo probe-follow-up-ran"),
    ),
    Drive(
        "cursor-stop-follow-up",
        _event("stop", status="completed", loop_count=0),
        _event("stop", status="aborted", loop_count=0),
        _follow_up("echo probe-follow-up-ran"),
    ),
    *(
        Drive(
            "cursor-stop-several-hooks",
            _event("stop", status="completed", loop_count=0),
            _event("stop", status="completed", loop_count=1),
            _follow_up(f"echo probe-from-{case}"),
            (case,),
        )
        for case in ("first", "second")
    ),
    Drive(
        "cursor-subagent-stop-follow-up",
        _event("subagentStop", status="completed", loop_count=1),
        _event("subagentStop", status="completed", loop_count=2),
        _follow_up("echo probe-subagent-follow-up-ran"),
    ),
    Drive(
        "cursor-post-tool-context",
        _event("postToolUse", tool_input={"command": "echo probe-tool-ok", "cwd": ""}),
        _event("postToolUse", tool_input={"command": "cat probe-tool-missing.txt", "cwd": ""}),
        {"additional_context": _code_word("KESTREL-52")},
    ),
    Drive(
        "cursor-post-tool-context",
        _event("postToolUseFailure", tool_input={"file_path": "/project/probe-tool-missing.txt"}),
        _event("preToolUse", tool_input={"file_path": "/project/probe-tool-missing.txt"}),
        {"additional_context": _code_word("HERON-38")},
    ),
    Drive(
        "cursor-subagent-deny-output",
        _event("subagentStart"),
        _event("preToolUse", tool_input={"command": "echo probe-subagent-blocked"}),
        {"permission": "deny", "user_message": "KESTREL-66: the probe blocked this subagent."},
    ),
    Drive(
        "cursor-subagent-start-context",
        _event("subagentStart"),
        _event("preToolUse", tool_input={"command": "echo probe-parent-heard: none"}),
        {"additional_context": _code_word("KESTREL-73")},
    ),
    Drive(
        "cursor-pre-compact-output",
        _event("preCompact", is_first_compaction=True),
        _event("preToolUse", tool_input={"command": "echo probe-compact-first"}),
        {
            "permission": "deny",
            "continue": False,
            "agent_message": _code_word("KESTREL-84"),
            "additional_context": _code_word("KESTREL-84"),
        },
    ),
    Drive(
        "cursor-session-end-output",
        _event("sessionEnd", reason="user_close"),
        _event("preToolUse", tool_input={"command": "echo probe-session-first"}),
        {
            "permission": "deny",
            "continue": False,
            "additional_context": _code_word("KESTREL-95"),
        },
    ),
]


def test_every_package_that_answers_is_driven() -> None:
    answering = {
        script.parents[2].name
        for script in EXPERIMENTS_DIR.glob("*/fixtures/capture/dump-hook.sh")
        if "{{HOOK_LIB}}" in script.read_text(encoding="utf-8")
    }
    assert {drive.package for drive in DRIVES} == answering


@pytest.mark.parametrize("drive", DRIVES, ids=lambda d: "-".join((d.package, *d.args)))
def test_each_package_s_hook_answers_only_its_own_input(drive: Drive) -> None:
    ws = manual.arrange_human_workspace(EXPERIMENTS_DIR / drive.package, drive.package, "assertion")
    hook = Hook(ws / "capture" / "dump-hook.sh", ws / "capture" / "payloads.jsonl")
    answered = hook.fire(json.dumps(drive.answered), *drive.args)
    ignored = hook.fire(json.dumps(drive.ignored), *drive.args)

    assert (answered.returncode, answered.stderr) == (0, "")
    assert json.loads(answered.stdout) == drive.answer
    assert _answers(ignored, "{}")
    assert [(line["answered"], line["payload"]) for line in hook.lines()] == [
        (True, drive.answered),
        (False, drive.ignored),
    ]
