"""On each hook event, what do a hook's two deny forms, `permissionDecision: deny` and
`decision: block`, do on Claude Code?

Two arms per event, one per form, each also adding context, and a third on `PreCompact` whose
`block` form carries the context too. Free: Claude Code runs against the harness's stand-in
Messages API, so what the arms measure is its own handling of hook output.
"""

import json

from probe_harness.families.claude_fake import (
    ClaudeFakeArm,
    ClaudeFakeArms,
    ClaudeFakeProbe,
    Compaction,
    FakeCapture,
    ScriptedTool,
)
from probe_harness.gates.bodies import subagent
from probe_harness.json_values import JsonValue
from probe_harness.models.claude_request import ToolResultBlock

# Each marker has a line of its own, so that line survives in a sample while the text the
# provider writes around it is cut.
_REASON = "PROBE-REASON"
_REASON_TEXT = "Blocked by the probe.\nPROBE-REASON\nEnd of reason."
_CONTEXT = "PROBE-CONTEXT"
_CONTEXT_TEXT = "Context from the probe.\nPROBE-CONTEXT\nEnd of context."
_OUTPUT = "PROBE-OUTPUT"

_BASH = ScriptedTool("Bash", '{"command": "echo PROBE-OUTPUT"}')
_FAILING_BASH = ScriptedTool("Bash", '{"command": "exit 3"}')
_AGENT = ScriptedTool(
    "Agent",
    '{"description": "Probe", "prompt": "Reply with OK.", "subagent_type": "general-purpose", '
    '"run_in_background": false}',
)

# Each canonical event: Claude Code's name for it, and the tool call that makes it fire.
_EVENTS: dict[str, tuple[str, ScriptedTool | None]] = {
    "pre_tool_use": ("PreToolUse", _BASH),
    "post_tool_use": ("PostToolUse", _BASH),
    "post_tool_use_failure": ("PostToolUseFailure", _FAILING_BASH),
    "user_prompt_submit": ("UserPromptSubmit", None),
    "stop": ("Stop", None),
    "subagent_stop": ("SubagentStop", _AGENT),
    "subagent_start": ("SubagentStart", _AGENT),
    "session_start": ("SessionStart", None),
    "session_end": ("SessionEnd", None),
    "pre_compact": ("PreCompact", None),
}

# Claude Code rejects `hookSpecificOutput` on these events.
_NO_SPECIFIC_OUTPUT = ("pre_compact", "session_end")


def _permission(event: str) -> str:
    return json.dumps(
        {
            "hookSpecificOutput": {
                "hookEventName": event,
                "permissionDecision": "deny",
                "permissionDecisionReason": _REASON_TEXT,
                "additionalContext": _CONTEXT_TEXT,
            }
        }
    )


def _block(event: str, *, with_context: bool) -> str:
    answer: dict[str, JsonValue] = {"decision": "block", "reason": _REASON_TEXT}
    if with_context:
        answer["hookSpecificOutput"] = {
            "hookEventName": event,
            "additionalContext": _CONTEXT_TEXT,
        }
    return json.dumps(answer)


def _arm(name: str, canonical: str, output: str) -> ClaudeFakeArm:
    event, call = _EVENTS[canonical]
    return ClaudeFakeArm(
        name, event, output, call, compact=Compaction.MANUAL if canonical == "pre_compact" else None
    )


_ARMS = (
    *(
        arm
        for canonical, (event, _) in _EVENTS.items()
        for arm in (
            _arm(f"{canonical}-permission", canonical, _permission(event)),
            _arm(
                f"{canonical}-block",
                canonical,
                _block(event, with_context=canonical not in _NO_SPECIFIC_OUTPUT),
            ),
        )
    ),
    _arm("pre_compact-block-with-context", "pre_compact", _block("PreCompact", with_context=True)),
)


def _sent(capture: FakeCapture, marker: str) -> bool:
    """Whether <marker> is a whole line of some request's text.

    In the hook's raw output passed along as text, a marker is never a line of its own.
    """
    return any(marker in text.split("\n") for r in capture.requests for text in r.raw.strings())


def _blocked(capture: FakeCapture, event: str) -> bool:
    """Whether what <event> announces was stopped: the tool call, the subagent, or for every
    other event the turn or compaction, whose first request was then never sent."""
    match event:
        case "PreToolUse":
            return not any(
                isinstance(block, ToolResultBlock) and _OUTPUT in block.text
                for r in capture.requests
                for message in r.messages
                if not isinstance(message.content, str)
                for block in message.content
            )
        case "SubagentStart":
            return not any(subagent(r) for r in capture.requests)
        case _:
            return not capture.requests


def _assertion(arms: ClaudeFakeArms) -> JsonValue:
    return {
        arm.name: {
            "blocked": _blocked(arms[arm.name], arm.event),
            "context": _sent(arms[arm.name], _CONTEXT),
            "failed": arm.event in arms[arm.name].failed,
            "reason": _sent(arms[arm.name], _REASON),
        }
        for arm in _ARMS
    }


PROBE = ClaudeFakeProbe(model="claude-sonnet-5-5", arms=_ARMS, assertion=_assertion)
