"""The stand-in Messages API, `lib/stubs/fake_anthropic.py`."""

import json
import subprocess
import sys
import urllib.request
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

from tests.conftest import STUBS

CALL = ("--tool", "Bash", "--input", '{"command": "exit 3"}')
OFFERS_BASH = {"tools": [{"name": "Bash"}], "messages": [{"role": "user", "content": "hi"}]}


@pytest.fixture
def stand_in(tmp_path: Path, request: pytest.FixtureRequest) -> Iterator[tuple[int, Path]]:
    """A running stand-in, started with the flags the test is parametrized by."""
    flags: tuple[str, ...] = getattr(request, "param", ())
    dump = tmp_path / "sink"
    dump.mkdir()
    process = subprocess.Popen(
        [sys.executable, str(STUBS / "fake_anthropic.py"), str(dump), *flags],
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert process.stdout is not None
        yield int(process.stdout.readline()), dump
    finally:
        process.terminate()
        process.wait()


def _post(port: int, body: dict[str, Any], path: str = "/v1/messages?beta=true") -> str:
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return str(response.read().decode())


def _events(reply: str) -> list[dict[str, Any]]:
    """Each server-sent event's data, checked against the name it was sent under."""
    events = []
    for chunk in reply.removesuffix("\n\n").split("\n\n"):
        name, data = chunk.split("\n")
        event = json.loads(data.removeprefix("data: "))
        assert name == f"event: {event['type']}"
        events.append(event)
    return events


def _called(reply: str) -> bool:
    return any(e.get("content_block", {}).get("type") == "tool_use" for e in _events(reply))


def test_it_prints_a_port_and_dumps_each_request(stand_in: tuple[int, Path]) -> None:
    port, dump = stand_in
    _post(port, OFFERS_BASH)
    _post(port, {"messages": []})
    assert json.loads((dump / "0000.request.json").read_text(encoding="utf-8")) == OFFERS_BASH
    assert json.loads((dump / "0001.request.json").read_text(encoding="utf-8")) == {"messages": []}


def test_a_plain_reply_is_a_stream_of_text_ending_in_message_stop(
    stand_in: tuple[int, Path],
) -> None:
    port, _ = stand_in
    events = _events(_post(port, {"model": "m", **OFFERS_BASH}))
    assert [e["type"] for e in events] == [
        "message_start",
        "content_block_start",
        "content_block_delta",
        "content_block_stop",
        "message_delta",
        "message_stop",
    ]
    assert events[0]["message"]["model"] == "m"
    assert events[2]["delta"] == {"type": "text_delta", "text": "<summary>ok</summary>"}
    assert events[4]["delta"]["stop_reason"] == "end_turn"
    assert events[0]["message"]["usage"]["input_tokens"] == 1


@pytest.mark.parametrize("stand_in", [("--input-tokens", "100000")], indirect=True)
def test_each_reply_reports_the_given_input_tokens_under_a_message_id_of_its_own(
    stand_in: tuple[int, Path],
) -> None:
    port, _ = stand_in
    first, second = (_events(_post(port, {"messages": []}))[0]["message"] for _ in range(2))
    assert first["usage"]["input_tokens"] == second["usage"]["input_tokens"] == 100000
    assert first["id"] != second["id"]


@pytest.mark.parametrize("stand_in", [CALL], indirect=True)
def test_it_scripts_the_call_for_the_main_thread_until_a_tool_result_answers_it(
    stand_in: tuple[int, Path],
) -> None:
    port, _ = stand_in
    events = _events(_post(port, OFFERS_BASH))
    assert events[1]["content_block"] == {
        "type": "tool_use",
        "id": "toolu_1",
        "name": "Bash",
        "input": {},
    }
    assert json.loads(events[2]["delta"]["partial_json"]) == {"command": "exit 3"}
    assert events[4]["delta"]["stop_reason"] == "tool_use"

    result = {"type": "tool_result", "tool_use_id": "toolu_1", "content": "r"}
    answered = {**OFFERS_BASH, "messages": [{"role": "user", "content": [result]}]}
    assert not _called(_post(port, answered))


@pytest.mark.parametrize("stand_in", [CALL], indirect=True)
def test_it_scripts_no_call_for_a_subagent_or_a_request_without_the_tool(
    stand_in: tuple[int, Path],
) -> None:
    port, _ = stand_in
    header = {"type": "text", "text": "x-anthropic-billing-header: cc_is_subagent=true;"}
    assert not _called(_post(port, {**OFFERS_BASH, "system": [header]}))
    assert not _called(_post(port, {**OFFERS_BASH, "tools": [{"name": "Read"}]}))
    assert not _called(_post(port, {"messages": []}))


def test_a_count_tokens_request_is_answered_and_left_out_of_the_dump(
    stand_in: tuple[int, Path],
) -> None:
    port, dump = stand_in
    reply = _post(port, OFFERS_BASH, "/v1/messages/count_tokens")
    assert json.loads(reply) == {"input_tokens": 1}
    assert list(dump.iterdir()) == []


def test_the_call_s_flags_go_together(tmp_path: Path) -> None:
    completed = subprocess.run(
        [sys.executable, str(STUBS / "fake_anthropic.py"), str(tmp_path), "--tool", "Bash"],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert completed.returncode != 0
    assert completed.stdout == ""
    assert "--tool and --input are given together or not at all" in completed.stderr
