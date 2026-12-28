//! Canonical hook payload schema.
//!
//! Provider-neutral runtime contract that user hook scripts read on stdin
//! and emit on stdout. Adapter-generated shims translate between this
//! canonical shape and each provider's native payload shape; the types in
//! this module are the single source of truth for what fields exist in
//! canonical payloads, and they drive the codegen of those shims at
//! agentspec-compile time.
//!
//! These types are not invoked at hook-fire time on the user's machine —
//! the shim ships POSIX shell + jq programs. The Rust translation methods
//! on [`CanonicalInput::from_provider_stdin`] and
//! [`CanonicalOutput::to_provider_stdout`] are the reference implementation
//! that snapshot/parity tests compare the generated jq programs against;
//! any divergence between the two paths is a codegen bug.
//!
//! ## Schema-versioning posture
//!
//! Every canonical payload carries a wire-form `schema_version` field set
//! to [`SCHEMA_VERSION`]. agentspec is pre-1.0: it tries to keep existing
//! hook scripts working, and breaks them when a change needs it. The minor
//! version rises when a field is added or when the value an existing field
//! holds is corrected. A new field is optional on input, as an `Option<T>`
//! or as a value with a default. Field removals, type changes, and renames
//! bump the major version and user hook scripts may need updates.

pub mod answer_route;
pub mod mcp_selection;
pub mod shim_template;

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use serde_with::skip_serializing_none;

use self::answer_route::{AnswerRoute, AskForm, ContextForm, DenyForm, ReasonReader};
use self::mcp_selection::McpCall;
use crate::spec::HookEvent;

// The shim embeds these three texts as jq strings inside a single-quoted shell
// string, so none may hold a quote of either kind or a backslash.

/// What Cursor's agent is told when a `stop` hook denies without a reason.
pub(crate) const STOP_DENY_WITHOUT_REASON: &str =
    "A hook asked you to keep working and gave no reason.";

/// What Cursor's agent is told when a post-tool hook denies without a reason.
pub(crate) const TOOL_DENY_WITHOUT_REASON: &str =
    "A hook objected to this tool call and gave no reason.";

/// The line before `pre_compact` context that starts with a brace, which
/// Claude Code would otherwise try to parse as JSON.
pub(crate) const BRACED_CONTEXT_HEADING: &str = "Context from a hook:";

/// The most follow-ups in a row a `stop` hook gets on Cursor, which sets no
/// limit of its own on hooks in Claude Code's format.
pub(crate) const CURSOR_FOLLOW_UP_LIMIT: u32 = 5;

/// Version of the canonical hook payload schema emitted by this build.
pub const SCHEMA_VERSION: &str = "1.4.0";

fn default_schema_version() -> String {
    SCHEMA_VERSION.to_string()
}

/// Reads an explicit `null` as an absent version, as every other output field
/// does.
fn schema_version_or_default<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_else(default_schema_version))
}

fn object_or_null<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    let object: Option<serde_json::Map<String, Value>> = Option::deserialize(deserializer)?;
    Ok(object.map(Value::Object))
}

/// Wire-form provider identity in canonical payloads.
///
/// Distinct from [`crate::provider::Provider`] (which carries a heavier
/// adapter-dispatch trait object). [`ProviderName`] is a plain string enum
/// suitable for embedding in the canonical payload's `provider` field. Only
/// hook-emitting providers (Claude and Cursor) are representable —
/// `Provider::OpenCode` has no canonical wire form because its adapter
/// doesn't emit hooks.
#[derive(
    Clone,
    Copy,
    Debug,
    Deserialize,
    Eq,
    Hash,
    Ord,
    PartialEq,
    PartialOrd,
    Serialize,
    clap::ValueEnum,
)]
#[clap(rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum ProviderName {
    Claude,
    Cursor,
}

impl ProviderName {
    /// Wire-form name as a `'static` string slice (`"claude"` / `"cursor"`).
    ///
    /// Used by shim codegen and anywhere else the literal is embedded into
    /// generated output. Mirrors the `#[serde(rename_all = "lowercase")]`
    /// wire form without paying for `serde_json::to_string`'s quoting.
    pub fn wire_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
        }
    }

    /// Translate a [`crate::provider::Provider`] to its canonical wire form.
    ///
    /// Returns `None` for `Provider::OpenCode`, whose adapter does not
    /// emit hooks and therefore has no canonical wire identity. Callers
    /// that have already gated on a non-empty `carriable(FileKind::Hooks)` can
    /// rely on this returning `Some`.
    ///
    /// [`TryFrom<Provider>`] is the idiomatic alternative; both spellings
    /// are kept because `from_provider` reads more cleanly at call sites
    /// that already pattern-match on `Option`.
    pub fn from_provider(provider: crate::provider::Provider) -> Option<Self> {
        Self::try_from(provider).ok()
    }
}

impl TryFrom<crate::provider::Provider> for ProviderName {
    /// On failure, return the original `Provider` value — `Provider::OpenCode`
    /// is the only failure case today, and surfacing it lets callers branch
    /// on the unsupported provider for diagnostics.
    type Error = crate::provider::Provider;

    fn try_from(provider: crate::provider::Provider) -> Result<Self, Self::Error> {
        match provider {
            crate::provider::Provider::Claude => Ok(Self::Claude),
            crate::provider::Provider::Cursor => Ok(Self::Cursor),
            crate::provider::Provider::OpenCode => Err(provider),
        }
    }
}

impl From<ProviderName> for crate::provider::Provider {
    /// The reverse of [`TryFrom<Provider> for ProviderName`]. Total in this
    /// direction — `ProviderName` has no `OpenCode` variant to reject — so
    /// `From` rather than `TryFrom`.
    fn from(p: ProviderName) -> Self {
        match p {
            ProviderName::Claude => Self::Claude,
            ProviderName::Cursor => Self::Cursor,
        }
    }
}

/// Canonical permission outcome.
///
/// What it does depends on the event: the provider's [`AnswerRoute`] says
/// which form a deny or an `ask` takes there, or that it is ignored. `Allow`
/// is written only where a deny uses the permission field.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow,
    Deny,
    Ask,
}

/// Canonical input payload that hook scripts read on stdin.
///
/// The wire form is a single flat JSON object made up of the universal
/// envelope fields plus the event-tagged body in [`CanonicalInputBody`]
/// (flattened so all keys sit at the top level), plus a verbatim
/// `provider_raw` escape hatch carrying the original provider-shaped stdin.
///
/// ## Why no separate `event` field on this struct
///
/// The wire-form `event` discriminator key is supplied by
/// [`CanonicalInputBody`]'s serde tag. Carrying a duplicate `event` field
/// on the outer struct would produce two `event` keys in the serialized
/// object. The canonical event is exposed via [`Self::event`].
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CanonicalInput {
    pub schema_version: String,
    pub provider: ProviderName,
    /// The `hooks.toml` id of the hook entry that invoked the script. `None`
    /// when the shim was invoked without a hook id, and absent from payloads
    /// produced by shims compiled before schema 1.1.0.
    pub hook_id: Option<String>,
    /// The conversation the hook belongs to. For a subagent, that is the
    /// conversation that started it on Cursor, and the main session at any
    /// depth on Claude Code. On Cursor, payloads from shims compiled before
    /// schema 1.3.0 name the subagent itself on a tool call inside it.
    pub session_id: String,
    /// The subagent the hook runs for, or `None` in the main conversation.
    /// On Cursor, the ID at `subagent_start` differs from the one on the same
    /// subagent's later events, and payloads from shims compiled before schema
    /// 1.3.0 name the conversation that started the subagent at its start and
    /// stop, and name none on a tool call inside it.
    pub agent_id: Option<String>,
    pub cwd: PathBuf,
    pub transcript_path: Option<PathBuf>,
    #[serde(flatten)]
    pub event_specific: CanonicalInputBody,
    pub provider_raw: Value,
}

/// Event-tagged body of [`CanonicalInput`].
///
/// Variants carry only event-specific fields; the universal envelope is on
/// the outer [`CanonicalInput`] struct. The serde tag (`event`) is the
/// canonical wire-form discriminator.
///
/// On the three tool events, `mcp` is `None` when the script did not run
/// through a hook's `mcp` table, and neither of its fields then appears in the
/// JSON. Payloads from shims compiled before schema 1.4.0 have neither. A
/// payload without a valid `mcp_tools`, or with an `mcp_server` of the wrong
/// type, reads as `None` too, without an error. One that lacks only
/// `mcp_server` reads as a call whose server is not known.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CanonicalInputBody {
    PreToolUse {
        tool_name: String,
        tool_use_id: String,
        tool_input: Value,
        #[serde(flatten)]
        mcp: Option<McpCall>,
    },
    PostToolUse {
        tool_name: String,
        tool_use_id: String,
        tool_input: Value,
        /// Provider-shaped in v1: Claude emits an object-or-string, Cursor
        /// emits a JSON-encoded string. v2 may normalize to always-object.
        tool_response: Value,
        #[serde(flatten)]
        mcp: Option<McpCall>,
    },
    PostToolUseFailure {
        tool_name: String,
        tool_use_id: String,
        tool_input: Value,
        tool_response: Value,
        #[serde(flatten)]
        mcp: Option<McpCall>,
    },
    SessionStart {},
    SessionEnd {},
    Stop {
        /// True when a stop hook has already kept the agent working. Payloads
        /// from shims compiled before schema 1.2.0 omit the key, which reads
        /// as false.
        #[serde(default)]
        stop_hook_active: bool,
    },
    PreCompact {},
    SubagentStart {},
    SubagentStop {
        /// True when a stop hook has already kept the subagent working. Payloads
        /// from shims compiled before schema 1.2.0 omit the key, which reads
        /// as false. On Cursor it follows `loop_count`, which was 0 when
        /// measured; see `docs/hooks-canonical.md`.
        #[serde(default)]
        stop_hook_active: bool,
    },
    UserPromptSubmit {
        prompt: String,
    },
}

impl CanonicalInputBody {
    /// Return the canonical [`HookEvent`] this body discriminates on.
    pub fn event(&self) -> HookEvent {
        match self {
            Self::PreToolUse { .. } => HookEvent::PreToolUse,
            Self::PostToolUse { .. } => HookEvent::PostToolUse,
            Self::PostToolUseFailure { .. } => HookEvent::PostToolUseFailure,
            Self::SessionStart {} => HookEvent::SessionStart,
            Self::SessionEnd {} => HookEvent::SessionEnd,
            Self::Stop { .. } => HookEvent::Stop,
            Self::PreCompact {} => HookEvent::PreCompact,
            Self::SubagentStart {} => HookEvent::SubagentStart,
            Self::SubagentStop { .. } => HookEvent::SubagentStop,
            Self::UserPromptSubmit { .. } => HookEvent::UserPromptSubmit,
        }
    }
}

/// Canonical output payload that hook scripts emit on stdout.
///
/// All decision fields are optional — a hook that produces no decision
/// emits either empty stdout or only the fields it wants to set. The
/// provider-shaped output holds only what the event can carry out.
///
/// `deny_unknown_fields` is set so that typos in a user's hook script
/// (e.g. `permmission_decision`) surface as parse errors rather than
/// silently no-op. Forward-compatible field additions live as new
/// `Option<T>` fields on this struct; users running an older agentspec
/// against a hook that emits a newer field is the documented break.
#[skip_serializing_none]
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalOutput {
    #[serde(
        default = "default_schema_version",
        deserialize_with = "schema_version_or_default"
    )]
    pub schema_version: String,
    pub permission_decision: Option<PermissionDecision>,
    /// A deny's reason, meant for the agent. Where the provider has one slot
    /// for a reason, it comes first when the agent reads the slot, and
    /// stands in for a missing `user_facing_message` when the user does.
    pub decision_reason: Option<String>,
    /// A deny's reason, meant for the user. Where the provider has one slot
    /// for a reason, it comes first when the user reads the slot, and stands
    /// in for a missing `decision_reason` when the agent does. Cursor's
    /// `PreCompact` shows it without a deny.
    pub user_facing_message: Option<String>,
    /// Context for the agent. On `Stop` it keeps the agent working, and on
    /// Claude Code's `PreCompact` it becomes instructions for the summary.
    pub additional_context: Option<String>,
    /// Modified tool input, a JSON object. Left out on every event but
    /// `PreToolUse`.
    #[serde(default, deserialize_with = "object_or_null")]
    pub updated_input: Option<Value>,
}

impl CanonicalInput {
    /// Return the canonical [`HookEvent`] this input represents.
    pub fn event(&self) -> HookEvent {
        self.event_specific.event()
    }

    /// Detect the host provider from raw hook stdin.
    ///
    /// Mirrors the shim's `jq -e '.cursor_version'` check: if
    /// `cursor_version` is present the host is Cursor, otherwise Claude.
    /// Only hook-emitting providers (Claude and Cursor) are candidates.
    pub fn detect_provider(raw: &str) -> Result<ProviderName> {
        let value: Value =
            serde_json::from_str(raw).context("parsing provider hook stdin as JSON")?;
        if value.get("cursor_version").is_some() {
            Ok(ProviderName::Cursor)
        } else {
            Ok(ProviderName::Claude)
        }
    }

    /// Reference implementation of provider stdin → canonical translation.
    ///
    /// Used by tests to verify the codegen'd jq programs produce the same
    /// result. Not invoked at hook-fire time — the user's machine runs the
    /// generated shim, not this code.
    ///
    /// `hook_id` is the id the shim receives after the script path; an empty
    /// string yields a `hook_id` of `None`, as the shim does when that argument
    /// is missing.
    ///
    /// `mcp` is the call that [`McpSelection::call`] gives for the entry's
    /// `--mcp` option, or `None` for an entry without that option. Where
    /// `McpSelection::call` itself gives `None` or fails, the shim runs no
    /// script, so there is no canonical input to ask for. An event that is not a tool
    /// event ignores `mcp`.
    ///
    /// [`McpSelection::call`]: mcp_selection::McpSelection::call
    pub fn from_provider_stdin(
        provider: ProviderName,
        raw: &str,
        event: HookEvent,
        hook_id: &str,
        mcp: Option<McpCall>,
    ) -> Result<Self> {
        let value: Value =
            serde_json::from_str(raw).context("parsing provider hook stdin as JSON")?;
        // Mirrors the input filters' `if $hook_id == "" then null else
        // $hook_id end`: the shim's `${2:-}` turns a missing argv[2] into "".
        let hook_id = Some(hook_id)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        match provider {
            ProviderName::Claude => from_claude(value, event, hook_id, mcp),
            ProviderName::Cursor => from_cursor(value, event, hook_id, mcp),
        }
    }

    /// Auto-detecting variant of [`Self::from_provider_stdin`].
    ///
    /// Detects the host provider from `raw` via [`Self::detect_provider`],
    /// then translates accordingly. This is the Rust equivalent of the
    /// shim's full pipeline (detect host → select dialect → translate).
    /// `hook_id` and `mcp` follow [`Self::from_provider_stdin`]'s contract: an
    /// empty string yields a `hook_id` of `None`.
    pub fn from_provider_stdin_auto(
        raw: &str,
        event: HookEvent,
        hook_id: &str,
        mcp: Option<McpCall>,
    ) -> Result<Self> {
        let provider = Self::detect_provider(raw)?;
        Self::from_provider_stdin(provider, raw, event, hook_id, mcp)
    }
}

impl CanonicalOutput {
    /// Reference implementation of canonical → provider stdout translation.
    ///
    /// Same role as [`CanonicalInput::from_provider_stdin`]: drives test
    /// parity against the codegen'd jq programs; not invoked at hook-fire
    /// time.
    ///
    /// The result is the JSON value the shim prints, though the order of its
    /// keys may differ. On Claude Code's `PreCompact`, added context gives
    /// plain text instead, which is the same text the shim prints. An empty
    /// string means that the shim prints nothing.
    ///
    /// `hook_input` is the provider's hook input. It matters only where a
    /// route is a follow-up; pass [`Value::Null`] elsewhere.
    pub fn to_provider_stdout(
        &self,
        provider: ProviderName,
        event: HookEvent,
        hook_input: &Value,
    ) -> Result<String> {
        let route = answer_route_for(provider, event);
        Ok(match provider {
            ProviderName::Claude => to_claude_stdout(self, event, route),
            ProviderName::Cursor => to_cursor_stdout(self, route, hook_input),
        })
    }
}

fn from_claude(
    value: Value,
    event: HookEvent,
    hook_id: Option<String>,
    mcp: Option<McpCall>,
) -> Result<CanonicalInput> {
    let session_id = require_str(&value, "session_id", "Claude")?.to_string();
    let agent_id = value
        .get("agent_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let cwd: PathBuf = require_str(&value, "cwd", "Claude")?.into();
    let transcript_path = value
        .get("transcript_path")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let event_specific = claude_event_body(&value, event, mcp)?;
    Ok(CanonicalInput {
        schema_version: SCHEMA_VERSION.to_string(),
        provider: ProviderName::Claude,
        hook_id,
        session_id,
        agent_id,
        cwd,
        transcript_path,
        event_specific,
        provider_raw: value,
    })
}

fn from_cursor(
    value: Value,
    event: HookEvent,
    hook_id: Option<String>,
    mcp: Option<McpCall>,
) -> Result<CanonicalInput> {
    let (session_id, agent_id) = cursor_ids(&value, event)?;
    let cwd: PathBuf = value
        .get("workspace_roots")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Cursor payload missing workspace_roots[0]"))?
        .into();
    let transcript_path = value
        .get("transcript_path")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let event_specific = cursor_event_body(&value, event, mcp)?;
    Ok(CanonicalInput {
        schema_version: SCHEMA_VERSION.to_string(),
        provider: ProviderName::Cursor,
        hook_id,
        session_id,
        agent_id,
        cwd,
        transcript_path,
        event_specific,
        provider_raw: value,
    })
}

/// The canonical `session_id` and `agent_id` of a Cursor payload.
///
/// `agent_id` is `None` when the payload names no subagent, including a start
/// or stop that carries only the ID of the conversation that started one.
fn cursor_ids(value: &Value, event: HookEvent) -> Result<(String, Option<String>)> {
    let id = |key: &str| value.get(key).and_then(Value::as_str);
    let conversation = id("conversation_id");
    let (session, agent) = match event {
        // Cursor has not sent the subagent's conversation ID yet, so the ID of
        // the tool call that launched it is the only one there is.
        HookEvent::SubagentStart => (
            id("parent_conversation_id").or(conversation),
            id("subagent_id"),
        ),
        HookEvent::SubagentStop => (
            id("parent_conversation_id").or(conversation),
            id("child_conversation_id").or_else(|| id("subagent_id")),
        ),
        // On these events, `parent_agent_id` marks a subagent, and the event's
        // conversation is then the subagent's own. A start and a stop carry it
        // too, but their conversation is the starter's, so they can't share
        // this arm.
        HookEvent::PreToolUse
        | HookEvent::PostToolUse
        | HookEvent::PostToolUseFailure
        | HookEvent::SessionStart
        | HookEvent::SessionEnd
        | HookEvent::Stop
        | HookEvent::PreCompact
        | HookEvent::UserPromptSubmit => {
            let starter = id("parent_agent_id");
            (starter.or(conversation), starter.and(conversation))
        }
    };
    let session = session.ok_or_else(|| anyhow!("Cursor payload missing conversation_id"))?;
    Ok((session.to_string(), agent.map(str::to_string)))
}

fn claude_event_body(
    value: &Value,
    event: HookEvent,
    mcp: Option<McpCall>,
) -> Result<CanonicalInputBody> {
    Ok(match event {
        HookEvent::PreToolUse => CanonicalInputBody::PreToolUse {
            tool_name: require_str(value, "tool_name", "Claude PreToolUse")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::PostToolUse => CanonicalInputBody::PostToolUse {
            tool_name: require_str(value, "tool_name", "Claude PostToolUse")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            tool_response: value.get("tool_response").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::PostToolUseFailure => CanonicalInputBody::PostToolUseFailure {
            tool_name: require_str(value, "tool_name", "Claude PostToolUseFailure")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            tool_response: value.get("tool_response").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::UserPromptSubmit => CanonicalInputBody::UserPromptSubmit {
            prompt: optional_string(value, "prompt"),
        },
        HookEvent::SessionStart => CanonicalInputBody::SessionStart {},
        HookEvent::SessionEnd => CanonicalInputBody::SessionEnd {},
        HookEvent::Stop => CanonicalInputBody::Stop {
            stop_hook_active: claude_stop_hook_active(value),
        },
        HookEvent::PreCompact => CanonicalInputBody::PreCompact {},
        HookEvent::SubagentStart => CanonicalInputBody::SubagentStart {},
        HookEvent::SubagentStop => CanonicalInputBody::SubagentStop {
            stop_hook_active: claude_stop_hook_active(value),
        },
    })
}

fn cursor_event_body(
    value: &Value,
    event: HookEvent,
    mcp: Option<McpCall>,
) -> Result<CanonicalInputBody> {
    Ok(match event {
        HookEvent::PreToolUse => CanonicalInputBody::PreToolUse {
            tool_name: require_str(value, "tool_name", "Cursor preToolUse")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::PostToolUse => CanonicalInputBody::PostToolUse {
            tool_name: require_str(value, "tool_name", "Cursor postToolUse")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            // Cursor exposes `tool_output` as an always-JSON-encoded string;
            // canonical `tool_response` is provider-shaped in v1 (the raw
            // value also lives in `provider_raw`). v2 may normalize.
            tool_response: value.get("tool_output").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::PostToolUseFailure => CanonicalInputBody::PostToolUseFailure {
            tool_name: require_str(value, "tool_name", "Cursor postToolUseFailure")?.to_string(),
            tool_use_id: optional_string(value, "tool_use_id"),
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            tool_response: value.get("tool_output").cloned().unwrap_or(Value::Null),
            mcp,
        },
        HookEvent::UserPromptSubmit => CanonicalInputBody::UserPromptSubmit {
            prompt: optional_string(value, "prompt"),
        },
        HookEvent::SessionStart => CanonicalInputBody::SessionStart {},
        HookEvent::SessionEnd => CanonicalInputBody::SessionEnd {},
        HookEvent::Stop => CanonicalInputBody::Stop {
            stop_hook_active: cursor_stop_hook_active(value),
        },
        HookEvent::PreCompact => CanonicalInputBody::PreCompact {},
        HookEvent::SubagentStart => CanonicalInputBody::SubagentStart {},
        HookEvent::SubagentStop => CanonicalInputBody::SubagentStop {
            stop_hook_active: cursor_stop_hook_active(value),
        },
    })
}

/// Minimal valid provider-native JSON payload for the given (`provider`,
/// `event`) pair.
///
/// Returns a `&'static str` containing compact JSON with just enough
/// fields to pass through the shim's jq translation pipeline. Used by
/// `agentspec hook test` as the default payload when the user doesn't
/// supply one, and by unit tests to exercise `CanonicalInput::from_provider_stdin`.
pub fn provider_fixture(provider: ProviderName, event: HookEvent) -> &'static str {
    match (provider, event) {
        (ProviderName::Claude, HookEvent::PreToolUse) => {
            r#"{"session_id":"sess","agent_id":null,"cwd":"/p","transcript_path":"/t","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"}}"#
        }
        (ProviderName::Claude, HookEvent::PostToolUse) => {
            r#"{"session_id":"sess","cwd":"/p","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"},"tool_response":{"stdout":"hi"}}"#
        }
        (ProviderName::Claude, HookEvent::PostToolUseFailure) => {
            r#"{"session_id":"sess","cwd":"/p","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"ls"},"tool_response":{"error":"boom"}}"#
        }
        (ProviderName::Claude, HookEvent::UserPromptSubmit) => {
            r#"{"session_id":"sess","cwd":"/p","prompt":"hello"}"#
        }
        (ProviderName::Claude, HookEvent::Stop | HookEvent::SubagentStop) => {
            r#"{"session_id":"sess","cwd":"/p","stop_hook_active":false}"#
        }
        (ProviderName::Claude, _) => r#"{"session_id":"sess","cwd":"/p"}"#,
        (ProviderName::Cursor, HookEvent::PreToolUse) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"tool_name":"Shell","tool_use_id":"t1","tool_input":{"command":"ls"}}"#
        }
        (ProviderName::Cursor, HookEvent::PostToolUse) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"tool_name":"Shell","tool_use_id":"t1","tool_input":{"command":"ls"},"tool_output":"{\"stdout\":\"hi\"}"}"#
        }
        (ProviderName::Cursor, HookEvent::PostToolUseFailure) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"tool_name":"Shell","tool_use_id":"t1","tool_input":{"command":"ls"},"tool_output":"{\"error\":\"boom\"}"}"#
        }
        (ProviderName::Cursor, HookEvent::UserPromptSubmit) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"prompt":"hello"}"#
        }
        (ProviderName::Cursor, HookEvent::Stop) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"],"status":"completed","loop_count":0}"#
        }
        (ProviderName::Cursor, HookEvent::SubagentStart) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","parent_conversation_id":"conv","subagent_id":"call-1","tool_call_id":"call-1","workspace_roots":["/p"]}"#
        }
        (ProviderName::Cursor, HookEvent::SubagentStop) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","parent_conversation_id":"conv","subagent_id":"call-1","child_conversation_id":"child","workspace_roots":["/p"],"status":"completed","loop_count":0}"#
        }
        (ProviderName::Cursor, _) => {
            r#"{"cursor_version":"3.2","conversation_id":"conv","workspace_roots":["/p"]}"#
        }
    }
}

fn claude_stop_hook_active(value: &Value) -> bool {
    value.get("stop_hook_active") == Some(&Value::Bool(true))
}

/// Cursor counts the times a hook has kept the agent working, starting at 0.
fn cursor_stop_hook_active(value: &Value) -> bool {
    value
        .get("loop_count")
        .and_then(Value::as_f64)
        .is_some_and(|count| count > 0.0)
}

fn require_str<'a>(value: &'a Value, key: &str, ctx: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("{ctx} payload missing required string field `{key}`"))
}

fn optional_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn answer_route_for(provider: ProviderName, event: HookEvent) -> AnswerRoute {
    crate::provider::Provider::from(provider)
        .adapter()
        .answer_route(event)
        .unwrap_or(AnswerRoute::IGNORED)
}

// Empty-output contract: the result is empty when the event can carry out
// nothing the script answered. An empty JSON object is not neutral on Claude
// Code, whose `PreCompact` passes it into the summary request.
fn to_claude_stdout(output: &CanonicalOutput, event: HookEvent, route: AnswerRoute) -> String {
    let denied = output.permission_decision == Some(PermissionDecision::Deny);
    let context = non_empty(output.additional_context.as_ref());
    let mut top = serde_json::Map::new();
    match route.deny {
        DenyForm::Permission => return claude_permission_stdout(output, event),
        DenyForm::Block => {
            if denied {
                top.insert("decision".into(), json!("block"));
                if let Some(reason) = deny_reason(output, route.reason_reader) {
                    top.insert("reason".into(), json!(reason));
                }
            }
        }
        DenyForm::StopPrompt | DenyForm::FollowUp | DenyForm::AsContext | DenyForm::Ignored => {}
    }
    match route.context {
        ContextForm::AdditionalContext => {
            if let Some(context) = context {
                top.insert(
                    "hookSpecificOutput".into(),
                    json!({
                        "hookEventName": event.pascal_case(),
                        "additionalContext": context,
                    }),
                );
            }
        }
        // Claude Code writes no summary after a deny, and rejects the two together.
        ContextForm::SummaryInstructions => {
            if !denied {
                return context.map(summary_instructions).unwrap_or_default();
            }
        }
        ContextForm::FollowUp | ContextForm::Ignored => {}
    }
    if top.is_empty() {
        String::new()
    } else {
        Value::Object(top).to_string()
    }
}

/// Claude Code's `PreToolUse` output, the one event with a permission field.
fn claude_permission_stdout(output: &CanonicalOutput, event: HookEvent) -> String {
    let mut inner = serde_json::Map::new();
    if let Some(decision) = output.permission_decision {
        inner.insert("permissionDecision".into(), json!(decision));
    }
    let reason = output
        .decision_reason
        .as_deref()
        .or(output.user_facing_message.as_deref());
    if let Some(r) = reason {
        inner.insert("permissionDecisionReason".into(), json!(r));
    }
    if let Some(ctx) = &output.additional_context {
        inner.insert("additionalContext".into(), json!(ctx));
    }
    if let Some(input) = &output.updated_input {
        inner.insert("updatedInput".into(), input.clone());
    }
    if inner.is_empty() {
        return String::new();
    }
    inner.insert("hookEventName".into(), json!(event.pascal_case()));
    json!({ "hookSpecificOutput": inner }).to_string()
}

/// `context` as the text Claude Code adds to the summary request.
fn summary_instructions(context: &str) -> String {
    let starts_with_brace = context.chars().find(|c| *c > ' ') == Some('{');
    if starts_with_brace {
        format!("{BRACED_CONTEXT_HEADING}\n{context}")
    } else {
        context.to_string()
    }
}

// Empty-output contract: the result is `{}` when the event can carry out
// nothing the script answered. Cursor's runtime treats `{}` as "no opinion".
fn to_cursor_stdout(output: &CanonicalOutput, route: AnswerRoute, hook_input: &Value) -> String {
    if route.reason_reader == Some(ReasonReader::Both) {
        return cursor_permission_stdout(output);
    }
    let denied = output.permission_decision == Some(PermissionDecision::Deny);
    let reason = deny_reason(output, route.reason_reader);
    let context = non_empty(output.additional_context.as_ref());
    let deny_and_context = |without_reason| {
        let deny = denied.then(|| reason.unwrap_or(without_reason));
        let parts: Vec<&str> = deny.into_iter().chain(context).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    };

    let mut map = serde_json::Map::new();
    match route.deny {
        DenyForm::Permission => {
            let decision = match (output.permission_decision, route.ask) {
                (Some(PermissionDecision::Ask), AskForm::AsDeny) => Some(PermissionDecision::Deny),
                (Some(PermissionDecision::Ask), AskForm::Ignored) => None,
                (decision, _) => decision,
            };
            if let Some(decision) = decision {
                map.insert("permission".into(), json!(decision));
            }
            if decision == Some(PermissionDecision::Deny)
                && let Some(reason) = reason
            {
                map.insert("user_message".into(), json!(reason));
            }
        }
        DenyForm::StopPrompt => {
            if denied {
                map.insert("continue".into(), json!(false));
                if let Some(reason) = reason {
                    map.insert("user_message".into(), json!(reason));
                }
            }
        }
        DenyForm::FollowUp => {
            if accepts_follow_up(hook_input)
                && let Some(message) = deny_and_context(STOP_DENY_WITHOUT_REASON)
            {
                map.insert("followup_message".into(), json!(message));
            }
        }
        DenyForm::AsContext => {
            if let Some(message) = deny_and_context(TOOL_DENY_WITHOUT_REASON) {
                map.insert("additional_context".into(), json!(message));
            }
        }
        DenyForm::Block | DenyForm::Ignored => {}
    }
    match route.context {
        ContextForm::AdditionalContext => {
            if let Some(context) = context {
                // `DenyForm::AsContext` has already written it, after the reason.
                map.entry("additional_context")
                    .or_insert_with(|| json!(context));
            }
        }
        // `DenyForm::FollowUp` has already written it, after the reason.
        ContextForm::FollowUp | ContextForm::SummaryInstructions | ContextForm::Ignored => {}
    }
    if route.shows_user_message
        && let Some(message) = non_empty(output.user_facing_message.as_ref())
    {
        map.insert("user_message".into(), json!(message));
    }
    Value::Object(map).to_string()
}

/// Cursor's `preToolUse` output, which has a field for every answer.
fn cursor_permission_stdout(output: &CanonicalOutput) -> String {
    let mut map = serde_json::Map::new();
    if let Some(decision) = output.permission_decision {
        map.insert("permission".into(), json!(decision));
    }
    if let Some(reason) = &output.decision_reason {
        map.insert("agent_message".into(), json!(reason));
    }
    if let Some(msg) = &output.user_facing_message {
        map.insert("user_message".into(), json!(msg));
    }
    if let Some(ctx) = &output.additional_context {
        map.insert("additional_context".into(), json!(ctx));
    }
    if let Some(input) = &output.updated_input {
        map.insert("updated_input".into(), input.clone());
    }
    Value::Object(map).to_string()
}

/// Whether a follow-up may start another turn after this Cursor stop: the run
/// completed, and hooks have not used up their follow-ups in a row.
fn accepts_follow_up(hook_input: &Value) -> bool {
    hook_input.get("status").and_then(Value::as_str) == Some("completed")
        && hook_input
            .get("loop_count")
            .and_then(Value::as_f64)
            .is_some_and(|count| count < f64::from(CURSOR_FOLLOW_UP_LIMIT))
}

/// The one text to give as a deny's reason, for a provider with one slot.
fn deny_reason(output: &CanonicalOutput, reader: Option<ReasonReader>) -> Option<&str> {
    let for_agent = non_empty(output.decision_reason.as_ref());
    let for_user = non_empty(output.user_facing_message.as_ref());
    match reader {
        Some(ReasonReader::Agent) => for_agent.or(for_user),
        Some(ReasonReader::User) => for_user.or(for_agent),
        Some(ReasonReader::Both) | None => None,
    }
}

fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use clap::ValueEnum as _;

    use super::*;
    use crate::provider::Provider;
    use crate::spec::ToolFrontmatter;

    /// `agentspec hook test` feeds a sample to the author's script, so a tool
    /// sample has to carry a name the provider really gives its shell tool.
    #[test]
    fn test_provider_fixture_names_the_shell_tool_as_the_adapter_does() {
        for provider in [ProviderName::Claude, ProviderName::Cursor] {
            let names = Provider::from(provider)
                .adapter()
                .matcher_tool_names(&ToolFrontmatter::Shell);
            for event in [
                HookEvent::PreToolUse,
                HookEvent::PostToolUse,
                HookEvent::PostToolUseFailure,
            ] {
                let sample: Value =
                    serde_json::from_str(provider_fixture(provider, event)).expect("sample JSON");
                let name = sample["tool_name"].as_str().expect("tool_name");
                assert!(
                    names.contains(&name),
                    "{provider:?} {event:?} sample names its tool {name:?}, not one of {names:?}"
                );
            }
        }
    }

    #[test]
    fn provider_name_provider_conversion_round_trips() {
        for name in [ProviderName::Claude, ProviderName::Cursor] {
            assert_eq!(
                ProviderName::try_from(crate::provider::Provider::from(name)),
                Ok(name)
            );
        }
    }

    fn claude_pre_tool_use_raw() -> &'static str {
        r#"{
            "session_id": "sess-abc",
            "transcript_path": "/tmp/transcript.jsonl",
            "cwd": "/home/u/proj",
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_use_id": "toolu_01",
            "tool_input": { "command": "ls", "description": "list" }
        }"#
    }

    fn cursor_pre_tool_use_raw() -> &'static str {
        r#"{
            "cursor_version": "3.2.21",
            "conversation_id": "conv-abc",
            "workspace_roots": ["/home/u/proj"],
            "hook_event_name": "preToolUse",
            "tool_name": "shell",
            "tool_use_id": "tu-1",
            "tool_input": { "command": "ls" }
        }"#
    }

    fn cursor_pre_tool_use_subagent_raw() -> &'static str {
        r#"{
            "cursor_version": "3.2.21",
            "conversation_id": "child-id",
            "parent_agent_id": "root-id",
            "agent_id": "child-id",
            "workspace_roots": ["/home/u/proj"],
            "hook_event_name": "preToolUse",
            "tool_name": "shell",
            "tool_use_id": "tu-1",
            "tool_input": { "command": "ls" }
        }"#
    }

    fn claude_pre_tool_use_subagent_raw() -> &'static str {
        r#"{
            "session_id": "sess-abc",
            "agent_id": "sub-1",
            "cwd": "/home/u/proj",
            "tool_name": "Bash",
            "tool_use_id": "toolu_01",
            "tool_input": { "command": "ls" }
        }"#
    }

    #[test]
    fn claude_pre_tool_use_round_trip() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate Claude PreToolUse");
        assert_eq!(input.schema_version, SCHEMA_VERSION);
        assert_eq!(input.provider, ProviderName::Claude);
        assert_eq!(input.session_id, "sess-abc");
        assert_eq!(input.agent_id, None);
        assert_eq!(input.cwd, PathBuf::from("/home/u/proj"));
        assert_eq!(
            input.transcript_path,
            Some(PathBuf::from("/tmp/transcript.jsonl"))
        );
        let CanonicalInputBody::PreToolUse {
            tool_name,
            tool_use_id,
            tool_input,
            mcp,
        } = &input.event_specific
        else {
            panic!("expected PreToolUse, got {:?}", input.event_specific);
        };
        assert_eq!(tool_name, "Bash");
        assert_eq!(tool_use_id, "toolu_01");
        assert_eq!(tool_input["command"], "ls");
        assert_eq!(tool_input["description"], "list");
        assert_eq!(*mcp, None);
        assert_eq!(input.event(), HookEvent::PreToolUse);
    }

    #[test]
    fn cursor_pre_tool_use_top_level() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Cursor,
            cursor_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate Cursor preToolUse");
        assert_eq!(input.provider, ProviderName::Cursor);
        assert_eq!(input.session_id, "conv-abc");
        assert_eq!(input.agent_id, None);
        assert_eq!(input.cwd, PathBuf::from("/home/u/proj"));
        assert_eq!(input.transcript_path, None);
        let CanonicalInputBody::PreToolUse {
            tool_name,
            tool_input,
            ..
        } = &input.event_specific
        else {
            panic!("expected PreToolUse, got {:?}", input.event_specific);
        };
        assert_eq!(tool_name, "shell");
        assert_eq!(tool_input["command"], "ls");
    }

    #[test]
    fn cursor_pre_tool_use_subagent_reconstruction() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Cursor,
            cursor_pre_tool_use_subagent_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate Cursor subagent preToolUse");
        // Subagent: parent_agent_id → canonical session_id; conversation_id → agent_id.
        assert_eq!(input.session_id, "root-id");
        assert_eq!(input.agent_id.as_deref(), Some("child-id"));
    }

    /// A Cursor payload holding `ids` beside the fields every tool event needs.
    fn cursor_payload(ids: &Value) -> String {
        let mut payload = json!({
            "cursor_version": "3.36.4",
            "workspace_roots": ["/home/u/proj"],
            "tool_name": "Shell",
            "tool_use_id": "tu-1",
            "tool_input": { "command": "ls" },
        });
        let fields = payload.as_object_mut().expect("payload is an object");
        fields.extend(ids.as_object().expect("ids are an object").clone());
        payload.to_string()
    }

    fn cursor_canonical_ids(event: HookEvent, ids: &Value) -> (String, Option<String>) {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Cursor,
            &cursor_payload(ids),
            event,
            "",
            None,
        )
        .unwrap_or_else(|e| panic!("translate Cursor {event:?} with {ids}: {e}"));
        (input.session_id, input.agent_id)
    }

    fn some_ids(session: &str, agent: &str) -> (String, Option<String>) {
        (session.to_string(), Some(agent.to_string()))
    }

    #[test]
    fn cursor_subagent_start_names_the_launch_id() {
        // A Grok model's launch ID holds a line break.
        let launch = "call-7c1d-2\nfc_9a4e_0";
        let ids = json!({
            "conversation_id": "main-id",
            "parent_conversation_id": "main-id",
            "parent_agent_id": "main-id",
            "subagent_id": launch,
            "tool_call_id": launch,
        });
        assert_eq!(
            cursor_canonical_ids(HookEvent::SubagentStart, &ids),
            some_ids("main-id", launch)
        );
    }

    #[test]
    fn cursor_subagent_start_without_launch_id_has_no_agent_id() {
        let ids = json!({
            "conversation_id": "main-id",
            "parent_conversation_id": "main-id",
            "parent_agent_id": "main-id",
        });
        assert_eq!(
            cursor_canonical_ids(HookEvent::SubagentStart, &ids),
            ("main-id".to_string(), None)
        );
    }

    #[test]
    fn cursor_subagent_stop_names_the_child_conversation() {
        let mut ids = json!({
            "conversation_id": "main-id",
            "parent_conversation_id": "main-id",
            "parent_agent_id": "main-id",
            "subagent_id": "call-1",
            "child_conversation_id": "child-id",
        });
        assert_eq!(
            cursor_canonical_ids(HookEvent::SubagentStop, &ids),
            some_ids("main-id", "child-id")
        );
        ids.as_object_mut()
            .expect("ids are an object")
            .remove("child_conversation_id");
        assert_eq!(
            cursor_canonical_ids(HookEvent::SubagentStop, &ids),
            some_ids("main-id", "call-1")
        );
    }

    #[test]
    fn cursor_inner_subagent_tool_call_names_the_outer_subagent() {
        let ids = json!({
            "conversation_id": "inner-id",
            "agent_id": "inner-id",
            "parent_agent_id": "outer-id",
        });
        assert_eq!(
            cursor_canonical_ids(HookEvent::PreToolUse, &ids),
            some_ids("outer-id", "inner-id")
        );
    }

    #[test]
    fn cursor_session_end_in_a_subagent_names_the_subagent() {
        // A `sessionEnd` captured inside a subagent on Cursor 3.36.4 carried
        // `parent_agent_id` and no `agent_id`.
        let ids = json!({ "conversation_id": "child-id", "parent_agent_id": "main-id" });
        assert_eq!(
            cursor_canonical_ids(HookEvent::SessionEnd, &ids),
            some_ids("main-id", "child-id")
        );
    }

    #[test]
    fn cursor_tool_call_ignores_parent_conversation_id() {
        let ids = json!({ "conversation_id": "conv-id", "parent_conversation_id": "other-id" });
        assert_eq!(
            cursor_canonical_ids(HookEvent::PreToolUse, &ids),
            ("conv-id".to_string(), None)
        );
    }

    #[test]
    fn cursor_event_without_subagent_fields_has_no_agent_id() {
        for event in [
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
        ] {
            assert_eq!(
                cursor_canonical_ids(event, &json!({ "conversation_id": "main-id" })),
                ("main-id".to_string(), None),
                "{event:?}"
            );
        }
    }

    #[test]
    fn claude_subagent_preserves_agent_id() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_subagent_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate Claude subagent PreToolUse");
        assert_eq!(input.session_id, "sess-abc");
        assert_eq!(input.agent_id.as_deref(), Some("sub-1"));
    }

    #[test]
    fn provider_raw_round_trips_byte_equivalent() {
        let raw = claude_pre_tool_use_raw();
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            raw,
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate");
        let expected: Value = serde_json::from_str(raw).expect("parse raw");
        assert_eq!(input.provider_raw, expected);
    }

    #[test]
    fn claude_pre_tool_use_deny_output() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: Some("blocked".to_string()),
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let json_str = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("emit Claude stdout");
        let parsed: Value = serde_json::from_str(&json_str).expect("parse emitted");
        assert_eq!(parsed["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "blocked"
        );
    }

    #[test]
    fn cursor_pre_tool_use_deny_output() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: Some("blocked".to_string()),
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let json_str = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("emit Cursor stdout");
        let parsed: Value = serde_json::from_str(&json_str).expect("parse emitted");
        assert_eq!(parsed["permission"], "deny");
        assert_eq!(parsed["agent_message"], "blocked");
        assert!(parsed.get("user_message").is_none());
    }

    #[test]
    fn cursor_user_facing_message_populates_user_message() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: None,
            user_facing_message: Some("hello user".to_string()),
            additional_context: None,
            updated_input: None,
        };
        let json_str = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("emit Cursor stdout");
        let parsed: Value = serde_json::from_str(&json_str).expect("parse emitted");
        assert_eq!(parsed["user_message"], "hello user");
        assert!(parsed.get("agent_message").is_none());
    }

    #[test]
    fn claude_both_reasons_prefers_decision_reason() {
        // Documented behavior: Claude has one reason slot
        // (`permissionDecisionReason`) and `decision_reason` wins over
        // `user_facing_message` when both are set, since `decision_reason`
        // is the model-facing primary.
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: Some("for the model".to_string()),
            user_facing_message: Some("for the user".to_string()),
            additional_context: None,
            updated_input: None,
        };
        let json_str = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("emit Claude stdout");
        let parsed: Value = serde_json::from_str(&json_str).expect("parse emitted");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "for the model"
        );
    }

    #[test]
    fn claude_user_facing_message_fallback_when_no_decision_reason() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: None,
            user_facing_message: Some("for the user".to_string()),
            additional_context: None,
            updated_input: None,
        };
        let json_str = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("emit Claude stdout");
        let parsed: Value = serde_json::from_str(&json_str).expect("parse emitted");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "for the user"
        );
    }

    #[test]
    fn schema_version_always_populated_on_canonical_input() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate");
        let serialized = serde_json::to_value(&input).expect("serialize");
        assert_eq!(serialized["schema_version"], SCHEMA_VERSION);
    }

    #[test]
    fn canonical_output_skip_serializing_none() {
        // With every Option None, the wire form should be just
        // `{"schema_version": "1.4.0"}` exactly — proving
        // `serde_with::skip_serializing_none` is honored on every
        // Option field.
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let json_str = serde_json::to_string(&out).expect("serialize");
        assert_eq!(json_str, r#"{"schema_version":"1.4.0"}"#);
    }

    #[test]
    fn from_provider_stdin_carries_hook_id() {
        for (provider, raw) in [
            (ProviderName::Claude, claude_pre_tool_use_raw()),
            (ProviderName::Cursor, cursor_pre_tool_use_raw()),
        ] {
            let input = CanonicalInput::from_provider_stdin(
                provider,
                raw,
                HookEvent::PreToolUse,
                "audit-bash",
                None,
            )
            .unwrap_or_else(|e| panic!("translate {provider:?}: {e}"));
            assert_eq!(
                input.hook_id,
                Some("audit-bash".to_string()),
                "{provider:?}"
            );
            let serialized = serde_json::to_value(&input).expect("serialize");
            assert_eq!(serialized["hook_id"], "audit-bash", "{provider:?}");
        }
    }

    #[test]
    fn from_provider_stdin_empty_hook_id_is_none() {
        for (provider, raw) in [
            (ProviderName::Claude, claude_pre_tool_use_raw()),
            (ProviderName::Cursor, cursor_pre_tool_use_raw()),
        ] {
            let input =
                CanonicalInput::from_provider_stdin(provider, raw, HookEvent::PreToolUse, "", None)
                    .unwrap_or_else(|e| panic!("translate {provider:?}: {e}"));
            assert_eq!(input.hook_id, None, "{provider:?}");
            let serialized = serde_json::to_value(&input).expect("serialize");
            let object = serialized
                .as_object()
                .expect("canonical input is an object");
            assert_eq!(object.get("hook_id"), Some(&Value::Null), "{provider:?}");
        }
    }

    #[test]
    fn canonical_input_deserializes_without_hook_id() {
        // A shim compiled before schema 1.1.0 emits no `hook_id` key at all.
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "audit-bash",
            None,
        )
        .expect("translate");
        let mut value = serde_json::to_value(&input).expect("serialize");
        value
            .as_object_mut()
            .expect("canonical input is an object")
            .remove("hook_id")
            .expect("serialized input carries hook_id");
        let parsed: CanonicalInput =
            serde_json::from_value(value).expect("deserialize payload without hook_id");
        assert_eq!(parsed.hook_id, None);
    }

    /// The canonical `stop_hook_active` that `raw` translates to, read from
    /// the wire form a hook script sees.
    fn stop_hook_active(provider: ProviderName, event: HookEvent, raw: &str) -> Value {
        let input = CanonicalInput::from_provider_stdin(provider, raw, event, "", None)
            .unwrap_or_else(|e| panic!("translate {provider:?}/{event:?}: {e}"));
        serde_json::to_value(&input).expect("serialize")["stop_hook_active"].clone()
    }

    #[test]
    fn stop_hook_active_tells_a_repeat_from_a_first_stop() {
        let cases = [
            (
                ProviderName::Claude,
                r#"{"session_id":"s","cwd":"/p","stop_hook_active":true}"#,
            ),
            (
                ProviderName::Cursor,
                r#"{"conversation_id":"c","workspace_roots":["/p"],"loop_count":1}"#,
            ),
        ];
        for (provider, repeat) in cases {
            for event in [HookEvent::Stop, HookEvent::SubagentStop] {
                let first = provider_fixture(provider, event);
                assert_eq!(
                    stop_hook_active(provider, event, first),
                    json!(false),
                    "first stop, {provider:?}/{event:?}"
                );
                assert_eq!(
                    stop_hook_active(provider, event, repeat),
                    json!(true),
                    "repeat stop, {provider:?}/{event:?}"
                );
            }
        }
    }

    #[test]
    fn stop_hook_active_is_false_without_cursor_loop_count() {
        let raw = r#"{"conversation_id":"c","workspace_roots":["/p"]}"#;
        for event in [HookEvent::Stop, HookEvent::SubagentStop] {
            assert_eq!(
                stop_hook_active(ProviderName::Cursor, event, raw),
                json!(false),
                "{event:?}"
            );
        }
    }

    #[test]
    fn canonical_input_deserializes_without_stop_hook_active() {
        // A shim compiled before schema 1.2.0 emits no `stop_hook_active` key.
        for event in ["stop", "subagent_stop"] {
            let payload = json!({
                "schema_version": "1.0.0",
                "provider": "claude",
                "event": event,
                "session_id": "s",
                "agent_id": null,
                "cwd": "/p",
                "transcript_path": null,
                "provider_raw": {},
            });
            let parsed: CanonicalInput = serde_json::from_value(payload)
                .expect("deserialize payload without stop_hook_active");
            assert!(
                matches!(
                    parsed.event_specific,
                    CanonicalInputBody::Stop {
                        stop_hook_active: false
                    } | CanonicalInputBody::SubagentStop {
                        stop_hook_active: false
                    }
                ),
                "{event}: {:?}",
                parsed.event_specific
            );
        }
    }

    /// The `mcp` value of a tool event's body.
    fn mcp_of(body: &CanonicalInputBody) -> Option<&McpCall> {
        match body {
            CanonicalInputBody::PreToolUse { mcp, .. }
            | CanonicalInputBody::PostToolUse { mcp, .. }
            | CanonicalInputBody::PostToolUseFailure { mcp, .. } => mcp.as_ref(),
            CanonicalInputBody::SessionStart {}
            | CanonicalInputBody::SessionEnd {}
            | CanonicalInputBody::Stop { .. }
            | CanonicalInputBody::PreCompact {}
            | CanonicalInputBody::SubagentStart {}
            | CanonicalInputBody::SubagentStop { .. }
            | CanonicalInputBody::UserPromptSubmit { .. } => {
                panic!("not a tool event: {body:?}")
            }
        }
    }

    #[test]
    fn mcp_fields_appear_only_for_a_call_through_an_mcp_table() {
        let call = |server: Option<&str>| McpCall {
            mcp_server: server.map(str::to_string),
            mcp_tools: vec!["search".to_string()],
        };
        for provider in [ProviderName::Claude, ProviderName::Cursor] {
            for event in [
                HookEvent::PreToolUse,
                HookEvent::PostToolUse,
                HookEvent::PostToolUseFailure,
            ] {
                for (mcp, server_field, tools_field) in [
                    (None, None, None),
                    (Some(call(None)), Some(Value::Null), Some(json!(["search"]))),
                    (
                        Some(call(Some("quip"))),
                        Some(json!("quip")),
                        Some(json!(["search"])),
                    ),
                ] {
                    let input = CanonicalInput::from_provider_stdin(
                        provider,
                        provider_fixture(provider, event),
                        event,
                        "",
                        mcp.clone(),
                    )
                    .unwrap_or_else(|e| panic!("translate {provider:?}/{event:?}: {e}"));
                    let wire = serde_json::to_value(&input).expect("serialize");
                    let context = format!("{provider:?}/{event:?} for {mcp:?}");
                    assert_eq!(wire.get("mcp_server"), server_field.as_ref(), "{context}");
                    assert_eq!(wire.get("mcp_tools"), tools_field.as_ref(), "{context}");
                    let parsed: CanonicalInput = serde_json::from_value(wire)
                        .unwrap_or_else(|e| panic!("deserialize {context}: {e}"));
                    assert_eq!(mcp_of(&parsed.event_specific), mcp.as_ref(), "{context}");
                }
            }
        }
    }

    #[test]
    fn partial_mcp_fields_deserialize_without_an_error() {
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate");
        let wire = serde_json::to_value(&input).expect("serialize");
        let unknown_server = McpCall {
            mcp_server: None,
            mcp_tools: vec!["search".to_string()],
        };
        for (fields, expected) in [
            (json!({ "mcp_server": "quip" }), None),
            (json!({ "mcp_server": "quip", "mcp_tools": "search" }), None),
            (json!({ "mcp_server": 5, "mcp_tools": ["search"] }), None),
            (json!({ "mcp_tools": ["search"] }), Some(&unknown_server)),
        ] {
            let mut payload = wire.clone();
            payload
                .as_object_mut()
                .expect("canonical input is an object")
                .extend(fields.as_object().expect("fields are an object").clone());
            let parsed: CanonicalInput = serde_json::from_value(payload)
                .unwrap_or_else(|e| panic!("deserialize with {fields}: {e}"));
            assert_eq!(mcp_of(&parsed.event_specific), expected, "{fields}");
        }
    }

    #[test]
    fn canonical_output_default_schema_version_on_deserialize() {
        // A user script that omits `schema_version` should still
        // deserialize cleanly, with the field defaulted to the current
        // build's `SCHEMA_VERSION`.
        let parsed: CanonicalOutput =
            serde_json::from_str(r#"{"permission_decision":"deny"}"#).expect("parse");
        assert_eq!(parsed.schema_version, SCHEMA_VERSION);
        assert_eq!(parsed.permission_decision, Some(PermissionDecision::Deny));
    }

    #[test]
    fn input_wire_form_has_single_event_field() {
        // The outer struct omits `event` and lets `CanonicalInputBody`'s
        // serde tag supply it — regression guard against accidentally
        // reintroducing a duplicate `event` field on the outer struct.
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Claude,
            claude_pre_tool_use_raw(),
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate");
        let serialized = serde_json::to_string(&input).expect("serialize");
        let event_occurrences = serialized.matches(r#""event":"#).count();
        assert_eq!(
            event_occurrences, 1,
            "expected exactly one `event` key on the wire, got {event_occurrences}: {serialized}"
        );
    }

    #[test]
    fn every_event_has_envelope_only_round_trip() {
        // Property-style: for every HookEvent variant, both providers can
        // produce a canonical input given an envelope-only stub payload.
        // This guards against missing match arms in claude_event_body /
        // cursor_event_body when new HookEvent variants land.
        let events = [
            HookEvent::SessionStart,
            HookEvent::SessionEnd,
            HookEvent::Stop,
            HookEvent::PreCompact,
            HookEvent::SubagentStart,
            HookEvent::SubagentStop,
        ];
        for event in events {
            // The `hook_event_name` literal on these fixtures is
            // intentionally constant — the translation dispatches on the
            // Rust `event` parameter, not on the payload's event-name
            // field, so a single envelope-only fixture works for every
            // event in this loop.
            let claude_raw = r#"{"session_id":"s","cwd":"/p"}"#;
            let cursor_raw = r#"{"conversation_id":"c","workspace_roots":["/p"]}"#;
            let claude = CanonicalInput::from_provider_stdin(
                ProviderName::Claude,
                claude_raw,
                event,
                "",
                None,
            )
            .unwrap_or_else(|e| panic!("Claude {event:?} failed: {e}"));
            let cursor = CanonicalInput::from_provider_stdin(
                ProviderName::Cursor,
                cursor_raw,
                event,
                "",
                None,
            )
            .unwrap_or_else(|e| panic!("Cursor {event:?} failed: {e}"));
            assert_eq!(claude.event(), event);
            assert_eq!(cursor.event(), event);
        }
    }

    #[test]
    fn permission_decision_allow_renders_lowercase() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Allow),
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let claude = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("Claude allow");
        let cursor = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("Cursor allow");
        let claude_v: Value = serde_json::from_str(&claude).expect("parse Claude");
        let cursor_v: Value = serde_json::from_str(&cursor).expect("parse Cursor");
        assert_eq!(
            claude_v["hookSpecificOutput"]["permissionDecision"],
            "allow"
        );
        assert_eq!(cursor_v["permission"], "allow");
    }

    #[test]
    fn permission_decision_ask_renders_lowercase() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: Some(PermissionDecision::Ask),
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let claude = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("Claude ask");
        let cursor = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("Cursor ask");
        let claude_v: Value = serde_json::from_str(&claude).expect("parse Claude");
        let cursor_v: Value = serde_json::from_str(&cursor).expect("parse Cursor");
        assert_eq!(claude_v["hookSpecificOutput"]["permissionDecision"], "ask");
        assert_eq!(cursor_v["permission"], "ask");
    }

    #[test]
    fn additional_context_round_trip_both_providers() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: Some("hidden context".to_string()),
            updated_input: None,
        };
        let claude = out
            .to_provider_stdout(
                ProviderName::Claude,
                HookEvent::UserPromptSubmit,
                &Value::Null,
            )
            .expect("Claude additional_context");
        let cursor = out
            .to_provider_stdout(
                ProviderName::Cursor,
                HookEvent::UserPromptSubmit,
                &Value::Null,
            )
            .expect("Cursor additional_context");
        let claude_v: Value = serde_json::from_str(&claude).expect("parse Claude");
        let cursor_v: Value = serde_json::from_str(&cursor).expect("parse Cursor");
        assert_eq!(
            claude_v["hookSpecificOutput"]["additionalContext"],
            "hidden context"
        );
        assert_eq!(cursor_v["additional_context"], "hidden context");
    }

    #[test]
    fn updated_input_round_trip_both_providers() {
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: Some(json!({ "command": "ls -al" })),
        };
        let claude = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("Claude updated_input");
        let cursor = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("Cursor updated_input");
        let claude_v: Value = serde_json::from_str(&claude).expect("parse Claude");
        let cursor_v: Value = serde_json::from_str(&cursor).expect("parse Cursor");
        assert_eq!(
            claude_v["hookSpecificOutput"]["updatedInput"]["command"],
            "ls -al"
        );
        assert_eq!(cursor_v["updated_input"]["command"], "ls -al");
    }

    #[test]
    fn cursor_provider_raw_round_trips_byte_equivalent() {
        let raw = cursor_pre_tool_use_subagent_raw();
        let input = CanonicalInput::from_provider_stdin(
            ProviderName::Cursor,
            raw,
            HookEvent::PreToolUse,
            "",
            None,
        )
        .expect("translate Cursor");
        let expected: Value = serde_json::from_str(raw).expect("parse raw");
        assert_eq!(input.provider_raw, expected);
    }

    #[test]
    fn claude_all_none_output_emits_nothing() {
        // Locks in the documented empty-output contract: with nothing to
        // deliver, Claude Code gets no output rather than an envelope that
        // holds only `hookEventName`.
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let s = out
            .to_provider_stdout(ProviderName::Claude, HookEvent::PreToolUse, &Value::Null)
            .expect("Claude empty");
        assert_eq!(s, "");
    }

    #[test]
    fn cursor_all_none_output_emits_empty_object() {
        // Locks in the documented empty-output contract on Cursor: when
        // invoked with all decision fields None, the Rust ref impl emits
        // `{}`, as the jq program does.
        let out = CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        };
        let s = out
            .to_provider_stdout(ProviderName::Cursor, HookEvent::PreToolUse, &Value::Null)
            .expect("Cursor empty");
        assert_eq!(s, "{}");
    }

    fn no_answer() -> CanonicalOutput {
        CanonicalOutput {
            schema_version: SCHEMA_VERSION.to_string(),
            permission_decision: None,
            decision_reason: None,
            user_facing_message: None,
            additional_context: None,
            updated_input: None,
        }
    }

    /// A deny whose two reasons are `for_agent` and `for_user`.
    fn deny(for_agent: Option<&str>, for_user: Option<&str>) -> CanonicalOutput {
        CanonicalOutput {
            permission_decision: Some(PermissionDecision::Deny),
            decision_reason: for_agent.map(str::to_string),
            user_facing_message: for_user.map(str::to_string),
            ..no_answer()
        }
    }

    fn context(text: &str) -> CanonicalOutput {
        CanonicalOutput {
            additional_context: Some(text.to_string()),
            ..no_answer()
        }
    }

    /// A Cursor stop that accepts a follow-up.
    fn completed_stop() -> Value {
        json!({"status": "completed", "loop_count": 0})
    }

    /// The provider's output as JSON, with no output as `Null`.
    fn provider_json(
        output: &CanonicalOutput,
        provider: ProviderName,
        event: HookEvent,
        hook_input: &Value,
    ) -> Value {
        let text = output
            .to_provider_stdout(provider, event, hook_input)
            .expect("to_provider_stdout");
        if text.is_empty() {
            return Value::Null;
        }
        serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{provider:?}/{event:?} printed {text:?}: {e}"))
    }

    /// Check a deny for "why", added context "ctx", both, and neither.
    fn assert_forms(provider: ProviderName, event: HookEvent, expected: [Value; 4]) {
        let both = CanonicalOutput {
            additional_context: Some("ctx".to_string()),
            ..deny(Some("why"), None)
        };
        let answers = [deny(Some("why"), None), context("ctx"), both, no_answer()];
        for (answer, expected) in answers.iter().zip(expected) {
            assert_eq!(
                provider_json(answer, provider, event, &completed_stop()),
                expected,
                "{provider:?}/{event:?} for {answer:?}"
            );
        }
    }

    #[test]
    fn claude_writes_each_events_own_forms() {
        let provider = ProviderName::Claude;
        assert_forms(
            provider,
            HookEvent::PreToolUse,
            [
                json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                    "permissionDecision": "deny", "permissionDecisionReason": "why"}}),
                json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                    "additionalContext": "ctx"}}),
                json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
                    "permissionDecision": "deny", "permissionDecisionReason": "why",
                    "additionalContext": "ctx"}}),
                Value::Null,
            ],
        );
        for event in [
            HookEvent::UserPromptSubmit,
            HookEvent::Stop,
            HookEvent::SubagentStop,
            HookEvent::PostToolUse,
            HookEvent::PostToolUseFailure,
        ] {
            let context = json!({"hookEventName": event.pascal_case(), "additionalContext": "ctx"});
            assert_forms(
                provider,
                event,
                [
                    json!({"decision": "block", "reason": "why"}),
                    json!({"hookSpecificOutput": context}),
                    json!({"decision": "block", "reason": "why", "hookSpecificOutput": context}),
                    Value::Null,
                ],
            );
        }
        for event in [HookEvent::SubagentStart, HookEvent::SessionStart] {
            let context = json!({"hookSpecificOutput":
                {"hookEventName": event.pascal_case(), "additionalContext": "ctx"}});
            assert_forms(
                provider,
                event,
                [Value::Null, context.clone(), context, Value::Null],
            );
        }
        assert_forms(
            provider,
            HookEvent::SessionEnd,
            [Value::Null, Value::Null, Value::Null, Value::Null],
        );
    }

    #[test]
    fn claude_pre_compact_blocks_or_prints_plain_text() {
        let print = |output: &CanonicalOutput| {
            output
                .to_provider_stdout(ProviderName::Claude, HookEvent::PreCompact, &Value::Null)
                .expect("to_provider_stdout")
        };
        let blocked = r#"{"decision":"block","reason":"why"}"#;
        assert_eq!(print(&deny(Some("why"), None)), blocked);
        // No summary is written after a deny, so the context has nowhere to go.
        let both = CanonicalOutput {
            additional_context: Some("ctx".to_string()),
            ..deny(Some("why"), None)
        };
        assert_eq!(print(&both), blocked);
        assert_eq!(print(&no_answer()), "");

        for (text, printed) in [
            ("keep the IDs\nand paths", "keep the IDs\nand paths"),
            ("a {braced} word", "a {braced} word"),
            ("{ keep }", "Context from a hook:\n{ keep }"),
            (" \n\t{ keep }", "Context from a hook:\n \n\t{ keep }"),
            ("", ""),
        ] {
            assert_eq!(print(&context(text)), printed, "{text:?}");
        }
    }

    #[test]
    fn cursor_writes_each_events_own_forms() {
        let provider = ProviderName::Cursor;
        let nothing = || json!({});
        assert_forms(
            provider,
            HookEvent::PreToolUse,
            [
                json!({"permission": "deny", "agent_message": "why"}),
                json!({"additional_context": "ctx"}),
                json!({"permission": "deny", "agent_message": "why", "additional_context": "ctx"}),
                nothing(),
            ],
        );
        assert_forms(
            provider,
            HookEvent::UserPromptSubmit,
            [
                json!({"continue": false, "user_message": "why"}),
                json!({"additional_context": "ctx"}),
                json!({"continue": false, "user_message": "why", "additional_context": "ctx"}),
                nothing(),
            ],
        );
        assert_forms(
            provider,
            HookEvent::Stop,
            [
                json!({"followup_message": "why"}),
                json!({"followup_message": "ctx"}),
                json!({"followup_message": "why\n\nctx"}),
                nothing(),
            ],
        );
        for event in [HookEvent::PostToolUse, HookEvent::PostToolUseFailure] {
            assert_forms(
                provider,
                event,
                [
                    json!({"additional_context": "why"}),
                    json!({"additional_context": "ctx"}),
                    json!({"additional_context": "why\n\nctx"}),
                    nothing(),
                ],
            );
        }
        let blocked = json!({"permission": "deny", "user_message": "why"});
        assert_forms(
            provider,
            HookEvent::SubagentStart,
            [blocked.clone(), nothing(), blocked, nothing()],
        );
        let context = json!({"additional_context": "ctx"});
        assert_forms(
            provider,
            HookEvent::SessionStart,
            [nothing(), context.clone(), context, nothing()],
        );
        // `assert_forms` passes a completed first stop, the one that would get
        // a follow-up on `stop`.
        for event in [
            HookEvent::SubagentStop,
            HookEvent::PreCompact,
            HookEvent::SessionEnd,
        ] {
            assert_forms(
                provider,
                event,
                [nothing(), nothing(), nothing(), nothing()],
            );
        }
    }

    #[test]
    fn reason_comes_from_the_message_its_reader_should_see() {
        use HookEvent::{PreCompact, PreToolUse, Stop, SubagentStart, UserPromptSubmit};
        use ProviderName::{Claude, Cursor};
        // The slot, then its text for the agent's message alone, the user's
        // alone, both, and neither.
        let agent_first = [Some("agent"), Some("user"), Some("agent"), None];
        let user_first = [Some("agent"), Some("user"), Some("user"), None];
        let agent_only = [Some("agent"), None, Some("agent"), None];
        let user_only = [None, Some("user"), Some("user"), None];
        let stop_text = [
            Some("agent"),
            Some("user"),
            Some("agent"),
            Some("A hook asked you to keep working and gave no reason."),
        ];
        let tool_text = [
            Some("agent"),
            Some("user"),
            Some("agent"),
            Some("A hook objected to this tool call and gave no reason."),
        ];
        let claude_permission = "/hookSpecificOutput/permissionDecisionReason";
        for (provider, event, slot, expected) in [
            (Claude, PreToolUse, claude_permission, agent_first),
            (Claude, Stop, "/reason", agent_first),
            (Claude, UserPromptSubmit, "/reason", user_first),
            (Claude, PreCompact, "/reason", user_first),
            (Cursor, PreToolUse, "/agent_message", agent_only),
            (Cursor, PreToolUse, "/user_message", user_only),
            (Cursor, UserPromptSubmit, "/user_message", user_first),
            (Cursor, SubagentStart, "/user_message", agent_first),
            (Cursor, PreCompact, "/user_message", user_only),
            (Cursor, Stop, "/followup_message", stop_text),
            (
                Cursor,
                HookEvent::PostToolUse,
                "/additional_context",
                tool_text,
            ),
        ] {
            let denies = [
                deny(Some("agent"), None),
                deny(None, Some("user")),
                deny(Some("agent"), Some("user")),
                deny(None, None),
            ];
            for (answer, expected) in denies.iter().zip(expected) {
                let printed = provider_json(answer, provider, event, &completed_stop());
                assert_eq!(
                    printed.pointer(slot).and_then(Value::as_str),
                    expected,
                    "{provider:?}/{event:?} {slot} for {answer:?}"
                );
            }
        }
    }

    #[test]
    fn deny_without_a_reason_still_takes_effect() {
        for (provider, event, expected) in [
            (
                ProviderName::Claude,
                HookEvent::Stop,
                json!({"decision": "block"}),
            ),
            (
                ProviderName::Claude,
                HookEvent::PreCompact,
                json!({"decision": "block"}),
            ),
            (
                ProviderName::Cursor,
                HookEvent::UserPromptSubmit,
                json!({"continue": false}),
            ),
            (
                ProviderName::Cursor,
                HookEvent::SubagentStart,
                json!({"permission": "deny"}),
            ),
        ] {
            for answer in [deny(None, None), deny(Some(""), Some(""))] {
                assert_eq!(
                    provider_json(&answer, provider, event, &Value::Null),
                    expected,
                    "{provider:?}/{event:?} for {answer:?}"
                );
            }
        }
    }

    #[test]
    fn empty_text_counts_as_none_outside_pre_tool_use() {
        let follow_up = |answer: &CanonicalOutput| {
            provider_json(
                answer,
                ProviderName::Cursor,
                HookEvent::Stop,
                &completed_stop(),
            )
        };
        assert_eq!(follow_up(&context("")), json!({}));
        assert_eq!(
            follow_up(&deny(Some(""), Some("user"))),
            json!({"followup_message": "user"})
        );
        assert_eq!(
            follow_up(&deny(Some(""), None)),
            json!({"followup_message": STOP_DENY_WITHOUT_REASON})
        );
        let reason_and_empty_context = CanonicalOutput {
            additional_context: Some(String::new()),
            ..deny(Some("why"), None)
        };
        assert_eq!(
            follow_up(&reason_and_empty_context),
            json!({"followup_message": "why"})
        );

        assert_eq!(
            provider_json(
                &context(""),
                ProviderName::Claude,
                HookEvent::Stop,
                &Value::Null
            ),
            Value::Null
        );
        assert_eq!(
            provider_json(
                &deny(Some(""), None),
                ProviderName::Claude,
                HookEvent::PreToolUse,
                &Value::Null
            )["hookSpecificOutput"]["permissionDecisionReason"],
            ""
        );
    }

    #[test]
    fn cursor_follow_up_needs_a_completed_run_below_the_limit() {
        for (hook_input, accepted) in [
            (json!({"status": "completed", "loop_count": 0}), true),
            (json!({"status": "completed", "loop_count": 4}), true),
            (json!({"status": "completed", "loop_count": 5}), false),
            (json!({"status": "completed", "loop_count": "0"}), false),
            (json!({"status": "completed", "loop_count": null}), false),
            (json!({"status": "aborted", "loop_count": 0}), false),
            (json!({"status": "error", "loop_count": 0}), false),
            (json!({"status": "completed"}), false),
            (json!({"loop_count": 0}), false),
            (Value::Null, false),
        ] {
            let expected = if accepted {
                json!({"followup_message": "why"})
            } else {
                json!({})
            };
            assert_eq!(
                provider_json(
                    &deny(Some("why"), None),
                    ProviderName::Cursor,
                    HookEvent::Stop,
                    &hook_input
                ),
                expected,
                "{hook_input}"
            );
        }
    }

    #[test]
    fn allow_and_ask_are_written_only_where_the_event_has_a_field_for_them() {
        let answer = |decision| CanonicalOutput {
            permission_decision: Some(decision),
            decision_reason: Some("why".to_string()),
            ..no_answer()
        };
        let (allow, ask) = (
            answer(PermissionDecision::Allow),
            answer(PermissionDecision::Ask),
        );
        let cursor =
            |answer, event| provider_json(answer, ProviderName::Cursor, event, &completed_stop());
        assert_eq!(
            cursor(&ask, HookEvent::SubagentStart),
            json!({"permission": "deny", "user_message": "why"})
        );
        assert_eq!(
            cursor(&allow, HookEvent::SubagentStart),
            json!({"permission": "allow"})
        );
        for answer in [&allow, &ask] {
            assert_eq!(cursor(answer, HookEvent::Stop), json!({}));
            assert_eq!(cursor(answer, HookEvent::UserPromptSubmit), json!({}));
            assert_eq!(
                provider_json(answer, ProviderName::Claude, HookEvent::Stop, &Value::Null),
                Value::Null
            );
        }
    }

    #[test]
    fn updated_input_is_written_only_before_a_tool_call() {
        let answer = CanonicalOutput {
            updated_input: Some(json!({"command": "ls"})),
            ..no_answer()
        };
        for event in HookEvent::value_variants()
            .iter()
            .copied()
            .filter(|event| *event != HookEvent::PreToolUse)
        {
            assert_eq!(
                provider_json(&answer, ProviderName::Claude, event, &completed_stop()),
                Value::Null,
                "{event:?}"
            );
            assert_eq!(
                provider_json(&answer, ProviderName::Cursor, event, &completed_stop()),
                json!({}),
                "{event:?}"
            );
        }
    }

    #[test]
    fn canonical_output_reads_null_as_absent() {
        let nulls = r#"{"schema_version":null,"permission_decision":null,"decision_reason":null,"user_facing_message":null,"additional_context":null,"updated_input":null}"#;
        let parsed: CanonicalOutput = serde_json::from_str(nulls).expect("nulls are absent");
        assert_eq!(
            serde_json::to_value(&parsed).expect("serialize"),
            json!({"schema_version": SCHEMA_VERSION})
        );
    }

    #[test]
    fn canonical_output_rejects_unknown_fields() {
        // `deny_unknown_fields` surfaces user-script typos as parse errors
        // rather than letting them no-op silently.
        let err = serde_json::from_str::<CanonicalOutput>(r#"{"permmission_decision":"deny"}"#)
            .expect_err("typo should reject");
        let msg = err.to_string();
        assert!(
            msg.contains("permmission_decision"),
            "expected error to name the unknown field, got: {msg}"
        );
    }

    #[test]
    fn provider_fixture_returns_parseable_json_for_all_pairs() {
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
                let fixture = super::provider_fixture(provider, event);
                let parsed: serde_json::Value = serde_json::from_str(fixture).unwrap_or_else(|e| {
                    panic!("fixture for {provider:?}/{event:?} is not valid JSON: {e}")
                });
                assert!(parsed.is_object(), "fixture must be a JSON object");
                let canonical =
                    CanonicalInput::from_provider_stdin(provider, fixture, event, "", None);
                assert!(
                    canonical.is_ok(),
                    "fixture for {provider:?}/{event:?} should parse as canonical input: {canonical:?}",
                );
            }
        }
    }
}
