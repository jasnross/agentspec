use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::adapters::{Adapter, CompileCtx, Degradation, Delivery, SyncDestinationMode};
use crate::declarations::Declarations;
use crate::mcp::{McpServers, resolve_named_tools};
use crate::plan::{FileKind, ForwardPatch};
use crate::presets::ProviderPresetsMap;
use crate::provider::Provider;
use crate::setting::{SettingKey, SettingKind};
use crate::spec::{HookEvent, McpGrant, McpTools, Spec, ToolFrontmatter};
use crate::specs::ValidatedSpecs;
use crate::templating::{SpecAdmission, TemplateContext, Templating, resolve_fragments};

/// Per-provider configuration passed to adapters at compile time.
///
/// Adapters use this to apply prefix/strip transforms to output paths and
/// frontmatter fields. When `None` is passed, adapters produce canonical
/// (unprefixed, unstripped) output.
#[derive(Clone, Debug, Default)]
pub struct AdapterConfig {
    /// Namespace prefix for file paths and frontmatter names.
    pub prefix: Option<String>,
    /// Literal prefix for content/model-facing names (e.g., `"tw:"` → `"tw:{id}"`).
    /// When `None`, `content_prefix()` falls back to `"{prefix}-"`.
    pub content_prefix: Option<String>,
    /// Plugin manifest fields supplied by the binary's `SyncTargetConfig`.
    ///
    /// `Some(_)` only when the user configured `mode = "plugin"` with at least
    /// `plugin-name` set. The Claude adapter emits `.claude-plugin/plugin.json`
    /// from this struct when `ctx.mode == SyncDestinationMode::Plugin` and this
    /// is `Some`; Cursor's `.cursor-plugin/plugin.json` is conditional on the
    /// same predicate, with absence meaning "no manifest file emitted".
    pub plugin_manifest: Option<PluginManifest>,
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
    /// The canonical tools `matcher` carries. A `Matcher` delivery is recorded
    /// from each.
    pub matched_tools: Vec<ToolFrontmatter>,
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
    /// against `Hooks` for a hook's `fail_closed` and each tool its `matcher`
    /// names, so every such loss names one. A `Body` loss means the adapter emitted
    /// nothing for this spec, so there is no kind to name — the renderer reads
    /// `spec_type` instead.
    kind: Option<FileKind>,
    /// Sorted on ahead of `spec_id` so a `Body` group stays contiguous by spec
    /// type, which is the population that group is counted against.
    spec_type: &'static str,
    spec_id: String,
    /// True when every spec holding this intent lost it, so the renderer
    /// collapses the group to one counted line. A `Matcher` group is never
    /// collapsed, since a counted line would not say which hook does nothing.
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

/// A granted tool that a `false` entry in `[mcp.<server>.<provider>]
/// tool-names` withheld from a file kind that carries MCP grants.
///
/// Derived in [`intents`] from the same resolver the adapters emit grants
/// through, so the tools dropped here and the ids an adapter omitted cannot
/// disagree. It is not a [`Loss`]: it names a share of configured intent the
/// author's own config withheld, which is why the subtraction never sees it.
/// The constructor is private to this module.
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

/// Diagnostics surfaced from the compile stage.
///
/// Five channels, split by who originates them. `losses` records values an
/// author configured that reached no generated file; each is derived here by
/// subtracting what the adapters recorded delivering from what the author
/// configured, so no adapter constructs one. `config_drops` records granted
/// tools a `false` entry in `tool-names` withheld, split off configured intent
/// here before the subtraction. `spec_limits` records specs a `providers`
/// list keeps from a provider, which the subtraction never sees either.
/// `degradations` records provider limitations — facts about a provider
/// runtime acting on bytes agentspec delivered successfully — each
/// constructed by the adapter making the claim and drained here. `parity`
/// records disagreements across the active provider set, which no single
/// adapter can compute.
///
/// Every field is private, and none of `Loss`, `ConfigDrop`, `SpecLimit`, and
/// `Degradation` has a pipeline constructor reachable from outside its own
/// module, so no code path can append to the wrong channel.
#[derive(Debug, Default)]
pub struct CompileDiagnostics {
    losses: Vec<Loss>,
    config_drops: Vec<ConfigDrop>,
    spec_limits: Vec<SpecLimit>,
    degradations: Vec<Degradation>,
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
/// A hook's `fail_closed`, and each canonical tool its `matcher` names, are the
/// exceptions to both: a hook owns no file, so these intents are raised against
/// `Hooks` on any provider that emits hooks.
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
) -> (Vec<Intent>, Vec<ConfigDrop>) {
    let adapter = provider.adapter();
    let mut out = Vec::new();
    let mut drops = Vec::new();
    for spec in specs.iter().filter(|s| s.admits(provider)) {
        let id = spec.id();
        out.push((id.to_owned(), SettingKey::Body, None));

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
            if hook.frontmatter.fail_closed {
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
                let intent = (id.to_owned(), SettingKey::Mcp(server.clone()), Some(kind));
                // Resolve only where this provider writes the grant.
                // Validation requires map coverage only there
                // (`validate_mcp_tool_coverage`), so a map on a kind that
                // writes no grant may lack a granted tool, and resolving it
                // would trip `real_tool_name`'s unmapped-key check.
                let named = match tools {
                    McpTools::Named(named)
                        if adapter.carriable(kind).contains(&SettingKind::Mcp) =>
                    {
                        named
                    }
                    McpTools::Named(_) | McpTools::All => {
                        out.push(intent);
                        continue;
                    }
                };
                let names = servers
                    .get(server)
                    .and_then(|declaration| adapter.mcp_tool_names(declaration));
                let resolved = resolve_named_tools(names, named);
                drops.extend(resolved.dropped.iter().map(|tool| ConfigDrop {
                    provider,
                    server: server.clone(),
                    tool: (*tool).to_owned(),
                    kind,
                    spec_type: spec.spec_type(),
                    spec_id: id.to_owned(),
                }));
                if !resolved.real.is_empty() {
                    out.push(intent);
                }
            }
        }
    }
    (out, drops)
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

        let (raised, drops) = intents(specs, provider, presets, servers, files);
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
            // cannot reach this check either. `FailClosed` is raised on the
            // spec alone, and holds because every hook spec reaches
            // `build_emitted_hook_entries`: loading rejects empty `events`, and
            // `intents` raises nothing for a hook its `providers` list keeps
            // from this provider. That function drops an entry only when its
            // matcher keeps no tool, and the provider that declares
            // `FailClosed` names every canonical tool, so none of its entries
            // is dropped. `Matcher` is the one declared setting that may still
            // be lost: a provider that carries matchers may have no name for a
            // tool, which `unnamed_tool` allows for.
            // `test_carriable_agrees_with_carried` checks the weaker
            // existential claim (some spec delivered each declared setting),
            // so it narrows this rather than proving it; a future adapter that
            // gates a declared field on a predicate narrower than the one
            // raising its intent would trip this assert, which is the intended
            // signal.
            //
            // A `Body` loss carries `kind: None` and is exempt by construction.
            let declared = kind.is_some_and(|k| adapter.carriable(k).contains(&setting.kind()));
            let unnamed_tool = matches!(
                setting,
                SettingKey::Matcher(tool)
                    if tool
                        .parse::<ToolFrontmatter>()
                        .is_ok_and(|tool| adapter.matcher_tool_names(&tool).is_empty())
            );
            debug_assert!(
                !declared || unnamed_tool,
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
/// adapter reported for inputs it could not honor, and the cross-provider
/// `ParityWarning` gates that only the full active provider set can evaluate.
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

    // Cross-provider parity warning. Evaluated after the per-provider compile
    // loop so the active provider set is fully known — this is the one
    // diagnostic no single adapter can compute, because it compares adapters
    // against each other rather than describing any one of them.
    //
    // The other two channels arrive differently: a `Degradation` is pushed by
    // the adapter making the claim, and a `Loss` is derived by subtraction
    // above. `compile_specs` has no reachable constructor for a `Degradation`,
    // so it cannot rediscover one by re-scanning specs here.
    //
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
            // `(provider, kind, subject)` for degradations.
            losses: losses.into_iter().collect(),
            config_drops: config_drops.into_iter().collect(),
            spec_limits: spec_limits.into_iter().collect(),
            degradations: degradations.into_iter().collect(),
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
    use crate::mcp::{McpServer, McpServers, McpToolName, McpToolNames, OpenCodeMcpServer};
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

    /// What one provider loses of a hook, through its real adapter: whether a
    /// setting is lost depends on what the adapter records, so hand-written
    /// deliveries would prove nothing here.
    fn hook_losses(
        provider: Provider,
        matcher: Option<&str>,
        fail_closed: bool,
    ) -> Vec<(SettingKey, Option<FileKind>)> {
        let specs = [Spec::Hook(HookSpec {
            path: "/tmp/hooks.toml".into(),
            frontmatter: HookFrontmatter {
                id: "guard".to_owned(),
                events: vec![HookEvent::PreToolUse],
                script: "scripts/guard.sh".into(),
                matcher: matcher.map(str::to_owned),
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
        let servers = McpServers::new();
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Compile,
            home: Path::new("/tmp/home"),
            cwd: Path::new("/tmp/cwd"),
            target_dir: None,
            presets: &presets,
            mcp_servers: &servers,
            adapter_config: None,
            overwrite: false,
        };
        let output = provider.adapter().compile(&specs, &ctx).expect("compile");
        let deliveries = std::collections::HashMap::from([(provider, output.deliveries)]);
        let (losses, _, _) = derive_losses(
            &specs,
            &presets,
            &servers,
            &[provider],
            &output.files,
            &deliveries,
        );
        losses
            .iter()
            .map(|l| (l.setting().clone(), l.kind()))
            .collect()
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
