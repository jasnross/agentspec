"""Shared fixtures for the probe harness suite.

Every test that runs the harness runs the real `experiments/probe` script as a subprocess,
so it exercises the version guard, the imports, and the exit codes an operator sees. Trees
a test builds live under its own temporary directory: a record the recorder writes is
byte-for-byte indistinguishable from a real measurement, so no test may write into a
tracked `results/` directory.
"""

import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import textwrap
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from probe_harness.contract import Depth
from probe_harness.workspace import GUEST_HOME, workspace_root

EXPERIMENTS_DIR = Path(__file__).resolve().parents[2]

# The environment pytest started with, captured before any fixture redirects the workspace
# root, for the test that checks where real workspaces land.
REAL_ENVIRONMENT = dict(os.environ)


# A v1 record: exactly these seven keys. No more, no fewer.
RECORD_KEYS = ["assertion", "date", "depth", "provider", "schema_version", "status", "tool_version"]

# A v2 record: the seven, plus the source map that judged it, plus `arranged` when the code
# that arranged its workspace differed, plus `vm_driver` when it ran in a VM.
RECORD_V2_KEYS = sorted([*RECORD_KEYS, "source"])
RECORD_V2_OPTIONAL_KEYS = ["arranged", "vm_driver"]

BLOB_ID = re.compile(r"[0-9a-f]{40}([0-9a-f]{24})?")


# Six fields removed during planning. A schema is only as narrow as what rejects additions,
# so each is asserted absent rather than merely unused.
RECORD_FORBIDDEN_KEYS = ["probe", "kind", "driver", "capture", "finding", "blocked_reason"]


# A synthetic package's `probe.py`: its Act prints and exits with the chosen code, so its
# Judge is never reached; the agreement check still needs an assertion before Act. Filled
# by `str.format` with `name` and `code`.
STUB_PROBE_PY = textwrap.dedent("""\
    import json
    import sys
    from pathlib import Path
    from probe_harness.families.base import CustomProbe

    def _act(ws: Path) -> None:
        print("ran {name}")
        sys.exit({code})

    PROBE = CustomProbe(required_tools=(), arrange=lambda ws, variant: None, act=_act,
                        judge=lambda ws: json.loads((ws / "view.json").read_text()),
                        assertion=lambda value: value)
""")


# The manual-driver counterpart: a custom probe cannot run under a manifest that needs a
# capture, so a "manual" stub is a manual probe that prints and exits from its own preflight
# step, before any workspace or wait.
STUB_MANUAL_PROBE_PY = textwrap.dedent("""\
    import sys
    from probe_harness.families.base import ProbeFunctions
    from probe_harness.families.manual import ManualProbe
    from probe_harness.models.raw import ProviderModel

    class _Line(ProviderModel):
        pass

    def _preflight() -> None:
        print("ran {name}")
        sys.exit({code})

    PROBE = ManualProbe(instructions="", payload=_Line, wait_for=lambda lines: True,
                        assertion=lambda lines: len(lines),
                        functions=ProbeFunctions(preflight=_preflight))
""")


@dataclass(frozen=True)
class Result:
    returncode: int
    stdout: str
    stderr: str

    @property
    def output(self) -> str:
        """stdout then stderr, for assertions that do not care which stream a line used."""
        return self.stdout + self.stderr


type Cli = Callable[..., Result]


@pytest.fixture(autouse=True)
def _isolated_tmpdir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Workspaces and temporary files a test creates land under its own temporary directory."""
    tmpdir = tmp_path / "tmpdir"
    tmpdir.mkdir()
    monkeypatch.setenv("TMPDIR", str(tmpdir))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    # pytest runs under `uv run --locked`, so the harness environment is already synced and
    # the launcher may skip straight to the harness; the launcher's own tests unset this.
    monkeypatch.setenv("_AGENTSPEC_PROBE_SYNCED", "1")
    for name in (
        "PROBE_DRY_RUN",
        "PROBE_FIXTURE",
        "PROBE_TIMEOUT_SECONDS",
        "PROBE_AUTHORIZE_DRIVERS",
        "PROBE_EXPERIMENTS_DIR",
        "PROBE_GROK_VM",
        "PROBE_KEEP_VM",
    ):
        monkeypatch.delenv(name, raising=False)
    return tmpdir


def workspaces(name: str) -> list[Path]:
    """Every workspace the harness made for package <name>, in name order."""
    package_dir = workspace_root() / name
    return sorted(package_dir.iterdir()) if package_dir.is_dir() else []


@pytest.fixture
def experiments_dir() -> Path:
    return EXPERIMENTS_DIR


@pytest.fixture
def cli() -> Cli:
    """Run `experiments/probe <args…>`, returning its exit code and both streams."""

    def run(
        *args: str | os.PathLike[str],
        env: Mapping[str, str] | None = None,
        cwd: Path | None = None,
        input: str | None = None,
        timeout: float = 120,
    ) -> Result:
        completed = subprocess.run(
            [str(EXPERIMENTS_DIR / "probe"), *map(str, args)],
            env={**os.environ, **(env or {})},
            cwd=cwd,
            input=input,
            stdin=None if input is not None else subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=timeout,
            check=False,
        )
        return Result(completed.returncode, completed.stdout, completed.stderr)

    return run


@pytest.fixture
def tree(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """An empty experiments tree that `probe` reads through `PROBE_EXPERIMENTS_DIR`."""
    root = tmp_path / "experiments"
    root.mkdir()
    monkeypatch.setenv("PROBE_EXPERIMENTS_DIR", str(root))
    return root


@pytest.fixture
def put_package(tree: Path) -> Callable[..., Path]:
    """A package declaring <driver>, whose stub `probe.py` prints and exits with <code>.

    It has an `assertion` fixture tree, and a manual one a capture hook, so the definition
    checks a run applies pass.
    """

    def put(name: str, driver: str, code: int = 0) -> Path:
        package = tree / name
        package.mkdir(parents=True, exist_ok=True)
        manifest = {
            "schema_version": 2,
            "provider": "opencode",
            "driver": driver,
            "depth": None,
            "question": "q",
            "version_source": {"kind": "vm" if driver == "vm" else "none"},
            "assertion": {"expected": 1},
        }
        (package / "probe.json").write_text(json.dumps(manifest, indent=2) + "\n")
        stub = STUB_MANUAL_PROBE_PY if driver == "manual" else STUB_PROBE_PY
        (package / "probe.py").write_text(stub.format(name=name, code=code))
        (package / "fixtures" / "assertion").mkdir(parents=True, exist_ok=True)
        if driver == "manual":
            capture = package / "fixtures" / "capture"
            capture.mkdir(exist_ok=True)
            (capture / "dump-hook.sh").write_text("#!/bin/sh\n", encoding="utf-8")
        return package

    return put


def record_problems(path: Path) -> list[str]:
    """Every way the record at <path> breaks the record contract; empty when it holds."""
    try:
        record = json.loads(path.read_text(encoding="utf-8"))
    except ValueError:
        return [f"not valid JSON: {path}"]
    if not isinstance(record, dict):
        return [f"key set mismatch in {path}: not an object"]

    v2 = record.get("schema_version") == 2
    keys = sorted(record)
    if v2:
        keys = [key for key in keys if key not in RECORD_V2_OPTIONAL_KEYS]
    want = RECORD_V2_KEYS if v2 else RECORD_KEYS
    if keys != want:
        return [f"key set mismatch in {path}\n  want: {want}\n  got:  {sorted(record)}"]
    if any(key in record for key in RECORD_FORBIDDEN_KEYS):
        return [f"forbidden key present in {path}: {sorted(record)}"]
    if record["status"] not in ("confirmed", "refuted", "inconclusive"):
        return [f"status not one of confirmed/refuted/inconclusive in {path}"]
    # The recorder gates this at the manifest, but a record is a file on disk and this check
    # is what makes hand-editing one a detected defect.
    depth = record["depth"]
    if depth is not None and not (isinstance(depth, str) and depth in {d.value for d in Depth}):
        return [f"depth not one of resolved-config/outbound-request/null in {path}"]
    assertion = record["assertion"]
    if v2:
        for key in ("source", *(k for k in RECORD_V2_OPTIONAL_KEYS if k in record)):
            source = record[key]
            if not (
                isinstance(source, dict)
                and all(isinstance(b, str) and BLOB_ID.fullmatch(b) for b in source.values())
            ):
                return [f"{key} is not a map from path to blob id in {path}"]
        if not (
            isinstance(assertion, dict)
            and sorted(set(assertion) - {"options"}) == ["expected", "observed"]
        ):
            return [f"assertion is not expected/observed/(options) in {path}"]
    elif not (
        isinstance(assertion, dict)
        and "expected" in assertion
        and "observed" in assertion
        and ("projection" in assertion or "options" in assertion)
    ):
        return [f"assertion missing expected/observed/(projection|options) in {path}"]
    date = record["date"]
    if not (isinstance(date, str) and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", date)):
        return [f"date is not YYYY-MM-DD in {path}"]
    return []


@pytest.fixture
def record_wellformed() -> Callable[[Path], None]:
    """Assert one record file satisfies the record contract."""

    def check(path: Path) -> None:
        problems = record_problems(path)
        assert not problems, "\n".join(problems)

    return check


MARKER = "AGENTSPEC-PROBE-MARKER-TEST"


def claude_request(**fields: Any) -> dict[str, Any]:
    """A Claude request body carrying every field the request model requires, overridden by
    <fields>.

    `output_config` holds no `effort` unless given one: a request without an effort sits
    outside gate 3's control set, as Claude's title-generation sidecar does.
    """
    return {"model": "pinned-model", "system": "", "messages": [], "output_config": {}, **fields}


def deferred_request(
    *tools: str, marker: str = MARKER, model: str = "pinned-model"
) -> dict[str, Any]:
    """A subagent request under tool search.

    `ToolSearch` in `tools[]`, and each MCP tool named on its own line in the
    deferred-tools text block.
    """
    text = "\n".join(["The following deferred tools are now available via ToolSearch:", *tools])
    return claude_request(
        model=model,
        system=marker,
        tools=[{"name": "Read"}, {"name": "ToolSearch"}],
        messages=[{"role": "user", "content": [{"type": "text", "text": text}]}],
    )


def direct_request(*tools: str, marker: str = MARKER) -> dict[str, Any]:
    """The same subagent with tool search off: every MCP tool sits in `tools[]`."""
    return claude_request(system=marker, tools=[{"name": "Read"}, *({"name": t} for t in tools)])


def compact(value: Any) -> str:
    """<value> as one line of compact JSON, as a provider writes a sink body."""
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def make_capture_workspace(ws: Path, payloads: str | None = None) -> Path:
    (ws / "capture").mkdir(parents=True)
    if payloads is not None:
        (ws / "capture" / "payloads.jsonl").write_text(payloads, encoding="utf-8")
    return ws


CURSOR_PACKAGE_NAME = "cursor-subagent-effort"


@pytest.fixture
def cursor_package(tmp_path: Path, experiments_dir: Path) -> Path:
    """A copy of the Cursor package with no `results/`, inside the test's own tree."""
    copy = tmp_path / "experiments" / CURSOR_PACKAGE_NAME
    shutil.copytree(experiments_dir / CURSOR_PACKAGE_NAME, copy, symlinks=True)
    shutil.rmtree(copy / "results", ignore_errors=True)
    return copy


OPENCODE_DEBUG_STUB = textwrap.dedent("""\
    #!/usr/bin/env bash
    if [ "$1" = "--version" ]; then echo "9.9.9"; exit 0; fi
    if [ -n "${STUB_HOME_FILE:-}" ]; then printf '%s' "$HOME" > "$STUB_HOME_FILE"; fi
    if [ -n "${STUB_CALL_FILE:-}" ]; then
        if [ -p /dev/stdout ]; then kind=pipe; else kind=file; fi
        printf '%s\\n%s\\n' "$PWD" "$kind" > "$STUB_CALL_FILE"
    fi
    if [ -n "${STUB_ENV_FILE:-}" ]; then env > "$STUB_ENV_FILE"; fi
    echo "stub stderr" >&2
    if [ -n "${STUB_ORACLE:-}" ]; then cat "$STUB_ORACLE"; fi
    exit "${STUB_EXIT:-0}"
""")


AGENT_VIEW = {
    "name": "probe",
    "model": {"providerID": "anthropic", "modelID": "claude-sonnet-4-5"},
    "variant": "high",
}


@pytest.fixture
def opencode_debug_stub(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """`OPENCODE_DEBUG_STUB`, installed as `opencode` first on `PATH`.

    The stub answers `--version`, and for `debug …` prints the file named by `STUB_ORACLE`
    (nothing when unset) and exits `STUB_EXIT`. Side files let a test see how it was run:
    `STUB_HOME_FILE` receives its `$HOME`, `STUB_CALL_FILE` its working directory and whether
    its stdout was a pipe, and `STUB_ENV_FILE` its whole environment.
    """
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    stub = bin_dir / "opencode"
    stub.write_text(OPENCODE_DEBUG_STUB, encoding="utf-8")
    stub.chmod(0o755)
    monkeypatch.setenv("PATH", f"{bin_dir}{os.pathsep}{os.environ['PATH']}")
    return bin_dir


def copy_package(experiments_dir: Path, tree: Path, name: str) -> Path:
    package = tree / name
    shutil.copytree(experiments_dir / name, package, symlinks=True)
    shutil.rmtree(package / "results", ignore_errors=True)
    return package


def oracle_file(tmp_path: Path, content: str) -> str:
    path = tmp_path / "oracle.json"
    path.write_text(content, encoding="utf-8")
    return str(path)


def unattended_manifest(**overrides: Any) -> dict[str, Any]:
    manifest: dict[str, Any] = {
        "schema_version": 2,
        "provider": "opencode",
        "driver": "unattended",
        "depth": None,
        "question": "q",
        "version_source": {"kind": "none"},
        "assertion": {"expected": 1},
    }
    manifest.update(overrides)
    return manifest


STUBS = EXPERIMENTS_DIR / "lib" / "stubs"


# A VM probe whose one chat is asked for a code word. Filled by `put_vm_package`.
VM_PROBE_PY = """\
from probe_harness.cursor_app.driver import Limits
from probe_harness.cursor_app.session import Session
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.models.cursor_session import AppRun
from probe_harness.models.raw import ProviderModel


class Line(ProviderModel):
    hook_event_name: str


def _steps(session: Session[Line]) -> None:
    session.chat("word", "agents", "Say the code word.").reply(("KESTREL-41",))


def _wait_for(run: AppRun[Line]) -> bool:
    return any(isinstance(line, Line) and line.hook_event_name == "stop" for line in run.lines)


PROBE = CursorAppProbe(
    steps=_steps,
    payload=Line,
    wait_for=_wait_for,
    assertion=lambda run: run.said("word", "KESTREL-41"),
    models=@models@,
    limits=@limits@,
    variants=@variants@,
    @fields@
)
"""

VM_CHAT = {
    "kind": "chat",
    "name": "word",
    "id": "e8ed806a-de39-413c-b479-b4d88fca5c50",
    "window": "agents",
    "model": "Grok 4.7 High",
    "blocked": False,
}
VM_SIGHTING = {"kind": "sighting", "at": "word", "text": "KESTREL-41", "said": True}


def put_vm_package(
    tree: Path,
    *,
    driver: str = "vm",
    version_source: str = "vm",
    models: str = '(("Grok 4.7 High",),)',
    limits: str = "Limits(chats=1, messages=1)",
    variants: str = '("assertion",)',
    name: str = "vm-pkg",
    fields: str = "",
) -> Path:
    """A package <name> defining `VM_PROBE_PY`, whose fixtures use every placeholder. <fields>
    is the source of more arguments for its definition."""
    package = tree / name
    capture = package / "fixtures" / "capture"
    capture.mkdir(parents=True)
    (capture / "dump-hook.sh").write_text(
        "#!/bin/sh\n# {{CAPTURE}} {{JQ}} {{PYTHON}} {{FX_SERVER}}\n"
        '. "{{HOOK_LIB}}" >> "{{PAYLOADS}}"\n',
        encoding="utf-8",
    )
    hooks = package / "fixtures" / "assertion" / ".cursor" / "hooks.json"
    hooks.parent.mkdir(parents=True)
    # Each word of the capture that a sample keeps is in this file.
    hooks.write_text(
        '{"hooks": {"stop": [{"command": "{{CAPTURE_SCRIPT}}"}]}, "hook_event_name": "",'
        ' "args": ["{{PYTHON}}", "{{FX_SERVER}}", "{{CAPTURE}}"]}\n',
        encoding="utf-8",
    )
    manifest = {
        "schema_version": 2,
        "provider": "cursor",
        "driver": driver,
        "depth": None,
        "question": "q",
        "version_source": {"kind": version_source},
        "assertion": {"expected": True},
    }
    (package / "probe.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    definition = VM_PROBE_PY
    values = {"models": models, "limits": limits, "variants": variants, "fields": fields}
    for key, value in values.items():
        definition = definition.replace(f"@{key}@", value)
    (package / "probe.py").write_text(definition, encoding="utf-8")
    return package


def finish_vm_run(
    ws: Path,
    lines: Sequence[Mapping[str, Any]] = ({"hook_event_name": "stop"},),
    observations: Sequence[Mapping[str, Any]] = (VM_CHAT, VM_SIGHTING),
) -> None:
    """Give the arranged workspace <ws> what a run that passed leaves there."""
    (ws / "capture" / "payloads.jsonl").write_text(
        "".join(f"{compact(line)}\n" for line in lines), encoding="utf-8"
    )
    (ws / "session.jsonl").write_text(
        "".join(f"{compact(seen)}\n" for seen in observations), encoding="utf-8"
    )
    (ws / "tool_version").write_text("3.36.19\n", encoding="utf-8")
    (ws / "vm_driver.json").write_text(compact({"grok-vm.sh": "2" * 40}), encoding="utf-8")
    (ws / "unfinished").unlink()


@dataclass(frozen=True)
class GitRepo:
    """A git repository a test owns, with a local identity and no global configuration."""

    root: Path

    def git(self, *args: str) -> str:
        completed = subprocess.run(
            ["git", *args],
            cwd=self.root,
            capture_output=True,
            text=True,
            check=True,
        )
        return completed.stdout

    def commit(self, *paths: Path) -> str:
        """Stage <paths> (every change when none are given), commit, and return `HEAD`."""
        self.git("add", "--", *(map(str, paths) if paths else ["."]))
        self.git("commit", "--quiet", "--no-verify", "--allow-empty", "-m", "commit")
        return self.git("rev-parse", "HEAD").strip()


@pytest.fixture
def git_repo(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> GitRepo:
    """A fresh repository at `<tmp>/repo`, isolated from the operator's git configuration."""
    # Neither the operator's global configuration (signing, hooks, templates) nor the
    # system one reaches the test's repository.
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", os.devnull)
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    root = tmp_path / "repo"
    root.mkdir()
    repo = GitRepo(root)
    repo.git("init", "--quiet", "--initial-branch=main")
    repo.git("config", "user.name", "Probe Test")
    repo.git("config", "user.email", "probe-test@example.invalid")
    return repo


def fake_harness(experiments: Path) -> Path:
    """A stand-in for the harness's covered files under <experiments>, for `HARNESS_ROOT`."""
    for relative in (
        "lib/probe_harness/__init__.py",
        "lib/probe_harness/cli.py",
        "lib/stubs/stub.py",
        "probe",
        "pyproject.toml",
        "uv.lock",
    ):
        path = experiments / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"# {relative}\n", encoding="utf-8")
    return experiments


@dataclass(frozen=True)
class GrokVm:
    """The stand-in for the VM's driver; `fake_grok_vm.py` documents what it can be told."""

    home: Path
    script: Path

    def configure(self, **config: Any) -> None:
        """Replace what the stand-in was told."""
        # Renamed into place, since a command under way may be reading it.
        unfinished = self.home / "config.next"
        unfinished.write_text(json.dumps(config), encoding="utf-8")
        unfinished.replace(self.home / "config.json")

    def commands(self, *start: str) -> list[list[str]]:
        """Every command the stand-in got that begins with <start>, oldest first."""
        log = self.home / "log.jsonl"
        logged = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        return [args for args in map(json.loads, logged) if args[: len(start)] == list(start)]

    def on_host(self, guest_path: str) -> Path:
        """Where the stand-in keeps what is at <guest_path> in the VM."""
        return self.home / "guest" / Path(guest_path).relative_to(GUEST_HOME)


@pytest.fixture
def grok_vm(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> GrokVm:
    """A stand-in for `grok-vm.sh`, which `PROBE_GROK_VM` names."""
    home = tmp_path / "grok-vm"
    (home / "guest").mkdir(parents=True)
    driver = tmp_path / "driver"
    (driver / "_common").mkdir(parents=True)
    (driver / "_common" / "app.sh").write_text("# part of the driver\n", encoding="utf-8")
    script = driver / "grok-vm.sh"
    fake = Path(__file__).with_name("fake_grok_vm.py")
    command = shlex.join([sys.executable, str(fake), str(home)])
    script.write_text(f'#!/bin/sh\nexec {command} "$@"\n', encoding="utf-8")
    script.chmod(0o755)
    monkeypatch.setenv("PROBE_GROK_VM", str(script))
    return GrokVm(home, script)
