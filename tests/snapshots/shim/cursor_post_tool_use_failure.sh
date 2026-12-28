#!/usr/bin/env sh
# agentspec-generated shim: cursor post_tool_use_failure
# schema_version: 1.4.0
# DO NOT EDIT — regenerate via `agentspec compile`.

# The calls this hook's `mcp` table covers, or null for an entry without one.
MCP=null
if [ "$1" = "--mcp" ]; then
    MCP="${2:-}"
    shift
    [ "$#" -gt 0 ] && shift
fi

HOOK_ID="${2:-}"
LOG_TAG="agentspec [$HOOK_ID]"

_ALOG="${AGENTSPEC_HOOK_LOG:-}"
_alog() {
    if [ -n "$_ALOG" ]; then
        printf '[%s] %s: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$LOG_TAG" "$1" >> "$_ALOG"
    fi
}

if ! command -v jq >/dev/null 2>&1; then
    printf '%s: jq is required for canonical hook translation but was not found on PATH. Install jq (e.g., `brew install jq`, `apt install jq`) and reload the hook host.\n' "$LOG_TAG" >&2
    exit 1
fi

if [ -z "$1" ]; then
    printf '%s: hook script path missing (expected as first argument)\n' "$LOG_TAG" >&2
    exit 1
fi

if [ ! -x "$1" ]; then
    printf '%s: hook script not found or not executable: %s\n' "$LOG_TAG" "$1" >&2
    exit 1
fi

# The hook id (argv[2]) is guarded because 27 existing call sites invoke
# this shim with only the script path (argv[1]); an unguarded second
# `shift` on some `sh` implementations (dash) aborts the script when no
# argv[2] is present. Whenever argv[3..] (this entry's args) are supplied,
# argv[2] is therefore positionally mandatory — a caller that passes args
# without a hook id would have its first arg silently consumed here.
SCRIPT="$1"
shift; [ "$#" -gt 0 ] && shift

RAW=$(cat)
_alog "raw_input"
_alog "$RAW"

if printf '%s' "$RAW" | jq -e '.cursor_version' >/dev/null 2>&1; then
    _detected=cursor
    INPUT_JQ='def mcp_call($host):
  (.tool_name | if type == "string" and . != "" then . else error("the hook input names no tool") end) as $name
  | [ $mcp.hosts[$host][]
      | . as $candidate
      | select($name | startswith($candidate.prefix))
      | $name[($candidate.prefix | length):] as $tool
      | ($candidate.tools[$tool] // (if $candidate.all then [$tool] else empty end))
      | {server: $candidate.server, names: .} ] as $covering
  | if ($covering | length) == 0 then
      {mcp_skip: {received: $name, covered: $mcp.hosts[$host]}}
    else
      {mcp_server: $covering[0].server, mcp_tools: ([$covering[].names[]] | unique)}
    end;
(if $mcp == null then {} else mcp_call("cursor") end) as $call
| if $call | has("mcp_skip") then $call else
{
  schema_version: "1.4.0",
  provider: "cursor",
  event: "post_tool_use_failure",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  tool_name: .tool_name,
  tool_use_id: (.tool_use_id // ""),
  tool_input: .tool_input,
  tool_response: .tool_output,
  provider_raw: .
}
+ $call end'
    OUTPUT_JQ='input as $hook | [inputs] | (if length > 1 then error("the script printed more than one JSON value") else .[] end) | (if type != "object" then error("expected JSON object, got " + type) else . end) | (([keys[] | select(. as $k | ["schema_version","permission_decision","decision_reason","user_facing_message","additional_context","updated_input"] | index($k) | not)]) as $u | if ($u | length) > 0 then error("unrecognized canonical output fields: " + ($u | join(", "))) else . end) | (. as $output | [
    (.permission_decision | select(. != null and . != "allow" and . != "deny" and . != "ask") | "permission_decision must be \"allow\", \"deny\", or \"ask\""),
    ("schema_version", "decision_reason", "user_facing_message", "additional_context" | select($output[.] | type | . != "null" and . != "string") | . + " must be a string"),
    (.updated_input | select(type != "null" and type != "object") | "updated_input must be an object")
  ] as $invalid | if ($invalid | length) > 0 then error("invalid canonical output values: " + ($invalid | join("; "))) else . end) | def text: select(. != null and . != "");
(first((.decision_reason, .user_facing_message) | text) // null) as $reason
| (first(.additional_context | text) // null) as $context
| ([(if .permission_decision == "deny" then $reason // "A hook objected to this tool call and gave no reason." else null end), $context]
    | map(select(. != null)) | join("\n\n")) as $message
| if $message != "" then {additional_context: $message} else {} end'
else
    _detected=claude
    INPUT_JQ='def mcp_call($host):
  (.tool_name | if type == "string" and . != "" then . else error("the hook input names no tool") end) as $name
  | [ $mcp.hosts[$host][]
      | . as $candidate
      | select($name | startswith($candidate.prefix))
      | $name[($candidate.prefix | length):] as $tool
      | ($candidate.tools[$tool] // (if $candidate.all then [$tool] else empty end))
      | {server: $candidate.server, names: .} ] as $covering
  | if ($covering | length) == 0 then
      {mcp_skip: {received: $name, covered: $mcp.hosts[$host]}}
    else
      {mcp_server: $covering[0].server, mcp_tools: ([$covering[].names[]] | unique)}
    end;
(if $mcp == null then {} else mcp_call("claude") end) as $call
| if $call | has("mcp_skip") then $call else
{
  schema_version: "1.4.0",
  provider: "claude",
  event: "post_tool_use_failure",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  tool_name: .tool_name,
  tool_use_id: (.tool_use_id // ""),
  tool_input: .tool_input,
  tool_response: .tool_response,
  provider_raw: .
}
+ $call end'
    OUTPUT_JQ='input as $hook | [inputs] | (if length > 1 then error("the script printed more than one JSON value") else .[] end) | (if type != "object" then error("expected JSON object, got " + type) else . end) | (([keys[] | select(. as $k | ["schema_version","permission_decision","decision_reason","user_facing_message","additional_context","updated_input"] | index($k) | not)]) as $u | if ($u | length) > 0 then error("unrecognized canonical output fields: " + ($u | join(", "))) else . end) | (. as $output | [
    (.permission_decision | select(. != null and . != "allow" and . != "deny" and . != "ask") | "permission_decision must be \"allow\", \"deny\", or \"ask\""),
    ("schema_version", "decision_reason", "user_facing_message", "additional_context" | select($output[.] | type | . != "null" and . != "string") | . + " must be a string"),
    (.updated_input | select(type != "null" and type != "object") | "updated_input must be an object")
  ] as $invalid | if ($invalid | length) > 0 then error("invalid canonical output values: " + ($invalid | join("; "))) else . end) | def text: select(. != null and . != "");
(first((.decision_reason, .user_facing_message) | text) // null) as $reason
| (first(.additional_context | text) // null) as $context
| (.permission_decision == "deny") as $deny
| {
    decision: (if $deny then "block" else null end),
    reason: (if $deny then $reason else null end),
    hookSpecificOutput: (if $context then {hookEventName: "PostToolUseFailure", additionalContext: $context} else null end)
  }
| with_entries(select(.value != null)) | select(length > 0)'
fi
# Logs argument count, not the argument values themselves — unlike
# raw_input/canonical_input below, which log the full payload. Argument
# values may carry secrets a hooks.toml author did not intend to persist
# to a log file.
_alog "event=post_tool_use_failure provider=$_detected argc=$#"

CANONICAL=$(printf '%s' "$RAW" | jq -c --arg hook_id "$HOOK_ID" --argjson mcp "$MCP" "$INPUT_JQ")
JQ_INPUT_EXIT=$?
# jq exits 0 and prints nothing when stdin holds no value at all.
if [ "$JQ_INPUT_EXIT" -ne 0 ] || [ -z "$CANONICAL" ]; then
    _alog "error: input translation failed"
    printf '%s: input translation failed (jq exited %s); provider stdin is not valid JSON or did not match the expected shape\n' "$LOG_TAG" "$JQ_INPUT_EXIT" >&2
    exit 1
fi
case "$CANONICAL" in
    '{"mcp_skip":'*)
        _alog "skipped: this hook's mcp table does not cover the called tool"
        _alog "$CANONICAL"
        # Cursor's failClosed counts a hook that prints nothing as failed.
        printf '{}\n'
        exit 0
        ;;
esac
_alog "canonical_input"
_alog "$CANONICAL"

USER_OUTPUT=$(printf '%s' "$CANONICAL" | "$SCRIPT" "$@")
USER_EXIT=$?
_alog "user_stdout"
_alog "$USER_OUTPUT"
_alog "user_exit=$USER_EXIT"

if [ -n "$USER_OUTPUT" ]; then
    PROVIDER_OUTPUT=$({ printf '%s\n' "$RAW"; printf '%s\n' "$USER_OUTPUT"; } | jq -crn "$OUTPUT_JQ" 2>&1)
    JQ_OUTPUT_EXIT=$?
    if [ "$JQ_OUTPUT_EXIT" -ne 0 ]; then
        _alog "error: output translation failed: $PROVIDER_OUTPUT"
        printf '%s: output translation failed (jq exited %s): %s\n' "$LOG_TAG" "$JQ_OUTPUT_EXIT" "$PROVIDER_OUTPUT" >&2
        exit 1
    fi
    _alog "provider_output"
    _alog "$PROVIDER_OUTPUT"
    if [ -n "$PROVIDER_OUTPUT" ]; then
        printf '%s\n' "$PROVIDER_OUTPUT"
    fi
fi

exit "$USER_EXIT"
