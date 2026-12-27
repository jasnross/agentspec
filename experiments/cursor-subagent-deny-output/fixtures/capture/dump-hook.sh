#!/usr/bin/env bash
# Denies every subagent, and records every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = subagentStart ]; then
	ANSWER='{"permission":"deny","user_message":"KESTREL-66: the probe blocked this subagent."}'
fi
record "${1:-}"
