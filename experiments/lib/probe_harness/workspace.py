"""Shared Arrange helpers: workspaces, tools, templating, capture polling, and prompting."""

import os
import re
import shutil
import sys
import time
from collections.abc import Callable, Mapping, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import TextIO

from probe_harness import console, json_values
from probe_harness.contract import HarnessModel, NonEmpty, Option

# How long a human-driven probe waits for its capture, in seconds. It is generous because
# its job is diagnostic: an expiry means the hook never fired, which is worth an hour of an
# operator's patience to tell apart from a slow session. A VM run waits as long for its turn
# behind another run. `PROBE_TIMEOUT_SECONDS` overrides it.
DEFAULT_TIMEOUT_SECONDS = 3600

POLL_INTERVAL_SECONDS = 2

PROGRESS_INTERVAL_SECONDS = 10

PORT_POLL_SECONDS = 0.1
PORT_POLLS = 50

# Where a committed sample spells the operator's home directory and the workspace root,
# wherever they are on the machine that took the capture.
SAMPLE_HOME = "/home/probe"
SAMPLE_WORKSPACE_ROOT = f"{SAMPLE_HOME}/.local/state/agentspec/probe-workspaces"

# The home folder in the VM, and the folder there that holds each run's files.
GUEST_HOME = "/Users/admin"
GUEST_WORKSPACE_ROOT = f"{GUEST_HOME}/agentspec-probes"

_TEMPLATE_KEY = re.compile(r"[A-Za-z0-9_]+")
_PLACEHOLDER = re.compile(r"\{\{[^}]*\}\}")


def state_dir(environ: Mapping[str, str] = os.environ) -> Path:
    """The directory the harness keeps its state in: `$XDG_STATE_HOME/agentspec`, or
    `~/.local/state/agentspec` when that is unset or relative."""
    state = environ.get("XDG_STATE_HOME", "")
    if state and Path(state).is_absolute():
        base = Path(state)
    else:
        home = Path(environ["HOME"]) if environ.get("HOME") else Path.home()
        base = home / ".local" / "state"
    return base / "agentspec"


def workspace_root(environ: Mapping[str, str] = os.environ) -> Path:
    """The directory every run's workspace lives under, `probe-workspaces` in `state_dir`.

    It sits outside every repository on purpose: a provider opened on a
    workspace inside one would load the repository's instructions, and could search the
    repository for a marker.
    """
    return state_dir(environ) / "probe-workspaces"


class WorkspaceRun(HarnessModel):
    """`<ws>/run.json`: the package and fixture variant a workspace was arranged for.

    `probe record` reads it to refuse recording one package's workspace as another's, or a
    variant other than `assertion`, which `probe run` never records either.
    """

    package: NonEmpty
    variant: NonEmpty


def read_workspace_run(ws: Path) -> WorkspaceRun | None:
    """`<ws>/run.json`, or `None` when the workspace has none or it is invalid."""
    try:
        return WorkspaceRun.model_validate(
            json_values.loads((ws / "run.json").read_text(encoding="utf-8"))
        )
    except ValueError, OSError:
        # `ValidationError` is a `ValueError`.
        return None


def create_workspace(name: str, variant: str) -> Path:
    """A new workspace for one run of <name>'s <variant>, carrying a `capture/` directory.

    Named for the run's UTC start time and variant, and recording both in `run.json`. The
    harness never deletes it.
    """
    package_dir = workspace_root() / name
    package_dir.mkdir(parents=True, exist_ok=True)
    stem = f"{datetime.now(UTC).strftime('%Y-%m-%dT%H%M%S')}-{variant}"
    ws = package_dir / stem
    suffix = 1
    while True:
        try:
            ws.mkdir()
            break
        except FileExistsError:
            suffix += 1
            ws = package_dir / f"{stem}-{suffix}"
    (ws / "capture").mkdir()
    run = WorkspaceRun(package=name, variant=variant)
    (ws / "run.json").write_text(json_values.dumps(run.model_dump(mode="json")) + "\n")
    return ws


def require_tools(*tools: str) -> None:
    """Exit 1 naming every missing tool, so a contributor gets one clear error."""
    missing = [tool for tool in tools if shutil.which(tool) is None]
    if missing:
        console.say(f"missing required tool(s): {' '.join(missing)}")
        raise SystemExit(1)


def template_file(src: Path, dst: Path, **pairs: str) -> None:
    """Copy <src> to <dst>, substituting `{{KEY}}` placeholders from <pairs>.

    This removes the hand-edited absolute path from a probe's setup: an operator asked to
    substitute a placeholder path by hand eventually forgets, and the result is a hook
    that silently never fires. A leftover placeholder is exactly that failure, so it is
    refused rather than written. Trailing newlines collapse to one.
    """
    if not src.is_file():
        console.say(f"template source not found: {src}")
        raise SystemExit(1)

    content = src.read_text(encoding="utf-8").rstrip("\n")
    for key, value in pairs.items():
        # The key becomes part of a pattern, so a metacharacter in it would match far
        # more than intended, and an empty key would substitute every `{{}}`.
        if not _TEMPLATE_KEY.fullmatch(key):
            console.say(f"invalid template key {key or '<empty>'} (want [A-Za-z0-9_]+)")
            raise SystemExit(1)
        content = content.replace("{{" + key + "}}", value)

    if "{{" in content:
        tokens = "".join(f"{t} " for t in sorted(set(_PLACEHOLDER.findall(content))))
        console.say(f"unsubstituted placeholder left in {dst}: {tokens}")
        raise SystemExit(1)

    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_text(content + "\n", encoding="utf-8")


def wait_for_capture(ws: Path, matches: Callable[[], bool], timeout: int) -> bool:
    """Poll until <matches> holds for `<ws>`'s capture.

    Returns whether it held before the timeout, recording nothing either way.
    """
    waited = 0
    last_progress = 0
    while waited < timeout:
        if matches():
            return True
        time.sleep(POLL_INTERVAL_SECONDS)
        waited += POLL_INTERVAL_SECONDS
        if waited - last_progress >= PROGRESS_INTERVAL_SECONDS:
            console.say(f"waiting for capture ({waited}s elapsed, timeout {timeout}s)")
            last_progress = waited
    # One final check past the deadline: a capture that landed during the last sleep is a
    # match, not a timeout.
    return matches()


def wait_for_port(port_file: Path) -> str:
    """The port a stub server printed on the first line of <port_file>, its redirected stdout.

    Polls `PORT_POLLS` times, `PORT_POLL_SECONDS` apart; empty when none was printed by then.
    """
    for _ in range(PORT_POLLS):
        lines = port_file.read_text(encoding="utf-8").splitlines()
        if lines and lines[0]:
            return lines[0]
        time.sleep(PORT_POLL_SECONDS)
    return ""


def prompt_selection(options: Sequence[Option], question: str) -> str:
    """Present a pre-declared option set and return the selected id.

    Without the tty guard, a human-judged probe swept up by a batch run would block
    forever on a read that can never be answered.
    """
    if not sys.stdin.isatty():
        console.say("this probe requires a human selection, but stdin is not a terminal.")
        if question:
            console.say(question)
        sys.stderr.write(_render_options(options))
        console.say("run this probe directly from an interactive terminal.")
        raise SystemExit(2)
    return read_selection(options, question, sys.stdin)


def read_selection(options: Sequence[Option], question: str, stream: TextIO) -> str:
    """The prompt loop, re-prompting on an unrecognized id. End of input exits 2."""
    ids = {option.id for option in options}
    while True:
        sys.stderr.write("\n")
        if question:
            sys.stderr.write(f"{question}\n\n")
        sys.stderr.write(_render_options(options))
        sys.stderr.write("\nSelection (id): ")
        sys.stderr.flush()
        line = stream.readline()
        if not line:
            raise SystemExit(2)
        answer = line.rstrip("\n").strip(" \t")
        if answer in ids:
            return answer
        console.say(f'"{answer}" is not one of the option ids.')


def _render_options(options: Sequence[Option]) -> str:
    return "".join(f"  {option.id}  —  {option.text}\n" for option in options)
