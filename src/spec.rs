use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::de::{self, MapAccess, SeqAccess, Unexpected, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::provider::Provider;

#[derive(Clone, Debug)]
pub enum Spec {
    Agent(AgentSpec),
    Skill(SkillSpec),
    Rule(RuleSpec),
    Hook(HookSpec),
}

impl Spec {
    pub fn id(&self) -> &str {
        match self {
            Spec::Agent(s) => &s.frontmatter.id,
            Spec::Skill(s) => &s.frontmatter.id,
            Spec::Rule(s) => &s.frontmatter.id,
            Spec::Hook(s) => &s.frontmatter.id,
        }
    }

    pub fn body(&self) -> &str {
        match self {
            Spec::Agent(agent_spec) => &agent_spec.body,
            Spec::Skill(skill_spec) => &skill_spec.body,
            Spec::Rule(rule_spec) => &rule_spec.body,
            Spec::Hook(hook_spec) => &hook_spec.body,
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Spec::Agent(agent_spec) => &agent_spec.path,
            Spec::Skill(skill_spec) => &skill_spec.path,
            Spec::Rule(rule_spec) => &rule_spec.path,
            Spec::Hook(hook_spec) => &hook_spec.path,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Spec::Agent(s) => &s.frontmatter.description,
            Spec::Skill(s) => s.frontmatter.description.as_deref().unwrap_or_default(),
            Spec::Rule(s) => s.frontmatter.description.as_deref().unwrap_or_default(),
            Spec::Hook(s) => s.frontmatter.description.as_deref().unwrap_or_default(),
        }
    }

    pub fn tags(&self) -> &[String] {
        match self {
            Spec::Agent(s) => s.frontmatter.tags.as_deref().unwrap_or_default(),
            Spec::Skill(s) => s.frontmatter.tags.as_deref().unwrap_or_default(),
            Spec::Rule(s) => s.frontmatter.tags.as_deref().unwrap_or_default(),
            Spec::Hook(s) => s.frontmatter.tags.as_deref().unwrap_or_default(),
        }
    }

    pub fn spec_type(&self) -> &'static str {
        match self {
            Spec::Agent(_) => "agent",
            Spec::Skill(_) => "skill",
            Spec::Rule(_) => "rule",
            Spec::Hook(_) => "hook",
        }
    }

    /// The execution preset this spec names, if any.
    ///
    /// `Spec::Hook` has none: `HookFrontmatter` is `deny_unknown_fields` and
    /// declares no execution field, so a hooks entry naming a preset fails to
    /// parse. The same holds for [`Spec::declares_tools`] and
    /// [`Spec::declares_paths`].
    pub fn execution_preset(&self) -> Option<&str> {
        let execution = match self {
            Spec::Agent(s) => s.frontmatter.execution.as_ref(),
            Spec::Skill(s) => s.frontmatter.execution.as_ref(),
            Spec::Rule(_) | Spec::Hook(_) => None,
        };
        execution.and_then(|e| e.preset.as_deref())
    }

    /// Whether this spec declares `capabilities.tools`.
    pub fn declares_tools(&self) -> bool {
        let capabilities = match self {
            Spec::Agent(s) => s.frontmatter.capabilities.as_ref(),
            Spec::Skill(s) => s.frontmatter.capabilities.as_ref(),
            Spec::Rule(_) | Spec::Hook(_) => None,
        };
        capabilities.is_some_and(|c| c.tools.is_some())
    }

    /// This spec's `capabilities.mcp` grants, keyed by declared server name.
    pub fn mcp_grants(&self) -> Option<&BTreeMap<String, McpGrant>> {
        let capabilities = match self {
            Spec::Agent(s) => s.frontmatter.capabilities.as_ref(),
            Spec::Skill(s) => s.frontmatter.capabilities.as_ref(),
            Spec::Rule(_) | Spec::Hook(_) => None,
        };
        capabilities.and_then(|c| c.mcp.as_ref())
    }

    /// The `providers` list, or `None` when the spec sets none.
    pub fn providers(&self) -> Option<&[Provider]> {
        match self {
            Spec::Agent(s) => s.frontmatter.providers.as_deref(),
            Spec::Skill(s) => s.frontmatter.providers.as_deref(),
            Spec::Rule(s) => s.frontmatter.providers.as_deref(),
            Spec::Hook(s) => s.frontmatter.providers.as_deref(),
        }
    }

    /// Whether `provider` emits this spec: true when the `providers` list is
    /// absent or names it.
    pub fn admits(&self, provider: Provider) -> bool {
        list_admits(self.providers(), provider)
    }

    /// Whether this spec declares `paths`. Only rules carry the field.
    pub fn declares_paths(&self) -> bool {
        match self {
            Spec::Rule(s) => s.frontmatter.paths.is_some(),
            Spec::Agent(_) | Spec::Skill(_) | Spec::Hook(_) => false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AgentSpec {
    /// Absolute path to the spec
    pub path: PathBuf,
    /// Parsed frontmatter
    pub frontmatter: AgentFrontmatter,
    /// Spec body (Markdown content after frontmatter)
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct SkillSpec {
    /// Absolute path to the spec root
    pub path: PathBuf,
    /// Parsed frontmatter
    pub frontmatter: SkillFrontmatter,
    /// Spec body (Markdown content after frontmatter)
    pub body: String,
    /// Additional files bundled with the skill, keyed by path relative to the
    /// skill directory.
    pub supporting_files: IndexMap<PathBuf, SupportingFile>,
}

#[derive(Clone, Debug)]
pub struct RuleSpec {
    /// Absolute path to the spec root
    pub path: PathBuf,
    /// Parsed frontmatter
    pub frontmatter: RuleFrontmatter,
    /// Spec body (Markdown content after frontmatter)
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct HookSpec {
    /// Absolute path to the `hooks.toml` file the spec was loaded from.
    pub path: PathBuf,
    /// Parsed metadata for a single hook entry.
    pub frontmatter: HookFrontmatter,
    /// Always empty for hooks; the empty-body validation check is exempt for this variant.
    pub body: String,
    /// Files under `spec/hooks/scripts/` (recursive), keyed by path relative to
    /// the hooks dir (so `scripts/init.sh`). Every `HookSpec` produced from one
    /// `hooks.toml` carries the same map — emission is deduplicated by emitting
    /// from a single provider-level synthesis pass, not per spec.
    pub supporting_files: IndexMap<PathBuf, SupportingFile>,
}

impl HookSpec {
    /// Whether `provider` emits this hook, by the same rule as
    /// [`Spec::admits`].
    pub fn admits(&self, provider: Provider) -> bool {
        list_admits(self.frontmatter.providers.as_deref(), provider)
    }
}

/// Whether a spec with this `providers` list is emitted for `provider`.
fn list_admits(providers: Option<&[Provider]>, provider: Provider) -> bool {
    providers.is_none_or(|list| list.contains(&provider))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFrontmatter {
    pub id: String,
    pub description: String,
    pub tags: Option<Vec<String>>,
    /// The providers that emit this spec; `None` means every provider.
    pub providers: Option<Vec<Provider>>,
    pub execution: Option<ExecutionFrontmatter>,
    pub capabilities: Option<CapabilitiesFrontmatter>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFrontmatter {
    pub id: String,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    /// The providers that emit this spec; `None` means every provider.
    pub providers: Option<Vec<Provider>>,
    pub user_invocable: bool,
    pub agent_invocable: bool,
    pub execution: Option<ExecutionFrontmatter>,
    pub capabilities: Option<CapabilitiesFrontmatter>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFrontmatter {
    pub id: String,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    /// The providers that emit this spec; `None` means every provider.
    pub providers: Option<Vec<Provider>>,
    pub paths: Option<Vec<String>>,
}

/// A single hook entry, parsed from a `[hooks.<id>]` table in `hooks.toml`.
///
/// `id` is captured from the TOML table key (not the inner table) when loaded;
/// it is included as a struct field after construction so downstream code can
/// treat it like every other spec frontmatter.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookFrontmatter {
    /// Stable identifier; populated from the `[hooks.<id>]` TOML table key.
    #[serde(skip)]
    pub id: String,
    /// Provider-neutral event(s) this hook targets.
    pub events: Vec<HookEvent>,
    /// Path to the script implementation, relative to `spec/hooks/`.
    pub script: PathBuf,
    /// What the hook runs on: tools on a tool event, and subagent types on a
    /// subagent event. Only valid on events where [`HookEvent::allows_matcher`]
    /// holds. A hook with neither this nor `mcp` runs on every tool and every
    /// subagent.
    pub matcher: Option<String>,
    /// Declared MCP server name → the tools the hook runs on, in addition to
    /// those in `matcher`. Only valid when every event of the hook is a tool
    /// event ([`HookEvent::is_tool_event`]).
    ///
    /// An empty table reads as an empty map rather than `None`, so that
    /// `validate_semantics` can reject it.
    pub mcp: Option<BTreeMap<String, McpGrant>>,
    /// Optional timeout in seconds.
    pub timeout: Option<u32>,
    /// Block the triggering action when this hook itself fails, rather than
    /// letting the action through. Only valid on events where
    /// [`HookEvent::can_fail_closed`] holds.
    #[serde(default)]
    pub fail_closed: bool,
    /// Free-form description (informational; not consumed by either provider in v1).
    pub description: Option<String>,
    /// Free-form tags.
    pub tags: Option<Vec<String>>,
    /// The providers that emit this hook; `None` means every provider.
    pub providers: Option<Vec<Provider>>,
    /// Positional arguments passed to the script, after the canonical
    /// payload on stdin. agentspec quotes each value; authors write
    /// literal text, never shell syntax.
    pub args: Option<Vec<String>>,
}

impl HookFrontmatter {
    /// The distinct alternatives `matcher` holds on this hook's tool events, in
    /// the order written and without empty ones. None when the hook has no
    /// matcher or no tool event.
    pub fn matcher_tokens(&self) -> Vec<&str> {
        self.tokens_on(HookEvent::is_tool_event)
    }

    /// The canonical tools `matcher` names on this hook's tool events, without
    /// repeats. A provider-specific name, an MCP tool, or a pattern is not one,
    /// and neither is a word inside a pattern's group.
    pub fn matched_tools(&self) -> Vec<ToolFrontmatter> {
        let mut tools = Vec::new();
        for token in self.matcher_tokens() {
            if let Ok(tool) = token.parse::<ToolFrontmatter>()
                && !tools.contains(&tool)
            {
                tools.push(tool);
            }
        }
        tools
    }

    /// The canonical subagent types `matcher` names on this hook's subagent
    /// events, without repeats. A custom or provider-specific type, or a
    /// pattern, is not one.
    pub fn matched_subagent_types(&self) -> Vec<SubagentType> {
        self.tokens_on(HookEvent::is_subagent_event)
            .into_iter()
            .filter_map(|token| token.parse().ok())
            .collect()
    }

    /// The distinct alternatives of `matcher`, without empty ones. None when no
    /// event of the hook is of the kind `applies` accepts.
    fn tokens_on(&self, applies: fn(HookEvent) -> bool) -> Vec<&str> {
        let mut tokens = Vec::new();
        if !self.events.iter().any(|&event| applies(event)) {
            return tokens;
        }
        for token in self.matcher.iter().flat_map(|m| matcher_alternatives(m)) {
            if !token.is_empty() && !tokens.contains(&token) {
                tokens.push(token);
            }
        }
        tokens
    }
}

/// The alternatives a hook `matcher` joins with `|`, each trimmed.
///
/// A `|` inside `(…)` or `[…]`, or after a backslash, belongs to the pattern it
/// sits in and separates nothing. An unclosed group runs to the end.
pub(crate) fn matcher_alternatives(matcher: &str) -> Vec<&str> {
    let mut alternatives = Vec::new();
    let mut start = 0;
    let mut depth = 0_usize;
    let mut in_class = false;
    let mut escaped = false;
    for (i, c) in matcher.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            ']' => in_class = false,
            '[' => in_class = true,
            '(' if !in_class => depth += 1,
            ')' if !in_class => depth = depth.saturating_sub(1),
            '|' if !in_class && depth == 0 => {
                alternatives.push(matcher[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    alternatives.push(matcher[start..].trim());
    alternatives
}

/// The provider-neutral event surface for hooks.
///
/// Variants map to provider-specific event names inside each adapter
/// (`ClaudeAdapter::event_name` / `CursorAdapter::event_name`); the enum
/// itself only expresses semantic identity, not naming.
///
/// Declaration order is the sort key, and so is user-visible: `agentspec
/// inspect` lists the events whose answers a provider ignores in this order.
#[derive(
    Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize, clap::ValueEnum,
)]
#[clap(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    SessionStart,
    SessionEnd,
    Stop,
    PreCompact,
    SubagentStart,
    SubagentStop,
    UserPromptSubmit,
}

impl HookEvent {
    /// Whether this event accepts a `matcher` field (tool-execute and subagent events).
    pub fn allows_matcher(self) -> bool {
        matches!(
            self,
            Self::PreToolUse
                | Self::PostToolUse
                | Self::PostToolUseFailure
                | Self::SubagentStart
                | Self::SubagentStop
        )
    }

    /// Whether `fail_closed` is accepted on this event.
    ///
    /// It is where a failing hook can stop the action the event announces.
    /// `experiments/claude-hook-on-failure` measured that for `PreToolUse`, and
    /// `experiments/claude-pre-compact-on-failure` for `PreCompact`. Claude
    /// Code's hooks reference states it for `UserPromptSubmit`.
    pub fn can_fail_closed(self) -> bool {
        matches!(
            self,
            Self::PreToolUse | Self::UserPromptSubmit | Self::PreCompact
        )
    }

    /// Whether this event fires on a tool call.
    pub fn is_tool_event(self) -> bool {
        matches!(
            self,
            Self::PreToolUse | Self::PostToolUse | Self::PostToolUseFailure
        )
    }

    /// Whether this event targets subagent lifecycle (`SubagentStart` / `SubagentStop`).
    pub fn is_subagent_event(self) -> bool {
        matches!(self, Self::SubagentStart | Self::SubagentStop)
    }

    /// Canonical `snake_case` name (matches the `#[serde(rename_all = "snake_case")]`
    /// wire form). Used by the shim codegen and snapshot-file naming.
    pub fn snake_case(self) -> &'static str {
        match self {
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::PostToolUseFailure => "post_tool_use_failure",
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::Stop => "stop",
            Self::PreCompact => "pre_compact",
            Self::SubagentStart => "subagent_start",
            Self::SubagentStop => "subagent_stop",
            Self::UserPromptSubmit => "user_prompt_submit",
        }
    }

    /// `PascalCase` event name — the Claude wire form for
    /// `hookEventName` and the Rust variant identifier.
    pub fn pascal_case(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
            Self::Stop => "Stop",
            Self::PreCompact => "PreCompact",
            Self::SubagentStart => "SubagentStart",
            Self::SubagentStop => "SubagentStop",
            Self::UserPromptSubmit => "UserPromptSubmit",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilitiesFrontmatter {
    pub tools: Option<Vec<ToolFrontmatter>>,
    /// MCP grants: declared logical server name → the tools granted from it.
    #[serde(default, deserialize_with = "deserialize_mcp_grants")]
    pub mcp: Option<BTreeMap<String, McpGrant>>,
}

/// The tools one spec is granted from one declared MCP server, or, in a hook's
/// `mcp` table, the tools of that server the hook runs on.
///
/// A struct rather than a bare [`McpTools`] so a later grant of the server's
/// MCP resources is an added key, not a change of shape.
///
/// `Deserialize` is written by hand, driven by `deserialize_any`: frontmatter
/// is parsed through `gray_matter`'s `Pod` deserializer, whose
/// `deserialize_struct` fails any non-map with "Type error, expected: hash
/// map" and never consults a derived visitor's `expecting` text. Only
/// `deserialize_any` dispatches on the value's actual type, which is what lets
/// a mistyped grant name the forms it accepts.
#[derive(Clone, Debug, PartialEq)]
pub struct McpGrant {
    pub tools: McpTools,
}

/// Which of a server's tools a grant names, or a hook's `mcp` table runs the
/// hook on.
#[derive(Clone, Debug, PartialEq)]
pub enum McpTools {
    /// `tools: all` — every tool the server offers.
    All,
    /// `tools: [<tool>, ...]` — exactly these tools.
    Named(Vec<String>),
}

impl<'de> Deserialize<'de> for McpGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GrantVisitor;

        impl<'de> Visitor<'de> for GrantVisitor {
            type Value = McpGrant;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "an MCP grant table whose `tools` is a list of tool names or the string `all`",
                )
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<McpGrant, A::Error> {
                let mut tools: Option<McpTools> = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key != "tools" {
                        return Err(de::Error::unknown_field(&key, &["tools"]));
                    }
                    if tools.is_some() {
                        return Err(de::Error::duplicate_field("tools"));
                    }
                    tools = Some(map.next_value()?);
                }
                let tools = tools.ok_or_else(|| de::Error::missing_field("tools"))?;
                Ok(McpGrant { tools })
            }
        }

        deserializer.deserialize_any(GrantVisitor)
    }
}

impl Serialize for McpGrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self { tools } = self;
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("tools", tools)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for McpTools {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ToolsVisitor;

        impl<'de> Visitor<'de> for ToolsVisitor {
            type Value = McpTools;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the keyword `all` or a list of tool names")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<McpTools, E> {
                if v == "all" {
                    Ok(McpTools::All)
                } else {
                    Err(E::invalid_value(Unexpected::Str(v), &self))
                }
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<McpTools, A::Error> {
                let mut tools = Vec::new();
                while let Some(tool) = seq.next_element::<String>()? {
                    tools.push(tool);
                }
                Ok(McpTools::Named(tools))
            }
        }

        deserializer.deserialize_any(ToolsVisitor)
    }
}

impl Serialize for McpTools {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => serializer.serialize_str("all"),
            Self::Named(tools) => tools.serialize(serializer),
        }
    }
}

/// `capabilities.mcp`, keyed by server, with each value read as an
/// [`McpGrant`].
///
/// A value error is rewrapped to name `capabilities.mcp.<server>`, because
/// frontmatter is parsed with no `serde_path_to_error` and the error would
/// otherwise name neither the field nor the server.
fn deserialize_mcp_grants<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, McpGrant>>, D::Error> {
    struct GrantsVisitor;

    impl<'de> Visitor<'de> for GrantsVisitor {
        type Value = Option<BTreeMap<String, McpGrant>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("`capabilities.mcp` as a table of MCP grants keyed by declared server name")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        /// Reads every entry before failing, and reports the failing grant
        /// whose server sorts first: `gray_matter` hands the map over in hash
        /// order, so stopping at the first failure would report a different
        /// grant from run to run. An empty table grants nothing, as `null`
        /// does.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut grants = BTreeMap::new();
            let mut first_error: Option<(String, String)> = None;
            while let Some(server) = map.next_key::<String>()? {
                match map.next_value::<McpGrant>() {
                    Ok(grant) => {
                        grants.insert(server, grant);
                    }
                    Err(e) => {
                        if first_error
                            .as_ref()
                            .is_none_or(|(first, _)| server < *first)
                        {
                            first_error = Some((server, e.to_string()));
                        }
                    }
                }
            }
            if let Some((server, e)) = first_error {
                return Err(de::Error::custom(format!("capabilities.mcp.{server}: {e}")));
            }
            Ok((!grants.is_empty()).then_some(grants))
        }
    }

    deserializer.deserialize_any(GrantsVisitor)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionFrontmatter {
    pub preset: Option<String>,
}

#[derive(
    Clone,
    Debug,
    Deserialize,
    Eq,
    strum::EnumString,
    strum::IntoStaticStr,
    PartialEq,
    Serialize,
    strum::VariantArray,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum ToolFrontmatter {
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    Shell,
    WebFetch,
    WebSearch,
    Question,
    Tasks,
    Subagent,
    Skill,
}

/// A subagent type a hook's `matcher` can name in agentspec's own words, on a
/// subagent event.
#[derive(
    Clone, Copy, Debug, Eq, strum::EnumString, strum::IntoStaticStr, PartialEq, strum::VariantArray,
)]
#[strum(serialize_all = "lowercase")]
pub enum SubagentType {
    General,
    Explore,
    Plan,
}

#[derive(Clone, Debug)]
pub struct SupportingFile {
    /// Raw file content
    pub content: Vec<u8>,
    /// Standard rwx permission bits (mode & 0o0777) sourced from the
    /// source file's filesystem mode at load time. Setuid/setgid/sticky
    /// bits (`0o7000`) are deliberately masked away — agentspec is a
    /// build tool and faithful copying of those bits would be a security
    /// footgun. Always populated; emitted unchanged at write time so
    /// user-set ergonomic modes (0o600, 0o400, etc.) survive the
    /// compile/sync pipeline.
    pub mode: u32,
}

#[cfg(test)]
mod tests {
    use strum::VariantArray as _;

    use super::*;

    fn agent_spec(id: &str, description: &str, tags: Option<Vec<String>>) -> Spec {
        Spec::Agent(AgentSpec {
            path: PathBuf::from("/tmp/agent.md"),
            frontmatter: AgentFrontmatter {
                id: id.to_string(),
                description: description.to_string(),
                tags,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        })
    }

    fn skill_spec(id: &str, description: Option<&str>, tags: Option<Vec<String>>) -> Spec {
        Spec::Skill(SkillSpec {
            path: PathBuf::from("/tmp/skill"),
            frontmatter: SkillFrontmatter {
                id: id.to_string(),
                description: description.map(str::to_string),
                tags,
                providers: None,
                user_invocable: false,
                agent_invocable: true,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
            supporting_files: IndexMap::new(),
        })
    }

    fn rule_spec(id: &str, description: Option<&str>) -> Spec {
        Spec::Rule(RuleSpec {
            path: PathBuf::from("/tmp/rule.md"),
            frontmatter: RuleFrontmatter {
                id: id.to_string(),
                description: description.map(str::to_string),
                tags: None,
                providers: None,
                paths: None,
            },
            body: String::new(),
        })
    }

    fn hook_spec(id: &str, description: Option<&str>) -> Spec {
        Spec::Hook(HookSpec {
            path: PathBuf::from("/tmp/hooks.toml"),
            frontmatter: HookFrontmatter {
                id: id.to_string(),
                events: vec![HookEvent::SessionStart],
                script: PathBuf::from("scripts/init.sh"),
                matcher: None,
                mcp: None,
                timeout: None,
                fail_closed: false,
                description: description.map(str::to_string),
                tags: None,
                providers: None,
                args: None,
            },
            body: String::new(),
            supporting_files: IndexMap::new(),
        })
    }

    fn hook_on(events: Vec<HookEvent>, matcher: &str) -> HookFrontmatter {
        HookFrontmatter {
            id: "guard".to_string(),
            events,
            script: PathBuf::from("scripts/guard.sh"),
            matcher: Some(matcher.to_string()),
            mcp: None,
            timeout: None,
            fail_closed: false,
            description: None,
            tags: None,
            providers: None,
            args: None,
        }
    }

    #[test]
    fn test_matched_tools_lists_each_canonical_tool_once() {
        let hook = hook_on(
            vec![HookEvent::PreToolUse],
            "edit | shell|mcp__memory__create|edit",
        );
        assert_eq!(
            hook.matched_tools(),
            [ToolFrontmatter::Edit, ToolFrontmatter::Shell]
        );
    }

    #[test]
    fn test_matcher_tokens_are_trimmed_and_listed_once() {
        let hook = hook_on(
            vec![HookEvent::PreToolUse],
            "shell | MCP:create|| shell|MCP:create |mcp__(a|b)__x",
        );
        assert_eq!(
            hook.matcher_tokens(),
            ["shell", "MCP:create", "mcp__(a|b)__x"]
        );

        let subagent_only = hook_on(
            vec![HookEvent::SubagentStart, HookEvent::SubagentStop],
            "MCP:create",
        );
        assert_eq!(subagent_only.matcher_tokens(), Vec::<&str>::new());
    }

    #[test]
    fn test_matcher_alternatives_split_only_outside_a_group() {
        for (matcher, expected) in [
            ("read | write|", vec!["read", "write", ""]),
            ("", vec![""]),
            ("MCP:(a|(b|c))|write", vec!["MCP:(a|(b|c))", "write"]),
            ("x[|)]|write", vec!["x[|)]", "write"]),
            (r"a\|b|c", vec![r"a\|b", "c"]),
            (r"\(a|b", vec![r"\(a", "b"]),
            ("(a|b", vec!["(a|b"]),
            ("a)|b", vec!["a)", "b"]),
        ] {
            assert_eq!(matcher_alternatives(matcher), expected, "{matcher}");
        }
    }

    #[test]
    fn test_matched_tools_skips_a_name_inside_a_group() {
        let hook = hook_on(vec![HookEvent::PreToolUse], "MCP:(list|tasks|add)|write");
        assert_eq!(hook.matched_tools(), [ToolFrontmatter::Write]);
    }

    /// A subagent event's matcher names subagent types, so `shell` there is a
    /// type and not the tool.
    #[test]
    fn test_matched_tools_is_empty_without_a_tool_event() {
        let subagent_only = hook_on(vec![HookEvent::SubagentStart], "shell");
        assert_eq!(subagent_only.matched_tools(), []);

        let both = hook_on(
            vec![HookEvent::SubagentStart, HookEvent::PreToolUse],
            "shell",
        );
        assert_eq!(both.matched_tools(), [ToolFrontmatter::Shell]);
    }

    #[test]
    fn test_matched_subagent_types_lists_each_canonical_type_once() {
        let matcher = "plan | general|my-agent|^plan$|shell|plan";
        let types = [SubagentType::Plan, SubagentType::General];
        for (events, expected) in [
            (vec![HookEvent::SubagentStart], &types[..]),
            (vec![HookEvent::PreToolUse], &[]),
            (
                vec![HookEvent::PreToolUse, HookEvent::SubagentStop],
                &types[..],
            ),
        ] {
            let hook = hook_on(events, matcher);
            assert_eq!(hook.matched_subagent_types(), expected, "{:?}", hook.events);
        }
    }

    /// `SettingKey::Matcher` holds a tool or a subagent type as text, so a name
    /// that is both could not be told apart in the loss report.
    #[test]
    fn test_no_subagent_type_shares_a_tool_name() {
        let tools: Vec<&str> = ToolFrontmatter::VARIANTS.iter().map(Into::into).collect();
        for subagent in SubagentType::VARIANTS {
            let name: &str = subagent.into();
            assert!(!tools.contains(&name), "`{name}` is also a tool");
        }
    }

    fn hook_from_toml(mcp: &str) -> Result<HookFrontmatter, toml::de::Error> {
        toml::from_str(&format!(
            "events = [\"pre_tool_use\"]\nscript = \"scripts/guard.sh\"\nmcp = {mcp}\n"
        ))
    }

    #[test]
    fn test_hook_mcp_table_parses_a_list_and_a_whole_server() {
        let hook = hook_from_toml(r#"{ quip = { tools = ["a", "b"] }, jira = { tools = "all" } }"#)
            .expect("parses");
        let grant = |tools| McpGrant { tools };
        assert_eq!(
            hook.mcp,
            Some(BTreeMap::from([
                ("jira".to_owned(), grant(McpTools::All)),
                (
                    "quip".to_owned(),
                    grant(McpTools::Named(vec!["a".to_owned(), "b".to_owned()]))
                ),
            ]))
        );
    }

    /// `validate_semantics` rejects an empty table, so parsing must not turn it
    /// into none.
    #[test]
    fn test_hook_mcp_empty_table_parses_as_an_empty_map() {
        assert_eq!(
            hook_from_toml("{}").expect("parses").mcp,
            Some(BTreeMap::new())
        );
    }

    /// Frontmatter shares this message, so it shows no syntax of either format.
    #[test]
    fn test_hook_mcp_rejects_a_server_with_no_table() {
        let err = hook_from_toml(r#"{ quip = "all" }"#)
            .expect_err("rejected")
            .to_string();
        assert!(
            err.contains(
                "expected an MCP grant table whose `tools` is a list of tool names or the string `all`"
            ),
            "{err}"
        );
    }

    #[test]
    fn test_hook_mcp_rejects_an_unknown_keyword() {
        let err = hook_from_toml(r#"{ quip = { tools = "some" } }"#)
            .expect_err("rejected")
            .to_string();
        assert!(
            err.contains("expected the keyword `all` or a list of tool names"),
            "{err}"
        );
    }

    #[test]
    fn test_spec_id_agent() {
        assert_eq!(agent_spec("agent-1", "desc", None).id(), "agent-1");
    }

    #[test]
    fn test_spec_id_skill() {
        assert_eq!(skill_spec("skill-1", None, None).id(), "skill-1");
    }

    #[test]
    fn test_spec_id_rule() {
        assert_eq!(rule_spec("rule-1", None).id(), "rule-1");
    }

    #[test]
    fn test_spec_id_hook() {
        assert_eq!(hook_spec("hook-1", None).id(), "hook-1");
    }

    #[test]
    fn test_spec_description_agent_required() {
        assert_eq!(
            agent_spec("a", "the description", None).description(),
            "the description"
        );
    }

    #[test]
    fn test_spec_description_optional_returns_empty_when_none() {
        assert_eq!(skill_spec("s", None, None).description(), "");
        assert_eq!(rule_spec("r", None).description(), "");
        assert_eq!(hook_spec("h", None).description(), "");
    }

    #[test]
    fn test_spec_tags_returns_empty_slice_when_none() {
        assert!(agent_spec("a", "d", None).tags().is_empty());
        assert!(skill_spec("s", None, None).tags().is_empty());
        assert!(rule_spec("r", None).tags().is_empty());
        assert!(hook_spec("h", None).tags().is_empty());
    }

    #[test]
    fn test_spec_tags_returns_populated_when_some() {
        let spec = agent_spec("a", "d", Some(vec!["x".into(), "y".into()]));
        assert_eq!(spec.tags(), &["x".to_string(), "y".to_string()]);
    }

    #[test]
    fn test_spec_spec_type() {
        assert_eq!(agent_spec("a", "d", None).spec_type(), "agent");
        assert_eq!(skill_spec("s", None, None).spec_type(), "skill");
        assert_eq!(rule_spec("r", None).spec_type(), "rule");
        assert_eq!(hook_spec("h", None).spec_type(), "hook");
    }

    #[test]
    fn test_spec_clone_round_trip() {
        let cases = [
            agent_spec("a", "d", Some(vec!["t".into()])),
            skill_spec("s", Some("d"), Some(vec!["t".into()])),
            rule_spec("r", Some("d")),
            hook_spec("h", Some("d")),
        ];
        for original in &cases {
            let cloned = original.clone();
            assert_eq!(original.id(), cloned.id());
            assert_eq!(original.description(), cloned.description());
            assert_eq!(original.tags(), cloned.tags());
            assert_eq!(original.spec_type(), cloned.spec_type());
            assert_eq!(original.body(), cloned.body());
            assert_eq!(original.path(), cloned.path());
        }
    }
}

#[cfg(test)]
mod mcp_grant_parsing_tests {
    use gray_matter::Matter;
    use gray_matter::engine::YAML;

    use super::{AgentFrontmatter, McpGrant, McpTools};

    /// Parses through `gray_matter`, as the loader does: a derived visitor's
    /// error text behaves differently there than under `serde_yml`.
    fn parse(mcp_yaml: &str) -> Result<AgentFrontmatter, String> {
        let content = format!(
            "---\nid: a\ndescription: d\ncapabilities:\n  tools: []\n  mcp:\n    {mcp_yaml}\n---\nBody.\n"
        );
        Matter::<YAML>::new()
            .parse::<AgentFrontmatter>(&content)
            .map_err(|e| format!("{e:#}"))?
            .data
            .ok_or_else(|| "no frontmatter".to_owned())
    }

    fn grant(frontmatter: &AgentFrontmatter, server: &str) -> McpGrant {
        frontmatter
            .capabilities
            .as_ref()
            .and_then(|c| c.mcp.as_ref())
            .and_then(|m| m.get(server))
            .cloned()
            .expect("grant present")
    }

    #[test]
    fn test_mcp_grant_parses_all_and_named() {
        let all = parse("quip: { tools: all }").expect("parses");
        assert_eq!(grant(&all, "quip").tools, McpTools::All);

        let named = parse("quip: { tools: [a, b] }").expect("parses");
        assert_eq!(
            grant(&named, "quip").tools,
            McpTools::Named(vec!["a".to_owned(), "b".to_owned()])
        );
    }

    #[test]
    fn test_mcp_grant_rejects_unknown_keyword() {
        let err = parse("quip: { tools: everything }").expect_err("rejected");
        assert!(err.contains("capabilities.mcp.quip"), "{err}");
        assert!(err.contains("`all`"), "{err}");
        assert!(err.contains("list of tool names"), "{err}");
    }

    #[test]
    fn test_mcp_grant_rejects_non_table_value() {
        for value in ["quip: [a]", "quip: all"] {
            let err = parse(value).expect_err("rejected");
            assert!(err.contains("capabilities.mcp.quip"), "{value}: {err}");
            assert!(err.contains("MCP grant table"), "{value}: {err}");
        }
    }

    #[test]
    fn test_mcp_grant_rejects_unknown_field() {
        let err = parse("quip: { tool: [a] }").expect_err("rejected");
        assert!(err.contains("capabilities.mcp.quip"), "{err}");
        assert!(err.contains("`tool`"), "{err}");
    }

    /// Parses a whole `mcp:` value, rather than one grant under it.
    fn parse_mcp(mcp_value: &str) -> Result<AgentFrontmatter, String> {
        let content = format!(
            "---\nid: a\ndescription: d\ncapabilities:\n  tools: []\n  mcp: {mcp_value}\n---\nBody.\n"
        );
        Matter::<YAML>::new()
            .parse::<AgentFrontmatter>(&content)
            .map_err(|e| format!("{e:#}"))?
            .data
            .ok_or_else(|| "no frontmatter".to_owned())
    }

    #[test]
    fn test_mcp_null_and_empty_table_grant_nothing() {
        for value in ["", "null", "{}"] {
            let parsed = parse_mcp(value).expect("parses");
            let mcp = parsed.capabilities.as_ref().and_then(|c| c.mcp.as_ref());
            assert!(mcp.is_none(), "{value:?}: {mcp:?}");
        }
    }

    #[test]
    fn test_mcp_non_table_names_the_field() {
        for value in ["[quip]", "quip"] {
            let err = parse_mcp(value).expect_err("rejected");
            assert!(
                err.contains("`capabilities.mcp` as a table"),
                "{value}: {err}"
            );
        }
    }

    #[test]
    fn test_mcp_grant_rejects_non_string_tool_and_missing_tools() {
        for value in ["quip: { tools: [1] }", "quip: {}"] {
            let err = parse(value).expect_err("rejected");
            assert!(err.contains("capabilities.mcp.quip"), "{value}: {err}");
        }
        let missing = parse("quip: {}").expect_err("rejected");
        assert!(missing.contains("missing field `tools`"), "{missing}");
    }

    /// `gray_matter` hands the map over in hash order; the report must not
    /// depend on it.
    #[test]
    fn test_mcp_grant_reports_first_failing_server_by_name() {
        for _ in 0..8 {
            let err = parse("zz: { tools: x }\n    aa: { tools: y }\n    mm: { tools: all }")
                .expect_err("rejected");
            assert!(err.contains("capabilities.mcp.aa"), "{err}");
        }
    }

    #[test]
    fn test_mcp_grant_serializes_as_authored() {
        let parsed = parse("quip: { tools: [a] }\n    jira: { tools: all }").expect("parses");
        let mcp = parsed
            .capabilities
            .as_ref()
            .and_then(|c| c.mcp.as_ref())
            .expect("grants present");
        let yaml = serde_yml::to_string(mcp).expect("serializes");
        assert_eq!(yaml, "jira:\n  tools: all\nquip:\n  tools:\n  - a\n");
    }
}

#[cfg(test)]
mod providers_tests {
    use gray_matter::Matter;
    use gray_matter::engine::YAML;
    use strum::VariantArray as _;

    use super::{SkillFrontmatter, SkillSpec, Spec};
    use crate::provider::Provider;

    /// Parses through `gray_matter`, as the loader does.
    fn parse(providers_yaml: &str) -> Result<SkillFrontmatter, String> {
        let content = format!(
            "---\nid: s\nuser_invocable: true\nagent_invocable: false\nproviders: {providers_yaml}\n---\nBody.\n"
        );
        Matter::<YAML>::new()
            .parse::<SkillFrontmatter>(&content)
            .map_err(|e| format!("{e:#}"))?
            .data
            .ok_or_else(|| "no frontmatter".to_owned())
    }

    fn skill(providers: Option<Vec<Provider>>) -> Spec {
        let mut frontmatter = parse("null").expect("parses");
        frontmatter.providers = providers;
        Spec::Skill(SkillSpec {
            path: "s.md".into(),
            frontmatter,
            body: "Body.".to_owned(),
            supporting_files: indexmap::IndexMap::new(),
        })
    }

    #[test]
    fn test_providers_list_parses() {
        let parsed = parse("[cursor, opencode]").expect("parses");
        assert_eq!(
            parsed.providers,
            Some(vec![Provider::Cursor, Provider::OpenCode])
        );
    }

    #[test]
    fn test_providers_bare_string_rejected() {
        parse("cursor").expect_err("a bare string is not a list");
    }

    #[test]
    fn test_providers_unknown_name_rejected() {
        let err = parse("[codex]").expect_err("rejected");
        assert!(err.contains("unknown variant"), "{err}");
        assert!(err.contains("codex"), "{err}");
    }

    #[test]
    fn test_admits_every_provider_when_list_absent() {
        let spec = skill(None);
        assert!(Provider::VARIANTS.iter().all(|p| spec.admits(*p)));
    }

    #[test]
    fn test_admits_only_listed_providers() {
        let spec = skill(Some(vec![Provider::Cursor]));
        assert!(spec.admits(Provider::Cursor));
        assert!(!spec.admits(Provider::Claude));
    }

    #[test]
    fn test_hook_admits_only_listed_providers() {
        let hook = |providers| {
            Spec::Hook(super::HookSpec {
                path: "/tmp/hooks.toml".into(),
                frontmatter: super::HookFrontmatter {
                    id: "h".to_owned(),
                    events: vec![super::HookEvent::SessionStart],
                    script: "scripts/h.sh".into(),
                    matcher: None,
                    mcp: None,
                    timeout: None,
                    fail_closed: false,
                    description: None,
                    tags: None,
                    providers,
                    args: None,
                },
                body: String::new(),
                supporting_files: indexmap::IndexMap::new(),
            })
        };
        assert!(Provider::VARIANTS.iter().all(|p| hook(None).admits(*p)));
        let limited = hook(Some(vec![Provider::Claude]));
        assert!(limited.admits(Provider::Claude));
        assert!(!limited.admits(Provider::Cursor));
    }
}
