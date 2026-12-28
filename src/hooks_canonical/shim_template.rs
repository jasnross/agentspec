//! POSIX shell shim code generator.
//!
//! Generates a self-contained shell script per `(ProviderName, HookEvent)`
//! pair that wraps a user's hook script with bidirectional canonical-payload
//! translation. The generated shim has no Rust-binary dependency on the
//! user's machine — it requires only `sh` and `jq` at runtime.
//!
//! ## Shim ABI (public contract between agentspec versions)
//!
//! - stdin: provider-shaped hook payload, fed through the input-translation
//!   `jq` program inlined at codegen time to produce canonical JSON.
//! - `--mcp <selection>`: optional, before every other argument, and only in
//!   the shims of the three tool events. The selection is the JSON of an
//!   [`McpSelection`](super::mcp_selection::McpSelection), and names the MCP
//!   tool calls the entry covers. The shim removes the option before it reads
//!   the other arguments, so argv\[1\] onward count from after it. On a call
//!   the selection does not cover, the shim skips the script.
//! - argv\[1\]: path to the user's hook script (must exist and be
//!   executable).
//! - argv\[2\]: the hook id, used for the log tag and surfaced to the
//!   user script as the canonical input's `hook_id` field, which is
//!   `null` when argv\[2\] is omitted. Optional when no further arguments
//!   follow, but positionally mandatory whenever argv\[3..\] are present —
//!   a caller that supplies args without a hook id has its first arg
//!   silently consumed as the hook id.
//! - argv\[3..\]: the entry's `args`, forwarded to the user script as its
//!   `$1` onward. The shim consumes argv\[1\] and, if present, argv\[2\]
//!   before invoking the script, so the script's positional numbering is
//!   independent of how many positionals the shim itself takes.
//! - stdout: provider-shaped hook output, synthesized from the user
//!   script's canonical stdout via the output-translation `jq` program
//!   inlined at codegen time. The program is specific to the event, because
//!   each event has its own output form. Empty when the user script emits
//!   nothing, and on Claude Code also when its answer has no effect on the
//!   event; Cursor then gets `{}`. A skip prints `{}` on either host,
//!   because Cursor's `failClosed` counts a hook that prints nothing as
//!   failed. On Claude Code, an empty object carries no decision.
//! - exit code: passthrough of the user script's exit code; never altered
//!   by the shim itself except for the errors below. A skip runs no script,
//!   and exits 0.
//! - stderr: passthrough of the user script's stderr; pre-flight errors
//!   from the shim emit `agentspec:`-prefixed messages.
//!
//! ## Pre-flight error exits
//!
//! - `jq` missing on `PATH` → exit 1 with a `brew install jq` hint.
//! - `$1` empty or not executable → exit 1 with the supplied path.
//!
//! ## Translation-failure exits
//!
//! - Provider stdin empty or not valid JSON (input-`jq` prints nothing or
//!   exits non-zero) → exit 1
//!   with an `agentspec:`-prefixed stderr line, before the user script is
//!   run. Surfaces malformed provider payloads loudly rather than letting
//!   them propagate as a silently-corrupt canonical payload. A `--mcp`
//!   selection that is not valid JSON takes the same exit, and so does a
//!   hook input that names no tool when the option is given.
//! - User script stdout not valid canonical JSON (output-`jq` exits
//!   non-zero) → exit 1 with an `agentspec:`-prefixed stderr line,
//!   overriding the user script's own exit code. Surfaces user-script
//!   output-format bugs loudly rather than letting them appear as "hook
//!   silently emitted nothing" to the provider runtime.

use super::answer_route::{AnswerRoute, AskForm, ContextForm, DenyForm, ReasonReader};
use super::{
    BRACED_CONTEXT_HEADING, CURSOR_FOLLOW_UP_LIMIT, ProviderName, SCHEMA_VERSION,
    STOP_DENY_WITHOUT_REASON, TOOL_DENY_WITHOUT_REASON, answer_route_for,
};
use crate::spec::HookEvent;

/// Render a complete POSIX shell shim for the given (`provider`, `event`)
/// pair.
///
/// The returned string is a complete shell script suitable for writing to
/// disk with executable permissions. It is self-contained: aside from `sh`
/// and `jq` on `PATH`, and a user-supplied hook script, the shim has no
/// runtime dependencies. The script is the shim's first argument, after
/// `--mcp` and its selection when those are given.
///
/// Every shim carries both Claude and Cursor jq dialects and selects the
/// correct pair at runtime via `cursor_version` field detection. The
/// `provider` argument determines only the banner comment (which
/// provider's plugin tree this shim was compiled into).
///
/// Codegen is deterministic — calling this with the same arguments always
/// produces byte-identical output, which is what makes snapshot tests
/// meaningful as a drift detector.
pub fn shim_script(provider: ProviderName, event: HookEvent) -> String {
    let plugin_provider = provider.wire_name();
    let event_snake = event.snake_case();
    let claude_in = claude_input_jq(event);
    let cursor_in = cursor_input_jq(event);
    let claude_out = output_jq_program(ProviderName::Claude, event);
    let cursor_out = output_jq_program(ProviderName::Cursor, event);
    let (mcp_option, mcp_jq_arg, mcp_skip) = if event.is_tool_event() {
        (MCP_OPTION, MCP_JQ_ARG, MCP_SKIP)
    } else {
        ("", "", "")
    };
    let log_tag_init = r#"LOG_TAG="agentspec [$HOOK_ID]""#.to_string();

    // String replacement (not `format!`) so the embedded `jq` programs need
    // no `{{` / `}}` escaping for their literal `{` / `}` braces.
    //
    // Order matters: insert the jq programs first (they themselves contain
    // `__SCHEMA_VERSION__` placeholders), then substitute the literal
    // tokens last so the placeholder substitution reaches into the
    // freshly-inserted jq program text.
    SHIM_TEMPLATE
        .replace("__CLAUDE_INPUT_JQ__", &claude_in)
        .replace("__CURSOR_INPUT_JQ__", &cursor_in)
        .replace("__CLAUDE_OUTPUT_JQ__", &claude_out)
        .replace("__CURSOR_OUTPUT_JQ__", &cursor_out)
        .replace("__MCP_OPTION__", mcp_option)
        .replace("__MCP_JQ_ARG__", mcp_jq_arg)
        .replace("__MCP_SKIP__", mcp_skip)
        .replace("__LOG_TAG_INIT__", &log_tag_init)
        .replace("__PLUGIN_PROVIDER__", plugin_provider)
        .replace("__EVENT_SNAKE__", event_snake)
        .replace("__SCHEMA_VERSION__", SCHEMA_VERSION)
}

const SHIM_TEMPLATE: &str = r#"#!/usr/bin/env sh
# agentspec-generated shim: __PLUGIN_PROVIDER__ __EVENT_SNAKE__
# schema_version: __SCHEMA_VERSION__
# DO NOT EDIT — regenerate via `agentspec compile`.

__MCP_OPTION__HOOK_ID="${2:-}"
__LOG_TAG_INIT__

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
    INPUT_JQ='__CURSOR_INPUT_JQ__'
    OUTPUT_JQ='__CURSOR_OUTPUT_JQ__'
else
    _detected=claude
    INPUT_JQ='__CLAUDE_INPUT_JQ__'
    OUTPUT_JQ='__CLAUDE_OUTPUT_JQ__'
fi
# Logs argument count, not the argument values themselves — unlike
# raw_input/canonical_input below, which log the full payload. Argument
# values may carry secrets a hooks.toml author did not intend to persist
# to a log file.
_alog "event=__EVENT_SNAKE__ provider=$_detected argc=$#"

CANONICAL=$(printf '%s' "$RAW" | jq -c --arg hook_id "$HOOK_ID"__MCP_JQ_ARG__ "$INPUT_JQ")
JQ_INPUT_EXIT=$?
# jq exits 0 and prints nothing when stdin holds no value at all.
if [ "$JQ_INPUT_EXIT" -ne 0 ] || [ -z "$CANONICAL" ]; then
    _alog "error: input translation failed"
    printf '%s: input translation failed (jq exited %s); provider stdin is not valid JSON or did not match the expected shape\n' "$LOG_TAG" "$JQ_INPUT_EXIT" >&2
    exit 1
fi
__MCP_SKIP___alog "canonical_input"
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
"#;

// The three fragments that only a tool event's shim holds. One placed before
// other text ends in a line break, so an empty one leaves no blank line.

const MCP_OPTION: &str = r#"# The calls this hook's `mcp` table covers, or null for an entry without one.
MCP=null
if [ "$1" = "--mcp" ]; then
    MCP="${2:-}"
    shift
    [ "$#" -gt 0 ] && shift
fi

"#;

const MCP_JQ_ARG: &str = r#" --argjson mcp "$MCP""#;

const MCP_SKIP: &str = r#"case "$CANONICAL" in
    '{"mcp_skip":'*)
        _alog "skipped: this hook's mcp table does not cover the called tool"
        _alog "$CANONICAL"
        # Cursor's failClosed counts a hook that prints nothing as failed.
        printf '{}\n'
        exit 0
        ;;
esac
"#;

fn claude_input_jq(event: HookEvent) -> String {
    let program = match event {
        HookEvent::PreToolUse => CLAUDE_PRE_TOOL_USE_IN,
        HookEvent::PostToolUse => CLAUDE_POST_TOOL_USE_IN,
        HookEvent::PostToolUseFailure => CLAUDE_POST_TOOL_USE_FAILURE_IN,
        HookEvent::SessionStart => CLAUDE_ENVELOPE_IN_SESSION_START,
        HookEvent::SessionEnd => CLAUDE_ENVELOPE_IN_SESSION_END,
        HookEvent::Stop => CLAUDE_ENVELOPE_IN_STOP,
        HookEvent::PreCompact => CLAUDE_ENVELOPE_IN_PRE_COMPACT,
        HookEvent::SubagentStart => CLAUDE_ENVELOPE_IN_SUBAGENT_START,
        HookEvent::SubagentStop => CLAUDE_ENVELOPE_IN_SUBAGENT_STOP,
        HookEvent::UserPromptSubmit => CLAUDE_USER_PROMPT_SUBMIT_IN,
    };
    with_mcp_check(ProviderName::Claude, event, program)
}

fn cursor_input_jq(event: HookEvent) -> String {
    let program = match event {
        HookEvent::PreToolUse => CURSOR_PRE_TOOL_USE_IN,
        HookEvent::PostToolUse => CURSOR_POST_TOOL_USE_IN,
        HookEvent::PostToolUseFailure => CURSOR_POST_TOOL_USE_FAILURE_IN,
        HookEvent::SessionStart => CURSOR_ENVELOPE_IN_SESSION_START,
        HookEvent::SessionEnd => CURSOR_ENVELOPE_IN_SESSION_END,
        HookEvent::Stop => CURSOR_ENVELOPE_IN_STOP,
        HookEvent::PreCompact => CURSOR_ENVELOPE_IN_PRE_COMPACT,
        HookEvent::SubagentStart => CURSOR_ENVELOPE_IN_SUBAGENT_START,
        HookEvent::SubagentStop => CURSOR_ENVELOPE_IN_SUBAGENT_STOP,
        HookEvent::UserPromptSubmit => CURSOR_USER_PROMPT_SUBMIT_IN,
    };
    with_mcp_check(ProviderName::Cursor, event, program)
}

/// `program`, preceded on a tool event by the check that the entry's selection
/// covers the call. A covered call adds its two fields to the program's result.
fn with_mcp_check(host: ProviderName, event: HookEvent, program: &str) -> String {
    if !event.is_tool_event() {
        return program.to_string();
    }
    let check = MCP_CHECK_IN.replace("__HOST__", host.wire_name());
    format!("{check}{program}\n+ $call end")
}

#[cfg(test)]
fn input_jq_program(provider: ProviderName, event: HookEvent) -> String {
    match provider {
        ProviderName::Claude => claude_input_jq(event),
        ProviderName::Cursor => cursor_input_jq(event),
    }
}

/// Binds the hook input to `$hook` and yields the script's one answer, or
/// nothing for output that is only whitespace. A provider reads one object, so
/// a deny printed beside another value could be lost.
const READ_HOOK_AND_OUTPUT: &str = r#"input as $hook | [inputs] | (if length > 1 then error("the script printed more than one JSON value") else .[] end) | "#;

const CANONICAL_OUTPUT_VALIDATE: &str = r#"(if type != "object" then error("expected JSON object, got " + type) else . end) | (([keys[] | select(. as $k | ["schema_version","permission_decision","decision_reason","user_facing_message","additional_context","updated_input"] | index($k) | not)]) as $u | if ($u | length) > 0 then error("unrecognized canonical output fields: " + ($u | join(", "))) else . end) | "#;

/// Rejects a value the canonical schema does not allow, as `CanonicalOutput`'s
/// types do. Unchecked, a misspelled `deny` would have no effect and no error.
const CANONICAL_OUTPUT_VALIDATE_VALUES: &str = r#"(. as $output | [
    (.permission_decision | select(. != null and . != "allow" and . != "deny" and . != "ask") | "permission_decision must be \"allow\", \"deny\", or \"ask\""),
    ("schema_version", "decision_reason", "user_facing_message", "additional_context" | select($output[.] | type | . != "null" and . != "string") | . + " must be a string"),
    (.updated_input | select(type != "null" and type != "object") | "updated_input must be an object")
  ] as $invalid | if ($invalid | length) > 0 then error("invalid canonical output values: " + ($invalid | join("; "))) else . end) | "#;

/// The program that turns a hook's input and its script's output, read from
/// one stream in that order, into what `provider` receives on `event`.
fn output_jq_program(provider: ProviderName, event: HookEvent) -> String {
    let route = answer_route_for(provider, event);
    let transform = match provider {
        ProviderName::Claude => claude_output_jq(event, route),
        ProviderName::Cursor => cursor_output_jq(route),
    };
    format!(
        "{READ_HOOK_AND_OUTPUT}{CANONICAL_OUTPUT_VALIDATE}{CANONICAL_OUTPUT_VALIDATE_VALUES}{transform}"
    )
}

/// Mirrors `to_claude_stdout`.
fn claude_output_jq(event: HookEvent, route: AnswerRoute) -> String {
    let deny_fields = match route.deny {
        DenyForm::Permission => {
            return CLAUDE_PERMISSION_OUT.replace("__EVENT_PASCAL__", event.pascal_case());
        }
        DenyForm::Block => CLAUDE_BLOCK_FIELDS,
        DenyForm::StopPrompt | DenyForm::FollowUp | DenyForm::AsContext | DenyForm::Ignored => "",
    };
    let context_field = match route.context {
        ContextForm::SummaryInstructions => {
            let texts = answer_texts_jq(route.reason_reader);
            let transform =
                CLAUDE_SUMMARY_OUT.replace("__BRACED_CONTEXT_HEADING__", BRACED_CONTEXT_HEADING);
            return format!("{texts}{transform}");
        }
        ContextForm::AdditionalContext => CLAUDE_CONTEXT_FIELD,
        ContextForm::FollowUp | ContextForm::Ignored => "",
    };
    if deny_fields.is_empty() && context_field.is_empty() {
        return "empty".to_string();
    }
    let texts = answer_texts_jq(route.reason_reader);
    let context_field = context_field.replace("__EVENT_PASCAL__", event.pascal_case());
    let deny = if deny_fields.is_empty() {
        ""
    } else {
        "| (.permission_decision == \"deny\") as $deny\n"
    };
    format!(
        "{texts}{deny}| {{\n{deny_fields}{context_field}  }}\n| with_entries(select(.value != null)) | select(length > 0)"
    )
}

/// Mirrors `to_cursor_stdout`.
fn cursor_output_jq(route: AnswerRoute) -> String {
    if route.reason_reader == Some(ReasonReader::Both) {
        return CURSOR_PERMISSION_OUT.to_string();
    }
    let texts = answer_texts_jq(route.reason_reader);
    match route.deny {
        DenyForm::Permission => {
            let decision = match route.ask {
                AskForm::Permission => ".permission_decision",
                AskForm::AsDeny => {
                    r#"(if .permission_decision == "ask" then "deny" else .permission_decision end)"#
                }
                AskForm::Ignored => {
                    r#"(if .permission_decision == "ask" then null else .permission_decision end)"#
                }
            };
            let transform = CURSOR_ONE_SLOT_PERMISSION_OUT.replace("__DECISION__", decision);
            format!("{texts}{transform}")
        }
        DenyForm::StopPrompt => format!("{texts}{CURSOR_STOP_PROMPT_OUT}"),
        DenyForm::FollowUp => {
            let message = CURSOR_MESSAGE.replace("__WITHOUT_REASON__", STOP_DENY_WITHOUT_REASON);
            let transform =
                CURSOR_FOLLOW_UP_OUT.replace("__LIMIT__", &CURSOR_FOLLOW_UP_LIMIT.to_string());
            format!("{texts}{message}{transform}")
        }
        DenyForm::AsContext => {
            let message = CURSOR_MESSAGE.replace("__WITHOUT_REASON__", TOOL_DENY_WITHOUT_REASON);
            format!("{texts}{message}{CURSOR_AS_CONTEXT_OUT}")
        }
        DenyForm::Block | DenyForm::Ignored => match route.context {
            ContextForm::AdditionalContext => format!("{texts}{CURSOR_CONTEXT_OUT}"),
            ContextForm::SummaryInstructions | ContextForm::FollowUp | ContextForm::Ignored => {
                if route.shows_user_message {
                    CURSOR_USER_MESSAGE_OUT.to_string()
                } else {
                    "{}".to_string()
                }
            }
        },
    }
}

/// Bind `$reason`, chosen by who reads it, and `$context`. An empty string
/// counts as no text. A route that ignores a deny gets no `$reason`.
fn answer_texts_jq(reader: Option<ReasonReader>) -> String {
    let order = match reader {
        Some(ReasonReader::Agent) => Some(".decision_reason, .user_facing_message"),
        Some(ReasonReader::User) => Some(".user_facing_message, .decision_reason"),
        Some(ReasonReader::Both) | None => None,
    };
    let reason = order
        .map(|order| format!("(first(({order}) | text) // null) as $reason\n| "))
        .unwrap_or_default();
    format!(
        "def text: select(. != null and . != \"\");\n{reason}(first(.additional_context | text) // null) as $context\n"
    )
}

// ---------------------------------------------------------------------------
// Input-translation jq programs (per `(ProviderName, HookEvent)` pair).
//
// Each emits the canonical envelope (`schema_version`, `provider`, `event`,
// `hook_id`, `session_id`, `agent_id`, `cwd`, `transcript_path`) plus the
// event-specific fields plus a verbatim `provider_raw`. Field set is in
// lock-step with `CanonicalInput` and `CanonicalInputBody` in
// `src/hooks_canonical.rs`.

/// Mirrors `McpSelection::call`. It is part of the input program because a jq
/// run of its own would add a process to every call of such a hook.
const MCP_CHECK_IN: &str = r#"def mcp_call($host):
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
(if $mcp == null then {} else mcp_call("__HOST__") end) as $call
| if $call | has("mcp_skip") then $call else
"#;

const CLAUDE_PRE_TOOL_USE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "pre_tool_use",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  tool_name: .tool_name,
  tool_use_id: (.tool_use_id // ""),
  tool_input: .tool_input,
  provider_raw: .
}"#;

const CLAUDE_POST_TOOL_USE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "post_tool_use",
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
}"#;

const CLAUDE_POST_TOOL_USE_FAILURE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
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
}"#;

// Claude events with no tool or prompt fields. The two stop events add
// `stop_hook_active`; the others differ only in the `event` literal. Keep
// distinct constants so the snapshot diff is per-event when changes land.

const CLAUDE_ENVELOPE_IN_SESSION_START: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "session_start",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CLAUDE_ENVELOPE_IN_SESSION_END: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "session_end",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CLAUDE_ENVELOPE_IN_STOP: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "stop",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  stop_hook_active: (.stop_hook_active == true),
  provider_raw: .
}"#;

const CLAUDE_ENVELOPE_IN_PRE_COMPACT: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "pre_compact",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CLAUDE_ENVELOPE_IN_SUBAGENT_START: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "subagent_start",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CLAUDE_ENVELOPE_IN_SUBAGENT_STOP: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "subagent_stop",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  stop_hook_active: (.stop_hook_active == true),
  provider_raw: .
}"#;

const CLAUDE_USER_PROMPT_SUBMIT_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "claude",
  event: "user_prompt_submit",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: .session_id,
  agent_id: .agent_id,
  cwd: .cwd,
  transcript_path: .transcript_path,
  prompt: (.prompt // ""),
  provider_raw: .
}"#;

// Cursor input translation — `session_id` and `agent_id` follow `cursor_ids`
// in `src/hooks_canonical.rs`, and `cwd` comes from `workspace_roots[0]`. See
// `from_cursor` in `src/hooks_canonical.rs` for the Rust ref impl that this
// must match semantically (key ordering may differ) on shared fixtures.

const CURSOR_PRE_TOOL_USE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "pre_tool_use",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  tool_name: .tool_name,
  tool_use_id: (.tool_use_id // ""),
  tool_input: .tool_input,
  provider_raw: .
}"#;

const CURSOR_POST_TOOL_USE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "post_tool_use",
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
}"#;

const CURSOR_POST_TOOL_USE_FAILURE_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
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
}"#;

const CURSOR_ENVELOPE_IN_SESSION_START: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "session_start",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CURSOR_ENVELOPE_IN_SESSION_END: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "session_end",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CURSOR_ENVELOPE_IN_STOP: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "stop",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  stop_hook_active: ((.loop_count | type) == "number" and .loop_count > 0),
  provider_raw: .
}"#;

const CURSOR_ENVELOPE_IN_PRE_COMPACT: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "pre_compact",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CURSOR_ENVELOPE_IN_SUBAGENT_START: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "subagent_start",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_conversation_id // .conversation_id),
  agent_id: .subagent_id,
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  provider_raw: .
}"#;

const CURSOR_ENVELOPE_IN_SUBAGENT_STOP: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "subagent_stop",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_conversation_id // .conversation_id),
  agent_id: (.child_conversation_id // .subagent_id),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  stop_hook_active: ((.loop_count | type) == "number" and .loop_count > 0),
  provider_raw: .
}"#;

const CURSOR_USER_PROMPT_SUBMIT_IN: &str = r#"{
  schema_version: "__SCHEMA_VERSION__",
  provider: "cursor",
  event: "user_prompt_submit",
  hook_id: (if $hook_id == "" then null else $hook_id end),
  session_id: (.parent_agent_id // .conversation_id),
  agent_id: (if .parent_agent_id then .conversation_id else null end),
  cwd: .workspace_roots[0],
  transcript_path: .transcript_path,
  prompt: (.prompt // ""),
  provider_raw: .
}"#;

// ---------------------------------------------------------------------------
// Output-translation jq programs.
//
// Each event has its own form on each provider, which `answer_route` names, so
// a program is built per `(ProviderName, HookEvent)` pair from the parts below.
// Every part mirrors a branch of `to_claude_stdout` or `to_cursor_stdout` in
// `src/hooks_canonical.rs`, and the parity tests hold the two together. An
// answer the event cannot carry out is left out, and null fields are dropped,
// so the provider never sees a field it would ignore or reject.
//
// A part that starts with `|` follows the bindings of `answer_texts_jq`.

// `(.decision_reason // .user_facing_message)`: Claude Code has one reason slot
// here, read by the agent. An empty string counts as a reason.
const CLAUDE_PERMISSION_OUT: &str = r#"{
  hookSpecificOutput: ({
    hookEventName: "__EVENT_PASCAL__",
    permissionDecision: .permission_decision,
    permissionDecisionReason: (.decision_reason // .user_facing_message),
    additionalContext: .additional_context,
    updatedInput: .updated_input
  } | with_entries(select(.value != null)))
} | select((.hookSpecificOutput | length) > 1)"#;

const CLAUDE_BLOCK_FIELDS: &str = r#"    decision: (if $deny then "block" else null end),
    reason: (if $deny then $reason else null end),
"#;

const CLAUDE_CONTEXT_FIELD: &str = r#"    hookSpecificOutput: (if $context then {hookEventName: "__EVENT_PASCAL__", additionalContext: $context} else null end)
"#;

const CLAUDE_SUMMARY_OUT: &str = r#"| if .permission_decision == "deny" then
    {decision: "block", reason: $reason} | with_entries(select(.value != null))
  elif $context == null then empty
  elif ([$context | explode[] | select(. > 32)][0] == 123) then "__BRACED_CONTEXT_HEADING__\n" + $context
  else $context end"#;

const CURSOR_PERMISSION_OUT: &str = r"{
  permission: .permission_decision,
  agent_message: .decision_reason,
  user_message: .user_facing_message,
  additional_context: .additional_context,
  updated_input: .updated_input
} | with_entries(select(.value != null))";

const CURSOR_ONE_SLOT_PERMISSION_OUT: &str = r#"| __DECISION__ as $decision
| {
    permission: $decision,
    user_message: (if $decision == "deny" then $reason else null end)
  }
| with_entries(select(.value != null))"#;

const CURSOR_STOP_PROMPT_OUT: &str = r#"| (.permission_decision == "deny") as $deny
| {
    continue: (if $deny then false else null end),
    user_message: (if $deny then $reason else null end),
    additional_context: $context
  }
| with_entries(select(.value != null))"#;

const CURSOR_MESSAGE: &str = r#"| ([(if .permission_decision == "deny" then $reason // "__WITHOUT_REASON__" else null end), $context]
    | map(select(. != null)) | join("\n\n")) as $message
"#;

// The type check comes first because `null < 5` is true in jq.
const CURSOR_FOLLOW_UP_OUT: &str = r#"| if $message != "" and $hook.status == "completed" and ($hook.loop_count | type) == "number" and $hook.loop_count < __LIMIT__
  then {followup_message: $message} else {} end"#;

const CURSOR_AS_CONTEXT_OUT: &str =
    r#"| if $message != "" then {additional_context: $message} else {} end"#;

const CURSOR_CONTEXT_OUT: &str = r"| if $context then {additional_context: $context} else {} end";

const CURSOR_USER_MESSAGE_OUT: &str = r#"{user_message: .user_facing_message}
| with_entries(select(.value != null and .value != ""))"#;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::{Command, Output, Stdio};

    use serde_json::Value;

    use super::*;
    use crate::hooks_canonical::mcp_selection::{McpCandidate, McpSelection};
    use crate::hooks_canonical::{CanonicalInput, CanonicalOutput, PermissionDecision};
    use crate::mcp::{McpToolName, McpToolNames};
    use crate::spec::McpTools;

    // ------------------------------------------------------------------
    // Content spot-checks: cheap structural assertions that the generated
    // shim contains the expected literals. Full byte-level coverage lives
    // in the snapshot tests under `tests/shim_snapshot.rs`.

    #[test]
    fn shim_contains_jq_guard_and_passthrough() {
        let s = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        assert!(s.starts_with("#!/usr/bin/env sh"));
        assert!(s.contains("command -v jq"));
        assert!(s.contains(r#"exit "$USER_EXIT""#));
    }

    #[test]
    fn shim_banner_names_provider_and_event() {
        let s = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        assert!(s.contains("agentspec-generated shim: claude pre_tool_use"));
        assert!(s.contains("schema_version: 1.4.0"));
    }

    #[test]
    fn cursor_shim_provider_literal() {
        let s = shim_script(ProviderName::Cursor, HookEvent::PreToolUse);
        // Both providers' input jq programs are embedded for cross-host detection.
        assert!(s.contains(r#"provider: "cursor""#));
        assert!(s.contains(r#"provider: "claude""#));
        assert!(s.contains(r#"event: "pre_tool_use""#));
        // Banner identifies the plugin provider.
        assert!(s.contains("agentspec-generated shim: cursor pre_tool_use"));
    }

    #[test]
    fn claude_shim_provider_literal() {
        let s = shim_script(ProviderName::Claude, HookEvent::SessionStart);
        assert!(s.contains(r#"provider: "claude""#));
        assert!(s.contains(r#"provider: "cursor""#));
        assert!(s.contains(r#"event: "session_start""#));
        assert!(s.contains("agentspec-generated shim: claude session_start"));
    }

    #[test]
    fn output_jq_embeds_hook_event_name_pascal() {
        let s = shim_script(ProviderName::Claude, HookEvent::UserPromptSubmit);
        assert!(s.contains(r#"hookEventName: "UserPromptSubmit""#));
    }

    #[test]
    fn output_includes_log_tag() {
        let s = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        assert!(s.contains(r#"LOG_TAG="agentspec [$HOOK_ID]""#));
    }

    #[test]
    fn no_unresolved_placeholders_in_any_generated_shim() {
        // Regression guard: every codegen placeholder must be substituted
        // by the time `shim_script` returns. A previous version of the
        // chained `String::replace` ordering left `__SCHEMA_VERSION__`
        // unresolved inside the inserted jq programs because the literal
        // substitution ran before the jq-program insertion.
        //
        // The check scans for any `__WORD__` substring (uppercase letters
        // or underscores between double-underscores) rather than a
        // hard-coded list, so future placeholder additions are caught
        // automatically. No `__`-prefixed identifiers appear legitimately
        // in the generated shim today.
        let events = [
            HookEvent::PreToolUse,
            HookEvent::PostToolUse,
            HookEvent::PostToolUseFailure,
            HookEvent::SessionStart,
            HookEvent::SessionEnd,
            HookEvent::Stop,
            HookEvent::PreCompact,
            HookEvent::SubagentStart,
            HookEvent::SubagentStop,
            HookEvent::UserPromptSubmit,
        ];
        for provider in [ProviderName::Claude, ProviderName::Cursor] {
            for event in events {
                let s = shim_script(provider, event);
                if let Some(placeholder) = find_placeholder(&s) {
                    panic!("unresolved placeholder `{placeholder}` in {provider:?}/{event:?} shim");
                }
            }
        }
    }

    /// Find the first `__WORD__` substring in `s`, if any (WORD is one or
    /// more uppercase ASCII letters or underscores).
    fn find_placeholder(s: &str) -> Option<&str> {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i + 4 <= bytes.len() {
            if bytes[i] == b'_' && bytes[i + 1] == b'_' {
                let body_start = i + 2;
                let mut j = body_start;
                while j < bytes.len() && (bytes[j].is_ascii_uppercase() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > body_start && j + 1 < bytes.len() && bytes[j] == b'_' && bytes[j + 1] == b'_'
                {
                    return Some(&s[i..j + 2]);
                }
            }
            i += 1;
        }
        None
    }

    #[test]
    fn deterministic_codegen() {
        // Two calls with the same inputs must produce byte-identical
        // output — this is what makes snapshot tests meaningful as a
        // drift detector.
        let a = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        let b = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        assert_eq!(a, b);
    }

    // ------------------------------------------------------------------
    // End-to-end exec tests: write the generated shim to a temp dir, mark
    // executable, exec via `sh` with synthesized provider-shaped stdin and
    // a no-op or assertion-bearing user script. Each test exercises a
    // different leg of the shim's runtime contract.
    //
    // These require `jq` on the test host. If `jq` is missing the tests
    // gracefully skip; CI hosts must have `jq` installed.

    fn jq_available() -> bool {
        match Command::new("jq")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) if status.success() => true,
            Ok(status) => {
                // jq is on PATH but `--version` returned non-zero — broken
                // install. Warn so the silent skip doesn't hide a real
                // problem on the test host.
                eprintln!(
                    "warning: `jq --version` exited with status {} — jq appears broken; e2e shim tests will skip",
                    status.code().unwrap_or(-1),
                );
                false
            }
            Err(_) => false,
        }
    }

    /// Whether `dash` is on `PATH`. `dash` treats `shift` as a special
    /// builtin: `shift` past `$#` aborts the whole script rather than
    /// merely setting a non-zero status, unlike bash/zsh (including
    /// macOS's bash-as-`/bin/sh`). The guarded shift in the shim template
    /// exists specifically for this — a test that only ever exercises
    /// `/bin/sh` cannot pin it on a host where `/bin/sh` isn't dash.
    fn dash_available() -> bool {
        match Command::new("dash")
            .arg("-c")
            .arg(":")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Ok(status) => status.success(),
            Err(_) => false,
        }
    }

    fn write_shim(
        dir: &std::path::Path,
        provider: ProviderName,
        event: HookEvent,
    ) -> std::path::PathBuf {
        let path = dir.join(format!(
            "shim_{}_{}.sh",
            provider.wire_name(),
            event.snake_case()
        ));
        let body = shim_script(provider, event);
        std::fs::write(&path, body).expect("write shim");
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            perms.set_mode(0o755);
        }
        std::fs::set_permissions(&path, perms).expect("chmod shim");
        path
    }

    fn write_user_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write user script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).expect("chmod user script");
        }
        path
    }

    fn exec_shim_with_stdin(
        shim: &std::path::Path,
        user_script: &std::path::Path,
        stdin: &str,
    ) -> (i32, String, String) {
        exec_shim_with_env(shim, user_script, stdin, &[])
    }

    fn exec_shim_with_env(
        shim: &std::path::Path,
        user_script: &std::path::Path,
        stdin: &str,
        env: &[(&str, &str)],
    ) -> (i32, String, String) {
        exec_shim_under("sh", shim, user_script, stdin, env)
    }

    fn exec_shim_under(
        shell: &str,
        shim: &std::path::Path,
        user_script: &std::path::Path,
        stdin: &str,
        env: &[(&str, &str)],
    ) -> (i32, String, String) {
        exec_shim_argv(shell, shim, &[path_arg(user_script)], stdin, env)
    }

    /// Like `exec_shim_with_env`, but passes the hook id `hook-id` as
    /// argv\[2\] and appends `args` after it — the shape a parameterized
    /// `hooks.toml` entry produces.
    fn exec_shim_with_args(
        shim: &std::path::Path,
        user_script: &std::path::Path,
        stdin: &str,
        args: &[&str],
    ) -> (i32, String, String) {
        let argv = [&[path_arg(user_script), "hook-id"], args].concat();
        exec_shim_argv("sh", shim, &argv, stdin, &[])
    }

    /// Run the shim under `shell` with exactly `argv`.
    fn exec_shim_argv(
        shell: &str,
        shim: &std::path::Path,
        argv: &[&str],
        stdin: &str,
        env: &[(&str, &str)],
    ) -> (i32, String, String) {
        let mut cmd = Command::new(shell);
        cmd.arg(shim)
            .args(argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().expect("spawn shim");
        {
            use std::io::Write;
            let mut child_stdin = child.stdin.take().expect("child stdin");
            // A shim that stops before it reads its input closes the pipe.
            if let Err(e) = child_stdin.write_all(stdin.as_bytes()) {
                assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "write stdin: {e}");
            }
        }
        let out = child.wait_with_output().expect("wait shim");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    fn path_arg(path: &std::path::Path) -> &str {
        path.to_str().expect("test paths are UTF-8")
    }

    #[test]
    fn e2e_claude_pre_tool_use_user_script_sees_canonical_stdin() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        // User script asserts canonical fields and exits 0 on match, 7 on mismatch.
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
jq -e '.session_id == "sess-abc" and .tool_name == "Bash" and .event == "pre_tool_use"' > /dev/null || exit 7
exit 0
"#,
        );
        let provider_stdin = r#"{"session_id":"sess-abc","cwd":"/p","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "exit code; stderr={stderr}");
    }

    #[test]
    fn e2e_claude_pre_tool_use_deny_translates_to_hook_specific_output() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"deny","decision_reason":"blocked"}'
"#,
        );
        let provider_stdin = r#"{"session_id":"sess-abc","cwd":"/p","tool_name":"Bash","tool_input":{"command":"ls"}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "exit code; stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "blocked"
        );
    }

    #[test]
    fn e2e_cursor_pre_tool_use_deny_translates_to_flat_output() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"deny","decision_reason":"blocked"}'
"#,
        );
        let provider_stdin = r#"{"cursor_version":"3.2","conversation_id":"conv-1","workspace_roots":["/p"],"tool_name":"shell","tool_input":{"command":"ls"}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "exit code; stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["permission"], "deny");
        assert_eq!(parsed["agent_message"], "blocked");
    }

    #[test]
    fn e2e_exit_code_propagates() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nexit 2\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, _stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 2);
    }

    #[test]
    fn e2e_missing_user_script_exits_one() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let nonexistent = dir.path().join("does-not-exist.sh");
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &nonexistent, provider_stdin);
        assert_eq!(code, 1);
        assert!(stderr.contains("hook script not found"), "stderr={stderr}");
    }

    #[test]
    fn e2e_missing_jq_exits_one() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(dir.path(), "user.sh", "#!/usr/bin/env sh\nexit 0\n");
        // Empty subdirectory used as a jq-less PATH. Setting `PATH=""` is
        // unreliable because POSIX shells substitute a default when PATH
        // is empty or unset; pointing at a real-but-empty directory is the
        // portable way to defeat the `command -v jq` lookup.
        let empty_path_dir = dir.path().join("empty_path");
        std::fs::create_dir(&empty_path_dir).expect("mkdir empty_path");
        let mut child = Command::new("/bin/sh")
            .arg(&shim)
            .arg(&user)
            .env("PATH", &empty_path_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shim");
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().expect("child stdin");
            stdin.write_all(b"{}").expect("write stdin");
        }
        let out = child.wait_with_output().expect("wait shim");
        assert_eq!(out.status.code().unwrap_or(-1), 1);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("jq is required"), "stderr={stderr}");
    }

    #[test]
    fn e2e_malformed_provider_stdin_exits_one_with_translation_error() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(dir.path(), "user.sh", "#!/usr/bin/env sh\nexit 0\n");
        // Provider stdin is not valid JSON — input-jq exits non-zero, the
        // shim surfaces the error and exits 1 before running the user
        // script. Asserts the documented translation-failure exit path.
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, "this is not json");
        assert_eq!(code, 1, "stdout={stdout} stderr={stderr}");
        assert!(
            stderr.contains("input translation failed"),
            "stderr={stderr}"
        );
    }

    #[test]
    fn e2e_empty_provider_stdin_exits_one_before_the_script_runs() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ntouch \"$(dirname \"$0\")/ran\"\nprintf '%s' '{\"permission_decision\":\"deny\"}'\n",
        );
        for stdin in ["", " \n"] {
            let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, stdin);
            assert_eq!(code, 1, "{stdin:?}: stdout={stdout} stderr={stderr}");
            assert_eq!(stdout, "", "{stdin:?}");
            assert!(
                stderr.contains("input translation failed"),
                "{stdin:?}: stderr={stderr}"
            );
            assert!(!dir.path().join("ran").exists(), "{stdin:?}: script ran");
        }
    }

    #[test]
    fn e2e_user_script_emits_invalid_json_exits_one() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        // User script emits non-JSON on stdout; output-jq fails and shim
        // exits 1, overriding the user script's exit code.
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nprintf '%s' 'this is not canonical json'\n",
        );
        let provider_stdin = r#"{"cursor_version":"3.2","conversation_id":"c","workspace_roots":["/p"],"tool_name":"shell","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 1, "stderr={stderr}");
        assert!(
            stderr.contains("output translation failed"),
            "stderr={stderr}"
        );
    }

    #[test]
    fn e2e_large_stdin_payload() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nexit 0\n",
        );
        // ~1 MB of payload via a long string field — stays well within
        // POSIX shell variable size limits on macOS/Linux. The test
        // depends on `jq` actively draining its stdin from the parent
        // pipe; a future input-jq program that buffered all of stdin
        // before reading could deadlock the parent's blocking write here.
        let big = "x".repeat(1_000_000);
        let provider_stdin = format!(
            r#"{{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{{"data":"{big}"}}}}"#,
        );
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, &provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    // ------------------------------------------------------------------
    // Rust-vs-jq parity tests: for each `(ProviderName, HookEvent)` pair,
    // run both the Rust ref impl in `src/hooks_canonical.rs` and the
    // generated shim's input-jq program over a shared fixture, and assert
    // the canonical JSON outputs are semantically equivalent (key order
    // ignored; `serde_json`'s default `BTreeMap` and jq's insertion-order
    // construction differ in byte form but produce identical `Value`).

    /// Run an input program for an entry without a `--mcp` option.
    fn run_input_jq(program: &str, stdin: &str, hook_id: &str) -> Value {
        run_input_jq_with_mcp(program, stdin, hook_id, "null")
    }

    /// Run an input program, binding `$hook_id` and `$mcp` the way the shim's
    /// input translation does — jq rejects a program naming an unbound
    /// variable.
    fn run_input_jq_with_mcp(program: &str, stdin: &str, hook_id: &str, mcp: &str) -> Value {
        let out = run_jq(
            &[
                "-c",
                "--arg",
                "hook_id",
                hook_id,
                "--argjson",
                "mcp",
                mcp,
                program,
            ],
            stdin,
        );
        assert!(
            out.status.success(),
            "jq failed: stderr={}, program={program}",
            String::from_utf8_lossy(&out.stderr),
        );
        serde_json::from_slice(&out.stdout).expect("parse jq output")
    }

    /// Run an output program over the stream the shim's output step feeds it.
    fn run_output_jq(program: &str, hook_input: &str, script_output: &str) -> Output {
        run_jq(
            &["-crn", program],
            &format!("{hook_input}\n{script_output}\n"),
        )
    }

    fn run_jq(args: &[&str], stdin: &str) -> Output {
        let mut child = Command::new("jq")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn jq");
        {
            use std::io::Write;
            let mut s = child.stdin.take().expect("jq stdin");
            s.write_all(stdin.as_bytes()).expect("write");
        }
        child.wait_with_output().expect("wait jq")
    }

    fn fixture_for(provider: ProviderName, event: HookEvent) -> &'static str {
        crate::hooks_canonical::provider_fixture(provider, event)
    }

    fn all_pairs() -> Vec<(ProviderName, HookEvent)> {
        let events = [
            HookEvent::PreToolUse,
            HookEvent::PostToolUse,
            HookEvent::PostToolUseFailure,
            HookEvent::SessionStart,
            HookEvent::SessionEnd,
            HookEvent::Stop,
            HookEvent::PreCompact,
            HookEvent::SubagentStart,
            HookEvent::SubagentStop,
            HookEvent::UserPromptSubmit,
        ];
        let mut v = Vec::with_capacity(20);
        for p in [ProviderName::Claude, ProviderName::Cursor] {
            for e in events {
                v.push((p, e));
            }
        }
        v
    }

    /// Stop payloads the fixtures do not cover: a repeat stop, and a marker
    /// that is absent or of the wrong type.
    fn stop_payloads() -> Vec<(ProviderName, HookEvent, &'static str)> {
        let payloads = [
            (
                ProviderName::Claude,
                r#"{"session_id":"s","cwd":"/p","stop_hook_active":true}"#,
            ),
            (
                ProviderName::Claude,
                r#"{"session_id":"s","cwd":"/p","stop_hook_active":"true"}"#,
            ),
            (ProviderName::Claude, r#"{"session_id":"s","cwd":"/p"}"#),
            (
                ProviderName::Cursor,
                r#"{"conversation_id":"c","workspace_roots":["/p"],"loop_count":2}"#,
            ),
            (
                ProviderName::Cursor,
                r#"{"conversation_id":"c","workspace_roots":["/p"],"loop_count":"2"}"#,
            ),
            (
                ProviderName::Cursor,
                r#"{"conversation_id":"c","workspace_roots":["/p"],"loop_count":-1}"#,
            ),
            (
                ProviderName::Cursor,
                r#"{"conversation_id":"c","workspace_roots":["/p"]}"#,
            ),
        ];
        [HookEvent::Stop, HookEvent::SubagentStop]
            .into_iter()
            .flat_map(|event| payloads.map(|(provider, raw)| (provider, event, raw)))
            .collect()
    }

    #[test]
    fn parity_input_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        let fixtures = all_pairs()
            .into_iter()
            .map(|(provider, event)| (provider, event, fixture_for(provider, event)));
        for (provider, event, raw) in fixtures.chain(stop_payloads()) {
            for hook_id in ["parity-hook", ""] {
                // Rust reference impl.
                let rust_canonical =
                    CanonicalInput::from_provider_stdin(provider, raw, event, hook_id, None)
                        .unwrap_or_else(|e| {
                            panic!(
                                "Rust failed for {provider:?}/{event:?}/{hook_id:?}, raw={raw}: {e}"
                            )
                        });
                let rust_value: Value =
                    serde_json::to_value(&rust_canonical).expect("serialize Rust canonical");

                // Generated jq.
                let program =
                    input_jq_program(provider, event).replace("__SCHEMA_VERSION__", SCHEMA_VERSION);
                let jq_value = run_input_jq(&program, raw, hook_id);

                assert_eq!(
                    rust_value, jq_value,
                    "parity mismatch for {provider:?}/{event:?}, hook_id={hook_id:?}, raw={raw}:\n  rust={rust_value}\n  jq={jq_value}",
                );
            }
        }
    }

    /// Script outputs that take every branch of the two implementations.
    fn canonical_outputs() -> Vec<CanonicalOutput> {
        type Texts = (
            Option<&'static str>,
            Option<&'static str>,
            Option<&'static str>,
        );
        let output =
            |decision, (for_agent, for_user, context): Texts, updated_input| CanonicalOutput {
                schema_version: SCHEMA_VERSION.to_string(),
                permission_decision: decision,
                decision_reason: for_agent.map(str::to_string),
                user_facing_message: for_user.map(str::to_string),
                additional_context: context.map(str::to_string),
                updated_input,
            };
        let deny = Some(PermissionDecision::Deny);
        let (agent, user) = (Some("for agent"), Some("for user"));
        [
            (None, (None, None, None)),
            (None, (None, None, Some("ctx"))),
            (None, (None, None, Some(""))),
            (None, (None, None, Some("two\nlines, \"quoted\" and it's"))),
            (None, (None, None, Some("{ braced }"))),
            (None, (None, None, Some(" \n\t{ braced }"))),
            (None, (None, user, None)),
            (deny, (None, None, None)),
            (deny, (agent, None, None)),
            (deny, (None, user, None)),
            (deny, (agent, user, None)),
            (deny, (agent, None, Some("ctx"))),
            (deny, (None, None, Some("ctx"))),
            (deny, (Some(""), Some(""), Some(""))),
            (deny, (Some(""), user, None)),
            (Some(PermissionDecision::Allow), (None, None, None)),
            (Some(PermissionDecision::Allow), (agent, None, Some("ctx"))),
            (Some(PermissionDecision::Ask), (None, None, None)),
            (Some(PermissionDecision::Ask), (agent, user, Some("ctx"))),
        ]
        .into_iter()
        .map(|(decision, texts)| output(decision, texts, None))
        .chain([output(
            deny,
            (agent, user, Some("ctx")),
            Some(serde_json::json!({"command": "ls -al"})),
        )])
        .collect()
    }

    /// Hook inputs that decide a follow-up both ways: the fixture, a repeat
    /// stop at the limit, an aborted stop, and one without the two fields.
    fn hook_inputs(provider: ProviderName, event: HookEvent) -> [Value; 4] {
        let fixture: Value =
            serde_json::from_str(fixture_for(provider, event)).expect("parse fixture");
        let with = |status: &str, loop_count: u32| {
            let mut input = fixture.clone();
            input["status"] = status.into();
            input["loop_count"] = loop_count.into();
            input
        };
        let mut without = fixture.clone();
        let fields = without.as_object_mut().expect("fixture is an object");
        fields.remove("status");
        fields.remove("loop_count");
        [
            fixture.clone(),
            with("completed", CURSOR_FOLLOW_UP_LIMIT),
            with("aborted", 0),
            without,
        ]
    }

    /// Hold `provider`'s output program for `event` to the Rust reference over
    /// every sample answer. Text is compared as text, because `pre_compact`
    /// prints plain text on Claude Code; two objects are compared as values,
    /// because the order of their keys may differ.
    fn assert_output_parity(provider: ProviderName, event: HookEvent, hook_input: &Value) {
        let program = output_jq_program(provider, event);
        for out in canonical_outputs() {
            let rust = out
                .to_provider_stdout(provider, event, hook_input)
                .expect("Rust to_provider_stdout");
            let wire = serde_json::to_string(&out).expect("serialize canonical out");
            let run = run_output_jq(&program, &hook_input.to_string(), &wire);
            assert!(
                run.status.success(),
                "jq failed for {provider:?}/{event:?}: stderr={}, program={program}",
                String::from_utf8_lossy(&run.stderr),
            );
            let jq = String::from_utf8(run.stdout).expect("jq prints UTF-8");
            let jq = jq.strip_suffix('\n').unwrap_or(&jq);
            let context = format!("{provider:?}/{event:?}, input={hook_input}, output={wire}");
            if rust.starts_with('{') && jq.starts_with('{') {
                let parse = |text: &str| -> Value {
                    serde_json::from_str(text)
                        .unwrap_or_else(|e| panic!("{text:?} is not JSON for {context}: {e}"))
                };
                assert_eq!(parse(&rust), parse(jq), "output parity for {context}");
            } else {
                assert_eq!(rust, jq, "output parity for {context}");
            }
        }
    }

    #[test]
    fn parity_cursor_ids_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        // A Grok model's launch ID holds a line break.
        let launch = "call-1\nfc_2_0";
        let id_fields = [
            serde_json::json!({}),
            serde_json::json!({ "parent_agent_id": "starter" }),
            serde_json::json!({ "subagent_id": launch }),
            serde_json::json!({ "subagent_id": launch, "child_conversation_id": "child" }),
            serde_json::json!({ "parent_conversation_id": "starter" }),
            serde_json::json!({
                "parent_agent_id": null,
                "subagent_id": null,
                "child_conversation_id": null,
            }),
            serde_json::json!({
                "parent_agent_id": "",
                "subagent_id": "",
                "child_conversation_id": "",
            }),
        ];
        for (provider, event) in all_pairs() {
            if provider != ProviderName::Cursor {
                continue;
            }
            let program =
                input_jq_program(provider, event).replace("__SCHEMA_VERSION__", SCHEMA_VERSION);
            for ids in &id_fields {
                let mut payload = serde_json::json!({
                    "cursor_version": "3.36.4",
                    "conversation_id": "conv",
                    "workspace_roots": ["/p"],
                    "tool_name": "Shell",
                    "tool_use_id": "t1",
                    "tool_input": { "command": "ls" },
                    "tool_output": "{}",
                    "prompt": "hello",
                });
                payload
                    .as_object_mut()
                    .expect("payload is an object")
                    .extend(ids.as_object().expect("ids are an object").clone());
                let raw = payload.to_string();
                let rust_canonical =
                    CanonicalInput::from_provider_stdin(provider, &raw, event, "parity-hook", None)
                        .unwrap_or_else(|e| panic!("Rust failed for {event:?} with {ids}: {e}"));
                let rust_value: Value =
                    serde_json::to_value(&rust_canonical).expect("serialize Rust canonical");
                let jq_value = run_input_jq(&program, &raw, "parity-hook");
                assert_eq!(
                    rust_value, jq_value,
                    "parity mismatch for {event:?} with {ids}:\n  rust={rust_value}\n  jq={jq_value}",
                );
            }
        }
    }

    #[test]
    fn parity_output_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        for (provider, event) in all_pairs() {
            for hook_input in hook_inputs(provider, event) {
                assert_output_parity(provider, event, &hook_input);
            }
        }
    }

    /// Both implementations write some route values together, so they read
    /// only part of the route. A combination missing here would be dropped
    /// without a sign, and by both, so no parity test would notice.
    #[test]
    fn every_route_is_one_the_programs_carry_out_in_full() {
        for (provider, event) in all_pairs() {
            let route = answer_route_for(provider, event);
            let forms = (route.deny, route.context, route.ask);
            let carried_out = match (provider, route.reason_reader) {
                (ProviderName::Claude, _) => matches!(
                    forms,
                    (
                        DenyForm::Permission,
                        ContextForm::AdditionalContext,
                        AskForm::Permission
                    ) | (
                        DenyForm::Block,
                        ContextForm::AdditionalContext | ContextForm::SummaryInstructions,
                        AskForm::Ignored
                    ) | (
                        DenyForm::Ignored,
                        ContextForm::AdditionalContext | ContextForm::Ignored,
                        AskForm::Ignored
                    )
                ),
                (ProviderName::Cursor, Some(ReasonReader::Both)) => matches!(
                    forms,
                    (
                        DenyForm::Permission,
                        ContextForm::AdditionalContext,
                        AskForm::Permission
                    )
                ),
                (ProviderName::Cursor, _) => matches!(
                    forms,
                    (DenyForm::Permission, ContextForm::Ignored, _)
                        | (
                            DenyForm::StopPrompt | DenyForm::AsContext | DenyForm::Ignored,
                            ContextForm::AdditionalContext,
                            AskForm::Ignored
                        )
                        | (DenyForm::FollowUp, ContextForm::FollowUp, AskForm::Ignored)
                        | (DenyForm::Ignored, ContextForm::Ignored, AskForm::Ignored)
                ),
            };
            let user_message_carried_out = !route.shows_user_message
                || forms == (DenyForm::Ignored, ContextForm::Ignored, AskForm::Ignored);
            assert!(
                carried_out && user_message_carried_out,
                "{provider:?}/{event:?}: teach both implementations {route:?} first"
            );
        }
    }

    #[test]
    fn jq_programs_hold_no_single_quote() {
        // Each program sits in a single-quoted shell string.
        for (provider, event) in all_pairs() {
            assert!(!input_jq_program(provider, event).contains('\''));
            assert!(!output_jq_program(provider, event).contains('\''));
        }
    }

    #[test]
    fn canonical_output_has_exactly_six_fields() {
        let fields = [
            "schema_version",
            "permission_decision",
            "decision_reason",
            "user_facing_message",
            "additional_context",
            "updated_input",
        ];
        let every_field_set = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: Some("for agent".into()),
            user_facing_message: Some("for user".into()),
            additional_context: Some("ctx".into()),
            updated_input: Some(serde_json::json!({})),
        };
        let wire = serde_json::to_value(&every_field_set).expect("serialize");
        let mut keys: Vec<&String> = wire.as_object().expect("an object").keys().collect();
        let mut sorted = fields;
        keys.sort();
        sorted.sort_unstable();
        assert_eq!(keys, sorted);
        assert!(
            CANONICAL_OUTPUT_VALIDATE.contains(&serde_json::json!(fields).to_string()),
            "the shim accepts a different set: {CANONICAL_OUTPUT_VALIDATE}"
        );
    }

    #[test]
    fn e2e_provider_shaped_output_rejected() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny"}}'
"#,
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 1, "stderr={stderr}");
        assert!(stderr.contains("unrecognized"), "stderr={stderr}");
        assert!(stderr.contains("hookSpecificOutput"), "stderr={stderr}");
    }

    #[test]
    fn e2e_typo_in_canonical_field_rejected() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permmission_decision":"deny"}'
"#,
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 1, "stderr={stderr}");
        assert!(stderr.contains("unrecognized"), "stderr={stderr}");
        assert!(stderr.contains("permmission_decision"), "stderr={stderr}");
    }

    #[test]
    fn e2e_invalid_value_rejected_on_every_event() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"block","additional_context":5}'
"#,
        );
        for (provider, event) in all_pairs() {
            let shim = write_shim(dir.path(), provider, event);
            let (code, stdout, stderr) =
                exec_shim_with_stdin(&shim, &user, fixture_for(provider, event));
            assert_eq!(code, 1, "{provider:?}/{event:?}: stderr={stderr}");
            assert_eq!(stdout, "", "{provider:?}/{event:?}");
            assert!(
                stderr.contains(
                    r#"invalid canonical output values: permission_decision must be "allow", "deny", or "ask"; additional_context must be a string"#
                ),
                "{provider:?}/{event:?}: stderr={stderr}"
            );
        }
    }

    #[test]
    fn e2e_more_than_one_value_rejected_on_every_event() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\necho '{}'\necho '{\"permission_decision\":\"deny\"}'\n",
        );
        for (provider, event) in all_pairs() {
            let shim = write_shim(dir.path(), provider, event);
            let (code, stdout, stderr) =
                exec_shim_with_stdin(&shim, &user, fixture_for(provider, event));
            assert_eq!(code, 1, "{provider:?}/{event:?}: stderr={stderr}");
            assert_eq!(stdout, "", "{provider:?}/{event:?}");
            assert!(
                stderr.contains("the script printed more than one JSON value"),
                "{provider:?}/{event:?}: stderr={stderr}"
            );
        }
    }

    #[test]
    fn e2e_whitespace_output_counts_as_no_answer() {
        if !jq_available() {
            return;
        }
        for provider in [ProviderName::Claude, ProviderName::Cursor] {
            let stdout = shim_stdout(
                provider,
                HookEvent::Stop,
                fixture_for(provider, HookEvent::Stop),
                " \n\t \n",
            );
            assert_eq!(stdout, "", "{provider:?}");
        }
    }

    #[test]
    fn e2e_null_fields_count_as_absent() {
        if !jq_available() {
            return;
        }
        let stdout = shim_stdout(
            ProviderName::Claude,
            HookEvent::Stop,
            fixture_for(ProviderName::Claude, HookEvent::Stop),
            r#"{"schema_version":null,"permission_decision":null,"decision_reason":null,"user_facing_message":null,"additional_context":null,"updated_input":null}"#,
        );
        assert_eq!(stdout, "");
    }

    #[test]
    fn e2e_non_object_output_rejected() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nprintf '%s' '[\"deny\"]'\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 1, "stderr={stderr}");
        assert!(stderr.contains("expected JSON object"), "stderr={stderr}");
    }

    #[test]
    fn e2e_valid_canonical_output_passes_validation() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"deny","decision_reason":"blocked"}'
"#,
        );
        let provider_stdin = r#"{"cursor_version":"3.2","conversation_id":"c","workspace_roots":["/p"],"tool_name":"shell","tool_input":{}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["permission"], "deny");
        assert_eq!(parsed["agent_message"], "blocked");
    }

    #[test]
    fn e2e_empty_output_skips_validation() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stdout.is_empty(), "stdout should be empty: {stdout}");
    }

    #[test]
    fn e2e_schema_version_accepted() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"schema_version":"1.4.0","permission_decision":"deny"}'
"#,
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn parity_output_rejection_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        let invalid_outputs = [
            (
                r#"{"hookSpecificOutput":{"permissionDecision":"deny"}}"#,
                "unknown fields",
            ),
            (r#"{"permmission_decision":"deny"}"#, "typo field"),
            (r#"["deny"]"#, "non-object"),
            (
                r#"{"permission_decision":"deny","extra_debug":"foo"}"#,
                "extra field",
            ),
            (r#"{"permission_decision":"block"}"#, "unknown decision"),
            (r#"{"permission_decision":"Deny"}"#, "misspelled decision"),
            (r#"{"permission_decision":true}"#, "non-string decision"),
            (
                r#"{"permission_decision":"deny","decision_reason":5}"#,
                "non-string reason",
            ),
            (
                r#"{"decision_reason":false,"user_facing_message":"u"}"#,
                "false reason",
            ),
            (r#"{"user_facing_message":["u"]}"#, "non-string message"),
            (r#"{"additional_context":{"a":1}}"#, "non-string context"),
            (r#"{"schema_version":1}"#, "non-string version"),
            (r#"{"updated_input":"ls -al"}"#, "string input"),
            (r#"{"updated_input":false}"#, "false input"),
            (
                "{}\n{\"permission_decision\":\"deny\"}",
                "more than one value",
            ),
        ];
        let program = output_jq_program(ProviderName::Claude, HookEvent::PreToolUse);
        for (input, label) in invalid_outputs {
            let rust_result = serde_json::from_str::<CanonicalOutput>(input);
            assert!(rust_result.is_err(), "Rust should reject {label}: {input}");

            let jq_result = run_output_jq(&program, "{}", input);
            assert!(
                !jq_result.status.success(),
                "jq should reject {label}: {input} (stderr={})",
                String::from_utf8_lossy(&jq_result.stderr),
            );
        }
    }

    #[test]
    fn e2e_claude_shim_receives_cursor_input_detects_host() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
jq -e '.provider == "cursor" and .session_id == "conv-1" and .cwd == "/ws" and .tool_name == "shell"' > /dev/null || exit 7
"#,
        );
        let cursor_stdin = r#"{"cursor_version":"3.2","conversation_id":"conv-1","workspace_roots":["/ws"],"tool_name":"shell","tool_use_id":"t1","tool_input":{"command":"ls"}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, cursor_stdin);
        assert_eq!(code, 0, "cross-host detection failed; stderr={stderr}");
    }

    #[test]
    fn e2e_claude_shim_receives_cursor_input_deny_outputs_flat() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"deny","decision_reason":"blocked"}'
"#,
        );
        let cursor_stdin = r#"{"cursor_version":"3.2","conversation_id":"conv-1","workspace_roots":["/ws"],"tool_name":"shell","tool_use_id":"t1","tool_input":{"command":"ls"}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, cursor_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["permission"], "deny");
        assert_eq!(parsed["agent_message"], "blocked");
        assert!(
            parsed.get("hookSpecificOutput").is_none(),
            "cross-host output should be flat Cursor format, not nested Claude"
        );
    }

    #[test]
    fn e2e_cursor_shim_receives_claude_input_detects_host() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
jq -e '.provider == "claude" and .session_id == "sess-1" and .cwd == "/home/u"' > /dev/null || exit 7
"#,
        );
        let claude_stdin = r#"{"session_id":"sess-1","cwd":"/home/u","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, claude_stdin);
        assert_eq!(
            code, 0,
            "reverse cross-host detection failed; stderr={stderr}"
        );
    }

    #[test]
    fn e2e_cursor_shim_receives_claude_input_deny_outputs_nested() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"deny","decision_reason":"blocked"}'
"#,
        );
        let claude_stdin = r#"{"session_id":"sess-1","cwd":"/home/u","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, claude_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "blocked"
        );
        assert!(
            parsed.get("permission").is_none(),
            "cross-host output should be nested Claude format, not flat Cursor"
        );
    }

    #[test]
    fn e2e_native_host_unchanged_after_refactor() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");

        // Claude native: verify canonical input fields and nested output
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user_claude.sh",
            r#"#!/usr/bin/env sh
jq -e '.provider == "claude" and .session_id == "sess" and .cwd == "/p"' > /dev/null || exit 7
printf '%s' '{"permission_decision":"deny","decision_reason":"test"}'
"#,
        );
        let (code, stdout, stderr) = exec_shim_with_stdin(
            &shim,
            &user,
            r#"{"session_id":"sess","cwd":"/p","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"}}"#,
        );
        assert_eq!(code, 0, "Claude native; stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse Claude output");
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");

        // Cursor native: verify canonical input fields and flat output
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user_cursor.sh",
            r#"#!/usr/bin/env sh
jq -e '.provider == "cursor" and .session_id == "conv" and .cwd == "/p"' > /dev/null || exit 7
printf '%s' '{"permission_decision":"deny","decision_reason":"test"}'
"#,
        );
        let (code, stdout, stderr) = exec_shim_with_stdin(
            &shim,
            &user,
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"tool_name":"shell","tool_use_id":"t1","tool_input":{"command":"ls"}}"#,
        );
        assert_eq!(code, 0, "Cursor native; stderr={stderr}");
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse Cursor output");
        assert_eq!(parsed["permission"], "deny");
        assert_eq!(parsed["agent_message"], "test");
    }

    #[test]
    fn parity_cross_host_input_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        let events = [
            HookEvent::PreToolUse,
            HookEvent::PostToolUse,
            HookEvent::PostToolUseFailure,
            HookEvent::SessionStart,
            HookEvent::SessionEnd,
            HookEvent::Stop,
            HookEvent::PreCompact,
            HookEvent::SubagentStart,
            HookEvent::SubagentStop,
            HookEvent::UserPromptSubmit,
        ];
        for event in events {
            for fixture_provider in [ProviderName::Claude, ProviderName::Cursor] {
                for hook_id in ["parity-hook", ""] {
                    let raw = fixture_for(fixture_provider, event);
                    let rust_canonical =
                        CanonicalInput::from_provider_stdin_auto(raw, event, hook_id, None)
                            .unwrap_or_else(|e| {
                                panic!(
                                    "Rust auto-detect failed for {fixture_provider:?}/{event:?}/{hook_id:?}: {e}"
                                )
                            });
                    let rust_value: Value =
                        serde_json::to_value(&rust_canonical).expect("serialize Rust canonical");

                    let detected = CanonicalInput::detect_provider(raw)
                        .unwrap_or_else(|e| panic!("detect_provider failed: {e}"));
                    let jq_program = input_jq_program(detected, event)
                        .replace("__SCHEMA_VERSION__", SCHEMA_VERSION);
                    let jq_value = run_input_jq(&jq_program, raw, hook_id);

                    assert_eq!(
                        rust_value, jq_value,
                        "cross-host input parity mismatch: fixture={fixture_provider:?}, event={event:?}, detected={detected:?}, hook_id={hook_id:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn parity_cross_host_output_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        for (host, event) in all_pairs() {
            // The shim picks the program by the app it detects, whichever
            // provider it was compiled for.
            for compiled_for in [ProviderName::Claude, ProviderName::Cursor] {
                let shim = shim_script(compiled_for, event);
                let branch = shim
                    .split_once(&format!("    _detected={}\n", host.wire_name()))
                    .and_then(|(_, rest)| rest.split_once("    _detected=").or(Some((rest, ""))))
                    .map(|(branch, _)| branch)
                    .unwrap_or_default();
                let program = output_jq_program(host, event);
                assert!(
                    branch.contains(&format!("OUTPUT_JQ='{program}'\n")),
                    "the {compiled_for:?} shim for {event:?} runs another program under {host:?}"
                );
            }
            for hook_input in hook_inputs(host, event) {
                let detected = CanonicalInput::detect_provider(&hook_input.to_string())
                    .unwrap_or_else(|e| panic!("detect_provider failed: {e}"));
                assert_eq!(detected, host, "{hook_input}");
                assert_output_parity(detected, event, &hook_input);
            }
        }
    }

    /// The stdout of `provider`'s shim for `event` when its script prints
    /// `answer`, checked to have exited 0.
    fn shim_stdout(
        provider: ProviderName,
        event: HookEvent,
        hook_input: &str,
        answer: &str,
    ) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), provider, event);
        std::fs::write(dir.path().join("answer.json"), answer).expect("write answer");
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\ncat \"$(dirname \"$0\")/answer.json\"\n",
        );
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, hook_input);
        assert_eq!(code, 0, "stderr={stderr}");
        stdout
    }

    #[test]
    fn e2e_claude_stop_deny_prints_decision() {
        if !jq_available() {
            return;
        }
        let stdout = shim_stdout(
            ProviderName::Claude,
            HookEvent::Stop,
            fixture_for(ProviderName::Claude, HookEvent::Stop),
            r#"{"permission_decision":"deny","decision_reason":"run the tests"}"#,
        );
        assert_eq!(
            stdout,
            "{\"decision\":\"block\",\"reason\":\"run the tests\"}\n"
        );
    }

    #[test]
    fn e2e_claude_answer_without_effect_prints_nothing() {
        if !jq_available() {
            return;
        }
        let stdout = shim_stdout(
            ProviderName::Claude,
            HookEvent::Stop,
            fixture_for(ProviderName::Claude, HookEvent::Stop),
            r#"{"permission_decision":"allow"}"#,
        );
        assert_eq!(stdout, "");
    }

    #[test]
    fn e2e_claude_shim_under_cursor_prints_a_follow_up() {
        if !jq_available() {
            return;
        }
        let stdout = shim_stdout(
            ProviderName::Claude,
            HookEvent::Stop,
            fixture_for(ProviderName::Cursor, HookEvent::Stop),
            r#"{"permission_decision":"deny","decision_reason":"run the tests"}"#,
        );
        assert_eq!(stdout, "{\"followup_message\":\"run the tests\"}\n");
    }

    #[test]
    fn e2e_cursor_subagent_stop_deny_prints_an_empty_object() {
        if !jq_available() {
            return;
        }
        let stdout = shim_stdout(
            ProviderName::Cursor,
            HookEvent::SubagentStop,
            fixture_for(ProviderName::Cursor, HookEvent::SubagentStop),
            r#"{"permission_decision":"deny","decision_reason":"run the tests"}"#,
        );
        assert_eq!(stdout, "{}\n");
    }

    #[test]
    fn e2e_claude_pre_compact_context_arrives_unchanged() {
        if !jq_available() {
            return;
        }
        let context = "Keep the ticket IDs.\n\n  - it's \"quoted\"\n  - back\\slash and 100%";
        let stdout = shim_stdout(
            ProviderName::Claude,
            HookEvent::PreCompact,
            fixture_for(ProviderName::Claude, HookEvent::PreCompact),
            &serde_json::json!({"additional_context": context}).to_string(),
        );
        assert_eq!(stdout, format!("{context}\n"));
    }

    #[test]
    fn e2e_large_cursor_stop_payload_still_gives_a_follow_up() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::Stop);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nprintf '%s' '{\"permission_decision\":\"deny\",\"decision_reason\":\"why\"}'\n",
        );
        let mut hook_input: Value =
            serde_json::from_str(fixture_for(ProviderName::Cursor, HookEvent::Stop))
                .expect("parse fixture");
        // Linux limits one command argument to 128 KiB.
        hook_input["text"] = "x".repeat(1_000_000).into();
        let shells = ["sh", "dash"];
        for shell in shells
            .into_iter()
            .filter(|shell| *shell != "dash" || dash_available())
        {
            let (code, stdout, stderr) =
                exec_shim_under(shell, &shim, &user, &hook_input.to_string(), &[]);
            assert_eq!(code, 0, "{shell}: stderr={stderr}");
            assert_eq!(stdout, "{\"followup_message\":\"why\"}\n", "{shell}");
        }
    }

    #[test]
    fn shim_contains_logging_primitives() {
        let s = shim_script(ProviderName::Claude, HookEvent::PreToolUse);
        assert!(s.contains("AGENTSPEC_HOOK_LOG"), "missing env var capture");
        assert!(s.contains("_alog"), "missing _alog helper");
        assert!(s.contains("_ALOG"), "missing _ALOG variable");
    }

    #[test]
    fn e2e_no_log_file_created_when_env_unset() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"allow"}'
"#,
        );
        let log_path = dir.path().join("hooks.log");
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(
            !log_path.exists(),
            "log file should not be created when AGENTSPEC_HOOK_LOG is unset"
        );
        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "allow");
    }

    #[test]
    fn e2e_log_file_captures_all_pipeline_stages() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            r#"#!/usr/bin/env sh
cat > /dev/null
printf '%s' '{"permission_decision":"allow"}'
"#,
        );
        let log_path = dir.path().join("hooks.log");
        let provider_stdin = r#"{"session_id":"test-sess","cwd":"/p","tool_name":"Bash","tool_input":{"command":"ls"}}"#;
        let (code, stdout, stderr) = exec_shim_with_env(
            &shim,
            &user,
            provider_stdin,
            &[("AGENTSPEC_HOOK_LOG", &log_path.to_string_lossy())],
        );
        assert_eq!(code, 0, "stderr={stderr}");

        assert!(log_path.exists(), "log file should be created");
        let log = std::fs::read_to_string(&log_path).expect("read log");

        assert!(log.contains("raw_input"), "log missing raw_input label");
        assert!(log.contains("test-sess"), "log missing raw input payload");
        assert!(
            log.contains("canonical_input"),
            "log missing canonical_input label"
        );
        assert!(
            log.contains("schema_version"),
            "log missing canonical fields"
        );
        assert!(
            log.contains("\"provider\""),
            "log missing provider in canonical"
        );
        assert!(log.contains("\"event\""), "log missing event in canonical");
        assert!(log.contains("user_stdout"), "log missing user_stdout label");
        assert!(log.contains("user_exit=0"), "log missing user_exit");
        assert!(
            log.contains("provider_output"),
            "log missing provider_output label"
        );
        assert!(
            log.contains("hookSpecificOutput"),
            "log missing provider-shaped output"
        );

        let parsed: Value = serde_json::from_str(stdout.trim()).expect("parse output");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecision"], "allow",
            "logging must not interfere with stdout"
        );
    }

    #[test]
    fn e2e_log_empty_user_stdout() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\n",
        );
        let log_path = dir.path().join("hooks.log");
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, stdout, stderr) = exec_shim_with_env(
            &shim,
            &user,
            provider_stdin,
            &[("AGENTSPEC_HOOK_LOG", &log_path.to_string_lossy())],
        );
        assert_eq!(code, 0, "stderr={stderr}");
        assert!(stdout.is_empty(), "stdout should be empty");

        let log = std::fs::read_to_string(&log_path).expect("read log");
        assert!(log.contains("user_stdout"), "log missing user_stdout label");
        assert!(log.contains("user_exit=0"), "log missing user_exit");
        assert!(
            !log.contains("provider_output"),
            "provider_output should not appear when user output is empty"
        );
    }

    #[test]
    fn e2e_log_nonzero_exit() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nexit 3\n",
        );
        let log_path = dir.path().join("hooks.log");
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, _stderr) = exec_shim_with_env(
            &shim,
            &user,
            provider_stdin,
            &[("AGENTSPEC_HOOK_LOG", &log_path.to_string_lossy())],
        );
        assert_eq!(code, 3);

        let log = std::fs::read_to_string(&log_path).expect("read log");
        assert!(
            log.contains("user_exit=3"),
            "log should capture non-zero exit code"
        );
    }

    #[test]
    fn e2e_shim_forwards_args_to_script_byte_for_byte() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let marker = dir.path().join("argv.txt");
        let user = write_user_script(
            dir.path(),
            "user.sh",
            &format!(
                "#!/usr/bin/env sh\ncat > /dev/null\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > '{}'\n",
                marker.display()
            ),
        );
        let args = [
            "has space",
            "it's",
            "\"quoted\"",
            "$(echo pwned)",
            ";",
            "|",
            "café-日本-ñ",
        ];
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_args(&shim, &user, provider_stdin, &args);
        assert_eq!(code, 0, "stderr={stderr}");
        let raw = std::fs::read(&marker).expect("read marker");
        // NUL-delimited: split leaves one trailing empty segment for the
        // final separator. Strip only that one — an empty *argument* would
        // also serialize as an empty segment, and filtering every empty
        // segment would make it silently indistinguishable from a dropped
        // argument.
        let mut observed: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
        if observed.last() == Some(&&b""[..]) {
            observed.pop();
        }
        let expected: Vec<&[u8]> = args.iter().map(|s| s.as_bytes()).collect();
        assert_eq!(observed, expected);
    }

    #[test]
    fn e2e_shim_with_hook_id_no_args_sees_zero_argc() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\n[ \"$#\" -eq 0 ] || exit 7\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_args(&shim, &user, provider_stdin, &[]);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn e2e_shim_with_only_script_path_still_runs() {
        // Pins the one-argument tolerance the guarded shift preserves —
        // `exec_shim_with_stdin` invokes the shim with no hook id, the
        // shape twenty-seven existing call sites in this module rely on.
        // Asserts the script actually sees zero positionals, not merely
        // `exit 0`. This alone cannot distinguish a guarded from an
        // unguarded shift on every `sh`: on macOS's `/bin/sh` (bash-as-sh)
        // and zsh, a `shift` past `$#` leaves `$#`/`$1` exactly as a
        // guarded shift would, just with a discarded non-zero status — see
        // `e2e_guarded_shift_required_under_dash` for the test that
        // actually exercises the shell where the guard matters.
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\n[ \"$#\" -eq 0 ] && [ -z \"$1\" ] || exit 7\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn e2e_guarded_shift_required_under_dash() {
        // The regression `e2e_shim_with_only_script_path_still_runs`
        // cannot catch on bash/zsh: `dash` treats `shift` past `$#` as a
        // special-builtin error that aborts the whole script, so an
        // unguarded double shift here does not merely leave a discarded
        // non-zero status — it prevents `RAW=$(cat)` and everything after
        // it from ever running. Invoking `dash` explicitly (rather than
        // trusting whatever `/bin/sh` resolves to) pins this on every host
        // that has `dash` installed, not only dash-based CI images.
        if !jq_available() || !dash_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\nexit 0\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let mut cmd = Command::new("dash");
        cmd.arg(&shim)
            .arg(&user)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn shim under dash");
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().expect("child stdin");
            stdin
                .write_all(provider_stdin.as_bytes())
                .expect("write stdin");
        }
        let out = child.wait_with_output().expect("wait shim under dash");
        let code = out.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            code, 0,
            "shim invoked under dash with only a script path must not abort on the guarded shift; stderr={stderr}"
        );
    }

    #[test]
    fn e2e_parameterized_invocation_reaches_script() {
        // The case the existing suite structurally cannot catch: a
        // non-forwarding shim, or a shift placed in the wrong order, would
        // still exit 0 on every pre-existing test because none of them
        // send arguments or assert on argv content.
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\ncat > /dev/null\n[ \"$1\" = \"expected-arg\" ] || exit 9\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) =
            exec_shim_with_args(&shim, &user, provider_stdin, &["expected-arg"]);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn e2e_script_sees_hook_id_from_argv2() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\njq -e '.hook_id == \"hook-id\"' > /dev/null || exit 7\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_args(&shim, &user, provider_stdin, &[]);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn e2e_cursor_script_sees_hook_id_from_argv2() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\njq -e '.hook_id == \"hook-id\"' > /dev/null || exit 7\n",
        );
        let provider_stdin = r#"{"cursor_version":"3.2","conversation_id":"c","workspace_roots":["/p"],"tool_name":"shell","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_args(&shim, &user, provider_stdin, &[]);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    #[test]
    fn e2e_script_sees_null_hook_id_without_argv2() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let user = write_user_script(
            dir.path(),
            "user.sh",
            "#!/usr/bin/env sh\njq -e 'has(\"hook_id\") and .hook_id == null' > /dev/null || exit 7\n",
        );
        let provider_stdin = r#"{"session_id":"s","cwd":"/p","tool_name":"Bash","tool_input":{}}"#;
        let (code, _stdout, stderr) = exec_shim_with_stdin(&shim, &user, provider_stdin);
        assert_eq!(code, 0, "stderr={stderr}");
    }

    const TOOL_EVENTS: [HookEvent; 3] = [
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
    ];

    /// `provider`'s fixture for `event` as a call to `tool_name`.
    fn call_to(provider: ProviderName, event: HookEvent, tool_name: &str) -> String {
        let mut input: Value =
            serde_json::from_str(fixture_for(provider, event)).expect("parse fixture");
        input["tool_name"] = tool_name.into();
        input.to_string()
    }

    /// The selection of an entry for `tools` of the server `quip`, with one
    /// Cursor candidate for each of `cursor_maps`.
    fn quip_selection(tools: &McpTools, cursor_maps: &[Option<&McpToolNames>]) -> McpSelection {
        let claude = McpCandidate::covering(
            Some("quip".to_owned()),
            "mcp__quip__".to_owned(),
            None,
            tools,
        );
        // Cursor's names leave out the server, so nothing covers a whole one.
        let cursor = cursor_maps
            .iter()
            .filter(|_| *tools != McpTools::All)
            .filter_map(|names| McpCandidate::covering(None, "MCP:".to_owned(), *names, tools));
        McpSelection {
            hosts: BTreeMap::from([
                (ProviderName::Claude, claude.into_iter().collect()),
                (ProviderName::Cursor, cursor.collect()),
            ]),
        }
    }

    fn listed(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    /// `sh`, and `dash` where it is installed.
    fn shells() -> impl Iterator<Item = &'static str> {
        ["sh", "dash"]
            .into_iter()
            .filter(|shell| *shell != "dash" || dash_available())
    }

    /// A script that saves its input and arguments beside itself, so a test can
    /// tell whether it ran and what it saw.
    fn write_recording_script(dir: &std::path::Path) -> std::path::PathBuf {
        write_user_script(
            dir,
            "user.sh",
            "#!/usr/bin/env sh\ncat > \"$(dirname \"$0\")/input.json\"\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/argv.txt\"\n",
        )
    }

    /// The input `write_recording_script`'s script saved, or `None` when it did
    /// not run. Clears it for the next run.
    fn take_recorded_input(dir: &std::path::Path) -> Option<Value> {
        let path = dir.join("input.json");
        let text = std::fs::read_to_string(&path).ok()?;
        std::fs::remove_file(&path).expect("clear recorded input");
        Some(serde_json::from_str(&text).expect("parse recorded input"))
    }

    #[test]
    fn parity_mcp_call_rust_vs_jq() {
        if !jq_available() {
            return;
        }
        let bundled = McpToolNames::from([
            ("create".to_owned(), McpToolName::Real("save".to_owned())),
            ("edit".to_owned(), McpToolName::Real("save".to_owned())),
        ]);
        let own = McpToolNames::from([
            ("create".to_owned(), McpToolName::Real("save".to_owned())),
            ("edit".to_owned(), McpToolName::Real("update".to_owned())),
        ]);
        let mut mapped_whole_server = quip_selection(&McpTools::All, &[]);
        let on_claude = McpCandidate::covering(
            Some("quip".to_owned()),
            "mcp__quip__".to_owned(),
            Some(&bundled),
            &McpTools::All,
        );
        mapped_whole_server
            .hosts
            .insert(ProviderName::Claude, on_claude.into_iter().collect());
        let selections = [
            mapped_whole_server,
            quip_selection(&listed(&["search", "create"]), &[None]),
            quip_selection(&McpTools::All, &[None]),
            quip_selection(&listed(&["edit", "create"]), &[Some(&bundled), Some(&own)]),
        ];
        let tool_names = [
            "MCP:search",
            "MCP:search_all",
            "MCP:save",
            "MCP:update",
            "MCP:",
            "mcp__quip__search",
            "mcp__quip__search_all",
            "mcp__quip__edit",
            "mcp__quip__save",
            "mcp__another__search",
            "search",
            "Bash",
        ];
        let mut covered = 0;
        for (host, event) in all_pairs()
            .into_iter()
            .filter(|(_, event)| TOOL_EVENTS.contains(event))
        {
            let program =
                input_jq_program(host, event).replace("__SCHEMA_VERSION__", SCHEMA_VERSION);
            for selection in &selections {
                let option = selection.option_value().expect("option value");
                for tool_name in tool_names {
                    let raw = call_to(host, event, tool_name);
                    let input: Value = serde_json::from_str(&raw).expect("parse input");
                    let jq = run_input_jq_with_mcp(&program, &raw, "parity-hook", &option);
                    let context = format!("{host:?}/{event:?}, tool={tool_name}, mcp={option}");
                    let Some(call) = selection
                        .call(host, &input)
                        .expect("the input names a tool")
                    else {
                        assert_eq!(
                            jq,
                            serde_json::json!({ "mcp_skip": {
                                "received": tool_name,
                                "covered": selection.hosts[&host],
                            }}),
                            "skip parity for {context}"
                        );
                        continue;
                    };
                    covered += 1;
                    assert_eq!(
                        serde_json::json!({
                            "mcp_server": jq["mcp_server"],
                            "mcp_tools": jq["mcp_tools"],
                        }),
                        serde_json::to_value(&call).expect("serialize call"),
                        "call parity for {context}"
                    );
                    let rust = CanonicalInput::from_provider_stdin(
                        host,
                        &raw,
                        event,
                        "parity-hook",
                        Some(call),
                    )
                    .unwrap_or_else(|e| panic!("Rust failed for {context}: {e}"));
                    assert_eq!(
                        serde_json::to_value(&rust).expect("serialize Rust canonical"),
                        jq,
                        "canonical parity for {context}"
                    );
                }
            }
        }
        assert!(covered > 0, "no case reached the covered branch");
    }

    #[test]
    fn e2e_mcp_option_runs_the_script_on_a_covered_call() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let option = quip_selection(&listed(&["search"]), &[None])
            .option_value()
            .expect("option value");
        for (host, tool_name, server) in [
            (
                ProviderName::Claude,
                "mcp__quip__search",
                Value::from("quip"),
            ),
            (ProviderName::Cursor, "MCP:search", Value::Null),
        ] {
            for event in TOOL_EVENTS {
                let shim = write_shim(dir.path(), host, event);
                for shell in shells() {
                    let argv = [
                        "--mcp",
                        &option,
                        path_arg(&user),
                        "hook-id",
                        "first arg",
                        "--mcp",
                    ];
                    let (code, _stdout, stderr) =
                        exec_shim_argv(shell, &shim, &argv, &call_to(host, event, tool_name), &[]);
                    let context = format!("{shell}, {host:?}/{event:?}");
                    assert_eq!(code, 0, "{context}: stderr={stderr}");
                    let input = take_recorded_input(dir.path())
                        .unwrap_or_else(|| panic!("the script did not run: {context}"));
                    assert_eq!(input.get("mcp_server"), Some(&server), "{context}");
                    assert_eq!(
                        input["mcp_tools"],
                        serde_json::json!(["search"]),
                        "{context}"
                    );
                    assert_eq!(input["tool_name"], tool_name, "{context}");
                    assert_eq!(input["hook_id"], "hook-id", "{context}");
                    let argv =
                        std::fs::read_to_string(dir.path().join("argv.txt")).expect("read argv");
                    assert_eq!(argv, "first arg\n--mcp\n", "{context}");
                }
            }
        }
    }

    #[test]
    fn e2e_mcp_option_skips_the_script_on_a_call_it_does_not_cover() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let option = quip_selection(&listed(&["search"]), &[None])
            .option_value()
            .expect("option value");
        for (host, tool_name) in [
            (ProviderName::Claude, "mcp__another__search"),
            (ProviderName::Cursor, "MCP:search_all"),
        ] {
            for event in TOOL_EVENTS {
                let shim = write_shim(dir.path(), host, event);
                for shell in shells() {
                    let argv = ["--mcp", &option, path_arg(&user), "hook-id"];
                    let (code, stdout, stderr) =
                        exec_shim_argv(shell, &shim, &argv, &call_to(host, event, tool_name), &[]);
                    let context = format!("{shell}, {host:?}/{event:?}");
                    assert_eq!(code, 0, "{context}: stderr={stderr}");
                    assert_eq!(stdout, "{}\n", "{context}");
                    assert_eq!(stderr, "", "{context}");
                    assert_eq!(take_recorded_input(dir.path()), None, "{context}");
                }
            }
        }
    }

    #[test]
    fn e2e_mcp_option_without_a_cursor_candidate_runs_only_on_claude() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        // A Claude Code plugin's shim, as Cursor would run it too.
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let option = quip_selection(&McpTools::All, &[None])
            .option_value()
            .expect("option value");
        let argv = ["--mcp", &option, path_arg(&user), "hook-id"];
        let run = |host, tool_name| {
            let input = call_to(host, HookEvent::PreToolUse, tool_name);
            exec_shim_argv("sh", &shim, &argv, &input, &[])
        };

        let (code, _stdout, stderr) = run(ProviderName::Claude, "mcp__quip__search");
        assert_eq!(code, 0, "stderr={stderr}");
        let input = take_recorded_input(dir.path()).expect("the script ran on Claude Code");
        assert_eq!(input["mcp_server"], "quip");

        let (code, stdout, stderr) = run(ProviderName::Cursor, "MCP:search");
        assert_eq!(code, 0, "stderr={stderr}");
        assert_eq!(stdout, "{}\n");
        assert_eq!(take_recorded_input(dir.path()), None);
    }

    #[test]
    fn e2e_mcp_skip_is_logged_with_both_tool_names() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        let selection = quip_selection(&listed(&["search"]), &[None]);
        let option = selection.option_value().expect("option value");
        let log_path = dir.path().join("hooks.log");
        let (code, _stdout, stderr) = exec_shim_argv(
            "sh",
            &shim,
            &["--mcp", &option, path_arg(&user), "hook-id"],
            &call_to(
                ProviderName::Cursor,
                HookEvent::PreToolUse,
                "MCP:search_all",
            ),
            &[("AGENTSPEC_HOOK_LOG", path_arg(&log_path))],
        );
        assert_eq!(code, 0, "stderr={stderr}");
        let log = std::fs::read_to_string(&log_path).expect("read log");
        assert!(
            log.contains(
                "[hook-id]: skipped: this hook's mcp table does not cover the called tool"
            ),
            "log={log}"
        );
        assert!(
            log.contains(
                r#"{"mcp_skip":{"received":"MCP:search_all","covered":[{"prefix":"MCP:","tools":{"search":["search"]}}]}}"#
            ),
            "log={log}"
        );
        assert!(!log.contains("user_exit"), "log={log}");
    }

    #[test]
    fn e2e_mcp_option_is_unknown_to_a_shim_of_another_event() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        for provider in [ProviderName::Claude, ProviderName::Cursor] {
            let shim = write_shim(dir.path(), provider, HookEvent::Stop);
            let (code, _stdout, stderr) = exec_shim_argv(
                "sh",
                &shim,
                &["--mcp", "{}", path_arg(&user), "hook-id"],
                fixture_for(provider, HookEvent::Stop),
                &[],
            );
            assert_eq!(code, 1, "{provider:?}");
            assert!(
                stderr.contains("hook script not found or not executable: --mcp"),
                "{provider:?}: stderr={stderr}"
            );
            assert_eq!(take_recorded_input(dir.path()), None, "{provider:?}");
        }
    }

    #[test]
    fn e2e_mcp_option_that_is_not_json_exits_one_before_the_script_runs() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let shim = write_shim(dir.path(), ProviderName::Cursor, HookEvent::PreToolUse);
        for (shell, option) in shells().flat_map(|shell| [(shell, "not json"), (shell, "")]) {
            let (code, stdout, stderr) = exec_shim_argv(
                shell,
                &shim,
                &["--mcp", option, path_arg(&user), "hook-id"],
                &call_to(ProviderName::Cursor, HookEvent::PreToolUse, "MCP:search"),
                &[],
            );
            assert_eq!(code, 1, "{shell}, {option:?}: stderr={stderr}");
            assert_eq!(stdout, "", "{shell}, {option:?}");
            assert!(
                stderr.contains("input translation failed"),
                "{shell}, {option:?}: stderr={stderr}"
            );
            assert_eq!(take_recorded_input(dir.path()), None, "{shell}, {option:?}");
        }
    }

    #[test]
    fn e2e_mcp_option_without_a_usable_tool_name_exits_one_before_the_script_runs() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let option = quip_selection(&listed(&["search"]), &[None])
            .option_value()
            .expect("option value");
        for host in [ProviderName::Claude, ProviderName::Cursor] {
            let shim = write_shim(dir.path(), host, HookEvent::PreToolUse);
            for tool_name in [None, Some(Value::Null), Some(5.into()), Some("".into())] {
                let mut input: Value =
                    serde_json::from_str(fixture_for(host, HookEvent::PreToolUse))
                        .expect("parse fixture");
                let fields = input.as_object_mut().expect("fixture is an object");
                fields.remove("tool_name");
                if let Some(tool_name) = &tool_name {
                    fields.insert("tool_name".to_owned(), tool_name.clone());
                }
                let argv = ["--mcp", &option, path_arg(&user), "hook-id"];
                let (code, stdout, stderr) =
                    exec_shim_argv("sh", &shim, &argv, &input.to_string(), &[]);
                let context = format!("{host:?}, tool_name={tool_name:?}");
                assert_eq!(code, 1, "{context}: stderr={stderr}");
                assert_eq!(stdout, "", "{context}");
                assert!(
                    stderr.contains("the hook input names no tool"),
                    "{context}: stderr={stderr}"
                );
                assert_eq!(take_recorded_input(dir.path()), None, "{context}");
            }
        }
    }

    #[test]
    fn e2e_mcp_option_without_the_host_exits_one_before_the_script_runs() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let user = write_recording_script(dir.path());
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        let mut selection = quip_selection(&listed(&["search"]), &[None]);
        selection.hosts.remove(&ProviderName::Cursor);
        let option = selection.option_value().expect("option value");
        let (code, stdout, stderr) = exec_shim_argv(
            "sh",
            &shim,
            &["--mcp", &option, path_arg(&user), "hook-id"],
            &call_to(ProviderName::Cursor, HookEvent::PreToolUse, "MCP:search"),
            &[],
        );
        assert_eq!(code, 1, "stderr={stderr}");
        assert_eq!(stdout, "");
        assert!(
            stderr.contains("input translation failed"),
            "stderr={stderr}"
        );
        assert_eq!(take_recorded_input(dir.path()), None);
    }

    #[test]
    fn e2e_mcp_option_alone_reports_the_missing_script() {
        if !jq_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = write_shim(dir.path(), ProviderName::Claude, HookEvent::PreToolUse);
        // An unguarded second `shift` would abort `dash` before this message.
        for shell in shells() {
            let (code, _stdout, stderr) = exec_shim_argv(shell, &shim, &["--mcp"], "{}", &[]);
            assert_eq!(code, 1, "{shell}: stderr={stderr}");
            assert!(
                stderr.contains("hook script path missing"),
                "{shell}: stderr={stderr}"
            );
        }
    }
}
