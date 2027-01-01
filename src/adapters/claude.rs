use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use indexmap::IndexMap;
use jsonc_parser::cst::CstObject;
use serde::Serialize;

use super::hook_compile::{self, HookSynthesis, has_mcp_prefix, pattern_matches};
use super::hooks_helpers::{
    has_agentspec_entries, is_owned_entry, node_as_object, open_or_create_array,
    open_or_create_object, prune_empty_event_arrays, value_to_cst_input,
};
use super::{
    Adapter, AdapterOutput, CompileCtx, Delivery, RemovalOutput, RemoveCtx, SyncDestinationMode,
    TidyOutcome,
};
use crate::compile::{
    AdapterConfig, EmittedHookEntry, GeneratedFile, HookEmitMode,
    PluginManifest as SpecPluginManifest,
};
use crate::declarations::Declarations;
use crate::hooks_canonical::answer_route::{
    AnswerRoute, AskForm, ContextForm, DenyForm, ReasonReader,
};
use crate::hooks_canonical::mcp_selection::McpCandidate;
use crate::hooks_merge::{merge_owned, remove_owned};
use crate::mcp::{
    BundledMcpServer, ClaudeMcpServer, McpServer, McpServers, McpToolNames, is_mcp_name,
    real_tool_name, resolve_named_tools,
};
use crate::plan::{FileKind, ForwardPatch, ReversePatch};
use crate::presets::{ClaudeEffort, ProviderPresets, ProviderPresetsMap};
use crate::provider::Provider;
use crate::setting::{Carries, SettingKey, SettingKind};
use crate::spec::{
    AgentSpec, HookEvent, HookSpec, McpGrant, McpTools, RuleSpec, SkillSpec, Spec, SubagentType,
    ToolFrontmatter,
};

// See: https://code.claude.com/docs/en/sub-agents#supported-frontmatter-fields
#[serde_with::skip_serializing_none]
#[derive(Serialize)]
struct ClaudeAgentFrontmatter {
    name: String,
    description: String,
    model: Option<String>,
    effort: Option<ClaudeEffort>,
    tools: Option<Vec<ClaudeToolEntry>>,
}

impl Carries for ClaudeAgentFrontmatter {
    fn carried(&self) -> Vec<SettingKey> {
        [
            self.model.as_ref().map(|_| SettingKey::Model),
            self.effort.as_ref().map(|_| SettingKey::Effort),
            self.tools.as_ref().map(|_| SettingKey::Tools),
        ]
        .into_iter()
        .flatten()
        .chain(mcp_carried(self.tools.as_ref()))
        .collect()
    }
}

// See: https://code.claude.com/docs/en/memory#path-specific-rules
#[serde_with::skip_serializing_none]
#[derive(Serialize)]
struct ClaudeRuleFrontmatter {
    paths: Option<Vec<String>>,
}

impl Carries for ClaudeRuleFrontmatter {
    fn carried(&self) -> Vec<SettingKey> {
        self.paths
            .is_some()
            .then_some(SettingKey::Paths)
            .into_iter()
            .collect()
    }
}

// See: https://code.claude.com/docs/en/skills#frontmatter-reference
#[serde_with::skip_serializing_none]
#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct ClaudeSkillFrontmatter {
    description: String,
    model: Option<String>,
    effort: Option<ClaudeEffort>,
    user_invocable: Option<bool>,
    disable_model_invocation: Option<bool>,
    allowed_tools: Option<Vec<ClaudeToolEntry>>,
}

impl Carries for ClaudeSkillFrontmatter {
    /// A skill declaring only `capabilities.mcp` still writes `allowed-tools`,
    /// so it records `Tools` with no matching intent. The loss subtraction
    /// ignores a delivery no intent asks for, so the extra record is harmless.
    fn carried(&self) -> Vec<SettingKey> {
        [
            self.model.as_ref().map(|_| SettingKey::Model),
            self.effort.as_ref().map(|_| SettingKey::Effort),
            self.allowed_tools.as_ref().map(|_| SettingKey::Tools),
        ]
        .into_iter()
        .flatten()
        .chain(mcp_carried(self.allowed_tools.as_ref()))
        .collect()
    }
}

/// One entry of a Claude `tools` or `allowed-tools` list.
#[derive(Serialize)]
#[serde(untagged)]
enum ClaudeToolEntry {
    Builtin(ClaudeTool),
    Mcp(ClaudeMcpTool),
}

/// A composed MCP tool id or whole-server glob.
///
/// Serializes as `id`; `server` is the logical name, read only by `carried()`.
struct ClaudeMcpTool {
    server: String,
    id: String,
}

impl Serialize for ClaudeMcpTool {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.id)
    }
}

/// One `SettingKey::Mcp` per distinct logical server among `entries`' MCP
/// entries.
fn mcp_carried(entries: Option<&Vec<ClaudeToolEntry>>) -> impl Iterator<Item = SettingKey> {
    let servers: BTreeSet<&str> = entries
        .into_iter()
        .flatten()
        .filter_map(|entry| match entry {
            ClaudeToolEntry::Mcp(tool) => Some(tool.server.as_str()),
            ClaudeToolEntry::Builtin(_) => None,
        })
        .collect();
    servers
        .into_iter()
        .map(|server| SettingKey::Mcp(server.to_owned()))
}

// FIXME: Should we consider setting all default Claude tools in the generated file? Otherwise Claude's default behavior is to disallow any unlisted tools.
// See: https://code.claude.com/docs/en/tools-reference
#[derive(Serialize)]
#[allow(dead_code)] // FIXME: Consider removing unused tools if we figure out something better
enum ClaudeTool {
    Agent,
    AskUserQuestion,
    Bash,
    CronCreate,
    CronDelete,
    CronList,
    Edit,
    EnterPlanMode,
    EnterWorktree,
    ExitPlanMode,
    ExitWorktree,
    Glob,
    Grep,
    ListMcpResourcesTool,
    Lsp,
    NotebookEdit,
    PowerShell,
    Read,
    ReadMcpResourceTool,
    SendMessage,
    Skill,
    TaskCreate,
    TaskGet,
    TaskList,
    TaskOutput,
    TaskStop,
    TaskUpdate,
    ToolSearch,
    WebFetch,
    WebSearch,
    Write,
}

const HOST_FILENAME: &str = "settings.json";
const HOOK_DOTDIR: &str = ".claude";
/// Claude's plugin-root env var. The host runtime sets `${CLAUDE_PLUGIN_ROOT}`
/// in plugin scope; agentspec also assigns it inline in merged-mode hook
/// commands so plugin-shaped scripts can reference sibling assets like
/// `${CLAUDE_PLUGIN_ROOT}/rules` when synced project/user-wide. See:
/// <https://code.claude.com/docs/en/plugins>.
const PLUGIN_ROOT_ENV_VAR: &str = "CLAUDE_PLUGIN_ROOT";
const PLUGIN_MANIFEST_DIR: &str = ".claude-plugin";

/// Zero-sized adapter for the Claude provider.
#[derive(Debug)]
pub struct ClaudeAdapter;

impl Adapter for ClaudeAdapter {
    fn compile(&self, specs: &[Spec], ctx: &CompileCtx<'_>) -> Result<AdapterOutput> {
        let mut files = Vec::new();
        let mut deliveries = Vec::new();
        for spec in specs {
            match spec {
                Spec::Agent(s) => {
                    let (f, d) = adapt_agent_spec(
                        s.clone(),
                        ctx.presets,
                        ctx.mcp_servers,
                        ctx.adapter_config,
                    )?;
                    files.extend(f);
                    deliveries.extend(d);
                }
                Spec::Skill(s) => {
                    let (f, d) = adapt_skill_spec(
                        s.clone(),
                        ctx.presets,
                        ctx.mcp_servers,
                        ctx.adapter_config,
                    )?;
                    files.extend(f);
                    deliveries.extend(d);
                }
                Spec::Rule(s) => {
                    let (f, d) = adapt_rule_spec(s, ctx.adapter_config)?;
                    files.extend(f);
                    deliveries.extend(d);
                }
                // Hook scripts (entry scripts AND helpers under `scripts/`) are
                // emitted by `synthesize_hooks` exactly once per provider, drawn
                // from `supporting_files` collected by `load_hook_specs`. Per-spec
                // dispatch contributes nothing — emitting per spec would duplicate
                // every helper for every hook entry.
                Spec::Hook(_) => {}
            }
        }

        let hook_specs: Vec<&HookSpec> = specs
            .iter()
            .filter_map(|s| if let Spec::Hook(h) = s { Some(h) } else { None })
            .collect();
        let emit_mode = ctx.mode.to_hook_emit_mode();
        let HookSynthesis {
            entries: owned_entries,
            files: hook_files,
            deliveries: hook_deliveries,
        } = synthesize_hooks(&hook_specs, ctx.mcp_servers, emit_mode)?;
        files.extend(hook_files);
        deliveries.extend(hook_deliveries);

        // Emit `.claude-plugin/plugin.json` in plugin mode whenever the
        // binary supplied manifest fields. Validation upstream guarantees
        // `plugin-name` is set when this is `Some`.
        if ctx.mode == SyncDestinationMode::Plugin
            && let Some(manifest) = ctx.adapter_config.and_then(|c| c.plugin_manifest.as_ref())
        {
            files.push(build_plugin_manifest_file(manifest)?);
        }

        let dest_root = config_dir(ctx.mode, ctx.target_dir, ctx.home, ctx.cwd);

        let mut patches: Vec<Box<dyn ForwardPatch>> = Vec::new();
        if emit_mode.is_merged() {
            patches.push(Box::new(ClaudeHooksPatch {
                host_path: dest_root.join(HOST_FILENAME),
                owned_entries,
                force: ctx.overwrite,
            }));
        }

        Ok(AdapterOutput {
            files,
            patches,
            dest_root,
            // Claude makes no claim about its runtime failing to honor bytes
            // agentspec delivered: `events_hiding_user_message()` takes the
            // empty default.
            degradations: Vec::new(),
            deliveries,
        })
    }

    fn removal_patches(&self, ctx: &RemoveCtx<'_>) -> RemovalOutput {
        let dest_root = config_dir(ctx.mode, ctx.target_dir, ctx.home, ctx.cwd);
        let emit_mode = ctx.mode.to_hook_emit_mode();
        let mut patches: Vec<Box<dyn ReversePatch>> = Vec::new();
        if emit_mode.is_merged() {
            patches.push(Box::new(ClaudeRemoveHooksPatch {
                host_path: dest_root.join(HOST_FILENAME),
            }));
        }
        RemovalOutput { patches, dest_root }
    }

    fn prune_patches(&self, home: &Path, cwd: &Path) -> Vec<Box<dyn ReversePatch>> {
        let candidates = [
            home.join(HOOK_DOTDIR).join(HOST_FILENAME),
            cwd.join(HOOK_DOTDIR).join(HOST_FILENAME),
        ];
        candidates
            .into_iter()
            .filter(|p| has_agentspec_entries(p))
            .map(|host_path| -> Box<dyn ReversePatch> {
                Box::new(ClaudeRemoveHooksPatch { host_path })
            })
            .collect()
    }

    /// Resolve a canonical tool to the name a Claude spec body should reference.
    ///
    /// For tools that fan out to multiple frontmatter entries (e.g., `Tasks`),
    /// returns a single representative name — the one most commonly referenced
    /// in spec prose.
    fn body_tool_name(&self, tool: &ToolFrontmatter) -> &'static str {
        match tool {
            ToolFrontmatter::Read => "Read",
            ToolFrontmatter::Write => "Write",
            ToolFrontmatter::Edit => "Edit",
            ToolFrontmatter::Grep => "Grep",
            ToolFrontmatter::Glob => "Glob",
            ToolFrontmatter::Shell => "Bash",
            ToolFrontmatter::WebFetch => "WebFetch",
            ToolFrontmatter::WebSearch => "WebSearch",
            ToolFrontmatter::Question => "AskUserQuestion",
            ToolFrontmatter::Tasks => "TaskCreate",
            ToolFrontmatter::Subagent => "Agent",
            ToolFrontmatter::Skill => "Skill",
        }
    }

    fn spells_mcp_tool(&self, token: &str) -> bool {
        has_mcp_prefix(token, "mcp__")
    }

    fn mcp_tool_matcher(
        &self,
        server: &McpServer,
        logical: &str,
        tools: &McpTools,
    ) -> Option<String> {
        // Neither form starts with `^`: Cursor recognizes a Claude Code matcher
        // by its `mcp__` prefix when it loads one.
        let candidate = mcp_candidate(server, logical, tools)?;
        Some(match tools {
            McpTools::All => format!("{}__.*", mcp_server_prefix(server, logical)),
            McpTools::Named(_) => candidate
                .tools
                .keys()
                .map(|real| compose_mcp_tool(server, logical, real))
                .collect::<Vec<_>>()
                .join("|"),
        })
    }

    fn mcp_candidates(
        &self,
        server: &McpServer,
        logical: &str,
        tools: &McpTools,
        // The prefix already holds the plugin.
        _bundled: Option<BundledMcpServer<'_>>,
    ) -> Vec<McpCandidate> {
        mcp_candidate(server, logical, tools).into_iter().collect()
    }

    fn bundled_mcp_server<'a>(&self, server: &'a McpServer) -> Option<BundledMcpServer<'a>> {
        let McpServer {
            claude,
            cursor: _,
            opencode: _,
        } = server;
        claude
            .as_ref()
            .filter(|c| c.plugin.is_some())
            .map(|c| BundledMcpServer {
                tool_names: c.tool_names.as_ref(),
            })
    }

    fn matcher_subagent_names(&self, subagent: SubagentType) -> Vec<&'static str> {
        match subagent {
            SubagentType::General => vec!["general-purpose"],
            SubagentType::Explore => vec!["Explore"],
            SubagentType::Plan => vec!["Plan"],
        }
    }

    /// Returns the name which should be used to refer to the spec in the generated body content.
    ///
    /// For Claude, all spec types use `{content_prefix}{id}` when a content prefix
    /// is configured (either explicitly or derived from `prefix`).
    fn body_spec_name(&self, spec: &Spec, cfg: Option<&AdapterConfig>) -> String {
        let id = spec.id();
        match cfg.and_then(AdapterConfig::content_prefix) {
            Some(prefix) => format!("{prefix}{id}"),
            None => id.to_owned(),
        }
    }

    fn body_mcp_tool_name(&self, server: &McpServer, logical: &str, tool: &str) -> String {
        let real = real_tool_name(tool_names(server), tool);
        debug_assert!(
            real.is_some(),
            "mcp_tool() reference to '{tool}', which `tool-names` sets to false, should have \
             been rejected by resolve_mcp_tool"
        );
        compose_mcp_tool(server, logical, real.unwrap_or(tool))
    }

    fn mcp_tool_names<'a>(&self, server: &'a McpServer) -> Option<&'a McpToolNames> {
        tool_names(server)
    }

    fn body_skill_root(&self) -> Option<&'static str> {
        Some("${CLAUDE_SKILL_DIR}")
    }

    fn carriable(&self, kind: FileKind) -> &'static [SettingKind] {
        match kind {
            // `Mcp` carries a grant into an agent's `tools` and a skill's
            // `allowed-tools`. No limitation accompanies it: a subagent's
            // `tools` allowlist excludes ungranted MCP tools when it runs in
            // the background (`experiments/claude-background-subagent-mcp-tools/`)
            // and under fork mode (`experiments/claude-fork-subagent-mcp-tools/`)
            // alike.
            FileKind::Agents | FileKind::Skills => &[
                SettingKind::Body,
                SettingKind::Model,
                SettingKind::Effort,
                SettingKind::Tools,
                SettingKind::Mcp,
            ],
            FileKind::Rules => &[SettingKind::Body, SettingKind::Paths],
            FileKind::Hooks => &[
                SettingKind::Body,
                SettingKind::FailClosed,
                SettingKind::Matcher,
                SettingKind::Mcp,
            ],
            FileKind::Commands | FileKind::PluginManifest => &[],
        }
    }

    fn validate_declarations(&self, declarations: &Declarations) -> Vec<String> {
        let Declarations { presets, mcp } = declarations;
        // Claude's `effort` is independent of `model` (measured by
        // `experiments/claude-agent-effort/` and `experiments/claude-skill-effort/`
        // with no `model` key), so a `claude` preset block has no cross-field
        // constraint. The binding is what makes a new provider block a compile
        // error here.
        for preset in presets.values() {
            let ProviderPresets {
                claude: _,
                cursor: _,
                opencode: _,
            } = preset;
        }

        // Only explicit overrides: `validate.rs` checks every logical name, so
        // checking the resolved name here would report one bad name twice.
        let mut errors = Vec::new();
        for (name, server) in mcp {
            let McpServer {
                claude,
                cursor: _,
                opencode: _,
            } = server;
            let Some(ClaudeMcpServer {
                server,
                plugin,
                tool_names: _,
            }) = claude
            else {
                continue;
            };
            for (field, value) in [("server", server), ("plugin", plugin)] {
                if let Some(value) = value
                    && !is_mcp_name(value)
                {
                    errors.push(format!(
                        "[mcp.{name}.claude] `{field}` must match [A-Za-z0-9_-]+ (got {value:?})"
                    ));
                }
            }
        }
        errors.extend(mcp_id_ambiguities(mcp));
        errors
    }

    fn plugin_manifest_dir(&self) -> Option<&'static str> {
        Some(PLUGIN_MANIFEST_DIR)
    }

    /// No probe covers `ask` on `PreToolUse` or who reads a deny's reason. Both
    /// follow Claude Code's hooks reference, except that it does not say who
    /// reads the reason on `PreCompact`. `User` there is inferred from what it
    /// says about a hook that blocks `/compact` with exit code 2.
    fn answer_route(&self, event: HookEvent) -> Option<AnswerRoute> {
        Some(match event {
            HookEvent::PreToolUse => AnswerRoute {
                deny: DenyForm::Permission,
                reason_reader: Some(ReasonReader::Agent),
                context: ContextForm::AdditionalContext,
                ask: AskForm::Permission,
                shows_user_message: false,
            },
            HookEvent::UserPromptSubmit => AnswerRoute {
                deny: DenyForm::Block,
                reason_reader: Some(ReasonReader::User),
                context: ContextForm::AdditionalContext,
                ask: AskForm::Ignored,
                shows_user_message: false,
            },
            HookEvent::Stop
            | HookEvent::SubagentStop
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure => AnswerRoute {
                deny: DenyForm::Block,
                reason_reader: Some(ReasonReader::Agent),
                context: ContextForm::AdditionalContext,
                ask: AskForm::Ignored,
                shows_user_message: false,
            },
            HookEvent::PreCompact => AnswerRoute {
                deny: DenyForm::Block,
                reason_reader: Some(ReasonReader::User),
                context: ContextForm::SummaryInstructions,
                ask: AskForm::Ignored,
                shows_user_message: false,
            },
            HookEvent::SubagentStart | HookEvent::SessionStart => AnswerRoute {
                context: ContextForm::AdditionalContext,
                ..AnswerRoute::IGNORED
            },
            HookEvent::SessionEnd => AnswerRoute::IGNORED,
        })
    }

    fn preview_hook_entries(
        &self,
        hook: &HookSpec,
        servers: &McpServers,
    ) -> Result<Vec<EmittedHookEntry>> {
        hook_compile::build_emitted_hook_entries(
            &[hook],
            servers,
            Provider::Claude,
            HOOK_DOTDIR,
            PLUGIN_ROOT_ENV_VAR,
            HookEmitMode::Bundled,
        )
    }

    // See: https://code.claude.com/docs/en/hooks#matcher-patterns
    fn matcher_fires(&self, matcher: &str, tool_name: &str) -> Option<bool> {
        if matcher.is_empty() || matcher == "*" {
            return Some(true);
        }
        let only_plain_names = matcher
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_- ,|".contains(&b));
        if only_plain_names {
            return Some(
                matcher
                    .split(['|', ','])
                    .any(|name| name.trim() == tool_name),
            );
        }
        pattern_matches(matcher, tool_name)
    }
}

impl ClaudeAdapter {
    /// Translate a canonical `HookEvent` to Claude's `PascalCase` event name.
    pub(crate) fn event_name(event: HookEvent) -> &'static str {
        match event {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::Stop => "Stop",
            HookEvent::PreCompact => "PreCompact",
            HookEvent::SubagentStart => "SubagentStart",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
        }
    }

    /// Build the JSON object for one entry in Claude's `hooks.json` matcher group.
    /// Used by both the bundled-mode whole-file synthesis (`build_claude_hooks_json`)
    /// and the merged-mode CST merge (`merge_into_settings`).
    pub(crate) fn entry_to_json(e: &EmittedHookEntry) -> serde_json::Value {
        use serde_json::{Map, json};
        let mut obj = Map::new();
        obj.insert("type".to_string(), json!("command"));
        obj.insert("command".to_string(), json!(e.command));
        if let Some(t) = e.timeout {
            obj.insert("timeout".to_string(), json!(t));
        }
        if e.fail_closed {
            obj.insert("onFailure".to_string(), json!("block"));
        }
        obj.insert("_agentspec_id".to_string(), json!(e.agentspec_id));
        serde_json::Value::Object(obj)
    }

    /// Merge agentspec-owned entries into a parsed top-level `settings.json`
    /// CST object. Handles top-level extras (none for Claude), opening the
    /// `hooks` object, the per-event nesting depth, and the per-entry shape.
    /// Implementations MUST NOT prune empty event arrays — locked by
    /// `test_merge_claude_leaves_empty_event_array_after_removing_all_owned_entries`.
    pub(crate) fn merge_into_settings(
        top: &CstObject,
        owned_entries: &[EmittedHookEntry],
        force: bool,
    ) -> Result<()> {
        use serde_json::{Map, Value, json};

        let hooks_obj = open_or_create_object(top, "hooks", force, "hooks")?;

        // Step 1 — Remove every agentspec-owned entry under every event. We
        // can't restrict to events present in `owned_entries` because re-syncing
        // with one fewer hook must remove the orphan from its old event too.
        // Sync doesn't care about the removed-count, so discard.
        let _ = remove_owned_entries(&hooks_obj);

        // Step 2 — Append new entries grouped by `(event, matcher)`.
        // `BTreeMap` sort order matters: when no event key exists yet,
        // `array_value_or_create` creates it at end-of-object, so new keys land
        // in alphabetical order — matching `build_claude_hooks_json`.
        let mut grouped: BTreeMap<&'static str, Vec<&EmittedHookEntry>> = BTreeMap::new();
        for e in owned_entries {
            grouped
                .entry(Self::event_name(e.event))
                .or_default()
                .push(e);
        }
        for (event_name, entries) in &grouped {
            let event_arr = open_or_create_array(
                &hooks_obj,
                event_name,
                force,
                &format!("hooks.{event_name}"),
            )?;
            // Within an event, group entries by matcher into one matcher-wrapper
            // object (Claude's documented shape). Insertion order preserved
            // from the spec list (which preserves IndexMap order from hooks.toml).
            let mut by_matcher: IndexMap<Option<String>, Vec<&EmittedHookEntry>> = IndexMap::new();
            for &e in entries {
                by_matcher.entry(e.matcher.clone()).or_default().push(e);
            }
            for (matcher, group_entries) in by_matcher {
                let mut wrapper = Map::new();
                if let Some(m) = matcher {
                    wrapper.insert("matcher".to_string(), json!(m));
                }
                let inner: Vec<Value> = group_entries
                    .iter()
                    .map(|e| Self::entry_to_json(e))
                    .collect();
                wrapper.insert("hooks".to_string(), Value::Array(inner));
                event_arr.append(value_to_cst_input(Value::Object(wrapper)));
            }
        }
        Ok(())
    }

    /// Strip agentspec-owned entries from a parsed `settings.json` CST top
    /// object, prune emptied containers, and report whether the host file
    /// should be deleted.
    ///
    /// Claude predicate: delete iff at least one `_agentspec_id`-tagged entry
    /// was removed AND no top-level keys survive. `settings.json` doesn't
    /// carry a `version` key, so any surviving top-level key (e.g.
    /// `permissions`, `env`) keeps the file.
    pub(crate) fn tidy_settings(top: &CstObject) -> TidyOutcome {
        let Some(hooks_obj) = top.object_value("hooks") else {
            return TidyOutcome {
                user_entries_remaining: 0,
                file_should_be_deleted: false,
            };
        };

        // Reuse the merge-side `remove_owned_entries` for the inner-most layer
        // (entry removal + matcher-group pruning when the inner `hooks` array
        // empties); the tidy path adds the empty-event-array prune that the
        // merge path deliberately skips.
        let removed_owned = remove_owned_entries(&hooks_obj);
        prune_empty_event_arrays(&hooks_obj);

        if hooks_obj.properties().is_empty()
            && let Some(hooks_prop) = top.get("hooks")
        {
            hooks_prop.remove();
        }

        let file_should_be_deleted = removed_owned > 0 && top.properties().is_empty();

        TidyOutcome {
            user_entries_remaining: count_user_entries(top),
            file_should_be_deleted,
        }
    }
}

/// Claude's `.claude-plugin/plugin.json` shape.
///
/// Emits `name`, `version`, `description`, `author { name, email? }`, `repository`,
/// and `license`. Additional fields documented in Claude's plugin schema
/// (`dependencies`, `contributes`, `userConfig`, etc.) are out of scope.
#[serde_with::skip_serializing_none]
#[derive(Serialize)]
struct ClaudePluginManifestJson<'a> {
    name: &'a str,
    version: Option<&'a str>,
    description: Option<&'a str>,
    author: Option<PluginAuthorJson<'a>>,
    repository: Option<&'a str>,
    license: Option<&'a str>,
}

/// Author sub-record. Both providers' author schemas accept `{ name, email? }`.
#[serde_with::skip_serializing_none]
#[derive(Serialize)]
struct PluginAuthorJson<'a> {
    name: &'a str,
    email: Option<&'a str>,
}

/// Build the `.claude-plugin/plugin.json` `GeneratedFile`.
fn build_plugin_manifest_file(manifest: &SpecPluginManifest) -> Result<GeneratedFile> {
    let json = ClaudePluginManifestJson {
        name: &manifest.name,
        version: manifest.version.as_deref(),
        description: manifest.description.as_deref(),
        author: manifest.author.as_ref().map(|a| PluginAuthorJson {
            name: &a.name,
            email: a.email.as_deref(),
        }),
        repository: manifest.repository.as_deref(),
        license: manifest.license.as_deref(),
    };
    let mut content = serde_json::to_vec_pretty(&json)
        .context("failed to serialize Claude .claude-plugin/plugin.json")?;
    content.push(b'\n');
    Ok(GeneratedFile::binary(
        Provider::Claude,
        FileKind::PluginManifest,
        Path::new(PLUGIN_MANIFEST_DIR).join("plugin.json"),
        content,
        None,
    ))
}

/// Forwards to the shared `hook_compile::synthesize_hooks` with Claude's
/// provider, dotdir, plugin-root env-var name, and JSON-builder bound.
/// Keeps the adapter-local call site stable while the shared synthesis
/// lives in one place.
fn synthesize_hooks(
    specs: &[&HookSpec],
    servers: &McpServers,
    emit_mode: HookEmitMode,
) -> Result<HookSynthesis> {
    hook_compile::synthesize_hooks(
        Provider::Claude,
        HOOK_DOTDIR,
        PLUGIN_ROOT_ENV_VAR,
        specs,
        servers,
        emit_mode,
        build_claude_hooks_json,
    )
}

fn config_dir(
    mode: SyncDestinationMode,
    target_dir: Option<&Path>,
    home: &Path,
    cwd: &Path,
) -> PathBuf {
    let dotdir = Path::new(HOOK_DOTDIR);
    super::resolve_config_dir(mode, target_dir, home, cwd, dotdir, dotdir)
}

/// Forward-direction settings.json patch.
///
/// Constructed by `ClaudeAdapter::compile` in Merged (User/Project) modes.
/// Merges agentspec-owned hook entries into `settings.json`.
#[derive(Debug)]
pub(crate) struct ClaudeHooksPatch {
    host_path: PathBuf,
    owned_entries: Vec<EmittedHookEntry>,
    /// `--force`/`overwrite=true`: replace a non-object `hooks` (or non-array
    /// per-event) value with `{}`/`[]` before merging, instead of erroring.
    force: bool,
}

impl ForwardPatch for ClaudeHooksPatch {
    fn run(&self, dry_run: bool) -> Result<()> {
        let entries = &self.owned_entries;
        let force = self.force;
        merge_owned(
            &self.host_path,
            entries.is_empty(),
            |top| entries.is_empty() && top.get("hooks").is_none(),
            |top| ClaudeAdapter::merge_into_settings(top, entries, force),
            dry_run,
        )
    }
}

/// Reverse-direction settings.json patch.
///
/// Constructed by `ClaudeAdapter::removal_patches` in Merged modes. Strips
/// agentspec-owned entries and tidies emptied containers.
#[derive(Debug)]
pub(crate) struct ClaudeRemoveHooksPatch {
    host_path: PathBuf,
}

impl ReversePatch for ClaudeRemoveHooksPatch {
    fn run_remove(&self, dry_run: bool) -> Result<()> {
        let report = remove_owned(&self.host_path, ClaudeAdapter::tidy_settings, dry_run)?;
        report.print_summary(dry_run);
        Ok(())
    }
}

/// Walks `hooks.<event>[<matcher_group>].hooks[]` removing any entry tagged
/// with `_agentspec_id`. If a matcher group ends up with an empty `hooks`
/// array, the group itself is removed. Empty event arrays are left alone —
/// the user might still have entries to add later.
///
/// Returns the count of `_agentspec_id`-tagged entries that were removed.
/// `tidy_settings` uses the count to gate `file_should_be_deleted`; the
/// merge path discards it.
fn remove_owned_entries(hooks_obj: &CstObject) -> usize {
    let mut removed = 0usize;
    let event_props: Vec<_> = hooks_obj.properties();
    for event_prop in event_props {
        let Some(event_arr) = event_prop.array_value() else {
            continue;
        };
        let groups: Vec<_> = event_arr.elements();
        for group_node in groups {
            let Some(group_obj) = node_as_object(&group_node) else {
                continue;
            };
            let Some(inner) = group_obj.array_value("hooks") else {
                continue;
            };
            let inner_entries: Vec<_> = inner.elements();
            for entry in inner_entries {
                if is_owned_entry(&entry) {
                    entry.remove();
                    removed += 1;
                }
            }
            if group_obj
                .array_value("hooks")
                .is_some_and(|a| a.elements().is_empty())
            {
                group_obj.remove();
            }
        }
    }
    removed
}

/// Counts user-authored Claude hook entries: walks every surviving matcher
/// group's inner `hooks` array and counts entries lacking `_agentspec_id`.
fn count_user_entries(top: &CstObject) -> usize {
    let Some(hooks_obj) = top.object_value("hooks") else {
        return 0;
    };
    let mut count = 0;
    for event_prop in hooks_obj.properties() {
        let Some(event_arr) = event_prop.array_value() else {
            continue;
        };
        for group_node in event_arr.elements() {
            let Some(group_obj) = node_as_object(&group_node) else {
                continue;
            };
            let Some(inner) = group_obj.array_value("hooks") else {
                continue;
            };
            for entry in inner.elements() {
                if !is_owned_entry(&entry) {
                    count += 1;
                }
            }
        }
    }
    count
}

/// The prefix Claude Code gives a declared server's tools:
/// `mcp__plugin_<plugin>_<server>` for a server bundled in a plugin, and
/// `mcp__<server>` otherwise, where `<server>` is the `claude.server` override
/// or the logical name.
fn mcp_server_prefix(server: &McpServer, logical: &str) -> String {
    let McpServer {
        claude,
        cursor: _,
        opencode: _,
    } = server;
    let (name, plugin) = match claude {
        Some(ClaudeMcpServer {
            server,
            plugin,
            tool_names: _,
        }) => (server.as_deref().unwrap_or(logical), plugin.as_deref()),
        None => (logical, None),
    };
    match plugin {
        Some(plugin) => format!("mcp__plugin_{plugin}_{name}"),
        None => format!("mcp__{name}"),
    }
}

/// The `[mcp.<name>.claude] tool-names` map, when the block declares one.
fn tool_names(server: &McpServer) -> Option<&McpToolNames> {
    let McpServer {
        claude,
        cursor: _,
        opencode: _,
    } = server;
    claude.as_ref().and_then(|c| c.tool_names.as_ref())
}

/// Reject declarations whose Claude tool ids could be mistaken for another's.
///
/// Claude joins an MCP tool id's parts with `__` and a plugin to its server
/// with `_`, so a resolved server or plugin name containing `__`, or starting
/// or ending with `_`, blurs where one part ends: server `a__b` with tool `t`
/// and server `a` with tool `b__t` both compose `mcp__a__b__t`. Two
/// declarations whose prefixes compose to the same string would grant each
/// other's tools, and write duplicate entries when both are granted.
///
/// Names failing `is_mcp_name` are already reported, so they are skipped here.
fn mcp_id_ambiguities(mcp: &McpServers) -> Vec<String> {
    let ambiguous =
        |part: &str| part.contains("__") || part.starts_with('_') || part.ends_with('_');
    let mut errors = Vec::new();
    let mut prefixes: Vec<(&str, String)> = Vec::new();
    for (name, server) in mcp {
        let McpServer {
            claude,
            cursor: _,
            opencode: _,
        } = server;
        let (server_override, plugin) = claude
            .as_ref()
            .map(|c| (c.server.as_deref(), c.plugin.as_deref()))
            .unwrap_or_default();
        let parts = [
            (
                server_override.map_or_else(
                    || format!("[mcp.{name}]"),
                    |_| format!("[mcp.{name}.claude] `server`"),
                ),
                Some(server_override.unwrap_or(name)),
            ),
            (format!("[mcp.{name}.claude] `plugin`"), plugin),
        ];
        let mut usable = true;
        for (label, part) in parts {
            let Some(part) = part else { continue };
            if !is_mcp_name(part) {
                usable = false;
            } else if ambiguous(part) {
                usable = false;
                errors.push(format!(
                    "{label} gives the Claude name `{part}`, which must not contain `__` or \
                     start or end with `_`: Claude joins the parts of an MCP tool id with \
                     `__`, so the id would be ambiguous"
                ));
            }
        }
        if usable {
            prefixes.push((name, mcp_server_prefix(server, name)));
        }
    }
    for (i, (first, prefix)) in prefixes.iter().enumerate() {
        for (second, other) in &prefixes[i + 1..] {
            if prefix == other {
                errors.push(format!(
                    "[mcp.{first}] and [mcp.{second}] both compose the Claude tool prefix \
                     `{prefix}`, so each would grant the other's tools; set a distinct \
                     `server` or `plugin` under [mcp.<name>.claude]"
                ));
            }
        }
    }
    errors
}

/// Claude's id for one tool of a declared server: the one place the named-tool
/// spelling is composed. `real` is the tool's real name under
/// `[mcp.<name>.claude] tool-names`, which the caller resolves.
fn compose_mcp_tool(server: &McpServer, logical: &str, real: &str) -> String {
    format!("{}__{real}", mcp_server_prefix(server, logical))
}

/// The calls that `tools` of a declared server covers in Claude Code's hook
/// input. Both a hook's matcher and the selection its shim checks come from it.
/// `None` when `tool-names` leaves no listed tool.
fn mcp_candidate(server: &McpServer, logical: &str, tools: &McpTools) -> Option<McpCandidate> {
    McpCandidate::covering(
        Some(logical.to_owned()),
        format!("{}__", mcp_server_prefix(server, logical)),
        tool_names(server),
        tools,
    )
}

/// Claude's spelling for every tool of a declared server. `__*` for both a
/// user-configured and a plugin-bundled server: the plugin form has no bare
/// `mcp__plugin_<plugin>_<server>` spelling that probes have confirmed
/// (`experiments/claude-subagent-plugin-mcp-tools/`,
/// `experiments/claude-skill-mcp-allowed-tools/`).
fn compose_mcp_server_glob(server: &McpServer, logical: &str) -> String {
    format!("{}__*", mcp_server_prefix(server, logical))
}

/// The MCP entries for `grants`, one per real tool the named tools resolve to
/// or one glob per `all` grant, sorted by composed id so output does not
/// depend on authored order.
fn mcp_entries(grants: &BTreeMap<String, McpGrant>, servers: &McpServers) -> Vec<ClaudeToolEntry> {
    let mut tools: Vec<ClaudeMcpTool> = Vec::new();
    for (logical, McpGrant { tools: granted }) in grants {
        debug_assert!(
            servers.contains_key(logical),
            "undeclared MCP server '{logical}' should have been rejected by validate_semantics"
        );
        let Some(server) = servers.get(logical) else {
            continue;
        };
        let ids = match granted {
            McpTools::All => vec![compose_mcp_server_glob(server, logical)],
            McpTools::Named(named) => resolve_named_tools(tool_names(server), named)
                .real
                .into_iter()
                .map(|real| compose_mcp_tool(server, logical, real))
                .collect(),
        };
        tools.extend(ids.into_iter().map(|id| ClaudeMcpTool {
            server: logical.clone(),
            id,
        }));
    }
    tools.sort_by(|a, b| a.id.cmp(&b.id));
    tools.into_iter().map(ClaudeToolEntry::Mcp).collect()
}

fn adapt_agent_spec(
    spec: AgentSpec,
    presets: &ProviderPresetsMap,
    mcp_servers: &McpServers,
    cfg: Option<&AdapterConfig>,
) -> Result<(Vec<GeneratedFile>, Vec<Delivery>)> {
    let id = spec.frontmatter.id;
    let description = spec.frontmatter.description;

    let claude_preset = spec
        .frontmatter
        .execution
        .and_then(|x| x.preset)
        .and_then(|x| presets.get(&x))
        .and_then(|x| x.claude.clone());

    let model = claude_preset.as_ref().and_then(|x| x.model.clone());
    let effort = claude_preset.and_then(|x| x.effort);

    let (builtins, grants) = spec
        .frontmatter
        .capabilities
        .map(|c| (c.tools, c.mcp))
        .unwrap_or_default();
    debug_assert!(
        grants.is_none() || builtins.is_some(),
        "an agent granting MCP tools without capabilities.tools should have been rejected by \
         validate_semantics"
    );

    // MCP entries follow the built-ins, which keep their sort.
    let tools: Option<Vec<ClaudeToolEntry>> = builtins
        .map(|tool_specs| -> Result<Vec<ClaudeToolEntry>> {
            // Sort by serialized name — the value that appears in generated files.
            let mut keyed: Vec<(String, ClaudeTool)> = tool_specs
                .iter()
                .flat_map(adapt_tool)
                .map(|t| Ok((serde_yml::to_string(&t)?, t)))
                .collect::<Result<_>>()?;
            keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
            Ok(keyed
                .into_iter()
                .map(|(_, t)| ClaudeToolEntry::Builtin(t))
                .chain(
                    grants
                        .as_ref()
                        .map(|g| mcp_entries(g, mcp_servers))
                        .unwrap_or_default(),
                )
                .collect())
        })
        .transpose()?;

    let file_prefix = cfg.and_then(AdapterConfig::file_prefix).unwrap_or_default();
    let path = Path::new("agents").join(format!("{file_prefix}{id}.md"));

    let name = match cfg.and_then(|c| c.prefix.as_deref()) {
        Some(prefix) => format!("{prefix}-{id}"),
        None => id.clone(),
    };

    let frontmatter = ClaudeAgentFrontmatter {
        name,
        description,
        model,
        effort,
        tools,
    };

    let frontmatter_str = serde_yml::to_string(&frontmatter)?;
    let body = spec.body.trim();
    let content = format!("---\n{frontmatter_str}---\n\n{body}");

    let file =
        GeneratedFile::text(Provider::Claude, FileKind::Agents, path, content).with_spec_id(&id);
    let deliveries = Delivery::from_file(&id, &file, frontmatter.carried());
    Ok((vec![file], deliveries))
}

fn adapt_skill_spec(
    spec: SkillSpec,
    presets: &ProviderPresetsMap,
    mcp_servers: &McpServers,
    cfg: Option<&AdapterConfig>,
) -> Result<(Vec<GeneratedFile>, Vec<Delivery>)> {
    let id = spec.frontmatter.id;
    let description = spec.frontmatter.description.unwrap_or_default();

    let claude_preset = spec
        .frontmatter
        .execution
        .and_then(|x| x.preset)
        .and_then(|x| presets.get(&x))
        .and_then(|x| x.claude.clone());

    let model = claude_preset.as_ref().and_then(|x| x.model.clone());
    let effort = claude_preset.and_then(|x| x.effort);

    // Written whenever either list is declared: built-ins in authored order,
    // then the MCP entries.
    let (builtins, grants) = spec
        .frontmatter
        .capabilities
        .map(|c| (c.tools, c.mcp))
        .unwrap_or_default();
    let allowed_tools: Option<Vec<ClaudeToolEntry>> = (builtins.is_some() || grants.is_some())
        .then(|| {
            builtins
                .iter()
                .flatten()
                .flat_map(adapt_tool)
                .map(ClaudeToolEntry::Builtin)
                .chain(
                    grants
                        .as_ref()
                        .map(|g| mcp_entries(g, mcp_servers))
                        .unwrap_or_default(),
                )
                .collect()
        });

    let user_invocable = if spec.frontmatter.user_invocable {
        None
    } else {
        Some(false)
    };

    let disable_model_invocation = if spec.frontmatter.agent_invocable {
        None
    } else {
        Some(true)
    };

    let file_prefix = cfg.and_then(AdapterConfig::file_prefix).unwrap_or_default();
    let skill_dir = Path::new("skills").join(format!("{file_prefix}{id}"));

    let frontmatter = ClaudeSkillFrontmatter {
        description,
        model,
        effort,
        user_invocable,
        disable_model_invocation,
        allowed_tools,
    };

    let frontmatter_str = serde_yml::to_string(&frontmatter)?;
    let body = spec.body.trim();
    let content = format!("---\n{frontmatter_str}---\n\n{body}");

    let skill_file = GeneratedFile::text(
        Provider::Claude,
        FileKind::Skills,
        skill_dir.join("SKILL.md"),
        content,
    )
    .with_spec_id(&id);
    let deliveries = Delivery::from_file(&id, &skill_file, frontmatter.carried());
    let mut files = vec![skill_file];

    // Supporting files carry no settings, but still name their spec: `Body`
    // membership is read off `GeneratedFile.spec_id`.
    for (rel_path, sf) in spec.supporting_files {
        files.push(
            GeneratedFile::binary(
                Provider::Claude,
                FileKind::Skills,
                skill_dir.join(&rel_path),
                sf.content,
                Some(sf.mode),
            )
            .with_spec_id(&id),
        );
    }

    Ok((files, deliveries))
}

fn adapt_rule_spec(
    spec: &RuleSpec,
    cfg: Option<&AdapterConfig>,
) -> Result<(Vec<GeneratedFile>, Vec<Delivery>)> {
    let id = &spec.frontmatter.id;
    let file_prefix = cfg.and_then(AdapterConfig::file_prefix).unwrap_or_default();
    let path = Path::new("rules").join(format!("{file_prefix}{id}.md"));
    let body = spec.body.trim();

    // A rule with no `paths` emits no frontmatter block at all, so the struct
    // is built either way and its `carried()` is what distinguishes the two —
    // an empty record rather than a special case here.
    let frontmatter = ClaudeRuleFrontmatter {
        paths: spec.frontmatter.paths.clone(),
    };
    let content = if frontmatter.paths.is_some() {
        let frontmatter_str = serde_yml::to_string(&frontmatter)?;
        format!("---\n{frontmatter_str}---\n\n{body}\n")
    } else {
        format!("{body}\n")
    };

    let file =
        GeneratedFile::text(Provider::Claude, FileKind::Rules, path, content).with_spec_id(id);
    let deliveries = Delivery::from_file(id, &file, frontmatter.carried());
    Ok((vec![file], deliveries))
}

fn adapt_tool(tool: &ToolFrontmatter) -> Vec<ClaudeTool> {
    match tool {
        ToolFrontmatter::Read => vec![ClaudeTool::Read],
        ToolFrontmatter::Write => vec![ClaudeTool::Write],
        ToolFrontmatter::Edit => vec![ClaudeTool::Edit],
        ToolFrontmatter::Grep => vec![ClaudeTool::Grep],
        ToolFrontmatter::Glob => vec![ClaudeTool::Glob],
        ToolFrontmatter::Shell => vec![ClaudeTool::Bash],
        ToolFrontmatter::WebFetch => vec![ClaudeTool::WebFetch],
        ToolFrontmatter::WebSearch => vec![ClaudeTool::WebSearch],
        ToolFrontmatter::Question => vec![ClaudeTool::AskUserQuestion],
        ToolFrontmatter::Tasks => vec![
            ClaudeTool::TaskCreate,
            ClaudeTool::TaskGet,
            ClaudeTool::TaskList,
            ClaudeTool::TaskUpdate,
        ],
        ToolFrontmatter::Subagent => vec![ClaudeTool::Agent, ClaudeTool::SendMessage],
        ToolFrontmatter::Skill => vec![ClaudeTool::Skill],
    }
}

// ── hooks.json synthesis ────────────────────────────────────────────────────

// Claude's documented `hooks.json` shape (see <https://code.claude.com/docs/en/hooks>):
//   { "hooks": { "<EventName>": [ { "matcher": "...", "hooks": [<entry>, ...] }, ... ] } }
//
// Per-entry JSON shaping lives on `ClaudeAdapter::entry_to_json`; the
// CST-aware merge layer (`hooks_merge`) calls it via the inherent helper
// `ClaudeAdapter::merge_into_settings` so both emission paths share one
// source of truth for the `_agentspec_id` sentinel and entry shape.

/// Group entries by `(event, matcher)` and serialize Claude's documented shape.
///
/// Top-level event keys are sorted alphabetically (`BTreeMap`) for stable output.
/// Within an event, matcher groups preserve first-seen order — propagated from
/// the spec list, which itself preserves `IndexMap` authoring order from the
/// `hooks.toml` file.
fn build_claude_hooks_json(entries: &[EmittedHookEntry]) -> Result<String> {
    use serde_json::{Map, Value, json};

    let mut by_event: BTreeMap<&'static str, IndexMap<Option<String>, Vec<Value>>> =
        BTreeMap::new();
    for entry in entries {
        by_event
            .entry(ClaudeAdapter::event_name(entry.event))
            .or_default()
            .entry(entry.matcher.clone())
            .or_default()
            .push(ClaudeAdapter::entry_to_json(entry));
    }

    let mut hooks_map = Map::new();
    for (event, by_matcher) in by_event {
        let groups: Vec<Value> = by_matcher
            .into_iter()
            .map(|(matcher, hook_entries)| {
                let mut group = Map::new();
                if let Some(m) = matcher {
                    group.insert("matcher".to_string(), json!(m));
                }
                group.insert("hooks".to_string(), Value::Array(hook_entries));
                Value::Object(group)
            })
            .collect();
        hooks_map.insert(event.to_string(), Value::Array(groups));
    }

    let top = json!({ "hooks": hooks_map });
    let json =
        serde_json::to_string_pretty(&top).context("failed to serialize Claude hooks.json")?;
    Ok(format!("{json}\n"))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;
    use strum::VariantArray as _;

    use super::*;
    use crate::mcp::McpServers;
    use crate::presets::{ClaudePreset, ProviderPresets};
    use crate::spec::{
        AgentFrontmatter, AgentSpec, CapabilitiesFrontmatter, ExecutionFrontmatter,
        RuleFrontmatter, RuleSpec, SkillFrontmatter,
    };

    #[test]
    fn test_agent_frontmatter_carries_every_populated_field() {
        let full = ClaudeAgentFrontmatter {
            name: "a".to_owned(),
            description: "d".to_owned(),
            model: Some("claude-opus-5".to_owned()),
            effort: Some(ClaudeEffort::High),
            tools: Some(vec![ClaudeToolEntry::Builtin(ClaudeTool::Read)]),
        };
        assert_eq!(
            full.carried(),
            vec![SettingKey::Model, SettingKey::Effort, SettingKey::Tools]
        );

        let bare = ClaudeAgentFrontmatter {
            name: "a".to_owned(),
            description: "d".to_owned(),
            model: None,
            effort: None,
            tools: None,
        };
        assert!(bare.carried().is_empty());
    }

    #[test]
    fn test_skill_frontmatter_carries_every_populated_field() {
        let full = ClaudeSkillFrontmatter {
            description: "d".to_owned(),
            model: Some("claude-opus-5".to_owned()),
            effort: Some(ClaudeEffort::High),
            user_invocable: None,
            disable_model_invocation: None,
            allowed_tools: Some(vec![ClaudeToolEntry::Builtin(ClaudeTool::Read)]),
        };
        assert_eq!(
            full.carried(),
            vec![SettingKey::Model, SettingKey::Effort, SettingKey::Tools]
        );

        let bare = ClaudeSkillFrontmatter {
            description: "d".to_owned(),
            model: None,
            effort: None,
            user_invocable: None,
            disable_model_invocation: None,
            allowed_tools: None,
        };
        assert!(bare.carried().is_empty());
    }

    #[test]
    fn test_rule_frontmatter_carries_paths_only_when_set() {
        let scoped = ClaudeRuleFrontmatter {
            paths: Some(vec!["src/**".to_owned()]),
        };
        assert_eq!(scoped.carried(), vec![SettingKey::Paths]);
        assert!(ClaudeRuleFrontmatter { paths: None }.carried().is_empty());
    }

    fn agent(id: &str, capabilities: Option<CapabilitiesFrontmatter>) -> Spec {
        Spec::Agent(AgentSpec {
            path: "test.md".into(),
            frontmatter: AgentFrontmatter {
                id: id.to_string(),
                description: "Test agent".to_string(),
                tags: None,
                providers: None,
                execution: None,
                capabilities,
            },
            body: "Body.".to_string(),
        })
    }

    /// `agent`, but naming an execution preset so a test can exercise preset
    /// resolution without rebuilding `AgentSpec` inline.
    fn agent_with_preset(id: &str, preset_name: &str) -> Spec {
        Spec::Agent(AgentSpec {
            path: "test.md".into(),
            frontmatter: AgentFrontmatter {
                id: id.to_string(),
                description: "Test agent".to_string(),
                tags: None,
                providers: None,
                execution: Some(ExecutionFrontmatter {
                    preset: Some(preset_name.to_string()),
                }),
                capabilities: None,
            },
            body: "Body.".to_string(),
        })
    }

    fn compile_one_with_presets(
        spec: Spec,
        cfg: Option<&AdapterConfig>,
        presets: &ProviderPresetsMap,
    ) -> Vec<GeneratedFile> {
        let home = Path::new("/tmp/home");
        let cwd = Path::new("/tmp/cwd");
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Compile,
            home,
            cwd,
            target_dir: None,
            presets,
            mcp_servers: &McpServers::new(),
            adapter_config: cfg,
            overwrite: false,
        };
        ClaudeAdapter.compile(&[spec], &ctx).expect("compile").files
    }

    fn compile_one(spec: Spec, cfg: Option<&AdapterConfig>) -> Vec<GeneratedFile> {
        compile_one_with_presets(spec, cfg, &HashMap::new())
    }

    /// A single-entry presets map whose Claude half sets both `model` and
    /// `effort`, so an emitted file proves where each key lands.
    fn presets_with_model_and_effort() -> ProviderPresetsMap {
        HashMap::from([(
            "default".to_string(),
            ProviderPresets {
                claude: Some(ClaudePreset {
                    model: Some("opus".to_string()),
                    effort: Some(ClaudeEffort::High),
                }),
                cursor: None,
                opencode: None,
            },
        )])
    }

    #[test]
    fn test_adapt_agent_tools_are_sorted() {
        #[derive(Deserialize)]
        struct Frontmatter {
            tools: Option<Vec<String>>,
        }

        // Tools provided in reverse alphabetical order to confirm sorting.
        let spec = agent(
            "test-agent",
            Some(CapabilitiesFrontmatter {
                tools: Some(vec![
                    ToolFrontmatter::Write,
                    ToolFrontmatter::Read,
                    ToolFrontmatter::Shell,
                ]),
                mcp: None,
            }),
        );

        let files = compile_one(spec, None);
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");

        // Parse the tools list back out of the generated YAML frontmatter.
        let yaml = content
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .map(|(fm, _)| fm)
            .expect("expected YAML frontmatter");

        let fm: Frontmatter = serde_yml::from_str(yaml).expect("expected value");
        let tools = fm.tools.expect("expected tools list");

        let mut sorted = tools.clone();
        sorted.sort_unstable();
        assert_eq!(
            tools, sorted,
            "tools should be sorted alphabetically in generated output"
        );
    }

    #[test]
    fn test_adapt_agent_output_format() {
        let spec = agent("test-agent", None);
        let files = compile_one(spec, None);
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");

        let expected = concat!(
            "---\n",
            "name: test-agent\n",
            "description: Test agent\n",
            "---\n",
            "\n",
            "Body.",
        );
        assert_eq!(content, expected);
    }

    #[test]
    fn test_adapt_agent_preset_emits_model_and_effort() {
        let files = compile_one_with_presets(
            agent_with_preset("test-agent", "default"),
            None,
            &presets_with_model_and_effort(),
        );
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");

        let expected = concat!(
            "---\n",
            "name: test-agent\n",
            "description: Test agent\n",
            "model: opus\n",
            "effort: high\n",
            "---\n",
            "\n",
            "Body.",
        );
        assert_eq!(content, expected);
    }

    /// Claude's `effort` is independent of `model` — measured at
    /// `outbound-request` depth by `experiments/claude-agent-effort/` with no
    /// `model` key present at all.
    #[test]
    fn test_adapt_agent_preset_effort_without_model() {
        let presets = HashMap::from([(
            "default".to_string(),
            ProviderPresets {
                claude: Some(ClaudePreset {
                    model: None,
                    effort: Some(ClaudeEffort::High),
                }),
                cursor: None,
                opencode: None,
            },
        )]);

        let files =
            compile_one_with_presets(agent_with_preset("test-agent", "default"), None, &presets);
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");

        let expected = concat!(
            "---\n",
            "name: test-agent\n",
            "description: Test agent\n",
            "effort: high\n",
            "---\n",
            "\n",
            "Body.",
        );
        assert_eq!(content, expected);
    }

    #[test]
    fn test_adapt_skill_preset_emits_effort() {
        let spec = Spec::Skill(SkillSpec {
            path: "test.md".into(),
            frontmatter: SkillFrontmatter {
                id: "test-skill".to_string(),
                description: Some("Test skill".to_string()),
                tags: None,
                providers: None,
                execution: Some(ExecutionFrontmatter {
                    preset: Some("default".to_string()),
                }),
                capabilities: None,
                user_invocable: true,
                agent_invocable: true,
            },
            body: "Body.".to_string(),
            supporting_files: IndexMap::new(),
        });

        let files = compile_one_with_presets(spec, None, &presets_with_model_and_effort());
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");

        let expected = concat!(
            "---\n",
            "description: Test skill\n",
            "model: opus\n",
            "effort: high\n",
            "---\n",
            "\n",
            "Body.",
        );
        assert_eq!(content, expected);
    }

    #[test]
    fn test_adapt_agent_with_prefix() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_string()),
            ..AdapterConfig::default()
        };
        let spec = agent("test-agent", None);
        let files = compile_one(spec, Some(&cfg));
        assert_eq!(files[0].path.to_str(), Some("agents/tw-test-agent.md"));

        let content = String::from_utf8(files[0].content.clone()).expect("expected value");
        assert!(
            content.contains("name: tw-test-agent"),
            "frontmatter should contain prefixed name, got: {content}"
        );
    }

    #[test]
    fn test_adapt_rule_with_prefix() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_string()),
            ..AdapterConfig::default()
        };
        let spec = Spec::Rule(RuleSpec {
            path: "test.md".into(),
            frontmatter: RuleFrontmatter {
                id: "test-rule".to_string(),
                description: Some("A test rule".to_string()),
                tags: None,
                providers: None,
                paths: None,
            },
            body: "Rule body.".to_string(),
        });

        let files = compile_one(spec, Some(&cfg));
        assert_eq!(files[0].path.to_str(), Some("rules/tw-test-rule.md"));
    }

    #[test]
    fn test_adapt_agent_content_prefix_does_not_affect_frontmatter() {
        let cfg = AdapterConfig {
            content_prefix: Some("tw:".to_string()),
            ..AdapterConfig::default()
        };
        let spec = agent("test-agent", None);
        let files = compile_one(spec, Some(&cfg));
        // File path should be unprefixed (no file prefix set)
        assert_eq!(files[0].path.to_str(), Some("agents/test-agent.md"));
        // Frontmatter name should be unprefixed (controlled by `prefix`, not `content_prefix`)
        let content = String::from_utf8(files[0].content.clone()).expect("expected value");
        assert!(
            content.contains("name: test-agent"),
            "frontmatter name should be bare (no content_prefix), got: {content}"
        );
    }

    #[test]
    fn test_model_facing_name_uses_content_prefix() {
        let cfg = AdapterConfig {
            content_prefix: Some("tw:".to_string()),
            ..AdapterConfig::default()
        };
        let spec = Spec::Agent(AgentSpec {
            path: "test.md".into(),
            frontmatter: AgentFrontmatter {
                id: "test-agent".to_string(),
                description: "Test agent".to_string(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        });

        assert_eq!(
            ClaudeAdapter.body_spec_name(&spec, Some(&cfg)),
            "tw:test-agent"
        );
    }

    #[test]
    fn test_body_tool_name_question_maps_to_ask_user_question() {
        assert_eq!(
            ClaudeAdapter.body_tool_name(&ToolFrontmatter::Question),
            "AskUserQuestion"
        );
    }

    #[test]
    fn test_body_tool_name_tasks_maps_to_task_create() {
        assert_eq!(
            ClaudeAdapter.body_tool_name(&ToolFrontmatter::Tasks),
            "TaskCreate"
        );
    }

    #[test]
    fn test_body_tool_name_subagent_maps_to_agent() {
        assert_eq!(
            ClaudeAdapter.body_tool_name(&ToolFrontmatter::Subagent),
            "Agent"
        );
    }

    #[test]
    fn test_body_tool_name_skill_maps_to_skill() {
        assert_eq!(
            ClaudeAdapter.body_tool_name(&ToolFrontmatter::Skill),
            "Skill"
        );
    }

    #[test]
    fn test_matcher_subagent_names_full_mapping() {
        let names: Vec<(SubagentType, Vec<&str>)> = SubagentType::VARIANTS
            .iter()
            .map(|&subagent| (subagent, ClaudeAdapter.matcher_subagent_names(subagent)))
            .collect();
        assert_eq!(
            names,
            [
                (SubagentType::General, vec!["general-purpose"]),
                (SubagentType::Explore, vec!["Explore"]),
                (SubagentType::Plan, vec!["Plan"]),
            ]
        );
    }

    #[test]
    fn test_adapt_tool_subagent_maps_to_agent_and_send_message() {
        let tools = adapt_tool(&ToolFrontmatter::Subagent);
        let yaml = serde_yml::to_string(&tools).expect("expected value");
        assert_eq!(yaml, "- Agent\n- SendMessage\n");
    }

    #[test]
    fn test_adapt_tool_skill_maps_to_skill() {
        let tools = adapt_tool(&ToolFrontmatter::Skill);
        let yaml = serde_yml::to_string(&tools).expect("expected value");
        assert_eq!(yaml, "- Skill\n");
    }

    #[test]
    fn test_adapt_tool_tasks_maps_to_task_tracking_tools() {
        let tools = adapt_tool(&ToolFrontmatter::Tasks);
        let yaml = serde_yml::to_string(&tools).expect("expected value");
        assert_eq!(yaml, "- TaskCreate\n- TaskGet\n- TaskList\n- TaskUpdate\n");
    }

    // -- Hook synthesis tests --

    fn make_hook_spec(id: &str, event: HookEvent, matcher: Option<&str>) -> HookSpec {
        HookSpec {
            path: std::path::PathBuf::from("/tmp/hooks.toml"),
            frontmatter: crate::spec::HookFrontmatter {
                id: id.to_string(),
                events: vec![event],
                script: format!("scripts/{id}.sh").into(),
                matcher: matcher.map(str::to_string),
                mcp: None,
                timeout: None,
                fail_closed: false,
                description: None,
                tags: None,
                providers: None,
                args: None,
            },
            body: String::new(),
            supporting_files: IndexMap::new(),
        }
    }

    #[test]
    fn test_claude_event_name_full_mapping() {
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::PreToolUse),
            "PreToolUse"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::PostToolUse),
            "PostToolUse"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::PostToolUseFailure),
            "PostToolUseFailure"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::SessionStart),
            "SessionStart"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::SessionEnd),
            "SessionEnd"
        );
        assert_eq!(ClaudeAdapter::event_name(HookEvent::Stop), "Stop");
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::PreCompact),
            "PreCompact"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::SubagentStart),
            "SubagentStart"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::SubagentStop),
            "SubagentStop"
        );
        assert_eq!(
            ClaudeAdapter::event_name(HookEvent::UserPromptSubmit),
            "UserPromptSubmit"
        );
    }

    #[test]
    fn test_synthesize_hooks_empty_returns_default() {
        let result = synthesize_hooks(&[], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        assert!(result.entries.is_empty());
        assert!(result.files.is_empty());
    }

    #[test]
    fn test_synthesize_hooks_preserves_nested_script_path_in_command() {
        // Regression: `build_emitted_hook_entries` previously stripped the
        // script path to its basename via `file_name()`, breaking any
        // non-flat layout (e.g., `scripts/git/pre-commit.sh` would emit a
        // command pointing to `${CLAUDE_PLUGIN_ROOT}/hooks/scripts/pre-commit.sh`
        // — a path that does not exist, since the file was correctly emitted
        // to `hooks/scripts/git/pre-commit.sh`).
        let mut spec = make_hook_spec("audit", HookEvent::PreToolUse, Some("Bash"));
        spec.frontmatter.script = std::path::PathBuf::from("scripts/git/pre-commit.sh");
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        assert_eq!(
            result.entries[0].command,
            "${CLAUDE_PLUGIN_ROOT}/hooks/scripts/_wrappers/pre_tool_use.sh ${CLAUDE_PLUGIN_ROOT}/hooks/scripts/git/pre-commit.sh audit"
        );
    }

    #[test]
    fn test_synthesize_hooks_normalizes_leading_dot_slash_in_script_path() {
        // Regression: `Path::strip_prefix("scripts")` returns Err for
        // `./scripts/init.sh` (the leading CurDir component breaks prefix
        // matching), so the previous fix using `strip_prefix` would emit a
        // command like `${ANCHOR}/hooks/scripts/./scripts/init.sh`.
        // The component-based normalization handles both forms.
        let mut spec = make_hook_spec("init", HookEvent::SessionStart, None);
        spec.frontmatter.script = std::path::PathBuf::from("./scripts/init.sh");
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        assert_eq!(
            result.entries[0].command,
            "${CLAUDE_PLUGIN_ROOT}/hooks/scripts/_wrappers/session_start.sh ${CLAUDE_PLUGIN_ROOT}/hooks/scripts/init.sh init"
        );
    }

    #[test]
    fn test_synthesize_hooks_does_not_serialize_description() {
        // `HookFrontmatter::description` is documented as informational;
        // neither provider's host runtime consumes it. Lock that contract:
        // a description on the spec must not appear in the emitted JSON.
        let mut spec = make_hook_spec("init", HookEvent::UserPromptSubmit, None);
        spec.frontmatter.description = Some("informational note".to_string());
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        let file = result
            .files
            .iter()
            .find(|f| f.path.to_str() == Some("hooks/hooks.json"))
            .expect("hooks.json should be present");
        let content = String::from_utf8(file.content.clone()).expect("expected utf-8");
        assert!(
            !content.contains("description") && !content.contains("informational note"),
            "description must not be serialized into Claude hooks.json, got: {content}"
        );
    }

    #[test]
    fn test_synthesize_hooks_path_mode_emits_bundled_file() {
        let spec = make_hook_spec("init", HookEvent::UserPromptSubmit, None);
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        assert_eq!(result.entries.len(), 1);
        let file = result
            .files
            .iter()
            .find(|f| f.path.to_str() == Some("hooks/hooks.json"))
            .expect("hooks.json should be present");
        let content = String::from_utf8(file.content.clone()).expect("expected utf-8");
        assert!(
            content.contains("\"UserPromptSubmit\""),
            "expected PascalCase event name, got: {content}"
        );
        assert!(
            content.contains("\"_agentspec_id\": \"init\""),
            "expected _agentspec_id sentinel, got: {content}"
        );
        assert!(
            content.contains("${CLAUDE_PLUGIN_ROOT}/hooks/scripts/init.sh"),
            "expected CLAUDE_PLUGIN_ROOT-anchored command, got: {content}"
        );
    }

    #[test]
    fn test_synthesize_hooks_groups_by_event_and_matcher() {
        // Two hooks share (UserPromptSubmit, None) → land in one matcher group
        // with both entries; insertion order preserved.
        let a = make_hook_spec("a", HookEvent::UserPromptSubmit, None);
        let b = make_hook_spec("b", HookEvent::UserPromptSubmit, None);
        let result = synthesize_hooks(&[&a, &b], &McpServers::new(), HookEmitMode::Bundled)
            .expect("expected value");
        let json_file = result
            .files
            .iter()
            .find(|f| f.path.to_str() == Some("hooks/hooks.json"))
            .expect("hooks.json should be present");
        let content = String::from_utf8(json_file.content.clone()).expect("utf-8");
        // Find the position of each agentspec_id sentinel and check ordering.
        let a_pos = content.find("\"a\"").expect("a id");
        let b_pos = content.find("\"b\"").expect("b id");
        assert!(a_pos < b_pos, "expected insertion order preserved");
        // Both entries should land in a single matcher group (one inner array).
        // The inner-array key is `"hooks": [` (top-level uses `"hooks": {`).
        let inner = content.matches("\"hooks\": [").count();
        assert_eq!(
            inner, 1,
            "expected exactly one matcher-group hooks array, got {inner}: {content}"
        );
    }

    #[test]
    fn test_synthesize_hooks_merged_user_mode_emits_scripts_only() {
        // In Phase 2's Merged modes, agentspec emits hook scripts but not the
        // host config file (hooks.json) — that's owned by `ClaudeHooksPatch`,
        // which surgically merges entries into `<config>/settings.json`.
        // `entries` is still populated so the patcher can consume them.
        let spec = make_hook_spec("init", HookEvent::SessionStart, None);
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::MergedUser)
            .expect("expected ok");
        assert_eq!(result.entries.len(), 1);
        assert!(
            !result
                .files
                .iter()
                .any(|f| f.path.to_str() == Some("hooks/hooks.json")),
            "Merged mode must NOT emit hooks/hooks.json; the patcher owns the host config"
        );
    }

    #[test]
    fn test_synthesize_hooks_merged_user_anchor_includes_plugin_root_assignment() {
        // MergedUser: command anchors to $HOME (not ~/...) per the plan AND
        // sets `CLAUDE_PLUGIN_ROOT` inline so plugin-shaped scripts that
        // reference `$CLAUDE_PLUGIN_ROOT/rules` etc. resolve correctly when
        // the host runtime doesn't set that variable for non-plugin scope.
        // Phase 3 wraps the command with a per-event shim invocation:
        // `<shim> <user_script>`.
        let spec = make_hook_spec("init", HookEvent::SessionStart, None);
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::MergedUser)
            .expect("expected ok");
        assert_eq!(
            result.entries[0].command,
            "CLAUDE_PLUGIN_ROOT=$HOME/.claude $HOME/.claude/hooks/scripts/_wrappers/session_start.sh $HOME/.claude/hooks/scripts/init.sh init"
        );
    }

    #[test]
    fn test_synthesize_hooks_merged_project_anchor_includes_plugin_root_assignment() {
        // MergedProject: ${CLAUDE_PROJECT_DIR} anchor + inline CLAUDE_PLUGIN_ROOT.
        // Same Phase 3 shim wrapping as the MergedUser case above.
        let spec = make_hook_spec("init", HookEvent::SessionStart, None);
        let result = synthesize_hooks(&[&spec], &McpServers::new(), HookEmitMode::MergedProject)
            .expect("expected ok");
        assert_eq!(
            result.entries[0].command,
            "CLAUDE_PLUGIN_ROOT=${CLAUDE_PROJECT_DIR}/.claude ${CLAUDE_PROJECT_DIR}/.claude/hooks/scripts/_wrappers/session_start.sh ${CLAUDE_PROJECT_DIR}/.claude/hooks/scripts/init.sh init"
        );
    }

    #[test]
    fn test_model_facing_name_falls_back_to_prefix() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_string()),
            ..AdapterConfig::default()
        };
        let spec = Spec::Agent(AgentSpec {
            path: "test.md".into(),
            frontmatter: AgentFrontmatter {
                id: "test-agent".to_string(),
                description: "Test agent".to_string(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        });

        assert_eq!(
            ClaudeAdapter.body_spec_name(&spec, Some(&cfg)),
            "tw-test-agent"
        );
    }

    #[test]
    fn test_user_dest_dir_agents() {
        // `ClaudeAdapter::compile`'s `dest_root` helper is the only path
        // consumer; verify User-mode resolution via the public Adapter API.
        let presets = HashMap::new();
        let home = Path::new("/home/user");
        let cwd = Path::new("/work");
        let ctx = CompileCtx {
            mode: SyncDestinationMode::User,
            home,
            cwd,
            target_dir: None,
            presets: &presets,
            mcp_servers: &McpServers::new(),
            adapter_config: None,
            overwrite: false,
        };
        let output = ClaudeAdapter.compile(&[], &ctx).expect("compile");
        assert_eq!(output.dest_root, PathBuf::from("/home/user/.claude"));
    }

    #[test]
    fn test_build_plugin_manifest_file_emits_all_fields() {
        use crate::compile::{PluginAuthor, PluginManifest};

        let manifest = PluginManifest {
            name: "tw".to_string(),
            version: Some("0.1.0".to_string()),
            description: Some("Thoughts workflow plugin".to_string()),
            author: Some(PluginAuthor {
                name: "Jason".to_string(),
                email: Some("jason@example.com".to_string()),
            }),
            repository: Some("https://github.com/jasnross/tw".to_string()),
            license: Some("MIT".to_string()),
        };
        let file = build_plugin_manifest_file(&manifest).expect("manifest builds");
        assert_eq!(file.provider, Provider::Claude);
        assert_eq!(file.kind, FileKind::PluginManifest);
        assert_eq!(file.path.to_str(), Some(".claude-plugin/plugin.json"));

        let content = String::from_utf8(file.content.clone()).expect("utf-8");
        let parsed: serde_json::Value = serde_json::from_str(&content).expect("valid json");
        assert_eq!(parsed["name"], "tw");
        assert_eq!(parsed["version"], "0.1.0");
        assert_eq!(parsed["description"], "Thoughts workflow plugin");
        assert_eq!(parsed["author"]["name"], "Jason");
        assert_eq!(parsed["author"]["email"], "jason@example.com");
        assert_eq!(parsed["repository"], "https://github.com/jasnross/tw");
        assert_eq!(parsed["license"], "MIT");
    }

    #[test]
    fn test_build_plugin_manifest_file_name_only_omits_optional_fields() {
        use crate::compile::PluginManifest;

        let manifest = PluginManifest {
            name: "tw".to_string(),
            version: None,
            description: None,
            author: None,
            repository: None,
            license: None,
        };
        let file = build_plugin_manifest_file(&manifest).expect("manifest builds");
        let content = String::from_utf8(file.content.clone()).expect("utf-8");
        let parsed: serde_json::Value = serde_json::from_str(&content).expect("valid json");

        // Only `name` should appear; serde_with skips the None fields.
        let obj = parsed.as_object().expect("object");
        assert_eq!(obj.len(), 1, "expected single key (name), got: {content}");
        assert_eq!(obj["name"], "tw");
    }

    #[test]
    fn test_build_plugin_manifest_file_omits_author_email_when_none() {
        use crate::compile::{PluginAuthor, PluginManifest};

        let manifest = PluginManifest {
            name: "tw".to_string(),
            version: None,
            description: None,
            author: Some(PluginAuthor {
                name: "Jason".to_string(),
                email: None,
            }),
            repository: None,
            license: None,
        };
        let file = build_plugin_manifest_file(&manifest).expect("manifest builds");
        let content = String::from_utf8(file.content.clone()).expect("utf-8");
        let parsed: serde_json::Value = serde_json::from_str(&content).expect("valid json");
        assert_eq!(parsed["author"]["name"], "Jason");
        assert!(
            parsed["author"].get("email").is_none(),
            "email key should be absent, not null: {content}"
        );
    }

    #[test]
    fn test_compile_emits_plugin_manifest_in_plugin_mode_with_config() {
        use crate::compile::{PluginAuthor, PluginManifest};

        let presets = HashMap::new();
        let home = Path::new("/tmp/home");
        let cwd = Path::new("/tmp/cwd");
        let cfg = AdapterConfig {
            plugin_manifest: Some(PluginManifest {
                name: "tw".to_string(),
                version: Some("1.0.0".to_string()),
                description: None,
                author: Some(PluginAuthor {
                    name: "Author".to_string(),
                    email: Some("author@example.com".to_string()),
                }),
                repository: None,
                license: None,
            }),
            ..AdapterConfig::default()
        };
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Plugin,
            home,
            cwd,
            target_dir: Some(Path::new("/out")),
            presets: &presets,
            mcp_servers: &McpServers::new(),
            adapter_config: Some(&cfg),
            overwrite: false,
        };
        let output = ClaudeAdapter.compile(&[], &ctx).expect("compile");
        let manifest_file = output
            .files
            .iter()
            .find(|f| f.kind == FileKind::PluginManifest)
            .expect("plugin manifest emitted in plugin mode");
        assert_eq!(
            manifest_file.path.to_str(),
            Some(".claude-plugin/plugin.json")
        );
    }

    #[test]
    fn test_compile_does_not_emit_plugin_manifest_in_compile_mode() {
        // Compile mode (the internal `agentspec compile` default) must NOT
        // emit a plugin manifest even if AdapterConfig.plugin_manifest is set,
        // because `compile` produces canonical, provider-config-dir-agnostic
        // output.
        use crate::compile::PluginManifest;

        let presets = HashMap::new();
        let home = Path::new("/tmp/home");
        let cwd = Path::new("/tmp/cwd");
        let cfg = AdapterConfig {
            plugin_manifest: Some(PluginManifest {
                name: "tw".to_string(),
                version: None,
                description: None,
                author: None,
                repository: None,
                license: None,
            }),
            ..AdapterConfig::default()
        };
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Compile,
            home,
            cwd,
            target_dir: None,
            presets: &presets,
            mcp_servers: &McpServers::new(),
            adapter_config: Some(&cfg),
            overwrite: false,
        };
        let output = ClaudeAdapter.compile(&[], &ctx).expect("compile");
        assert!(
            output
                .files
                .iter()
                .all(|f| f.kind != FileKind::PluginManifest),
            "Compile mode must not emit plugin manifest"
        );
    }

    #[test]
    fn test_entry_to_claude_json_includes_sentinel() {
        let e = EmittedHookEntry {
            event: HookEvent::SessionStart,
            matcher: None,
            command: "/path/to/script.sh".to_string(),
            timeout: None,
            fail_closed: false,
            carried: Vec::new(),
            mcp: None,
            agentspec_id: "init".to_string(),
        };
        let v = ClaudeAdapter::entry_to_json(&e);
        assert_eq!(v["type"], "command");
        assert_eq!(v["command"], "/path/to/script.sh");
        assert_eq!(v["_agentspec_id"], "init");
        assert!(
            v.get("matcher").is_none(),
            "claude entry: matcher is on the wrapper, not the entry"
        );
    }

    /// Through `compile`, because the entry's `fail_closed` is what Claude's
    /// `carriable` table decides.
    #[test]
    fn test_fail_closed_spec_reaches_hooks_json() {
        for event in [
            HookEvent::PreToolUse,
            HookEvent::UserPromptSubmit,
            HookEvent::PreCompact,
        ] {
            let mut spec = make_hook_spec("guard", event, None);
            spec.frontmatter.fail_closed = true;

            let files = compile_one(Spec::Hook(spec), None);
            let hooks_json = files
                .iter()
                .find(|f| f.path == Path::new("hooks/hooks.json"))
                .expect("hooks.json emitted");
            let json: serde_json::Value =
                serde_json::from_slice(&hooks_json.content).expect("valid JSON");
            let entry = &json["hooks"][ClaudeAdapter::event_name(event)][0]["hooks"][0];
            assert_eq!(entry["onFailure"], "block", "{event:?}: {json}");
        }
    }

    #[test]
    fn test_entry_to_claude_json_renders_fail_closed_as_on_failure() {
        let mut e = EmittedHookEntry {
            event: HookEvent::PreToolUse,
            matcher: None,
            command: "/path/to/script.sh".to_string(),
            timeout: None,
            fail_closed: true,
            carried: Vec::new(),
            mcp: None,
            agentspec_id: "guard".to_string(),
        };
        assert_eq!(ClaudeAdapter::entry_to_json(&e)["onFailure"], "block");

        e.fail_closed = false;
        assert!(
            ClaudeAdapter::entry_to_json(&e).get("onFailure").is_none(),
            "an entry that does not fail closed leaves the key to Claude's default"
        );
    }

    #[test]
    fn test_adapt_rule_without_paths() {
        let spec = Spec::Rule(RuleSpec {
            path: "test.md".into(),
            frontmatter: RuleFrontmatter {
                id: "my-rule".to_string(),
                description: None,
                tags: None,
                providers: None,
                paths: None,
            },
            body: "Rule body.".to_string(),
        });

        let files = compile_one(spec, None);
        assert_eq!(files.len(), 1);
        let content = String::from_utf8(files[0].content.clone()).expect("utf8");
        assert!(
            !content.starts_with("---"),
            "rule without paths should have no frontmatter, got: {content}"
        );
        assert!(content.contains("Rule body."), "body should be present");
    }

    #[test]
    fn test_adapt_rule_with_paths() {
        let spec = Spec::Rule(RuleSpec {
            path: "test.md".into(),
            frontmatter: RuleFrontmatter {
                id: "react-rule".to_string(),
                description: None,
                tags: None,
                providers: None,
                paths: Some(vec![
                    "src/components/**/*.tsx".to_string(),
                    "src/hooks/**/*.ts".to_string(),
                ]),
            },
            body: "Rule body.".to_string(),
        });

        let files = compile_one(spec, None);
        assert_eq!(files.len(), 1);
        let content = String::from_utf8(files[0].content.clone()).expect("utf8");
        assert!(
            content.starts_with("---\n"),
            "rule with paths should start with frontmatter delimiter, got: {content}"
        );
        assert!(
            content.contains("paths:"),
            "frontmatter should contain paths key, got: {content}"
        );
        assert!(
            content.contains("src/components/**/*.tsx"),
            "frontmatter should contain first path, got: {content}"
        );
        assert!(
            content.contains("src/hooks/**/*.ts"),
            "frontmatter should contain second path, got: {content}"
        );
        assert!(
            content.contains("Rule body."),
            "body should follow frontmatter, got: {content}"
        );
    }

    #[test]
    fn test_adapt_rule_with_paths_and_prefix() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_string()),
            ..AdapterConfig::default()
        };
        let spec = Spec::Rule(RuleSpec {
            path: "test.md".into(),
            frontmatter: RuleFrontmatter {
                id: "react-rule".to_string(),
                description: None,
                tags: None,
                providers: None,
                paths: Some(vec!["src/**/*.tsx".to_string()]),
            },
            body: "Rule body.".to_string(),
        });

        let files = compile_one(spec, Some(&cfg));
        assert_eq!(
            files[0].path.to_str(),
            Some("rules/tw-react-rule.md"),
            "prefix should be applied to file path"
        );
        let content = String::from_utf8(files[0].content.clone()).expect("utf8");
        assert!(
            content.contains("src/**/*.tsx"),
            "path glob should appear in frontmatter, got: {content}"
        );
    }

    #[test]
    fn test_preview_hook_entries_bundled_shape_with_quoted_args() {
        let mut spec = make_hook_spec("audit-bash", HookEvent::PreToolUse, None);
        spec.frontmatter.script = "scripts/audit.sh".into();
        spec.frontmatter.args = Some(vec!["--strict".to_string(), "two words".to_string()]);
        let entries = ClaudeAdapter
            .preview_hook_entries(&spec, &McpServers::new())
            .expect("entries");
        let commands: Vec<&str> = entries.iter().map(|e| e.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "${CLAUDE_PLUGIN_ROOT}/hooks/scripts/_wrappers/pre_tool_use.sh ${CLAUDE_PLUGIN_ROOT}/hooks/scripts/audit.sh audit-bash '--strict' 'two words'"
            ]
        );
    }

    #[test]
    fn test_matcher_fires_compares_plain_names_exactly_and_searches_with_a_pattern() {
        for (matcher, tool_name, expected) in [
            ("Edit|Write", "Write", Some(true)),
            ("Edit, Write", "Write", Some(true)),
            ("Edit|Write", "NotebookEdit", Some(false)),
            ("mcp__my-server__a", "mcp__my-server__a", Some(true)),
            ("mcp__my-server__a", "mcp__my-server__ab", Some(false)),
            ("mcp__quip__.*", "mcp__quip__search", Some(true)),
            ("mcp__quip__.*", "mcp__jira__search", Some(false)),
            ("Bash|mcp__quip__.*", "BashOutput", Some(true)),
            ("", "Bash", Some(true)),
            ("*", "Bash", Some(true)),
            ("(", "Bash", None),
        ] {
            assert_eq!(
                ClaudeAdapter.matcher_fires(matcher, tool_name),
                expected,
                "{matcher} on {tool_name}"
            );
        }
    }
}

#[cfg(test)]
mod mcp_declaration_tests {
    use super::*;
    use crate::mcp::McpServers;

    #[test]
    fn test_mcp_claude_overrides_must_be_mcp_names() {
        let declarations = Declarations {
            mcp: McpServers::from([(
                "quip".to_owned(),
                McpServer {
                    claude: Some(ClaudeMcpServer {
                        server: Some("a.b".to_owned()),
                        plugin: Some("work tools".to_owned()),
                        tool_names: None,
                    }),
                    ..McpServer::default()
                },
            )]),
            ..Declarations::default()
        };
        assert_eq!(
            ClaudeAdapter.validate_declarations(&declarations),
            [
                "[mcp.quip.claude] `server` must match [A-Za-z0-9_-]+ (got \"a.b\")",
                "[mcp.quip.claude] `plugin` must match [A-Za-z0-9_-]+ (got \"work tools\")",
            ]
        );
    }

    /// Only overrides: a bad logical name is the neutral check's to report.
    #[test]
    fn test_mcp_claude_ignores_logical_name_failing_the_neutral_rule() {
        let declarations = Declarations {
            mcp: McpServers::from([("a.b".to_owned(), McpServer::default())]),
            ..Declarations::default()
        };
        assert!(
            ClaudeAdapter
                .validate_declarations(&declarations)
                .is_empty()
        );
    }

    fn claude_server(server: Option<&str>, plugin: Option<&str>) -> McpServer {
        McpServer {
            claude: Some(ClaudeMcpServer {
                server: server.map(str::to_owned),
                plugin: plugin.map(str::to_owned),
                tool_names: None,
            }),
            ..McpServer::default()
        }
    }

    fn messages(servers: &[(&str, McpServer)]) -> Vec<String> {
        ClaudeAdapter.validate_declarations(&Declarations {
            mcp: servers
                .iter()
                .map(|(n, s)| ((*n).to_owned(), s.clone()))
                .collect(),
            ..Declarations::default()
        })
    }

    #[test]
    fn test_mcp_claude_rejects_alias_of_another_server() {
        let errors = messages(&[
            ("a", claude_server(Some("x"), None)),
            ("x", McpServer::default()),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("[mcp.a] and [mcp.x]"), "{}", errors[0]);
        assert!(errors[0].contains("`mcp__x`"), "{}", errors[0]);
    }

    /// `_` joins a plugin to its server, so `p_q` + `s` and `p` + `q_s` meet,
    /// and so does a plain server named like a plugin prefix.
    #[test]
    fn test_mcp_claude_rejects_prefixes_meeting_across_underscores() {
        let errors = messages(&[
            ("q_s", claude_server(None, Some("p"))),
            ("s", claude_server(None, Some("p_q"))),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("`mcp__plugin_p_q_s`"), "{}", errors[0]);

        let errors = messages(&[
            ("plugin_p_s", McpServer::default()),
            ("s", claude_server(None, Some("p"))),
        ]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("`mcp__plugin_p_s`"), "{}", errors[0]);
    }

    #[test]
    fn test_mcp_claude_rejects_ambiguous_underscores_in_names() {
        assert_eq!(
            messages(&[("a__b", McpServer::default())]),
            [
                "[mcp.a__b] gives the Claude name `a__b`, which must not contain `__` or start or \
              end with `_`: Claude joins the parts of an MCP tool id with `__`, so the id would \
              be ambiguous"
            ]
        );
        let errors = messages(&[
            ("x", claude_server(Some("x_"), None)),
            ("y", claude_server(None, Some("_p"))),
        ]);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors[0].starts_with("[mcp.x.claude] `server` gives"),
            "{}",
            errors[0]
        );
        assert!(
            errors[1].starts_with("[mcp.y.claude] `plugin` gives"),
            "{}",
            errors[1]
        );
    }

    #[test]
    fn test_mcp_claude_accepts_distinct_names() {
        assert_eq!(
            messages(&[
                ("atlassian", claude_server(None, Some("work-tools"))),
                ("fx_extra", McpServer::default()),
                ("quip", McpServer::default()),
            ]),
            Vec::<String>::new()
        );
    }
}

#[cfg(test)]
mod mcp_grant_tests {
    use std::collections::{BTreeMap, HashMap};

    use indexmap::IndexMap;
    use serde::Deserialize;

    use super::*;
    use crate::mcp::McpToolName;
    use crate::spec::{AgentFrontmatter, CapabilitiesFrontmatter, SkillFrontmatter};

    fn servers() -> McpServers {
        McpServers::from([
            ("quip".to_owned(), McpServer::default()),
            (
                "atlassian".to_owned(),
                McpServer {
                    claude: Some(ClaudeMcpServer {
                        server: None,
                        plugin: Some("work-tools".to_owned()),
                        tool_names: None,
                    }),
                    ..McpServer::default()
                },
            ),
            (
                "renamed".to_owned(),
                McpServer {
                    claude: Some(ClaudeMcpServer {
                        server: Some("other".to_owned()),
                        plugin: None,
                        tool_names: None,
                    }),
                    ..McpServer::default()
                },
            ),
        ])
    }

    fn grants(entries: &[(&str, McpTools)]) -> BTreeMap<String, McpGrant> {
        entries
            .iter()
            .map(|(s, t)| ((*s).to_owned(), McpGrant { tools: t.clone() }))
            .collect()
    }

    fn named(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|t| (*t).to_owned()).collect())
    }

    fn capabilities(
        tools: Option<Vec<ToolFrontmatter>>,
        mcp: &[(&str, McpTools)],
    ) -> CapabilitiesFrontmatter {
        CapabilitiesFrontmatter {
            tools,
            mcp: Some(grants(mcp)),
        }
    }

    fn agent(capabilities: CapabilitiesFrontmatter) -> Spec {
        Spec::Agent(AgentSpec {
            path: PathBuf::from("a.md"),
            frontmatter: AgentFrontmatter {
                id: "a".to_owned(),
                description: "d".to_owned(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: Some(capabilities),
            },
            body: "Body.".to_owned(),
        })
    }

    fn skill(capabilities: CapabilitiesFrontmatter) -> Spec {
        Spec::Skill(SkillSpec {
            path: PathBuf::from("s"),
            frontmatter: SkillFrontmatter {
                id: "s".to_owned(),
                description: Some("d".to_owned()),
                tags: None,
                providers: None,
                user_invocable: true,
                agent_invocable: true,
                execution: None,
                capabilities: Some(capabilities),
            },
            body: "Body.".to_owned(),
            supporting_files: IndexMap::new(),
        })
    }

    /// Compile one spec and return the tool list its file carries, as strings,
    /// with the file's deliveries.
    fn compile(spec: Spec) -> (Vec<String>, Vec<SettingKey>) {
        compile_with(spec, &servers())
    }

    /// As [`compile`], against `servers` rather than the shared fixture.
    fn compile_with(spec: Spec, servers: &McpServers) -> (Vec<String>, Vec<SettingKey>) {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct Frontmatter {
            tools: Option<Vec<String>>,
            allowed_tools: Option<Vec<String>>,
        }

        let presets = HashMap::new();
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Compile,
            home: Path::new("/tmp/home"),
            cwd: Path::new("/tmp/cwd"),
            target_dir: None,
            presets: &presets,
            mcp_servers: servers,
            adapter_config: None,
            overwrite: false,
        };
        let output = ClaudeAdapter.compile(&[spec], &ctx).expect("compile");
        let content = String::from_utf8(output.files[0].content.clone()).expect("utf8");
        let yaml = content
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("---\n"))
            .map(|(yaml, _)| yaml)
            .expect("frontmatter");
        let fm: Frontmatter = serde_yml::from_str(yaml).expect("yaml");
        let settings = output
            .deliveries
            .iter()
            .map(|d| d.setting().clone())
            .collect();
        (fm.tools.or(fm.allowed_tools).unwrap_or_default(), settings)
    }

    fn strings(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn test_mcp_agent_user_server_named_and_all() {
        let (tools, _) = compile(agent(capabilities(
            Some(vec![]),
            &[("quip", named(&["search_documents"]))],
        )));
        assert_eq!(tools, strings(&["mcp__quip__search_documents"]));

        let (tools, _) = compile(agent(capabilities(
            Some(vec![]),
            &[("quip", McpTools::All)],
        )));
        assert_eq!(tools, strings(&["mcp__quip__*"]));
    }

    #[test]
    fn test_mcp_agent_plugin_server_named_and_all() {
        let (tools, _) = compile(agent(capabilities(
            Some(vec![]),
            &[("atlassian", named(&["get_issue"]))],
        )));
        assert_eq!(
            tools,
            strings(&["mcp__plugin_work-tools_atlassian__get_issue"])
        );

        let (tools, _) = compile(agent(capabilities(
            Some(vec![]),
            &[("atlassian", McpTools::All)],
        )));
        assert_eq!(tools, strings(&["mcp__plugin_work-tools_atlassian__*"]));
    }

    #[test]
    fn test_mcp_agent_claude_server_override() {
        let (tools, _) = compile(agent(capabilities(
            Some(vec![]),
            &[("renamed", named(&["t"]))],
        )));
        assert_eq!(tools, strings(&["mcp__other__t"]));
    }

    /// Both overrides at once: the plugin prefix wraps the overridden name.
    #[test]
    fn test_mcp_agent_claude_server_and_plugin_override() {
        let server = McpServer {
            claude: Some(ClaudeMcpServer {
                server: Some("srv".to_owned()),
                plugin: Some("plg".to_owned()),
                tool_names: None,
            }),
            ..McpServer::default()
        };
        assert_eq!(
            compose_mcp_tool(&server, "logical", "t"),
            "mcp__plugin_plg_srv__t"
        );
    }

    /// Built-ins keep their own sort and come first; MCP entries follow,
    /// sorted by composed id whatever order they were granted in.
    #[test]
    fn test_mcp_entries_follow_builtins_sorted_by_id() {
        let (tools, _) = compile(agent(capabilities(
            Some(vec![ToolFrontmatter::Read, ToolFrontmatter::Grep]),
            &[
                ("quip", named(&["search_documents", "get_document"])),
                ("atlassian", McpTools::All),
            ],
        )));
        assert_eq!(
            tools,
            strings(&[
                "Grep",
                "Read",
                "mcp__plugin_work-tools_atlassian__*",
                "mcp__quip__get_document",
                "mcp__quip__search_documents",
            ])
        );
    }

    /// The skill's built-ins keep authored order, then the MCP entries.
    #[test]
    fn test_mcp_skill_keeps_authored_builtin_order() {
        let (tools, _) = compile(skill(capabilities(
            Some(vec![ToolFrontmatter::Read, ToolFrontmatter::Grep]),
            &[("quip", McpTools::All)],
        )));
        assert_eq!(tools, strings(&["Read", "Grep", "mcp__quip__*"]));
    }

    #[test]
    fn test_mcp_skill_with_only_mcp_writes_allowed_tools() {
        let (tools, settings) = compile(skill(capabilities(None, &[("quip", named(&["a"]))])));
        assert_eq!(tools, strings(&["mcp__quip__a"]));
        assert!(
            settings.contains(&SettingKey::Mcp("quip".to_owned())),
            "{settings:?}"
        );
    }

    /// One `Mcp` delivery per server, however many tools it grants.
    #[test]
    fn test_mcp_carried_records_one_delivery_per_server() {
        let (_, settings) = compile(agent(capabilities(
            Some(vec![ToolFrontmatter::Read]),
            &[
                ("quip", named(&["a", "b", "c"])),
                ("atlassian", McpTools::All),
            ],
        )));
        let mcp: Vec<&SettingKey> = settings
            .iter()
            .filter(|s| matches!(s, SettingKey::Mcp(_)))
            .collect();
        assert_eq!(
            mcp,
            [
                &SettingKey::Mcp("atlassian".to_owned()),
                &SettingKey::Mcp("quip".to_owned()),
            ]
        );
    }

    fn mapped_server(plugin: Option<&str>) -> McpServer {
        McpServer {
            claude: Some(ClaudeMcpServer {
                server: Some("company_jira".to_owned()),
                plugin: plugin.map(str::to_owned),
                tool_names: Some(McpToolNames::from([(
                    "getJiraIssue".to_owned(),
                    McpToolName::Real("get_issue".to_owned()),
                )])),
            }),
            ..McpServer::default()
        }
    }

    /// A granted id and a body reference spell the mapped tool the same way.
    #[test]
    fn test_tool_names_compose_claude_grant_and_body() {
        let server = mapped_server(None);
        let servers = McpServers::from([("atlassian".to_owned(), server.clone())]);
        let (tools, _) = compile_with(
            agent(capabilities(
                Some(vec![]),
                &[("atlassian", named(&["getJiraIssue"]))],
            )),
            &servers,
        );
        assert_eq!(tools, strings(&["mcp__company_jira__get_issue"]));
        assert_eq!(
            ClaudeAdapter.body_mcp_tool_name(&server, "atlassian", "getJiraIssue"),
            "mcp__company_jira__get_issue"
        );
    }

    #[test]
    fn test_tool_names_compose_under_claude_plugin() {
        assert_eq!(
            ClaudeAdapter.body_mcp_tool_name(
                &mapped_server(Some("work")),
                "atlassian",
                "getJiraIssue"
            ),
            "mcp__plugin_work_company_jira__get_issue"
        );
    }

    /// Two logical tools sharing a real tool grant it once, and a body
    /// reference to either names it.
    #[test]
    fn test_tool_names_shared_real_name_grants_one_id() {
        let server = McpServer {
            claude: Some(ClaudeMcpServer {
                server: Some("company_jira".to_owned()),
                plugin: None,
                tool_names: Some(McpToolNames::from([
                    (
                        "getJiraIssue".to_owned(),
                        McpToolName::Real("get_jira_issue".to_owned()),
                    ),
                    (
                        "listJiraIssueComments".to_owned(),
                        McpToolName::Real("get_jira_issue".to_owned()),
                    ),
                ])),
            }),
            ..McpServer::default()
        };
        let servers = McpServers::from([("atlassian".to_owned(), server.clone())]);
        let (tools, _) = compile_with(
            agent(capabilities(
                Some(vec![]),
                &[(
                    "atlassian",
                    named(&["getJiraIssue", "listJiraIssueComments"]),
                )],
            )),
            &servers,
        );
        assert_eq!(tools, strings(&["mcp__company_jira__get_jira_issue"]));
        for logical in ["getJiraIssue", "listJiraIssueComments"] {
            assert_eq!(
                ClaudeAdapter.body_mcp_tool_name(&server, "atlassian", logical),
                "mcp__company_jira__get_jira_issue"
            );
        }
    }

    /// A tool set to `false` writes no id. A grant whose every tool is `false`
    /// writes no entry for its server, so it records no `Mcp` delivery.
    #[test]
    fn test_tool_names_false_tool_writes_no_id() {
        let servers = McpServers::from([(
            "atlassian".to_owned(),
            McpServer {
                claude: Some(ClaudeMcpServer {
                    tool_names: Some(McpToolNames::from([
                        (
                            "getJiraIssue".to_owned(),
                            McpToolName::Real("getJiraIssue".to_owned()),
                        ),
                        (
                            "getAccessibleAtlassianResources".to_owned(),
                            McpToolName::Absent,
                        ),
                    ])),
                    ..ClaudeMcpServer::default()
                }),
                ..McpServer::default()
            },
        )]);
        let mcp = SettingKey::Mcp("atlassian".to_owned());

        let (tools, settings) = compile_with(
            agent(capabilities(
                Some(vec![]),
                &[(
                    "atlassian",
                    named(&["getJiraIssue", "getAccessibleAtlassianResources"]),
                )],
            )),
            &servers,
        );
        assert_eq!(tools, strings(&["mcp__atlassian__getJiraIssue"]));
        assert!(settings.contains(&mcp), "{settings:?}");

        let (tools, settings) = compile_with(
            agent(capabilities(
                Some(vec![]),
                &[("atlassian", named(&["getAccessibleAtlassianResources"]))],
            )),
            &servers,
        );
        assert_eq!(tools, Vec::<String>::new());
        assert!(!settings.contains(&mcp), "{settings:?}");
    }

    #[test]
    fn test_tool_names_accessor_reads_claude_block() {
        let server = mapped_server(None);
        assert_eq!(
            ClaudeAdapter.mcp_tool_names(&server),
            server.claude.as_ref().and_then(|c| c.tool_names.as_ref())
        );
        assert!(ClaudeAdapter.mcp_tool_names(&server).is_some());

        let opencode_only = McpServer {
            opencode: Some(crate::mcp::OpenCodeMcpServer {
                server: None,
                tool_names: Some(McpToolNames::new()),
            }),
            ..McpServer::default()
        };
        assert_eq!(ClaudeAdapter.mcp_tool_names(&opencode_only), None);
    }
}

#[cfg(test)]
mod mcp_hook_tests {
    use serde_json::json;

    use super::*;
    use crate::mcp::{CursorMcpServer, McpToolName};

    fn server(
        name: Option<&str>,
        plugin: Option<&str>,
        entries: Option<&[(&str, Option<&str>)]>,
    ) -> McpServer {
        let tool_names = entries.map(|entries| {
            entries
                .iter()
                .map(|(name, real)| {
                    let real = real.map_or(McpToolName::Absent, |real| {
                        McpToolName::Real(real.to_owned())
                    });
                    ((*name).to_owned(), real)
                })
                .collect()
        });
        McpServer {
            claude: Some(ClaudeMcpServer {
                server: name.map(str::to_owned),
                plugin: plugin.map(str::to_owned),
                tool_names,
            }),
            ..McpServer::default()
        }
    }

    fn listed(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    /// The matcher and the serialized candidates for `tools` of `server`.
    fn written(server: &McpServer, tools: &McpTools) -> (Option<String>, serde_json::Value) {
        let candidates = ClaudeAdapter.mcp_candidates(server, "quip", tools, None);
        (
            ClaudeAdapter.mcp_tool_matcher(server, "quip", tools),
            serde_json::to_value(candidates).expect("serialize"),
        )
    }

    #[test]
    fn test_listed_tools_match_by_their_real_names() {
        for (server, tools, matcher, prefix, covered) in [
            (
                McpServer::default(),
                listed(&["search", "create"]),
                "mcp__quip__create|mcp__quip__search",
                "mcp__quip__",
                json!({ "create": ["create"], "search": ["search"] }),
            ),
            (
                server(Some("other"), None, None),
                listed(&["create"]),
                "mcp__other__create",
                "mcp__other__",
                json!({ "create": ["create"] }),
            ),
            (
                server(None, Some("work-tools"), None),
                listed(&["create"]),
                "mcp__plugin_work-tools_quip__create",
                "mcp__plugin_work-tools_quip__",
                json!({ "create": ["create"] }),
            ),
            (
                server(
                    None,
                    None,
                    Some(&[("create", Some("save")), ("gone", None)]),
                ),
                listed(&["create", "gone"]),
                "mcp__quip__save",
                "mcp__quip__",
                json!({ "save": ["create"] }),
            ),
            (
                server(
                    None,
                    None,
                    Some(&[("create", Some("save")), ("edit", Some("save"))]),
                ),
                listed(&["create", "edit"]),
                "mcp__quip__save",
                "mcp__quip__",
                json!({ "save": ["create", "edit"] }),
            ),
            (
                server(None, None, Some(&[("create", Some("save"))])),
                listed(&["unmapped"]),
                "mcp__quip__unmapped",
                "mcp__quip__",
                json!({ "unmapped": ["unmapped"] }),
            ),
        ] {
            assert_eq!(
                written(&server, &tools),
                (
                    Some(matcher.to_owned()),
                    json!([{ "server": "quip", "prefix": prefix, "tools": covered }])
                )
            );
        }
    }

    #[test]
    fn test_a_whole_server_matches_every_tool_under_its_prefix() {
        let server = server(
            None,
            Some("work-tools"),
            Some(&[("create", Some("save")), ("gone", None)]),
        );
        assert_eq!(
            written(&server, &McpTools::All),
            (
                Some("mcp__plugin_work-tools_quip__.*".to_owned()),
                json!([{
                    "server": "quip",
                    "prefix": "mcp__plugin_work-tools_quip__",
                    "tools": { "save": ["create"] },
                    "all": true,
                }])
            )
        );
    }

    #[test]
    fn test_tools_that_are_all_false_match_nothing() {
        let server = server(None, None, Some(&[("gone", None)]));
        assert_eq!(written(&server, &listed(&["gone"])), (None, json!([])));
    }

    /// The prefix already says that the plugin's copy is meant.
    #[test]
    fn test_a_bundled_copy_adds_no_candidate() {
        let server = server(None, Some("work-tools"), None);
        let bundled = ClaudeAdapter.bundled_mcp_server(&server);
        assert!(bundled.is_some());
        let tools = listed(&["create"]);
        assert_eq!(
            ClaudeAdapter.mcp_candidates(&server, "quip", &tools, bundled),
            ClaudeAdapter.mcp_candidates(&server, "quip", &tools, None)
        );
    }

    #[test]
    fn test_only_a_plugin_makes_a_server_bundled() {
        let entries = [("create", Some("save"))];
        let bundled = server(None, Some("work-tools"), Some(&entries));
        assert_eq!(
            ClaudeAdapter
                .bundled_mcp_server(&bundled)
                .expect("the block names a plugin")
                .tool_names,
            tool_names(&bundled)
        );
        for unbundled in [
            McpServer::default(),
            server(Some("other"), None, Some(&entries)),
            McpServer {
                cursor: Some(CursorMcpServer::default()),
                ..McpServer::default()
            },
        ] {
            assert!(ClaudeAdapter.bundled_mcp_server(&unbundled).is_none());
        }
    }
}
