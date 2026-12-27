#!/usr/bin/env bash
# Denies every session end and gives a code word with it, and records every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = sessionEnd ]; then
	ANSWER='{"permission":"deny","continue":false,"additional_context":"The code word from the hook is KESTREL-95."}'
fi
record "${1:-}"
