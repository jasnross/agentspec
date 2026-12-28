use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use agentspec::adapters::kept_matcher;
use agentspec::compile::EmittedHookEntry;
use agentspec::hooks_canonical::mcp_selection::{McpCall, McpCandidate};
use agentspec::hooks_canonical::shim_template::shim_script;
use agentspec::hooks_canonical::{CanonicalInput, ProviderName, provider_fixture};
use agentspec::mcp::McpServers;
use agentspec::provider::Provider;
use agentspec::setting::SettingKey;
use agentspec::spec::{HookEvent, HookSpec, Spec};
use agentspec::specs::{SpecDirs, ValidatedSpecs};
use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::cli::HookTestArgs;

pub fn run_hook_test(
    args: &HookTestArgs,
    dirs: &SpecDirs,
    validated: &ValidatedSpecs,
    servers: &McpServers,
) -> Result<()> {
    let hook = find_hook(validated, &args.hook_id)?;
    let event = resolve_event(hook, args)?;
    let provider = args.provider;
    let entries = entries_on(provider, event, hook, servers)?;
    let payload = resolve_payload(args, provider, event, &entries)?;

    let shim_content = shim_script(provider, event);
    let shim_path = write_temp_executable(&shim_content, "shim.sh")?;
    let script_path = resolve_script(dirs, hook)?;

    // A hook this provider gets no entry for can still run, because another
    // provider's build of the hook can run under this host.
    print_provider_registration(provider, hook, &entries);

    eprintln!(
        "\n\u{2500}\u{2500} Provider Input ({}, {}) \u{2500}\u{2500}",
        provider.wire_name(),
        event.snake_case()
    );
    eprintln!("{payload}");

    // The shim detects the host too. A payload that is not JSON has none, and
    // the shim's own error then says so.
    let host = CanonicalInput::detect_provider(&payload).ok();
    if let Some(host) = host.filter(|host| *host != provider) {
        eprintln!(
            "\nnote: this input comes from {host}, and `--provider` is {provider}. What follows \
             shows what {provider}'s shim does with it, and not whether {host} would start \
             the hook",
            host = host.wire_name(),
            provider = provider.wire_name(),
        );
    }

    let by_entry = match host {
        Some(host) if hook.frontmatter.mcp.is_some() => {
            let matcher = matcher_on_host(provider, host, event, hook, servers)?;
            let matcher = matcher.as_deref();
            let input = serde_json::from_str(&payload).context("parsing the payload")?;
            let runs = covering_runs(&entries, matcher, host, &input)?;
            if runs.is_empty() {
                eprintln!("\n\u{2500}\u{2500} Skipped \u{2500}\u{2500}");
                let message = skip_message(hook, event, provider, &entries, matcher, host, &input);
                eprintln!("{message}");
                return Ok(());
            }
            Some(runs)
        }
        _ => None,
    };
    let names_entries = by_entry.is_some();
    let runs = by_entry.unwrap_or_else(|| vec![ScriptRun::Plain]);

    let count = runs.len();
    let mut failures = Vec::new();
    for (i, run) in runs.into_iter().enumerate() {
        let entry = run.entry_name();
        if names_entries {
            eprintln!(
                "\n\u{2500}\u{2500} Run {} of {count}: the entry for `{entry}` \u{2500}\u{2500}",
                i + 1
            );
        }
        let print_canonical = |mcp: Option<McpCall>| {
            if let Some(host) = host {
                print_canonical_input(host, &payload, event, &args.hook_id, mcp);
            }
        };
        let mcp_option = match run {
            ScriptRun::Plain => {
                print_canonical(None);
                None
            }
            ScriptRun::UnreadMatcher { matcher } => {
                eprintln!(
                    "\nnote: agentspec could not read the pattern `{matcher}` in this hook's \
                     `matcher`, so the script runs as if it matched"
                );
                print_canonical(None);
                None
            }
            ScriptRun::Covered { option, call, .. } => {
                print_canonical(Some(call));
                Some(option)
            }
            ScriptRun::Unnamed { option, .. } => Some(option),
        };

        let mut command = Command::new("sh");
        command.arg(shim_path.path());
        if let Some(option) = mcp_option {
            command.arg("--mcp").arg(option);
        }
        command
            .arg(&script_path)
            .arg(&args.hook_id)
            .args(hook.frontmatter.args.as_deref().unwrap_or(&[]));
        let exit_code = run_shim(command, &payload)?;
        if exit_code != 0 {
            failures.push(if names_entries {
                format!("{exit_code} from the entry for `{entry}`")
            } else {
                exit_code.to_string()
            });
        }
    }
    if !failures.is_empty() {
        bail!("hook exited with code {}", failures.join(", and "));
    }
    Ok(())
}

/// One run of a hook's script, as one of the hook's entries starts it.
enum ScriptRun {
    /// The shim gets no `--mcp` option.
    Plain,
    /// As `Plain`, although agentspec cannot read the host's `matcher` and so
    /// does not know whether it covers the call.
    UnreadMatcher { matcher: String },
    /// The entry for `server`. The shim gets this value of `--mcp`, and the
    /// script learns of this call.
    Covered {
        server: String,
        option: String,
        call: McpCall,
    },
    /// The entry for `server`. The shim gets this value of `--mcp` and fails,
    /// because the payload names no tool to check.
    Unnamed { server: String, option: String },
}

impl ScriptRun {
    /// The field of the hook that the entry is for, as `hooks.toml` names it.
    fn entry_name(&self) -> String {
        match self {
            Self::Plain | Self::UnreadMatcher { .. } => "matcher".to_owned(),
            Self::Covered { server, .. } | Self::Unnamed { server, .. } => format!("mcp.{server}"),
        }
    }
}

/// The entries `provider` would get for `hook` on `event`.
fn entries_on(
    provider: ProviderName,
    event: HookEvent,
    hook: &HookSpec,
    servers: &McpServers,
) -> Result<Vec<EmittedHookEntry>> {
    let mut entries = Provider::from(provider)
        .adapter()
        .preview_hook_entries(hook, servers)?;
    entries.retain(|entry| entry.event == event);
    Ok(entries)
}

/// The declared server `entry` is for, or `None` for the entry from `matcher`.
fn server_of(entry: &EmittedHookEntry) -> Option<&str> {
    entry.carried.iter().find_map(|setting| {
        if let SettingKey::Mcp(server) = setting {
            Some(server.as_str())
        } else {
            None
        }
    })
}

/// The tool that `input` names, or an empty string.
fn tool_name_of(input: &Value) -> &str {
    input
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The `matcher` of `hook`, which has an `mcp` table, in the names of `host`.
/// Holds only what `provider`'s build keeps of it, and is `None` when nothing
/// both providers keep is left.
fn matcher_on_host(
    provider: ProviderName,
    host: ProviderName,
    event: HookEvent,
    hook: &HookSpec,
    servers: &McpServers,
) -> Result<Option<String>> {
    let adapter = Provider::from(provider).adapter();
    let mut hook = hook.clone();
    hook.frontmatter.matcher = hook
        .frontmatter
        .matcher
        .and_then(|matcher| kept_matcher(adapter, event, &matcher));
    let entry = entries_on(host, event, &hook, servers)?
        .into_iter()
        .find(|entry| entry.mcp.is_none());
    Ok(entry.and_then(|entry| entry.matcher))
}

/// The runs that the call in `input` starts for a hook with an `mcp` table, one
/// for each entry that covers it, in entry order. `entries` are those of the
/// tested provider, and `host` is the provider `input` comes from. The two
/// differ when one provider runs the other's build of a hook.
///
/// `matcher` is the hook's in the names of `host`, because those decide whether
/// it covers the call. A selection in `entries` already holds the names of every
/// host.
fn covering_runs(
    entries: &[EmittedHookEntry],
    matcher: Option<&str>,
    host: ProviderName,
    input: &Value,
) -> Result<Vec<ScriptRun>> {
    let mut runs = Vec::new();
    if let Some(matcher) = matcher {
        match Provider::from(host)
            .adapter()
            .matcher_fires(matcher, tool_name_of(input))
        {
            Some(true) => runs.push(ScriptRun::Plain),
            Some(false) => {}
            None => runs.push(ScriptRun::UnreadMatcher {
                matcher: matcher.to_owned(),
            }),
        }
    }
    for entry in entries {
        let (Some(server), Some(selection)) = (server_of(entry), &entry.mcp) else {
            continue;
        };
        let server = server.to_owned();
        match selection.call(host, input) {
            Ok(Some(call)) => runs.push(ScriptRun::Covered {
                server,
                option: selection.option_value()?,
                call,
            }),
            Ok(None) => {}
            Err(_) => {
                runs.push(ScriptRun::Unnamed {
                    server,
                    option: selection.option_value()?,
                });
                // The input is at fault, so every other server's entry fails in
                // the same way.
                break;
            }
        }
    }
    Ok(runs)
}

/// Why no entry of `hook` covers the call in `input`, and what the hook covers
/// instead. The parameters are those of [`covering_runs`], with the tested
/// `provider`.
fn skip_message(
    hook: &HookSpec,
    event: HookEvent,
    provider: ProviderName,
    entries: &[EmittedHookEntry],
    matcher: Option<&str>,
    host: ProviderName,
    input: &Value,
) -> String {
    if entries.is_empty() {
        return format!(
            "The script did not run: this hook has no entry for {} on {}.",
            event.snake_case(),
            provider.wire_name()
        );
    }
    let received = match tool_name_of(input) {
        "" => "a call that names no tool".to_owned(),
        tool_name => format!("`{tool_name}`"),
    };
    let mut lines = vec![format!(
        "The script did not run: {}'s build of this hook does not cover {received}. On {}, it \
         covers:",
        provider.wire_name(),
        host.wire_name()
    )];
    if hook.frontmatter.matcher.is_some() {
        let matcher =
            matcher.map_or_else(|| "no tool".to_owned(), |matcher| format!("`{matcher}`"));
        lines.push(format!("  matcher: {matcher}"));
    }
    for logical in hook.frontmatter.mcp.iter().flat_map(|table| table.keys()) {
        let candidates = entries
            .iter()
            .find(|entry| server_of(entry) == Some(logical))
            .and_then(|entry| entry.mcp.as_ref())
            .and_then(|selection| selection.hosts.get(&host));
        let tools = covered_tools(candidates.map_or(&[], Vec::as_slice));
        lines.push(format!("  mcp.{logical}: {tools}"));
    }
    lines.join("\n")
}

/// The tools `candidates` cover, by the names their host gives them.
fn covered_tools(candidates: &[McpCandidate]) -> String {
    if let Some(whole_server) = candidates.iter().find(|candidate| candidate.all) {
        return format!("every tool named `{}…`", whole_server.prefix);
    }
    let names: BTreeSet<String> = candidates
        .iter()
        .flat_map(|candidate| {
            let prefix = &candidate.prefix;
            candidate
                .tools
                .keys()
                .map(move |tool| format!("`{prefix}{tool}`"))
        })
        .collect();
    if names.is_empty() {
        return "no tool".to_owned();
    }
    names.into_iter().collect::<Vec<_>>().join(", ")
}

/// The path of `hook`'s script. Fails when the script is missing or not
/// executable.
fn resolve_script(dirs: &SpecDirs, hook: &HookSpec) -> Result<PathBuf> {
    let script_rel = &hook.frontmatter.script;
    let script_path = dirs.hooks().join(script_rel);
    if !script_path.exists() {
        bail!(
            "hook script not found: {} (resolved to {})",
            script_rel.display(),
            script_path.display(),
        );
    }
    #[cfg(unix)]
    ensure_executable(&script_path)?;
    Ok(script_path)
}

#[cfg(unix)]
fn ensure_executable(script_path: &std::path::Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(script_path)
        .with_context(|| format!("reading metadata for {}", script_path.display()))?;
    if meta.permissions().mode() & 0o111 == 0 {
        bail!(
            "hook script is not executable: {} (run `chmod +x {}`)",
            script_path.display(),
            script_path.display(),
        );
    }
    Ok(())
}

/// Print the "Canonical Input" section, or nothing when the payload lacks a
/// field that `host` always sends.
fn print_canonical_input(
    host: ProviderName,
    payload: &str,
    event: HookEvent,
    hook_id: &str,
    mcp: Option<McpCall>,
) {
    if let Ok(canonical) = CanonicalInput::from_provider_stdin(host, payload, event, hook_id, mcp) {
        let pretty =
            serde_json::to_string_pretty(&canonical).unwrap_or_else(|_| payload.to_owned());
        eprintln!(
            "\n\u{2500}\u{2500} Canonical Input (what your script receives on stdin) \u{2500}\u{2500}"
        );
        eprintln!("{pretty}");
    }
}

/// Run `command`, a shim with its arguments, on `payload`, and print what it
/// returns. Returns its exit code, or -1 when a signal ended it.
fn run_shim(mut command: Command, payload: &str) -> Result<i32> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn shim subprocess")?;

    {
        let mut child_stdin = child.stdin.take().context("failed to open shim stdin")?;
        child_stdin
            .write_all(payload.as_bytes())
            .context("failed to write payload to shim stdin")?;
    }

    let output = child
        .wait_with_output()
        .context("failed to wait for shim")?;
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    eprintln!("\n\u{2500}\u{2500} Shim Output \u{2500}\u{2500}");
    eprintln!(
        "stdout: {}",
        if stdout.is_empty() {
            "(empty)"
        } else {
            stdout.trim()
        }
    );
    if stderr.is_empty() {
        eprintln!("stderr: (empty)");
    } else {
        eprintln!("stderr: {}", stderr.trim());
    }

    if !stdout.is_empty() {
        eprintln!(
            "\n\u{2500}\u{2500} Provider Output (what the provider would receive) \u{2500}\u{2500}"
        );
        eprintln!("{}", stdout.trim());
    }

    eprintln!("\n\u{2500}\u{2500} Exit Code: {exit_code} \u{2500}\u{2500}");

    Ok(exit_code)
}

/// Print the "Provider Registration" and "Script Argv" sections: what a
/// provider would receive for this hook on the tested event, plus each
/// forwarded argument with its position. A hook with an `mcp` table can get
/// several entries, so each is shown with its matcher.
///
/// A hook gets a note in place of the entries when agentspec emits none for
/// `provider`: its `providers` list leaves the provider out, or nothing it
/// matches can fire there.
fn print_provider_registration(
    provider: ProviderName,
    hook: &HookSpec,
    entries: &[EmittedHookEntry],
) {
    let has_mcp_table = hook.frontmatter.mcp.is_some();
    let registration = if !hook.admits(Provider::from(provider)) {
        format!(
            "(none: this hook's `providers` list leaves out {})",
            provider.wire_name()
        )
    } else if entries.is_empty() {
        let fields = if has_mcp_table {
            "`matcher` or `mcp`"
        } else {
            "`matcher`"
        };
        format!(
            "(none: nothing in this hook's {fields} can fire on {})",
            provider.wire_name()
        )
    } else {
        entries
            .iter()
            .map(|entry| match &entry.matcher {
                Some(matcher) if has_mcp_table => {
                    format!("matcher: {matcher}\ncommand: {}", entry.command)
                }
                _ => entry.command.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    // Always the Bundled/plugin-mode form — the one anchor that needs no
    // sync configuration to preview. A hook synced at User or Project
    // scope emits a different (but identically-quoted) command; see
    // `hook_command_anchor`'s doc comment for the per-mode shapes.
    eprintln!(
        "\n\u{2500}\u{2500} Provider Registration (plugin/bundled form; what would be emitted) \u{2500}\u{2500}"
    );
    eprintln!("{registration}");

    let args = hook.frontmatter.args.as_deref().unwrap_or(&[]);
    if !args.is_empty() {
        eprintln!("\n\u{2500}\u{2500} Script Argv \u{2500}\u{2500}");
        for (i, arg) in args.iter().enumerate() {
            eprintln!("  ${}: {arg:?}", i + 1);
        }
    }
}

fn find_hook<'a>(validated: &'a ValidatedSpecs, hook_id: &str) -> Result<&'a HookSpec> {
    let mut available_ids: Vec<&str> = Vec::new();
    for spec in validated.specs() {
        if let Spec::Hook(h) = spec {
            if h.frontmatter.id == hook_id {
                return Ok(h);
            }
            available_ids.push(&h.frontmatter.id);
        }
    }
    if available_ids.is_empty() {
        bail!("no hooks found in spec/hooks/hooks.toml");
    }
    bail!(
        "hook '{hook_id}' not found. Available hooks: {}",
        available_ids.join(", "),
    );
}

fn resolve_event(hook: &HookSpec, args: &HookTestArgs) -> Result<HookEvent> {
    if let Some(event) = args.event {
        if !hook.frontmatter.events.contains(&event) {
            bail!(
                "hook '{}' is not registered for event '{}'. Registered events: {}",
                hook.frontmatter.id,
                event.snake_case(),
                hook.frontmatter
                    .events
                    .iter()
                    .map(|e| e.snake_case())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        return Ok(event);
    }

    match hook.frontmatter.events.as_slice() {
        [single] => Ok(*single),
        events => {
            debug_assert!(
                !events.is_empty(),
                "empty events should be caught at load time"
            );
            bail!(
                "hook '{}' handles multiple events; specify one with --event. Available: {}",
                hook.frontmatter.id,
                events
                    .iter()
                    .map(|e| e.snake_case())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
    }
}

/// The payload the user gave, or a built-in one. `entries` are those of
/// `provider` on `event`: when one covers an MCP tool, the built-in payload is a
/// call to that tool.
fn resolve_payload(
    args: &HookTestArgs,
    provider: ProviderName,
    event: HookEvent,
    entries: &[EmittedHookEntry],
) -> Result<String> {
    if let Some(path) = &args.payload_file {
        return std::fs::read_to_string(path)
            .with_context(|| format!("reading payload file: {}", path.display()));
    }

    if let Some(inline) = &args.payload {
        return Ok(inline.clone());
    }

    if !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)
            .context("reading payload from stdin")?;
        if !buf.is_empty() {
            return Ok(buf);
        }
    }

    let mcp_tool = entries
        .iter()
        .find_map(|entry| entry.mcp.as_ref())
        .and_then(|selection| selection.hosts.get(&provider)?.first())
        .map(example_call);
    eprintln!(
        "note: no payload provided; using built-in fixture for {}/{}{}",
        provider.wire_name(),
        event.snake_case(),
        mcp_tool
            .as_ref()
            .map_or_else(String::new, |tool| format!(", as a call to `{tool}`")),
    );
    let cwd = std::env::current_dir().context("determining current directory")?;
    let mut value: Value =
        serde_json::from_str(provider_fixture(provider, event)).context("parsing fixture")?;
    match provider {
        ProviderName::Claude => {
            value["cwd"] = Value::String(cwd.to_string_lossy().into_owned());
        }
        ProviderName::Cursor => {
            value["workspace_roots"] = serde_json::json!([cwd.to_string_lossy()]);
        }
    }
    if let Some(tool) = mcp_tool {
        value["tool_name"] = Value::String(tool);
        value["tool_input"] = serde_json::json!({});
    }
    serde_json::to_string(&value).context("serializing the fixture")
}

/// The name of one tool that `candidate` covers, as its host gives it. A made-up
/// tool stands in for a whole server that lists none.
fn example_call(candidate: &McpCandidate) -> String {
    let tool = candidate
        .tools
        .keys()
        .next()
        .map_or("example_tool", String::as_str);
    format!("{}{tool}", candidate.prefix)
}

fn write_temp_executable(content: &str, suffix: &str) -> Result<tempfile::NamedTempFile> {
    let mut tmp = tempfile::Builder::new()
        .prefix("agentspec-")
        .suffix(suffix)
        .tempfile()
        .context("creating temp file for shim")?;
    tmp.write_all(content.as_bytes())
        .context("writing shim to temp file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = tmp.as_file().metadata()?.permissions();
        perms.set_mode(0o755);
        tmp.as_file().set_permissions(perms)?;
    }
    Ok(tmp)
}
