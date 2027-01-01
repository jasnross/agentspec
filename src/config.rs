use std::collections::HashMap;
use std::path::{Path, PathBuf};

use agentspec::compile::{AdapterConfig, PluginAuthor, PluginManifest};
use agentspec::declarations::Declarations;
use agentspec::mcp::McpServers;
use agentspec::presets::ProviderPresets;
use agentspec::provider::Provider;
use agentspec::validate::ValidationError;
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use strum::VariantArray;

/// Top-level config parsed from `agentspec.toml`.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentspecConfig {
    pub spec: SpecConfig,
    pub compile: CompileConfig,

    /// Model presets: preset name → per-provider model config.
    ///
    /// Each provider value is an object with provider-specific fields
    /// (`model`, `effort`, `variant`, etc.).
    #[serde(default)]
    pub presets: HashMap<String, ProviderPresets>,

    /// MCP servers: logical server name → per-provider registration.
    ///
    /// Specs grant a server's tools from `capabilities.mcp` by its logical
    /// name, and a hook's `mcp` table names the tools it runs on the same way.
    /// Each provider block overrides how that provider registers the server.
    #[serde(default)]
    pub mcp: McpServers,

    /// Per-provider sync target configuration (e.g., `[sync.claude]`).
    #[serde(default)]
    pub sync: HashMap<String, SyncTargetConfig>,

    /// Root directory where agentspec.toml was found (not serialized).
    #[serde(skip)]
    pub root_dir: PathBuf,

    /// The config file actually loaded (not serialized).
    ///
    /// Kept alongside `root_dir` rather than rebuilt as
    /// `root_dir.join("agentspec.toml")`, because `--config <path>` accepts any
    /// filename: `root_dir` is only that file's *parent*, so the reconstructed
    /// name pointed diagnostics at a file that need not exist. Empty only for
    /// the default config `discover` returns when it finds no file at all.
    #[serde(skip)]
    pub config_file: PathBuf,
}

impl AgentspecConfig {
    /// Load a specific `agentspec.toml` file, deriving `root_dir` from the
    /// file's parent directory. Unlike [`discover`](Self::discover), this does
    /// not walk the filesystem — it reads the exact path given.
    pub fn load(path: &Path) -> Result<Self> {
        let root_dir = path
            .parent()
            .map(Path::to_path_buf)
            .with_context(|| format!("{} has no parent directory", path.display()))?;
        Self::read_and_parse(path, root_dir)
    }

    /// Discover `agentspec.toml` by walking up from `start_dir`.
    /// If not found, returns a default config rooted at `start_dir`.
    pub fn discover(start_dir: &Path) -> Result<Self> {
        let mut dir = start_dir.to_path_buf();
        loop {
            let candidate = dir.join("agentspec.toml");
            if candidate.is_file() {
                return Self::read_and_parse(&candidate, dir);
            }
            if !dir.pop() {
                break;
            }
        }

        // No config file found — use defaults rooted at start_dir
        Ok(AgentspecConfig {
            root_dir: start_dir.to_path_buf(),
            ..Default::default()
        })
    }

    fn read_and_parse(path: &Path, root_dir: PathBuf) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let mut config: AgentspecConfig = serde_path_to_error::deserialize(
            toml::de::Deserializer::new(&content),
        )
        .map_err(|error| {
            let field_path = error.path().to_string();
            let location = if field_path.is_empty() {
                "<root>"
            } else {
                &field_path
            };
            anyhow!(
                "failed to parse {} at `{location}`: {}",
                path.display(),
                error.into_inner()
            )
        })?;
        config.root_dir = root_dir;
        config.config_file = path.to_path_buf();
        Ok(config)
    }

    /// Path to the config file diagnostics should name.
    ///
    /// Falls back to `root_dir/agentspec.toml` only when no config file was
    /// found — there is no loaded file to name, and that is where one would go.
    pub fn config_file_path(&self) -> PathBuf {
        if self.config_file.as_os_str().is_empty() {
            self.root_dir.join("agentspec.toml")
        } else {
            self.config_file.clone()
        }
    }

    /// The declaration sections specs refer to by name, for `Specs::validate`.
    pub fn declarations(&self) -> Declarations {
        Declarations {
            presets: self.presets.clone(),
            mcp: self.mcp.clone(),
        }
    }

    /// Resolve a config-relative path to an absolute path.
    pub fn resolve(&self, relative: &Path) -> PathBuf {
        self.root_dir.join(relative)
    }

    /// Resolve the sync target config for a provider, merging base → CLI overrides.
    ///
    /// Precedence (highest wins): CLI `SyncOverrides` → base `[sync.<provider>]`.
    pub fn resolve_sync_target(&self, provider: Provider, cli: &SyncFlags) -> SyncTargetConfig {
        let provider_str = provider.to_string();

        // Start with base config (or default if not configured)
        let mut resolved = self.sync.get(&provider_str).cloned().unwrap_or_default();

        // Apply CLI overrides last (highest precedence)
        if let Some(mode) = cli.mode {
            resolved.mode = Some(mode);
        }
        if let Some(ref dest) = cli.dest {
            resolved.dir = Some(dest.clone());
        }
        if cli.force {
            resolved.overwrite = true;
        }

        if let Some(prefix) = cli.prefix.as_deref() {
            resolved.prefix = Some(prefix.to_string());
        }
        if let Some(content_prefix) = cli.content_prefix.as_deref() {
            resolved.content_prefix = Some(content_prefix.to_string());
        }

        if resolved.prefix.as_deref() == Some("") {
            resolved.prefix = None;
        }
        if resolved.content_prefix.as_deref() == Some("") {
            resolved.content_prefix = None;
        }

        resolved
    }

    /// Returns providers with explicit sync config.
    pub fn configured_sync_providers(&self) -> Vec<Provider> {
        Provider::VARIANTS
            .iter()
            .copied()
            .fold(Vec::new(), |mut acc, provider| {
                if self.has_sync_config(provider) {
                    acc.push(provider);
                }
                acc
            })
    }

    /// Returns `(provider, target)` pairs for providers with explicit `[sync.<provider>]` config.
    ///
    /// These are the raw TOML values without CLI overrides. Used by the compile command
    /// to apply `prefix` transforms to `generated/` output.
    pub fn sync_targets(&self) -> Vec<(Provider, SyncTargetConfig)> {
        self.configured_sync_providers()
            .into_iter()
            .filter_map(|p| self.sync.get(&p.to_string()).map(|t| (p, t.clone())))
            .collect()
    }

    /// Builds per-provider `AdapterConfig` from resolved sync targets.
    ///
    /// Providers absent from `targets` are absent from the map, causing adapters
    /// to produce canonical (unprefixed) output. The `plugin_manifest` field
    /// is populated from any `plugin-*` TOML fields on the target — the
    /// adapter still gates emission on `mode == Plugin` (see
    /// `ClaudeAdapter::compile` / `CursorAdapter::compile`). `sync_mode` is the
    /// target's resolved mode, so a section with no `mode` reads as user mode.
    pub fn adapter_configs(
        targets: &[(Provider, SyncTargetConfig)],
    ) -> HashMap<Provider, AdapterConfig> {
        targets
            .iter()
            .map(|(p, t)| {
                let plugin_manifest = t.plugin_name.clone().map(|name| PluginManifest {
                    name,
                    version: t.plugin_version.clone(),
                    description: t.plugin_description.clone(),
                    author: t.plugin_author.as_ref().map(|a| PluginAuthor {
                        name: a.name.clone(),
                        email: a.email.clone(),
                    }),
                    repository: t.plugin_repository.clone(),
                    license: t.plugin_license.clone(),
                });
                (
                    *p,
                    AdapterConfig {
                        prefix: t.prefix.clone(),
                        content_prefix: t.content_prefix.clone(),
                        plugin_manifest,
                        sync_mode: Some(t.resolved_mode().to_destination_mode()),
                    },
                )
            })
            .collect()
    }

    /// Returns whether a provider has explicit sync config.
    pub fn has_sync_config(&self, provider: Provider) -> bool {
        let provider_str = provider.to_string();
        self.sync.contains_key(&provider_str)
    }

    /// Validate all configured `[sync.<provider>]` blocks.
    ///
    /// Returns config-shape errors as `ValidationError` values so they can be
    /// reported alongside spec validation errors from `validate_semantics`.
    /// Checks raw TOML config without CLI overrides — CLI-resolved targets are
    /// validated separately via `validated_sync_target` at sync/remove time.
    pub fn validate_sync_config(&self) -> Vec<ValidationError> {
        self.sync_targets()
            .into_iter()
            .filter_map(|(provider, target)| {
                target
                    .validate_for_provider(provider)
                    .err()
                    .map(|e| ValidationError {
                        path: self.config_file_path(),
                        message: e.to_string(),
                    })
            })
            .collect()
    }

    /// Returns whether CLI flags provide sufficient explicit intent for CLI-only sync.
    ///
    /// CLI-only sync always requires explicit provider selection via `--provider`.
    /// `--dest` alone is not sufficient — `--mode` must be specified.
    fn cli_sync_intent_sufficient(cli: &SyncFlags, has_target_selection: bool) -> bool {
        if !has_target_selection {
            return false;
        }
        match cli.mode {
            Some(SyncMode::User | SyncMode::Project) => true,
            Some(SyncMode::Plugin) => cli.dest.is_some(),
            None => false,
        }
    }

    /// Resolves the effective sync target for a provider, returning an error if the
    /// invocation is not valid.
    ///
    /// Validation requires either explicit sync config in `agentspec.toml` for
    /// the provider, or an explicit `--provider` selection combined with
    /// `--mode` (and `--dest` for plugin mode).
    pub fn validated_sync_target(
        &self,
        provider: Provider,
        cli: &SyncFlags,
        has_explicit_provider_selection: bool,
    ) -> Result<SyncTargetConfig> {
        let has_explicit_config = self.has_sync_config(provider);
        let cli_only_allowed =
            Self::cli_sync_intent_sufficient(cli, has_explicit_provider_selection);

        if !has_explicit_config && !cli_only_allowed {
            bail!(
                "sync is not configured for {provider}. Configure [sync.{provider}] in agentspec.toml or specify --mode (user, project, or plugin with --dest)"
            );
        }

        let target = self.resolve_sync_target(provider, cli);
        target.validate_for_provider(provider)?;
        Ok(target)
    }
}

impl Default for AgentspecConfig {
    fn default() -> Self {
        Self {
            spec: SpecConfig::default(),
            compile: CompileConfig::default(),
            presets: HashMap::new(),
            mcp: McpServers::new(),
            sync: HashMap::new(),
            root_dir: PathBuf::new(),
            config_file: PathBuf::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpecConfig {
    /// Base directory containing spec subdirectories (`agents/`, `skills/`,
    /// `rules/`, `fragments/`).
    pub sources_dir: PathBuf,

    /// Glob patterns of files to exclude from the spec tree during loading.
    ///
    /// Patterns are matched against paths relative to `sources_dir`. Slashless
    /// patterns match only top-level entries — use `**/pattern` to match at
    /// any depth. Defaults to an empty list.
    pub ignore: Vec<String>,

    /// Additional named directories to search for `{% include %}` content.
    ///
    /// Each entry has a `name` (used as the path prefix in includes) and a
    /// `path` (resolved relative to the config file's directory; leading
    /// `~/` is expanded to `$HOME`).
    pub extra_include_dirs: Vec<agentspec::templating::ExtraIncludeDir>,
}

impl Default for SpecConfig {
    fn default() -> Self {
        Self {
            sources_dir: PathBuf::from("spec"),
            ignore: Vec::new(),
            extra_include_dirs: Vec::new(),
        }
    }
}

impl SpecConfig {
    /// Compile the raw `ignore` patterns into an [`IgnoreMatcher`].
    ///
    /// Returns an error naming the first malformed pattern.
    pub fn compile_ignore_matcher(&self) -> Result<agentspec::specs::IgnoreMatcher> {
        agentspec::specs::IgnoreMatcher::compile(&self.ignore)
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompileConfig {
    pub output_dir: PathBuf,
}

impl Default for CompileConfig {
    fn default() -> Self {
        Self {
            output_dir: PathBuf::from("generated"),
        }
    }
}

/// Plugin author as an inline TOML table: `plugin-author = { name = "...", email = "..." }`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginAuthorConfig {
    pub name: String,
    pub email: Option<String>,
}

/// Per-provider sync target configuration.
///
/// Controls where and how generated files are distributed for a single provider.
/// `mode` selects the behavioral semantics (hook merging strategy, plugin
/// manifest emission, command anchoring); `dir` optionally overrides the
/// destination path. When `mode = Plugin`, both `dir` and `plugin-name` are
/// required; when `mode = Project`, `dir` optionally targets a specific
/// project root instead of `$CWD`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct SyncTargetConfig {
    /// Where to place synced files. `None` means "not explicitly set" —
    /// callers should use `resolved_mode()` which defaults to `User`.
    pub mode: Option<SyncMode>,
    /// Optional namespace prefix applied to synced file names.
    /// For Claude: filesystem dir uses `{prefix}-{name}`.
    /// For `OpenCode`: synced into a `{prefix}/` subdirectory.
    /// For Cursor: filename becomes `{prefix}-{name}`.
    pub prefix: Option<String>,
    /// Optional content-reference prefix. When set, `model_facing_name()` uses
    /// this literal string (including separator) instead of deriving from `prefix`.
    /// For example, `"tw:"` produces content references like `tw:skill-name`.
    pub content_prefix: Option<String>,
    /// Permit overwriting user-owned files at the destination.
    /// When false (default), sync errors on collision. Overridden by `--force`.
    pub overwrite: bool,
    /// Base directory for synced output. For `Plugin` mode this is the plugin
    /// tree root (required); for `Project` mode this is an alternative project
    /// root instead of `$CWD` (optional); not valid for `User` mode.
    /// Subdirectories (`agents/`, `skills/`, etc.) are derived automatically.
    pub dir: Option<String>,
    /// Plugin name (`plugin.json` `name` field). Required when `mode = Plugin`.
    /// Conventionally kebab-case; controls the Claude skill namespace
    /// (`<plugin-name>:<skill>`) and the Cursor marketplace slug.
    pub plugin_name: Option<String>,
    /// Plugin version (`plugin.json` `version` field). Any string; neither
    /// provider enforces `SemVer` at parse time.
    pub plugin_version: Option<String>,
    /// Plugin description (`plugin.json` `description` field).
    pub plugin_description: Option<String>,
    /// Plugin author (`plugin.json` `author` object).
    /// Inline table: `plugin-author = { name = "...", email = "..." }`.
    pub plugin_author: Option<PluginAuthorConfig>,
    /// Plugin repository URL (`plugin.json` `repository` field).
    pub plugin_repository: Option<String>,
    /// Plugin license identifier (`plugin.json` `license` field).
    pub plugin_license: Option<String>,
}

impl SyncTargetConfig {
    /// Returns the effective sync mode, defaulting to `User` when unset.
    pub fn resolved_mode(&self) -> SyncMode {
        self.mode.unwrap_or(SyncMode::User)
    }

    /// Validate mode and dir constraints.
    ///
    /// - `dir` present without an explicit `mode` → error (ambiguous intent)
    /// - `mode = User` + `dir` → error (hook commands anchor at
    ///   `$HOME/<dotdir>` and cannot follow a custom destination)
    /// - `mode = Plugin` requires both `plugin-name` and `dir`
    ///
    /// Called from both `agentspec validate` (raw TOML config) and
    /// `validated_sync_target` (CLI-resolved config at sync/remove time).
    pub fn validate_for_provider(&self, provider: Provider) -> Result<()> {
        if self.mode.is_none() && self.dir.is_some() {
            bail!(
                "[sync.{provider}] has a destination directory but no `mode`; \
                 set `mode` to \"project\" or \"plugin\" when specifying a custom destination"
            );
        }
        if self.mode == Some(SyncMode::User) && self.dir.is_some() {
            bail!(
                "[sync.{provider}] has `mode = \"user\"` with `dir`; \
                 user mode does not support `dir` because hook commands \
                 anchor at `$HOME` and cannot follow a custom destination"
            );
        }
        if self.mode == Some(SyncMode::Plugin) && self.plugin_name.is_none() {
            bail!(
                "[sync.{provider}] has `mode = \"plugin\"` but no `plugin-name` configured; \
                 set `plugin-name` to the plugin's identifier \
                 (e.g., `plugin-name = \"my-plugin\"`)"
            );
        }
        if self.mode == Some(SyncMode::Plugin) && self.dir.is_none() {
            bail!(
                "[sync.{provider}] has `mode = \"plugin\"` but no `dir` configured; \
                 set `dir` to the plugin output directory \
                 (e.g., `dir = \"path/to/plugin\"`)"
            );
        }
        Ok(())
    }
}

/// Where synced files should be placed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    /// Sync to user-level config dirs (`~/.claude/`, `~/.config/opencode/`, etc.)
    User,
    /// Sync to project-local config dirs (`.claude/`, `.cursor/`, etc.)
    Project,
    /// Sync to an explicit base directory specified by `SyncTargetConfig::dir`,
    /// emitting a self-contained plugin tree (provider plugin manifest +
    /// provider-anchored hook command paths).
    Plugin,
}

impl SyncMode {
    /// Translate the binary-side `SyncMode` to the library-side
    /// `SyncDestinationMode` consumed by `Adapter::compile` and
    /// `Adapter::removal_patches` (via `CompileCtx.mode` / `RemoveCtx.mode`).
    ///
    /// The library must not import `SyncMode`, so the binary translates at the
    /// boundary. Adapters then derive their `HookEmitMode` from
    /// `CompileCtx.mode` via `SyncDestinationMode::to_hook_emit_mode`.
    ///
    /// No arm produces `SyncDestinationMode::Compile` — that variant is
    /// internal-only (the `agentspec compile` command's canonical mode) and
    /// never reachable from TOML.
    pub fn to_destination_mode(self) -> agentspec::adapters::SyncDestinationMode {
        use agentspec::adapters::SyncDestinationMode;
        match self {
            Self::User => SyncDestinationMode::User,
            Self::Project => SyncDestinationMode::Project,
            Self::Plugin => SyncDestinationMode::Plugin,
        }
    }
}

/// CLI flag overrides for sync target resolution.
#[derive(Clone, Debug, Default)]
pub struct SyncFlags {
    /// Allow overwriting user-owned files at sync destinations.
    pub force: bool,
    /// Override destination root. Requires an explicit `--mode`.
    pub dest: Option<String>,
    /// Override sync mode.
    pub mode: Option<SyncMode>,
    /// Override `prefix` setting.
    pub prefix: Option<String>,
    /// Override `content-prefix` setting.
    pub content_prefix: Option<String>,
}

impl SyncFlags {
    /// Constructor for the `remove` subcommand. `force`, `prefix`, and
    /// `content_prefix` are not meaningful for remove (no writes happen, so
    /// nothing can be overwritten or prefixed); only `dest` and `mode`
    /// participate in target resolution.
    ///
    /// Centralizes the "remove uses these defaults" knowledge: future fields
    /// added to `SyncFlags` force a deliberate decision here rather than
    /// silently inheriting `Default`.
    pub fn for_remove(dest: Option<String>, mode: Option<SyncMode>) -> Self {
        Self {
            force: false,
            dest,
            mode,
            prefix: None,
            content_prefix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use agentspec::adapters::SyncDestinationMode;
    use agentspec::mcp::{
        ClaudeMcpServer, McpServer, McpToolName, McpToolNames, OpenCodeMcpServer,
    };
    use agentspec::presets::{ClaudeEffort, ClaudePreset, CursorPreset, OpenCodePreset};

    use super::*;

    #[test]
    fn test_default_config() {
        let config = AgentspecConfig::default();
        assert_eq!(config.spec.sources_dir, PathBuf::from("spec"));
        assert_eq!(config.compile.output_dir, PathBuf::from("generated"));
        assert!(config.presets.is_empty());
        assert!(config.sync.is_empty());
    }

    #[test]
    fn test_discover_with_toml() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
sources_dir = "my/specs"

[compile]
output_dir = "out"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(config.spec.sources_dir, PathBuf::from("my/specs"));
        assert_eq!(config.compile.output_dir, PathBuf::from("out"));
        assert_eq!(config.root_dir, tmp.path());
    }

    #[test]
    fn test_discover_without_toml() {
        let tmp = tempfile::tempdir().expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(config.spec.sources_dir, PathBuf::from("spec"));
        assert_eq!(config.root_dir, tmp.path());
    }

    #[test]
    fn test_discover_invalid_sync_field_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.cursor]
invalid_field = "oops"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        assert!(full.contains("unknown field"), "error: {full}");
    }

    #[test]
    fn test_discover_parse_error_includes_field_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r"
[presets.bad]
claude = 42
";
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        assert!(full.contains("presets.bad.claude"), "error: {full}");
    }

    #[test]
    fn test_discover_rejects_preset_shorthand_string() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[presets.bad]
claude = "opus"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        assert!(full.contains("presets.bad.claude"), "error: {full}");
    }

    fn discover_toml(toml_content: &str) -> Result<AgentspecConfig> {
        let tmp = tempfile::tempdir().expect("expected value");
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        AgentspecConfig::discover(tmp.path())
    }

    #[test]
    fn test_discover_parses_empty_mcp_table_as_default_server() {
        let config = discover_toml("[mcp.quip]\n").expect("expected value");
        assert_eq!(config.mcp["quip"], McpServer::default());
        assert_eq!(config.declarations().mcp, config.mcp);
    }

    #[test]
    fn test_discover_parses_mcp_design_example() {
        let config = discover_toml(
            r#"
[presets.deep]
claude = { model = "claude-opus-5-5", effort = "high" }

[mcp.quip]

[mcp.atlassian.claude]
plugin = "work-tools"

[mcp.atlassian.opencode]
server = "jira"
"#,
        )
        .expect("expected value");
        assert_eq!(
            config.mcp,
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
                        cursor: None,
                        opencode: Some(OpenCodeMcpServer {
                            server: Some("jira".to_owned()),
                            tool_names: None,
                        }),
                    },
                ),
            ])
        );
    }

    #[test]
    fn test_discover_parses_mcp_tool_names() {
        let config = discover_toml(
            "[mcp.atlassian.claude]\ntool-names = { getJiraIssue = \"get_issue\" }\n",
        )
        .expect("expected value");
        let claude = config.mcp["atlassian"].claude.as_ref();
        assert_eq!(
            claude.and_then(|c| c.tool_names.clone()),
            Some(McpToolNames::from([(
                "getJiraIssue".into(),
                McpToolName::Real("get_issue".into())
            )]))
        );
    }

    #[test]
    fn test_discover_parses_mcp_tool_names_false() {
        let config =
            discover_toml("[mcp.atlassian.claude]\ntool-names = { a = \"x\", b = false }\n")
                .expect("expected value");
        let names = config.mcp["atlassian"]
            .claude
            .as_ref()
            .and_then(|c| c.tool_names.clone())
            .unwrap_or_default();
        assert_eq!(names.get("b"), Some(&McpToolName::Absent));
        assert_eq!(names.get("a"), Some(&McpToolName::Real("x".into())));
    }

    #[test]
    fn test_discover_rejects_mcp_tool_names_true() {
        let err = discover_toml("[mcp.atlassian.claude]\ntool-names = { a = true }\n")
            .expect_err("parse error");
        let full = format!("{err:#}");
        assert!(
            full.contains("a real tool name or `false`"),
            "error: {full}"
        );
    }

    #[test]
    fn test_discover_rejects_mcp_tool_names_of_other_types() {
        for value in ["1", "{}", "[\"x\"]"] {
            let err = discover_toml(&format!(
                "[mcp.atlassian.claude]\ntool-names = {{ a = {value} }}\n"
            ))
            .expect_err("parse error");
            let full = format!("{err:#}");
            assert!(
                full.contains("a real tool name or `false`"),
                "{value}: {full}"
            );
        }
    }

    /// The key is spelled kebab-case; the snake-case field name is not
    /// accepted as a second spelling.
    #[test]
    fn test_discover_rejects_snake_case_tool_names() {
        let err = discover_toml("[mcp.x.cursor]\ntool_names = {}\n").expect_err("parse error");
        let full = format!("{err:#}");
        assert!(full.contains("unknown field"), "error: {full}");
    }

    #[test]
    fn test_discover_rejects_unknown_mcp_field() {
        let err = discover_toml("[mcp.x]\nfoo = 1\n").expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("mcp.x.foo"), "error: {full}");
        assert!(full.contains("unknown field"), "error: {full}");
    }

    #[test]
    fn test_discover_parses_claude_effort() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[presets.x]
claude = { model = "opus", effort = "high" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(
            config.presets["x"].claude,
            Some(ClaudePreset {
                model: Some("opus".to_string()),
                effort: Some(ClaudeEffort::High),
            })
        );
    }

    /// `ClaudeEffort` is a closed enum precisely so a typo fails here rather
    /// than reaching frontmatter, where Claude would degrade silently.
    #[test]
    fn test_discover_rejects_unknown_claude_effort() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[presets.x]
claude = { model = "opus", effort = "hgih" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        // Asserting on the leaf, not just the `presets.x.claude` prefix: the
        // documented promise is that the error names the offending *field*.
        assert!(full.contains("presets.x.claude.effort"), "error: {full}");
    }

    #[test]
    fn test_discover_parses_cursor_model_options() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[presets.x]
cursor = { model = "claude-opus-5", effort = "high", fast = false, context = "300k" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(
            config.presets["x"].cursor,
            Some(CursorPreset {
                model: Some("claude-opus-5".to_string()),
                effort: Some("high".to_string()),
                fast: Some(false),
                context: Some("300k".to_string()),
                params: std::collections::BTreeMap::new(),
            })
        );
    }

    #[test]
    fn test_discover_with_presets() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[presets.deep_review]
claude = { model = "opus" }

[presets.balanced]
claude = { model = "sonnet" }
opencode = { model = "anthropic/claude-sonnet-4-5", variant = "high" }
cursor = { model = "fast" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(config.presets.len(), 2);
        assert!(config.presets.contains_key("deep_review"));
        assert!(config.presets.contains_key("balanced"));

        let deep = &config.presets["deep_review"];
        assert_eq!(
            deep.claude,
            Some(ClaudePreset {
                model: Some("opus".to_string()),
                effort: None,
            })
        );

        let balanced = &config.presets["balanced"];
        assert_eq!(
            balanced.opencode,
            Some(OpenCodePreset {
                model: Some("anthropic/claude-sonnet-4-5".to_string()),
                variant: Some("high".to_string())
            })
        );
        assert_eq!(
            balanced.cursor,
            Some(CursorPreset {
                model: Some("fast".to_string()),
                ..CursorPreset::default()
            })
        );
    }

    // -----------------------------------------------------------------------
    // resolve_sync_target tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_resolve_sync_target_default_when_no_sync_configured() {
        let config = AgentspecConfig::default();
        let cli = SyncFlags::default();
        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert!(result.mode.is_none());
        assert_eq!(result.resolved_mode(), SyncMode::User);
        assert!(result.prefix.is_none());
        assert!(!result.overwrite);
        assert!(result.dir.is_none());
    }

    #[test]
    fn test_resolve_sync_target_applies_base_config() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
prefix = "tw"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let cli = SyncFlags::default();

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.prefix.as_deref(), Some("tw"));
        assert!(!result.overwrite);
        assert!(result.mode.is_none()); // no explicit mode in TOML
    }

    #[test]
    fn test_resolve_sync_target_cli_overrides_win() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "user"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let cli = SyncFlags {
            mode: Some(SyncMode::Project),
            dest: None,
            force: false,
            ..Default::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.mode, Some(SyncMode::Project));
    }

    #[test]
    fn test_resolve_sync_target_cli_dest_sets_dir_not_mode() {
        let config = AgentspecConfig::default();
        let cli = SyncFlags {
            mode: None,
            dest: Some("/tmp/sync-test".to_string()),
            force: false,
            ..Default::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert!(result.mode.is_none());
        assert_eq!(result.dir.as_deref(), Some("/tmp/sync-test"));
    }

    #[test]
    fn test_resolve_sync_target_empty_prefix_normalized_to_none() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
prefix = ""
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let result = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        assert!(result.prefix.is_none());
    }

    #[test]
    fn test_resolve_sync_target_cli_force_sets_overwrite() {
        let config = AgentspecConfig::default();
        let cli = SyncFlags {
            force: true,
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert!(result.overwrite);
    }

    #[test]
    fn test_resolve_sync_target_cli_prefix_overrides_base() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
prefix = "base"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let cli = SyncFlags {
            prefix: Some("cli-override".to_string()),
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.prefix.as_deref(), Some("cli-override"));
    }

    #[test]
    fn test_resolve_sync_target_cli_prefix_sets_when_no_base() {
        let config = AgentspecConfig::default();
        let cli = SyncFlags {
            prefix: Some("from-cli".to_string()),
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.prefix.as_deref(), Some("from-cli"));
    }

    #[test]
    fn test_resolve_sync_target_cli_empty_prefix_normalized_to_none() {
        let config = AgentspecConfig::default();
        let cli = SyncFlags {
            prefix: Some(String::new()),
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert!(result.prefix.is_none());
    }

    // -----------------------------------------------------------------------
    // explicit sync intent tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_has_explicit_sync_config_detects_base() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "user"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        assert!(config.has_sync_config(Provider::Claude));
        assert!(!config.has_sync_config(Provider::Cursor));
    }

    #[test]
    fn test_cli_sync_intent_requires_explicit_target_selection() {
        let cli = SyncFlags {
            mode: Some(SyncMode::User),
            ..SyncFlags::default()
        };

        assert!(!AgentspecConfig::cli_sync_intent_sufficient(&cli, false));
    }

    #[test]
    fn test_cli_sync_intent_dest_alone_is_insufficient() {
        let cli = SyncFlags {
            dest: Some("/tmp/out".to_string()),
            ..SyncFlags::default()
        };

        assert!(!AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_cli_sync_intent_dest_with_mode_project_is_sufficient() {
        let cli = SyncFlags {
            dest: Some("/tmp/out".to_string()),
            mode: Some(SyncMode::Project),
            ..SyncFlags::default()
        };

        assert!(AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_cli_sync_intent_dest_with_mode_plugin_is_sufficient() {
        let cli = SyncFlags {
            dest: Some("/tmp/out".to_string()),
            mode: Some(SyncMode::Plugin),
            ..SyncFlags::default()
        };

        assert!(AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_cli_sync_intent_mode_user_with_target_is_sufficient() {
        let cli = SyncFlags {
            mode: Some(SyncMode::User),
            ..SyncFlags::default()
        };

        assert!(AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_cli_sync_intent_mode_project_with_target_is_sufficient() {
        let cli = SyncFlags {
            mode: Some(SyncMode::Project),
            ..SyncFlags::default()
        };

        assert!(AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_cli_sync_intent_mode_plugin_without_dest_is_insufficient() {
        let cli = SyncFlags {
            mode: Some(SyncMode::Plugin),
            ..SyncFlags::default()
        };

        assert!(!AgentspecConfig::cli_sync_intent_sufficient(&cli, true));
    }

    #[test]
    fn test_validated_sync_target_succeeds_with_cli_only() {
        let tmp = tempfile::tempdir().expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let cli = SyncFlags {
            mode: Some(SyncMode::Project),
            ..SyncFlags::default()
        };

        // No agentspec.toml config for cursor, but explicit --provider + --mode is sufficient.
        let target = config
            .validated_sync_target(Provider::Cursor, &cli, true)
            .expect("cli-only sync should be allowed with explicit provider and mode");
        assert_eq!(target.mode, Some(SyncMode::Project));
        assert_eq!(target.resolved_mode(), SyncMode::Project);
    }

    #[test]
    fn test_validated_sync_target_errors_without_config_or_cli() {
        let tmp = tempfile::tempdir().expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let cli = SyncFlags::default();

        // No agentspec.toml config and no useful CLI flags — should fail.
        let result = config.validated_sync_target(Provider::Cursor, &cli, false);
        assert!(
            result.is_err(),
            "should error when provider has no config and CLI is insufficient"
        );
    }

    // -----------------------------------------------------------------------
    // content_prefix tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_resolve_sync_target_content_prefix_from_config() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
content-prefix = "tw:"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let result = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        assert_eq!(result.content_prefix.as_deref(), Some("tw:"));
    }

    #[test]
    fn test_resolve_sync_target_cli_content_prefix_overrides_config() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
content-prefix = "original:"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let cli = SyncFlags {
            content_prefix: Some("cli:".to_string()),
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.content_prefix.as_deref(), Some("cli:"));
    }

    #[test]
    fn test_resolve_sync_target_empty_content_prefix_normalized_to_none() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
content-prefix = ""
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let result = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        assert!(result.content_prefix.is_none());
    }

    #[test]
    fn test_resolve_sync_target_content_prefix_defaults_to_none() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
prefix = "tw"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let result = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        assert!(result.content_prefix.is_none());
        assert_eq!(result.prefix.as_deref(), Some("tw"));
    }

    // -----------------------------------------------------------------------
    // [spec].ignore tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_spec_ignore_round_trips_from_toml() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
sources_dir = "spec"
ignore = ["**/*.bats", "**/.DS_Store"]
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(
            config.spec.ignore,
            vec!["**/*.bats".to_string(), "**/.DS_Store".to_string()],
        );
    }

    #[test]
    fn test_spec_ignore_defaults_to_empty() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
sources_dir = "spec"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert!(config.spec.ignore.is_empty());
    }

    #[test]
    fn test_spec_ignore_rejects_non_string_element() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r"
[spec]
ignore = [42]
";
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        assert!(full.contains("spec.ignore"), "error: {full}");
    }

    #[test]
    fn test_spec_compile_ignore_matcher_propagates_pattern_error() {
        let spec = SpecConfig {
            sources_dir: PathBuf::from("spec"),
            ignore: vec!["[".to_string()],
            extra_include_dirs: Vec::new(),
        };
        let err = spec
            .compile_ignore_matcher()
            .expect_err("expected pattern parse error");
        let full = format!("{err:#}");
        assert!(full.contains("invalid ignore pattern"), "error: {full}");
        assert!(full.contains("'['"), "error: {full}");
    }

    #[test]
    fn test_spec_compile_ignore_matcher_empty_by_default() {
        let spec = SpecConfig::default();
        let matcher = spec
            .compile_ignore_matcher()
            .expect("empty patterns should compile");
        assert!(matcher.is_empty());
    }

    #[test]
    fn test_parse_plugin_mode_with_all_plugin_fields() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "plugin"
dir = "plugin-claude"
plugin-name = "tw"
plugin-version = "0.1.0"
plugin-description = "Thoughts workflow"
plugin-author = { name = "Jason", email = "jason@example.com" }
plugin-repository = "https://github.com/jasnross/tw"
plugin-license = "MIT"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let target = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        assert_eq!(target.mode, Some(SyncMode::Plugin));
        assert_eq!(target.dir.as_deref(), Some("plugin-claude"));
        assert_eq!(target.plugin_name.as_deref(), Some("tw"));
        assert_eq!(target.plugin_version.as_deref(), Some("0.1.0"));
        assert_eq!(
            target.plugin_description.as_deref(),
            Some("Thoughts workflow")
        );
        let author = target.plugin_author.as_ref().expect("author present");
        assert_eq!(author.name, "Jason");
        assert_eq!(author.email.as_deref(), Some("jason@example.com"));
        assert_eq!(
            target.plugin_repository.as_deref(),
            Some("https://github.com/jasnross/tw")
        );
        assert_eq!(target.plugin_license.as_deref(), Some("MIT"));
    }

    #[test]
    fn test_parse_plugin_author_name_only() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "plugin"
dir = "plugin-claude"
plugin-name = "tw"
plugin-author = { name = "Jason" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let target = config.resolve_sync_target(Provider::Claude, &SyncFlags::default());
        let author = target.plugin_author.as_ref().expect("author present");
        assert_eq!(author.name, "Jason");
        assert!(author.email.is_none());
    }

    #[test]
    fn test_parse_plugin_author_rejects_unknown_field() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "plugin"
dir = "plugin-claude"
plugin-name = "tw"
plugin-author = { name = "Jason", eamil = "typo@example.com" }
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
    }

    #[test]
    fn test_parse_plugin_mode_path_value_rejected() {
        // `mode = "path"` was renamed to `mode = "plugin"` in this plan;
        // parsing the old value must produce an unknown-variant error with
        // location info, not silently accept it.
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "path"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
        assert!(full.contains("sync.claude.mode"), "error: {full}");
        assert!(full.contains("unknown variant"), "error: {full}");
    }

    #[test]
    fn test_validate_for_provider_accepts_plugin_mode_with_plugin_name() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Plugin),
            dir: Some("plugin-claude".to_string()),
            plugin_name: Some("tw".to_string()),
            ..SyncTargetConfig::default()
        };
        target
            .validate_for_provider(Provider::Claude)
            .expect("plugin mode with plugin-name validates");
    }

    #[test]
    fn test_validate_for_provider_rejects_plugin_mode_without_plugin_name() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Plugin),
            dir: Some("plugin-claude".to_string()),
            plugin_name: None,
            ..SyncTargetConfig::default()
        };
        let err = target
            .validate_for_provider(Provider::Claude)
            .expect_err("plugin mode without plugin-name must error");
        let msg = err.to_string();
        assert!(msg.contains("[sync.claude]"), "error: {msg}");
        assert!(msg.contains("plugin-name"), "error: {msg}");
        assert!(msg.contains("plugin"), "error: {msg}");
    }

    #[test]
    fn test_validate_for_provider_accepts_user_mode_without_plugin_name() {
        // User/Project modes don't require plugin-name; only Plugin mode does.
        let target = SyncTargetConfig {
            mode: Some(SyncMode::User),
            plugin_name: None,
            ..SyncTargetConfig::default()
        };
        target
            .validate_for_provider(Provider::Cursor)
            .expect("user mode does not require plugin-name");
    }

    #[test]
    fn test_adapter_configs_builds_plugin_manifest_from_target() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Plugin),
            dir: Some("plugin-claude".to_string()),
            plugin_name: Some("tw".to_string()),
            plugin_version: Some("0.1.0".to_string()),
            plugin_description: Some("desc".to_string()),
            plugin_author: Some(PluginAuthorConfig {
                name: "Jason".to_string(),
                email: Some("jason@example.com".to_string()),
            }),
            plugin_repository: Some("https://github.com/jasnross/tw".to_string()),
            plugin_license: Some("MIT".to_string()),
            ..SyncTargetConfig::default()
        };
        let configs = AgentspecConfig::adapter_configs(&[(Provider::Claude, target)]);
        let cfg = configs.get(&Provider::Claude).expect("claude config");
        let manifest = cfg
            .plugin_manifest
            .as_ref()
            .expect("plugin_manifest populated from plugin-name");
        assert_eq!(manifest.name, "tw");
        assert_eq!(manifest.version.as_deref(), Some("0.1.0"));
        assert_eq!(manifest.description.as_deref(), Some("desc"));
        let author = manifest.author.as_ref().expect("author present");
        assert_eq!(author.name, "Jason");
        assert_eq!(author.email.as_deref(), Some("jason@example.com"));
        assert_eq!(
            manifest.repository.as_deref(),
            Some("https://github.com/jasnross/tw")
        );
        assert_eq!(manifest.license.as_deref(), Some("MIT"));
    }

    #[test]
    fn test_adapter_configs_no_plugin_manifest_when_plugin_name_unset() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::User),
            ..SyncTargetConfig::default()
        };
        let configs = AgentspecConfig::adapter_configs(&[(Provider::Claude, target)]);
        let cfg = configs.get(&Provider::Claude).expect("claude config");
        assert!(
            cfg.plugin_manifest.is_none(),
            "no plugin manifest when plugin-name is unset"
        );
    }

    #[test]
    fn test_adapter_configs_carries_the_resolved_sync_mode() {
        for (mode, expected) in [
            (Some(SyncMode::Plugin), SyncDestinationMode::Plugin),
            (Some(SyncMode::Project), SyncDestinationMode::Project),
            (Some(SyncMode::User), SyncDestinationMode::User),
            (None, SyncDestinationMode::User),
        ] {
            let target = SyncTargetConfig {
                mode,
                ..SyncTargetConfig::default()
            };
            let configs = AgentspecConfig::adapter_configs(&[(Provider::Cursor, target)]);
            let cfg = configs.get(&Provider::Cursor).expect("cursor config");
            assert_eq!(cfg.sync_mode, Some(expected), "{mode:?}");
        }
    }

    #[test]
    fn test_validated_sync_target_rejects_plugin_mode_without_plugin_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "plugin"
dir = "plugin-claude"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        let err = config
            .validated_sync_target(Provider::Claude, &SyncFlags::default(), false)
            .expect_err("plugin mode without plugin-name must error");
        assert!(err.to_string().contains("plugin-name"), "error: {err}");
    }

    #[test]
    fn test_validate_for_provider_rejects_plugin_mode_without_dir() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Plugin),
            plugin_name: Some("my-plugin".to_string()),
            dir: None,
            ..SyncTargetConfig::default()
        };
        let err = target
            .validate_for_provider(Provider::Claude)
            .expect_err("plugin mode without dir must error");
        let msg = err.to_string();
        assert!(msg.contains("[sync.claude]"), "error: {msg}");
        assert!(msg.contains("no `dir` configured"), "error: {msg}");
    }

    #[test]
    fn test_validate_for_provider_accepts_plugin_mode_with_dir_and_plugin_name() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Plugin),
            plugin_name: Some("my-plugin".to_string()),
            dir: Some("path/to/plugin".to_string()),
            ..SyncTargetConfig::default()
        };
        target
            .validate_for_provider(Provider::Claude)
            .expect("plugin mode with both plugin-name and dir validates");
    }

    #[test]
    fn test_validate_for_provider_rejects_user_mode_with_dir() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::User),
            dir: Some("/some/path".to_string()),
            ..SyncTargetConfig::default()
        };
        let err = target
            .validate_for_provider(Provider::Claude)
            .expect_err("user mode with dir must error");
        let msg = err.to_string();
        assert!(msg.contains("[sync.claude]"), "error: {msg}");
        assert!(msg.contains("user"), "error: {msg}");
        assert!(msg.contains("dir"), "error: {msg}");
    }

    #[test]
    fn test_validate_for_provider_rejects_unset_mode_with_dir() {
        let target = SyncTargetConfig {
            mode: None,
            dir: Some("/some/path".to_string()),
            ..SyncTargetConfig::default()
        };
        let err = target
            .validate_for_provider(Provider::Claude)
            .expect_err("unset mode with dir must error");
        let msg = err.to_string();
        assert!(msg.contains("[sync.claude]"), "error: {msg}");
        assert!(msg.contains("mode"), "error: {msg}");
    }

    #[test]
    fn test_validate_for_provider_accepts_project_mode_with_dir() {
        let target = SyncTargetConfig {
            mode: Some(SyncMode::Project),
            dir: Some("/some/project".to_string()),
            ..SyncTargetConfig::default()
        };
        target
            .validate_for_provider(Provider::Claude)
            .expect("project mode with dir should validate");
    }

    #[test]
    fn test_resolve_sync_target_toml_mode_project_with_cli_dest() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[sync.claude]
mode = "project"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");

        let cli = SyncFlags {
            dest: Some("/tmp/projectA".to_string()),
            ..SyncFlags::default()
        };

        let result = config.resolve_sync_target(Provider::Claude, &cli);
        assert_eq!(result.mode, Some(SyncMode::Project));
        assert_eq!(result.dir.as_deref(), Some("/tmp/projectA"));
    }

    #[test]
    fn test_validate_sync_config_collects_errors_from_multiple_providers() {
        let mut sync = HashMap::new();
        sync.insert(
            "claude".to_string(),
            SyncTargetConfig {
                mode: Some(SyncMode::Plugin),
                plugin_name: None,
                ..SyncTargetConfig::default()
            },
        );
        sync.insert(
            "cursor".to_string(),
            SyncTargetConfig {
                mode: Some(SyncMode::Plugin),
                plugin_name: Some("ok".to_string()),
                dir: None,
                ..SyncTargetConfig::default()
            },
        );
        let config = AgentspecConfig {
            sync,
            root_dir: PathBuf::from("/test"),
            ..AgentspecConfig::default()
        };
        let errors = config.validate_sync_config();
        assert_eq!(
            errors.len(),
            2,
            "expected two errors (one per misconfigured provider), got: {errors:?}"
        );
    }

    #[test]
    fn test_spec_extra_include_dirs_parses() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
extra_include_dirs = [
    { name = "shared", path = "~/shared" },
    { name = "common", path = "../common" },
]
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert_eq!(config.spec.extra_include_dirs.len(), 2);
        assert_eq!(config.spec.extra_include_dirs[0].name, "shared");
        assert_eq!(
            config.spec.extra_include_dirs[0].path,
            PathBuf::from("~/shared")
        );
        assert_eq!(config.spec.extra_include_dirs[1].name, "common");
        assert_eq!(
            config.spec.extra_include_dirs[1].path,
            PathBuf::from("../common")
        );
    }

    #[test]
    fn test_spec_extra_include_dirs_defaults_empty() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
sources_dir = "spec"
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let config = AgentspecConfig::discover(tmp.path()).expect("expected value");
        assert!(config.spec.extra_include_dirs.is_empty());
    }

    #[test]
    fn test_spec_extra_include_dirs_bare_string_rejected() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
extra_include_dirs = ["~/shared"]
"#;
        fs::write(tmp.path().join("agentspec.toml"), toml_content).expect("expected value");
        let err = AgentspecConfig::discover(tmp.path()).expect_err("expected parse error");
        let full = format!("{err:#}");
        assert!(full.contains("failed to parse"), "error: {full}");
    }

    #[test]
    fn test_load_reads_specific_file() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r#"
[spec]
sources_dir = "my/specs"

[compile]
output_dir = "out"
"#;
        let toml_path = tmp.path().join("agentspec.toml");
        fs::write(&toml_path, toml_content).expect("expected value");
        let config = AgentspecConfig::load(&toml_path).expect("expected value");
        assert_eq!(config.spec.sources_dir, PathBuf::from("my/specs"));
        assert_eq!(config.compile.output_dir, PathBuf::from("out"));
    }

    #[test]
    fn test_load_missing_file_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let missing = tmp.path().join("nonexistent.toml");
        let err = AgentspecConfig::load(&missing).expect_err("expected file-not-found error");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("failed to read"),
            "error should mention reading: {msg}"
        );
        assert!(
            msg.contains("nonexistent.toml"),
            "error should contain the path: {msg}"
        );
    }

    #[test]
    fn test_load_sets_root_dir_to_parent() {
        let tmp = tempfile::tempdir().expect("expected value");
        let subdir = tmp.path().join("nested").join("dir");
        fs::create_dir_all(&subdir).expect("expected value");
        let toml_path = subdir.join("agentspec.toml");
        fs::write(&toml_path, "").expect("expected value");
        let config = AgentspecConfig::load(&toml_path).expect("expected value");
        assert_eq!(config.root_dir, subdir);
    }

    #[test]
    fn test_load_parse_error_includes_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        let toml_content = r"
[presets.bad]
claude = 42
";
        let toml_path = tmp.path().join("agentspec.toml");
        fs::write(&toml_path, toml_content).expect("expected value");
        let err = AgentspecConfig::load(&toml_path).expect_err("expected parse error");
        let msg = format!("{err:#}");
        assert!(msg.contains("failed to parse"), "error: {msg}");
        assert!(msg.contains("presets.bad.claude"), "error: {msg}");
    }
}
