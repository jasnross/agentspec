"""Preflight: every check that can fail before a workspace exists or an operator acts.

A manual probe's capture costs a live session, so nothing that could be known before the
session may first surface at record time. The version guard and the imports run in
`experiments/probe`; this module runs the rest, in order:

    1. the manifest gates
    2. the required tools — the family's, git, and a `command` version source's
    3. `PROBE_DRY_RUN`, `PROBE_FIXTURE` and `PROBE_TIMEOUT_SECONDS`
    4. the source map, which the run writes into its workspace, and for a real run the
       clean-tree gate: the map must equal `HEAD`'s ids

The definition's own preflight function and any family-specific check run next, in the
family runner, still before a workspace exists.

`probe run --approval` runs a list of probes, whose fixture variants the approval names. It
takes each one's options from `entry_options`, which makes the checks of steps 2 to 4 that
apply to it.
"""

import os
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

from probe_harness.contract import CommandSource, Manifest, ManifestError, parse_manifest
from probe_harness.source import SourceMapError, clean_tree_refusal, source_map
from probe_harness.workspace import DEFAULT_TIMEOUT_SECONDS, require_tools

ASSERTION_VARIANT = "assertion"

DISAGREEING_FIXTURE = (
    "recording its run would commit a refuted record for a fixture built to disagree."
)


class PreflightError(Exception):
    """A preflight refusal: <lines> and <detail> go to stderr and the run exits with <code>."""

    def __init__(self, code: int, *lines: str, detail: tuple[str, ...] = ()) -> None:
        super().__init__("\n".join(lines))
        self.code = code
        self.lines = lines
        self.detail = detail


@dataclass(frozen=True)
class RunOptions:
    dry_run: bool
    variant: str
    timeout: int
    # The source map preflight computed, which the run writes into its workspace.
    source: Mapping[str, str]


def check_manifest(package: Path) -> Manifest:
    """Step 1: parse and validate the manifest, for `probe record` and `load_package`."""
    return _parse(package)


def run(
    package: Path, variants: tuple[str, ...], family_tools: tuple[str, ...]
) -> tuple[Manifest, RunOptions]:
    """Run the preflight sequence, raising `PreflightError` at the first refusal."""
    manifest = _parse(package)
    tools = [*family_tools, "git"]
    if isinstance(manifest.version_source, CommandSource):
        tools.append(manifest.version_source.argv[0])
    _require_tools(*dict.fromkeys(tools))
    dry_run, variant, timeout = _environment(variants)
    # Last, so a usage error in a `PROBE_*` variable is reported before any git work.
    return manifest, RunOptions(dry_run, variant, timeout, _checked_source(package, dry_run))


def entry_options(package: Path, variant: str, *, dry_run: bool) -> RunOptions:
    """The options of one entry of an approved list, raising `PreflightError` as `run` does.

    With <dry_run>, nothing is recorded. A variant other than `assertion` never is.
    """
    _require_tools("git")
    dry_run = dry_run or variant != ASSERTION_VARIANT
    timeout = timeout_from_environment()
    return RunOptions(dry_run, variant, timeout, _checked_source(package, dry_run))


def run_options(variants: tuple[str, ...], source: Mapping[str, str]) -> RunOptions:
    """The run's options from the `PROBE_*` variables, carrying <source>."""
    return RunOptions(*_environment(variants), source=source)


def dry_run_from_environment() -> bool:
    """Whether `PROBE_DRY_RUN` asks for a dry run; `PreflightError` (exit 2) if malformed."""
    return switch_from_environment("PROBE_DRY_RUN")


def switch_from_environment(name: str) -> bool:
    """Whether the variable <name> is `1`; `PreflightError` (exit 2) unless it is 0, 1 or unset."""
    value = os.environ.get(name, "")
    if value not in ("", "0", "1"):
        raise PreflightError(2, f"{name} must be 0 or 1 (got: {value})")
    return value == "1"


def timeout_from_environment() -> int:
    """`PROBE_TIMEOUT_SECONDS`, or its default; `PreflightError` (exit 2) if malformed."""
    # Empty is unset, as the shell's `${PROBE_TIMEOUT_SECONDS:-…}` read it.
    text = os.environ.get("PROBE_TIMEOUT_SECONDS", "")
    if not text:
        return DEFAULT_TIMEOUT_SECONDS
    if not (text.isascii() and text.isdecimal() and int(text) > 0):
        raise PreflightError(2, f"PROBE_TIMEOUT_SECONDS must be a positive integer (got: {text})")
    return int(text)


def _environment(variants: tuple[str, ...]) -> tuple[bool, str, int]:
    """`PROBE_DRY_RUN`, `PROBE_FIXTURE` and `PROBE_TIMEOUT_SECONDS`, checked; exit 2 if not."""
    dry_run = dry_run_from_environment()

    variant = os.environ.get("PROBE_FIXTURE") or ASSERTION_VARIANT
    if variant not in variants:
        raise PreflightError(
            2, f"PROBE_FIXTURE must be one of: {', '.join(variants)} (got: {variant})"
        )
    if variant != ASSERTION_VARIANT and not dry_run:
        # A fixture built to disagree would commit a false `refuted` if it recorded.
        raise PreflightError(
            2,
            f"the {variant} fixture is dry-run only; set PROBE_DRY_RUN=1",
            DISAGREEING_FIXTURE,
        )

    return dry_run, variant, timeout_from_environment()


def _checked_source(package: Path, dry_run: bool) -> dict[str, str]:
    """<package>'s source map, which must equal `HEAD`'s ids unless this is a dry run."""
    try:
        source = source_map(package)
        # A record names its code by blob id alone, so the ids must be committed ones.
        refusal = clean_tree_refusal(source, package) if not dry_run else None
    except SourceMapError as e:
        raise PreflightError(1, *e.lines) from None
    if refusal is not None:
        raise PreflightError(1, *refusal)
    return source


def _require_tools(*tools: str) -> None:
    try:
        require_tools(*tools)
    except SystemExit as e:
        raise PreflightError(int(e.code or 1)) from None


def _parse(package: Path) -> Manifest:
    try:
        return parse_manifest(package / "probe.json")
    except ManifestError as e:
        raise PreflightError(1, *e.lines) from None
