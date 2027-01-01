//! Shared helpers used by every hook-emitting adapter to shape canonical
//! hook entries and supporting-script `GeneratedFile`s.
//!
//! The helpers are provider-neutral — they take `Provider` as a parameter and
//! produce uniform output regardless of which adapter is calling. They live
//! alongside the adapter modules that call them so the dependency direction
//! is one-way (`compile.rs` orchestrates adapters; adapters and their helpers
//! do not call back into `compile.rs`).

use std::path::{Component, Path, PathBuf};

use anyhow::Result;
use regex::Regex;
use strum::VariantArray;

use super::{Adapter, Delivery, is_provider_mcp_name};
use crate::compile::{EmittedHookEntry, GeneratedFile, HookEmitMode};
use crate::hooks_canonical::mcp_selection::McpSelection;
use crate::hooks_canonical::{ProviderName, shim_template};
use crate::mcp::{McpServer, McpServers};
use crate::plan::FileKind;
use crate::provider::Provider;
use crate::setting::{SettingKey, SettingKind};
use crate::spec::{
    HookEvent, HookSpec, McpGrant, McpTools, SubagentType, ToolFrontmatter, matcher_alternatives,
};

/// Per-provider hook synthesis result — entries, plus the supporting-script and
/// bundled-JSON files this provider emits. `entries` can be empty although hook
/// specs exist, when neither `matcher` nor `mcp` of any of them holds anything
/// that can fire on this provider.
#[derive(Debug, Default)]
pub(super) struct HookSynthesis {
    pub entries: Vec<EmittedHookEntry>,
    pub files: Vec<GeneratedFile>,
    /// One `Body` delivery per hook spec that reached a registration entry,
    /// plus one `FailClosed` delivery for a spec whose entries carry it, and
    /// one delivery per distinct setting its entries' matchers carry.
    pub deliveries: Vec<Delivery>,
}

/// Build the `EmittedHookEntry` list and supporting `GeneratedFile`s for a
/// hook-emitting provider.
///
/// Returns an empty `HookSynthesis` when there are no hook specs. In merged
/// modes, `entries` is populated for the post-write patcher to consume but
/// `files` omits `hooks/hooks.json` (the patcher edits the host config file
/// instead). Bundled mode owns the whole `hooks/hooks.json` and uses
/// `build_bundled_json` to serialize it in the provider's expected shape.
///
/// `plugin_root_env_var` is the host runtime variable each adapter passes
/// in for plugin-scope path anchoring — `"CLAUDE_PLUGIN_ROOT"` for Claude,
/// `"CURSOR_PLUGIN_ROOT"` for Cursor. This shared helper carries no
/// provider knowledge; the adapter is the source of truth for which env var
/// name its host runtime exposes.
///
/// `servers` holds the declarations that each hook's `mcp` table names.
pub(super) fn synthesize_hooks<F>(
    provider: Provider,
    dotdir: &str,
    plugin_root_env_var: &'static str,
    specs: &[&HookSpec],
    servers: &McpServers,
    emit_mode: HookEmitMode,
    build_bundled_json: F,
) -> Result<HookSynthesis>
where
    F: FnOnce(&[EmittedHookEntry]) -> Result<String>,
{
    if specs.is_empty() {
        return Ok(HookSynthesis::default());
    }

    let entries = build_emitted_hook_entries(
        specs,
        servers,
        provider,
        dotdir,
        plugin_root_env_var,
        emit_mode,
    )?;

    // Derived from `entries` rather than from `specs`, which is what makes
    // this a record of the registration rather than an assertion that
    // registration happened: a spec dropped before `build_emitted_hook_entries`
    // produces no entry, no delivery, and a reported loss.
    //
    // One per distinct `agentspec_id`, since a multi-event spec produces
    // several entries and loses its body only if all of them vanish. The
    // anchor is `hooks/hooks.json` in every emit mode — `Bundled` writes that
    // file, and merged mode patches the provider's host file, which the report
    // does not name. A shim would be the wrong anchor: `build_shim_files`
    // emits one per distinct `HookEvent`, shared across every hook using it.
    //
    // What a matcher carries is read off every entry of a spec rather than its
    // first: on a hook for both a subagent event and a tool event, one entry
    // carries only subagent types and the other only tools.
    let hooks_json = Path::new("hooks").join("hooks.json");
    let mut seen: Vec<&str> = Vec::new();
    let mut seen_carried: Vec<(&str, &SettingKey)> = Vec::new();
    let mut deliveries = Vec::new();
    for entry in &entries {
        for setting in &entry.carried {
            let key = (entry.agentspec_id.as_str(), setting);
            if seen_carried.contains(&key) {
                continue;
            }
            seen_carried.push(key);
            deliveries.push(Delivery::hook_setting(
                &entry.agentspec_id,
                setting.clone(),
                FileKind::Hooks,
                hooks_json.clone(),
            ));
        }
        if seen.contains(&entry.agentspec_id.as_str()) {
            continue;
        }
        seen.push(&entry.agentspec_id);
        deliveries.push(Delivery::registration(
            &entry.agentspec_id,
            FileKind::Hooks,
            hooks_json.clone(),
        ));
        if entry.fail_closed {
            deliveries.push(Delivery::hook_setting(
                &entry.agentspec_id,
                SettingKey::FailClosed,
                FileKind::Hooks,
                hooks_json.clone(),
            ));
        }
    }

    let mut files = build_hook_script_files(provider, specs);
    files.extend(build_shim_files(provider, &entries));
    if matches!(emit_mode, HookEmitMode::Bundled) {
        let json = build_bundled_json(&entries)?;
        files.push(GeneratedFile::text(
            provider,
            FileKind::Hooks,
            hooks_json,
            json,
        ));
    }
    Ok(HookSynthesis {
        entries,
        files,
        deliveries,
    })
}

/// Build the per-provider `Vec<GeneratedFile>` for every file under
/// `spec/hooks/scripts/`, taken from the first hook spec.
///
/// `load_hook_specs` attaches the same `supporting_files` list to every hook
/// spec parsed from a single `hooks.toml`, so reading from `specs[0]` gives
/// the full set. Emitting once per provider here (rather than once per hook
/// in `adapt_hook_spec`) avoids duplicate file entries downstream.
fn build_hook_script_files(provider: Provider, specs: &[&HookSpec]) -> Vec<GeneratedFile> {
    let Some(first) = specs.first() else {
        return Vec::new();
    };
    first
        .supporting_files
        .iter()
        .map(|(rel_path, sf)| {
            GeneratedFile::binary(
                provider,
                FileKind::Hooks,
                Path::new("hooks").join(rel_path),
                sf.content.clone(),
                Some(sf.mode),
            )
        })
        .collect()
}

/// Build the per-provider shim files — one per distinct [`HookEvent`] among
/// `entries`, emitted under `hooks/scripts/_wrappers/<event>.sh`.
///
/// Shims are agentspec-generated canonical-translation wrappers. They are
/// emitted at Compile stage so each provider's tree gets its own shim with
/// the provider-specific `jq` programs baked in. Deduplication is
/// per-provider — N entries on the same event produce one shim file per
/// provider, even when they run different user scripts. An event no entry was
/// built for gets no shim.
///
/// Returns an empty vector for providers that have no canonical wire form
/// (`Provider::OpenCode`). In practice `synthesize_hooks` is only called
/// from hook-emitting providers, so this branch is defensive rather than
/// load-bearing.
fn build_shim_files(provider: Provider, entries: &[EmittedHookEntry]) -> Vec<GeneratedFile> {
    let Ok(canonical_provider) = ProviderName::try_from(provider) else {
        return Vec::new();
    };
    // Distinct events in source order. `Vec::contains` is enough for what is
    // typically a 1–5 element collection.
    let mut events: Vec<HookEvent> = Vec::new();
    for entry in entries {
        if !events.contains(&entry.event) {
            events.push(entry.event);
        }
    }
    events
        .into_iter()
        .map(|event| {
            let relative_path = Path::new("hooks")
                .join("scripts")
                .join("_wrappers")
                .join(format!("{}.sh", event.snake_case()));
            GeneratedFile::binary(
                provider,
                FileKind::Hooks,
                relative_path,
                shim_template::shim_script(canonical_provider, event).into_bytes(),
                Some(0o755),
            )
        })
        .collect()
}

/// Whether `token` is `prefix` and then only letters, digits, `_`, `-`, `.`,
/// and `*`, with an optional `^` before it and `$` after it.
pub(super) fn has_mcp_prefix(token: &str, prefix: &str) -> bool {
    let token = token.strip_prefix('^').unwrap_or(token);
    let token = token.strip_suffix('$').unwrap_or(token);
    token.strip_prefix(prefix).is_some_and(|rest| {
        rest.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.*".contains(&b))
    })
}

/// Whether `pattern` matches anywhere in `tool_name`, or `None` when it is not a
/// pattern the `regex` crate can read. A provider that reads it as a JavaScript
/// pattern accepts some that the crate rejects, such as one with a lookahead.
pub(super) fn pattern_matches(pattern: &str, tool_name: &str) -> Option<bool> {
    Regex::new(pattern)
        .ok()
        .map(|pattern| pattern.is_match(tool_name))
}

/// A matcher in the provider's own names.
struct TranslatedMatcher {
    value: String,
    /// A [`SettingKey::Matcher`] for each canonical tool or subagent type, and
    /// each of the provider's own MCP names, that `value` carries.
    carried: Vec<SettingKey>,
}

/// The canonical name `token` is, and every name `adapter`'s provider has for it.
/// `token` is read as a subagent type when `on_subagents`, and as a tool
/// otherwise. `None` when it is not canonical.
fn canonical_names(
    adapter: &dyn Adapter,
    on_subagents: bool,
    token: &str,
) -> Option<(&'static str, Vec<&'static str>)> {
    if on_subagents {
        let subagent = token.parse::<SubagentType>().ok()?;
        return Some((subagent.into(), adapter.matcher_subagent_names(subagent)));
    }
    let tool = token.parse::<ToolFrontmatter>().ok()?;
    Some(((&tool).into(), adapter.matcher_tool_names(&tool)))
}

/// Translate a matcher string from canonical token names to the
/// provider-specific names the adapter expects.
///
/// Event-type-aware: tool-execute events dispatch through
/// `matcher_tool_names`, subagent events dispatch through
/// `matcher_subagent_names`, and all other events pass through unchanged.
///
/// Each canonical tool or subagent type becomes an exact match on every name
/// the provider gives it, and a name two tools share is written once. One the
/// provider has no name for is dropped, and so is another provider's own name
/// for an MCP tool on a tool event. Other non-canonical tokens (this provider's
/// own names, custom subagent types) pass through unchanged, and so does a
/// pattern's group, whatever words it holds.
///
/// Returns `None` when what is dropped leaves nothing to match, or only an
/// empty alternative, as in `question|`.
fn translate_matcher(
    adapter: &dyn super::Adapter,
    event: HookEvent,
    matcher: &str,
) -> Option<TranslatedMatcher> {
    if !event.allows_matcher() {
        return Some(TranslatedMatcher {
            value: matcher.to_owned(),
            carried: Vec::new(),
        });
    }
    let mut alternatives: Vec<String> = Vec::new();
    let mut names: Vec<&'static str> = Vec::new();
    let mut carried: Vec<SettingKey> = Vec::new();
    let mut dropped = false;
    for token in matcher_alternatives(matcher) {
        let on_subagents = event.is_subagent_event();
        let Some((canonical, provider_names)) = canonical_names(adapter, on_subagents, token)
        else {
            // A subagent event's matcher holds subagent types, so nothing in it
            // is an MCP tool.
            if !on_subagents {
                let own = adapter.spells_mcp_tool(token);
                if !own && is_provider_mcp_name(token) {
                    dropped = true;
                    continue;
                }
                if own {
                    let key = SettingKey::Matcher(token.to_owned());
                    if !carried.contains(&key) {
                        carried.push(key);
                    }
                }
            }
            // Never deduplicated: agentspec did not write this one, so it passes
            // through as the author has it.
            alternatives.push(token.to_owned());
            continue;
        };
        if provider_names.is_empty() {
            dropped = true;
            continue;
        }
        for name in provider_names {
            if !names.contains(&name) {
                names.push(name);
                alternatives.push(adapter.exact_matcher(name));
            }
        }
        let key = SettingKey::Matcher(canonical.to_owned());
        if !carried.contains(&key) {
            carried.push(key);
        }
    }
    // An empty matcher runs on every tool or subagent, so one left behind by a
    // dropped tool or subagent type with no name, or by another provider's MCP
    // name, counts as nothing. One the author wrote alone is theirs to keep.
    let nothing_left = dropped && alternatives.iter().all(String::is_empty);
    (!nothing_left).then(|| TranslatedMatcher {
        value: alternatives.join("|"),
        carried,
    })
}

/// The alternatives of a hook's `matcher` that `adapter`'s provider keeps on
/// `event`, as the author wrote them. `None` when it keeps none, and the hook
/// gets no entry for its `matcher` there.
pub fn kept_matcher(adapter: &dyn Adapter, event: HookEvent, matcher: &str) -> Option<String> {
    // Asked of the whole matcher first: an empty alternative on its own is
    // kept, but not one that the others left behind.
    translate_matcher(adapter, event, matcher)?;
    let kept: Vec<&str> = matcher_alternatives(matcher)
        .into_iter()
        .filter(|token| translate_matcher(adapter, event, token).is_some())
        .collect();
    Some(kept.join("|"))
}

/// Strip a leading `./` and the `scripts/` component from a spec's
/// `script` path, yielding the filename `hook_command_anchor` appends
/// under `<anchor>/hooks/scripts/`.
fn script_filename(script: &Path) -> String {
    script
        .components()
        .skip_while(|c| matches!(c, Component::CurDir))
        .skip(1)
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

/// Render `arg` as a single POSIX `sh` word. Wrapping in single quotes
/// suppresses every expansion; the only byte needing further treatment
/// is the closing quote itself, emitted as `'\''` — close, escaped
/// literal, reopen.
fn sh_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// Build canonical `EmittedHookEntry` rows from hook specs.
///
/// Each entry's `command` field is computed by [`hook_command_anchor`],
/// which wraps the user script in a per-event shim invocation. The shape
/// is `<shim> [--mcp <selection>] <user_script> <hook_id> [<arg>…]`, with both
/// anchor-relative paths under the same per-mode base (plugin-root env var for
/// Bundled; `$HOME/<dotdir>` for `MergedUser`; `${CLAUDE_PROJECT_DIR}/<dotdir>`
/// for `MergedProject`). See [`hook_command_anchor`] for the full per-mode
/// shape.
///
/// Each event gets the entry for `matcher` first, and then one for each server
/// of `mcp`, in name order. One that nothing on this provider can fire is left
/// out: a matcher that keeps nothing, or a server for which `mcp_tool_matcher`
/// has no answer.
pub(super) fn build_emitted_hook_entries(
    specs: &[&HookSpec],
    servers: &McpServers,
    provider: Provider,
    dotdir: &str,
    plugin_root_env_var: &'static str,
    emit_mode: HookEmitMode,
) -> Result<Vec<EmittedHookEntry>> {
    let adapter = provider.adapter();
    let mut entries = Vec::new();
    for spec in specs {
        let hook = &spec.frontmatter;
        let filename = script_filename(&hook.script);
        let build = |event: HookEvent,
                     matcher: Option<String>,
                     carried: Vec<SettingKey>,
                     mcp: Option<McpSelection>|
         -> Result<EmittedHookEntry> {
            let option = mcp.as_ref().map(McpSelection::option_value).transpose()?;
            Ok(EmittedHookEntry {
                event,
                matcher,
                carried,
                command: hook_command_anchor(
                    dotdir,
                    plugin_root_env_var,
                    emit_mode,
                    event,
                    &HookInvocation {
                        filename: &filename,
                        hook_id: &hook.id,
                        args: hook.args.as_deref().unwrap_or(&[]),
                        mcp: option.as_deref(),
                    },
                ),
                mcp,
                timeout: hook.timeout,
                fail_closed: hook.fail_closed
                    && adapter
                        .carriable(FileKind::Hooks)
                        .contains(&SettingKind::FailClosed),
                agentspec_id: hook.id.clone(),
            })
        };
        for &event in &hook.events {
            match hook.matcher.as_deref() {
                // A matcher that keeps nothing gets no entry. Writing the entry
                // without its matcher instead would run the hook on every tool, or
                // for every subagent.
                Some(matcher) => {
                    if let Some(translated) = translate_matcher(adapter, event, matcher) {
                        let TranslatedMatcher { value, carried } = translated;
                        entries.push(build(event, Some(value), carried, None)?);
                    }
                }
                None if hook.mcp.is_none() => entries.push(build(event, None, Vec::new(), None)?),
                // An entry with no matcher would run on every tool, not only on
                // those the `mcp` table lists.
                None => {}
            }
            for (logical, McpGrant { tools }) in hook.mcp.iter().flatten() {
                debug_assert!(
                    servers.contains_key(logical),
                    "undeclared MCP server '{logical}' should have been rejected by \
                     validate_semantics"
                );
                let Some(server) = servers.get(logical) else {
                    continue;
                };
                let Some(matcher) = adapter.mcp_tool_matcher(server, logical, tools) else {
                    continue;
                };
                entries.push(build(
                    event,
                    Some(matcher),
                    vec![SettingKey::Mcp(logical.clone())],
                    Some(mcp_selection(adapter, server, logical, tools)),
                )?);
            }
        }
    }
    Ok(entries)
}

/// The calls that `tools` of one declared server covers, on every host that can
/// run the entry `adapter` writes for them.
fn mcp_selection(
    adapter: &dyn Adapter,
    server: &McpServer,
    logical: &str,
    tools: &McpTools,
) -> McpSelection {
    let bundled = adapter.bundled_mcp_server(server);
    let hosts = Provider::VARIANTS
        .iter()
        .filter_map(|&provider| {
            let host = ProviderName::try_from(provider).ok()?;
            let candidates = provider
                .adapter()
                .mcp_candidates(server, logical, tools, bundled);
            Some((host, candidates))
        })
        .collect();
    McpSelection { hosts }
}

/// What one hook entry's command runs, beside the shim.
struct HookInvocation<'a> {
    /// The user script's path under `hooks/scripts/`.
    filename: &'a str,
    hook_id: &'a str,
    args: &'a [String],
    /// The value of the shim's `--mcp` option, or `None` to leave the option out.
    mcp: Option<&'a str>,
}

/// Compute the `command` string for a hook entry given the dotdir, the
/// per-provider plugin-root env var name, the emit mode, the canonical
/// event, and what the entry runs.
///
/// The emitted command invokes the per-event shim with the `--mcp` option when
/// the invocation has one, the user script's path, the hook id, and each
/// argument. The option's value and the arguments are quoted:
/// `<shim> [--mcp <selection>] <user_script> <hook_id> [<arg>…]`, where
/// `<shim>` resolves to
/// `<anchor>/hooks/scripts/_wrappers/<event>.sh` and `<user_script>`
/// resolves to `<anchor>/hooks/scripts/<filename>`. The anchor itself is
/// mode-dependent:
/// - Bundled (Plugin / compile-output mode): `${<plugin_root_env_var>}` —
///   the host runtime sets this variable to the plugin root.
/// - `MergedUser`: `$HOME/<dotdir>`, prefixed by an inline
///   `<plugin_root_env_var>=$HOME/<dotdir>` assignment so plugin-shaped
///   scripts that reference `${<plugin_root_env_var>}/...` for sibling
///   assets keep working at user scope.
/// - `MergedProject`: `${CLAUDE_PROJECT_DIR}/<dotdir>`, prefixed similarly.
///   Cursor's behavior with `${CLAUDE_PROJECT_DIR}` outside plugin scope
///   is not documented — must be verified empirically against a real
///   Cursor build before 1.0.
///
/// Only `args` and `mcp` are quoted via [`sh_quote`]. `env_assignment` and the
/// `$HOME` / `${<plugin_root_env_var>}` / `${CLAUDE_PROJECT_DIR}` anchors
/// are agentspec-authored shell syntax that must keep expanding.
///
/// `dotdir`, `plugin_root_env_var`, and `event` are supplied by the
/// calling adapter or the spec — this helper carries no provider
/// knowledge.
fn hook_command_anchor(
    dotdir: &str,
    plugin_root_env_var: &'static str,
    emit_mode: HookEmitMode,
    event: HookEvent,
    invocation: &HookInvocation<'_>,
) -> String {
    let HookInvocation {
        filename,
        hook_id,
        args,
        mcp,
    } = invocation;
    let (env_assignment, anchor_base) = match emit_mode {
        HookEmitMode::Bundled => (String::new(), format!("${{{plugin_root_env_var}}}")),
        HookEmitMode::MergedUser => {
            let cd = format!("$HOME/{dotdir}");
            (format!("{plugin_root_env_var}={cd} "), cd)
        }
        HookEmitMode::MergedProject => {
            let cd = format!("${{CLAUDE_PROJECT_DIR}}/{dotdir}");
            (format!("{plugin_root_env_var}={cd} "), cd)
        }
    };
    let shim_path = format!(
        "{anchor_base}/hooks/scripts/_wrappers/{}.sh",
        event.snake_case()
    );
    let user_script_path = format!("{anchor_base}/hooks/scripts/{filename}");
    let mcp_option = mcp.map_or_else(String::new, |value| format!(" --mcp {}", sh_quote(value)));
    let mut command =
        format!("{env_assignment}{shim_path}{mcp_option} {user_script_path} {hook_id}");
    for arg in *args {
        command.push(' ');
        command.push_str(&sh_quote(arg));
    }
    command
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use super::*;
    use crate::adapters::{ClaudeAdapter, CursorAdapter};
    use crate::mcp::{ClaudeMcpServer, CursorMcpServer, McpToolName, McpToolNames};
    use crate::spec::HookFrontmatter;

    fn hook_spec(id: &str, events: Vec<HookEvent>) -> HookSpec {
        HookSpec {
            path: PathBuf::from("/tmp/hooks.toml"),
            frontmatter: HookFrontmatter {
                id: id.to_string(),
                events,
                script: format!("scripts/{id}.sh").into(),
                matcher: None,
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

    fn matching(id: &str, events: Vec<HookEvent>, matcher: &str) -> HookSpec {
        let mut spec = hook_spec(id, events);
        spec.frontmatter.matcher = Some(matcher.to_owned());
        spec
    }

    /// The entries `specs` compile to for `provider`, as `synthesize_hooks`
    /// builds them.
    fn entries_for(provider: Provider, specs: &[&HookSpec]) -> Vec<EmittedHookEntry> {
        build_emitted_hook_entries(
            specs,
            &McpServers::new(),
            provider,
            ".dot",
            "PLUGIN_ROOT",
            HookEmitMode::Bundled,
        )
        .expect("entries")
    }

    fn synthesize(provider: Provider, spec: &HookSpec) -> HookSynthesis {
        synthesize_with(provider, spec, &McpServers::new())
    }

    fn synthesize_with(provider: Provider, spec: &HookSpec, servers: &McpServers) -> HookSynthesis {
        synthesize_hooks(
            provider,
            ".dot",
            "PLUGIN_ROOT",
            &[spec],
            servers,
            HookEmitMode::Bundled,
            |_| Ok(String::from("{}")),
        )
        .expect("synthesize")
    }

    fn invocation<'a>(
        filename: &'a str,
        hook_id: &'a str,
        args: &'a [String],
    ) -> HookInvocation<'a> {
        HookInvocation {
            filename,
            hook_id,
            args,
            mcp: None,
        }
    }

    fn shim_names(synthesis: &HookSynthesis) -> Vec<String> {
        synthesis
            .files
            .iter()
            .filter(|f| f.path.starts_with("hooks/scripts/_wrappers"))
            .filter_map(|f| f.path.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn build_shim_files_deduplicates_per_event_per_provider() {
        // Two specs both targeting `pre_tool_use` → exactly one shim file
        // per provider. Deduplication is provider-scoped: each provider's
        // tree gets its own copy with provider-specific jq programs.
        let a = hook_spec("audit-bash", vec![HookEvent::PreToolUse]);
        let b = hook_spec("audit-edit", vec![HookEvent::PreToolUse]);
        let specs: Vec<&HookSpec> = vec![&a, &b];

        let claude = build_shim_files(Provider::Claude, &entries_for(Provider::Claude, &specs));
        assert_eq!(claude.len(), 1, "expected 1 Claude shim, got {claude:?}");
        assert_eq!(claude[0].provider, Provider::Claude);
        assert!(
            claude[0]
                .path
                .ends_with("hooks/scripts/_wrappers/pre_tool_use.sh"),
            "unexpected Claude shim path: {:?}",
            claude[0].path
        );

        let cursor = build_shim_files(Provider::Cursor, &entries_for(Provider::Cursor, &specs));
        assert_eq!(cursor.len(), 1, "expected 1 Cursor shim, got {cursor:?}");
        assert_eq!(cursor[0].provider, Provider::Cursor);
        assert!(
            cursor[0]
                .path
                .ends_with("hooks/scripts/_wrappers/pre_tool_use.sh"),
            "unexpected Cursor shim path: {:?}",
            cursor[0].path
        );

        // Provider-specific content: bytes differ even though path is
        // identically-shaped across providers.
        assert_ne!(
            claude[0].content, cursor[0].content,
            "Claude and Cursor shim bytes should differ"
        );
    }

    #[test]
    fn build_shim_files_without_entries_returns_empty_vec() {
        // Empty input → no shims. Guards against accidentally emitting an
        // empty `_wrappers/` directory or stray files when no hooks are
        // configured.
        assert!(build_shim_files(Provider::Claude, &[]).is_empty());
        assert!(build_shim_files(Provider::Cursor, &[]).is_empty());
    }

    #[test]
    fn build_shim_files_opencode_returns_empty_vec() {
        // OpenCode's adapter doesn't emit hooks. Even if the helper is
        // accidentally called with `Provider::OpenCode`, it must return
        // an empty Vec rather than panicking or emitting incorrect output.
        let a = hook_spec("init", vec![HookEvent::SessionStart]);
        let specs: Vec<&HookSpec> = vec![&a];
        let entries = entries_for(Provider::OpenCode, &specs);
        assert_eq!(entries.len(), 1);
        assert!(build_shim_files(Provider::OpenCode, &entries).is_empty());
    }

    #[test]
    fn build_shim_files_emits_one_per_distinct_event() {
        // Three specs across two events → 2 shims per provider. Source
        // order is preserved (the `Vec::contains` dedup keeps insertion
        // order), so iteration is deterministic.
        let a = hook_spec("a", vec![HookEvent::PreToolUse]);
        let b = hook_spec("b", vec![HookEvent::PreToolUse]);
        let c = hook_spec("c", vec![HookEvent::SessionStart]);
        let specs: Vec<&HookSpec> = vec![&a, &b, &c];
        let claude = build_shim_files(Provider::Claude, &entries_for(Provider::Claude, &specs));
        assert_eq!(claude.len(), 2);
        assert!(
            claude[0].path.ends_with("_wrappers/pre_tool_use.sh"),
            "first shim should be pre_tool_use, got: {:?}",
            claude[0].path
        );
        assert!(
            claude[1].path.ends_with("_wrappers/session_start.sh"),
            "second shim should be session_start, got: {:?}",
            claude[1].path
        );
    }

    /// A multi-event spec produces several entries but loses its body only if
    /// all of them vanish, so the dedup collapses them to one delivery.
    #[test]
    fn synthesize_hooks_records_one_body_delivery_per_spec() {
        let multi = hook_spec(
            "multi",
            vec![HookEvent::PreToolUse, HookEvent::SessionStart],
        );
        let single = hook_spec("single", vec![HookEvent::SessionStart]);
        let specs: Vec<&HookSpec> = vec![&multi, &single];

        let synthesis = synthesize_hooks(
            Provider::Claude,
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            &specs,
            &McpServers::new(),
            HookEmitMode::Bundled,
            |_| Ok(String::from("{}")),
        )
        .expect("synthesize");

        assert_eq!(synthesis.entries.len(), 3, "2 events + 1 event");
        let ids: Vec<&str> = synthesis
            .deliveries
            .iter()
            .map(super::Delivery::spec_id)
            .collect();
        assert_eq!(ids, vec!["multi", "single"]);
        assert!(
            synthesis
                .deliveries
                .iter()
                .all(|d| *d.setting() == SettingKey::Body
                    && d.kind() == FileKind::Hooks
                    && d.file() == Path::new("hooks/hooks.json")),
            "every hook delivery is a Body registration anchored on hooks/hooks.json: {:?}",
            synthesis.deliveries
        );
    }

    /// A multi-event spec's entries all carry the setting, so the dedup
    /// collapses them to one delivery, as it does for `Body`.
    #[test]
    fn synthesize_hooks_records_one_fail_closed_delivery_per_spec() {
        let mut multi = hook_spec(
            "multi",
            vec![HookEvent::PreToolUse, HookEvent::UserPromptSubmit],
        );
        multi.frontmatter.fail_closed = true;
        let specs: Vec<&HookSpec> = vec![&multi];

        let synthesis = synthesize_hooks(
            Provider::Claude,
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            &specs,
            &McpServers::new(),
            HookEmitMode::Bundled,
            |_| Ok(String::from("{}")),
        )
        .expect("synthesize");

        let settings: Vec<&SettingKey> = synthesis
            .deliveries
            .iter()
            .map(super::Delivery::setting)
            .collect();
        assert_eq!(settings, [&SettingKey::Body, &SettingKey::FailClosed]);
    }

    /// The anchor is the same in every emit mode. Merged mode writes no
    /// `hooks/hooks.json` — the registration lands in the provider's host file
    /// — so the path is a stable identity for the subtraction rather than a
    /// file the author can open, and the subtraction must not vary by mode.
    #[test]
    fn synthesize_hooks_anchors_deliveries_identically_in_every_emit_mode() {
        let spec = hook_spec("startup", vec![HookEvent::SessionStart]);
        let specs: Vec<&HookSpec> = vec![&spec];

        let of_mode = |mode| {
            synthesize_hooks(
                Provider::Claude,
                ".claude",
                "CLAUDE_PLUGIN_ROOT",
                &specs,
                &McpServers::new(),
                mode,
                |_| Ok(String::from("{}")),
            )
            .expect("synthesize")
            .deliveries
        };

        let bundled = of_mode(HookEmitMode::Bundled);
        assert_eq!(bundled, of_mode(HookEmitMode::MergedUser));
        assert_eq!(bundled, of_mode(HookEmitMode::MergedProject));
        assert_eq!(bundled.len(), 1);
    }

    /// No hook specs means no entries, so no spec is recorded as delivered —
    /// which is what makes a dropped hook reportable rather than assumed.
    #[test]
    fn synthesize_hooks_records_no_deliveries_without_specs() {
        let synthesis = synthesize_hooks(
            Provider::Claude,
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            &[],
            &McpServers::new(),
            HookEmitMode::Bundled,
            |_| Ok(String::from("{}")),
        )
        .expect("synthesize");
        assert!(synthesis.deliveries.is_empty());
    }

    #[test]
    fn build_emitted_hook_entries_expands_multi_event_spec() {
        let spec = hook_spec(
            "multi",
            vec![HookEvent::PreToolUse, HookEvent::SessionStart],
        );
        let specs: Vec<&HookSpec> = vec![&spec];
        let entries = build_emitted_hook_entries(
            &specs,
            &McpServers::new(),
            Provider::Claude,
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
        )
        .expect("entries");
        assert_eq!(
            entries.len(),
            2,
            "one spec with 2 events should produce 2 entries"
        );
        assert_eq!(entries[0].event, HookEvent::PreToolUse);
        assert_eq!(entries[1].event, HookEvent::SessionStart);
        assert_eq!(entries[0].agentspec_id, "multi");
        assert_eq!(entries[1].agentspec_id, "multi");
        assert!(entries[0].command.contains("_wrappers/pre_tool_use.sh"));
        assert!(entries[1].command.contains("_wrappers/session_start.sh"));
    }

    #[test]
    fn build_emitted_hook_entries_forwards_args_from_frontmatter() {
        // Exercises the field this phase adds through the actual call
        // site — `s.frontmatter.args.as_deref().unwrap_or(&[])` inside
        // `build_emitted_hook_entries` — rather than only through
        // `hook_command_anchor` called directly with a hand-built slice.
        let mut spec = hook_spec("audit", vec![HookEvent::PreToolUse]);
        spec.frontmatter.args = Some(vec!["--strict".to_string(), "two words".to_string()]);
        let specs: Vec<&HookSpec> = vec![&spec];
        let entries = build_emitted_hook_entries(
            &specs,
            &McpServers::new(),
            Provider::Claude,
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
        )
        .expect("entries");
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].command.ends_with("audit '--strict' 'two words'"),
            "expected quoted args appended after the hook id, got: {}",
            entries[0].command
        );
    }

    /// `(value, carried)` of a translated tool-event matcher.
    fn translate(
        adapter: &dyn crate::adapters::Adapter,
        matcher: &str,
    ) -> Option<(String, Vec<SettingKey>)> {
        translate_matcher(adapter, HookEvent::PreToolUse, matcher).map(|t| (t.value, t.carried))
    }

    fn matchers(names: &[&str]) -> Vec<SettingKey> {
        names
            .iter()
            .map(|name| SettingKey::Matcher((*name).to_owned()))
            .collect()
    }

    #[test]
    fn has_mcp_prefix_accepts_names_and_simple_patterns_only() {
        for (token, prefix, expected) in [
            ("mcp__quip__search_documents", "mcp__", true),
            ("^mcp__quip__.*$", "mcp__", true),
            ("mcp__.*__delete.*", "mcp__", true),
            ("MCP:search", "MCP:", true),
            ("^MCP:", "MCP:", true),
            ("mcp__(a|b)__x", "mcp__", false),
            ("mcp__quip__[a-z]+", "mcp__", false),
            ("xmcp__a", "mcp__", false),
            ("MCP:search", "mcp__", false),
        ] {
            assert_eq!(has_mcp_prefix(token, prefix), expected, "{token}");
        }
    }

    #[test]
    fn translate_matcher_splits_and_translates() {
        assert_eq!(
            translate(&ClaudeAdapter, "shell|read"),
            Some(("Bash|Read".to_owned(), matchers(&["shell", "read"])))
        );
    }

    #[test]
    fn translate_matcher_passes_through_non_canonical() {
        assert_eq!(
            translate(&ClaudeAdapter, "mcp__memory__create"),
            Some((
                "mcp__memory__create".to_owned(),
                matchers(&["mcp__memory__create"])
            ))
        );
        assert_eq!(
            translate(&ClaudeAdapter, "NotebookEdit"),
            Some(("NotebookEdit".to_owned(), vec![]))
        );
    }

    #[test]
    fn translate_matcher_mixed_canonical_and_non_canonical() {
        assert_eq!(
            translate(&CursorAdapter, "shell|mcp__memory__create"),
            Some(("^Shell$".to_owned(), matchers(&["shell"])))
        );
    }

    /// Without a mark that something was dropped, either matcher would become
    /// an empty one on Cursor, which runs on every tool.
    #[test]
    fn translate_matcher_with_only_another_provider_s_mcp_name_is_none() {
        for matcher in ["mcp__memory__create", "mcp__memory__create|"] {
            assert_eq!(translate(&CursorAdapter, matcher), None, "{matcher}");
            assert_eq!(
                translate(&ClaudeAdapter, matcher),
                Some((matcher.to_owned(), matchers(&["mcp__memory__create"])))
            );
        }
        assert_eq!(translate(&ClaudeAdapter, "MCP:create"), None);
    }

    #[test]
    fn translate_matcher_gives_each_provider_its_own_mcp_name() {
        let matcher = "MCP:create|mcp__memory__create";
        assert_eq!(
            translate(&CursorAdapter, matcher),
            Some(("MCP:create".to_owned(), matchers(&["MCP:create"])))
        );
        assert_eq!(
            translate(&ClaudeAdapter, matcher),
            Some((
                "mcp__memory__create".to_owned(),
                matchers(&["mcp__memory__create"])
            ))
        );
    }

    #[test]
    fn translate_matcher_passes_a_group_of_mcp_names_to_every_provider() {
        for adapter in [
            &ClaudeAdapter as &dyn crate::adapters::Adapter,
            &CursorAdapter,
        ] {
            assert_eq!(
                translate(adapter, "mcp__(a|b)__x"),
                Some(("mcp__(a|b)__x".to_owned(), vec![]))
            );
        }
    }

    #[test]
    fn translate_matcher_drops_a_tool_with_no_name() {
        assert_eq!(
            translate(&CursorAdapter, "shell|question"),
            Some(("^Shell$".to_owned(), matchers(&["shell"])))
        );
    }

    #[test]
    fn translate_matcher_with_only_unnamed_tools_is_none() {
        assert_eq!(translate(&CursorAdapter, "question"), None);
        assert_eq!(translate(&CursorAdapter, "question|"), None);
    }

    #[test]
    fn translate_matcher_keeps_an_empty_matcher() {
        assert_eq!(translate(&CursorAdapter, ""), Some((String::new(), vec![])));
    }

    #[test]
    fn translate_matcher_writes_a_shared_name_once() {
        assert_eq!(
            translate(&CursorAdapter, "edit|write"),
            Some(("^Write$".to_owned(), matchers(&["edit", "write"])))
        );
    }

    #[test]
    fn translate_matcher_writes_every_name_of_a_tool() {
        assert_eq!(
            translate(&CursorAdapter, "subagent"),
            Some(("^Task$|^Subagent$".to_owned(), matchers(&["subagent"])))
        );
    }

    #[test]
    fn translate_matcher_keeps_repeated_pattern_fragments() {
        assert_eq!(
            translate(&CursorAdapter, "(a|b)|(c|b)"),
            Some(("(a|b)|(c|b)".to_owned(), vec![]))
        );
    }

    /// Each group holds a canonical name the provider renames, drops, or shares.
    #[test]
    fn translate_matcher_leaves_a_group_as_written() {
        for (adapter, matcher, expected) in [
            (
                &CursorAdapter as &dyn crate::adapters::Adapter,
                "MCP:(get|write|del)|write",
                "MCP:(get|write|del)|^Write$",
            ),
            (
                &CursorAdapter,
                "MCP:(list|tasks|add)",
                "MCP:(list|tasks|add)",
            ),
            (&CursorAdapter, "MCP:(list|glob)", "MCP:(list|glob)"),
            (
                &ClaudeAdapter,
                "mcp__x__(get|write)|write",
                "mcp__x__(get|write)|Write",
            ),
        ] {
            let value = translate(adapter, matcher).map(|(value, _)| value);
            assert_eq!(value.as_deref(), Some(expected));
        }
    }

    #[test]
    fn translate_matcher_subagent_event() {
        let result = translate_matcher(&ClaudeAdapter, HookEvent::SubagentStart, "general|explore")
            .expect("subagent matcher");
        assert_eq!(result.value, "general-purpose|Explore");
        assert_eq!(result.carried, matchers(&["general", "explore"]));

        for (matcher, expected) in [
            (
                "general|explore",
                Some((
                    "^generalPurpose$|^general-purpose$|^explore$",
                    &["general", "explore"][..],
                )),
            ),
            ("plan", None),
            ("plan|", None),
            (
                "general|plan",
                Some(("^generalPurpose$|^general-purpose$", &["general"])),
            ),
            ("^plan$", Some(("^plan$", &[]))),
            ("my-agent", Some(("my-agent", &[]))),
            (
                "general|general",
                Some(("^generalPurpose$|^general-purpose$", &["general"])),
            ),
        ] {
            let translated = translate_matcher(&CursorAdapter, HookEvent::SubagentStart, matcher)
                .map(|t| (t.value, t.carried));
            let expected = expected.map(|(value, carried)| (value.to_owned(), matchers(carried)));
            assert_eq!(translated, expected, "{matcher}");
        }
    }

    #[test]
    fn translate_matcher_subagent_pass_through() {
        let result = translate_matcher(&CursorAdapter, HookEvent::SubagentStart, "custom-agent")
            .expect("subagent matcher");
        assert_eq!(result.value, "custom-agent");
    }

    #[test]
    fn kept_matcher_leaves_out_what_the_provider_drops() {
        let claude: &dyn crate::adapters::Adapter = &ClaudeAdapter;
        for (adapter, matcher, expected) in [
            (claude, "shell|MCP:search", Some("shell")),
            (&CursorAdapter, "shell|MCP:search", Some("shell|MCP:search")),
            (&CursorAdapter, "question|write", Some("write")),
            (claude, "MCP:search", None),
            (&CursorAdapter, "question|", None),
            (&CursorAdapter, "question|write|", Some("write|")),
            (claude, "mcp__(a|b)__x", Some("mcp__(a|b)__x")),
            (claude, "", Some("")),
        ] {
            assert_eq!(
                kept_matcher(adapter, HookEvent::PreToolUse, matcher).as_deref(),
                expected,
                "{matcher}"
            );
        }
    }

    #[test]
    fn synthesize_hooks_emits_nothing_for_a_hook_with_no_tool_left() {
        let spec = matching("ask", vec![HookEvent::PreToolUse], "question");
        let synthesis = synthesize(Provider::Cursor, &spec);
        assert!(synthesis.entries.is_empty(), "{:?}", synthesis.entries);
        assert_eq!(shim_names(&synthesis), Vec::<String>::new());
        assert!(
            synthesis.deliveries.is_empty(),
            "{:?}",
            synthesis.deliveries
        );
    }

    #[test]
    fn synthesize_hooks_emits_nothing_for_a_hook_with_no_subagent_type_left() {
        let spec = matching(
            "ask",
            vec![HookEvent::SubagentStart, HookEvent::SubagentStop],
            "plan",
        );
        let synthesis = synthesize(Provider::Cursor, &spec);
        assert!(synthesis.entries.is_empty(), "{:?}", synthesis.entries);
        assert_eq!(shim_names(&synthesis), Vec::<String>::new());
        assert!(
            synthesis.deliveries.is_empty(),
            "{:?}",
            synthesis.deliveries
        );
    }

    /// `shell` is a tool and `plan` a subagent type, so each passes through on
    /// the event where it is not canonical.
    #[test]
    fn synthesize_hooks_reads_a_name_by_the_kind_of_event() {
        let spec = matching(
            "guard",
            vec![HookEvent::SubagentStart, HookEvent::PreToolUse],
            "shell|plan",
        );
        let synthesis = synthesize(Provider::Cursor, &spec);
        assert_eq!(
            entry_matchers(&synthesis),
            [Some("shell"), Some("^Shell$|plan")]
        );
        assert_eq!(
            delivered(&synthesis),
            [&SettingKey::Body, &SettingKey::Matcher("shell".to_owned())]
        );
    }

    /// The subagent entry comes first and carries no tool, so its tools have
    /// to be read off the later one.
    #[test]
    fn synthesize_hooks_records_matched_tools_from_any_entry() {
        let spec = matching(
            "guard",
            vec![HookEvent::SubagentStart, HookEvent::PreToolUse],
            "question|shell",
        );
        let synthesis = synthesize(Provider::Cursor, &spec);
        let matchers: Vec<Option<&str>> = synthesis
            .entries
            .iter()
            .map(|e| e.matcher.as_deref())
            .collect();
        assert_eq!(matchers, [Some("question|shell"), Some("^Shell$")]);

        let matched: Vec<&SettingKey> = synthesis
            .deliveries
            .iter()
            .map(super::Delivery::setting)
            .filter(|s| **s != SettingKey::Body)
            .collect();
        assert_eq!(matched, [&SettingKey::Matcher("shell".to_owned())]);
    }

    /// The name is dropped on the tool event only: a subagent event's matcher
    /// holds subagent types, so nothing in it is another provider's MCP name.
    #[test]
    fn synthesize_hooks_drops_another_provider_s_mcp_name_on_the_tool_event_alone() {
        let spec = matching(
            "guard",
            vec![HookEvent::SubagentStart, HookEvent::PreToolUse],
            "mcp__quip__search",
        );
        let synthesis = synthesize(Provider::Cursor, &spec);
        let entries: Vec<(HookEvent, Option<&str>)> = synthesis
            .entries
            .iter()
            .map(|e| (e.event, e.matcher.as_deref()))
            .collect();
        assert_eq!(
            entries,
            [(HookEvent::SubagentStart, Some("mcp__quip__search"))]
        );
        let settings: Vec<&SettingKey> = synthesis
            .deliveries
            .iter()
            .map(super::Delivery::setting)
            .collect();
        assert_eq!(settings, [&SettingKey::Body]);
    }

    fn listed(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    /// A `pre_tool_use` hook, `guard`, with this `matcher` and `mcp` table.
    fn on_mcp(matcher: Option<&str>, table: &[(&str, McpTools)]) -> HookSpec {
        let mut spec = hook_spec("guard", vec![HookEvent::PreToolUse]);
        spec.frontmatter.matcher = matcher.map(str::to_owned);
        spec.frontmatter.mcp = Some(
            table
                .iter()
                .map(|(server, tools)| {
                    let tools = tools.clone();
                    ((*server).to_owned(), McpGrant { tools })
                })
                .collect(),
        );
        spec
    }

    /// `quip` and `jira`, each registered under its own name everywhere.
    fn plain_servers() -> McpServers {
        ["quip", "jira"]
            .map(|name| (name.to_owned(), McpServer::default()))
            .into()
    }

    fn tool_names(entries: &[(&str, Option<&str>)]) -> McpToolNames {
        entries
            .iter()
            .map(|(name, real)| {
                let real = real.map_or(McpToolName::Absent, |real| {
                    McpToolName::Real(real.to_owned())
                });
                ((*name).to_owned(), real)
            })
            .collect()
    }

    fn entry_matchers(synthesis: &HookSynthesis) -> Vec<Option<&str>> {
        synthesis
            .entries
            .iter()
            .map(|e| e.matcher.as_deref())
            .collect()
    }

    fn delivered(synthesis: &HookSynthesis) -> Vec<&SettingKey> {
        synthesis
            .deliveries
            .iter()
            .map(super::Delivery::setting)
            .collect()
    }

    #[test]
    fn matcher_and_mcp_each_add_the_entries_they_name() {
        let shell_and_mcp = on_mcp(Some("shell"), &[("quip", listed(&["create"]))]);
        let only_mcp = on_mcp(None, &[("quip", listed(&["create"]))]);
        let only_matcher = matching("guard", vec![HookEvent::PreToolUse], "shell");
        let neither = hook_spec("guard", vec![HookEvent::PreToolUse]);
        for (spec, claude, cursor) in [
            (
                &shell_and_mcp,
                vec![Some("Bash"), Some("mcp__quip__create")],
                vec![Some("^Shell$"), Some("^MCP:create$")],
            ),
            (
                &only_mcp,
                vec![Some("mcp__quip__create")],
                vec![Some("^MCP:create$")],
            ),
            (&only_matcher, vec![Some("Bash")], vec![Some("^Shell$")]),
            (&neither, vec![None], vec![None]),
        ] {
            for (provider, expected) in [(Provider::Claude, claude), (Provider::Cursor, cursor)] {
                let synthesis = synthesize_with(provider, spec, &plain_servers());
                assert_eq!(entry_matchers(&synthesis), expected, "{provider}");
            }
        }
    }

    /// An entry with no matcher, or an empty one, runs on every tool.
    #[test]
    fn every_entry_from_mcp_has_a_matcher() {
        for matcher in [None, Some("question"), Some("shell"), Some("")] {
            for tools in [listed(&["create"]), McpTools::All] {
                let spec = on_mcp(matcher, &[("quip", tools)]);
                for provider in [Provider::Claude, Provider::Cursor] {
                    let synthesis = synthesize_with(provider, &spec, &plain_servers());
                    for entry in &synthesis.entries {
                        let written = entry.matcher.as_deref();
                        assert!(
                            written.is_some_and(|m| entry.mcp.is_none() || !m.is_empty()),
                            "{provider}: {entry:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn each_event_gets_one_entry_per_server_in_name_order() {
        let mut spec = on_mcp(
            None,
            &[("quip", listed(&["create"])), ("jira", listed(&["get"]))],
        );
        spec.frontmatter.events = vec![HookEvent::PreToolUse, HookEvent::PostToolUse];
        let synthesis = synthesize_with(Provider::Claude, &spec, &plain_servers());
        let entries: Vec<(HookEvent, Option<&str>)> = synthesis
            .entries
            .iter()
            .map(|e| (e.event, e.matcher.as_deref()))
            .collect();
        assert_eq!(
            entries,
            [
                (HookEvent::PreToolUse, Some("mcp__jira__get")),
                (HookEvent::PreToolUse, Some("mcp__quip__create")),
                (HookEvent::PostToolUse, Some("mcp__jira__get")),
                (HookEvent::PostToolUse, Some("mcp__quip__create")),
            ]
        );
        assert_eq!(
            delivered(&synthesis),
            [
                &SettingKey::Mcp("jira".to_owned()),
                &SettingKey::Body,
                &SettingKey::Mcp("quip".to_owned()),
            ]
        );
    }

    #[test]
    fn a_hook_on_a_whole_server_alone_emits_nothing_on_cursor() {
        let spec = on_mcp(None, &[("quip", McpTools::All)]);
        let claude = synthesize_with(Provider::Claude, &spec, &plain_servers());
        assert_eq!(entry_matchers(&claude), [Some("mcp__quip__.*")]);

        let cursor = synthesize_with(Provider::Cursor, &spec, &plain_servers());
        assert!(cursor.entries.is_empty(), "{:?}", cursor.entries);
        assert_eq!(shim_names(&cursor), Vec::<String>::new());
        assert!(cursor.deliveries.is_empty(), "{:?}", cursor.deliveries);
    }

    #[test]
    fn one_tool_name_on_two_servers_gives_two_entries_with_one_matcher_on_cursor() {
        let spec = on_mcp(
            None,
            &[("quip", listed(&["create"])), ("jira", listed(&["create"]))],
        );
        let synthesis = synthesize_with(Provider::Cursor, &spec, &plain_servers());
        assert_eq!(
            entry_matchers(&synthesis),
            [Some("^MCP:create$"), Some("^MCP:create$")]
        );
    }

    #[test]
    fn a_matcher_that_keeps_nothing_leaves_the_server_entries() {
        let spec = on_mcp(Some("question"), &[("quip", listed(&["create"]))]);
        let cursor = synthesize_with(Provider::Cursor, &spec, &plain_servers());
        assert_eq!(entry_matchers(&cursor), [Some("^MCP:create$")]);
        let claude = synthesize_with(Provider::Claude, &spec, &plain_servers());
        assert_eq!(
            entry_matchers(&claude),
            [Some("AskUserQuestion"), Some("mcp__quip__create")]
        );
    }

    #[test]
    fn a_hook_whose_mcp_tools_are_all_false_emits_nothing() {
        let absent = tool_names(&[("create", None)]);
        let servers = McpServers::from([(
            "quip".to_owned(),
            McpServer {
                claude: Some(ClaudeMcpServer {
                    tool_names: Some(absent.clone()),
                    ..ClaudeMcpServer::default()
                }),
                cursor: Some(CursorMcpServer {
                    tool_names: Some(absent),
                    ..CursorMcpServer::default()
                }),
                opencode: None,
            },
        )]);
        let spec = on_mcp(None, &[("quip", listed(&["create"]))]);
        for provider in [Provider::Claude, Provider::Cursor] {
            let synthesis = synthesize_with(provider, &spec, &servers);
            assert!(synthesis.entries.is_empty(), "{:?}", synthesis.entries);
            assert_eq!(shim_names(&synthesis), Vec::<String>::new());
            assert!(
                synthesis.deliveries.is_empty(),
                "{:?}",
                synthesis.deliveries
            );
        }
    }

    /// `inspect` reads `fail_closed` off a hook's first entry alone, so it would
    /// not show a later one that lost the setting.
    #[test]
    fn every_entry_keeps_the_hook_s_timeout_and_fail_closed() {
        let mut spec = on_mcp(Some("shell"), &[("quip", listed(&["create"]))]);
        spec.frontmatter.timeout = Some(7);
        spec.frontmatter.fail_closed = true;
        let synthesis = synthesize_with(Provider::Claude, &spec, &plain_servers());
        let kept: Vec<(Option<u32>, bool)> = synthesis
            .entries
            .iter()
            .map(|e| (e.timeout, e.fail_closed))
            .collect();
        assert_eq!(kept, [(Some(7), true), (Some(7), true)]);
    }

    #[test]
    fn a_claude_entry_covers_both_copies_of_a_bundled_server_on_cursor() {
        let candidates = |on_cursor: &str| {
            let servers = McpServers::from([(
                "quip".to_owned(),
                McpServer {
                    claude: Some(ClaudeMcpServer {
                        server: None,
                        plugin: Some("work-tools".to_owned()),
                        tool_names: Some(tool_names(&[("create", Some("save"))])),
                    }),
                    cursor: Some(CursorMcpServer {
                        server: None,
                        tool_names: Some(tool_names(&[("create", Some(on_cursor))])),
                    }),
                    opencode: None,
                },
            )]);
            let spec = on_mcp(None, &[("quip", listed(&["create"]))]);
            let mut synthesis = synthesize_with(Provider::Claude, &spec, &servers);
            let mut selection = synthesis
                .entries
                .pop()
                .and_then(|entry| entry.mcp)
                .expect("an entry with a selection");
            let of_host = |hosts: &mut std::collections::BTreeMap<_, Vec<_>>, host| {
                hosts
                    .remove(&host)
                    .expect("every host that runs hooks")
                    .len()
            };
            (
                of_host(&mut selection.hosts, ProviderName::Claude),
                of_host(&mut selection.hosts, ProviderName::Cursor),
            )
        };
        assert_eq!(candidates("make"), (1, 2));
        assert_eq!(candidates("save"), (1, 1));
    }

    #[test]
    fn hook_command_anchor_puts_the_selection_before_the_script_as_one_word() {
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &HookInvocation {
                mcp: Some(r#"{"hosts":{"claude":[]}}"#),
                ..invocation("audit.sh", "audit-bash", &["--strict".to_owned()])
            },
        );
        assert_eq!(
            cmd,
            r#"${CLAUDE_PLUGIN_ROOT}/hooks/scripts/_wrappers/pre_tool_use.sh --mcp '{"hosts":{"claude":[]}}' ${CLAUDE_PLUGIN_ROOT}/hooks/scripts/audit.sh audit-bash '--strict'"#
        );
    }

    #[test]
    fn hook_command_anchor_bundled_invokes_shim_with_user_script_and_hook_id() {
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &[]),
        );
        assert_eq!(
            cmd,
            "${CLAUDE_PLUGIN_ROOT}/hooks/scripts/_wrappers/pre_tool_use.sh ${CLAUDE_PLUGIN_ROOT}/hooks/scripts/audit.sh audit-bash"
        );
    }

    #[test]
    fn hook_command_anchor_no_args_merged_user_unchanged() {
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::MergedUser,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &[]),
        );
        assert_eq!(
            cmd,
            "CLAUDE_PLUGIN_ROOT=$HOME/.claude $HOME/.claude/hooks/scripts/_wrappers/pre_tool_use.sh $HOME/.claude/hooks/scripts/audit.sh audit-bash"
        );
    }

    #[test]
    fn hook_command_anchor_no_args_merged_project_unchanged() {
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::MergedProject,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &[]),
        );
        assert_eq!(
            cmd,
            "CLAUDE_PLUGIN_ROOT=${CLAUDE_PROJECT_DIR}/.claude ${CLAUDE_PROJECT_DIR}/.claude/hooks/scripts/_wrappers/pre_tool_use.sh ${CLAUDE_PROJECT_DIR}/.claude/hooks/scripts/audit.sh audit-bash"
        );
    }

    #[test]
    fn hook_command_anchor_empty_args_list_matches_no_args() {
        let no_args = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &[]),
        );
        let empty_args: Vec<String> = Vec::new();
        let with_empty_list = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &empty_args),
        );
        assert_eq!(no_args, with_empty_list);
        assert!(
            !no_args.ends_with(' '),
            "no trailing space when there are no args: {no_args:?}"
        );
    }

    #[test]
    fn hook_command_anchor_empty_string_arg_emits_quoted_empty_word() {
        // Distinguishes `args = []` (previous test) from `args = [""]`: an
        // empty-list entry and a one-empty-string-argument entry look
        // similar on the page but must compose differently — the latter
        // raises the script's `$#` by one.
        let args = vec![String::new()];
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &args),
        );
        assert!(
            cmd.ends_with("audit-bash ''"),
            "expected a trailing quoted-empty word, got: {cmd}"
        );
    }

    #[test]
    fn hook_command_anchor_two_entries_same_script_differ_only_in_args() {
        // Models the feature's motivating case: two `hooks.toml` entries
        // naming the same script. Holding every other input fixed isolates
        // `args` as the one axis of variation the composed command carries.
        let cmd_a = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("shared.sh", "shared-hook", &["one".to_string()]),
        );
        let cmd_b = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("shared.sh", "shared-hook", &["two".to_string()]),
        );
        assert_ne!(cmd_a, cmd_b);
        assert_eq!(
            cmd_a.strip_suffix("'one'").expect("cmd_a ends with 'one'"),
            cmd_b.strip_suffix("'two'").expect("cmd_b ends with 'two'"),
            "everything but the trailing argument should be identical"
        );
    }

    #[test]
    fn sh_quote_wraps_plain_value() {
        assert_eq!(sh_quote("plain"), "'plain'");
    }

    #[test]
    fn sh_quote_escapes_embedded_single_quote() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn sh_quote_suppresses_command_substitution() {
        assert_eq!(sh_quote("$(echo pwned)"), "'$(echo pwned)'");
    }

    #[test]
    fn sh_quote_preserves_utf8() {
        assert_eq!(sh_quote("café-日本-ñ"), "'café-日本-ñ'");
    }

    #[test]
    fn hook_command_anchor_round_trips_through_sh_c() {
        // The only test where a real shell parses agentspec's own
        // emission. Rather than exercising the full canonical-translation
        // shim (which needs `jq`), stand a marker script in at the shim's
        // path so `sh -c` runs *something* real at that position — proving
        // `sh_quote`'s composition survives an actual shell parse, not
        // just Rust-side string equality.
        let dir = tempfile::tempdir().expect("tempdir");
        let wrapper_dir = dir.path().join("hooks").join("scripts").join("_wrappers");
        std::fs::create_dir_all(&wrapper_dir).expect("mkdir wrappers");
        let marker = dir.path().join("argv.txt");
        let wrapper = wrapper_dir.join("pre_tool_use.sh");
        std::fs::write(
            &wrapper,
            format!(
                "#!/usr/bin/env sh\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > '{}'\n",
                marker.display()
            ),
        )
        .expect("write wrapper");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&wrapper).expect("metadata").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&wrapper, perms).expect("chmod wrapper");
        }

        let args = vec![
            "has space".to_string(),
            "it's".to_string(),
            "\"quoted\"".to_string(),
            "$(echo pwned)".to_string(),
            ";".to_string(),
            "|".to_string(),
            String::new(),
            "café-日本-ñ".to_string(),
        ];
        let cmd = hook_command_anchor(
            ".claude",
            "CLAUDE_PLUGIN_ROOT",
            HookEmitMode::Bundled,
            HookEvent::PreToolUse,
            &invocation("audit.sh", "audit-bash", &args),
        );

        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .env("CLAUDE_PLUGIN_ROOT", dir.path())
            .status()
            .expect("run composed command");
        assert!(status.success(), "composed command exited non-zero: {cmd}");

        let raw = std::fs::read(&marker).expect("read marker");
        let mut observed: Vec<&[u8]> = raw.split(|&b| b == 0).collect();
        if observed.last() == Some(&&b""[..]) {
            observed.pop();
        }
        // The wrapper's own `$@` starts at the user script path (its `$0`
        // is the wrapper itself, uncounted) — index 0 is the user script
        // path, index 1 is the hook id, and the forwarded args start at 2.
        let observed_args: Vec<String> = observed[2..]
            .iter()
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        assert_eq!(observed_args, args);
    }
}
