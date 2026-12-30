"""The Claude fake-provider family, driven by a stub `claude` first on `PATH`.

The family builds the run's environment from a fixed list, so no `STUB_*` variable reaches
the stub: it reads `stub.json` beside itself, `{"<arm>": {"events", "failed", "exit"}}`, and
appends each call's arm, argv, environment and stdin to `calls.jsonl` there. It runs the
arm's settings hook for each of its events, as Claude Code would, writes a debug-log line for
each `failed` one, whose text opens the line as Claude Code opens it, with a double quote or
without, POSTs one request holding its prompt to `ANTHROPIC_BASE_URL`, and exits with `exit`.
Its system prompt names the skills in every directory from the project up to `HOME`, or up to
the arm with `past_home`. `hang` makes it sleep past any test's patience once it has logged the
call. An arm with `first_exit` fires only `Stop` on any run but the one that compacts, and exits
with that code. `--version` prints 9.9.9.
"""

import json
import os
import shutil
import signal
import subprocess
import textwrap
import time
import uuid
from pathlib import Path
from typing import Any

import pytest
from probe_harness.families import claude_fake, run_package

from tests.conftest import EXPERIMENTS_DIR, Cli, workspaces

MODEL = "test-model"

STUB = textwrap.dedent("""\
    #!/usr/bin/env python3
    import json
    import os
    import subprocess
    import sys
    import time
    import urllib.request
    from pathlib import Path

    if sys.argv[1:] == ["--version"]:
        print("9.9.9")
        sys.exit(0)
    here = Path(__file__).parent
    arm = Path.cwd().parents[1].name
    script = json.loads((here / "stub.json").read_text())[arm]
    argv = sys.argv[1:]
    prompt = argv[1]
    with (here / "calls.jsonl").open("a") as f:
        f.write(json.dumps({"arm": arm, "cwd": os.getcwd(), "argv": argv,
                            "env": dict(os.environ), "stdin": sys.stdin.read()}) + "\\n")
    if script.get("hang"):
        time.sleep(60)
    stop = Path(os.environ["HOME"])
    searched = [p for p in Path.cwd().parents if p.is_relative_to(stop)]
    if script.get("past_home"):
        searched.append(stop.parent)
    skills = [f.parent.name for p in searched for f in p.glob(".claude/skills/*/SKILL.md")]
    events, failed, code = script["events"], script.get("failed", []), script.get("exit", 0)
    compacts = prompt == "/compact" or "CLAUDE_CODE_AUTO_COMPACT_WINDOW" in os.environ
    if "first_exit" in script and not compacts:
        events, failed, code = ["Stop"], [], script["first_exit"]
    hooks = json.loads(Path(".claude/settings.json").read_text())["hooks"]
    for event in events:
        if event not in hooks:
            continue
        command = hooks[event][0]["hooks"][0]["command"]
        subprocess.run(command, shell=True, check=True, capture_output=True, text=True,
                       input=json.dumps({"hook_event_name": event}))
    log = "".join(f'[ERROR] {opening}:manual [\\'python\\' \\'hook\\'] failed to run: bad\\n'
                  for opening in failed)
    Path(argv[argv.index("--debug-file") + 1]).write_text("a debug line\\n" + log)
    body = {"model": "test-model", "system": skills, "output_config": {},
            "messages": [{"role": "user", "content": prompt}]}
    request = urllib.request.Request(
        os.environ["ANTHROPIC_BASE_URL"] + "/v1/messages", data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"}, method="POST",
    )
    reply = urllib.request.urlopen(request).read().decode()
    started = json.loads(reply.split("\\n")[1].removeprefix("data: "))
    with (here / "reported.jsonl").open("a") as f:
        f.write(json.dumps(started["message"]["usage"]["input_tokens"]) + "\\n")
    if code:
        print("stub failing", file=sys.stderr)
    sys.exit(code)
""")

DEFINITION = textwrap.dedent(f"""\
    from probe_harness.families.claude_fake import (
        ClaudeFakeArm, ClaudeFakeProbe, Compaction, ScriptedTool
    )

    PROBE = ClaudeFakeProbe(
        model="{MODEL}",
        arms=(
            ClaudeFakeArm("one", "Stop", "answer", ScriptedTool("Bash", '{{"command": "true"}}')),
            ClaudeFakeArm("compacted", "PreCompact", "", compact=Compaction.MANUAL),
            ClaudeFakeArm("auto", "PreCompact", "", compact=Compaction.AUTO, tree="other"),
        ),
        assertion=lambda arms: {{
            name: {{
                "hooks": [payload.hook_event_name for payload in capture.hooks],
                "prompts": [r.messages[0].content for r in capture.requests],
                "failed": list(capture.failed),
            }}
            for name, capture in arms.items()
        }},
    )
""")

SCRIPT: dict[str, dict[str, Any]] = {
    "one": {"events": ["PreToolUse", "Stop"]},
    "compacted": {
        "events": ["PreCompact"],
        "failed": ['"PreCompact', "PreCompact"],
        "first_exit": 0,
    },
    "auto": {"events": ["PreCompact", "PreToolUse"], "first_exit": 0},
}

EXPECTED = {
    "one": {"hooks": ["PreToolUse", "Stop"], "prompts": ["Reply with OK."], "failed": []},
    "compacted": {
        "hooks": ["Stop", "PreCompact"],
        "prompts": ["/compact"],
        "failed": ["PreCompact", "PreCompact"],
    },
    # `PreToolUse` is absent, because the arm's own tree registers no hook for it.
    "auto": {
        "hooks": ["Stop", "Stop", "PreCompact"],
        "prompts": ["Reply with OK."],
        "failed": [],
    },
}

MANIFEST = {
    "schema_version": 2,
    "provider": "claude",
    "driver": "unattended",
    "depth": None,
    "question": "q",
    "version_source": {"kind": "command", "command": "claude --version"},
    "assertion": {"expected": EXPECTED},
}

HOOK = {"type": "command", "command": "'{{PYTHON}}' '{{ANSWER_HOOK}}' '{{ARM}}'"}
# Each tree of the package, and the events its settings register the hook on.
TREES = {"project": ("PreToolUse", "Stop", "PreCompact"), "other": ("Stop", "PreCompact")}


@pytest.fixture
def stub(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """The directory holding the stub `claude`, first on `PATH`."""
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    claude = bin_dir / "claude"
    claude.write_text(STUB, encoding="utf-8")
    claude.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    return bin_dir


@pytest.fixture
def package(tree: Path, stub: Path) -> Path:
    package = tree / "claude-fake-family"
    for tree_name, events in TREES.items():
        settings = package / "fixtures" / "assertion" / tree_name / ".claude" / "settings.json"
        settings.parent.mkdir(parents=True)
        hooks = {event: [{"hooks": [HOOK]}] for event in events}
        settings.write_text(json.dumps({"hooks": hooks}), encoding="utf-8")
    (package / "probe.json").write_text(json.dumps(MANIFEST), encoding="utf-8")
    (package / "probe.py").write_text(DEFINITION, encoding="utf-8")
    _script(stub)
    return package


def _script(stub: Path, **arms: dict[str, Any]) -> None:
    """Have the stub follow `SCRIPT`, with each named arm's entry updated."""
    script = {name: {**entry, **arms.get(name, {})} for name, entry in SCRIPT.items()}
    (stub / "stub.json").write_text(json.dumps(script), encoding="utf-8")


def _calls(stub: Path) -> list[dict[str, Any]]:
    """Each call the stub logged, with the input tokens its reply reported."""
    calls, reported = (
        [json.loads(line) for line in (stub / name).read_text().splitlines()]
        for name in ("calls.jsonl", "reported.jsonl")
    )
    return [{**call, "reported": n} for call, n in zip(calls, reported, strict=True)]


def _stand_in_running(ws: Path) -> bool:
    """Whether a stand-in is running with a sink in <ws>, this test's own workspace."""
    found = subprocess.run(
        ["pgrep", "-f", f"fake_anthropic.py {ws}"], capture_output=True, check=False
    )
    return found.returncode == 0


DRY = {"PROBE_DRY_RUN": "1"}


def test_a_two_arm_definition_passing_every_gate_records_under_a_dry_run(
    cli: Cli, package: Path
) -> None:
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 0, result.stderr
    record = json.loads(result.stdout)
    # The observed value covers the first turn's request left out of `compacted`, and both forms
    # of its `failed to run` line read as the event they name.
    assert record["assertion"]["observed"] == EXPECTED
    assert record["status"] == "confirmed"
    assert record["tool_version"] == "9.9.9"
    assert not (package / "results").exists()


def test_each_arm_runs_with_the_declared_arguments_and_only_the_built_environment(
    cli: Cli, package: Path, stub: Path
) -> None:
    exported = {
        "ANTHROPIC_API_KEY": "the operator's key",
        "ANTHROPIC_BASE_URL": "https://example.invalid",
        "CLAUDE_CODE_USE_BEDROCK": "1",
    }
    result = cli("run", "claude-fake-family", env={**DRY, **exported})
    assert result.returncode == 0, result.stderr
    calls = _calls(stub)
    assert [call["arm"] for call in calls] == ["one", *["compacted"] * 2, *["auto"] * 3]
    one = calls[0]
    session = one["argv"][7]
    uuid.UUID(session)
    arm_dir = Path(one["cwd"]).parents[1]
    assert one["argv"] == [
        "-p",
        "Reply with OK.",
        "--setting-sources",
        "project",
        "--model",
        MODEL,
        "--session-id",
        session,
        "--allowedTools",
        "Bash",
        "Agent",
        "--debug-file",
        str(arm_dir / "debug.log"),
    ]
    for call in calls:
        env = call["env"]
        assert call["stdin"] == ""
        assert env["ANTHROPIC_API_KEY"] == "sk-ant-agentspec-probe-placeholder"
        assert env["ANTHROPIC_BASE_URL"].startswith("http://127.0.0.1:")
        # The project sits inside the home, which ends Claude Code's search for skills.
        assert Path(call["cwd"]).name == "project"
        assert env["HOME"] == str(Path(call["cwd"]).parent)
        assert env["ENABLE_CLAUDEAI_MCP_SERVERS"] == "false"
        for name in (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
            "DISABLE_AUTOUPDATER",
            "CLAUDE_CODE_DISABLE_CLAUDE_MDS",
        ):
            assert env[name] == "1"
        assert "CLAUDE_CODE_USE_BEDROCK" not in env
        assert not [name for name in env if name.startswith("PROBE_")]


def test_a_compact_arm_runs_a_turn_then_compacts_the_same_session(
    cli: Cli, package: Path, stub: Path
) -> None:
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 0, result.stderr
    first, compact = (call for call in _calls(stub) if call["arm"] == "compacted")
    assert first["argv"][1] == "Reply with OK."
    assert compact["argv"][1] == "/compact"
    assert first["argv"][6] == "--session-id"
    assert compact["argv"][6:8] == ["--resume", first["argv"][7]]
    (ws,) = workspaces("claude-fake-family")
    arm = ws / "compacted"
    assert first["argv"][-1] == str(arm / "first.log")
    assert compact["argv"][-1] == str(arm / "debug.log")
    assert len(list((arm / "first").iterdir())) == len(list((arm / "sink").iterdir())) == 1


def test_an_auto_arm_fills_the_session_then_lets_the_measured_turn_compact_it(
    cli: Cli, package: Path, stub: Path
) -> None:
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 0, result.stderr
    calls = [call for call in _calls(stub) if call["arm"] == "auto"]
    assert [call["argv"][1] for call in calls] == ["Reply with OK."] * 3
    assert [call["argv"][6] for call in calls] == ["--session-id", "--resume", "--resume"]
    assert len({call["argv"][7] for call in calls}) == 1
    # Only the measured run gets the window, so no earlier turn compacts.
    window = "CLAUDE_CODE_AUTO_COMPACT_WINDOW"
    assert [call["env"].get(window) for call in calls] == [None, None, "100000"]
    # The stand-in fills that window on the turn before it, and on no other.
    assert [call["reported"] for call in calls] == [1, 100000, 1]
    (ws,) = workspaces("claude-fake-family")
    dumps = [ws / "auto" / name for name in ("first", "second", "sink")]
    assert [len(list(dump.iterdir())) for dump in dumps] == [1, 1, 1]


def test_an_arm_whose_tree_has_no_settings_is_refused_before_a_workspace_exists(
    cli: Cli, package: Path
) -> None:
    shutil.rmtree(package / "fixtures" / "assertion" / "other")
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 1
    assert (
        "arm auto reads fixtures/assertion/other/.claude/settings.json, which does not exist"
        in result.stderr
    )
    assert workspaces("claude-fake-family") == []


def test_the_answer_goes_to_the_arm_s_event_and_the_stand_in_is_stopped(
    cli: Cli, package: Path
) -> None:
    assert cli("run", "claude-fake-family", env=DRY).returncode == 0
    (ws,) = workspaces("claude-fake-family")
    answer = json.loads((ws / "one" / "answer.json").read_text(encoding="utf-8"))
    assert answer == {"event": "Stop", "output": "answer", "times": 1}
    assert not _stand_in_running(ws)


def test_an_arm_whose_event_never_fired_is_refused(cli: Cli, package: Path, stub: Path) -> None:
    _script(stub, one={"events": ["PreToolUse"]})
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 1
    assert "probe run: arm one: no Stop hook ran, so the arm measured nothing." in result.stderr


@pytest.mark.parametrize(
    ("arm", "entry"),
    [("one", {"exit": 3}), ("compacted", {"exit": 3}), ("compacted", {"first_exit": 3})],
    ids=["one", "compact", "first-turn"],
)
def test_an_arm_that_exits_nonzero_is_refused_now_and_when_judged_again(
    cli: Cli, package: Path, stub: Path, arm: str, entry: dict[str, int]
) -> None:
    _script(stub, **{arm: entry})
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 1
    refusal = f"arm {arm}: claude did not exit 0; its stderr follows:"
    assert f"probe run: {refusal}\nstub failing" in result.stderr
    (ws,) = workspaces("claude-fake-family")
    again = cli("record", "claude-fake-family", ws, "--dry-run")
    assert again.returncode == 1
    assert f"probe record: {refusal}" in again.stderr


@pytest.mark.parametrize("lost", ["sink", "debug.log"])
def test_a_kept_arm_that_lost_its_evidence_is_refused(cli: Cli, package: Path, lost: str) -> None:
    assert cli("run", "claude-fake-family", env=DRY).returncode == 0
    (ws,) = workspaces("claude-fake-family")
    path = ws / "one" / lost
    if path.is_dir():
        shutil.rmtree(path)
    else:
        path.unlink()
    result = cli("record", "claude-fake-family", ws, "--dry-run")
    assert result.returncode == 1
    assert "has no sink directory or no debug log" in result.stderr


def test_an_arm_that_loaded_skills_from_above_its_home_is_refused(
    cli: Cli, package: Path, stub: Path
) -> None:
    _script(stub, one={"past_home": True})
    result = cli("run", "claude-fake-family", env=DRY)
    assert result.returncode == 1
    assert "probe run: arm one: a request named the canary skill" in result.stderr


def test_an_arm_whose_canary_is_gone_is_refused(cli: Cli, package: Path) -> None:
    assert cli("run", "claude-fake-family", env=DRY).returncode == 0
    (ws,) = workspaces("claude-fake-family")
    (ws / "one" / ".claude" / "skills" / claude_fake.CANARY_NAME / "SKILL.md").unlink()
    result = cli("record", "claude-fake-family", ws, "--dry-run")
    assert result.returncode == 1
    assert "arm one: no canary skill at " in result.stderr


def test_a_terminated_run_stops_the_stand_in_and_leaves_an_arm_no_judge_accepts(
    cli: Cli, package: Path, stub: Path
) -> None:
    _script(stub, one={"hang": True})
    runner = subprocess.Popen(
        [str(EXPERIMENTS_DIR / "probe"), "run", "claude-fake-family"],
        env={**os.environ, **DRY},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        for _ in range(200):
            if (stub / "calls.jsonl").exists():
                break
            time.sleep(0.05)
        assert (stub / "calls.jsonl").exists()
        (ws,) = workspaces("claude-fake-family")
        assert _stand_in_running(ws)
        runner.send_signal(signal.SIGTERM)
        _, stderr = runner.communicate(timeout=30)
    finally:
        if runner.poll() is None:
            runner.kill()
            runner.wait()
    assert runner.returncode == 128 + signal.SIGTERM
    assert "probe run: the workspace has been kept for inspection: " in stderr
    assert not _stand_in_running(ws)
    again = cli("record", "claude-fake-family", ws, "--dry-run")
    assert again.returncode == 1
    assert "arm one: claude did not exit 0" in again.stderr


def test_a_timed_out_arm_is_refused_now_and_when_judged_again(
    cli: Cli,
    package: Path,
    stub: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    _script(stub, one={"hang": True})
    # Run in this process, since a subprocess would keep the family's own limit.
    monkeypatch.setattr(claude_fake, "_RUN_TIMEOUT_SECONDS", 1)
    monkeypatch.setenv("PROBE_DRY_RUN", "1")
    assert run_package(package.name, package.parent) == 1
    assert "arm one: claude did not exit within 1 s" in capsys.readouterr().err
    (ws,) = workspaces("claude-fake-family")
    assert not _stand_in_running(ws)
    again = cli("record", "claude-fake-family", ws, "--dry-run")
    assert again.returncode == 1
    assert "arm one: claude did not exit 0" in again.stderr


def test_a_sample_written_from_a_kept_workspace_reads_back_as_the_same_arms(
    cli: Cli, package: Path, tmp_path: Path
) -> None:
    assert cli("run", "claude-fake-family", env=DRY).returncode == 0
    (ws,) = workspaces("claude-fake-family")
    copy = tmp_path / "copy"
    shutil.copytree(ws, copy)
    written = cli("sample", "claude-fake-family", copy, "confirming")
    assert written.returncode == 0, written.stderr
    sample = json.loads((package / "samples" / "confirming.json").read_text(encoding="utf-8"))
    assert sample["results"] == {"assertion": EXPECTED}
    assert sample["input"]["compacted"]["failed"] == ["PreCompact", "PreCompact"]
    assert sample["input"]["one"]["hooks"] == [
        {"hook_event_name": "PreToolUse"},
        {"hook_event_name": "Stop"},
    ]
    unchanged = cli("sample", "claude-fake-family", "--regenerate")
    assert unchanged.returncode == 0, unchanged.stderr
