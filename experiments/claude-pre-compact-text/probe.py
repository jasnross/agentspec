"""What does Claude Code's compaction request hold when a `PreCompact` hook prints plain text?

Each arm runs one turn, then `/compact` in the resumed session, with a hook printing one
text. Free: Claude Code runs against the harness's stand-in Messages API, whose dump holds
the compaction request.
"""

from probe_harness.families.claude_fake import (
    ClaudeFakeArm,
    ClaudeFakeArms,
    ClaudeFakeProbe,
    Compaction,
    FakeCapture,
)
from probe_harness.json_values import JsonValue
from probe_harness.models.claude_request import ClaudeMessage

# The line above a compaction's extra instructions, as Claude Code writes it.
_HEADER = "Additional Instructions:"


def _instructions(message: ClaudeMessage) -> str | None:
    """The lines between the header and the next blank line, or `None` with no header."""
    for text in message.raw.strings():
        lines = text.split("\n")
        if _HEADER in lines:
            rest = lines[lines.index(_HEADER) + 1 :]
            return "\n".join(rest[: rest.index("")] if "" in rest else rest)
    return None


def _compaction(capture: FakeCapture) -> JsonValue:
    return _instructions(capture.requests[-1].messages[-1])


def _assertion(arms: ClaudeFakeArms) -> JsonValue:
    return {name: _compaction(capture) for name, capture in arms.items()}


PROBE = ClaudeFakeProbe(
    model="claude-sonnet-5-5",
    arms=(
        ClaudeFakeArm("plain", "PreCompact", "PROBE-CONTEXT", compact=Compaction.MANUAL),
        ClaudeFakeArm("empty-object", "PreCompact", "{}", compact=Compaction.MANUAL),
        ClaudeFakeArm("braced", "PreCompact", "{ PROBE-CONTEXT }", compact=Compaction.MANUAL),
        ClaudeFakeArm(
            "braced-after-line",
            "PreCompact",
            "Context from a hook:\n{ PROBE-CONTEXT }",
            compact=Compaction.MANUAL,
        ),
        ClaudeFakeArm("silent", "PreCompact", "", compact=Compaction.MANUAL),
    ),
    assertion=_assertion,
)
