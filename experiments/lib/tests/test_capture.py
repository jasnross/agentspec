"""Reading a capture that is still being written."""

import pytest
from probe_harness.capture import finished_text


@pytest.mark.parametrize(
    ("data", "text"),
    [
        (b"", ""),
        (b'{"a": 1}\n', '{"a": 1}\n'),
        (b'{"a": 1}\n{"b":', '{"a": 1}\n'),
        ('{"a": 1}\n{"b": "—'.encode()[:-1], '{"a": 1}\n'),
    ],
    ids=repr,
)
def test_finished_text_drops_an_unfinished_last_line(data: bytes, text: str) -> None:
    assert finished_text(data) == text


def test_finished_text_is_empty_when_a_finished_line_is_cut_inside_a_character() -> None:
    assert finished_text("—".encode()[:-1] + b"\n") == ""
