use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::adapters::{
    Adapter, CompileCtx, Degradation, Delivery, SyncDestinationMode, is_provider_mcp_name,
};
use crate::declarations::Declarations;
use crate::hooks_canonical::answer_route::{AnswerRoute, ContextForm, DenyForm};
use crate::hooks_canonical::mcp_selection::McpSelection;
use crate::mcp::{McpServers, resolve_named_tools};
use crate::plan::{FileKind, ForwardPatch};
use crate::presets::ProviderPresetsMap;
use crate::provider::Provider;
use crate::setting::{SettingKey, SettingKind};
use crate::spec::{HookEvent, McpGrant, McpTools, Spec, SubagentType, ToolFrontmatter};
use crate::specs::ValidatedSpecs;
use crate::templating::{SpecAdmission, TemplateContext, Templating, resolve_fragments};

/// Per-provider configuration passed to adapters at compile time.
///
/// Adapters use this to apply prefix/strip transforms to output paths and
/// frontmatter fields, and `sync_mode` says how the project ships to the
/// provider. When `None` is passed, adapters produce canonical (unprefixed,
/// unstripped) output.
#[derive(Clone, Debug, Default)]
pub struct AdapterConfig {
    /// Namespace prefix for file paths and frontmatter names.
    pub prefix: Option<String>,
    /// Literal prefix for content/model-facing names (e.g., `"tw:"` → `"tw:{id}"`).
    /// When `None`, `content_prefix()` falls back to `"{prefix}-"`.
    pub content_prefix: Option<String>,
    /// Plugin manifest fields supplied by the binary's `SyncTargetConfig`.
    ///
    /// `Some(_)` whenever `plugin-name` is set, whatever the mode. The Claude
    /// adapter emits `.claude-plugin/plugin.json` from this struct when
    /// `ctx.mode == SyncDestinationMode::Plugin` and this is `Some`; Cursor's
    /// `.cursor-plugin/plugin.json` is conditional on the same predicate, with
    /// absence meaning "no manifest file emitted".
    pub plugin_manifest: Option<PluginManifest>,
    /// How the project ships to this provider: the mode of its
    /// `[sync.<provider>]` section, or the one given on the command line.
    /// `None` when neither configures the provider.
    ///
    /// Read this, and not `CompileCtx.mode`, for a claim about how the provider
    /// treats what the project ships.
    pub sync_mode: Option<SyncDestinationMode>,
}

/// Plugin manifest fields shared across providers.
///
/// `name` is required (validated at config-resolve time when `mode = "plugin"`);
/// the other fields (`version`, `description`, `author`, `repository`,
/// `license`) are passthrough text the adapter serializes into the
/// provider-appropriate `plugin.json` shape.
#[derive(Clone, Debug)]
pub struct PluginManifest {
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub repository: Option<String>,
    pub license: Option<String>,
}

/// Author sub-record for plugin manifests.
///
/// Both Claude and Cursor accept an object shape (`{ name, email? }`).
#[derive(Clone, Debug)]
pub struct PluginAuthor {
    pub name: String,
    pub email: Option<String>,
}

/// How a provider's hook entries should reach disk.
///
/// `Bundled` means agentspec writes a self-contained `hooks.json` (Path mode
/// or `compile`-only). `MergedUser` and `MergedProject` mean entries are
/// merged into a host config file (`settings.json` for Claude, `hooks.json`
/// for Cursor) via a post-write patcher.
///
/// User vs. Project is split because the script command path-anchoring
/// differs: User mode emits `$HOME/.claude/hooks/scripts/<f>`, Project mode
/// emits `${CLAUDE_PROJECT_DIR}/.claude/hooks/scripts/<f>`. Per-mode anchoring
/// isn't derivable from a single Merged variant, so each mode gets its own
/// enum variant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookEmitMode {
    Bundled,
    MergedUser,
    MergedProject,
}

impl HookEmitMode {
    /// Whether this mode requires the post-write merge patcher.
    pub fn is_merged(self) -> bool {
        matches!(self, Self::MergedUser | Self::MergedProject)
    }
}

/// A single canonical hook entry, computed once per provider during compile.
///
/// Both the bundled-mode `synthesize_hooks` path (which writes a
/// self-contained `hooks.json`) and the merged-mode CST-aware merge layer
/// consume the same shape.
/// Provider-specific JSON wrapping (Claude grouping by matcher vs. Cursor's
/// per-entry matcher) is applied at JSON-emission time, not stored here.
#[derive(Clone, Debug)]
pub struct EmittedHookEntry {
    pub event: HookEvent,
    pub matcher: Option<String>,
    /// The settings of the hook that this entry's `matcher` carries. A delivery
    /// is recorded from each.
    pub carried: Vec<SettingKey>,
    /// The selection `command` passes the shim, for an entry written for a
    /// server of the hook's `mcp` table.
    pub mcp: Option<McpSelection>,
    pub command: String,
    pub timeout: Option<u32>,
    /// True only when the spec sets `fail_closed` and this provider's
    /// `carriable(FileKind::Hooks)` holds it. The provider's `entry_to_json`
    /// renders it, and a delivery is recorded from it, so adding the setting
    /// to a provider's table needs a rendering there too.
    pub fail_closed: bool,
    /// Stable identifier emitted as `_agentspec_id` in the JSON output —
    /// the sentinel the merged-mode merge layer uses to identify owned entries.
    pub agentspec_id: String,
}

/// What an adapter's `synthesize_hooks` step returns.
///
/// `entries` is always populated (so the merged-mode patcher can consume
/// them regardless of emit mode). `files` carries the full bundle for
/// `HookEmitMode::Bundled` — both `hooks/hooks.json` AND every file under
/// `hooks/scripts/`, since helpers (e.g., `_common.sh`) that an entry script
/// `source`s also need to land at the destination. Merged-mode emission goes
/// through the post-write patcher; `files` is empty in that mode.
#[derive(Debug, Default)]
pub struct HookSynthesis {
    pub entries: Vec<EmittedHookEntry>,
    pub files: Vec<GeneratedFile>,
}

impl AdapterConfig {
    /// Returns the file path prefix string (e.g., `"tw-"`), if a prefix is configured.
    /// Only used for filesystem paths — content references use `content_prefix()`.
    pub fn file_prefix(&self) -> Option<String> {
        self.prefix.as_ref().map(|p| format!("{p}-"))
    }

    /// Returns the content-reference prefix string, if any prefix is configured.
    ///
    /// When an explicit `content_prefix` is set (e.g., `"tw:"`), returns it directly.
    /// Otherwise falls back to `"{prefix}-"` (matching the file prefix format).
    /// Returns `None` when neither field is set.
    pub fn content_prefix(&self) -> Option<String> {
        self.content_prefix
            .clone()
            .or_else(|| self.prefix.as_ref().map(|p| format!("{p}-")))
    }
}

/// A single file produced by a provider adapter.
///
/// `kind` is set explicitly by each adapter's per-spec helpers — Agents for
/// `adapt_agent_spec`, Skills for `adapt_skill_spec`, Rules for
/// `adapt_rule_spec`, Hooks for the bundled `hooks/hooks.json` and every
/// supporting script, and Commands for `OpenCode`'s user-invocable skill
/// outputs. `sync_plan` partitions writes by `file.kind` directly rather
/// than re-deriving the kind from the leading path component.
#[derive(Clone, Debug)]
pub struct GeneratedFile {
    /// Provider that produced this file
    pub provider: Provider,
    /// Output kind (drives manifest-tracked write partitioning).
    pub kind: FileKind,
    /// Relative path from the provider root (e.g., "agents/foo.md", "skills/commit/SKILL.md")
    pub path: PathBuf,
    /// File content
    pub content: Vec<u8>,
    /// Optional file mode (e.g., 0o755 for executable scripts)
    pub mode: Option<u32>,
    /// The spec this file was produced from, or `None` for files no single
    /// spec owns — plugin manifests, hook scripts, hook shims, and the bundled
    /// `hooks/hooks.json`.
    ///
    /// Together with [`crate::adapters::AdapterOutput::deliveries`] this is
    /// how a provider's per-spec output is identified: a markdown spec names
    /// itself here, while a hook spec never does — no hook file names a single
    /// spec in any emit mode — and is identified by its registration delivery
    /// instead. A spec-owned file left `None` therefore reads as a spec the
    /// provider emitted nothing for.
    pub spec_id: Option<String>,
}

impl GeneratedFile {
    /// Create a text file with no special permissions.
    pub fn text(
        provider: Provider,
        kind: FileKind,
        path: impl AsRef<Path>,
        content: String,
    ) -> Self {
        Self {
            provider,
            kind,
            path: path.as_ref().to_path_buf(),
            content: content.into_bytes(),
            mode: None,
            spec_id: None,
        }
    }

    /// Create a binary file, optionally with a mode.
    pub fn binary(
        provider: Provider,
        kind: FileKind,
        path: impl AsRef<Path>,
        content: Vec<u8>,
        mode: Option<u32>,
    ) -> Self {
        Self {
            provider,
            kind,
            path: path.as_ref().to_path_buf(),
            content,
            mode,
            spec_id: None,
        }
    }

    /// Record the spec this file was produced from.
    #[must_use]
    pub fn with_spec_id(mut self, spec_id: &str) -> Self {
        self.spec_id = Some(spec_id.to_owned());
        self
    }
}

/// Per-provider compile-time context the binary supplies to the orchestrator.
///
/// Each `Adapter::compile` call needs to know its `mode`, optional `target_dir`,
/// and `--force`/`overwrite` flag in order to compute output paths and
/// construct post-write patches. These values originate in the binary's
/// `SyncTargetConfig`; this owned struct mirrors just the fields the library
/// needs, preserving the binary/library boundary established in `CLAUDE.md`'s
/// "Use config structs at module boundaries" guidance.
///
/// Providers absent from the orchestrator's target map default to
/// `SyncDestinationMode::Compile` with `target_dir: None` and
/// `overwrite: false` — appropriate for the `compile` command path which has
/// no sync destination.
#[derive(Clone, Debug)]
pub struct ProviderCompileTarget {
    pub mode: SyncDestinationMode,
    pub target_dir: Option<PathBuf>,
    pub overwrite: bool,
}

impl Default for ProviderCompileTarget {
    fn default() -> Self {
        Self {
            mode: SyncDestinationMode::Compile,
            target_dir: None,
            overwrite: false,
        }
    }
}

/// Result of compiling all specs for all target providers.
///
/// `files` carries every emitted file across all providers; `patches` carries
/// the per-provider forward-direction `ForwardPatch` instances that downstream
/// `sync_plan` drains; `dest_roots` records each provider's adapter-computed
/// sync destination root so `sync_plan` can anchor `ManifestTrackedWrite`
/// destinations without re-calling adapter path methods.
#[derive(Debug, Default)]
pub struct CompileResult {
    pub files: Vec<GeneratedFile>,
    pub patches: HashMap<Provider, Vec<Box<dyn ForwardPatch>>>,
    pub dest_roots: HashMap<Provider, PathBuf>,
}

impl CompileResult {
    /// Iterate over generated files for a specific provider.
    pub fn files_for(&self, provider: Provider) -> impl Iterator<Item = &GeneratedFile> {
        self.files.iter().filter(move |f| f.provider == provider)
    }

    /// Returns the adapter-computed sync destination root for `provider`, if
    /// the orchestrator recorded one (always populated after a successful
    /// `compile_specs` run).
    pub fn dest_root_for(&self, provider: Provider) -> Option<&Path> {
        self.dest_roots.get(&provider).map(PathBuf::as_path)
    }
}

/// An intent with no matching delivery: a value the author configured that
/// reached no file of the kind that could have carried it.
///
/// Derived by subtraction in [`derive_losses`], never pushed. The constructor
/// is private to this module, so no adapter can assert a loss — an adapter
/// records only what it carried, and what it dropped follows from the
/// arithmetic.
///
/// Field declaration order is the sort key. `(provider, setting, kind,
/// spec_id)` is unique per loss, so `spec_type` and `categorical` never decide
/// an ordering.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Loss {
    provider: Provider,
    setting: SettingKey,
    /// The file kind the setting failed to reach, and `None` for a `Body`
    /// loss.
    ///
    /// A non-`Body` intent is raised per kind the adapter actually emitted, or
    /// against `Hooks` for a hook's `fail_closed`, each tool and subagent type its
    /// `matcher` names, and each server of its `mcp` table, so every such loss
    /// names one.
    /// A `Body` loss means the adapter emitted nothing for this spec, so there
    /// is no kind to name — the renderer reads `spec_type` instead.
    kind: Option<FileKind>,
    /// Sorted on ahead of `spec_id` so a `Body` group stays contiguous by spec
    /// type, which is the population that group is counted against.
    spec_type: &'static str,
    spec_id: String,
    /// True when every spec holding this intent lost it, so the renderer
    /// collapses the group to one counted line. A `Matcher` group, and an `Mcp`
    /// group on `Hooks`, are never collapsed, since a counted line would not say
    /// which hook does nothing.
    ///
    /// The population is every spec holding the same `(provider, setting,
    /// kind)` intent — except for `Body`, which every spec holds and whose
    /// `kind` is always `None`. Comparing a `Body` loss against the whole
    /// library would mean three hooks out of eleven specs never collapse, so a
    /// `Body` loss is counted against specs of its own type instead: "every
    /// hook spec lost its body". That is also the population that shares its
    /// rendered explanation, which reads from `spec_type` rather than a file
    /// kind.
    ///
    /// Computed after the subtraction by comparing losers against intent
    /// holders; no adapter declares it, so a provider that gains a capability
    /// moves its diagnostics from categorical to per-spec with no code change.
    ///
    /// This is the one field on `Loss` that encodes a rendering decision on
    /// the collection side, and it is deliberate: `categorical` is derived
    /// from the intent set, which only `compile_specs` holds, so the renderer
    /// cannot compute it.
    categorical: bool,
}

impl Loss {
    /// Build a loss directly, for tests that exercise a renderer rather than
    /// the subtraction that produces one.
    ///
    /// Test support, not part of the supported surface — `derive_losses` is
    /// the only producer in the pipeline. It cannot be `#[cfg(test)]`: the
    /// renderer lives in the binary crate, which links the library built
    /// without that cfg. What the privacy of the fields protects is that
    /// nothing *derives* a loss except by subtraction, and that holds: there
    /// is no route from here into [`CompileDiagnostics`], whose fields are
    /// private and which only `compile_specs` populates.
    #[doc(hidden)]
    pub fn for_test(
        provider: Provider,
        setting: SettingKey,
        kind: Option<FileKind>,
        spec_type: &'static str,
        spec_id: &str,
        categorical: bool,
    ) -> Self {
        Self {
            provider,
            setting,
            kind,
            spec_type,
            spec_id: spec_id.to_owned(),
            categorical,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn setting(&self) -> &SettingKey {
        &self.setting
    }

    pub fn kind(&self) -> Option<FileKind> {
        self.kind
    }

    pub fn spec_id(&self) -> &str {
        &self.spec_id
    }

    pub fn spec_type(&self) -> &'static str {
        self.spec_type
    }

    pub fn is_categorical(&self) -> bool {
        self.categorical
    }
}

/// A tool that a `false` entry in `[mcp.<server>.<provider>] tool-names`
/// withheld from a file kind that carries MCP grants, or from a hook whose
/// `mcp` table lists it.
///
/// Derived in [`intents`] from the same `tool-names` map the adapters compose
/// their names from. It is not a [`Loss`]: it names a share of configured
/// intent the author's own config withheld, which is why the subtraction never
/// sees it. The constructor is private to this module.
///
/// Field declaration order is the sort key.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConfigDrop {
    provider: Provider,
    server: String,
    tool: String,
    kind: FileKind,
    spec_type: &'static str,
    spec_id: String,
}

impl ConfigDrop {
    /// Build a config drop directly, for tests that exercise a renderer rather
    /// than the derivation that produces one.
    ///
    /// Test support, not part of the supported surface — `intents` is the only
    /// producer in the pipeline. It cannot be `#[cfg(test)]` for the reason
    /// [`Loss::for_test`] gives, and as there, nothing reaches
    /// [`CompileDiagnostics`] from here.
    #[doc(hidden)]
    pub fn for_test(
        provider: Provider,
        server: &str,
        tool: &str,
        kind: FileKind,
        spec_type: &'static str,
        spec_id: &str,
    ) -> Self {
        Self {
            provider,
            server: server.to_owned(),
            tool: tool.to_owned(),
            kind,
            spec_type,
            spec_id: spec_id.to_owned(),
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn kind(&self) -> FileKind {
        self.kind
    }

    pub fn spec_type(&self) -> &'static str {
        self.spec_type
    }

    pub fn spec_id(&self) -> &str {
        &self.spec_id
    }
}

/// A spec whose `providers` list leaves a provider out, so that provider
/// emits nothing for it.
///
/// Derived in [`derive_losses`] and constructed nowhere else. It is not a
/// [`Loss`]: the spec reached no file because the author decided it should
/// not, which is why the subtraction raises no intent for it there.
///
/// Field declaration order is the sort key.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SpecLimit {
    provider: Provider,
    spec_type: &'static str,
    spec_id: String,
}

impl SpecLimit {
    /// Build a spec limit directly, for tests that exercise a renderer rather
    /// than the derivation that produces one.
    ///
    /// Test support, not part of the supported surface — `derive_losses` is
    /// the only producer in the pipeline. It cannot be `#[cfg(test)]` for the
    /// reason [`Loss::for_test`] gives, and as there, nothing reaches
    /// [`CompileDiagnostics`] from here.
    #[doc(hidden)]
    pub fn for_test(provider: Provider, spec_type: &'static str, spec_id: &str) -> Self {
        Self {
            provider,
            spec_type,
            spec_id: spec_id.to_owned(),
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn spec_type(&self) -> &'static str {
        self.spec_type
    }

    pub fn spec_id(&self) -> &str {
        &self.spec_id
    }
}

/// What one provider ignores of a hook's answers on one event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IgnoredBy {
    pub provider: Provider,
    pub deny: bool,
    pub context: bool,
}

/// An event where a provider ignores a hook's answers in a way the author is
/// likely to want to know about.
///
/// `compile_specs` derives it from the adapters' routes
/// ([`Adapter::answer_route`]) and nothing else constructs one. It is not a
/// [`Loss`]: the hook reached the provider, whose runtime then does nothing
/// with the answer. It does not say that the script gives such an answer,
/// because agentspec cannot tell what a script intends.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IgnoredAnswers {
    event: HookEvent,
    /// Ordered by provider. Never empty, and each entry ignores something.
    ignored: Vec<IgnoredBy>,
}

impl IgnoredAnswers {
    /// Build one directly, for tests that exercise a renderer rather than the
    /// derivation that produces one.
    ///
    /// Test support, not part of the supported surface — `ignored_answers` is
    /// the only producer in the pipeline. It cannot be `#[cfg(test)]` for the
    /// reason [`Loss::for_test`] gives, and as there, nothing reaches
    /// [`CompileDiagnostics`] from here.
    #[doc(hidden)]
    pub fn for_test(event: HookEvent, ignored: Vec<IgnoredBy>) -> Self {
        Self { event, ignored }
    }

    pub fn event(&self) -> HookEvent {
        self.event
    }

    pub fn ignored(&self) -> &[IgnoredBy] {
        &self.ignored
    }

    /// Human-readable diagnostic text. Providers that ignore the same answers
    /// share one clause.
    pub fn message(&self) -> String {
        let mut groups: Vec<(&IgnoredBy, Vec<&'static str>)> = Vec::new();
        for by in &self.ignored {
            let name = by.provider.display_name();
            match groups
                .iter_mut()
                .find(|(head, _)| (head.deny, head.context) == (by.deny, by.context))
            {
                Some((_, names)) => names.push(name),
                None => groups.push((by, vec![name])),
            }
        }

        let clauses: Vec<String> = groups
            .iter()
            .enumerate()
            .map(|(index, (head, names))| {
                let verb = if names.len() == 1 {
                    "ignores"
                } else {
                    "ignore"
                };
                let owner = if index == 0 {
                    format!("a `{}` hook's", self.event.snake_case())
                } else {
                    String::from("its")
                };
                let answers: Vec<&str> = [
                    head.deny.then_some("deny"),
                    head.context.then_some("added context"),
                ]
                .into_iter()
                .flatten()
                .collect();
                format!(
                    "{} {verb} {owner} {}",
                    names.join(" and "),
                    answers.join(" and ")
                )
            })
            .collect();
        format!(
            "{}. See docs/hooks-canonical.md#what-each-answer-does-by-event.",
            clauses.join(", and ")
        )
    }
}

/// Diagnostics surfaced from the compile stage.
///
/// Six channels, split by who originates them. `losses` records values an
/// author configured that reached no generated file; each is derived here by
/// subtracting what the adapters recorded delivering from what the author
/// configured, so no adapter constructs one. `config_drops` records granted
/// tools a `false` entry in `tool-names` withheld, split off configured intent
/// here before the subtraction. `spec_limits` records specs a `providers`
/// list keeps from a provider, which the subtraction never sees either.
/// `degradations` records provider limitations — facts about a provider
/// runtime acting on bytes agentspec delivered successfully — each
/// constructed by the adapter making the claim and drained here.
/// `ignored_answers` records hook answers a provider ignores, derived here from
/// the adapters' routes. `parity` records disagreements across the active
/// provider set. No single adapter can compute either of these two.
///
/// Every field is private, and none of `Loss`, `ConfigDrop`, `SpecLimit`,
/// `IgnoredAnswers`, and `Degradation` has a pipeline constructor reachable from outside its own
/// module, so no code path can append to the wrong channel.
#[derive(Debug, Default)]
pub struct CompileDiagnostics {
    losses: Vec<Loss>,
    config_drops: Vec<ConfigDrop>,
    spec_limits: Vec<SpecLimit>,
    degradations: Vec<Degradation>,
    ignored_answers: Vec<IgnoredAnswers>,
    parity: Vec<ParityWarning>,
}

impl CompileDiagnostics {
    /// Ordered by `(provider, setting, kind, spec_type, spec_id)` and
    /// deduplicated at the derivation point. `spec_type` precedes `spec_id`
    /// so that a `Body` group — which the renderer splits by spec type, on the
    /// same population `categorical` was counted against — stays contiguous.
    pub fn losses(&self) -> &[Loss] {
        &self.losses
    }

    /// Ordered by `(provider, server, tool, kind, spec_type, spec_id)`, so
    /// consecutive entries sharing `(provider, server, tool)` form a
    /// renderable group.
    pub fn config_drops(&self) -> &[ConfigDrop] {
        &self.config_drops
    }

    /// Ordered by `(provider, spec_type, spec_id)`, so consecutive entries
    /// sharing a provider form a renderable group.
    pub fn spec_limits(&self) -> &[SpecLimit] {
        &self.spec_limits
    }

    /// Ordered by `(provider, kind, subject)` and deduplicated at the drain
    /// point, so consecutive entries sharing a `(provider, kind)` form a
    /// renderable group.
    pub fn degradations(&self) -> &[Degradation] {
        &self.degradations
    }

    /// At most one per event, in the order `HookEvent` declares its variants.
    pub fn ignored_answers(&self) -> &[IgnoredAnswers] {
        &self.ignored_answers
    }

    pub fn parity(&self) -> &[ParityWarning] {
        &self.parity
    }
}

/// A disagreement across the active provider set.
///
/// Constructed only by `compile_specs`, which is the only code with the active
/// provider list. `AdapterOutput` has no field for one, so an adapter cannot
/// emit a parity warning even by accident.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParityWarning {
    /// Some `session_start` hook reaches active providers whose adapters
    /// disagree on `session_start_fires_on_resume()`. Hooks limited to one
    /// provider each never trip this, nor do single-provider configurations.
    SessionStart,
}

impl ParityWarning {
    pub fn message(&self) -> String {
        match self {
            Self::SessionStart => String::from(
                "session_start asymmetry: at least one targeted provider does not fire `session_start` on conversation resume; the canonical `session_start` event reflects this. To trigger logic on resume firings, branch on `provider_raw.source == \"resume\"` (provider-specific). See docs/hooks-canonical.md#session-start-asymmetry.",
            ),
        }
    }
}

/// One thing the author configured, and the file kind it was expected to
/// reach. `None` for `Body`, which is matched per spec rather than per kind.
type Intent = (String, SettingKey, Option<FileKind>);

/// The settings the author configured for one provider, keyed for subtraction.
///
/// `Body` takes one intent per spec. Every other setting takes one intent per
/// kind the adapter actually emitted for that spec, so an `OpenCode` skill
/// with both invocation flags holds a `Model` intent against `Commands` and
/// another against `Skills` — and the command file satisfying the first does
/// not mask the skill file losing the second.
///
/// A spec the provider does not admit raises no intent.
///
/// A spec the provider emitted nothing for yields only its `Body` intent.
/// Reporting a lost `model` beside "no file at all" is noise, and a per-kind
/// rule over an empty set would make the total drop unreportable.
///
/// What a hook's `matcher` names is the exception to both: a hook owns no file,
/// so an intent for each canonical tool, for each canonical subagent type, and
/// for each name some provider gives an MCP tool, is raised against `Hooks` on
/// any provider that emits hooks. A hook's `fail_closed` is raised there too, but
/// only when `delivered`, what the provider's adapter recorded, holds the hook's
/// `Body`. A hook with no entry reports no lost `fail_closed` beside its lost
/// content.
///
/// Each server of a hook's `mcp` table is raised against `Hooks` as well, by the
/// rules for a grant below.
///
/// An MCP grant raises one `mcp.<server>` intent per emitted kind. On a kind
/// whose `carriable` table carries MCP grants, each named tool the provider's
/// `tool-names` sets to `false` becomes a [`ConfigDrop`] rather than part of
/// the server's intent, and a grant whose every tool is `false` raises no
/// intent at all. On other kinds the whole grant stays an intent, so it
/// surfaces as an ordinary loss.
fn intents(
    specs: &[Spec],
    provider: Provider,
    presets: &ProviderPresetsMap,
    servers: &McpServers,
    files: &[GeneratedFile],
    delivered: &HashSet<Intent>,
) -> (Vec<Intent>, Vec<ConfigDrop>) {
    let adapter = provider.adapter();
    let mut out = Vec::new();
    let mut drops = Vec::new();
    for spec in specs.iter().filter(|s| s.admits(provider)) {
        let id = spec.id();
        let body: Intent = (id.to_owned(), SettingKey::Body, None);
        let has_entry = delivered.contains(&body);
        out.push(body);

        let mut emitted: Vec<FileKind> = Vec::new();
        for file in files {
            if file.provider == provider
                && file.spec_id.as_deref() == Some(id)
                && !emitted.contains(&file.kind)
            {
                emitted.push(file.kind);
            }
        }

        // A hook owns no file, so `emitted` is always empty for one and these
        // intents have to be raised ahead of the check below. A provider that
        // emits no hooks reports only the lost `Body`.
        if let Spec::Hook(hook) = spec
            && !adapter.carriable(FileKind::Hooks).is_empty()
        {
            if hook.frontmatter.fail_closed && has_entry {
                out.push((id.to_owned(), SettingKey::FailClosed, Some(FileKind::Hooks)));
            }
            for tool in hook.frontmatter.matched_tools() {
                let name = <&'static str>::from(&tool).to_owned();
                out.push((
                    id.to_owned(),
                    SettingKey::Matcher(name),
                    Some(FileKind::Hooks),
                ));
            }
            for subagent in hook.frontmatter.matched_subagent_types() {
                let name = <&'static str>::from(subagent).to_owned();
                out.push((
                    id.to_owned(),
                    SettingKey::Matcher(name),
                    Some(FileKind::Hooks),
                ));
            }
            for token in hook.frontmatter.matcher_tokens() {
                if is_provider_mcp_name(token) {
                    out.push((
                        id.to_owned(),
                        SettingKey::Matcher(token.to_owned()),
                        Some(FileKind::Hooks),
                    ));
                }
            }
            for (server, McpGrant { tools }) in hook.frontmatter.mcp.iter().flatten() {
                let (intent, withheld) =
                    mcp_intent(spec, provider, servers, server, tools, FileKind::Hooks);
                out.extend(intent);
                drops.extend(withheld);
            }
        }

        if emitted.is_empty() {
            continue;
        }

        let mut configured: Vec<SettingKey> = spec
            .execution_preset()
            .and_then(|name| presets.get(name))
            .map(|preset| preset.configured(provider))
            .unwrap_or_default();
        if spec.declares_tools() {
            configured.push(SettingKey::Tools);
        }
        if spec.declares_paths() {
            configured.push(SettingKey::Paths);
        }

        for key in configured {
            for &kind in &emitted {
                out.push((id.to_owned(), key.clone(), Some(kind)));
            }
        }

        for (server, McpGrant { tools }) in spec.mcp_grants().into_iter().flatten() {
            for &kind in &emitted {
                let (intent, withheld) = mcp_intent(spec, provider, servers, server, tools, kind);
                out.extend(intent);
                drops.extend(withheld);
            }
        }
    }
    (out, drops)
}

/// What `spec` naming `tools` of `server` raises on one file kind: the
/// server's intent, unless `tool-names` withholds every listed tool, and a
/// [`ConfigDrop`] for each tool it withholds.
fn mcp_intent(
    spec: &Spec,
    provider: Provider,
    servers: &McpServers,
    server: &str,
    tools: &McpTools,
    kind: FileKind,
) -> (Option<Intent>, Vec<ConfigDrop>) {
    let adapter = provider.adapter();
    let intent = (
        spec.id().to_owned(),
        SettingKey::Mcp(server.to_owned()),
        Some(kind),
    );
    // Resolve only where this provider writes the tools' names. Validation
    // requires map coverage only there (`validate_mcp_tool_coverage`), so a map
    // on a kind that writes none may lack a listed tool, and resolving it would
    // trip `real_tool_name`'s unmapped-key check.
    let named = match tools {
        McpTools::Named(named) if adapter.carriable(kind).contains(&SettingKind::Mcp) => named,
        McpTools::Named(_) | McpTools::All => return (Some(intent), Vec::new()),
    };
    let names = servers
        .get(server)
        .and_then(|declaration| adapter.mcp_tool_names(declaration));
    let resolved = resolve_named_tools(names, named);
    let drops = resolved
        .dropped
        .iter()
        .map(|tool| ConfigDrop {
            provider,
            server: server.to_owned(),
            tool: (*tool).to_owned(),
            kind,
            spec_type: spec.spec_type(),
            spec_id: spec.id().to_owned(),
        })
        .collect();
    ((!resolved.real.is_empty()).then_some(intent), drops)
}

/// Whether `setting` is a server of the hook `spec_id`'s `mcp` table that
/// `adapter`'s hooks cannot select.
fn is_unselectable_server(
    adapter: &dyn Adapter,
    specs: &[Spec],
    servers: &McpServers,
    spec_id: &str,
    setting: &SettingKey,
) -> bool {
    let SettingKey::Mcp(name) = setting else {
        return false;
    };
    specs
        .iter()
        .find_map(|spec| match spec {
            Spec::Hook(hook) if hook.frontmatter.id == spec_id => hook.frontmatter.mcp.as_ref(),
            Spec::Hook(_) | Spec::Agent(_) | Spec::Skill(_) | Spec::Rule(_) => None,
        })
        .and_then(|table| table.get(name))
        .zip(servers.get(name))
        .is_some_and(|(McpGrant { tools }, server)| {
            adapter.mcp_tool_matcher(server, name, tools).is_none()
        })
}

/// Whether `setting` is something a hook's `matcher` names that `adapter`'s
/// provider has no name for: a canonical tool, a canonical subagent type, or
/// another provider's name for an MCP tool.
fn is_unnamed_in_matcher(adapter: &dyn Adapter, setting: &SettingKey) -> bool {
    let SettingKey::Matcher(token) = setting else {
        return false;
    };
    if let Ok(tool) = token.parse::<ToolFrontmatter>() {
        return adapter.matcher_tool_names(&tool).is_empty();
    }
    if let Ok(subagent) = token.parse::<SubagentType>() {
        return adapter.matcher_subagent_names(subagent).is_empty();
    }
    !adapter.spells_mcp_tool(token)
}

/// Subtract what each adapter recorded delivering from what the author
/// configured. The remainder is the loss set; the config drops `intents`
/// split off on the way, and a [`SpecLimit`] for each spec a provider does not
/// admit, are returned beside it.
fn derive_losses(
    specs: &[Spec],
    presets: &ProviderPresetsMap,
    servers: &McpServers,
    providers: &[Provider],
    files: &[GeneratedFile],
    deliveries: &HashMap<Provider, Vec<Delivery>>,
) -> (BTreeSet<Loss>, BTreeSet<ConfigDrop>, BTreeSet<SpecLimit>) {
    let spec_types: HashMap<&str, &'static str> =
        specs.iter().map(|s| (s.id(), s.spec_type())).collect();
    let mut losses: BTreeSet<Loss> = BTreeSet::new();
    let mut config_drops: BTreeSet<ConfigDrop> = BTreeSet::new();
    let mut spec_limits: BTreeSet<SpecLimit> = BTreeSet::new();

    for &provider in providers {
        spec_limits.extend(
            specs
                .iter()
                .filter(|s| !s.admits(provider))
                .map(|s| SpecLimit {
                    provider,
                    spec_type: s.spec_type(),
                    spec_id: s.id().to_owned(),
                }),
        );

        // A `Body` delivery is reduced to `(spec_id, Body, None)`, discarding
        // the kind it carries. A spec's emitted kind need not match its spec
        // type — `OpenCode` emits a `Commands` file and no `Skills` file for a
        // `user_invocable`-only skill — so keying `Body` on kind would report
        // those specs as unemitted.
        let delivered: HashSet<Intent> = deliveries
            .get(&provider)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|d| {
                let kind = if *d.setting() == SettingKey::Body {
                    None
                } else {
                    Some(d.kind())
                };
                (d.spec_id().to_owned(), d.setting().clone(), kind)
            })
            .collect();

        // A markdown spec's `Body` delivery is the emitted file itself, read
        // straight off `files` rather than through a `Delivery` — which is
        // what keeps `Delivery`'s constructor out of the orchestrator's reach
        // while the derivation stays structural.
        let emitted_bodies: HashSet<&str> = files
            .iter()
            .filter(|f| f.provider == provider)
            .filter_map(|f| f.spec_id.as_deref())
            .collect();

        let (raised, drops) = intents(specs, provider, presets, servers, files, &delivered);
        config_drops.extend(drops);
        let mut lost: Vec<Intent> = Vec::new();
        for intent in &raised {
            let satisfied = if intent.1 == SettingKey::Body {
                emitted_bodies.contains(intent.0.as_str()) || delivered.contains(intent)
            } else {
                delivered.contains(intent)
            };
            if !satisfied {
                lost.push(intent.clone());
            }
        }

        let adapter = provider.adapter();
        for (spec_id, setting, kind) in &lost {
            // A loss whose kind the adapter's own table says carries the
            // setting means the adapter emitted such a file and left the field
            // unset. Per `.claude/rules/validation-locality.md` that belongs
            // here as a debug-only check rather than as a report line, so the
            // report carries no schema-limit-versus-adapter-bug verdict.
            //
            // What holds it: no adapter conditionally omits a field its
            // `carriable` table declares for a kind it emitted. Each `carried()`
            // reads `Some`-ness off the struct just built, and every declared
            // field is populated whenever the spec raises its intent — Cursor's
            // bracket keys come from the composing expression, and OpenCode's
            // `permission` map is `Some` exactly when `capabilities.tools` is,
            // the same predicate `Spec::declares_tools` raises the `Tools`
            // intent on. `Mcp` is the one intent whose predicate is wider than
            // its carrier's: it is raised on `capabilities.mcp`, while Claude's
            // agent `tools` and `OpenCode`'s `permission` map exist only beside
            // `capabilities.tools`. `validate_semantics` closes that gap by
            // rejecting an agent that declares `mcp` without `tools`, and both
            // adapters `debug_assert!` it. A grant whose every named tool is set
            // to `false` raises no `Mcp` intent on a carriable kind, so it
            // cannot reach this check either. `FailClosed` is raised only for a
            // hook with an entry on this provider, and every entry of a
            // provider that declares it carries it. Two declared settings may
            // still be lost, both on a hook. A provider that carries matchers may
            // have no name for a tool or subagent type a `Matcher` holds, and
            // never writes another provider's name for an MCP tool.
            // `is_unnamed_in_matcher` allows for all three. A provider whose
            // hooks cannot select a whole server loses that server's `Mcp`,
            // which `is_unselectable_server` allows for.
            // `test_carriable_agrees_with_carried` checks the weaker
            // existential claim (some spec delivered each declared setting),
            // so it narrows this rather than proving it; a future adapter that
            // gates a declared field on a predicate narrower than the one
            // raising its intent would trip this assert, which is the intended
            // signal.
            //
            // A `Body` loss carries `kind: None` and is exempt by construction.
            let declared = kind.is_some_and(|k| adapter.carriable(k).contains(&setting.kind()));
            debug_assert!(
                !declared
                    || is_unnamed_in_matcher(adapter, setting)
                    || is_unselectable_server(adapter, specs, servers, spec_id, setting),
                "{provider} lost {setting:?} on a {kind:?} file its own carriable table \
                 declares — test_carriable_agrees_with_carried should have excluded this"
            );

            let spec_type = spec_types.get(spec_id.as_str()).copied().unwrap_or("spec");

            // Categorical when every spec holding this intent lost it, derived
            // from the intent set rather than declared. A `Body` intent is
            // held by every spec, so it is counted against specs of its own
            // type — see the field's doc comment.
            let same_population = |(other_id, s, k): &Intent| {
                s == setting
                    && k == kind
                    && (kind.is_some()
                        || spec_types.get(other_id.as_str()).copied() == Some(spec_type))
            };
            let holders = raised.iter().filter(|i| same_population(i)).count();
            let losers = lost.iter().filter(|i| same_population(i)).count();

            losses.insert(Loss {
                provider,
                setting: setting.clone(),
                kind: *kind,
                spec_type,
                spec_id: spec_id.clone(),
                categorical: holders == losers,
            });
        }
    }
    (losses, config_drops, spec_limits)
}

/// The hook answers that some provider ignores, at most one entry per event.
///
/// Judged per hook, over the providers it has an entry on. A provider is named
/// when it ignores both a deny and added context, since neither then does
/// anything on it. It is also named when it ignores one of the two that another
/// of those providers acts on, since the same script then behaves differently
/// on each. An answer that every one of them ignores while acting on the other
/// is left to the docs.
fn ignored_answers(
    specs: &[Spec],
    providers: &[Provider],
    deliveries: &HashMap<Provider, Vec<Delivery>>,
) -> Vec<IgnoredAnswers> {
    let mut by_event: BTreeMap<HookEvent, BTreeMap<Provider, IgnoredBy>> = BTreeMap::new();
    for spec in specs {
        let Spec::Hook(hook) = spec else { continue };
        // The delivery rather than `Spec::admits`, because an adapter may emit
        // no entry for a hook whose `providers` list names it.
        let registered: Vec<Provider> = providers
            .iter()
            .copied()
            .filter(|provider| {
                deliveries.get(provider).is_some_and(|recorded| {
                    recorded.iter().any(|d| {
                        d.spec_id() == spec.id()
                            && *d.setting() == SettingKey::Body
                            && d.kind() == FileKind::Hooks
                    })
                })
            })
            .collect();

        for &event in &hook.frontmatter.events {
            let routes: Vec<(Provider, AnswerRoute)> = registered
                .iter()
                .filter_map(|&provider| {
                    let route = provider.adapter().answer_route(event)?;
                    Some((provider, route))
                })
                .collect();
            let deny_acts = routes.iter().any(|(_, r)| r.deny != DenyForm::Ignored);
            let context_acts = routes
                .iter()
                .any(|(_, r)| r.context != ContextForm::Ignored);

            for (provider, route) in routes {
                let deny = route.deny == DenyForm::Ignored;
                let context = route.context == ContextForm::Ignored;
                let both = deny && context;
                let ignored = IgnoredBy {
                    provider,
                    deny: deny && (both || deny_acts),
                    context: context && (both || context_acts),
                };
                if ignored.deny || ignored.context {
                    by_event.entry(event).or_default().insert(provider, ignored);
                }
            }
        }
    }
    by_event
        .into_iter()
        .map(|(event, ignored)| IgnoredAnswers {
            event,
            ignored: ignored.into_values().collect(),
        })
        .collect()
}

/// Compile validated specs into provider-specific generated files.
///
/// Template resolution is performed internally: the `MiniJinja` environment is
/// built from `templating`, the context is constructed from the specs, and each
/// spec body is rendered before being handed to the provider adapters.
///
/// `compile_targets` carries per-provider sync-destination context that the
/// orchestrator turns into a `CompileCtx` for each `Adapter::compile` call.
/// Providers absent from the map use [`ProviderCompileTarget::default`]
/// (Path mode, no `target_dir`, no overwrite) — appropriate for the `compile`
/// command path which has no sync destination.
///
/// Returns the generated files alongside a [`CompileDiagnostics`] carrying the
/// losses derived by subtraction, the config drops `tool-names` asked for, the
/// spec limits `providers` lists asked for, the `Degradation` values each
/// adapter reported for inputs it could not honor, and the two diagnostics that
/// only the full active provider set can evaluate: the hook answers a provider
/// ignores, and the cross-provider `ParityWarning` gates.
///
/// Declarations come from `validated`, not a parameter, so the ones compiled
/// against are the ones [`Specs::validate`](crate::specs::Specs::validate)
/// checked — a caller cannot validate one set and compile with another.
/// Calling an adapter directly through
/// [`Provider::adapter`](crate::provider::Provider::adapter) bypasses that
/// entirely and supplies its own presets, guarded only by `debug_assert!`s
/// that compile out in release.
pub fn run(
    validated: &ValidatedSpecs,
    templating: &Templating,
    providers: &[Provider],
    adapter_configs: &HashMap<Provider, AdapterConfig>,
    compile_targets: &HashMap<Provider, ProviderCompileTarget>,
    home: &Path,
    cwd: &Path,
) -> Result<(CompileResult, CompileDiagnostics)> {
    compile_specs(
        validated.specs(),
        templating,
        validated.declarations(),
        providers,
        adapter_configs,
        compile_targets,
        home,
        cwd,
    )
}

/// Render every spec body each of `providers` admits, as [`run`] would,
/// without compiling.
///
/// Renders what `run` renders for the same providers and adapter configs, and
/// fails wherever `run` would fail in rendering — so a spec set this accepts
/// renders cleanly under `run` too. The rendered output is discarded.
pub fn render(
    validated: &ValidatedSpecs,
    templating: &Templating,
    providers: &[Provider],
    adapter_configs: &HashMap<Provider, AdapterConfig>,
) -> Result<()> {
    let mut sorted_providers: Vec<Provider> = providers.to_vec();
    sorted_providers.sort();
    for provider in sorted_providers {
        render_for_provider(
            validated.specs(),
            templating,
            &validated.declarations().mcp,
            provider,
            adapter_configs.get(&provider),
        )?;
    }
    Ok(())
}

// Eight params, one over the clippy default, and each carries a distinct
// stage-input concern (specs, templating, declarations, providers, adapter configs,
// per-provider compile targets, home, cwd). Bundling them into a context struct
// would just rename the noise — see CLAUDE.md "config structs at module
// boundaries".
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_specs(
    specs: &[Spec],
    templating: &Templating,
    declarations: &Declarations,
    providers: &[Provider],
    adapter_configs: &HashMap<Provider, AdapterConfig>,
    compile_targets: &HashMap<Provider, ProviderCompileTarget>,
    home: &Path,
    cwd: &Path,
) -> Result<(CompileResult, CompileDiagnostics)> {
    let mut files: Vec<GeneratedFile> = Vec::new();
    let mut patches: HashMap<Provider, Vec<Box<dyn ForwardPatch>>> = HashMap::new();
    let mut dest_roots: HashMap<Provider, PathBuf> = HashMap::new();
    let mut degradations: BTreeSet<Degradation> = BTreeSet::new();
    let mut deliveries: HashMap<Provider, Vec<Delivery>> = HashMap::new();

    let default_target = ProviderCompileTarget::default();

    // `Provider` derives `Ord` and its variants are declared alphabetically
    // (Claude < Cursor < OpenCode), so `sort()` matches the lowercase-string
    // sort order without per-provider `String` allocations.
    let mut sorted_providers: Vec<Provider> = providers.to_vec();
    sorted_providers.sort();

    for &provider in &sorted_providers {
        // Per-provider template resolution stays in the orchestrator —
        // templating is provider-agnostic plumbing that should not be
        // duplicated across adapters.
        let adapter_config = adapter_configs.get(&provider);
        let resolved = render_for_provider(
            specs,
            templating,
            &declarations.mcp,
            provider,
            adapter_config,
        )?;

        let target = compile_targets.get(&provider).unwrap_or(&default_target);
        let ctx = CompileCtx {
            mode: target.mode,
            home,
            cwd,
            target_dir: target.target_dir.as_deref(),
            presets: &declarations.presets,
            mcp_servers: &declarations.mcp,
            adapter_config,
            overwrite: target.overwrite,
        };

        let output = provider.adapter().compile(&resolved, &ctx)?;
        files.extend(output.files);
        if !output.patches.is_empty() {
            patches.entry(provider).or_default().extend(output.patches);
        }
        dest_roots.insert(provider, output.dest_root);
        degradations.extend(output.degradations);
        deliveries
            .entry(provider)
            .or_default()
            .extend(output.deliveries);
    }

    // Sort output files by path for deterministic ordering
    files.sort_by(|a, b| a.path.cmp(&b.path));

    // Losses are derived here, after every adapter has reported what it
    // carried, by subtracting those records from what the author configured.
    // No adapter can construct a `Loss`, and this function cannot construct a
    // `Delivery` — the arithmetic is the only route between the two.
    //
    // Reads the pre-resolution `specs` while the deliveries came from each
    // provider's template-resolved copy. That is sound because
    // `resolve_fragments` rewrites `body` alone: ids, execution presets,
    // capabilities, and paths pass through untouched, so both sides agree on
    // spec identity and on what the author configured. A resolution step that
    // ever rewrote frontmatter would make every setting read as lost.
    let (losses, config_drops, spec_limits) = derive_losses(
        specs,
        &declarations.presets,
        &declarations.mcp,
        &sorted_providers,
        &files,
        &deliveries,
    );

    // Ignored answers and the parity warning are evaluated after the
    // per-provider compile loop so the active provider set is fully known. No
    // single adapter can compute either, because both compare adapters against
    // each other rather than describing any one of them.
    //
    // The other channels arrive differently: a `Degradation` is pushed by the
    // adapter making the claim, and a `Loss` is derived by subtraction above.
    // `compile_specs` has no reachable constructor for a `Degradation`, so it
    // cannot rediscover one by re-scanning specs here.
    let ignored_answers = ignored_answers(specs, &sorted_providers, &deliveries);

    // `SessionStart` fires once globally when some hook reaches adapters that
    // disagree on resume-firing. Judged per hook, because hooks limited to one
    // provider each have no second runtime to disagree with, even when together
    // they cover every provider.
    let resume_behavior_differs = |spec: &Spec| {
        let Spec::Hook(hook) = spec else {
            return false;
        };
        if !hook.frontmatter.events.contains(&HookEvent::SessionStart) {
            return false;
        }
        let fires_on_resume: Vec<bool> = sorted_providers
            .iter()
            .filter(|provider| spec.admits(**provider))
            .map(|provider| provider.adapter())
            // A provider that declares no carriable setting on hook files
            // emits no hooks, so it has no resume behavior to compare.
            .filter(|adapter| !adapter.carriable(FileKind::Hooks).is_empty())
            .map(Adapter::session_start_fires_on_resume)
            .collect();
        fires_on_resume.contains(&true) && fires_on_resume.contains(&false)
    };

    let mut parity: Vec<ParityWarning> = Vec::new();
    if specs.iter().any(resume_behavior_differs) {
        parity.push(ParityWarning::SessionStart);
    }

    Ok((
        CompileResult {
            files,
            patches,
            dest_roots,
        },
        CompileDiagnostics {
            // `BTreeSet` ordering is what makes every drained order
            // independent of adapter iteration order and of the order in which
            // an adapter happens to walk specs — by
            // `(provider, setting, kind, spec_type, spec_id)` for losses,
            // `(provider, server, tool, kind, spec_type, spec_id)` for config
            // drops, `(provider, spec_type, spec_id)` for spec limits, and
            // `(provider, kind, subject)` for degradations. A `BTreeMap` does
            // the same for ignored answers, by `(event, provider)`.
            losses: losses.into_iter().collect(),
            config_drops: config_drops.into_iter().collect(),
            spec_limits: spec_limits.into_iter().collect(),
            degradations: degradations.into_iter().collect(),
            ignored_answers,
            parity,
        },
    ))
}

/// Render one provider's specs: admit the ones `provider` emits, build its
/// template context from them and its `emitted()` admission map from every
/// spec, and render each admitted body through both.
///
/// Returns only the admitted specs, rendered. A spec the provider does not
/// admit is absent from the context, so reading a field through a keyed
/// reference to it fails the render as it does for a nonexistent spec.
///
/// Takes `&[Spec]` (borrowed) even though `resolve_fragments` needs ownership —
/// the admitted specs are cloned once per provider so that each provider gets
/// its own template-resolved copy with the correct prefix-aware names.
fn render_for_provider(
    specs: &[Spec],
    templating: &Templating,
    mcp_servers: &McpServers,
    provider: Provider,
    adapter_config: Option<&AdapterConfig>,
) -> Result<Vec<Spec>> {
    // Built from the full list, so `emitted()` can tell an id this provider
    // leaves out from one that names no spec.
    let admission = SpecAdmission::for_provider(specs, provider);
    let admitted: Vec<Spec> = specs
        .iter()
        .filter(|s| s.admits(provider))
        .cloned()
        .collect();
    let context = TemplateContext::from_specs_for_provider(&admitted, provider, adapter_config);
    resolve_fragments(
        admitted,
        templating,
        mcp_servers,
        provider,
        &context,
        &admission,
    )
}

#[cfg(test)]
mod loss_tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use indexmap::IndexMap;

    use super::{ConfigDrop, GeneratedFile, Loss, SpecLimit, derive_losses};
    use crate::adapters::{CompileCtx, Delivery, SyncDestinationMode};
    use crate::mcp::{
        ClaudeMcpServer, CursorMcpServer, McpServer, McpServers, McpToolName, McpToolNames,
        OpenCodeMcpServer,
    };
    use crate::plan::FileKind;
    use crate::presets::{OpenCodePreset, ProviderPresets, ProviderPresetsMap};
    use crate::provider::Provider;
    use crate::setting::SettingKey;
    use crate::spec::{
        AgentFrontmatter, AgentSpec, CapabilitiesFrontmatter, ExecutionFrontmatter, HookEvent,
        HookFrontmatter, HookSpec, McpGrant, McpTools, SkillFrontmatter, SkillSpec, Spec,
        ToolFrontmatter,
    };

    const PROVIDER: Provider = Provider::OpenCode;
    const PRESET: &str = "default";

    fn presets() -> ProviderPresetsMap {
        std::collections::HashMap::from([(
            PRESET.to_owned(),
            ProviderPresets {
                opencode: Some(OpenCodePreset {
                    model: Some("anthropic/claude-opus-5".to_owned()),
                    variant: Some("thinking".to_owned()),
                }),
                ..ProviderPresets::default()
            },
        )])
    }

    fn skill(id: &str, with_preset: bool, with_tools: bool) -> Spec {
        Spec::Skill(SkillSpec {
            path: "test.md".into(),
            frontmatter: SkillFrontmatter {
                id: id.to_owned(),
                description: Some("d".to_owned()),
                tags: None,
                providers: None,
                user_invocable: true,
                agent_invocable: true,
                execution: with_preset.then(|| ExecutionFrontmatter {
                    preset: Some(PRESET.to_owned()),
                }),
                capabilities: with_tools.then(|| CapabilitiesFrontmatter {
                    tools: Some(vec![ToolFrontmatter::Read]),
                    mcp: None,
                }),
            },
            body: "Body.".to_owned(),
            supporting_files: IndexMap::new(),
        })
    }

    fn file(spec_id: &str, kind: FileKind) -> GeneratedFile {
        GeneratedFile::text(PROVIDER, kind, "out.md", String::new()).with_spec_id(spec_id)
    }

    fn delivery(spec_id: &str, setting: &SettingKey, kind: FileKind) -> Delivery {
        Delivery::for_test(spec_id, setting.clone(), kind)
    }

    fn losses_for(specs: &[Spec], files: &[GeneratedFile], deliveries: Vec<Delivery>) -> Vec<Loss> {
        derive(specs, &McpServers::new(), files, deliveries).0
    }

    /// Every output of [`derive_losses`], against `servers`.
    fn derive(
        specs: &[Spec],
        servers: &McpServers,
        files: &[GeneratedFile],
        deliveries: Vec<Delivery>,
    ) -> (Vec<Loss>, Vec<ConfigDrop>, Vec<SpecLimit>) {
        let map = std::collections::HashMap::from([(PROVIDER, deliveries)]);
        let (losses, drops, limits) =
            derive_losses(specs, &presets(), servers, &[PROVIDER], files, &map);
        (
            losses.into_iter().collect(),
            drops.into_iter().collect(),
            limits.into_iter().collect(),
        )
    }

    /// An agent granting `grants`, with no `capabilities.tools`. No adapter
    /// runs in these tests, so the `Mcp` intent comes from the grant alone,
    /// and a `tools` list would raise a `Tools` intent on `Agents` that
    /// `OpenCode`'s table carries — undelivered, it would trip the
    /// `derive_losses` debug check.
    fn agent(id: &str, grants: &[(&str, &[&str])]) -> Spec {
        Spec::Agent(AgentSpec {
            path: "test.md".into(),
            frontmatter: AgentFrontmatter {
                id: id.to_owned(),
                description: "d".to_owned(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: Some(mcp_capabilities(grants)),
            },
            body: "Body.".to_owned(),
        })
    }

    fn mcp_capabilities(grants: &[(&str, &[&str])]) -> CapabilitiesFrontmatter {
        CapabilitiesFrontmatter {
            tools: None,
            mcp: Some(
                grants
                    .iter()
                    .map(|(server, tools)| {
                        (
                            (*server).to_owned(),
                            McpGrant {
                                tools: McpTools::Named(
                                    tools.iter().map(|t| (*t).to_owned()).collect(),
                                ),
                            },
                        )
                    })
                    .collect(),
            ),
        }
    }

    /// `[mcp.s]` whose `OpenCode` block maps `real` to themselves and sets
    /// `absent` to `false`.
    fn servers(real: &[&str], absent: &[&str]) -> McpServers {
        let names: McpToolNames = real
            .iter()
            .map(|t| ((*t).to_owned(), McpToolName::Real((*t).to_owned())))
            .chain(
                absent
                    .iter()
                    .map(|t| ((*t).to_owned(), McpToolName::Absent)),
            )
            .collect();
        McpServers::from([(
            "s".to_owned(),
            McpServer {
                opencode: Some(OpenCodeMcpServer {
                    server: None,
                    tool_names: Some(names),
                }),
                ..McpServer::default()
            },
        )])
    }

    #[test]
    fn test_subtraction_reports_configured_value_with_no_delivery() {
        // On `Skills`, where `OpenCode` carries neither setting. Asserting
        // this against `Commands` instead would trip the `debug_assert!` in
        // `derive_losses`, because that kind's table declares both — which is
        // the check working, not a test to route around.
        let specs = [skill("s", true, false)];
        let files = [file("s", FileKind::Skills)];
        let losses = losses_for(
            &specs,
            &files,
            vec![delivery("s", &SettingKey::Model, FileKind::Skills)],
        );
        assert_eq!(losses.len(), 1, "{losses:#?}");
        assert_eq!(*losses[0].setting(), SettingKey::Variant);
        assert_eq!(losses[0].kind(), Some(FileKind::Skills));
    }

    #[test]
    fn test_intent_is_per_emitted_kind() {
        // The masking the per-kind rule exists to close: a command file
        // carrying `model` must not satisfy the skill file's intent. This is
        // the assertion that fails if anyone collapses non-`Body` matching
        // back to `(spec, setting)`.
        let specs = [skill("s", true, false)];
        let files = [file("s", FileKind::Commands), file("s", FileKind::Skills)];
        let losses = losses_for(
            &specs,
            &files,
            vec![
                delivery("s", &SettingKey::Model, FileKind::Commands),
                delivery("s", &SettingKey::Variant, FileKind::Commands),
            ],
        );
        let skills_losses: Vec<&Loss> = losses
            .iter()
            .filter(|l| l.kind() == Some(FileKind::Skills))
            .collect();
        assert_eq!(skills_losses.len(), 2, "{losses:#?}");
        assert!(
            losses.iter().all(|l| l.kind() != Some(FileKind::Commands)),
            "the command file carried both settings, so it loses nothing: {losses:#?}"
        );
    }

    /// A grant raises one `mcp.<server>` intent per emitted kind, so an
    /// adapter that carries none loses it on each.
    #[test]
    fn test_mcp_grant_with_no_delivery_is_lost_on_each_emitted_kind() {
        let mut spec = skill("s", false, false);
        if let Spec::Skill(s) = &mut spec {
            s.frontmatter.capabilities = Some(CapabilitiesFrontmatter {
                tools: None,
                mcp: Some(BTreeMap::from([(
                    "quip".to_owned(),
                    McpGrant {
                        tools: McpTools::All,
                    },
                )])),
            });
        }
        let files = [file("s", FileKind::Commands), file("s", FileKind::Skills)];
        let losses = losses_for(&[spec], &files, Vec::new());
        let lost: Vec<(String, Option<FileKind>)> = losses
            .iter()
            .map(|l| (l.setting().label().into_owned(), l.kind()))
            .collect();
        assert_eq!(
            lost,
            [
                ("mcp.quip".to_owned(), Some(FileKind::Commands)),
                ("mcp.quip".to_owned(), Some(FileKind::Skills)),
            ]
        );
    }

    #[test]
    fn test_spec_with_no_emitted_files_loses_only_body() {
        // Reporting a lost `model` beside "no file at all" is noise, and a
        // per-kind rule over an empty set would make the total drop
        // unreportable.
        let specs = [skill("s", true, true)];
        let losses = losses_for(&specs, &[], Vec::new());
        assert_eq!(losses.len(), 1, "{losses:#?}");
        assert_eq!(*losses[0].setting(), SettingKey::Body);
        assert_eq!(losses[0].kind(), None);
    }

    #[test]
    fn test_body_is_delivered_by_any_emitted_kind() {
        // Regression guard for keying `Body` on the delivery's kind, which
        // would fabricate a body loss for every spec whose emitted kind
        // differs from its spec type — `basic-skill` and `scripted-skill` in
        // the fixture are both `Commands`-only — and then trip the
        // `debug_assert!` in `derive_losses`.
        let specs = [skill("s", false, false)];
        let files = [file("s", FileKind::Commands)];
        let losses = losses_for(&specs, &files, Vec::new());
        assert!(losses.is_empty(), "{losses:#?}");
    }

    #[test]
    fn test_loss_is_categorical_when_every_intent_holder_loses() {
        let specs = [skill("a", true, false), skill("b", true, false)];
        let files = [file("a", FileKind::Skills), file("b", FileKind::Skills)];

        let both_lose = losses_for(&specs, &files, Vec::new());
        assert!(
            both_lose
                .iter()
                .filter(|l| *l.setting() == SettingKey::Model)
                .all(Loss::is_categorical),
            "{both_lose:#?}"
        );

        let one_delivers = losses_for(
            &specs,
            &files,
            vec![delivery("a", &SettingKey::Model, FileKind::Skills)],
        );
        let model_losses: Vec<&Loss> = one_delivers
            .iter()
            .filter(|l| *l.setting() == SettingKey::Model)
            .collect();
        assert_eq!(model_losses.len(), 1, "{one_delivers:#?}");
        assert!(
            !model_losses[0].is_categorical(),
            "one holder delivered, so the group is per-spec: {model_losses:#?}"
        );
    }

    fn dropped(drops: &[ConfigDrop]) -> Vec<(&str, &str, FileKind)> {
        drops
            .iter()
            .map(|d| (d.server(), d.tool(), d.kind()))
            .collect()
    }

    #[test]
    fn test_false_tool_on_carriable_kind_is_a_config_drop() {
        let specs = [agent("a", &[("s", &["a", "b"])])];
        let files = [file("a", FileKind::Agents)];
        let mcp = SettingKey::Mcp("s".to_owned());
        let (losses, drops, _) = derive(
            &specs,
            &servers(&["a"], &["b"]),
            &files,
            vec![delivery("a", &mcp, FileKind::Agents)],
        );
        assert!(losses.is_empty(), "{losses:#?}");
        assert_eq!(dropped(&drops), [("s", "b", FileKind::Agents)]);
    }

    /// No adapter writes an entry for a grant whose every tool is `false`, so
    /// raising its intent would trip the `derive_losses` debug check.
    #[test]
    fn test_all_false_grant_raises_no_intent() {
        let specs = [agent("a", &[("s", &["a", "b"])])];
        let files = [file("a", FileKind::Agents)];
        let (losses, drops, _) = derive(&specs, &servers(&[], &["a", "b"]), &files, Vec::new());
        assert!(losses.is_empty(), "{losses:#?}");
        assert_eq!(
            dropped(&drops),
            [("s", "a", FileKind::Agents), ("s", "b", FileKind::Agents)]
        );
    }

    /// A whole-server grant names no tool, so a `false` entry withholds
    /// nothing from it.
    #[test]
    fn test_whole_server_grant_ignores_false_entries() {
        let mut spec = agent("a", &[]);
        if let Spec::Agent(a) = &mut spec {
            a.frontmatter.capabilities = Some(CapabilitiesFrontmatter {
                tools: None,
                mcp: Some(BTreeMap::from([(
                    "s".to_owned(),
                    McpGrant {
                        tools: McpTools::All,
                    },
                )])),
            });
        }
        let files = [file("a", FileKind::Agents)];
        let mcp = SettingKey::Mcp("s".to_owned());
        let (losses, drops, _) = derive(
            &[spec],
            &servers(&[], &["a"]),
            &files,
            vec![delivery("a", &mcp, FileKind::Agents)],
        );
        assert!(losses.is_empty(), "{losses:#?}");
        assert!(drops.is_empty(), "{drops:#?}");
    }

    /// `OpenCode` writes no grant on a skill file, so the whole grant is lost
    /// there whatever `tool-names` says.
    #[test]
    fn test_false_tool_on_non_carriable_kind_stays_a_loss() {
        let mut spec = skill("k", false, false);
        if let Spec::Skill(s) = &mut spec {
            s.frontmatter.capabilities = Some(mcp_capabilities(&[("s", &["a", "b"])]));
        }
        let files = [file("k", FileKind::Skills)];
        let (losses, drops, _) = derive(&[spec], &servers(&[], &["a", "b"]), &files, Vec::new());
        let lost: Vec<String> = losses
            .iter()
            .map(|l| l.setting().label().into_owned())
            .collect();
        assert_eq!(lost, ["mcp.s"]);
        assert!(drops.is_empty(), "{drops:#?}");
    }

    /// `spec`, limited to a provider other than [`PROVIDER`].
    fn limited_away(mut spec: Spec) -> Spec {
        if let Spec::Skill(s) = &mut spec {
            s.frontmatter.providers = Some(vec![Provider::Claude]);
        }
        spec
    }

    #[test]
    fn test_spec_limited_away_is_a_limit_not_a_loss() {
        let specs = [limited_away(skill("s", true, true))];
        let (losses, drops, limits) = derive(&specs, &McpServers::new(), &[], Vec::new());
        assert!(losses.is_empty(), "{losses:#?}");
        assert!(drops.is_empty(), "{drops:#?}");
        assert_eq!(limits, [SpecLimit::for_test(PROVIDER, "skill", "s")]);
    }

    /// A limited spec beside an unlimited one loses nothing, and leaves the
    /// unlimited spec's group categorical.
    #[test]
    fn test_spec_limited_away_is_outside_the_categorical_population() {
        let specs = [
            limited_away(skill("a", true, false)),
            skill("b", true, false),
        ];
        let files = [file("b", FileKind::Skills)];
        let losses = losses_for(&specs, &files, Vec::new());
        assert!(
            losses.iter().all(|l| l.spec_id() != "a"),
            "the limited spec raises no intent, so it loses nothing: {losses:#?}"
        );
        let model: Vec<&Loss> = losses
            .iter()
            .filter(|l| *l.setting() == SettingKey::Model)
            .collect();
        assert_eq!(model.len(), 1, "{losses:#?}");
        assert_eq!(model[0].spec_id(), "b");
        assert!(model[0].is_categorical(), "{model:#?}");
    }

    const ON_TOOLS: &[HookEvent] = &[HookEvent::PreToolUse];

    /// What one provider loses of a `pre_tool_use` hook, through its real
    /// adapter: whether a setting is lost depends on what the adapter records, so
    /// hand-written deliveries would prove nothing here.
    fn hook_losses(
        provider: Provider,
        matcher: Option<&str>,
        fail_closed: bool,
    ) -> Vec<(SettingKey, Option<FileKind>)> {
        hook_report(
            provider,
            ON_TOOLS,
            matcher,
            None,
            fail_closed,
            &McpServers::new(),
        )
        .0
    }

    /// [`hook_losses`] for a hook on `events` that may set `mcp`, with the tools
    /// dropped by config.
    fn hook_report(
        provider: Provider,
        events: &[HookEvent],
        matcher: Option<&str>,
        mcp: Option<&[(&str, McpTools)]>,
        fail_closed: bool,
        servers: &McpServers,
    ) -> (Vec<(SettingKey, Option<FileKind>)>, Vec<ConfigDrop>) {
        let table = mcp.map(|table| {
            table
                .iter()
                .map(|(server, tools)| {
                    let tools = tools.clone();
                    ((*server).to_owned(), McpGrant { tools })
                })
                .collect()
        });
        let specs = [Spec::Hook(HookSpec {
            path: "/tmp/hooks.toml".into(),
            frontmatter: HookFrontmatter {
                id: "guard".to_owned(),
                events: events.to_vec(),
                script: "scripts/guard.sh".into(),
                matcher: matcher.map(str::to_owned),
                mcp: table,
                timeout: None,
                fail_closed,
                description: None,
                tags: None,
                providers: None,
                args: None,
            },
            body: String::new(),
            supporting_files: IndexMap::new(),
        })];
        let presets = presets();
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
        let output = provider.adapter().compile(&specs, &ctx).expect("compile");
        let deliveries = std::collections::HashMap::from([(provider, output.deliveries)]);
        let (losses, drops, _) = derive_losses(
            &specs,
            &presets,
            servers,
            &[provider],
            &output.files,
            &deliveries,
        );
        let losses = losses
            .iter()
            .map(|l| (l.setting().clone(), l.kind()))
            .collect();
        (losses, drops.into_iter().collect())
    }

    fn fail_closed_losses(provider: Provider) -> Vec<(SettingKey, Option<FileKind>)> {
        hook_losses(provider, None, true)
    }

    fn matcher_losses(provider: Provider, matcher: &str) -> Vec<(SettingKey, Option<FileKind>)> {
        hook_losses(provider, Some(matcher), false)
    }

    #[test]
    fn test_fail_closed_is_delivered_on_claude() {
        assert_eq!(fail_closed_losses(Provider::Claude), []);
    }

    #[test]
    fn test_fail_closed_is_lost_on_cursor() {
        assert_eq!(
            fail_closed_losses(Provider::Cursor),
            [(SettingKey::FailClosed, Some(FileKind::Hooks))]
        );
    }

    /// `OpenCode` emits no hooks, so the whole spec is the loss, and naming
    /// the setting beside it would be noise.
    #[test]
    fn test_fail_closed_on_a_provider_with_no_hooks_loses_only_body() {
        assert_eq!(
            fail_closed_losses(Provider::OpenCode),
            [(SettingKey::Body, None)]
        );
    }

    #[test]
    fn test_matched_tool_is_delivered_on_claude() {
        assert_eq!(matcher_losses(Provider::Claude, "question"), []);
    }

    #[test]
    fn test_only_matched_tool_without_a_name_loses_the_hook_and_the_tool() {
        assert_eq!(
            matcher_losses(Provider::Cursor, "question"),
            [
                (SettingKey::Body, None),
                (
                    SettingKey::Matcher("question".to_owned()),
                    Some(FileKind::Hooks)
                ),
            ]
        );
    }

    #[test]
    fn test_matched_tool_without_a_name_is_lost_beside_a_named_one() {
        assert_eq!(
            matcher_losses(Provider::Cursor, "shell|question"),
            [(
                SettingKey::Matcher("question".to_owned()),
                Some(FileKind::Hooks)
            )]
        );
    }

    /// A hook left with no entry blocks nothing, so its `fail_closed` is not
    /// reported beside it, whether the provider carries the setting or not.
    #[test]
    fn test_fail_closed_is_reported_only_for_a_hook_with_an_entry() {
        let no_entry = |token: &str| {
            [
                (SettingKey::Body, None),
                (SettingKey::Matcher(token.to_owned()), Some(FileKind::Hooks)),
            ]
        };
        assert_eq!(
            hook_losses(Provider::Claude, Some("MCP:create"), true),
            no_entry("MCP:create")
        );
        assert_eq!(
            hook_losses(Provider::Cursor, Some("question"), true),
            no_entry("question")
        );
        assert_eq!(
            hook_losses(Provider::Cursor, Some("MCP:create"), true),
            [(SettingKey::FailClosed, Some(FileKind::Hooks))]
        );
    }

    #[test]
    fn test_a_provider_s_own_mcp_name_is_lost_only_on_the_other_provider() {
        assert_eq!(
            matcher_losses(Provider::Claude, "shell|mcp__quip__search"),
            []
        );
        assert_eq!(
            matcher_losses(Provider::Cursor, "shell|mcp__quip__search"),
            [(
                SettingKey::Matcher("mcp__quip__search".to_owned()),
                Some(FileKind::Hooks)
            )]
        );
    }

    fn listed(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    /// One server, `s`, whose `false` tools are `withheld` on every provider that
    /// runs hooks, beside a `kept` one.
    fn withholding(withheld: &[&str]) -> McpServers {
        let names: McpToolNames = withheld
            .iter()
            .map(|tool| ((*tool).to_owned(), McpToolName::Absent))
            .chain([("kept".to_owned(), McpToolName::Real("kept".to_owned()))])
            .collect();
        McpServers::from([(
            "s".to_owned(),
            McpServer {
                claude: Some(ClaudeMcpServer {
                    tool_names: Some(names.clone()),
                    ..ClaudeMcpServer::default()
                }),
                cursor: Some(CursorMcpServer {
                    tool_names: Some(names),
                    ..CursorMcpServer::default()
                }),
                opencode: None,
            },
        )])
    }

    #[test]
    fn test_a_false_tool_of_a_hook_is_a_config_drop_and_no_loss() {
        for provider in [Provider::Claude, Provider::Cursor] {
            let (losses, drops) = hook_report(
                provider,
                ON_TOOLS,
                None,
                Some(&[("s", listed(&["kept", "gone"]))]),
                false,
                &withholding(&["gone"]),
            );
            assert_eq!(losses, [], "{provider}");
            assert_eq!(
                drops,
                [ConfigDrop::for_test(
                    provider,
                    "s",
                    "gone",
                    FileKind::Hooks,
                    "hook",
                    "guard"
                )]
            );
        }
    }

    /// With every tool withheld the hook has no entry, so its lost content is
    /// reported and its `fail_closed` is not.
    #[test]
    fn test_a_hook_whose_tools_are_all_false_loses_only_body() {
        for provider in [Provider::Claude, Provider::Cursor] {
            let (losses, drops) = hook_report(
                provider,
                ON_TOOLS,
                None,
                Some(&[("s", listed(&["gone", "lost"]))]),
                true,
                &withholding(&["gone", "lost"]),
            );
            assert_eq!(losses, [(SettingKey::Body, None)], "{provider}");
            let tools: Vec<&str> = drops.iter().map(ConfigDrop::tool).collect();
            assert_eq!(tools, ["gone", "lost"], "{provider}");
        }
    }

    #[test]
    fn test_a_hook_s_mcp_table_on_a_provider_with_no_hooks_loses_only_body() {
        let (losses, drops) = hook_report(
            Provider::OpenCode,
            ON_TOOLS,
            None,
            Some(&[("s", listed(&["kept", "gone"]))]),
            false,
            &withholding(&["gone"]),
        );
        assert_eq!(losses, [(SettingKey::Body, None)]);
        assert_eq!(drops, []);
    }

    #[test]
    fn test_a_whole_server_is_lost_where_hooks_cannot_select_one() {
        let servers = McpServers::from([
            ("quip".to_owned(), McpServer::default()),
            ("whole".to_owned(), McpServer::default()),
        ]);
        let lost_server = (SettingKey::Mcp("whole".to_owned()), Some(FileKind::Hooks));
        let beside_a_tool = [("quip", listed(&["create"])), ("whole", McpTools::All)];
        let alone = [("whole", McpTools::All)];
        for (table, on_cursor) in [
            (&beside_a_tool[..], vec![lost_server.clone()]),
            (&alone[..], vec![(SettingKey::Body, None), lost_server]),
        ] {
            let losses =
                |provider| hook_report(provider, ON_TOOLS, None, Some(table), false, &servers).0;
            assert_eq!(losses(Provider::Cursor), on_cursor);
            assert_eq!(losses(Provider::Claude), []);
        }
    }

    #[test]
    fn test_a_subagent_type_is_lost_where_the_provider_has_no_such_subagent() {
        let body = (SettingKey::Body, None);
        let plan = (
            SettingKey::Matcher("plan".to_owned()),
            Some(FileKind::Hooks),
        );
        for (provider, matcher, expected) in [
            (Provider::Cursor, "plan", vec![body.clone(), plan.clone()]),
            (Provider::Cursor, "general|plan", vec![plan]),
            (Provider::Claude, "general|explore|plan", vec![]),
            (Provider::OpenCode, "plan", vec![body]),
        ] {
            let (losses, drops) = hook_report(
                provider,
                &[HookEvent::SubagentStart],
                Some(matcher),
                None,
                false,
                &McpServers::new(),
            );
            assert_eq!(losses, expected, "{provider}: {matcher}");
            assert_eq!(drops, [], "{provider}: {matcher}");
        }
    }

    /// Each lost name passes through, as written, on the event of the other
    /// kind, and is still lost on its own.
    #[test]
    fn test_a_name_is_lost_on_its_own_kind_of_event_alone() {
        let (losses, _) = hook_report(
            Provider::Cursor,
            &[HookEvent::SubagentStart, HookEvent::PreToolUse],
            Some("shell|plan|question"),
            None,
            false,
            &McpServers::new(),
        );
        let lost = |name: &str| (SettingKey::Matcher(name.to_owned()), Some(FileKind::Hooks));
        assert_eq!(losses, [lost("plan"), lost("question")]);
    }

    /// As with `fail_closed`, a provider with no hooks loses only the hook.
    #[test]
    fn test_matched_tool_on_a_provider_with_no_hooks_loses_only_body() {
        assert_eq!(
            matcher_losses(Provider::OpenCode, "question"),
            [(SettingKey::Body, None)]
        );
    }
}

#[cfg(test)]
mod ignored_answers_tests {
    use std::collections::HashMap;

    use indexmap::IndexMap;

    use super::{IgnoredAnswers, IgnoredBy, ignored_answers};
    use crate::adapters::Delivery;
    use crate::plan::FileKind;
    use crate::provider::Provider;
    use crate::setting::SettingKey;
    use crate::spec::{HookEvent, HookFrontmatter, HookSpec, Spec};

    const BOTH: &[Provider] = &[Provider::Claude, Provider::Cursor];
    const CLAUDE: &[Provider] = &[Provider::Claude];
    const CURSOR: &[Provider] = &[Provider::Cursor];

    fn hook(id: &str, events: &[HookEvent], providers: &[Provider]) -> Spec {
        Spec::Hook(HookSpec {
            path: "/tmp/hooks.toml".into(),
            frontmatter: HookFrontmatter {
                id: id.to_owned(),
                events: events.to_vec(),
                script: "scripts/noop.sh".into(),
                matcher: None,
                mcp: None,
                timeout: None,
                fail_closed: false,
                description: None,
                tags: None,
                providers: Some(providers.to_vec()),
                args: None,
            },
            body: String::new(),
            supporting_files: IndexMap::new(),
        })
    }

    /// What is reported for `hooks`, each given as its event, its `providers`
    /// list, and the providers it has an entry on.
    fn report(hooks: &[(HookEvent, &[Provider], &[Provider])]) -> Vec<IgnoredAnswers> {
        let mut specs = Vec::new();
        let mut deliveries: HashMap<Provider, Vec<Delivery>> = HashMap::new();
        for (index, (event, listed, registered)) in hooks.iter().enumerate() {
            let id = format!("hook-{index}");
            specs.push(hook(&id, &[*event], listed));
            for provider in *registered {
                deliveries
                    .entry(*provider)
                    .or_default()
                    .push(Delivery::for_test(&id, SettingKey::Body, FileKind::Hooks));
            }
        }
        let targets = [Provider::Claude, Provider::Cursor, Provider::OpenCode];
        ignored_answers(&specs, &targets, &deliveries)
    }

    /// The same for one hook with an entry on every provider it lists.
    fn report_one(event: HookEvent, providers: &[Provider]) -> Vec<IgnoredAnswers> {
        report(&[(event, providers, providers)])
    }

    fn both_ignored(provider: Provider) -> IgnoredBy {
        IgnoredBy {
            provider,
            deny: true,
            context: true,
        }
    }

    #[test]
    fn test_session_end_names_every_provider_the_hook_reaches() {
        for providers in [CLAUDE, CURSOR, BOTH] {
            assert_eq!(
                report_one(HookEvent::SessionEnd, providers),
                [IgnoredAnswers::for_test(
                    HookEvent::SessionEnd,
                    providers.iter().copied().map(both_ignored).collect(),
                )],
                "{providers:?}"
            );
        }
    }

    #[test]
    fn test_events_only_cursor_ignores_name_cursor_alone() {
        for event in [HookEvent::PreCompact, HookEvent::SubagentStop] {
            for providers in [CURSOR, BOTH] {
                assert_eq!(
                    report_one(event, providers),
                    [IgnoredAnswers::for_test(
                        event,
                        vec![both_ignored(Provider::Cursor)]
                    )],
                    "{event:?} to {providers:?}"
                );
            }
            assert_eq!(report_one(event, CLAUDE), [], "{event:?}");
        }
    }

    /// Each provider acts on the answer the other ignores, so the difference
    /// matters only to a hook that reaches both.
    #[test]
    fn test_subagent_start_is_reported_only_when_the_hook_reaches_both() {
        assert_eq!(
            report_one(HookEvent::SubagentStart, BOTH),
            [IgnoredAnswers::for_test(
                HookEvent::SubagentStart,
                vec![
                    IgnoredBy {
                        provider: Provider::Claude,
                        deny: true,
                        context: false,
                    },
                    IgnoredBy {
                        provider: Provider::Cursor,
                        deny: false,
                        context: true,
                    },
                ],
            )]
        );
        assert_eq!(report_one(HookEvent::SubagentStart, CLAUDE), []);
        assert_eq!(report_one(HookEvent::SubagentStart, CURSOR), []);
    }

    #[test]
    fn test_events_with_no_likely_problem_are_not_reported() {
        for event in [
            HookEvent::Stop,
            HookEvent::SessionStart,
            HookEvent::PreToolUse,
            HookEvent::UserPromptSubmit,
        ] {
            assert_eq!(report_one(event, BOTH), [], "{event:?}");
        }
    }

    #[test]
    fn test_hooks_on_one_event_share_an_entry() {
        assert_eq!(
            report(&[
                (HookEvent::SessionEnd, CURSOR, CURSOR),
                (HookEvent::SessionEnd, CLAUDE, CLAUDE),
            ]),
            [IgnoredAnswers::for_test(
                HookEvent::SessionEnd,
                BOTH.iter().copied().map(both_ignored).collect(),
            )]
        );
    }

    /// Two hooks that each reach one provider have no difference to report,
    /// even when together they reach both.
    #[test]
    fn test_hooks_are_compared_one_at_a_time() {
        assert_eq!(
            report(&[
                (HookEvent::SubagentStart, CLAUDE, CLAUDE),
                (HookEvent::SubagentStart, CURSOR, CURSOR),
            ]),
            []
        );
    }

    #[test]
    fn test_every_event_of_a_hook_is_judged() {
        let specs = [hook(
            "h",
            &[
                HookEvent::Stop,
                HookEvent::PreCompact,
                HookEvent::SessionEnd,
            ],
            CURSOR,
        )];
        let deliveries = HashMap::from([(
            Provider::Cursor,
            vec![Delivery::for_test("h", SettingKey::Body, FileKind::Hooks)],
        )]);
        let events: Vec<HookEvent> = ignored_answers(&specs, CURSOR, &deliveries)
            .iter()
            .map(IgnoredAnswers::event)
            .collect();
        assert_eq!(events, [HookEvent::SessionEnd, HookEvent::PreCompact]);
    }

    #[test]
    fn test_entries_follow_event_order_rather_than_hook_order() {
        let events: Vec<HookEvent> = report(&[
            (HookEvent::SubagentStop, BOTH, BOTH),
            (HookEvent::PreCompact, BOTH, BOTH),
            (HookEvent::SessionEnd, BOTH, BOTH),
        ])
        .iter()
        .map(IgnoredAnswers::event)
        .collect();
        assert_eq!(
            events,
            [
                HookEvent::SessionEnd,
                HookEvent::PreCompact,
                HookEvent::SubagentStop,
            ]
        );
    }

    #[test]
    fn test_a_listed_provider_with_no_entry_is_left_out() {
        assert_eq!(report(&[(HookEvent::SubagentStart, BOTH, CLAUDE)]), []);
        assert_eq!(
            report(&[(HookEvent::SessionEnd, BOTH, CLAUDE)]),
            [IgnoredAnswers::for_test(
                HookEvent::SessionEnd,
                vec![both_ignored(Provider::Claude)],
            )]
        );
    }

    #[test]
    fn test_a_provider_with_no_hooks_adds_nothing() {
        let everywhere = &[Provider::Claude, Provider::Cursor, Provider::OpenCode];
        for event in [HookEvent::SessionEnd, HookEvent::SubagentStart] {
            assert_eq!(
                report(&[(event, everywhere, everywhere)]),
                report_one(event, BOTH),
                "{event:?}"
            );
        }
        assert_eq!(report_one(HookEvent::SessionEnd, &[Provider::OpenCode]), []);
    }

    #[test]
    fn test_message_puts_providers_that_ignore_the_same_answers_in_one_clause() {
        let ignores = |provider, deny| IgnoredBy {
            provider,
            deny,
            context: !deny,
        };
        let answers = IgnoredAnswers::for_test(
            HookEvent::Stop,
            vec![
                ignores(Provider::Claude, true),
                ignores(Provider::Cursor, false),
                ignores(Provider::OpenCode, true),
            ],
        );
        assert_eq!(
            answers.message(),
            "Claude and OpenCode ignore a `stop` hook's deny, and Cursor ignores its added context. See docs/hooks-canonical.md#what-each-answer-does-by-event."
        );
    }

    #[test]
    fn test_messages() {
        let lines: Vec<String> = report(&[
            (HookEvent::SessionEnd, BOTH, BOTH),
            (HookEvent::PreCompact, BOTH, BOTH),
            (HookEvent::SubagentStart, BOTH, BOTH),
            (HookEvent::SubagentStop, BOTH, BOTH),
        ])
        .iter()
        .map(IgnoredAnswers::message)
        .collect();
        assert_eq!(
            lines,
            [
                "Claude and Cursor ignore a `session_end` hook's deny and added context. See docs/hooks-canonical.md#what-each-answer-does-by-event.",
                "Cursor ignores a `pre_compact` hook's deny and added context. See docs/hooks-canonical.md#what-each-answer-does-by-event.",
                "Claude ignores a `subagent_start` hook's deny, and Cursor ignores its added context. See docs/hooks-canonical.md#what-each-answer-does-by-event.",
                "Cursor ignores a `subagent_stop` hook's deny and added context. See docs/hooks-canonical.md#what-each-answer-does-by-event.",
            ]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parity_warning_session_start_message() {
        // The text was transplanted verbatim from the removed
        // `CompileWarning::SessionStartAsymmetry` arm; assert it directly so
        // the string is not pinned only through integration-level stderr.
        assert!(
            ParityWarning::SessionStart
                .message()
                .contains("session_start asymmetry")
        );
    }

    #[test]
    fn test_content_prefix_returns_explicit_value() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_owned()),
            content_prefix: Some("tw:".to_owned()),
            ..AdapterConfig::default()
        };
        assert_eq!(cfg.content_prefix(), Some("tw:".to_owned()));
    }

    #[test]
    fn test_content_prefix_falls_back_to_prefix_with_hyphen() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_owned()),
            ..AdapterConfig::default()
        };
        assert_eq!(cfg.content_prefix(), Some("tw-".to_owned()));
    }

    #[test]
    fn test_content_prefix_returns_none_when_both_none() {
        let cfg = AdapterConfig::default();
        assert_eq!(cfg.content_prefix(), None);
    }

    #[test]
    fn test_file_prefix_unaffected_by_content_prefix() {
        let cfg = AdapterConfig {
            prefix: Some("tw".to_owned()),
            content_prefix: Some("tw:".to_owned()),
            ..AdapterConfig::default()
        };
        assert_eq!(cfg.file_prefix(), Some("tw-".to_owned()));
    }
}
