"""On which hook events does `hookSpecificOutput.additionalContext` reach the model on Claude
Code?

One arm per event, whose hook prints only the added context. Free: Claude Code runs against
the harness's stand-in Messages API, and a request holding the context is one a model would
have received.
"""

import json

from probe_harness.families.claude_fake import (
    ClaudeFakeArm,
    ClaudeFakeArms,
    ClaudeFakeProbe,
    Compaction,
    ScriptedTool,
)
from probe_harness.json_values import JsonValue

# The marker has a line of its own, so that line survives in a sample while the text the
# provider writes around it is cut.
_CONTEXT = "PROBE-CONTEXT"
_CONTEXT_TEXT = "Context from the probe.\nPROBE-CONTEXT\nEnd of context."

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


def _answer(event: str) -> str:
    return json.dumps(
        {"hookSpecificOutput": {"hookEventName": event, "additionalContext": _CONTEXT_TEXT}}
    )


_ARMS = tuple(
    ClaudeFakeArm(
        canonical,
        event,
        _answer(event),
        call,
        compact=Compaction.MANUAL if canonical == "pre_compact" else None,
    )
    for canonical, (event, call) in _EVENTS.items()
)


def _assertion(arms: ClaudeFakeArms) -> JsonValue:
    """Whether the marker is a whole line of some request's text, and whether the hook failed.

    In the hook's raw output passed along as text, the marker is never a line of its own.
    """
    return {
        arm.name: {
            "context": any(
                _CONTEXT in text.split("\n")
                for r in arms[arm.name].requests
                for text in r.raw.strings()
            ),
            "failed": arm.event in arms[arm.name].failed,
        }
        for arm in _ARMS
    }


PROBE = ClaudeFakeProbe(model="claude-sonnet-5-5", arms=_ARMS, assertion=_assertion)
