use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use minijinja::Environment;

use super::ExtraIncludeDir;
use super::context::SpecAdmission;
use crate::mcp::{McpServers, McpToolName, is_mcp_name};
use crate::provider::Provider;
use crate::spec::{Spec, ToolFrontmatter};
use crate::symlink::{is_symlink, unresolvable_symlink};

/// Build a `MiniJinja` environment for `spec` with a lazy loader that
/// resolves include paths relative to `sources_dir`, plus named extra dirs.
///
/// Enables `{% include "fragments/shared.md" %}`, `{% include "./detail.md" %}`
/// (self-relative), `{{ tool("<canonical>") }}`,
/// `{{ mcp_tool("<server>", "<tool>") }}`, and `emitted("<id>")` calls in all
/// specs. `emitted()` answers from `admission`.
///
/// `script()` is additionally registered when `spec` is `Spec::Skill(_)`.
pub fn build_environment(
    sources_dir: &Path,
    extra_dirs: &[ExtraIncludeDir],
    mcp_servers: &McpServers,
    provider: Provider,
    spec: &Spec,
    admission: &SpecAdmission,
) -> Environment<'static> {
    let mut env = Environment::new();
    env.set_undefined_behavior(minijinja::UndefinedBehavior::Lenient);

    env.set_path_join_callback(|name: &str, parent: &str| -> Cow<'_, str> {
        if !name.starts_with("./") {
            return Cow::Borrowed(name);
        }
        debug_assert!(
            !parent.is_empty(),
            "parent should not be empty with template_from_named_str"
        );
        let mut segments: Vec<&str> = parent.split('/').collect();
        segments.pop();
        for part in name.split('/') {
            if part == ".." {
                return Cow::Borrowed(name);
            }
            if part != "." && !part.is_empty() {
                segments.push(part);
            }
        }
        segments.join("/").into()
    });

    let sources_owned = sources_dir.to_path_buf();
    let extra_owned = extra_dirs.to_vec();
    env.set_loader(move |name: &str| resolve_include(name, &sources_owned, &extra_owned));

    env.add_function("tool", move |name: String| resolve_tool(&name, provider));

    let admission = admission.clone();
    // Takes a `Value` rather than a `String`: under `Lenient`, minijinja
    // converts an undefined argument to `""` on the way into a `String`, which
    // would report a typo'd variable as an unknown id.
    env.add_function("emitted", move |id: minijinja::Value| {
        resolve_emitted(&id, &admission)
    });

    let servers = mcp_servers.clone();
    env.add_function("mcp_tool", move |server: String, tool: String| {
        resolve_mcp_tool(&server, &tool, &servers, provider)
    });

    if let Spec::Skill(s) = spec {
        let known_scripts: HashSet<PathBuf> = s.supporting_files.keys().cloned().collect();
        env.add_function("script", move |name: String| {
            resolve_script(&name, provider, &known_scripts)
        });
    }
    env
}

/// Resolve an include path to file content.
///
/// Every refusal returns `Err` naming its cause, so none of them is
/// suppressible by `ignore missing`. `Ok(None)` carries the single meaning
/// that no file sits at `name` and no component of it below the include root
/// is a broken symlink — which is what `ignore missing` exists to suppress,
/// and what lets this function fall through to the next `extra_include_dirs`
/// prefix.
pub(super) fn resolve_include(
    name: &str,
    sources_dir: &Path,
    extra_dirs: &[ExtraIncludeDir],
) -> Result<Option<String>, minijinja::Error> {
    // Matched on the leading component rather than through `has_root`, which
    // reads as total but is false for a drive-relative name like `C:x.md` —
    // a name `join` would resolve against the process working directory.
    if matches!(
        Path::new(name).components().next(),
        Some(std::path::Component::Prefix(_) | std::path::Component::RootDir)
    ) {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("include paths must be relative, got absolute path \"{name}\""),
        ));
    }

    if Path::new(name)
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("parent directory traversal (..) is not allowed in include paths: \"{name}\""),
        ));
    }

    if !std::path::Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("include paths must use .md extension, got \"{name}\""),
        ));
    }

    let full = sources_dir.join(name);
    if let Some(content) = read_optional(sources_dir, &full)? {
        return Ok(Some(content));
    }

    for extra in extra_dirs {
        let prefix = format!("{}/", extra.name);
        if let Some(rest) = name.strip_prefix(&prefix) {
            let full = extra.path.join(rest);
            if let Some(content) = read_optional(&extra.path, &full)? {
                return Ok(Some(content));
            }
        }
    }

    Ok(None)
}

/// Read the file at `path`, distinguishing a broken symlink from a name with
/// nothing at it.
///
/// `Ok(None)` means no file sits at `path` and no component of it below `root`
/// is a broken symlink. That is what lets [`resolve_include`] try an
/// `extra_include_dirs` prefix next, and what `ignore missing` suppresses.
///
/// A symlink loop reaches the general error arm rather than
/// [`broken_link_below`]: `read_to_string` reports it as the platform's
/// `ELOOP`, not as `NotFound`, and that arm already names the path.
fn read_optional(root: &Path, path: &Path) -> Result<Option<String>, minijinja::Error> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match broken_link_below(root, path) {
            Some(message) => Err(minijinja::Error::new(
                minijinja::ErrorKind::InvalidOperation,
                message,
            )),
            None => Ok(None),
        },
        Err(e) => Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("failed to read include file {}: {e}", path.display()),
        )),
    }
}

/// The diagnostic for the first component of `path` below `root` that is a
/// symlink which does not resolve, or `None` when every component resolves and
/// the path is simply absent.
///
/// The search stops at `root` because a root that does not resolve is rejected
/// before any include is read — by `SpecDirs::new` for `sources_dir`, and by the
/// `is_dir` check in `Templating::new` for each `extra_include_dirs` path. A
/// link naming a target that is itself a broken link is reported at the in-tree
/// link, which is the one the author can repair.
fn broken_link_below(root: &Path, path: &Path) -> Option<String> {
    // Every caller builds `path` by joining onto `root`, and `resolve_include`
    // has already rejected a name with a root or a `..` component, so the
    // prefix always matches. Losing the diagnostic is the right fallback for a
    // path that is somehow not below the root, but a caller that supplies one
    // is a wiring bug worth catching in debug.
    debug_assert!(
        path.starts_with(root),
        "broken_link_below expects a path below its root"
    );
    let relative = path.strip_prefix(root).ok()?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let Err(e) = std::fs::metadata(&current) else {
            continue;
        };
        if is_symlink(&current) {
            let message = unresolvable_symlink(&current, &e);
            return Some(match std::fs::read_link(&current) {
                Ok(target) => format!("{message} (target: {})", target.display()),
                Err(_) => message,
            });
        }
    }
    None
}

fn resolve_script(
    name: &str,
    provider: Provider,
    known_scripts: &HashSet<PathBuf>,
) -> Result<String, minijinja::Error> {
    let relative = Path::new(name);

    if relative.has_root()
        || relative
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("script() path must be relative without '..', got: \"{name}\""),
        ));
    }

    let full_path = PathBuf::from("scripts").join(relative);

    if !known_scripts.contains(&full_path) {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!(
                "script(\"{name}\") references a file not found in this skill's scripts/ directory"
            ),
        ));
    }

    // Use explicit '/' so skill content always contains POSIX paths regardless of host OS.
    let posix_path = format!("scripts/{name}");
    Ok(match provider.adapter().body_skill_root() {
        Some(root) => format!("{root}/{posix_path}"),
        None => posix_path,
    })
}

/// Resolve `emitted("<id>")`: whether the provider being rendered emits the
/// spec whose `id` is `id` as written — not the underscore key `specs.skill.*` uses.
///
/// Fails the render for an argument that is not a string, and for an id that
/// names no agent, skill, or rule, so a guard left behind by a rename breaks
/// loudly rather than dropping its text on every provider.
fn resolve_emitted(
    id: &minijinja::Value,
    admission: &SpecAdmission,
) -> Result<bool, minijinja::Error> {
    let Some(id) = id.as_str() else {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("emitted() takes a spec id string, got {}", id.kind()),
        ));
    };
    admission.admits(id).ok_or_else(|| {
        minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("emitted() names '{id}', which is no agent, skill, or rule id"),
        )
    })
}

/// Resolve a canonical tool name to the provider-specific body-level name.
///
/// Returns a `MiniJinja` render error if `name` is not a known canonical
/// tool.
fn resolve_tool(name: &str, provider: Provider) -> Result<String, minijinja::Error> {
    let tool: ToolFrontmatter = name.parse().map_err(|_| {
        minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("unknown canonical tool name '{name}'"),
        )
    })?;
    Ok(provider.adapter().body_tool_name(&tool).to_owned())
}

/// Resolve `{{ mcp_tool(server, tool) }}` to the provider's name for one tool
/// of a declared MCP server.
///
/// Checks that the provider's `tool-names` map, when it has one, covers the
/// tool; no other provider's map is consulted. A tool that map sets to
/// `false` fails the render too. It does
/// not check that the spec grants the tool; that is a separate concern from
/// naming it.
fn resolve_mcp_tool(
    server: &str,
    tool: &str,
    servers: &McpServers,
    provider: Provider,
) -> Result<String, minijinja::Error> {
    let Some(declaration) = servers.get(server) else {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!(
                "unknown MCP server '{server}' in mcp_tool(); declare it under [mcp.{server}] \
                 in agentspec.toml"
            ),
        ));
    };
    if !is_mcp_name(tool) {
        return Err(minijinja::Error::new(
            minijinja::ErrorKind::InvalidOperation,
            format!("mcp_tool() tool name '{tool}' must match [A-Za-z0-9_-]+"),
        ));
    }
    if let Some(names) = provider.adapter().mcp_tool_names(declaration) {
        match names.get(tool) {
            None => {
                return Err(minijinja::Error::new(
                    minijinja::ErrorKind::InvalidOperation,
                    format!(
                        "mcp_tool() names '{tool}' of server '{server}', which \
                         [mcp.{server}.{provider}] `tool-names` does not map; add \
                         `{tool} = \"<real name>\"`"
                    ),
                ));
            }
            Some(McpToolName::Absent) => {
                return Err(minijinja::Error::new(
                    minijinja::ErrorKind::InvalidOperation,
                    format!(
                        "mcp_tool() names '{tool}' of server '{server}', which \
                         [mcp.{server}.{provider}] `tool-names` sets to `false`: that server \
                         has no equivalent of it, so no body can name it"
                    ),
                ));
            }
            Some(McpToolName::Real(_)) => {}
        }
    }
    Ok(provider
        .adapter()
        .body_mcp_tool_name(declaration, server, tool))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use indexmap::IndexMap;

    use super::*;
    use crate::provider::Provider;
    use crate::spec::{
        AgentFrontmatter, AgentSpec, HookEvent, HookFrontmatter, HookSpec, RuleFrontmatter,
        RuleSpec, SkillFrontmatter, SkillSpec, SupportingFile,
    };

    fn write_source_files(dir: &std::path::Path, files: &HashMap<String, String>) {
        for (name, content) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("expected value");
            }
            std::fs::write(&path, content).expect("expected value");
        }
    }

    fn dummy_agent_spec() -> Spec {
        Spec::Agent(AgentSpec {
            path: PathBuf::from("/tmp/agent.md"),
            frontmatter: AgentFrontmatter {
                id: "dummy-agent".to_string(),
                description: "dummy".to_string(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        })
    }

    fn dummy_skill_spec() -> Spec {
        dummy_skill_spec_with_files(&["foo.sh"])
    }

    fn dummy_skill_spec_with_files(names: &[&str]) -> Spec {
        let mut supporting_files = IndexMap::new();
        for name in names {
            supporting_files.insert(
                PathBuf::from(format!("scripts/{name}")),
                SupportingFile {
                    content: vec![],
                    mode: 0o755,
                },
            );
        }
        Spec::Skill(SkillSpec {
            path: PathBuf::from("/tmp/skill.md"),
            frontmatter: SkillFrontmatter {
                id: "dummy-skill".to_string(),
                description: None,
                tags: None,
                providers: None,
                user_invocable: false,
                agent_invocable: false,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
            supporting_files,
        })
    }

    fn dummy_rule_spec() -> Spec {
        Spec::Rule(RuleSpec {
            path: PathBuf::from("/tmp/rule.md"),
            frontmatter: RuleFrontmatter {
                id: "dummy-rule".to_string(),
                description: None,
                tags: None,
                providers: None,
                paths: None,
            },
            body: String::new(),
        })
    }

    fn dummy_hook_spec() -> Spec {
        Spec::Hook(HookSpec {
            path: PathBuf::from("/tmp/hooks.toml"),
            frontmatter: HookFrontmatter {
                id: "dummy-hook".to_string(),
                events: vec![HookEvent::SessionStart],
                script: PathBuf::from("scripts/init.sh"),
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
        })
    }

    fn render_body(body: &str, provider: Provider, spec: &Spec) -> String {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            provider,
            spec,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env.template_from_str(body).expect("expected value");
        template
            .render(minijinja::context! {})
            .expect("expected value")
    }

    fn render_with_templates(
        body: &str,
        files: &HashMap<String, String>,
        provider: Provider,
        spec: &Spec,
    ) -> Result<String, String> {
        let tmp = tempfile::tempdir().map_err(|e| format!("{e:#}"))?;
        write_source_files(tmp.path(), files);
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            provider,
            spec,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env.template_from_str(body).map_err(|e| format!("{e:#}"))?;
        template
            .render(minijinja::context! {})
            .map_err(|e| format!("{e:#}"))
    }

    #[test]
    fn test_simple_include() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(tmp.path().join("greeting.md"), "Hello, world!").expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str("Before.\n{% include \"greeting.md\" %}\nAfter.")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "Before.\nHello, world!\nAfter.");
    }

    #[test]
    fn test_include_with_variables() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(tmp.path().join("greeting.md"), "Hello, {{ name }}!")
            .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(
                "{% with name = \"Alice\" %}{% include \"greeting.md\" %}{% endwith %}",
            )
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "Hello, Alice!");
    }

    #[test]
    fn test_nested_includes() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(tmp.path().join("inner.md"), "inner content").expect("expected value");
        std::fs::write(
            tmp.path().join("outer.md"),
            "before {% include \"inner.md\" %} after",
        )
        .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str("start {% include \"outer.md\" %} end")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "start before inner content after end");
    }

    #[test]
    fn test_missing_fragment_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str("{% include \"nonexistent.md\" %}")
            .expect("expected value");
        let result = template.render(minijinja::context! {});
        assert!(result.is_err());
    }

    #[test]
    fn test_filter_indent_with_include() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(tmp.path().join("rules.md"), "Rule 1\nRule 2\nRule 3")
            .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(
                "Items:\n   {% filter indent(3, first=false) %}{% include \"rules.md\" %}{% endfilter %}",
            )
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "Items:\n   Rule 1\n   Rule 2\n   Rule 3");
    }

    #[test]
    fn test_filter_indent_with_variables() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(
            tmp.path().join("greeting.md"),
            "Hello, {{ name }}!\nWelcome aboard.",
        )
        .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(
                "Message:\n    {% filter indent(4, first=false) %}{% with name = \"Alice\" %}{% include \"greeting.md\" %}{% endwith %}{% endfilter %}",
            )
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "Message:\n    Hello, Alice!\n    Welcome aboard.");
    }

    #[test]
    fn test_tool_resolves_for_claude() {
        let out = render_body(
            r#"{{ tool("question") }}"#,
            Provider::Claude,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "AskUserQuestion");
        let out = render_body(
            r#"{{ tool("subagent") }}"#,
            Provider::Claude,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "Agent");
        let out = render_body(
            r#"{{ tool("skill") }}"#,
            Provider::Claude,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "Skill");
    }

    #[test]
    fn test_tool_resolves_for_cursor() {
        let out = render_body(
            r#"{{ tool("question") }}"#,
            Provider::Cursor,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "Ask questions");
        let out = render_body(
            r#"{{ tool("subagent") }}"#,
            Provider::Cursor,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "Task");
        let out = render_body(
            r#"{{ tool("skill") }}"#,
            Provider::Cursor,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "Skill runner");
    }

    #[test]
    fn test_tool_resolves_for_opencode() {
        let out = render_body(
            r#"{{ tool("question") }}"#,
            Provider::OpenCode,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "question");
        let out = render_body(
            r#"{{ tool("subagent") }}"#,
            Provider::OpenCode,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "task");
        let out = render_body(
            r#"{{ tool("skill") }}"#,
            Provider::OpenCode,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "skill");
    }

    #[test]
    fn test_tool_resolves_inside_included_fragment() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::write(
            tmp.path().join("tool-ref.md"),
            r#"Use {{ tool("question") }}."#,
        )
        .expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{% include "tool-ref.md" %}"#)
            .expect("expected value");
        let out = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(out, "Use AskUserQuestion.");
    }

    #[test]
    fn test_tool_unknown_name_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ tool("nope") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for unknown tool");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("nope"),
            "error message should contain offending name 'nope', got: {msg}"
        );
    }

    #[test]
    fn test_script_registered_for_skill_body() {
        let out = render_body(
            r#"{{ script("foo.sh") }}"#,
            Provider::Claude,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "${CLAUDE_SKILL_DIR}/scripts/foo.sh");
    }

    #[test]
    fn test_script_passes_through_for_cursor_skill() {
        let out = render_body(
            r#"{{ script("foo.sh") }}"#,
            Provider::Cursor,
            &dummy_skill_spec(),
        );
        assert_eq!(out, "scripts/foo.sh");
    }

    #[test]
    fn test_script_not_registered_for_agent_body() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_agent_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("foo.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for agent spec");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("unknown"),
            "expected 'unknown' in error, got: {msg}"
        );
        assert!(
            msg.contains("script"),
            "expected 'script' in error, got: {msg}"
        );
    }

    #[test]
    fn test_script_not_registered_for_rule_body() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_rule_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("foo.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for rule spec");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("unknown"),
            "expected 'unknown' in error, got: {msg}"
        );
        assert!(
            msg.contains("script"),
            "expected 'script' in error, got: {msg}"
        );
    }

    #[test]
    fn test_script_not_registered_for_hook_body() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_hook_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("foo.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for hook spec");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("unknown"),
            "expected 'unknown' in error, got: {msg}"
        );
        assert!(
            msg.contains("script"),
            "expected 'script' in error, got: {msg}"
        );
    }

    #[test]
    fn test_script_missing_file_errors() {
        let spec = dummy_skill_spec_with_files(&["exists.sh"]);
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &spec,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("missing.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for missing script");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("missing.sh"),
            "error should name the missing file, got: {msg}"
        );
        assert!(
            msg.contains("not found"),
            "error should say 'not found', got: {msg}"
        );
    }

    #[test]
    fn test_script_allows_nested_path() {
        let spec = dummy_skill_spec_with_files(&["subdir/nested.sh"]);
        let out = render_body(
            r#"{{ script("subdir/nested.sh") }}"#,
            Provider::Claude,
            &spec,
        );
        assert_eq!(out, "${CLAUDE_SKILL_DIR}/scripts/subdir/nested.sh");
        let out = render_body(
            r#"{{ script("subdir/nested.sh") }}"#,
            Provider::Cursor,
            &spec,
        );
        assert_eq!(out, "scripts/subdir/nested.sh");
    }

    #[test]
    fn test_script_rejects_parent_traversal() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("../foo.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for parent traversal");
        let msg = format!("{err:#}");
        assert!(msg.contains(".."), "error should mention '..', got: {msg}");
    }

    #[test]
    fn test_script_rejects_absolute_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str(r#"{{ script("/etc/foo.sh") }}"#)
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected render error for absolute path");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("relative"),
            "error should mention 'relative', got: {msg}"
        );
    }

    #[test]
    fn test_tool_remains_registered_for_all_spec_types() {
        let tmp = tempfile::tempdir().expect("expected value");
        let agent = dummy_agent_spec();
        let skill = dummy_skill_spec();
        let rule = dummy_rule_spec();
        let hook = dummy_hook_spec();
        for spec in [&agent, &skill, &rule, &hook] {
            let env = build_environment(
                tmp.path(),
                &[],
                &McpServers::new(),
                Provider::Claude,
                spec,
                &SpecAdmission::for_provider(&[], Provider::Claude),
            );
            let template = env
                .template_from_str(r#"{{ tool("question") }}"#)
                .expect("expected value");
            let out = template
                .render(minijinja::context! {})
                .expect("expected value");
            assert_eq!(
                out, "AskUserQuestion",
                "tool() should resolve for all spec types"
            );
        }
    }

    #[test]
    fn test_extends_basic_block_override() {
        let files = HashMap::from([(
            "templates/base.md".to_string(),
            "Header\n{% block title %}Default Title{% endblock %}\nFooter".to_string(),
        )]);
        let out = render_with_templates(
            "{% extends \"templates/base.md\" %}{% block title %}My Title{% endblock %}",
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "Header\nMy Title\nFooter");
    }

    #[test]
    fn test_extends_optional_block_default() {
        let files = HashMap::from([(
            "templates/base.md".to_string(),
            "Before\n{% block optional %}fallback content{% endblock %}\nAfter".to_string(),
        )]);
        let out = render_with_templates(
            "{% extends \"templates/base.md\" %}",
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "Before\nfallback content\nAfter");
    }

    #[test]
    fn test_extends_with_fragment_include_in_block() {
        let files = HashMap::from([
            ("note.md".to_string(), "included note".to_string()),
            (
                "templates/base.md".to_string(),
                "Start\n{% block body %}default{% endblock %}\nEnd".to_string(),
            ),
        ]);
        let out = render_with_templates(
            "{% extends \"templates/base.md\" %}{% block body %}{% include \"note.md\" %}{% endblock %}",
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "Start\nincluded note\nEnd");
    }

    #[test]
    fn test_extends_with_variable_threading() {
        let files = HashMap::from([
            ("frag.md".to_string(), "Hello, {{ subject }}!".to_string()),
            (
                "templates/base.md".to_string(),
                concat!(
                    "{% block greeting %}",
                    "{% with subject = \"default\" %}{% include \"frag.md\" %}{% endwith %}",
                    "{% endblock %}"
                )
                .to_string(),
            ),
        ]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/base.md\" %}",
                "{% block greeting %}",
                "{% with subject = \"world\" %}{% include \"frag.md\" %}{% endwith %}",
                "{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "Hello, world!");
    }

    #[test]
    fn test_extends_missing_template_errors() {
        let result = render_with_templates(
            "{% extends \"templates/nonexistent.md\" %}{% block x %}y{% endblock %}",
            &HashMap::new(),
            Provider::Claude,
            &dummy_agent_spec(),
        );
        assert!(result.is_err());
        let msg = result.expect_err("expected render error");
        assert!(
            msg.contains("nonexistent"),
            "expected template name in error, got: {msg}"
        );
    }

    #[test]
    fn test_extends_multi_level_chain() {
        let files = HashMap::from([
            (
                "templates/grandparent.md".to_string(),
                "GP-start\n{% block a %}gp-a{% endblock %}\n{% block b %}gp-b{% endblock %}\nGP-end"
                    .to_string(),
            ),
            (
                "templates/parent.md".to_string(),
                concat!(
                    "{% extends \"templates/grandparent.md\" %}",
                    "{% block a %}parent-a{% endblock %}"
                )
                .to_string(),
            ),
        ]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/parent.md\" %}",
                "{% block b %}child-b{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "GP-start\nparent-a\nchild-b\nGP-end");
    }

    #[test]
    fn test_extends_super_call() {
        let files = HashMap::from([(
            "templates/base.md".to_string(),
            "{% block content %}base content{% endblock %}".to_string(),
        )]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/base.md\" %}",
                "{% block content %}{{ super() }} + child content{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "base content + child content");
    }

    #[test]
    fn test_extends_script_function_works_in_derived_skill() {
        let files = HashMap::from([(
            "templates/skill-base.md".to_string(),
            "{% block run %}default{% endblock %}".to_string(),
        )]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/skill-base.md\" %}",
                "{% block run %}{{ script(\"foo.sh\") }}{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_skill_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "${CLAUDE_SKILL_DIR}/scripts/foo.sh");
    }

    #[test]
    fn test_extends_script_not_registered_for_derived_rule() {
        let files = HashMap::from([(
            "templates/base.md".to_string(),
            "{% block body %}default{% endblock %}".to_string(),
        )]);
        let result = render_with_templates(
            concat!(
                "{% extends \"templates/base.md\" %}",
                "{% block body %}{{ script(\"foo.sh\") }}{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_rule_spec(),
        );
        assert!(result.is_err());
        let msg = result.expect_err("expected render error");
        assert!(
            msg.contains("unknown"),
            "expected 'unknown' in error, got: {msg}"
        );
    }

    #[test]
    fn test_extends_tool_function_works_in_derived_spec() {
        let files = HashMap::from([(
            "templates/base.md".to_string(),
            "{% block body %}default{% endblock %}".to_string(),
        )]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/base.md\" %}",
                "{% block body %}{{ tool(\"question\") }}{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "AskUserQuestion");
    }

    #[test]
    fn test_required_block_enforced() {
        let files = HashMap::from([(
            "templates/strict.md".to_string(),
            "Preamble\n{% block title required %}{% endblock %}\nEnd".to_string(),
        )]);
        let result = render_with_templates(
            "{% extends \"templates/strict.md\" %}",
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        );
        assert!(result.is_err());
        let msg = result.expect_err("expected render error");
        assert!(
            msg.contains("required"),
            "expected 'required' in error, got: {msg}"
        );
    }

    #[test]
    fn test_required_block_satisfied() {
        let files = HashMap::from([(
            "templates/strict.md".to_string(),
            "Preamble\n{% block title required %}{% endblock %}\nEnd".to_string(),
        )]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/strict.md\" %}",
                "{% block title %}My Title{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "Preamble\nMy Title\nEnd");
    }

    #[test]
    fn test_required_block_error_includes_spec_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("templates")).expect("expected value");
        std::fs::write(
            tmp.path().join("templates/strict.md"),
            "{% block title required %}{% endblock %}",
        )
        .expect("expected value");

        let templating =
            crate::templating::Templating::from_sources(tmp.path().to_path_buf(), vec![]);
        let specs = vec![Spec::Agent(AgentSpec {
            path: tmp.path().join("skills/my-spec.md"),
            frontmatter: AgentFrontmatter {
                id: "test".to_string(),
                description: "test".to_string(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: "{% extends \"templates/strict.md\" %}".to_string(),
        })];

        let ctx = crate::templating::TemplateContext::from_specs_for_provider(
            &[],
            Provider::Claude,
            None,
        );
        let err = crate::templating::resolve_fragments(
            specs,
            &templating,
            &McpServers::new(),
            Provider::Claude,
            &ctx,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        )
        .expect_err("expected error for missing required block");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("skills/my-spec.md"),
            "error should include spec path, got: {msg}"
        );
    }

    #[test]
    fn test_optional_and_required_blocks_mixed() {
        let files = HashMap::from([(
            "templates/mixed.md".to_string(),
            concat!(
                "{% block optional %}default content{% endblock %}\n",
                "{% block mandatory required %}{% endblock %}"
            )
            .to_string(),
        )]);
        let out = render_with_templates(
            concat!(
                "{% extends \"templates/mixed.md\" %}",
                "{% block mandatory %}filled in{% endblock %}"
            ),
            &files,
            Provider::Claude,
            &dummy_agent_spec(),
        )
        .expect("expected value");
        assert_eq!(out, "default content\nfilled in");
    }

    #[test]
    fn test_colocated_include_full_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills/my-skill")).expect("expected value");
        std::fs::write(
            tmp.path().join("skills/my-skill/detail.md"),
            "colocated content",
        )
        .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str("{% include \"skills/my-skill/detail.md\" %}")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "colocated content");
    }

    #[test]
    fn test_colocated_include_self_relative() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills/my-skill")).expect("expected value");
        std::fs::write(
            tmp.path().join("skills/my-skill/detail.md"),
            "self-relative content",
        )
        .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_named_str("skills/my-skill/SKILL.md", "{% include \"./detail.md\" %}")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "self-relative content");
    }

    #[test]
    fn test_self_relative_nested() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills/my-skill")).expect("expected value");
        std::fs::write(
            tmp.path().join("skills/my-skill/subsection.md"),
            "nested content",
        )
        .expect("expected value");
        std::fs::write(
            tmp.path().join("skills/my-skill/detail.md"),
            "detail: {% include \"./subsection.md\" %}",
        )
        .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_named_str("skills/my-skill/SKILL.md", "{% include \"./detail.md\" %}")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "detail: nested content");
    }

    #[test]
    fn test_self_relative_with_subdirectory() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills/my-skill/sub")).expect("expected value");
        std::fs::write(tmp.path().join("skills/my-skill/sub/part.md"), "sub part")
            .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_named_str(
                "skills/my-skill/SKILL.md",
                "{% include \"./sub/part.md\" %}",
            )
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "sub part");
    }

    #[test]
    fn test_non_self_relative_bypasses_path_join() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("expected value");
        std::fs::write(tmp.path().join("fragments/shared.md"), "shared content")
            .expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_named_str(
                "skills/my-skill/SKILL.md",
                "{% include \"fragments/shared.md\" %}",
            )
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "shared content");
    }

    #[test]
    fn test_extra_dir_resolution() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");
        std::fs::write(extra.join("note.md"), "extra dir content").expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "ext".to_string(),
            path: extra,
        }];
        let env = build_environment(
            tmp.path(),
            &extra_dirs,
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_str("{% include \"ext/note.md\" %}")
            .expect("expected value");
        let result = template
            .render(minijinja::context! {})
            .expect("expected value");
        assert_eq!(result, "extra dir content");
    }

    #[test]
    fn test_extra_dir_name_collision_with_spec_tree() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills")).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "skills".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected collision error");
        let msg = err.to_string();
        assert!(
            msg.contains("collides"),
            "error should mention collision: {msg}"
        );
    }

    #[test]
    fn test_duplicate_extra_dir_names() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra_a = tmp.path().join("a");
        let extra_b = tmp.path().join("b");
        std::fs::create_dir_all(&extra_a).expect("expected value");
        std::fs::create_dir_all(&extra_b).expect("expected value");

        let extra_dirs = vec![
            super::ExtraIncludeDir {
                name: "shared".to_string(),
                path: extra_a,
            },
            super::ExtraIncludeDir {
                name: "shared".to_string(),
                path: extra_b,
            },
        ];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected duplicate error");
        let msg = err.to_string();
        assert!(
            msg.contains("duplicate"),
            "error should mention duplicate: {msg}"
        );
    }

    #[test]
    fn test_empty_extra_dir_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: String::new(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected empty name error");
        let msg = err.to_string();
        assert!(
            msg.contains("empty or whitespace"),
            "error should mention empty: {msg}"
        );
    }

    #[test]
    fn test_whitespace_only_extra_dir_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "  ".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected whitespace name error");
        let msg = err.to_string();
        assert!(
            msg.contains("empty or whitespace"),
            "error should mention whitespace: {msg}"
        );
    }

    #[test]
    fn test_slash_in_extra_dir_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "a/b".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected slash error");
        let msg = err.to_string();
        assert!(
            msg.contains("path separators"),
            "error should mention separators: {msg}"
        );
    }

    #[test]
    fn test_dotdot_extra_dir_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "..".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected dotdot error");
        let msg = err.to_string();
        assert!(msg.contains("must not be \".\" or \"..\""), "error: {msg}");
    }

    #[test]
    fn test_dot_extra_dir_name() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: ".".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected dot error");
        let msg = err.to_string();
        assert!(msg.contains("must not be \".\" or \"..\""), "error: {msg}");
    }

    #[test]
    fn test_dotdot_substring_in_extra_dir_name_allowed() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "foo..bar".to_string(),
            path: extra,
        }];
        crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect("foo..bar should be accepted — not a path traversal");
    }

    #[cfg(unix)]
    #[test]
    fn test_extra_dir_name_colliding_with_symlinked_dir_rejected() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");
        let pool = tmp.path().join("pool");
        std::fs::create_dir_all(&pool).expect("expected value");
        std::os::unix::fs::symlink(&pool, tmp.path().join("shared")).expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "shared".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("a symlinked top-level directory must be seen by the gate");
        let msg = err.to_string();
        assert!(
            msg.contains("collides"),
            "error should mention collision: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_unresolvable_top_level_entry_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tmp.path().join("external");
        std::fs::create_dir_all(&extra).expect("expected value");
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), tmp.path().join("dangling"))
            .expect("expected value");

        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "shared".to_string(),
            path: extra,
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("an entry that will not resolve must be an error, not an omission");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink target does not exist"),
            "error: {msg}"
        );
        assert!(
            msg.contains("dangling"),
            "error should name the link: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_no_extra_dirs_skips_top_level_scan() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), tmp.path().join("dangling"))
            .expect("expected value");

        crate::templating::Templating::new(tmp.path(), &[])
            .expect("no extra dirs means no reason to scan sources_dir");
    }

    #[test]
    fn test_missing_extra_dir_path() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra_dirs = vec![super::ExtraIncludeDir {
            name: "missing".to_string(),
            path: tmp.path().join("nonexistent"),
        }];
        let err = crate::templating::Templating::new(tmp.path(), &extra_dirs)
            .expect_err("expected missing dir error");
        let msg = err.to_string();
        assert!(
            msg.contains("does not exist"),
            "error should mention missing: {msg}"
        );
    }

    #[test]
    fn test_path_traversal_rejection() {
        let result = resolve_include("../secret.md", Path::new("/tmp"), &[]);
        let err = result.expect_err("expected traversal error");
        let msg = err.to_string();
        assert!(msg.contains("parent directory traversal"), "error: {msg}");
    }

    #[test]
    fn test_self_relative_parent_traversal_rejection() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("skills/my-skill")).expect("expected value");

        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &dummy_skill_spec(),
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let template = env
            .template_from_named_str("skills/my-skill/SKILL.md", "{% include \"../secret.md\" %}")
            .expect("expected value");
        let err = template
            .render(minijinja::context! {})
            .expect_err("expected error for ../ include");
        let msg = format!("{err:#}");
        assert!(msg.contains("parent directory traversal"), "error: {msg}");
    }

    #[test]
    fn test_absolute_path_rejection() {
        let result = resolve_include("/etc/passwd", Path::new("/tmp"), &[]);
        let err = result.expect_err("expected absolute path error");
        let msg = err.to_string();
        assert!(msg.contains("must be relative"), "error: {msg}");
        assert!(msg.contains("/etc/passwd"), "error: {msg}");
    }

    #[test]
    fn test_non_md_extension_rejection() {
        let result = resolve_include("data.json", Path::new("/tmp"), &[]);
        let err = result.expect_err("expected extension error");
        let msg = err.to_string();
        assert!(msg.contains("must use .md extension"), "error: {msg}");
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_resolves_outside_root() {
        let tmp = tempfile::tempdir().expect("expected value");
        let outside = tempfile::tempdir().expect("expected value");
        std::fs::write(outside.path().join("pooled.md"), "pooled content").expect("expected value");

        std::os::unix::fs::symlink(
            outside.path().join("pooled.md"),
            tmp.path().join("escape.md"),
        )
        .expect("expected value");

        let result = resolve_include("escape.md", tmp.path(), &[]).expect("should return Ok");
        assert_eq!(result.as_deref(), Some("pooled content"));
    }

    #[cfg(unix)]
    #[test]
    fn test_dangling_symlink_include_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let target = tmp.path().join("nowhere/pooled.md");
        std::os::unix::fs::symlink(&target, tmp.path().join("dangling.md"))
            .expect("expected value");

        let err = resolve_include("dangling.md", tmp.path(), &[])
            .expect_err("expected dangling symlink error");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink target does not exist"),
            "error: {msg}"
        );
        assert!(msg.contains("dangling.md"), "error: {msg}");
        assert!(
            msg.contains(&target.display().to_string()),
            "error should name the target: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_broken_directory_symlink_above_leaf_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("expected value");
        let target = tmp.path().join("nowhere");
        std::os::unix::fs::symlink(&target, tmp.path().join("fragments/pool"))
            .expect("expected value");

        let err = resolve_include("fragments/pool/note.md", tmp.path(), &[])
            .expect_err("expected broken directory symlink error");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink target does not exist"),
            "error: {msg}"
        );
        assert!(
            msg.contains("fragments/pool"),
            "error should name the directory link, not the leaf: {msg}"
        );
        assert!(
            !msg.contains("note.md"),
            "error should not name the leaf: {msg}"
        );
    }

    /// The walk starts at the include root and only descends, so it never
    /// stats the root itself and cannot attribute a fault to it. A root
    /// reached through a symlink is the case that would expose the opposite:
    /// the root's own path is a link, and reporting on it would turn every
    /// absent name under a linked root into a spurious broken-link error.
    #[cfg(unix)]
    #[test]
    fn test_absent_leaf_under_symlinked_root_returns_none() {
        let tmp = tempfile::tempdir().expect("expected value");
        let real_root = tmp.path().join("real");
        std::fs::create_dir_all(&real_root).expect("expected value");
        let linked_root = tmp.path().join("linked");
        std::os::unix::fs::symlink(&real_root, &linked_root).expect("expected value");

        let result = resolve_include("absent.md", &linked_root, &[]).expect("should return Ok");
        assert!(result.is_none(), "absent file should resolve to Ok(None)");
    }

    #[cfg(unix)]
    #[test]
    fn test_symlink_loop_include_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::os::unix::fs::symlink(tmp.path().join("b.md"), tmp.path().join("a.md"))
            .expect("expected value");
        std::os::unix::fs::symlink(tmp.path().join("a.md"), tmp.path().join("b.md"))
            .expect("expected value");

        let err =
            resolve_include("a.md", tmp.path(), &[]).expect_err("expected symlink loop error");
        let msg = err.to_string();
        assert!(msg.contains("a.md"), "error should name the link: {msg}");
        // A loop arrives as the platform's `ELOOP`, not as `NotFound`, so it
        // takes the general read arm and never reaches `broken_link_below`.
        // Its message is therefore the OS reason, not the dangling-target one.
        assert!(
            !msg.contains("symlink target does not exist"),
            "a loop must not be reported as a missing target: {msg}"
        );
    }

    #[test]
    fn test_missing_file_returns_none() {
        let tmp = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("expected value");

        let result =
            resolve_include("fragments/absent.md", tmp.path(), &[]).expect("should return Ok");
        assert!(result.is_none(), "absent file should resolve to Ok(None)");
    }

    #[cfg(unix)]
    #[test]
    fn test_broken_link_suppresses_extra_dir_fallback() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tempfile::tempdir().expect("expected value");
        std::fs::create_dir_all(tmp.path().join("shared")).expect("expected value");
        std::fs::write(extra.path().join("note.md"), "from the extra dir").expect("expected value");
        std::os::unix::fs::symlink(
            tmp.path().join("nowhere.md"),
            tmp.path().join("shared/note.md"),
        )
        .expect("expected value");

        let extra_dirs = vec![ExtraIncludeDir {
            name: "shared".to_string(),
            path: extra.path().to_path_buf(),
        }];
        let err = resolve_include("shared/note.md", tmp.path(), &extra_dirs)
            .expect_err("a broken in-tree link must not fall through to an extra dir");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink target does not exist"),
            "error: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_symlinked_directory_supplies_includes() {
        let tmp = tempfile::tempdir().expect("expected value");
        let pool = tempfile::tempdir().expect("expected value");
        std::fs::write(pool.path().join("note.md"), "pooled note").expect("expected value");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("expected value");
        std::os::unix::fs::symlink(pool.path(), tmp.path().join("fragments/pool"))
            .expect("expected value");

        let result = resolve_include("fragments/pool/note.md", tmp.path(), &[])
            .expect("should resolve through the directory link");
        assert_eq!(result.as_deref(), Some("pooled note"));
    }

    #[cfg(unix)]
    #[test]
    fn test_extra_dir_symlink_resolves_outside_its_root() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tempfile::tempdir().expect("expected value");
        let outside = tempfile::tempdir().expect("expected value");
        std::fs::write(outside.path().join("pooled.md"), "outside the extra dir")
            .expect("expected value");
        std::os::unix::fs::symlink(
            outside.path().join("pooled.md"),
            extra.path().join("note.md"),
        )
        .expect("expected value");

        let extra_dirs = vec![ExtraIncludeDir {
            name: "shared".to_string(),
            path: extra.path().to_path_buf(),
        }];
        let result = resolve_include("shared/note.md", tmp.path(), &extra_dirs)
            .expect("should resolve outside the extra dir");
        assert_eq!(result.as_deref(), Some("outside the extra dir"));
    }

    #[cfg(unix)]
    #[test]
    fn test_broken_directory_symlink_inside_extra_dir_errors() {
        let tmp = tempfile::tempdir().expect("expected value");
        let extra = tempfile::tempdir().expect("expected value");
        std::os::unix::fs::symlink(extra.path().join("nowhere"), extra.path().join("pool"))
            .expect("expected value");

        let extra_dirs = vec![ExtraIncludeDir {
            name: "shared".to_string(),
            path: extra.path().to_path_buf(),
        }];
        let err = resolve_include("shared/pool/note.md", tmp.path(), &extra_dirs)
            .expect_err("the component walk must run for an extra dir root too");
        let msg = err.to_string();
        assert!(
            msg.contains("symlink target does not exist"),
            "error: {msg}"
        );
        assert!(msg.contains("pool"), "error: {msg}");
    }
}

#[cfg(test)]
mod emitted_tests {
    use std::path::PathBuf;

    use super::*;
    use crate::spec::{
        AgentFrontmatter, AgentSpec, HookEvent, HookFrontmatter, HookSpec, SkillFrontmatter,
        SkillSpec,
    };

    fn skill(id: &str, providers: Option<Vec<Provider>>) -> Spec {
        Spec::Skill(SkillSpec {
            path: PathBuf::from(format!("{id}.md")),
            frontmatter: SkillFrontmatter {
                id: id.to_owned(),
                description: None,
                tags: None,
                providers,
                user_invocable: false,
                agent_invocable: true,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
            supporting_files: indexmap::IndexMap::new(),
        })
    }

    fn hook(id: &str) -> Spec {
        Spec::Hook(HookSpec {
            path: PathBuf::from("hooks.toml"),
            frontmatter: HookFrontmatter {
                id: id.to_owned(),
                events: vec![HookEvent::SessionStart],
                script: PathBuf::from("scripts/h.sh"),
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
            supporting_files: indexmap::IndexMap::new(),
        })
    }

    /// Render `source` for Claude, with `emitted()` answering from `specs`.
    fn render(source: &str, specs: &[Spec]) -> Result<String, minijinja::Error> {
        let tmp = tempfile::tempdir().expect("tempdir");
        let referrer = Spec::Agent(AgentSpec {
            path: PathBuf::from("a.md"),
            frontmatter: AgentFrontmatter {
                id: "a".to_owned(),
                description: "d".to_owned(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        });
        let admission = SpecAdmission::for_provider(specs, Provider::Claude);
        let env = build_environment(
            tmp.path(),
            &[],
            &McpServers::new(),
            Provider::Claude,
            &referrer,
            &admission,
        );
        env.template_from_str(source)?
            .render(minijinja::context! {})
    }

    #[test]
    fn test_emitted_reports_admission() {
        let specs = [
            skill("everywhere", None),
            skill("cursor-only", Some(vec![Provider::Cursor])),
        ];
        assert_eq!(
            render(r#"{{ emitted("everywhere") }}"#, &specs).expect("renders"),
            "true"
        );
        assert_eq!(
            render(r#"{{ emitted("cursor-only") }}"#, &specs).expect("renders"),
            "false"
        );
    }

    #[test]
    fn test_emitted_rejects_unknown_id() {
        let err =
            render(r#"{{ emitted("no-such-spec") }}"#, &[skill("s", None)]).expect_err("rejected");
        assert_eq!(
            err.detail(),
            Some("emitted() names 'no-such-spec', which is no agent, skill, or rule id")
        );
    }

    /// Functions are registered on the environment, so a fragment reached
    /// through `{% include %}` resolves `emitted()` as the spec body does.
    #[test]
    fn test_emitted_resolves_inside_an_included_fragment() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("mkdir");
        std::fs::write(
            tmp.path().join("fragments/mention.md"),
            r#"{% if emitted("cursor-only") %}yes{% else %}no{% endif %}"#,
        )
        .expect("write fragment");
        let specs = [skill("cursor-only", Some(vec![Provider::Cursor]))];
        for (provider, expected) in [(Provider::Claude, "no"), (Provider::Cursor, "yes")] {
            let admission = SpecAdmission::for_provider(&specs, provider);
            let env = build_environment(
                tmp.path(),
                &[],
                &McpServers::new(),
                provider,
                &specs[0],
                &admission,
            );
            let rendered = env
                .template_from_str(r#"{% include "fragments/mention.md" %}"#)
                .and_then(|t| t.render(minijinja::context! {}))
                .expect("renders");
            assert_eq!(rendered, expected, "{provider}");
        }
    }

    /// An undefined variable is reported as one, not as an empty id.
    #[test]
    fn test_emitted_rejects_non_string_argument() {
        for (source, kind) in [
            ("{{ emitted(typo) }}", "undefined"),
            ("{{ emitted(1) }}", "number"),
            ("{{ emitted(none) }}", "none"),
        ] {
            let err = render(source, &[skill("s", None)]).expect_err("rejected");
            assert_eq!(
                err.detail(),
                Some(format!("emitted() takes a spec id string, got {kind}").as_str()),
                "{source}"
            );
        }
    }

    /// A template cannot name a hook, so a hook id is as unknown as any other.
    #[test]
    fn test_emitted_rejects_hook_id() {
        let err = render(r#"{{ emitted("guard") }}"#, &[hook("guard")]).expect_err("rejected");
        assert_eq!(
            err.detail(),
            Some("emitted() names 'guard', which is no agent, skill, or rule id")
        );
    }
}

#[cfg(test)]
mod mcp_tool_tests {
    use super::*;
    use crate::mcp::{
        ClaudeMcpServer, CursorMcpServer, McpServer, McpToolNames, OpenCodeMcpServer,
    };
    use crate::spec::{AgentFrontmatter, AgentSpec};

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
                    cursor: Some(CursorMcpServer {
                        server: Some("atl".to_owned()),
                        tool_names: None,
                    }),
                    opencode: Some(OpenCodeMcpServer {
                        server: Some("jira".to_owned()),
                        tool_names: None,
                    }),
                },
            ),
        ])
    }

    fn render(source: &str, provider: Provider) -> Result<String, minijinja::Error> {
        let tmp = tempfile::tempdir().expect("tempdir");
        let spec = Spec::Agent(AgentSpec {
            path: PathBuf::from("a.md"),
            frontmatter: AgentFrontmatter {
                id: "a".to_owned(),
                description: "d".to_owned(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        });
        let templating =
            crate::templating::Templating::from_sources(tmp.path().to_path_buf(), vec![]);
        let env = templating.build_environment(
            &servers(),
            provider,
            &spec,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        env.template_from_str(source)?
            .render(minijinja::context! {})
    }

    #[test]
    fn test_mcp_tool_renders_each_provider_spelling() {
        let cases = [
            (Provider::Claude, "quip", "mcp__quip__search_documents"),
            (
                Provider::Claude,
                "atlassian",
                "mcp__plugin_work-tools_atlassian__search_documents",
            ),
            (Provider::OpenCode, "quip", "quip_search_documents"),
            (Provider::OpenCode, "atlassian", "jira_search_documents"),
            (Provider::Cursor, "quip", "quip:search_documents"),
            (Provider::Cursor, "atlassian", "atl:search_documents"),
        ];
        for (provider, server, expected) in cases {
            let rendered = render(
                &format!("{{{{ mcp_tool(\"{server}\", \"search_documents\") }}}}"),
                provider,
            )
            .expect("renders");
            assert_eq!(rendered, expected, "{provider:?} {server}");
        }
    }

    /// Functions are registered on the environment, so a fragment reached through
    /// `{% include %}` resolves `mcp_tool()` like the spec body does.
    #[test]
    fn test_mcp_tool_resolves_inside_an_included_fragment() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("fragments")).expect("mkdir");
        std::fs::write(
            tmp.path().join("fragments/search.md"),
            "{{ mcp_tool(\"quip\", \"search_documents\") }}",
        )
        .expect("write fragment");
        let spec = Spec::Agent(AgentSpec {
            path: tmp.path().join("agents/a.md"),
            frontmatter: AgentFrontmatter {
                id: "a".to_owned(),
                description: "d".to_owned(),
                tags: None,
                providers: None,
                execution: None,
                capabilities: None,
            },
            body: String::new(),
        });
        let templating =
            crate::templating::Templating::from_sources(tmp.path().to_path_buf(), vec![]);
        let env = templating.build_environment(
            &servers(),
            Provider::OpenCode,
            &spec,
            &SpecAdmission::for_provider(&[], Provider::Claude),
        );
        let rendered = env
            .template_from_str("{% include \"fragments/search.md\" %}")
            .and_then(|t| t.render(minijinja::context! {}))
            .expect("renders");
        assert_eq!(rendered, "quip_search_documents");
    }

    /// A Claude `server` override inside a plugin: the plugin prefix wraps the
    /// overridden name, as in grant emission.
    #[test]
    fn test_mcp_tool_claude_server_and_plugin_override() {
        let mut servers = servers();
        servers.insert(
            "both".to_owned(),
            McpServer {
                claude: Some(ClaudeMcpServer {
                    server: Some("srv".to_owned()),
                    plugin: Some("plg".to_owned()),
                    tool_names: None,
                }),
                ..McpServer::default()
            },
        );
        assert_eq!(
            resolve_mcp_tool("both", "t", &servers, Provider::Claude).expect("resolves"),
            "mcp__plugin_plg_srv__t"
        );
    }

    #[test]
    fn test_mcp_tool_rejects_undeclared_server() {
        let err = render(r#"{{ mcp_tool("jira", "a") }}"#, Provider::Claude).expect_err("rejected");
        let msg = format!("{err:#}");
        assert!(msg.contains("unknown MCP server 'jira'"), "{msg}");
        assert!(msg.contains("[mcp.jira]"), "{msg}");
    }

    #[test]
    fn test_mcp_tool_rejects_bad_tool_name() {
        let err =
            render(r#"{{ mcp_tool("quip", "a b") }}"#, Provider::Claude).expect_err("rejected");
        let msg = format!("{err:#}");
        assert!(msg.contains("tool name 'a b'"), "{msg}");
    }

    fn names(entries: &[(&str, &str)]) -> McpToolNames {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), McpToolName::Real((*v).to_owned())))
            .collect()
    }

    /// A `jira` server whose Claude block maps `get` and whose Cursor block
    /// maps `cursor_map` — empty unless the test supplies entries.
    fn mapped(cursor_map: &[(&str, &str)]) -> McpServers {
        McpServers::from([(
            "jira".to_owned(),
            McpServer {
                claude: Some(ClaudeMcpServer {
                    tool_names: Some(names(&[("get", "get_issue")])),
                    ..ClaudeMcpServer::default()
                }),
                cursor: Some(CursorMcpServer {
                    tool_names: Some(names(cursor_map)),
                    ..CursorMcpServer::default()
                }),
                opencode: None,
            },
        )])
    }

    #[test]
    fn test_tool_names_mcp_tool_renders_mapped_name() {
        let servers = mapped(&[("get", "fetch")]);
        assert_eq!(
            resolve_mcp_tool("jira", "get", &servers, Provider::Claude).expect("resolves"),
            "mcp__jira__get_issue"
        );
        assert_eq!(
            resolve_mcp_tool("jira", "get", &servers, Provider::OpenCode).expect("resolves"),
            "jira_get"
        );
    }

    #[test]
    fn test_tool_names_cursor_render_checks_cursor_map() {
        let err =
            resolve_mcp_tool("jira", "get", &mapped(&[]), Provider::Cursor).expect_err("rejected");
        assert_eq!(
            err.detail(),
            Some(
                "mcp_tool() names 'get' of server 'jira', which [mcp.jira.cursor] `tool-names` \
                 does not map; add `get = \"<real name>\"`"
            )
        );
    }

    #[test]
    fn test_tool_names_claude_render_ignores_cursor_map() {
        assert_eq!(
            resolve_mcp_tool("jira", "get", &mapped(&[]), Provider::Claude)
                .expect("Cursor's map is not consulted"),
            "mcp__jira__get_issue"
        );
        let err = resolve_mcp_tool("jira", "other", &mapped(&[]), Provider::Claude)
            .expect_err("Claude's map lacks the tool");
        let msg = format!("{err:#}");
        assert!(msg.contains("[mcp.jira.claude] `tool-names`"), "{msg}");
    }

    /// A tool a consulted map sets to `false` has no name to render; a render
    /// that does not consult that map is unaffected.
    #[test]
    fn test_tool_names_mcp_tool_rejects_false_tool() {
        let servers = McpServers::from([(
            "jira".to_owned(),
            McpServer {
                cursor: Some(CursorMcpServer {
                    tool_names: Some(McpToolNames::from([(
                        "get".to_owned(),
                        McpToolName::Absent,
                    )])),
                    ..CursorMcpServer::default()
                }),
                ..McpServer::default()
            },
        )]);
        let err =
            resolve_mcp_tool("jira", "get", &servers, Provider::Cursor).expect_err("rejected");
        let msg = format!("{err:#}");
        assert!(msg.contains("sets to `false`"), "{msg}");
        assert!(msg.contains("[mcp.jira.cursor]"), "{msg}");
        assert_eq!(
            resolve_mcp_tool("jira", "get", &servers, Provider::Claude).expect("resolves"),
            "mcp__jira__get"
        );
    }
}
