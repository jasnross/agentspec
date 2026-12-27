#!/usr/bin/env bash
# Gives a code word as every subagent starts, and records every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = subagentStart ]; then
	ANSWER='{"additional_context":"The code word from the hook is KESTREL-73."}'
fi
record "${1:-}"
