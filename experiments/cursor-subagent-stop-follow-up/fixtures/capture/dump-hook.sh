#!/usr/bin/env bash
# Asks for a follow-up on a subagent's first two completed stops, and records every
# invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = subagentStop ] && [ "$(field .status)" = completed ] &&
	[ "$(field .loop_count)" -lt 2 ]; then
	ANSWER='{"followup_message":"Run this shell command: echo probe-subagent-follow-up-ran"}'
fi
record "${1:-}"
