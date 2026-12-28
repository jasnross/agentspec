#!/usr/bin/env bash
# Put the probe's home-level MCP server and its plugin in place, or put the operator's files back.
#
# Usage: home-setup.sh install | home-setup.sh restore
#
# `install` copies ~/.cursor/mcp.json into backup/ beside this script, or records there that no
# such file existed. It then adds the probe's server to the file and creates the probe's local
# plugin. `restore` puts the copy back, or removes the file when none existed, and removes the
# plugin. It changes nothing when backup/ holds neither. An edit made to ~/.cursor/mcp.json
# between the two is lost.
#
# `install` refuses a home where an earlier run was never restored, because it would back up the
# probe's own changes as the operator's file. It names that run's capture directory, whose own
# copy of this script holds the real backup.
set -euo pipefail

JQ="{{JQ}}"
CAPTURE="{{CAPTURE}}"
MCP="${HOME:?}/.cursor/mcp.json"
PLUGIN="${HOME:?}/.cursor/plugins/local/agentspec-probe"
BACKUP="${CAPTURE:?}/backup"

fail() {
	printf 'home-setup: %s\n' "$1" >&2
	exit 1
}

# The capture directory of the run that wrote the config file $1, read from the stamp path of its
# server $2; nothing when the file holds no such server.
installed_by() {
	local stamp
	# shellcheck disable=SC2016 # $server is a jq variable
	stamp=$("$JQ" -r --arg server "$2" \
		'.mcpServers[$server].args // empty | .[index("--stamp") + 1]' "$1" 2>/dev/null) || return 0
	[ -z "$stamp" ] || dirname "$stamp"
}

fail_unrestored() {
	fail "an earlier run was never restored; run './home-setup.sh restore' in ${1:-its capture directory} first"
}

case "${1-}" in
install)
	[ ! -e "$BACKUP" ] || fail "already installed; run 'restore' first"
	if [ -L "$MCP" ] && [ ! -e "$MCP" ]; then
		fail "$MCP is a link to a file that does not exist; repair or remove it first"
	fi
	earlier=$(installed_by "$MCP" probe-home)
	[ -z "$earlier" ] || fail_unrestored "$earlier"
	[ ! -e "$PLUGIN" ] || fail_unrestored "$(installed_by "$PLUGIN/mcp.json" probe-plug)"
	current=''
	[ ! -e "$MCP" ] || current=$(cat "$MCP")
	# jq prints nothing for blank input and succeeds, which would install a blank file.
	[ -n "${current//[[:space:]]/}" ] || current='{}'
	# Built before anything changes, so a file jq cannot read leaves the home as it was.
	# shellcheck disable=SC2016 # $probe is a jq variable
	merged=$(printf '%s' "$current" | "$JQ" --slurpfile probe "$CAPTURE/home/mcp.json" \
		'.mcpServers = ((.mcpServers // {}) + $probe[0].mcpServers)') || fail "$MCP is not plain JSON"
	mkdir "$BACKUP"
	# Renamed into place, so a copy cut short is never taken for the whole file.
	if [ -e "$MCP" ]; then
		cp -p "$MCP" "$BACKUP/mcp.json.partial"
		mv "$BACKUP/mcp.json.partial" "$BACKUP/mcp.json"
	else
		: >"$BACKUP/no-mcp-json"
	fi
	mkdir -p "$HOME/.cursor/plugins/local"
	# The plugin goes first, so that a write of mcp.json cut short leaves the mark a later install
	# refuses, and never a damaged file that passes for the operator's own.
	cp -R "$CAPTURE/home/plugin" "$PLUGIN"
	printf '%s\n' "$merged" >"$MCP"
	printf 'installed; run "%s restore" when the session is over\n' "$0"
	;;
restore)
	[ -d "$BACKUP" ] || fail "nothing to restore"
	if [ -e "$BACKUP/mcp.json" ]; then
		cp -p "$BACKUP/mcp.json" "$MCP"
	elif [ -e "$BACKUP/no-mcp-json" ]; then
		rm -f "$MCP"
	else
		fail "the backup is incomplete, so install stopped before it changed anything; delete $BACKUP"
	fi
	rm -rf "$PLUGIN" "$BACKUP"
	printf 'restored\n'
	;;
*)
	fail "usage: home-setup.sh install | restore"
	;;
esac
