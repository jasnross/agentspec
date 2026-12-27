#!/usr/bin/env bash
# Denies every compaction and gives a code word with it, and records every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = preCompact ]; then
	ANSWER='{"permission":"deny","continue":false,"agent_message":"The code word from the hook is KESTREL-84.","additional_context":"The code word from the hook is KESTREL-84."}'
fi
record "${1:-}"
