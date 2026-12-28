#!/usr/bin/env bash
# Capture hook: append one JSON line per invocation, then get out of the way.
# The line is `{"case": <first argument>, "payload": <payload>}`, or
# `{"unparsed": <raw>}` when the payload is not a JSON object.
#
# The case names the hooks.json entry that ran this script. Several entries match
# one tool call, and Cursor's payload does not say which of them it was sent for,
# so the entry says it instead. The payload itself stays as Cursor sent it.
#
# It blocks one call, so that `postToolUseFailure` fires: the one whose `note`
# argument is `probe-note-deny`, on `preToolUse`. Only the `any` case answers with
# the deny, so the call is blocked even when no matcher fires for it. Every other
# answer is `{}`.
#
# This runs inside a live provider session, so its contract is absolute: always
# print one answer and always exit 0. The trap enforces that on every path. An
# empty capture is caught downstream, where the manual judge refuses it. A single
# lost line is not, and reads as a hook that never fired.
set -uo pipefail

answer='{}'
lock_held=""

finish() {
	printf '%s\n' "$answer"
	[ -z "$lock_held" ] || rmdir "$LOCK" 2>/dev/null
	exit 0
}
trap finish EXIT

# jq's absolute path is templated in at Arrange rather than resolved from PATH:
# a provider-spawned hook does not necessarily inherit an interactive PATH, and
# an empty capture costs a live session.
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"
LOCK="$PAYLOADS.lock"

# `head` bounds the payload size, not the wait. The payload reaches jq through a
# pipe because a large one would not fit in an argument: jq would fail to start,
# and the line would be lost.
payload=$(head -c 1048576)

# shellcheck disable=SC2016 # the jq program is correctly single-quoted; $case is a jq variable
if printf '%s' "$payload" | "$JQ" -e --arg case "${1-}" \
	'$case == "any" and .hook_event_name == "preToolUse"
	and .tool_input.note == "probe-note-deny"' >/dev/null 2>&1; then
	answer='{"permission":"deny","user_message":"The probe blocked this call."}'
fi

# `select(type == "object")` keeps `payload` an object: a bare array or scalar is
# valid JSON, but the probe's envelope model would reject it, and the judge would
# then refuse the whole capture, costing the live session for one line.
#
# `2>/dev/null` so a jq diagnostic never reaches a hook stderr whose handling by
# Cursor is itself unmeasured.
#
# shellcheck disable=SC2016 # the jq program is correctly single-quoted; $raw and $case are jq variables
line=$(printf '%s' "$payload" | "$JQ" -Rsc --arg case "${1-}" \
	'. as $raw
	| [$raw | fromjson? | select(type == "object")]
	| if length > 0 then {case: $case, payload: .[0]} else {unparsed: $raw} end' \
	2>/dev/null) || line=""

# Every entry matching one call can fire at once, and concurrent appends to one
# file do interleave. An interleaved line is not JSON, so the judge would refuse
# the whole capture. `mkdir` is the lock: it is atomic, and unlike flock it is on
# every PATH a provider-spawned hook could inherit. The wait is bounded, so a lock
# left by a killed hook delays the session rather than hanging it, and the line is
# then written anyway.
for _ in {1..100}; do
	if mkdir "$LOCK" 2>/dev/null; then
		lock_held=yes
		break
	fi
	sleep 0.02
done

# The braces matter: a failing redirect is diagnosed by the shell before printf
# runs, so `printf ... 2>/dev/null` would not suppress it.
if [ -n "$line" ]; then
	{ printf '%s\n' "$line" >>"$PAYLOADS"; } 2>/dev/null || true
fi
