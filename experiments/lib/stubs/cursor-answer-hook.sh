# shellcheck shell=bash
# The library a manual Cursor probe's `dump-hook.sh` sources when its hook must answer.
#
# The sourcing script sets two variables first:
#   JQ        the absolute path of jq, since a hook may not inherit an interactive PATH
#   PAYLOADS  the file to append one JSON line per invocation to
#
# Sourcing reads the hook's payload from stdin. The script may then set ANSWER, a JSON object
# on one line, and calls `record <case>` once. The line `record` appends is
# {"case": <case>, "answered": <whether ANSWER was set>, "payload": <the payload>}, or
# {"unparsed": <text>} for a payload that is not a JSON object.
#
# It runs inside a live session, so on every path it prints ANSWER, `{}` when none was set, and
# exits 0. A capture it could not write shows up when the workspace is judged.
set -uo pipefail

ANSWER='{}'
_held=""

_finish() {
	[ -z "$_held" ] || rmdir "$PAYLOADS.lock" 2>/dev/null
	printf '%s\n' "$ANSWER"
	exit 0
}
trap _finish EXIT

# Bounds the payload size, not the wait.
_payload=$(head -c 1048576)

# field <jq path>: the payload's value there, or nothing.
field() {
	printf '%s' "$_payload" | "$JQ" -r "($1) // empty" 2>/dev/null || true
}

# record <case>: append this invocation's line.
record() {
	local answered=true line=""
	[ "$ANSWER" != '{}' ] || answered=false
	# shellcheck disable=SC2016 # $case, $answered and $payload are jq variables
	line=$(printf '%s' "$_payload" | "$JQ" -Rsc --arg case "$1" --argjson answered "$answered" '
		((fromjson? // null) | if type == "object" then . else null end) as $payload
		| if $payload == null then {unparsed: .}
		  else {case: $case, answered: $answered, payload: $payload} end
	' 2>/dev/null) || line=""
	[ -n "$line" ] || return 0
	# Cursor runs hooks at the same time, and two large appends would mix their lines. After
	# two seconds the line is written anyway, since a lost line costs the session.
	for _ in {1..100}; do
		if mkdir "$PAYLOADS.lock" 2>/dev/null; then
			_held=1
			break
		fi
		sleep 0.02
	done
	# The braces matter: the shell reports a failing redirect before printf runs.
	{ printf '%s\n' "$line" >>"$PAYLOADS"; } 2>/dev/null || true
}
