#!/usr/bin/env bash
# Blocks a prompt that asks for it, and records every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

if [ "$(field .hook_event_name)" = beforeSubmitPrompt ] &&
	[[ "$(field .prompt)" == *probe-block-this-prompt* ]]; then
	ANSWER='{"continue":false,"user_message":"KESTREL-41: the probe blocked this prompt."}'
fi
record "${1:-}"
