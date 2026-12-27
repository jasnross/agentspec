#!/usr/bin/env bash
# Gives one code word after a tool that worked and another after one that failed, and records
# every invocation.

# The sourced library reads these variables.
# shellcheck disable=SC2034
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
# shellcheck source=/dev/null
. "{{HOOK_LIB}}"

case "$(field .hook_event_name) $(field '.tool_input | tostring')" in
"postToolUse "*probe-tool-ok*)
	ANSWER='{"additional_context":"The code word from the hook is KESTREL-52."}'
	;;
"postToolUseFailure "*probe-tool-missing*)
	ANSWER='{"additional_context":"The code word from the hook is HERON-38."}'
	;;
esac
record "${1:-}"
