#!/usr/bin/env bash
# Asks for a follow-up naming its own case on the first completed stop, and records every
# invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = stop ] && [ "$(field .status)" = completed ] &&
	[ "$(field .loop_count)" = 0 ]; then
	ANSWER="{\"followup_message\":\"Run this shell command: echo probe-from-${1:-}\"}"
fi
record "${1:-}"
