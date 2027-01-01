"""The Cursor packages' capture hooks, `fixtures/capture/dump-hook.sh`.

Each hook is templated into a workspace the way the runner templates it, then driven with
hand-written payloads. `cursor-hook-tool-names`, `cursor-hook-mcp-calls`,
`cursor-subagent-type-names` and `cursor-plugin-hook-sources` have hooks of their own, which wrap
each payload in the case their first argument names and take a lock before they append. The second
also blocks one call. `cursor-subagent-identity` has its own hook too, which takes the same lock
and appends the payload as it is.
"""

import json
import shutil
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest
from probe_harness.json_values import load_stream
from probe_harness.workspace import template_file

from tests.conftest import EXPERIMENTS_DIR

LOCKING_HOOK_PACKAGE = EXPERIMENTS_DIR / "cursor-subagent-identity"
MCP_HOOK_PACKAGE = EXPERIMENTS_DIR / "cursor-hook-mcp-calls"

DENY = {"permission": "deny", "user_message": "The probe blocked this call."}


@pytest.fixture(
    params=[
        "cursor-hook-tool-names",
        "cursor-hook-mcp-calls",
        "cursor-subagent-type-names",
        "cursor-plugin-hook-sources",
    ]
)
def case_hook_package(request: pytest.FixtureRequest) -> Path:
    """Each package whose hook wraps its payload in a case."""
    return EXPERIMENTS_DIR / str(request.param)


def install_hook(package: Path, ws: Path, *, jq: str, payloads: Path) -> Path:
    """Template the capture hook into <ws> the way the runner does, and make it executable."""
    (ws / "capture").mkdir(parents=True)
    hook = ws / "capture" / "dump-hook.sh"
    template_file(
        package / "fixtures" / "capture" / "dump-hook.sh", hook, JQ=jq, PAYLOADS=str(payloads)
    )
    hook.chmod(hook.stat().st_mode | 0o111)
    return hook


def run_hook(hook: Path, payload: str, *args: str) -> subprocess.CompletedProcess[str]:
    """Pipe <payload> into <hook> <args>, with stderr merged into stdout as bats' `run` does."""
    return subprocess.run(
        [str(hook), *args],
        input=payload,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        timeout=30,
        check=False,
    )


def system_jq() -> str:
    jq = shutil.which("jq")
    assert jq is not None
    return jq


def line_count(path: Path) -> int:
    return path.read_text(encoding="utf-8").count("\n")


def lock_of(payloads: Path) -> Path:
    """The directory a locking hook holds while it appends to <payloads>."""
    return payloads.with_name(f"{payloads.name}.lock")


def test_the_capture_hook_appends_one_json_line_and_echoes(
    tmp_path: Path, cursor_package: Path
) -> None:
    ws = tmp_path / "hookws"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(cursor_package, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, '{"hook_event_name":"subagentStart"}')
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    values = load_stream(payloads.read_text(encoding="utf-8"))
    assert values == [{"hook_event_name": "subagentStart"}]
    # One line, one JSON value: the harness parses the capture one line at a time.
    assert line_count(payloads) == 1


def test_the_capture_hook_still_echoes_and_exits_0_when_jq_is_missing(
    tmp_path: Path, cursor_package: Path
) -> None:
    # Its contract inside a live editor is absolute. A failure here must be invisible to
    # Cursor and caught downstream by the recorder refusing an empty capture — never a
    # nonzero exit that breaks the session.
    ws = tmp_path / "hookws-nojq"
    hook = install_hook(
        cursor_package, ws, jq="/nonexistent/jq", payloads=ws / "capture" / "payloads.jsonl"
    )

    result = run_hook(hook, '{"a":1}')
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]


def test_the_capture_hook_echoes_and_writes_nothing_on_an_empty_payload(
    tmp_path: Path, cursor_package: Path
) -> None:
    # An empty read must not append a blank line: that would pass the judge's non-empty
    # check while carrying no payload.
    ws = tmp_path / "hookws-empty"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(cursor_package, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, "")
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert not (payloads.is_file() and payloads.stat().st_size > 0)


def test_an_unparsable_payload_is_still_appended_as_one_line(
    tmp_path: Path, cursor_package: Path
) -> None:
    # payloads.jsonl is one JSON value per line, which the harness parses line by line. A
    # pretty-printed fallback would land as lines that are not JSON, each one refused as
    # unrecognized.
    ws = tmp_path / "hookws-unparsable"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(cursor_package, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, "not json at all")
    assert result.returncode == 0

    assert line_count(payloads) == 1
    (value,) = load_stream(payloads.read_text(encoding="utf-8"))
    assert isinstance(value, dict)
    assert isinstance(value["unparsed"], str)


def test_a_scalar_payload_is_wrapped_rather_than_appended_verbatim(
    tmp_path: Path, cursor_package: Path
) -> None:
    # Every line of payloads.jsonl must be an object. A bare scalar would be valid JSON and
    # land verbatim, and the payload model would reject it, so the judge would refuse a
    # capture that otherwise arrived.
    ws = tmp_path / "hookws-scalar"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(cursor_package, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, '"just a string"')
    assert result.returncode == 0

    assert line_count(payloads) == 1
    values = load_stream(payloads.read_text(encoding="utf-8"))
    assert len(values) == 1
    assert isinstance(values[0], dict)
    # A field read by name finds no value it was not given.
    assert not any(isinstance(v, dict) and v.get("hook_event_name") == "nope" for v in values)


def test_the_capture_hook_echoes_when_its_payloads_path_is_unwritable(
    tmp_path: Path, cursor_package: Path
) -> None:
    ws = tmp_path / "hookws-unwritable"
    hook = install_hook(
        cursor_package, ws, jq=system_jq(), payloads=ws / "no" / "such" / "dir" / "payloads.jsonl"
    )

    result = run_hook(hook, '{"a":1}')
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]


def test_the_case_hook_wraps_the_payload_in_its_case(
    tmp_path: Path, case_hook_package: Path
) -> None:
    ws = tmp_path / "casews"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(case_hook_package, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, '{"tool_name":"Read"}', "read")
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [
        {"case": "read", "payload": {"tool_name": "Read"}}
    ]
    assert line_count(payloads) == 1
    # A lock left behind would delay every later hook of the session.
    assert [p.name for p in payloads.parent.iterdir() if p.is_dir()] == []


def test_the_case_hook_writes_a_non_object_payload_as_unparsed(
    tmp_path: Path, case_hook_package: Path
) -> None:
    ws = tmp_path / "casews-unparsed"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(case_hook_package, ws, jq=system_jq(), payloads=payloads)

    for payload in ("not json at all", "[1]"):
        result = run_hook(hook, payload, "any")
        assert result.returncode == 0
        assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [
        {"unparsed": "not json at all"},
        {"unparsed": "[1]"},
    ]


def test_concurrent_case_hooks_never_interleave_their_lines(
    tmp_path: Path, case_hook_package: Path
) -> None:
    # Every entry matching one tool call fires at once, and one broken line makes the judge
    # refuse the whole capture. The payloads are large so that an append takes several writes.
    ws = tmp_path / "casews-concurrent"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(case_hook_package, ws, jq=system_jq(), payloads=payloads)
    payload = json.dumps({"tool_input": "x" * 60_000})
    cases = [f"case-{n}" for n in range(24)]

    with ThreadPoolExecutor(max_workers=len(cases)) as pool:
        results = list(pool.map(lambda case: run_hook(hook, payload, case), cases))
    assert {result.returncode for result in results} == {0}

    lines = [json.loads(line) for line in payloads.read_text(encoding="utf-8").splitlines()]
    assert sorted(line["case"] for line in lines) == sorted(cases)


def test_a_leftover_lock_delays_the_case_hook_but_never_blocks_it(
    tmp_path: Path, case_hook_package: Path
) -> None:
    ws = tmp_path / "casews-locked"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(case_hook_package, ws, jq=system_jq(), payloads=payloads)
    lock = payloads.with_name("payloads.jsonl.lock")
    lock.mkdir()

    start = time.monotonic()
    result = run_hook(hook, '{"a":1}', "any")
    # The hook sleeps 0.02 seconds 100 times, so a shorter run never waited for the lock.
    assert time.monotonic() - start >= 2
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [
        {"case": "any", "payload": {"a": 1}}
    ]
    # The lock belongs to another hook, so this one must not release it.
    assert lock.is_dir()


def test_the_locking_hook_appends_a_payload_object_as_one_line(tmp_path: Path) -> None:
    ws = tmp_path / "lockws"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)
    payload = {"subagent_id": "call-1\nfc_1", "tool_input": {"command": "echo 'a' \"b\" $C é"}}

    result = run_hook(hook, json.dumps(payload, indent=2))
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [payload]
    assert line_count(payloads) == 1
    # A lock left behind would delay every later hook of the session.
    assert not lock_of(payloads).exists()


@pytest.mark.parametrize("text", ["not json at all", "[1]", ""], ids=repr)
def test_the_locking_hook_writes_anything_but_an_object_as_unparsed(
    tmp_path: Path, text: str
) -> None:
    ws = tmp_path / "lockws-unparsed"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, text)
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [{"unparsed": text}]
    assert line_count(payloads) == 1


def test_the_locking_hook_still_echoes_and_exits_0_when_jq_is_missing(tmp_path: Path) -> None:
    ws = tmp_path / "lockws-nojq"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq="/nonexistent/jq", payloads=payloads)

    result = run_hook(hook, '{"a":1}')
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert not payloads.exists()
    assert not lock_of(payloads).exists()


def test_the_locking_hook_echoes_when_its_payloads_path_is_unwritable(tmp_path: Path) -> None:
    ws = tmp_path / "lockws-unwritable"
    payloads = ws / "no" / "such" / "dir" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)

    result = run_hook(hook, '{"a":1}')
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]


def test_concurrent_locking_hooks_never_interleave_their_lines(tmp_path: Path) -> None:
    # One broken line makes the judge refuse the whole capture. The payloads are large so that
    # an append takes several writes.
    ws = tmp_path / "lockws-concurrent"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)
    sent = [json.dumps({"n": n, "tool_input": "x" * 40_000}) for n in range(40)]

    with ThreadPoolExecutor(max_workers=len(sent)) as pool:
        results = list(pool.map(lambda payload: run_hook(hook, payload), sent))
    assert {(result.returncode, result.stdout) for result in results} == {(0, "{}\n")}

    lines = [json.loads(line) for line in payloads.read_text(encoding="utf-8").splitlines()]
    assert sorted(line["n"] for line in lines) == list(range(40))


def test_a_leftover_lock_delays_the_locking_hook_without_losing_its_line(tmp_path: Path) -> None:
    ws = tmp_path / "lockws-locked"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(LOCKING_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)
    lock = lock_of(payloads)
    lock.mkdir()

    start = time.monotonic()
    result = run_hook(hook, '{"a":1}')
    # The hook sleeps 0.02 seconds 100 times, so a shorter run never waited for the lock.
    assert time.monotonic() - start >= 2
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
    assert load_stream(payloads.read_text(encoding="utf-8")) == [{"a": 1}]
    # The lock belongs to another hook, so this one must not release it.
    assert lock.is_dir()


def mcp_payload(event: str, note: str) -> dict[str, object]:
    return {"hook_event_name": event, "tool_name": "MCP:alpha", "tool_input": {"note": note}}


def test_the_mcp_hook_denies_only_the_call_its_fixtures_describe(tmp_path: Path) -> None:
    ws = tmp_path / "mcpws"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(MCP_HOOK_PACKAGE, ws, jq=system_jq(), payloads=payloads)
    calls = [
        ("any", mcp_payload("preToolUse", "probe-note-deny"), DENY),
        ("exact", mcp_payload("preToolUse", "probe-note-deny"), {}),
        ("server", mcp_payload("preToolUse", "probe-note-deny"), {}),
        ("any", mcp_payload("postToolUseFailure", "probe-note-deny"), {}),
        ("any", mcp_payload("preToolUse", "probe-note-one"), {}),
        ("any", {"hook_event_name": "preToolUse", "tool_input": "probe-note-deny"}, {}),
    ]

    for case, payload, answer in calls:
        result = run_hook(hook, json.dumps(payload), case)
        assert result.returncode == 0
        assert load_stream(result.stdout) == [answer], (case, payload)

    # A denied call is captured like any other.
    assert load_stream(payloads.read_text(encoding="utf-8")) == [
        {"case": case, "payload": payload} for case, payload, _ in calls
    ]
    assert not payloads.with_name("payloads.jsonl.lock").exists()


def test_the_mcp_hook_still_answers_and_exits_0_when_jq_is_missing(tmp_path: Path) -> None:
    ws = tmp_path / "mcpws-nojq"
    payloads = ws / "capture" / "payloads.jsonl"
    hook = install_hook(MCP_HOOK_PACKAGE, ws, jq="/nonexistent/jq", payloads=payloads)

    result = run_hook(hook, json.dumps(mcp_payload("preToolUse", "probe-note-deny")), "any")
    assert result.returncode == 0
    assert load_stream(result.stdout) == [{}]
