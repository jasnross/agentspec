//! Holds the table under "What each answer does, by event" in
//! `docs/hooks-canonical.md` to the adapters' routes.
//!
//! The shim is generated from the routes, so a cell that disagrees with its
//! route tells a hook's author something the hook does not do.

use std::collections::BTreeMap;

use agentspec::hooks_canonical::answer_route::{AskForm, ContextForm, DenyForm};
use agentspec::provider::Provider;
use agentspec::spec::HookEvent;
use clap::ValueEnum as _;

const HEADING: &str = "### What each answer does, by event";

const COLUMNS: [&str; 7] = [
    "Event",
    "Deny on Claude Code",
    "Deny on Cursor",
    "Added context on Claude Code",
    "Added context on Cursor",
    "`ask` on Claude Code",
    "`ask` on Cursor",
];

const IGNORED: &str = "Ignored";

/// The documented effect of a deny, or `None` for a pairing no adapter uses.
fn deny_phrase(form: DenyForm, event: HookEvent) -> Option<&'static str> {
    Some(match (form, event) {
        (DenyForm::Ignored, _) => IGNORED,
        (DenyForm::Permission, HookEvent::PreToolUse) => "Blocks the call",
        (DenyForm::Permission, HookEvent::SubagentStart) => "Blocks the subagent",
        (DenyForm::Block | DenyForm::StopPrompt, HookEvent::UserPromptSubmit) => {
            "Blocks the prompt"
        }
        (DenyForm::Block | DenyForm::FollowUp, HookEvent::Stop) => "Keeps the agent working",
        (DenyForm::Block, HookEvent::SubagentStop) => "Keeps the subagent working",
        (
            DenyForm::Block | DenyForm::AsContext,
            HookEvent::PostToolUse | HookEvent::PostToolUseFailure,
        ) => "Reason reaches the agent",
        (DenyForm::Block, HookEvent::PreCompact) => "Stops compaction",
        _ => return None,
    })
}

/// The documented effect of added context. The provider matters only before a
/// tool call, where Cursor's result has not been measured.
fn context_phrase(form: ContextForm, event: HookEvent, provider: Provider) -> Option<&'static str> {
    Some(match (form, event) {
        (ContextForm::Ignored, _) => IGNORED,
        (ContextForm::AdditionalContext, HookEvent::PreToolUse) if provider == Provider::Cursor => {
            "Sent, not measured"
        }
        (ContextForm::AdditionalContext | ContextForm::FollowUp, HookEvent::Stop) => {
            "Keeps the agent working"
        }
        (ContextForm::AdditionalContext, HookEvent::SubagentStop) => "Keeps the subagent working",
        (ContextForm::AdditionalContext, HookEvent::SubagentStart) => "Reaches the subagent",
        (
            ContextForm::AdditionalContext,
            HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure
            | HookEvent::UserPromptSubmit
            | HookEvent::SessionStart,
        ) => "Reaches the agent",
        (ContextForm::SummaryInstructions, HookEvent::PreCompact) => {
            "Becomes instructions for the summary"
        }
        _ => return None,
    })
}

/// The documented effect of `ask`, with the same exception for Cursor.
fn ask_phrase(form: AskForm, event: HookEvent, provider: Provider) -> Option<&'static str> {
    Some(match (form, event) {
        (AskForm::Ignored, _) => IGNORED,
        (AskForm::Permission, HookEvent::PreToolUse) if provider == Provider::Cursor => {
            "Sent, not measured"
        }
        (AskForm::Permission, HookEvent::PreToolUse) => "Asks the user",
        (AskForm::AsDeny, HookEvent::SubagentStart) => "Treated as a deny",
        _ => return None,
    })
}

/// The cells of `event`'s row, or `None` when a provider has no route for it
/// or a form it uses has no phrase above.
fn expected_cells(event: HookEvent) -> Option<Vec<&'static str>> {
    let claude = Provider::Claude.adapter().answer_route(event)?;
    let cursor = Provider::Cursor.adapter().answer_route(event)?;
    Some(vec![
        deny_phrase(claude.deny, event)?,
        deny_phrase(cursor.deny, event)?,
        context_phrase(claude.context, event, Provider::Claude)?,
        context_phrase(cursor.context, event, Provider::Cursor)?,
        ask_phrase(claude.ask, event, Provider::Claude)?,
        ask_phrase(cursor.ask, event, Provider::Cursor)?,
    ])
}

/// The rows of the first table under [`HEADING`], header row included.
fn table_rows(docs: &str) -> Vec<Vec<String>> {
    docs.lines()
        .skip_while(|line| *line != HEADING)
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            line.trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().to_string())
                .collect()
        })
        .collect()
}

#[test]
fn docs_table_matches_the_routes() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/hooks-canonical.md");
    let docs = std::fs::read_to_string(&path).expect("read docs/hooks-canonical.md");
    let rows = table_rows(&docs);
    let [header, _divider, body @ ..] = rows.as_slice() else {
        panic!("no table under `{HEADING}`");
    };
    assert_eq!(header, &COLUMNS);

    let expected: BTreeMap<String, Vec<&str>> = HookEvent::value_variants()
        .iter()
        .map(|event| {
            let cells = expected_cells(*event)
                .unwrap_or_else(|| panic!("no route or no phrase for {event:?}"));
            (format!("`{}`", event.snake_case()), cells)
        })
        .collect();
    let mut documented = BTreeMap::new();
    for row in body {
        let [event, cells @ ..] = row.as_slice() else {
            panic!("an empty row under `{HEADING}`");
        };
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        assert!(
            documented.insert(event.clone(), cells).is_none(),
            "{event} has two rows"
        );
    }
    assert_eq!(documented, expected);
}
