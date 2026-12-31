#!/usr/bin/env bash
# Capture hook: append the payload as one JSON line, then get out of the way.
#
# This runs inside a live provider session, so its contract is absolute: always
# print `{}` and always exit 0. The trap enforces that on every path. The
# family's judge refuses an empty capture, and the probe's own judge refuses one holding
# an `unparsed` line. Nothing downstream sees a payload that jq or the append lost.
set -uo pipefail
trap 'printf "{}\n"; exit 0' EXIT

# jq's absolute path is templated in at Arrange rather than resolved from PATH:
# a provider-spawned hook does not necessarily inherit an interactive PATH, and
# an empty capture costs a live session.
JQ="{{JQ}}"
PAYLOADS="{{PAYLOADS}}"

# `head` bounds the payload size, not the wait. `select(type == "object")` keeps
# every payload line an object, which the probe's payload model requires; anything
# else becomes the `{"unparsed": …}` line the judge knows.
#
# shellcheck disable=SC2016 # the jq program is correctly single-quoted; $raw is a jq variable
line=$(head -c 1048576 | "$JQ" -Rsc \
	'. as $raw
	| [$raw | fromjson? | select(type == "object")]
	| if length > 0 then .[0] else {unparsed: $raw} end' \
	2>/dev/null) || line=""

# Cursor starts some of these hooks at the same moment, and concurrent appends to
# one file can interleave, which makes the judge refuse the whole capture. `mkdir`
# is the lock: it is atomic, and unlike flock it is on every PATH a
# provider-spawned hook could inherit. The wait is bounded, so a lock left by a
# killed hook delays the session rather than hanging it. Every later hook then
# appends without the lock, so lines can interleave again.
LOCK="$PAYLOADS.lock"
for _ in {1..100}; do
	if mkdir "$LOCK" 2>/dev/null; then
		trap 'rmdir "$LOCK" 2>/dev/null; printf "{}\n"; exit 0' EXIT
		break
	fi
	sleep 0.02
done

# The braces matter: a failing redirect is diagnosed by the shell before printf
# runs, so `printf ... 2>/dev/null` would not suppress it.
if [ -n "$line" ]; then
	{ printf '%s\n' "$line" >>"$PAYLOADS"; } 2>/dev/null || true
fi
