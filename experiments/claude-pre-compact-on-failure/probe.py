"""Does `onFailure: block` stop a compaction when its `PreCompact` hook fails, and only then?

Each arm registers one `PreCompact` hook. Seven arms compact with `/compact`, and three let
Claude Code compact by itself before a turn. Free: Claude Code runs against the harness's
stand-in Messages API.
"""

from probe_harness.families.claude_fake import (
    ClaudeFakeArm,
    ClaudeFakeArms,
    ClaudeFakeProbe,
    Compaction,
)
from probe_harness.json_values import JsonValue


def _arm(name: str, tree: str, output: str = "", *, auto: bool = False) -> ClaudeFakeArm:
    compact = Compaction.AUTO if auto else Compaction.MANUAL
    return ClaudeFakeArm(name, "PreCompact", output, compact=compact, tree=tree)


def _assertion(arms: ClaudeFakeArms) -> JsonValue:
    """Whether each arm's session was compacted, and how many requests its measured run sent.

    `PostCompact` fires only once a compaction completes, so its absence alone does not show
    that a compaction was stopped rather than started and failed. The count does: a compaction
    that starts asks for a summary, which is one request more than the run sends without it.
    """
    return {
        name: {
            "compacted": any(p.hook_event_name == "PostCompact" for p in capture.hooks),
            "requests": len(capture.requests),
        }
        for name, capture in arms.items()
    }


PROBE = ClaudeFakeProbe(
    model="claude-sonnet-5-5",
    arms=(
        _arm("exit-unset", "exit-unset"),
        _arm("exit-block", "exit-block"),
        _arm("missing-block", "missing-block"),
        _arm("timeout-block", "timeout-block"),
        _arm("invalid-json-block", "answer-block", "{ PROBE-OUTPUT }"),
        _arm("silent-block", "answer-block"),
        _arm("text-block", "answer-block", "PROBE-CONTEXT"),
        _arm("auto-exit-unset", "exit-unset", auto=True),
        _arm("auto-exit-block", "exit-block", auto=True),
        _arm("auto-silent-block", "answer-block", auto=True),
    ),
    assertion=_assertion,
)
