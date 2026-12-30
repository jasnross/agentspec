"""The Claude fake-provider family: Claude Code talks to a stand-in Messages API on loopback.

Fully script-driven: no human step, no login, and no model quota. Every arm registers one
hook, `lib/stubs/claude_answer_hook.py`, on the events its tree's settings name, and that
hook prints the arm's answer the first time the arm's event fires. The stand-in,
`lib/stubs/fake_anthropic.py`, writes every request body to disk. So the oracle is what
Claude Code did with the answer: the payloads it passed the hook, the requests it sent, and
the hooks its debug log says failed.

The stand-in replies from a script, so these probes measure Claude Code's own handling of
hook output, never what a model does with it.

An arm with `compact` runs one or two earlier turns first, each against a stand-in of its own,
and then measures the run that compacts the resumed session: `/compact`, or a turn that Claude
Code compacts before by itself.

The run's environment is built from `PATH`, `TMPDIR`, `LANG` and `USER` alone, so no
provider setting an operator exports can redirect it, and `HOME` is relocated into the arm.
Instruction files and claude.ai connectors are off. The project sits inside that home, because
Claude Code looks for project skills in every directory from the project up to the home: with
the home elsewhere, it would go on to the operator's own. Each arm also gets a canary skill
above its home, and an arm whose requests name it is refused.
Settings an organization manages for the whole machine still apply.

Workspace layout, per arm: `<ws>/<arm>/{home/project, sink, .claude/skills/, answer.json,
hooks.jsonl, debug.log, fake.port, fake.stderr, stdout, stderr, exit}`, plus `<turn>`,
`<turn>.log`, `<turn>.port` and `<turn>.stderr` for each earlier turn of an arm with `compact`,
`first` and `second`, and `<ws>/view.json`.
"""

import os
import re
import subprocess
import sys
import uuid
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import assert_never

from probe_harness import console, json_values, views
from probe_harness.contract import Manifest
from probe_harness.families.base import (
    CustomCheck,
    GateFailure,
    JudgeResult,
    ProbeFunctions,
    RunOptions,
    WrongVersion,
    decide,
    file_lines,
    kept_on_failure,
    provider_env,
    record_result,
    record_tool_version,
    refused,
    run_checks,
)
from probe_harness.families.claude_init import PLACEHOLDER_API_KEY
from probe_harness.gates import APPARATUS_FAILURE, bodies
from probe_harness.json_values import JsonValue
from probe_harness.models.claude_hook import ClaudeHookPayload
from probe_harness.models.claude_request import ClaudeRequest
from probe_harness.models.raw import sample_source
from probe_harness.source import write_source
from probe_harness.workspace import create_workspace, template_file, wait_for_port

FAMILY_TOOLS = ("claude",)

STUBS_DIR = Path(__file__).resolve().parents[2] / "stubs"
FAKE_ANTHROPIC = STUBS_DIR / "fake_anthropic.py"
ANSWER_HOOK = STUBS_DIR / "claude_answer_hook.py"

# The only file of an arm's tree this family arranges, relative to the tree.
SETTINGS = Path(".claude") / "settings.json"

# A skill Claude Code loads only by searching above the arm's home; the path is relative to the
# arm. The gate looks for the name, because Claude Code lists every skill's name in a request but
# drops descriptions when the list grows long.
CANARY_NAME = "agentspec-probe-canary-skill"
CANARY_SKILL = Path(".claude") / "skills" / CANARY_NAME / "SKILL.md"

_PROMPT = "Reply with OK."
_KEPT_ENV = ("PATH", "TMPDIR", "LANG", "USER")
_RUN_TIMEOUT_SECONDS = 120

# The smallest window Claude Code accepts, and a context that fills it.
_AUTO_COMPACT_WINDOW = 100_000

# A debug-log line for a hook whose output Claude Code rejected, or that could not run:
# `PreCompact:manual [<command>] failed to run: …`. A double quote precedes the event when the
# output failed validation, and nothing does when it was not JSON.
_FAILED_HOOK = re.compile(r"\b(\w+)(?::\S+)? \[[^\]]*\] failed to run: ")


@dataclass(frozen=True)
class ScriptedTool:
    """The one tool call the stand-in asks the main thread to make."""

    name: str
    # The exact JSON text of the call's input.
    input: str


class Compaction(StrEnum):
    """What starts the compaction an arm measures, by Claude Code's name for it."""

    # The user types `/compact`.
    MANUAL = "manual"
    # Claude Code compacts before a turn, because the session is near its limit.
    AUTO = "auto"


@dataclass(frozen=True)
class ClaudeFakeArm:
    name: str
    # The hook event that answers, by Claude Code's name for it.
    event: str
    # What the hook prints, byte for byte. Empty for a hook that stays silent.
    output: str
    call: ScriptedTool | None = None
    # Run earlier turns first, then measure the run that compacts the resumed session.
    compact: Compaction | None = None
    # The arm's project tree, a directory under `fixtures/<variant>/`.
    tree: str = "project"


@dataclass(frozen=True)
class FakeCapture:
    """What one arm left."""

    # Every payload the hook received, in order.
    hooks: tuple[ClaudeHookPayload, ...]
    # The measured run's requests. An arm with `compact` leaves out its earlier turns'.
    requests: tuple[ClaudeRequest, ...]
    # The events of the hooks Claude Code logged as failed, in order.
    failed: tuple[str, ...]


# Each arm's capture, in the definition's arm order.
type ClaudeFakeArms = Mapping[str, FakeCapture]


@dataclass(frozen=True)
class ClaudeFakeProbe:
    model: str
    arms: tuple[ClaudeFakeArm, ...]
    # Required by a manifest declaring `expected`, and refused by an option set.
    assertion: Callable[[ClaudeFakeArms], JsonValue] | None = None
    custom_checks: tuple[CustomCheck[ClaudeFakeArms], ...] = ()
    variants: tuple[str, ...] = ("assertion",)
    functions: ProbeFunctions[ClaudeFakeArms] = field(default_factory=ProbeFunctions)
    # Wrong versions of the expressions; see `WrongVersion`.
    wrong_versions: tuple[WrongVersion, ...] = ()


def run(manifest: Manifest, name: str, options: RunOptions, probe: ClaudeFakeProbe) -> int:
    package = manifest.path.parent
    ws = create_workspace(name, options.variant)
    with kept_on_failure(ws):
        write_source(ws, options.source)
        try:
            record_tool_version(manifest, ws)
            for arm in probe.arms:
                _run_arm(package / "fixtures" / options.variant, ws, arm, probe)
            result = judge(ws, probe)
        except GateFailure as e:
            return refused(e, ws)
        return record_result(manifest, ws, result, options)


def parse(ws: Path, probe: ClaudeFakeProbe) -> ClaudeFakeArms:
    """Every arm's hook payloads, requests and failed hooks, from the files it left.

    Refuses an arm whose run did not exit 0, and one whose own event never reached the hook.
    An arm that sent no request is kept: a hook can stop a turn before its first one.
    """
    arms: dict[str, FakeCapture] = {}
    for arm in probe.arms:
        arm_dir = ws / arm.name
        if file_lines(arm_dir / "exit") != ("0",):
            raise GateFailure(
                f"arm {arm.name}: claude did not exit 0; its stderr follows:",
                detail=file_lines(arm_dir / "stderr"),
            )
        hooks = _hooks(arm_dir / "hooks.jsonl", arm.name)
        if all(payload.hook_event_name != arm.event for payload in hooks):
            raise GateFailure(
                f"arm {arm.name}: no {arm.event} hook ran, so the arm measured nothing.",
                APPARATUS_FAILURE,
            )
        sinks = {arm.name: views.read_sink(arm_dir / "sink")}
        log = "\n".join(file_lines(arm_dir / "debug.log"))
        # An absent sink or log would otherwise read as no request sent and no hook failed.
        if not (arm_dir / "sink").is_dir() or not log:
            raise GateFailure(
                f"arm {arm.name}: {arm_dir} has no sink directory or no debug log, so what the "
                "arm did cannot be read.",
                APPARATUS_FAILURE,
            )
        arms[arm.name] = FakeCapture(
            hooks=hooks,
            requests=bodies.claude_arms(sinks)[arm.name].requests,
            failed=tuple(_FAILED_HOOK.findall(log)),
        )
    return arms


def parse_sample(document: JsonValue, label: str, probe: ClaudeFakeProbe) -> ClaudeFakeArms:
    """A sample's `{"<arm>": {"hooks": [...], "requests": [...], "failed": [...]}}` as the
    arms `parse` reads."""
    names = [arm.name for arm in probe.arms]
    if not isinstance(document, dict) or list(document) != names:
        found = list(document) if isinstance(document, dict) else type(document).__name__
        raise GateFailure(
            f"{label}: input must be an object holding the arms {', '.join(names)} in order, "
            f"but holds {found}"
        )
    arms: dict[str, FakeCapture] = {}
    for name, arm in document.items():
        if not isinstance(arm, dict) or sorted(arm) != ["failed", "hooks", "requests"]:
            raise GateFailure(f"{label}: {name} must be an object holding failed, hooks, requests")
        hooks, requests, failed = (
            _elements(arm[key], f"{label} {name}.{key}") for key in ("hooks", "requests", "failed")
        )
        events = tuple(event for _, event in failed if isinstance(event, str))
        if len(events) != len(failed):
            raise GateFailure(f"{label}: {name}.failed must hold only event names")
        arms[name] = FakeCapture(
            hooks=bodies.validated(ClaudeHookPayload, hooks, name),
            requests=bodies.validated(ClaudeRequest, requests, name),
            failed=events,
        )
    return arms


def view(arms: ClaudeFakeArms) -> dict[str, list[JsonValue]]:
    """The inspection view written to `view.json`: each arm's hook payloads, then its request
    bodies."""
    return {
        name: [sample_source(body) for body in (*capture.hooks, *capture.requests)]
        for name, capture in arms.items()
    }


def judge(ws: Path, probe: ClaudeFakeProbe) -> JudgeResult:
    """Judge a workspace from what its arms left."""
    arms = parse(ws, probe)
    view_path = ws / "view.json"
    views.write_arm_view(view_path, view(arms))
    _isolated(arms, ws)
    run_checks(probe.custom_checks, arms)
    if probe.functions.judge is not None:
        probe.functions.judge(arms)
    # Printed before recording: a dry or failed record keeps the workspace, and this view is
    # kept so an author can inspect what the expressions read.
    console.say(f"the assembled view is at {view_path}")
    return decide(probe.assertion, arms)


def _isolated(arms: ClaudeFakeArms, ws: Path) -> None:
    """No arm loaded a skill from above its home, where the operator's own would be found."""
    for name, capture in arms.items():
        canary = ws / name / CANARY_SKILL
        if not canary.is_file():
            raise GateFailure(f"arm {name}: no canary skill at {canary}", APPARATUS_FAILURE)
        if any(CANARY_NAME in text for r in capture.requests for text in r.raw.strings()):
            raise GateFailure(
                f"arm {name}: a request named the canary skill, so Claude Code loaded skills "
                "from above the arm's home.",
                APPARATUS_FAILURE,
            )


def _run_arm(fixtures: Path, ws: Path, arm: ClaudeFakeArm, probe: ClaudeFakeProbe) -> None:
    arm_dir = ws / arm.name
    turns = _turns(arm)
    for name in ("home", *(turn.dump for turn in turns)):
        (arm_dir / name).mkdir(parents=True)
    canary = arm_dir / CANARY_SKILL
    canary.parent.mkdir(parents=True)
    canary.write_text(
        f"---\nname: {CANARY_NAME}\ndescription: Isolation canary.\n---\n\nIsolation canary.\n",
        encoding="utf-8",
    )
    template_file(
        fixtures / arm.tree / SETTINGS,
        arm_dir / "home" / "project" / SETTINGS,
        PYTHON=sys.executable,
        ANSWER_HOOK=str(ANSWER_HOOK),
        ARM=str(arm_dir),
    )
    answer: JsonValue = {"event": arm.event, "output": arm.output, "times": 1}
    (arm_dir / "answer.json").write_text(json_values.dumps(answer) + "\n", encoding="utf-8")

    session = str(uuid.uuid4())
    code = 0
    for turn in turns:
        flag = "--session-id" if turn is turns[0] else "--resume"
        code = _run_claude(arm_dir, arm, probe, turn, (flag, session))
        if code != 0:
            break
    # Kept for `parse`, so a workspace judged again later refuses a failed run as this one does.
    (arm_dir / "exit").write_text(f"{code}\n", encoding="utf-8")


@dataclass(frozen=True)
class _Turn:
    """One `claude -p` run of an arm. The last one, dumping into `sink`, is measured."""

    dump: str
    prompt: str
    # How many tokens the stand-in says each request held.
    input_tokens: int = 1
    auto_compact_window: int | None = None


def _turns(arm: ClaudeFakeArm) -> tuple[_Turn, ...]:
    match arm.compact:
        case None:
            return (_Turn("sink", _PROMPT),)
        case Compaction.MANUAL:
            return (_Turn("first", _PROMPT), _Turn("sink", "/compact"))
        case Compaction.AUTO:
            # Claude Code keeps the last exchange out of the summary, so with one earlier turn
            # it would find nothing to summarize.
            return (
                _Turn("first", _PROMPT),
                _Turn("second", _PROMPT, input_tokens=_AUTO_COMPACT_WINDOW),
                _Turn("sink", _PROMPT, auto_compact_window=_AUTO_COMPACT_WINDOW),
            )
        case _:
            assert_never(arm.compact)


def _run_claude(
    arm_dir: Path,
    arm: ClaudeFakeArm,
    probe: ClaudeFakeProbe,
    turn: _Turn,
    session: tuple[str, str],
) -> int:
    """One `claude -p` run against a stand-in of its own dumping into `<arm>/<turn.dump>`;
    returns its exit code."""
    dump = turn.dump
    stem, log = ("fake", "debug.log") if dump == "sink" else (dump, f"{dump}.log")
    argv = [
        sys.executable,
        str(FAKE_ANTHROPIC),
        str(arm_dir / dump),
        "--input-tokens",
        str(turn.input_tokens),
    ]
    if arm.call is not None:
        argv += ["--tool", arm.call.name, "--input", arm.call.input]
    port_file = arm_dir / f"{stem}.port"
    with port_file.open("wb") as port_out, (arm_dir / f"{stem}.stderr").open("wb") as fake_err:
        fake = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=port_out, stderr=fake_err)
    # The stand-in is stopped whatever happens to the arm, so an aborted run never leaves a
    # server bound to loopback.
    try:
        port = wait_for_port(port_file)
        if not port:
            raise GateFailure(
                f"arm {arm.name}: the stand-in printed no port within 5 s; its stderr follows:",
                detail=file_lines(arm_dir / f"{stem}.stderr"),
            )
        project = arm_dir / "home" / "project"
        with (arm_dir / "stdout").open("ab") as out, (arm_dir / "stderr").open("ab") as err:
            completed = subprocess.run(
                [
                    "claude",
                    "-p",
                    turn.prompt,
                    "--setting-sources",
                    "project",
                    "--model",
                    probe.model,
                    *session,
                    "--allowedTools",
                    "Bash",
                    "Agent",
                    "--debug-file",
                    str(arm_dir / log),
                ],
                cwd=project,
                env=provider_env(project, _env(arm_dir, port, turn)),
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=err,
                timeout=_RUN_TIMEOUT_SECONDS,
                check=False,
            )
    except subprocess.TimeoutExpired:
        raise GateFailure(
            f"arm {arm.name}: claude did not exit within {_RUN_TIMEOUT_SECONDS} s; its stderr "
            "follows:",
            detail=file_lines(arm_dir / "stderr"),
        ) from None
    finally:
        fake.terminate()
        fake.wait()
    return completed.returncode


def _env(arm_dir: Path, port: str, turn: _Turn) -> dict[str, str]:
    env = {
        **{name: os.environ[name] for name in _KEPT_ENV if name in os.environ},
        "HOME": str(arm_dir / "home"),
        "ANTHROPIC_API_KEY": PLACEHOLDER_API_KEY,
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_CLAUDE_MDS": "1",
        "ENABLE_CLAUDEAI_MCP_SERVERS": "false",
    }
    if turn.auto_compact_window is not None:
        env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"] = str(turn.auto_compact_window)
    return env


def _hooks(log: Path, arm: str) -> tuple[ClaudeHookPayload, ...]:
    """The payloads in <log>, one per line; none when no hook ran to write it."""
    if not log.is_file():
        return ()
    try:
        values = json_values.load_stream(log.read_text(encoding="utf-8"))
    except (ValueError, OSError) as e:
        raise GateFailure(f"arm {arm}: {log} is not a stream of JSON payloads: {e}") from None
    return bodies.validated(ClaudeHookPayload, _elements(values, str(log)), arm)


def _elements(value: JsonValue, label: str) -> list[tuple[str, JsonValue]]:
    if not isinstance(value, list):
        raise GateFailure(f"{label} must be a list")
    return [(f"{label}[{i}]", element) for i, element in enumerate(value)]
