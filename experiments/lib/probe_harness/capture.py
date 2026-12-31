"""The capture: the lines a hook appends while a probe runs, and the fixtures that arrange one.

Each line of `capture/payloads.jsonl` is parsed on its own, against the definition's
`payload` model, into a `CaptureLine`: a payload, the hook's `{"unparsed": …}` fallback, or
an `Unrecognized` line. A poll can therefore report each unrecognized line as it lands, so a
payload shape the model does not expect surfaces while the run is still going, and a judge
refuses any before an expression reads the capture.
"""

import os
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from pydantic import ValidationError

from probe_harness import console, json_values
from probe_harness.gates import GateFailure
from probe_harness.json_values import JsonValue
from probe_harness.models.raw import ProviderModel, RawJson, field_path, sample_source
from probe_harness.workspace import template_file

# The directory under `fixtures/` holding the capture apparatus every variant shares.
CAPTURE_DIR = "capture"

STUBS_DIR = Path(__file__).resolve().parents[1] / "stubs"

# The stub MCP server, which a package's fixtures name as `{{FX_SERVER}}`.
FX_SERVER = STUBS_DIR / "fx_server.py"

# What a hook that must answer sources, which a fixture names as `{{HOOK_LIB}}`; see its header.
HOOK_LIB = STUBS_DIR / "cursor-answer-hook.sh"

# The one key of `dump-hook.sh`'s fallback line for a payload that was not JSON.
UNPARSED_KEY = "unparsed"


@dataclass(frozen=True)
class Unparsed:
    """`dump-hook.sh`'s fallback line, `{"unparsed": <raw>}`, for a payload that was not JSON."""

    raw: str


@dataclass(frozen=True)
class Unrecognized:
    """A capture line that is not JSON, or fails the definition's payload model."""

    # 1-based.
    line: int
    # The line's text when it is not JSON.
    raw: RawJson | str
    error: ValidationError | ValueError

    @property
    def problem(self) -> str:
        """`line <n>: <field path>: <message>`, as the poll and the judge report it."""
        if isinstance(self.error, ValidationError):
            first = self.error.errors()[0]
            where = field_path(first["loc"]) or "the payload"
            return f"line {self.line}: {where}: {first['msg']}"
        return f"line {self.line}: not JSON: {self.error}"


type CaptureLine[P] = P | Unparsed | Unrecognized


def parse_lines[P: ProviderModel](text: str, payload: type[P]) -> tuple[CaptureLine[P], ...]:
    """Each non-blank line of <text>, parsed on its own."""
    lines: list[CaptureLine[P]] = []
    for number, line in enumerate(text.split("\n"), start=1):
        if not line.strip():
            continue
        try:
            value = json_values.loads(line)
        except ValueError as e:
            lines.append(Unrecognized(number, line, e))
            continue
        if (
            isinstance(value, dict)
            and list(value) == [UNPARSED_KEY]
            and isinstance(raw := value[UNPARSED_KEY], str)
        ):
            lines.append(Unparsed(raw))
            continue
        try:
            lines.append(payload.model_validate(value))
        except ValidationError as e:
            lines.append(Unrecognized(number, RawJson(value), e))
    return tuple(lines)


def read_lines[P: ProviderModel](
    ws: Path, payload: type[P], *, lines: int | None = None
) -> tuple[CaptureLine[P], ...]:
    """The capture's lines, or its first <lines> lines, refusing a workspace with no capture."""
    capture = ws / "capture"
    if not capture.is_dir():
        raise GateFailure(f"{ws} is not a probe workspace (no capture/ directory)")
    payloads = capture / "payloads.jsonl"
    if not payloads.is_file() or payloads.stat().st_size == 0:
        raise GateFailure(
            f"no captured payloads at {payloads}",
            "the hook did not fire. Check that the provider was fully quit and reopened.",
        )
    text = payloads.read_text(encoding="utf-8")
    if lines is not None:
        text = "\n".join(text.split("\n")[:lines])
    return parse_lines(text, payload)


def lines_of_sample[P: ProviderModel](
    document: JsonValue, label: str, payload: type[P]
) -> tuple[CaptureLine[P], ...]:
    """A sample's list of capture lines, as `read_lines` would have read them."""
    if not isinstance(document, list):
        raise GateFailure(f"{label}: input must be a list of capture lines")
    parsed = parse_lines("\n".join(json_values.dumps_line(v) for v in document), payload)
    unrecognized = [line for line in parsed if isinstance(line, Unrecognized)]
    if unrecognized:
        raise GateFailure(f"{label}: {unrecognized[0].problem}")
    return parsed


def finished_text(data: bytes) -> str:
    """A capture's text up to its last newline; empty when that is not UTF-8.

    A line still being written has no newline yet, and may end inside a multi-byte character,
    so a caller polling a growing capture reads it on a later poll.
    """
    try:
        return data[: data.rfind(b"\n") + 1].decode("utf-8")
    except UnicodeDecodeError:
        return ""


def refuse_unrecognized(ws: Path, lines: Sequence[CaptureLine[Any]]) -> None:
    """Raise `GateFailure` naming every `Unrecognized` line of <ws>'s capture."""
    unrecognized = [line for line in lines if isinstance(line, Unrecognized)]
    if unrecognized:
        raise GateFailure(
            f"the capture holds {len(unrecognized)} line(s) the payload model does not recognize:",
            *(f"  {line.problem}" for line in unrecognized),
            f"see {ws / 'capture' / 'payloads.jsonl'}. No record written.",
        )


def line_document(line: CaptureLine[Any]) -> JsonValue:
    """A parsed line as the JSON value it was parsed from."""
    if isinstance(line, Unparsed):
        return {UNPARSED_KEY: line.raw}
    if isinstance(line, Unrecognized):
        return line.raw if isinstance(line.raw, str) else sample_source(line.raw)
    return sample_source(line)


def recognized[P](lines: Sequence[CaptureLine[P]]) -> list[P | Unparsed]:
    """<lines> without `Unrecognized` ones, which the judge has already refused."""
    return [line for line in lines if not isinstance(line, Unrecognized)]


def template_tree(fixtures: Path, dest: Path, **pairs: str) -> None:
    """Template every regular file under <fixtures> into the same place under <dest>."""
    for src in sorted(fixtures.rglob("*")):
        # Regular files only: a fixture tree is repo-controlled, so a symlink would be a
        # mistake rather than a feature.
        if src.is_symlink() or not src.is_file():
            continue
        dst = dest / src.relative_to(fixtures)
        template_file(src, dst, **pairs)

        # Templating writes a fresh file, so carry the executable bit across, or a fixture
        # the provider is meant to run becomes a hook that silently never fires.
        if os.access(src, os.X_OK):
            make_executable(dst)

        # A workspace path carrying a quote or backslash would yield config the provider
        # silently ignores. Fail here, where the cause is obvious.
        if src.suffix == ".json" and not _parses(dst):
            console.say(f"generated {dst} is not valid JSON — check the workspace path")
            raise SystemExit(1)


def capture_script(package: Path, capture: Path) -> Path:
    """The capture hook, `dump-hook.sh`, that <package>'s fixtures put into <capture>, made
    executable. Exits 1 when they hold none."""
    script = capture / "dump-hook.sh"
    if not script.is_file():
        console.say(f"{package.name} has no fixtures/{CAPTURE_DIR}/{script.name}")
        raise SystemExit(1)
    make_executable(script)
    return script


def make_executable(path: Path) -> None:
    """Add every execute bit the umask allows, as `chmod +x` does."""
    umask = os.umask(0)
    os.umask(umask)
    path.chmod(path.stat().st_mode | (0o111 & ~umask))


def _parses(path: Path) -> bool:
    try:
        json_values.loads(path.read_text(encoding="utf-8"))
    except ValueError:
        return False
    return True
