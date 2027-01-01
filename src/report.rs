//! Rendering for the compile stage's diagnostics.
//!
//! Pure functions returning `Vec<String>`, following `format_ignored_listing`'s
//! precedent in `main.rs`: collection happens in the library, presentation
//! happens here, and the caller does the printing. That split is what makes
//! the report unit-testable without spawning the binary.

use std::collections::BTreeSet;

use agentspec::adapters::Presentation;
use agentspec::compile::{CompileDiagnostics, ConfigDrop, IgnoredAnswers, Loss, SpecLimit};
use agentspec::plan::FileKind;
use agentspec::setting::SettingKey;
use agentspec::spec::{SubagentType, ToolFrontmatter};

/// Render the compile-stage diagnostics as stderr-ready lines.
///
/// Four sections making claims of different kinds. A **loss** is agentspec's
/// own warranty about its own output — a value the author configured that
/// reached no generated file — and is certain. A **provider limitation** is a
/// measured claim about how a provider's runtime treats bytes agentspec
/// delivered successfully, and cites `docs/hooks-canonical.md`. A **config
/// drop** is a granted tool the author's own `tool-names` entry withheld by
/// setting it to `false`, and names that entry. A **spec limit** is a spec
/// whose `providers` list leaves a provider out: a decision the author made,
/// not a success, so it raises no loss.
///
/// No section renders a success state, because agentspec cannot warrant
/// that a delivered value is honored — `README.md` records the standing
/// example, an `OpenCode` `variant` discarded whenever the session resolves a
/// different model than the agent declares.
///
/// `verbose` lists the specs behind a counted line. It changes nothing else:
/// per-spec loss lines and provider limitations render identically either way.
///
/// Returns an empty `Vec` when there is nothing in any of the four sections,
/// so the caller prints nothing rather than a bare heading.
pub fn format_compile_report(diagnostics: &CompileDiagnostics, verbose: bool) -> Vec<String> {
    let losses = diagnostics.losses();
    let limitations = format_limitations(diagnostics);
    let drops = diagnostics.config_drops();
    let spec_limits = diagnostics.spec_limits();
    if losses.is_empty() && limitations.is_empty() && drops.is_empty() && spec_limits.is_empty() {
        return Vec::new();
    }

    let limitation_count = limitations.len();
    let mut lines = Vec::new();
    if !losses.is_empty() {
        lines.push(String::from("not delivered:"));
        lines.extend(format_losses(losses, verbose));
    }
    if limitation_count > 0 {
        lines.push(String::from("provider limitations:"));
        lines.extend(limitations);
    }
    if !drops.is_empty() {
        lines.push(String::from("dropped by config:"));
        lines.extend(format_config_drops(drops, verbose));
    }
    if !spec_limits.is_empty() {
        lines.push(String::from("limited by spec:"));
        lines.extend(format_spec_limits(spec_limits, verbose));
    }
    // A library with no drops or limits keeps the two-count footer.
    let drop_count = if drops.is_empty() {
        String::new()
    } else {
        format!(
            ", {} config {}",
            drops.len(),
            if drops.len() == 1 { "drop" } else { "drops" }
        )
    };
    let limit_count = if spec_limits.is_empty() {
        String::new()
    } else {
        format!(
            ", {} spec {}",
            spec_limits.len(),
            if spec_limits.len() == 1 {
                "limit"
            } else {
                "limits"
            }
        )
    };
    lines.push(format!(
        "{} {}, {limitation_count} provider {}{drop_count}{limit_count}",
        losses.len(),
        if losses.len() == 1 { "loss" } else { "losses" },
        if limitation_count == 1 {
            "limitation"
        } else {
            "limitations"
        },
    ));
    lines
}

/// Group losses by provider, then by `(setting, kind)`.
///
/// Grouping on `(setting, kind)` rather than on `setting` alone is what lets
/// each line carry a correct explanation: Cursor's `tools` losses split into an
/// agents line and a skills line, and the two sentences differ.
///
/// A `Body` loss has no file kind, and its explanation reads from spec type
/// instead, so `Body` groups split by spec type on the same reasoning — and on
/// the same population its `is_categorical` was counted against.
///
/// The input arrives ordered by `(provider, setting, kind, spec_type,
/// spec_id)` from the `BTreeSet` the subtraction collects into, so consecutive
/// entries sharing a group key are already adjacent.
fn format_losses(losses: &[Loss], verbose: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let groups = losses.chunk_by(|a, b| {
        a.provider() == b.provider()
            && a.setting() == b.setting()
            && a.kind() == b.kind()
            && (a.kind().is_some() || a.spec_type() == b.spec_type())
    });
    for group in groups {
        // `chunk_by` never yields an empty chunk, so this `continue` is
        // unreachable — it is the `unwrap`-free shape for taking the head
        // given `unwrap_used` and `panic` are denied.
        let Some(head) = group.first() else { continue };
        let provider = head.provider();

        // Which shape applies is a property of the loss set rather than
        // anything an adapter declares, which is why the mapping lives here. A
        // lost matcher name, whether a tool or a subagent type, or a lost server
        // of a hook's `mcp` table, is never collapsed, because a counted line
        // would hide which hook does nothing.
        let names_each_spec =
            matches!(head.setting(), SettingKey::Matcher(_)) || is_hook_server(head);
        let presentation = if head.is_categorical() && !names_each_spec {
            Presentation::CountedSubjects {
                singular: "spec",
                plural: "specs",
            }
        } else {
            Presentation::Warning
        };

        match presentation {
            Presentation::CountedSubjects { singular, plural } => {
                let n = group.len();
                let word = if n == 1 { singular } else { plural };
                lines.push(format!(
                    "  {provider}: {n} {word} lost `{}` — {}",
                    head.setting().label(),
                    explain_group(head),
                ));
                if verbose {
                    for loss in group {
                        lines.push(format!("    {}/{}", loss.spec_type(), loss.spec_id()));
                    }
                } else {
                    lines.push(String::from("    (--verbose lists them)"));
                }
            }
            Presentation::Warning => {
                for loss in group {
                    lines.push(format!(
                        "  {provider}: {}/{} lost `{}` — {}",
                        loss.spec_type(),
                        loss.spec_id(),
                        loss.setting().label(),
                        explain(loss),
                    ));
                }
            }
        }
    }
    lines
}

/// Whether `loss` is of a server a hook's `mcp` table names, rather than of an
/// agent's or skill's grant.
fn is_hook_server(loss: &Loss) -> bool {
    matches!(loss.setting(), SettingKey::Mcp(_)) && loss.kind() == Some(FileKind::Hooks)
}

/// Compose the explanation from the provider, the setting, and the file kind
/// the loss names.
///
/// Derived rather than adapter-supplied: an explanation each adapter wrote per
/// setting it cannot carry would be the adapter self-narration this design
/// removes, and every such string goes stale silently the moment a provider
/// gains the capability.
///
/// A `Body` loss names no file kind, because the provider got no file for the
/// spec, or no entry for a hook, so it reads from spec type instead. A lost
/// `Matcher` names the token, which is what no file could carry: a canonical tool
/// or subagent type the provider has no name for, or another provider's name for
/// an MCP tool. A lost server of a hook's `mcp` table is a whole one, which the
/// provider's hooks cannot select.
///
/// Speaks for one spec only. A per-spec line means some sibling spec holding
/// the same intent *was* delivered, so this must not generalize to the file
/// kind the way [`explain_group`] does.
fn explain(loss: &Loss) -> String {
    if let SettingKey::Matcher(token) = loss.setting() {
        return if token.parse::<ToolFrontmatter>().is_ok() {
            format!("no {} tool reaches hooks as `{token}`", loss.provider())
        } else if token.parse::<SubagentType>().is_ok() {
            format!("{} has no `{token}` subagent", loss.provider())
        } else {
            format!("`{token}` is another provider's name for an MCP tool")
        };
    }
    if is_hook_server(loss) {
        return format!(
            "{} does not tell hooks which server a call is for",
            loss.provider()
        );
    }
    match loss.kind() {
        Some(kind) => format!(
            "this {} {kind} file carries no `{}`",
            loss.provider(),
            loss.setting().label()
        ),
        // A hook's script is copied to the provider whether or not anything
        // runs it, so what is missing is the registration and not a file.
        None if loss.spec_type() == "hook" => format!(
            "{} registers no entry for {}/{}",
            loss.provider(),
            loss.spec_type(),
            loss.spec_id()
        ),
        // Speaks only for this spec. A per-spec `Body` group means other
        // specs of the same type *were* emitted, so the sentence cannot
        // generalize the way `explain_group`'s does.
        None => format!(
            "{} emitted no file for {}/{}",
            loss.provider(),
            loss.spec_type(),
            loss.spec_id()
        ),
    }
}

/// [`explain`] for a counted line, which speaks for a whole group and so names
/// no single spec. Every group member shares the file kind or the spec type
/// the sentence is built from, so one sentence is true of all of them.
fn explain_group(head: &Loss) -> String {
    match head.kind() {
        Some(kind) => format!(
            "no {} {kind} file carries `{}`",
            head.provider(),
            head.setting().label()
        ),
        None => format!("{} emitted no {}", head.provider(), head.spec_type()),
    }
}

/// Group config drops by `(provider, server, tool)`: one counted line for the
/// agents and skills, and then one line for each hook.
///
/// A `false` entry applies to every spec naming the tool on that provider,
/// so every group is categorical: the counted line counts the distinct agents
/// and skills, and `verbose` lists them. A group of hooks alone has no counted
/// line. The input arrives ordered by `(provider, server, tool, kind,
/// spec_type, spec_id)`, so a group's members are adjacent.
fn format_config_drops(drops: &[ConfigDrop], verbose: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let groups = drops.chunk_by(|a, b| {
        a.provider() == b.provider() && a.server() == b.server() && a.tool() == b.tool()
    });
    for group in groups {
        // Unreachable for the reason `format_losses` gives.
        let Some(head) = group.first() else { continue };
        let provider = head.provider();
        let line = |subject: &str, verb: &str| {
            format!(
                "  {provider}: {subject} {verb} `mcp.{server}.{tool}` — \
                 [mcp.{server}.{provider}] `tool-names` sets it to `false`",
                server = head.server(),
                tool = head.tool(),
            )
        };
        let (hooks, grants): (Vec<&ConfigDrop>, Vec<&ConfigDrop>) = group
            .iter()
            .partition(|drop| drop.kind() == FileKind::Hooks);
        // A spec emitting two kinds that both carry grants drops the tool
        // from each, so the count is of distinct specs, not of drops.
        let specs: BTreeSet<(&str, &str)> = grants
            .into_iter()
            .map(|drop| (drop.spec_type(), drop.spec_id()))
            .collect();
        if !specs.is_empty() {
            let n = specs.len();
            lines.push(if n == 1 {
                line("1 spec", "drops")
            } else {
                line(&format!("{n} specs"), "drop")
            });
            if verbose {
                for (spec_type, spec_id) in specs {
                    lines.push(format!("    {spec_type}/{spec_id}"));
                }
            } else {
                lines.push(String::from("    (--verbose lists them)"));
            }
        }
        // A counted line would hide which hook lost its guard.
        for drop in hooks {
            let subject = format!("{}/{}", drop.spec_type(), drop.spec_id());
            lines.push(line(&subject, "drops"));
        }
    }
    lines
}

/// Group spec limits by provider, one counted line each.
///
/// The input arrives ordered by `(provider, spec_type, spec_id)`, so a
/// provider's limits are adjacent. `verbose` lists the specs behind each line.
fn format_spec_limits(limits: &[SpecLimit], verbose: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for group in limits.chunk_by(|a, b| a.provider() == b.provider()) {
        // Unreachable for the reason `format_losses` gives.
        let Some(head) = group.first() else { continue };
        let provider = head.provider();
        let n = group.len();
        let (word, possessive, list, verb) = if n == 1 {
            ("spec", "its", "list", "leaves")
        } else {
            ("specs", "their", "lists", "leave")
        };
        lines.push(format!(
            "  {provider}: {n} {word} not emitted — {possessive} `providers` {list} {verb} out \
             {provider}"
        ));
        if verbose {
            for limit in group {
                lines.push(format!("    {}/{}", limit.spec_type(), limit.spec_id()));
            }
        } else {
            lines.push(String::from("    (--verbose lists them)"));
        }
    }
    lines
}

/// Provider limitations, one line each: the adapter-pushed degradations, then
/// the hook answers a provider ignores, then the cross-provider parity
/// warnings.
fn format_limitations(diagnostics: &CompileDiagnostics) -> Vec<String> {
    let mut lines = Vec::new();
    let groups = diagnostics
        .degradations()
        .chunk_by(|a, b| a.provider() == b.provider() && a.kind() == b.kind());
    for group in groups {
        let Some(head) = group.first() else { continue };
        match head.kind().presentation() {
            Presentation::Warning => lines.push(format!("  {}", head.message())),
            // Unreachable: no `DegradationKind` selects `CountedSubjects`.
            // The loss renderer is `CountedSubjects`' only writer. Rendering
            // the head keeps the match total without pretending to a shape
            // this section has no subjects for —
            // `Degradation` carries at most one subject and `message()` does
            // not include it, so a per-member loop would emit duplicates.
            Presentation::CountedSubjects { .. } => {
                debug_assert!(
                    false,
                    "no DegradationKind renders as CountedSubjects; the loss renderer is its only writer"
                );
                lines.push(format!("  {}", head.message()));
            }
        }
    }
    lines.extend(format_ignored_answers(diagnostics.ignored_answers()));
    for warning in diagnostics.parity() {
        lines.push(format!("  {}", warning.message()));
    }
    lines
}

/// One line per event. `verbose` changes nothing here, because a line speaks
/// for the event rather than for the hooks on it.
fn format_ignored_answers(ignored: &[IgnoredAnswers]) -> Vec<String> {
    ignored
        .iter()
        .map(|answers| format!("  {}", answers.message()))
        .collect()
}

#[cfg(test)]
mod tests {
    use agentspec::compile::{CompileDiagnostics, IgnoredAnswers, IgnoredBy};
    use agentspec::plan::FileKind;
    use agentspec::provider::Provider;
    use agentspec::setting::SettingKey;
    use agentspec::spec::HookEvent;

    use super::{
        format_compile_report, format_config_drops, format_ignored_answers, format_losses,
        format_spec_limits,
    };

    /// `Loss` has no public constructor by design, so the renderer's own tests
    /// build the shape they render through the library's test-only builder.
    fn loss(
        spec_id: &str,
        setting: SettingKey,
        kind: Option<FileKind>,
        categorical: bool,
    ) -> agentspec::compile::Loss {
        agentspec::compile::Loss::for_test(
            Provider::OpenCode,
            setting,
            kind,
            "skill",
            spec_id,
            categorical,
        )
    }

    #[test]
    fn test_empty_diagnostics_render_no_lines() {
        let diagnostics = CompileDiagnostics::default();
        assert!(format_compile_report(&diagnostics, false).is_empty());
        assert!(format_compile_report(&diagnostics, true).is_empty());
    }

    #[test]
    fn test_categorical_group_withholds_subjects_without_verbose() {
        let losses = [
            loss("a", SettingKey::Model, Some(FileKind::Skills), true),
            loss("b", SettingKey::Model, Some(FileKind::Skills), true),
        ];

        let quiet = format_losses(&losses, false);
        assert_eq!(quiet.len(), 2, "{quiet:#?}");
        assert!(quiet[0].contains("2 specs lost `model`"), "{quiet:#?}");
        assert!(quiet[0].contains("no opencode skills file carries `model`"));
        assert!(quiet[1].contains("(--verbose lists them)"));

        let loud = format_losses(&losses, true);
        assert_eq!(loud.len(), 3, "{loud:#?}");
        assert!(loud[1].contains("skill/a"), "{loud:#?}");
        assert!(loud[2].contains("skill/b"), "{loud:#?}");
    }

    #[test]
    fn test_per_spec_group_lists_every_spec_at_both_verbosities() {
        let losses = [
            loss("a", SettingKey::Model, Some(FileKind::Skills), false),
            loss("b", SettingKey::Model, Some(FileKind::Skills), false),
        ];
        for verbose in [false, true] {
            let lines = format_losses(&losses, verbose);
            assert_eq!(lines.len(), 2, "verbose={verbose}: {lines:#?}");
            assert!(lines[0].contains("skill/a"), "{lines:#?}");
            assert!(lines[1].contains("skill/b"), "{lines:#?}");
            assert!(
                lines.iter().all(|l| !l.contains("--verbose")),
                "a per-spec group already names every spec: {lines:#?}"
            );
        }
    }

    /// A counted line would hide which hook does nothing, so a matcher group
    /// names every hook even when all of them lost the tool.
    #[test]
    fn test_categorical_matcher_group_names_every_hook() {
        let losses = ["a", "b"].map(|id| {
            agentspec::compile::Loss::for_test(
                Provider::Cursor,
                SettingKey::Matcher("question".to_owned()),
                Some(FileKind::Hooks),
                "hook",
                id,
                true,
            )
        });
        for verbose in [false, true] {
            assert_eq!(
                format_losses(&losses, verbose),
                [
                    "  cursor: hook/a lost `matcher.question` — no cursor tool reaches hooks as `question`",
                    "  cursor: hook/b lost `matcher.question` — no cursor tool reaches hooks as `question`",
                ],
                "verbose={verbose}"
            );
        }
    }

    #[test]
    fn test_categorical_subagent_type_group_names_every_hook() {
        let losses = ["a", "b"].map(|id| {
            agentspec::compile::Loss::for_test(
                Provider::Cursor,
                SettingKey::Matcher("plan".to_owned()),
                Some(FileKind::Hooks),
                "hook",
                id,
                true,
            )
        });
        for verbose in [false, true] {
            assert_eq!(
                format_losses(&losses, verbose),
                [
                    "  cursor: hook/a lost `matcher.plan` — cursor has no `plan` subagent",
                    "  cursor: hook/b lost `matcher.plan` — cursor has no `plan` subagent",
                ],
                "verbose={verbose}"
            );
        }
    }

    #[test]
    fn test_lost_mcp_name_is_explained_as_another_provider_s() {
        let lost = [agentspec::compile::Loss::for_test(
            Provider::Cursor,
            SettingKey::Matcher("mcp__quip__search_documents".to_owned()),
            Some(FileKind::Hooks),
            "hook",
            "native",
            true,
        )];
        assert_eq!(
            format_losses(&lost, false),
            [
                "  cursor: hook/native lost `matcher.mcp__quip__search_documents` — `mcp__quip__search_documents` is another provider's name for an MCP tool",
            ]
        );
    }

    /// As for a matcher tool, and unlike an agent's or skill's lost grant.
    #[test]
    fn test_categorical_hook_server_group_names_every_hook() {
        let losses = ["a", "b"].map(|id| {
            agentspec::compile::Loss::for_test(
                Provider::Cursor,
                SettingKey::Mcp("atlassian".to_owned()),
                Some(FileKind::Hooks),
                "hook",
                id,
                true,
            )
        });
        for verbose in [false, true] {
            assert_eq!(
                format_losses(&losses, verbose),
                [
                    "  cursor: hook/a lost `mcp.atlassian` — cursor does not tell hooks which server a call is for",
                    "  cursor: hook/b lost `mcp.atlassian` — cursor does not tell hooks which server a call is for",
                ],
                "verbose={verbose}"
            );
        }

        let grant = [loss(
            "s",
            SettingKey::Mcp("atlassian".to_owned()),
            Some(FileKind::Skills),
            true,
        )];
        assert!(
            format_losses(&grant, false)[0].contains("1 spec lost `mcp.atlassian`"),
            "a skill's lost grant is still counted"
        );
    }

    #[test]
    fn test_per_spec_body_loss_of_a_hook_names_the_missing_entry() {
        let lost = [agentspec::compile::Loss::for_test(
            Provider::Cursor,
            SettingKey::Body,
            None,
            "hook",
            "ask",
            false,
        )];
        assert_eq!(
            format_losses(&lost, false),
            ["  cursor: hook/ask lost `content` — cursor registers no entry for hook/ask"]
        );
    }

    #[test]
    fn test_counted_body_group_names_no_single_spec() {
        // A counted line speaks for the whole group, so the `Body`
        // explanation drops the spec id it carries in the per-spec form.
        let losses = [
            loss("a", SettingKey::Body, None, true),
            loss("b", SettingKey::Body, None, true),
        ];
        let lines = format_losses(&losses, false);
        assert!(lines[0].contains("2 specs lost `content`"), "{lines:#?}");
        assert!(
            lines[0].ends_with("opencode emitted no skill"),
            "{lines:#?}"
        );
        assert!(!lines[0].contains("skill/a"), "{lines:#?}");
    }

    #[test]
    fn test_setting_and_kind_split_groups_so_explanations_stay_true() {
        // Grouping on `setting` alone would put these in one group under one
        // sentence, and one of the two would be wrong.
        let losses = [
            loss("a", SettingKey::Tools, Some(FileKind::Agents), true),
            loss("b", SettingKey::Tools, Some(FileKind::Skills), true),
        ];
        let lines = format_losses(&losses, false);
        assert!(
            lines.iter().any(|l| l.contains("no opencode agents file")),
            "{lines:#?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("no opencode skills file")),
            "{lines:#?}"
        );
    }

    #[test]
    fn test_config_drops_render_counted_line_per_tool() {
        let drops = [
            agentspec::compile::ConfigDrop::for_test(
                Provider::OpenCode,
                "s",
                "t",
                FileKind::Agents,
                "agent",
                "a",
            ),
            agentspec::compile::ConfigDrop::for_test(
                Provider::OpenCode,
                "s",
                "t",
                FileKind::Agents,
                "agent",
                "b",
            ),
        ];

        let quiet = format_config_drops(&drops, false);
        assert_eq!(quiet.len(), 2, "{quiet:#?}");
        assert!(quiet[0].contains("2 specs drop `mcp.s.t`"), "{quiet:#?}");
        assert!(
            quiet[0].contains("[mcp.s.opencode] `tool-names` sets it to `false`"),
            "{quiet:#?}"
        );
        assert!(quiet[1].contains("(--verbose lists them)"), "{quiet:#?}");

        let loud = format_config_drops(&drops, true);
        assert_eq!(loud.len(), 3, "{loud:#?}");
        assert!(loud[1].contains("agent/a"), "{loud:#?}");
        assert!(loud[2].contains("agent/b"), "{loud:#?}");
    }

    /// One spec dropping a tool from two file kinds is still one spec.
    #[test]
    fn test_config_drops_count_each_spec_once() {
        let drops = [
            agentspec::compile::ConfigDrop::for_test(
                Provider::OpenCode,
                "s",
                "t",
                FileKind::Agents,
                "skill",
                "a",
            ),
            agentspec::compile::ConfigDrop::for_test(
                Provider::OpenCode,
                "s",
                "t",
                FileKind::Commands,
                "skill",
                "a",
            ),
        ];
        let quiet = format_config_drops(&drops, false);
        assert!(quiet[0].contains("1 spec drops `mcp.s.t`"), "{quiet:#?}");
        let loud = format_config_drops(&drops, true);
        assert_eq!(loud.len(), 2, "{loud:#?}");
    }

    #[test]
    fn test_single_config_drop_uses_singular_verb() {
        let drops = [agentspec::compile::ConfigDrop::for_test(
            Provider::Claude,
            "s",
            "t",
            FileKind::Skills,
            "skill",
            "a",
        )];
        let lines = format_config_drops(&drops, false);
        assert!(lines[0].contains("1 spec drops `mcp.s.t`"), "{lines:#?}");
    }

    #[test]
    fn test_config_drops_split_by_provider_server_and_tool() {
        let two_tools = [
            agentspec::compile::ConfigDrop::for_test(
                Provider::Claude,
                "s",
                "t",
                FileKind::Agents,
                "agent",
                "a",
            ),
            agentspec::compile::ConfigDrop::for_test(
                Provider::Claude,
                "s",
                "u",
                FileKind::Agents,
                "agent",
                "a",
            ),
        ];
        let two_providers = [
            agentspec::compile::ConfigDrop::for_test(
                Provider::Claude,
                "s",
                "t",
                FileKind::Agents,
                "agent",
                "a",
            ),
            agentspec::compile::ConfigDrop::for_test(
                Provider::OpenCode,
                "s",
                "t",
                FileKind::Agents,
                "agent",
                "a",
            ),
        ];
        for drops in [two_tools, two_providers] {
            let lines = format_config_drops(&drops, false);
            let counted: Vec<&String> = lines
                .iter()
                .filter(|l| l.contains("1 spec drops"))
                .collect();
            assert_eq!(counted.len(), 2, "{lines:#?}");
        }
    }

    #[test]
    fn test_config_drops_name_each_hook_after_the_counted_line() {
        let drop = |kind, spec_type, spec_id| {
            agentspec::compile::ConfigDrop::for_test(
                Provider::Claude,
                "s",
                "t",
                kind,
                spec_type,
                spec_id,
            )
        };
        let reason = "drops `mcp.s.t` — [mcp.s.claude] `tool-names` sets it to `false`";
        let hook_lines = ["a", "b"].map(|id| format!("  claude: hook/{id} {reason}"));
        let hooks = ["a", "b"].map(|id| drop(FileKind::Hooks, "hook", id));

        let mut mixed = vec![drop(FileKind::Agents, "agent", "z")];
        mixed.extend(hooks.clone());
        for (verbose, listed) in [(false, "(--verbose lists them)"), (true, "agent/z")] {
            let mut expected = vec![
                format!("  claude: 1 spec {reason}"),
                format!("    {listed}"),
            ];
            expected.extend(hook_lines.clone());
            assert_eq!(format_config_drops(&mixed, verbose), expected);
            assert_eq!(format_config_drops(&hooks, verbose), hook_lines);
        }
    }

    #[test]
    fn test_ignored_answers_render_one_line_per_event() {
        let on = |event| {
            IgnoredAnswers::for_test(
                event,
                vec![IgnoredBy {
                    provider: Provider::Cursor,
                    deny: true,
                    context: true,
                }],
            )
        };
        let lines = format_ignored_answers(&[on(HookEvent::Stop), on(HookEvent::PreCompact)]);
        assert_eq!(lines.len(), 2, "{lines:#?}");
        assert!(
            lines[0].starts_with("  Cursor ignores a `stop` hook's"),
            "{lines:#?}"
        );
        assert!(
            lines[1].starts_with("  Cursor ignores a `pre_compact` hook's"),
            "{lines:#?}"
        );
    }

    #[test]
    fn test_spec_limits_render_singular_and_plural() {
        let one = [agentspec::compile::SpecLimit::for_test(
            Provider::Claude,
            "skill",
            "a",
        )];
        let lines = format_spec_limits(&one, false);
        assert_eq!(
            lines[0],
            "  claude: 1 spec not emitted — its `providers` list leaves out claude"
        );

        let two = [
            agentspec::compile::SpecLimit::for_test(Provider::Claude, "skill", "a"),
            agentspec::compile::SpecLimit::for_test(Provider::Claude, "skill", "b"),
        ];
        let lines = format_spec_limits(&two, false);
        assert_eq!(
            lines[0],
            "  claude: 2 specs not emitted — their `providers` lists leave out claude"
        );
    }

    #[test]
    fn test_spec_limits_list_specs_only_under_verbose() {
        let limits = [
            agentspec::compile::SpecLimit::for_test(Provider::Claude, "skill", "a"),
            agentspec::compile::SpecLimit::for_test(Provider::OpenCode, "skill", "a"),
        ];

        let quiet = format_spec_limits(&limits, false);
        assert_eq!(quiet.len(), 4, "{quiet:#?}");
        assert_eq!(quiet[1], "    (--verbose lists them)");
        assert_eq!(quiet[3], "    (--verbose lists them)");

        let loud = format_spec_limits(&limits, true);
        assert_eq!(loud.len(), 4, "{loud:#?}");
        assert_eq!(loud[1], "    skill/a");
        assert!(loud[2].starts_with("  opencode: 1 spec"), "{loud:#?}");
        assert_eq!(loud[3], "    skill/a");
    }
}
