//! Provider adapter trait.
//!
//! Every provider-specific decision (file paths, frontmatter shapes, hook JSON
//! layout, post-write patchers) lives behind the [`Adapter`] trait. Non-adapter
//! modules dispatch through `Provider::adapter()` exclusively — see
//! `.claude/rules/provider-logic-in-adapters.md`.

mod claude;
mod cursor;
mod hook_compile;
mod hooks_helpers;
mod opencode;

use std::path::{Path, PathBuf};

use anyhow::Result;
pub use claude::ClaudeAdapter;
pub use cursor::CursorAdapter;
pub use hook_compile::kept_matcher;
pub use opencode::OpenCodeAdapter;
use strum::VariantArray;

use crate::compile::{AdapterConfig, EmittedHookEntry, GeneratedFile, HookEmitMode};
use crate::declarations::Declarations;
use crate::hooks_canonical::answer_route::AnswerRoute;
use crate::hooks_canonical::mcp_selection::McpCandidate;
use crate::mcp::{BundledMcpServer, McpServer, McpServers, McpToolNames};
use crate::plan::{FileKind, ForwardPatch, ReversePatch, expand_tilde};
use crate::presets::ProviderPresetsMap;
use crate::provider::Provider;
use crate::setting::{SettingKey, SettingKind};
use crate::spec::{HookEvent, HookSpec, McpTools, Spec, SubagentType, ToolFrontmatter};

/// Library-side mirror of the binary's `SyncMode`.
///
/// Defined here (with no clap or serde derives) so trait methods can stay in
/// the library while the binary owns the CLI/config-loading parts of
/// `SyncMode`. The binary translates at the boundary, paralleling the existing
/// `SyncMode → HookEmitMode` translation in `src/config.rs`.
///
/// Carries one more variant than the binary's `SyncMode` by design: `Compile`
/// is internal-only (the canonical mode for the `agentspec compile` command)
/// and is never reachable from TOML. `Plugin` is the public sync-target mode
/// that drives plugin-tier emission (provider plugin manifest +
/// provider-anchored hook commands).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncDestinationMode {
    User,
    Project,
    /// Plugin distribution mode — emits a self-contained tree with a
    /// provider-appropriate manifest under `<dest>/<provider-plugin-dir>/plugin.json`.
    Plugin,
    /// Compile-command default — internal-only, used by `agentspec compile`
    /// to produce canonical provider-config-dir-agnostic output under
    /// `generated/<provider>/`. Not reachable from TOML.
    Compile,
}

/// Whether `token`, one alternative of a hook's `matcher`, is some provider's
/// own spelling of an MCP tool or of a pattern over MCP tools.
pub(crate) fn is_provider_mcp_name(token: &str) -> bool {
    Provider::VARIANTS
        .iter()
        .any(|provider| provider.adapter().spells_mcp_tool(token))
}

pub(crate) fn resolve_config_dir(
    mode: SyncDestinationMode,
    target_dir: Option<&Path>,
    home: &Path,
    cwd: &Path,
    home_dotdir: &Path,
    project_dotdir: &Path,
) -> PathBuf {
    match mode {
        SyncDestinationMode::User => home.join(home_dotdir),
        SyncDestinationMode::Project => target_dir.map_or_else(
            || cwd.join(project_dotdir),
            |d| {
                let base = d
                    .to_str()
                    .map_or_else(|| d.to_path_buf(), |s| expand_tilde(s, home));
                base.join(project_dotdir)
            },
        ),
        SyncDestinationMode::Plugin | SyncDestinationMode::Compile => target_dir.map_or_else(
            || home.join(home_dotdir),
            |d| {
                d.to_str()
                    .map_or_else(|| d.to_path_buf(), |s| expand_tilde(s, home))
            },
        ),
    }
}

impl SyncDestinationMode {
    /// Map to the `HookEmitMode` that controls per-provider hook emission
    /// shape. User/Project map to merged-mode patches; Plugin and Compile
    /// both map to a self-contained `hooks/hooks.json` bundle.
    ///
    /// This collapses the previous binary-side `SyncMode → HookEmitMode`
    /// translation into a library-side method so adapters can derive their
    /// emit mode directly from `CompileCtx.mode` without threading
    /// `AdapterConfig.hook_emit_mode` through.
    pub fn to_hook_emit_mode(self) -> HookEmitMode {
        match self {
            Self::User => HookEmitMode::MergedUser,
            Self::Project => HookEmitMode::MergedProject,
            Self::Plugin | Self::Compile => HookEmitMode::Bundled,
        }
    }
}

/// Outcome of a per-provider tidy. The provider's tidy closure mutates the
/// supplied top-level `CstObject` in place via `jsonc-parser`'s
/// interior-mutability API and reports (a) how many user-authored entries
/// survived (for the existing summary line) and (b) whether the file is
/// effectively empty per the provider's predicate, which drives the
/// delete-on-empty branch in the generic shell.
#[derive(Debug)]
pub struct TidyOutcome {
    pub user_entries_remaining: usize,
    pub file_should_be_deleted: bool,
}

/// Per-provider context passed to `Adapter::compile`.
///
/// Carries everything `compile` needs that isn't the spec list itself. The
/// orchestrator constructs one `CompileCtx` per `(provider, target)` and hands
/// it to the adapter. Adapters use it to compute output paths, apply prefix
/// transforms, and resolve presets — without each piece of state needing a
/// dedicated trait method.
#[derive(Debug)]
pub struct CompileCtx<'a> {
    /// Library-side mirror of the binary's `SyncMode`. For the `compile`
    /// command path (no sync target), the binary supplies a default of
    /// `SyncDestinationMode::Compile` with `target_dir: None`.
    pub mode: SyncDestinationMode,
    /// Effective home directory (for User-mode dest resolution).
    pub home: &'a Path,
    /// Effective current working directory (for Project-mode dest resolution).
    pub cwd: &'a Path,
    /// Explicit destination directory. Set when `mode` is `Plugin`, `Compile`,
    /// or `Project` with a custom `dir`; `None` for `User` mode and default
    /// `Project` mode.
    pub target_dir: Option<&'a Path>,
    /// Preset library — adapters consume per-provider presets when applying
    /// frontmatter transforms.
    pub presets: &'a ProviderPresetsMap,
    /// Declared MCP servers — adapters resolve each `capabilities.mcp` grant's
    /// logical server name, and each server of a hook's `mcp` table, to their
    /// provider's registration when composing tool ids and matchers.
    pub mcp_servers: &'a McpServers,
    /// Per-provider `AdapterConfig` for prefix/strip transforms, which also says
    /// how the project ships to the provider. `None` means "use canonical
    /// (unprefixed) defaults" — the same convention as today's `AdapterConfig`
    /// parameter.
    pub adapter_config: Option<&'a AdapterConfig>,
    /// `--force` flag from the sync target; controls whether forward patches
    /// may replace user-authored non-object/non-array values rather than
    /// erroring. `false` for the `compile` command path.
    pub overwrite: bool,
}

/// Per-provider context for `Adapter::removal_patches`.
///
/// Narrower than `CompileCtx` because the remove path identifies owned
/// entries via on-disk `_agentspec_id` sentinels (no spec input → no preset
/// or prefix transforms apply).
#[derive(Debug)]
pub struct RemoveCtx<'a> {
    pub mode: SyncDestinationMode,
    pub home: &'a Path,
    pub cwd: &'a Path,
    pub target_dir: Option<&'a Path>,
}

/// What an adapter's `compile` step returns.
///
/// `files` carries every file the adapter produces (markdown specs plus any
/// hook scripts and bundled `hooks.json` in Bundled mode). `patches` carries
/// the forward-direction post-write patches to apply after files land —
/// Claude/Cursor settings merges, `OpenCode` instructions registration, etc.
/// `dest_root` is the adapter-computed sync-mode destination root that
/// downstream `sync_plan` uses to anchor each `(provider, kind)`
/// `ManifestTrackedWrite`. `degradations` carries this adapter's claims about
/// its provider's runtime, and `deliveries` the record of what it carried.
#[derive(Debug)]
pub struct AdapterOutput {
    pub files: Vec<GeneratedFile>,
    pub patches: Vec<Box<dyn ForwardPatch>>,
    pub dest_root: PathBuf,
    /// Provider limitations this adapter claims — facts about its provider's
    /// runtime acting on bytes agentspec delivered successfully, not values
    /// the adapter failed to carry. `compile_specs` drains these; it cannot
    /// construct one.
    pub degradations: Vec<Degradation>,
    /// The record of what this adapter carried: one entry per setting that
    /// landed in an emitted file. An adapter asserts nothing here about what
    /// it dropped — only about what it delivered.
    ///
    /// `compile_specs` collects these per provider and subtracts them from
    /// the set of settings the author configured; the remainder is the losses
    /// it reports.
    pub deliveries: Vec<Delivery>,
}

/// One adapter carried one setting for one spec into one emitted file.
///
/// Constructed only by adapter implementations and the hook synthesis helper,
/// from the point where the value is handed to a `GeneratedFile`. The
/// orchestrator subtracts these; it cannot build one.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Delivery {
    spec_id: String,
    setting: SettingKey,
    /// The kind of the file the setting landed in. Part of the subtraction
    /// key, so a `model` delivered into an `OpenCode` command file does not
    /// satisfy the same spec's skill-file intent. Also what lets
    /// `test_carriable_agrees_with_carried` check a declaration against a
    /// recording per file kind rather than per provider.
    kind: FileKind,
    /// Relative to the provider's dest root. For a delivery recorded off a
    /// `GeneratedFile`, this is that file's path. For a hook registration
    /// under merged emit mode it is `hooks/hooks.json`, which agentspec does
    /// not write in that mode — the registration lands in the provider's host
    /// file instead.
    ///
    /// Provenance only: the subtraction keys on spec id, setting, and file
    /// kind, and the report renders no path, so nothing outside tests reads
    /// this. It is retained so the hook-synthesis tests can pin the anchor a
    /// registration is recorded against, including in the merged modes where
    /// that path names no file the author can open.
    file: PathBuf,
}

impl Delivery {
    /// One delivery per setting `carried` landed in `file`.
    ///
    /// Called immediately after the adapter builds the `GeneratedFile`, from
    /// the one point where a frontmatter struct becomes bytes.
    fn from_file(spec_id: &str, file: &GeneratedFile, carried: Vec<SettingKey>) -> Vec<Self> {
        carried
            .into_iter()
            .map(|setting| Self {
                spec_id: spec_id.to_owned(),
                setting,
                kind: file.kind,
                file: file.path.clone(),
            })
            .collect()
    }

    /// A hook spec's registration reached `file`. Used only by
    /// `synthesize_hooks`, which has entries rather than per-spec files, so
    /// this takes the path directly rather than a `GeneratedFile`.
    fn registration(spec_id: &str, kind: FileKind, file: PathBuf) -> Self {
        Self {
            spec_id: spec_id.to_owned(),
            setting: SettingKey::Body,
            kind,
            file,
        }
    }

    /// A setting on a hook spec's registration reached `file`. Used only by
    /// `synthesize_hooks`, for the same reason as [`Delivery::registration`].
    fn hook_setting(spec_id: &str, setting: SettingKey, kind: FileKind, file: PathBuf) -> Self {
        Self {
            spec_id: spec_id.to_owned(),
            setting,
            kind,
            file,
        }
    }

    /// Build one delivery directly, for tests that exercise the subtraction
    /// without running an adapter.
    ///
    /// `#[cfg(test)]` so the production invariant holds unchanged: outside a
    /// test build the constructors above are the only ones, both are
    /// module-private, and `compile_specs` cannot manufacture a delivery to
    /// subtract against itself.
    #[cfg(test)]
    pub(crate) fn for_test(spec_id: &str, setting: SettingKey, kind: FileKind) -> Self {
        Self {
            spec_id: spec_id.to_owned(),
            setting,
            kind,
            file: PathBuf::from("test"),
        }
    }

    pub fn spec_id(&self) -> &str {
        &self.spec_id
    }

    pub fn setting(&self) -> &SettingKey {
        &self.setting
    }

    pub fn kind(&self) -> FileKind {
        self.kind
    }

    pub fn file(&self) -> &Path {
        &self.file
    }
}

/// A limitation of one provider's runtime.
///
/// Constructed only by adapter implementations, from inside the walk that
/// knows the claim applies. The orchestrator drains and renders these; it
/// cannot build one, which is the direction that eroded when `SkippedHook` was
/// populated by a post-loop re-scan in `compile_specs`.
///
/// Not a record of a value agentspec failed to carry — that is a
/// [`crate::compile::Loss`], derived by subtracting deliveries from intent
/// rather than asserted by anyone.
///
/// Field declaration order is the sort key: derived `Ord` compares
/// `provider`, then `kind`, then `subject`, which is exactly the tuple
/// `compile_specs` collects into a `BTreeSet` to dedup and order in one step.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Degradation {
    provider: Provider,
    kind: DegradationKind,
    /// The spec whose value was dropped, when the same provider honors the
    /// value for other specs. `None` when the limitation is provider-global
    /// and enumerating specs adds nothing.
    subject: Option<String>,
}

impl Degradation {
    /// The provider cannot honor this kind of value for any spec. Pushing the
    /// same `(provider, kind)` more than once is harmless — the drain point's
    /// `BTreeSet` collapses it.
    fn provider_wide(provider: Provider, kind: DegradationKind) -> Self {
        Self {
            provider,
            kind,
            subject: None,
        }
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    pub fn kind(&self) -> DegradationKind {
        self.kind
    }

    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }

    /// Human-readable diagnostic text.
    pub fn message(&self) -> String {
        let name = self.provider.display_name();
        match self.kind {
            DegradationKind::PluginHooksMayNotRun => format!(
                "{name} may not run this plugin's hooks: it runs no plugin hooks in its Agents Window, and runs them in an editor window only while its third-party imports setting is on. See docs/hooks-canonical.md#plugin-hooks-on-cursor."
            ),
            // URL anchors at the parent `## Documented limitations` section
            // rather than templating a per-provider subsection name — the
            // per-provider subsections may not exist for every adapter that
            // ever lists an event in `events_hiding_user_message()`.
            //
            // Names `user_facing_message` alone, because `decision_reason`
            // does reach the agent. `docs/hooks-canonical.md` records both.
            DegradationKind::PartialOutputImpl => {
                let events: Vec<String> = self
                    .provider
                    .adapter()
                    .events_hiding_user_message()
                    .iter()
                    .map(|event| format!("`{}`", event.snake_case()))
                    .collect();
                format!(
                    "{name} does not surface a hook's canonical `user_facing_message` on {}; a denial shows a generic message in the {name} UI instead. See docs/hooks-canonical.md#documented-limitations.",
                    events.join(" and ")
                )
            }
            DegradationKind::EditWriteCoupled => format!(
                "{name} grants `edit` and `write` together through one `edit` permission, so an agent declaring only one of them in `capabilities.tools` receives both. See README.md#tools-reference."
            ),
            DegradationKind::McpResourceToolsOffered => format!(
                "{name} offers its MCP resource tools (`list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource`) to an agent declaring `read` in `capabilities.tools`, and refuses every call to them. See README.md#tools-reference."
            ),
            DegradationKind::McpServerGlobOverMatch => format!(
                "{name} matches a whole-server grant `<server>_*` against every tool whose name begins with `<server>_`, including tools of an undeclared server or a custom tool named that way. See README.md#opencode."
            ),
            DegradationKind::EditWriteHookNameShared => format!(
                "{name} gives hooks one tool name, `Write`, for `edit` and `write`, so a hook matching only one of them also runs on the other's calls. See docs/hooks-canonical.md#tool-matchers-on-cursor."
            ),
            DegradationKind::GrepGlobHookNameShared => format!(
                "{name} gives hooks one tool name, `Grep`, for `grep` and `glob`, so a hook matching only one of them also runs on the other's calls. See docs/hooks-canonical.md#tool-matchers-on-cursor."
            ),
            DegradationKind::McpHookRunsForAnyServer => format!(
                "{name} gives hooks an MCP tool's name without its server, so a hook that lists the tool in its `mcp` table also runs for a tool of that name on any other server. See docs/hooks-canonical.md#hooks-on-mcp-tools."
            ),
        }
    }
}

/// Which provider limitation this is.
///
/// Every variant is a claim about a provider's *runtime* acting on bytes
/// agentspec delivered successfully — not about a value agentspec failed to
/// carry, which the loss subtraction derives instead. Nothing in the type
/// system enforces that narrowing; the variants are what encode it.
///
/// Carries no payload, and that is a commitment rather than an omission: the
/// drain point identifies a degradation by `(provider, kind, subject)`, so a
/// payload here would redefine what "the same degradation" means and break the
/// `BTreeSet` collapse.
///
/// Declaration order is the secondary sort key, and so is user-visible:
/// reordering these variants reorders the stderr lines within a provider's
/// group.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DegradationKind {
    /// The project ships at least one hook entry in a plugin, to a provider
    /// that may not run a plugin's hooks. Pushed by the adapter whose provider
    /// has the limit — only `Cursor` does, and the message names its windows and
    /// setting accordingly.
    PluginHooksMayNotRun,
    /// At least one emitted hook entry is on an event where the provider does
    /// not show the user a hook's `user_facing_message`. Pushed by the adapter
    /// whose `events_hiding_user_message()` lists that event.
    PartialOutputImpl,
    /// At least one agent spec declares exactly one of `edit` and `write` for a
    /// provider that grants both through one permission. Pushed by the adapter
    /// whose provider couples them — only `OpenCode` does, and the message
    /// names its `edit` permission and cites its probe accordingly.
    EditWriteCoupled,
    /// At least one restricted agent declares `read` for a provider whose
    /// `read` permission also governs MCP resources. Pushed by the adapter
    /// that withholds resources through a `read` pattern map — only
    /// `OpenCode`, whose resource tools stay offered and fail on every call.
    McpResourceToolsOffered,
    /// At least one agent grants every tool of a server on a provider whose
    /// whole-server key matches by name prefix. Pushed by the adapter whose
    /// key over-matches — only `OpenCode`, whose `<server>_*` also matches
    /// tools of any server or custom tool named `<server>_...`.
    McpServerGlobOverMatch,
    /// At least one hook matches exactly one of `edit` and `write` for a
    /// provider that passes both tools' calls to hooks under one name. Pushed
    /// by the adapter whose provider shares the name — only `Cursor` does, and
    /// the message names its `Write` accordingly.
    EditWriteHookNameShared,
    /// At least one hook matches exactly one of `grep` and `glob` for a
    /// provider that passes both tools' calls to hooks under one name. Pushed
    /// by the adapter whose provider shares the name — only `Cursor` does, and
    /// the message names its `Grep` accordingly.
    GrepGlobHookNameShared,
    /// At least one hook entry comes from an `mcp` table on a provider that
    /// gives hooks an MCP tool's name without its server. Pushed by the adapter
    /// whose provider leaves the server out — only `Cursor` does.
    McpHookRunsForAnyServer,
}

impl DegradationKind {
    /// How the report renders a `(provider, kind)` group.
    pub fn presentation(self) -> Presentation {
        match self {
            Self::PluginHooksMayNotRun
            | Self::PartialOutputImpl
            | Self::EditWriteCoupled
            | Self::McpResourceToolsOffered
            | Self::McpServerGlobOverMatch
            | Self::EditWriteHookNameShared
            | Self::GrepGlobHookNameShared
            | Self::McpHookRunsForAnyServer => Presentation::Warning,
        }
    }
}

/// The two stderr shapes the compile stage emits.
///
/// [`Presentation::Warning`] is what every [`DegradationKind`] renders as.
/// [`Presentation::CountedSubjects`] has one writer, the loss renderer, which
/// selects it from `Loss::is_categorical` — a property of the loss set rather
/// than a declaration anyone writes, which is why no adapter states it. A lost
/// `SettingKey::Matcher`, and a lost server of a hook's `mcp` table, are the
/// exceptions: each renders as [`Presentation::Warning`] even when categorical,
/// so each line names its hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Presentation {
    /// One `agentspec warning: {message}` line per group. Subjects are not
    /// listed, and `--verbose` changes nothing.
    Warning,
    /// A `{provider}: skipped {n} {singular|plural}` count line, plus one
    /// `{provider}: skipped {singular} {subject}` line per subject under
    /// `--verbose`. The noun travels with the kind so the renderer stays
    /// kind-agnostic.
    CountedSubjects {
        singular: &'static str,
        plural: &'static str,
    },
}

/// What an adapter's `removal_patches` step returns.
///
/// Mirrors [`AdapterOutput`] but for the reverse-direction (`remove`)
/// pipeline. `dest_root` is the adapter-computed sync-mode destination root
/// — same shape `compile` returns — so `remove_plan` can compute per-kind
/// `RemoveWrite` destinations without re-deriving paths. `patches` carries
/// the reverse-direction `ReversePatch` impls; their `run_remove` is called
/// after manifest-tracked file deletions.
#[derive(Debug)]
pub struct RemovalOutput {
    pub patches: Vec<Box<dyn ReversePatch>>,
    pub dest_root: PathBuf,
}

/// Provider-neutral adapter contract.
///
/// One primary entry point (`compile`) absorbs today's two-phase per-spec /
/// per-provider ordering. A second method (`removal_patches`) constructs the
/// reverse-direction patches for the `remove` pipeline (reverse direction has
/// no spec input — patches identify owned entries by on-disk sentinels). Two
/// accessor methods (`body_tool_name`, `model_facing_name`) survive because
/// templating needs them at spec-resolution time, before `compile` runs.
///
/// An adapter asserts nothing about what it dropped. It records what it
/// carried, as [`Delivery`] values taken from the frontmatter structs it
/// serializes, and declares what it *can* carry, as the static
/// [`Adapter::carriable`] table. `compile_specs` derives the losses by
/// subtracting the first from what the author configured; no adapter
/// constructs a loss and no adapter narrates its own omissions.
///
/// The surviving capability accessors — [`Adapter::answer_route`],
/// [`Adapter::events_hiding_user_message`], and
/// [`Adapter::session_start_fires_on_resume`] — are claims about a provider's
/// *runtime* rather than about agentspec's output, which is why no comparison
/// of intent against deliveries can produce them and why they are probe-backed,
/// except where an adapter marks a value as unmeasured.
/// `compile_specs` makes two comparisons across providers, which no individual
/// adapter has the input to compute. For each `session_start` hook, the parity
/// gate takes the providers the hook's `providers` list admits, reads
/// `carriable(FileKind::Hooks)` to exclude those with no hooks to compare, then
/// `session_start_fires_on_resume` on those that remain. For every hook, it
/// compares the `answer_route` of each provider the hook has an entry on.
///
/// Object-safe by design — `&dyn Adapter` is the dispatch shape used by
/// `Provider::adapter()`. No associated types.
///
/// `Send + Sync` mirrors today's adapter shape — every adapter is a
/// zero-sized unit struct and trivially `Send + Sync` — and the bound
/// future-proofs sub-paths where adapter-constructed `Box<dyn ForwardPatch>`
/// / `Box<dyn ReversePatch>` instances may directly hold `&'static dyn
/// Adapter` references (the patch traits' `Send + Sync` bounds cascade).
pub trait Adapter: std::fmt::Debug + Send + Sync {
    /// Compile every spec for one provider into output files and post-write
    /// patches.
    ///
    /// The adapter sequences per-spec adaptation and cross-spec aggregation
    /// (e.g., per-provider `hooks.json` synthesis or `OpenCode` `instructions[]`
    /// list construction) in whatever order makes sense internally. Today's
    /// implicit two-phase ordering in `compile_specs` collapses into the
    /// adapter's own implementation.
    fn compile(&self, specs: &[Spec], ctx: &CompileCtx<'_>) -> Result<AdapterOutput>;

    /// Construct the reverse-direction patches that the `remove` pipeline runs
    /// after manifest-tracked file deletions, plus the per-provider sync
    /// destination root used to compute per-kind `RemoveWrite` destinations.
    ///
    /// No spec input — owned entries are identified via on-disk
    /// `_agentspec_id` sentinels. Adapters that have no removal-side cleanup
    /// return an empty `patches` vector but always supply `dest_root`.
    fn removal_patches(&self, ctx: &RemoveCtx<'_>) -> RemovalOutput;

    /// Resolve a canonical tool to the body-level name this provider expects
    /// in spec content (e.g. Claude's `"Read"`, Cursor's `"Read files"`,
    /// `OpenCode`'s `"read"`).
    fn body_tool_name(&self, tool: &ToolFrontmatter) -> &'static str;

    /// Resolve one tool of a declared MCP server to the name this provider
    /// expects in spec content — the sibling of [`Adapter::body_tool_name`]
    /// for `{{ mcp_tool(server, tool) }}`. `logical` is the server's name in
    /// `[mcp.<name>]`, and `server` its declaration.
    ///
    /// Returns an owned `String` because a composed id is not static. An
    /// adapter that writes grants composes this through the same function
    /// grant emission uses, so a body reference and a granted id cannot drift
    /// apart. The composed id uses the real tool name from
    /// [`Adapter::mcp_tool_names`], which the adapter resolves before composing:
    /// a body reference through `real_tool_name`, a grant through
    /// `resolve_named_tools`. `resolve_mcp_tool` rejects a tool set to `false`
    /// before this runs, so an implementation may treat a `None` from
    /// `real_tool_name` as a wiring bug.
    fn body_mcp_tool_name(&self, server: &McpServer, logical: &str, tool: &str) -> String;

    /// The `tool-names` map this provider's block declares for `server` (real
    /// names and `false` entries), or `None` when the block declares no
    /// `tool-names`.
    ///
    /// Each adapter destructures `McpServer` and returns its own block's
    /// field, so a new provider block is a compile error here until each
    /// adapter decides which block is its own.
    fn mcp_tool_names<'a>(&self, server: &'a McpServer) -> Option<&'a McpToolNames>;

    /// Every name under which this provider passes the tool's calls to hooks on
    /// tool-execute events (`PreToolUse`, `PostToolUse`, `PostToolUseFailure`).
    ///
    /// Empty when none of the tool's calls reach hooks. The tool is then left out
    /// of the compiled matcher, and a hook with nothing left to match gets no
    /// entry for that event.
    ///
    /// Two tools may share a name, in which case a matcher on either one runs the
    /// hook for both.
    fn matcher_tool_names(&self, tool: &ToolFrontmatter) -> Vec<&'static str> {
        vec![self.body_tool_name(tool)]
    }

    /// `name` written as a hook matcher that matches that name and no other.
    ///
    /// Defaults to the name itself, for a provider that compares a matcher made
    /// only of plain names exactly. Such a provider may read the whole matcher as
    /// a pattern once any alternative in it is one, and the name then matches part
    /// of a longer name too.
    fn exact_matcher(&self, name: &str) -> String {
        name.to_owned()
    }

    /// Whether `token`, one alternative of a hook's `matcher`, is this provider's
    /// own spelling of an MCP tool or of a pattern over MCP tools.
    ///
    /// `translate_matcher` leaves such a token out of every other provider's
    /// matcher, where it can't match as long as that provider runs its own hooks.
    /// A token with any other pattern syntax, such as a group, is not recognized,
    /// and every provider gets it as written.
    fn spells_mcp_tool(&self, token: &str) -> bool;

    /// The hook matcher for `tools` of one declared server. `None` when
    /// `tool-names` leaves none of them on this provider, when `tools` is the
    /// whole server and this provider's hooks cannot select one, or when this
    /// provider runs no hooks.
    fn mcp_tool_matcher(
        &self,
        server: &McpServer,
        logical: &str,
        tools: &McpTools,
    ) -> Option<String>;

    /// How this provider's hook input identifies the calls that `tools` of one
    /// declared server covers, when this provider is the host. `bundled` is the
    /// server as the plugin being written bundles it. Empty when this provider
    /// runs no hooks, when `tool-names` leaves none of `tools`, or when `tools`
    /// is the whole server and its hooks cannot select one.
    fn mcp_candidates(
        &self,
        server: &McpServer,
        logical: &str,
        tools: &McpTools,
        bundled: Option<BundledMcpServer<'_>>,
    ) -> Vec<McpCandidate>;

    /// The server as this provider's plugin bundles it, with the `tool-names` map
    /// that describes that copy. `None` when no plugin bundles it.
    fn bundled_mcp_server<'a>(&self, server: &'a McpServer) -> Option<BundledMcpServer<'a>>;

    /// Every name under which this provider passes a subagent of this type to
    /// hooks on subagent events (`SubagentStart`, `SubagentStop`).
    ///
    /// Empty when the provider has no such subagent, or runs no hooks. The type is
    /// then left out of the compiled matcher, and a hook with nothing left to match
    /// gets no entry for that event.
    fn matcher_subagent_names(&self, subagent: SubagentType) -> Vec<&'static str>;

    /// Returns the name which should be used to refer to the spec in the generated body content.
    fn body_spec_name(&self, spec: &Spec, cfg: Option<&AdapterConfig>) -> String;

    /// The root directory marker for skills to reference their path. Used for including
    /// references to scripts in skill content. Implementations must not include a trailing slash.
    fn body_skill_root(&self) -> Option<&'static str>;

    /// The settings this adapter can express on `kind`.
    ///
    /// A claim about the provider's schema, not about any spec.
    ///
    /// The claim has two consumers. `test_carriable_agrees_with_carried`
    /// compares this table against what the frontmatter struct for `kind`
    /// actually records, in both directions. A declared setting with no field
    /// to hold it and no composer writing it is a bug in this table; a
    /// recorded delivery whose setting this table omits is a bug the other
    /// way. `validate.rs`'s MCP tool-name coverage check reads
    /// `SettingKind::Mcp` from it to decide which providers write a spec's
    /// grants, and which write the servers of a hook's `mcp` table.
    ///
    /// The table is also what `README.md`'s prose about which spec values
    /// reach which provider is written against — the prose is hand-maintained,
    /// and this is the declaration a reader checks it against.
    ///
    /// Returns an empty slice for a [`FileKind`] this adapter never emits.
    fn carriable(&self, kind: FileKind) -> &'static [SettingKind];

    /// Check this provider's blocks in every `agentspec.toml` declaration
    /// section.
    ///
    /// Each adapter checks only its own provider's blocks. It destructures
    /// every block struct (`ProviderPresets { claude, cursor, opencode }`)
    /// rather than reading its own field, so adding a provider block is a
    /// compile error in every adapter until each decides whether the block is
    /// its own.
    ///
    /// Each returned string is one failure, which `validate.rs` reports
    /// against the config file. An empty vec means every block passed.
    /// Composition trusts this gate and re-checks only with `debug_assert!`.
    fn validate_declarations(&self, declarations: &Declarations) -> Vec<String>;

    /// Directory name under the sync destination root where this provider's
    /// plugin manifest file lives (e.g. `".claude-plugin"` for Claude,
    /// `".cursor-plugin"` for Cursor). Returns `None` for providers without
    /// a plugin concept (e.g. `OpenCode`), in which case the orchestrator
    /// skips `FileKind::PluginManifest` writes and removals for that provider.
    ///
    /// Capability accessor. The `Option` shape collapses "does this provider
    /// support plugin manifests" and "what directory does its manifest live
    /// in" into a single method.
    fn plugin_manifest_dir(&self) -> Option<&'static str>;

    /// The events where a probe showed that this provider does not show the
    /// user a hook's `user_facing_message`. Defaults to none. An event missing
    /// from the list may be unmeasured, so its absence does not mean that the
    /// message is shown.
    ///
    /// Capability accessor. An adapter that lists an event pushes a
    /// [`DegradationKind::PartialOutputImpl`] from its own compile walk when it
    /// emits a hook entry there, and the message names every listed event.
    ///
    /// This value is a claim about a provider's runtime, so it is probe-backed
    /// rather than inferred. Cursor's is measured by
    /// `experiments/cursor-gate-19-output-json` for `pre_tool_use` and
    /// `experiments/cursor-subagent-deny-output` for `subagent_start`, while
    /// `experiments/cursor-prompt-block-output` showed that the message does
    /// appear on `user_prompt_submit`. Before changing this for any provider,
    /// run or write the probe — and see
    /// `experiments/README.md#the-life-of-a-refutation` for keeping the
    /// manifests and this accessor from drifting apart.
    fn events_hiding_user_message(&self) -> &'static [HookEvent] {
        &[]
    }

    /// Whether this provider's `session_start` hook fires on conversation
    /// resume (as well as on initial conversation creation). Defaults to
    /// `true`; providers that only fire on creation override to `false`.
    /// The compile stage surfaces a cross-provider asymmetry warning when
    /// hook specs target multiple providers that disagree on this value
    /// (e.g. Claude + Cursor for the same `session_start` hook).
    ///
    /// Capability accessor — keeps the cross-provider parity gate from
    /// naming any specific provider in `compile_specs`.
    ///
    /// Both sides of the asymmetry are probe-backed: the `true` default is
    /// measured for Claude by `experiments/claude-session-start`, and Cursor's
    /// `false` override by `experiments/cursor-session-start`. Note that the
    /// default is *inherited* by providers with no probe of their own —
    /// `OpenCode`'s `true` is untested, not measured.
    fn session_start_fires_on_resume(&self) -> bool {
        true
    }

    /// What this provider does with a hook script's answers on `event`: the
    /// form a deny and added context take, who reads a deny's reason, and what
    /// `ask` does. `None` for a provider that emits no hooks.
    ///
    /// Capability accessor. The shim generator writes a hook's output from
    /// it, so a wrong value makes a deny do nothing or a hook count as failed.
    ///
    /// The values are probe-backed. Claude's come from
    /// `experiments/claude-hook-deny-forms`,
    /// `experiments/claude-hook-added-context`, and
    /// `experiments/claude-pre-compact-text`. Cursor's come from
    /// `experiments/cursor-gate-19-output-json`,
    /// `experiments/cursor-gate-21-plain-stdout`,
    /// `experiments/cursor-prompt-block-output`,
    /// `experiments/cursor-stop-follow-up`,
    /// `experiments/cursor-subagent-stop-follow-up`,
    /// `experiments/cursor-post-tool-context`,
    /// `experiments/cursor-subagent-deny-output`,
    /// `experiments/cursor-subagent-start-context`,
    /// `experiments/cursor-pre-compact-output`, and
    /// `experiments/cursor-session-end-output`. A value no probe covers is
    /// marked where the adapter sets it.
    fn answer_route(&self, event: HookEvent) -> Option<AnswerRoute>;

    /// The entries this provider would get for `hook`, with the `Bundled` anchor.
    ///
    /// `Bundled` is the one mode whose anchor is a literal `${<PLUGIN_ROOT>}`
    /// rather than a resolved path, so the preview needs no sync configuration.
    /// Everything else about an entry is the same in all modes. The hook's
    /// `providers` list is not consulted, because another provider's build of a
    /// hook can run under this host.
    fn preview_hook_entries(
        &self,
        hook: &HookSpec,
        servers: &McpServers,
    ) -> Result<Vec<EmittedHookEntry>>;

    /// Whether a hook with this `matcher` runs for a tool named `tool_name`, by
    /// this provider's own rule for matchers. `None` when agentspec cannot read
    /// the pattern.
    fn matcher_fires(&self, matcher: &str, tool_name: &str) -> Option<bool>;

    /// Construct reverse patches for all discoverable host-config paths.
    ///
    /// Used by the `prune` command to strip orphaned `_agentspec_id`-tagged
    /// entries without requiring sync configuration. Scans deterministic
    /// user-mode and project-mode paths; skips any path that doesn't exist
    /// on disk.
    fn prune_patches(&self, home: &Path, cwd: &Path) -> Vec<Box<dyn ReversePatch>>;

    /// Subdirectory name under the destination root for `kind`.
    ///
    /// Single source of truth for the per-`FileKind` directory mapping. The
    /// five "static" kinds map to their canonical names; `PluginManifest`
    /// delegates to [`Adapter::plugin_manifest_dir`] so providers without a
    /// plugin concept (`OpenCode`) return `None` and the orchestrator skips
    /// the write. Provided as a trait default — adapters shouldn't override
    /// it (the five static names are not provider-specific knowledge), but
    /// they're free to if a future provider has a non-standard layout.
    fn dir_for_kind(&self, kind: FileKind) -> Option<&'static str> {
        match kind {
            FileKind::Agents => Some("agents"),
            FileKind::Commands => Some("commands"),
            FileKind::Rules => Some("rules"),
            FileKind::Skills => Some("skills"),
            FileKind::Hooks => Some("hooks"),
            FileKind::PluginManifest => self.plugin_manifest_dir(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::path::{Path, PathBuf};

    use clap::ValueEnum as _;
    use indexmap::IndexMap;
    use strum::VariantArray as _;

    use super::{CompileCtx, Degradation, DegradationKind, SyncDestinationMode};
    use crate::declarations::Declarations;
    use crate::hooks_canonical::answer_route::{AskForm, ContextForm, DenyForm, ReasonReader};
    use crate::mcp::{ClaudeMcpServer, McpServer, McpServers};
    use crate::plan::FileKind;
    use crate::presets::{
        ClaudeEffort, ClaudePreset, CursorPreset, OpenCodePreset, ProviderPresets,
        ProviderPresetsMap,
    };
    use crate::provider::Provider;
    use crate::setting::{SettingKey, SettingKind};
    use crate::spec::{
        AgentFrontmatter, AgentSpec, CapabilitiesFrontmatter, ExecutionFrontmatter, HookEvent,
        HookFrontmatter, HookSpec, McpGrant, McpTools, RuleFrontmatter, RuleSpec, SkillFrontmatter,
        SkillSpec, Spec, ToolFrontmatter,
    };

    const PRESET: &str = "maximal";

    /// A preset configuring every option each provider can express, so that a
    /// `carriable` entry left undelivered is a bug in the table rather than a
    /// gap in the fixture.
    fn maximal_presets() -> ProviderPresetsMap {
        HashMap::from([(
            PRESET.to_owned(),
            ProviderPresets {
                claude: Some(ClaudePreset {
                    model: Some("claude-opus-5".to_owned()),
                    effort: Some(ClaudeEffort::High),
                }),
                cursor: Some(CursorPreset {
                    model: Some("claude-opus-5".to_owned()),
                    effort: Some("high".to_owned()),
                    fast: Some(false),
                    context: Some("300k".to_owned()),
                    params: BTreeMap::from([("optimize_for".to_owned(), "cost".to_owned())]),
                }),
                opencode: Some(OpenCodePreset {
                    model: Some("anthropic/claude-opus-5".to_owned()),
                    variant: Some("thinking".to_owned()),
                }),
            },
        )])
    }

    /// One server registered under its logical name everywhere, and one
    /// bundled in a Claude plugin, so both of Claude's spellings are composed.
    fn maximal_mcp_servers() -> McpServers {
        McpServers::from([
            ("fx".to_owned(), McpServer::default()),
            (
                "fxp".to_owned(),
                McpServer {
                    claude: Some(ClaudeMcpServer {
                        server: None,
                        plugin: Some("fxp".to_owned()),
                        tool_names: None,
                    }),
                    ..McpServer::default()
                },
            ),
        ])
    }

    /// A named grant and a whole-server grant, so each adapter's two
    /// spellings are both composed.
    fn maximal_grants() -> BTreeMap<String, McpGrant> {
        BTreeMap::from([
            (
                "fx".to_owned(),
                McpGrant {
                    tools: McpTools::Named(vec!["alpha".to_owned()]),
                },
            ),
            (
                "fxp".to_owned(),
                McpGrant {
                    tools: McpTools::All,
                },
            ),
        ])
    }

    fn skill(id: &str, user_invocable: bool, agent_invocable: bool) -> Spec {
        Spec::Skill(SkillSpec {
            path: PathBuf::from("test.md"),
            frontmatter: SkillFrontmatter {
                id: id.to_owned(),
                description: Some("Test skill".to_owned()),
                tags: None,
                providers: None,
                user_invocable,
                agent_invocable,
                execution: Some(ExecutionFrontmatter {
                    preset: Some(PRESET.to_owned()),
                }),
                capabilities: Some(CapabilitiesFrontmatter {
                    tools: Some(vec![ToolFrontmatter::Read]),
                    mcp: Some(maximal_grants()),
                }),
            },
            body: "Body.".to_owned(),
            supporting_files: IndexMap::new(),
        })
    }

    /// One agent, three skills spanning the invocation-flag combinations, a
    /// path-scoped rule, and a hook — the union covers every `FileKind` any
    /// adapter emits.
    fn spec_set() -> Vec<Spec> {
        vec![
            Spec::Agent(AgentSpec {
                path: PathBuf::from("test.md"),
                frontmatter: AgentFrontmatter {
                    id: "maximal-agent".to_owned(),
                    description: "Test agent".to_owned(),
                    tags: None,
                    providers: None,
                    execution: Some(ExecutionFrontmatter {
                        preset: Some(PRESET.to_owned()),
                    }),
                    capabilities: Some(CapabilitiesFrontmatter {
                        tools: Some(vec![ToolFrontmatter::Read]),
                        mcp: Some(maximal_grants()),
                    }),
                },
                body: "Body.".to_owned(),
            }),
            skill("dual-skill", true, true),
            skill("command-only-skill", true, false),
            skill("skill-only-skill", false, true),
            Spec::Rule(RuleSpec {
                path: PathBuf::from("test.md"),
                frontmatter: RuleFrontmatter {
                    id: "scoped-rule".to_owned(),
                    description: Some("Test rule".to_owned()),
                    tags: None,
                    providers: None,
                    paths: Some(vec!["src/**".to_owned()]),
                },
                body: "Body.".to_owned(),
            }),
            Spec::Hook(HookSpec {
                path: PathBuf::from("/tmp/hooks.toml"),
                frontmatter: HookFrontmatter {
                    id: "guard".to_owned(),
                    events: vec![HookEvent::PreToolUse],
                    script: PathBuf::from("scripts/guard.sh"),
                    matcher: Some("shell".to_owned()),
                    mcp: Some(maximal_grants()),
                    timeout: None,
                    fail_closed: true,
                    description: None,
                    tags: None,
                    providers: None,
                    args: None,
                },
                body: String::new(),
                supporting_files: IndexMap::new(),
            }),
        ]
    }

    /// The claim `carriable` makes is checked against what adapters actually
    /// record, in both directions, and nowhere else. A declared setting with
    /// no field to hold it fails the second assertion; a recorded delivery the
    /// table omits fails the first. Together they exclude the state a
    /// report-time "schema limit or adapter bug" verdict would have described,
    /// which is why the loss report carries no such verdict.
    #[test]
    fn test_carriable_agrees_with_carried() {
        let specs = spec_set();
        let presets = maximal_presets();
        let mcp_servers = maximal_mcp_servers();
        // `SyncDestinationMode::Compile` maps to `HookEmitMode::Bundled`, so
        // Claude and Cursor emit `hooks/hooks.json`. Under a merged mode they
        // would emit no hook file at all and the emitted-kind assertion below
        // would wrongly demand an empty `carriable(Hooks)`.
        let ctx = CompileCtx {
            mode: SyncDestinationMode::Compile,
            home: Path::new("/tmp/home"),
            cwd: Path::new("/tmp/cwd"),
            target_dir: None,
            presets: &presets,
            mcp_servers: &mcp_servers,
            adapter_config: None,
            overwrite: false,
        };

        for provider in Provider::VARIANTS {
            let adapter = provider.adapter();
            let output = adapter.compile(&specs, &ctx).expect("compile");

            for delivery in &output.deliveries {
                let declared = adapter.carriable(delivery.kind());
                assert!(
                    declared.contains(&delivery.setting().kind()),
                    "{provider} recorded {:?} on a {} file but carriable({}) omits it",
                    delivery.setting(),
                    delivery.kind(),
                    delivery.kind(),
                );
            }

            for &kind in FileKind::all() {
                let emitted_any = output.files.iter().any(|f| f.kind == kind);
                let declared = adapter.carriable(kind);
                if !emitted_any {
                    assert!(
                        declared.is_empty(),
                        "{provider} emitted no {kind} file but carriable({kind}) declares {declared:?}"
                    );
                    continue;
                }
                // `Body` is not a frontmatter field, so no `carried()` records
                // it. Its delivery is the emitted file itself — a spec-owned
                // `GeneratedFile` of this kind, or, for hooks, a registration
                // recorded off an `EmittedHookEntry`, because no hook file
                // names a single spec. Checking it against those rather than
                // skipping it is what stops a table omitting `Body` — the most
                // severe loss class there is — from passing.
                let body_delivered = output
                    .files
                    .iter()
                    .any(|f| f.kind == kind && f.spec_id.is_some())
                    || output
                        .deliveries
                        .iter()
                        .any(|d| d.kind() == kind && *d.setting() == SettingKey::Body);
                assert_eq!(
                    declared.contains(&SettingKind::Body),
                    body_delivered,
                    "{provider}: carriable({kind}) declares Body = {}, but a spec body {} reach a {kind} file",
                    declared.contains(&SettingKind::Body),
                    if body_delivered { "does" } else { "does not" },
                );

                for declared_kind in declared {
                    if matches!(*declared_kind, SettingKind::Body) {
                        continue;
                    }
                    assert!(
                        output
                            .deliveries
                            .iter()
                            .any(|d| d.kind() == kind && d.setting().kind() == *declared_kind),
                        "{provider} declares {declared_kind:?} on {kind} but recorded no such delivery"
                    );
                }
            }
        }
    }

    /// Each adapter checks only its own provider's blocks: a preset whose
    /// Cursor block breaks Cursor's bracket grammar draws exactly one message,
    /// from the Cursor adapter.
    #[test]
    fn test_validate_declarations_reports_only_cursor_blocks() {
        let mut presets = maximal_presets();
        if let Some(preset) = presets.get_mut(PRESET) {
            preset.cursor = Some(CursorPreset {
                model: Some("claude-opus-5[effort=high]".to_owned()),
                ..CursorPreset::default()
            });
        }
        let declarations = Declarations {
            presets,
            ..Declarations::default()
        };

        for provider in Provider::VARIANTS {
            let messages = provider.adapter().validate_declarations(&declarations);
            match provider {
                Provider::Cursor => {
                    assert_eq!(messages.len(), 1, "{messages:?}");
                    assert!(
                        messages[0].contains("presets.maximal.cursor"),
                        "{}",
                        messages[0]
                    );
                }
                Provider::Claude | Provider::OpenCode => {
                    assert!(messages.is_empty(), "{provider}: {messages:?}");
                }
            }
        }
    }

    #[test]
    fn test_answer_route_covers_every_event_of_a_hook_emitting_provider() {
        for provider in Provider::VARIANTS {
            let adapter = provider.adapter();
            let emits_hooks = !adapter.carriable(FileKind::Hooks).is_empty();
            for event in HookEvent::value_variants() {
                assert_eq!(
                    adapter.answer_route(*event).is_some(),
                    emits_hooks,
                    "{provider:?}/{event:?}"
                );
            }
        }
        assert!(
            Provider::OpenCode
                .adapter()
                .answer_route(HookEvent::Stop)
                .is_none()
        );
    }

    #[test]
    fn test_answer_route_names_a_reason_reader_exactly_when_a_deny_acts() {
        for provider in Provider::VARIANTS {
            for event in HookEvent::value_variants() {
                let Some(route) = provider.adapter().answer_route(*event) else {
                    continue;
                };
                assert_eq!(
                    route.reason_reader.is_some(),
                    route.deny != DenyForm::Ignored,
                    "{provider:?}/{event:?}: {route:?}"
                );
            }
        }
    }

    #[test]
    fn test_answer_route_uses_only_its_own_providers_forms() {
        for event in HookEvent::value_variants() {
            let route = Provider::Claude.adapter().answer_route(*event);
            let route = route.expect("Claude emits hooks");
            assert!(
                matches!(
                    route.deny,
                    DenyForm::Permission | DenyForm::Block | DenyForm::Ignored
                ) && route.context != ContextForm::FollowUp
                    && route.ask != AskForm::AsDeny
                    && route.reason_reader != Some(ReasonReader::Both)
                    && !route.shows_user_message,
                "Claude/{event:?} uses a Cursor form: {route:?}"
            );

            let route = Provider::Cursor.adapter().answer_route(*event);
            let route = route.expect("Cursor emits hooks");
            assert!(
                route.deny != DenyForm::Block && route.context != ContextForm::SummaryInstructions,
                "Cursor/{event:?} uses a Claude form: {route:?}"
            );
        }
    }

    #[test]
    fn test_degradation_set_collapses_duplicate_provider_wide_pushes() {
        // Cardinality policy lives at the drain point: an adapter pushes once
        // per occurrence and the `BTreeSet` decides whether that collapses.
        let set: BTreeSet<Degradation> = (0..3)
            .map(|_| {
                Degradation::provider_wide(Provider::Cursor, DegradationKind::PartialOutputImpl)
            })
            .collect();
        assert_eq!(set.len(), 1);
    }
}
