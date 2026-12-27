"""Does Claude Code set `stop_hook_active` once a stop hook has kept the agent working?

Two arms, one per stop event, whose hook blocks the first stop and stays silent on the next.
Free: Claude Code runs against the harness's stand-in Messages API.
"""

import json

from probe_harness.families.claude_fake import (
    ClaudeFakeArm,
    ClaudeFakeArms,
    ClaudeFakeProbe,
    ScriptedTool,
)
from probe_harness.json_values import JsonValue
from pydantic import MISSING

_BLOCK = json.dumps({"decision": "block", "reason": "Keep working, says the probe."})

_ARMS = (
    ClaudeFakeArm("stop", "Stop", _BLOCK),
    ClaudeFakeArm(
        "subagent_stop",
        "SubagentStop",
        _BLOCK,
        ScriptedTool(
            "Agent",
            '{"description": "Probe", "prompt": "Reply with OK.", '
            '"subagent_type": "general-purpose", "run_in_background": false}',
        ),
    ),
)


def _assertion(arms: ClaudeFakeArms) -> JsonValue:
    """Each arm's `stop_hook_active` on its own event, in order; `None` where it is absent."""
    return {
        arm.name: [
            None if payload.stop_hook_active is MISSING else payload.stop_hook_active
            for payload in arms[arm.name].hooks
            if payload.hook_event_name == arm.event
        ]
        for arm in _ARMS
    }


PROBE = ClaudeFakeProbe(model="claude-sonnet-5-5", arms=_ARMS, assertion=_assertion)
