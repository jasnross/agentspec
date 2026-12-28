//! Holds the Claude adapter's routes to what the probe harness measured.
//!
//! `experiments/claude-hook-deny-forms` runs each hook event twice, once per
//! deny form, with added context beside the deny. Its `expected` values are
//! the binding record of what Claude Code does, so a route that disagrees with
//! them would make the shim write a form Claude Code ignores.

use std::collections::BTreeMap;

use agentspec::hooks_canonical::answer_route::{ContextForm, DenyForm};
use agentspec::provider::Provider;
use agentspec::spec::HookEvent;
use clap::ValueEnum as _;
use serde::Deserialize;

#[derive(Deserialize)]
struct Manifest {
    assertion: Assertion,
}

#[derive(Deserialize)]
struct Assertion {
    expected: BTreeMap<String, Arm>,
}

/// What one arm measured. The manifest's `failed` is not read here.
#[derive(Deserialize)]
struct Arm {
    blocked: bool,
    context: bool,
    reason: bool,
}

impl Arm {
    fn deny_took_effect(&self) -> bool {
        self.blocked || self.reason
    }
}

#[test]
fn claude_routes_match_the_measured_deny_forms() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("experiments/claude-hook-deny-forms/probe.json");
    let text = std::fs::read_to_string(&path).expect("read probe.json");
    let manifest: Manifest = serde_json::from_str(&text).expect("parse probe.json");
    let arm = |event: HookEvent, form: &str| {
        let name = format!("{}-{form}", event.snake_case());
        manifest
            .assertion
            .expected
            .get(&name)
            .unwrap_or_else(|| panic!("no arm `{name}` in {}", path.display()))
    };

    for event in HookEvent::value_variants() {
        let route = Provider::Claude
            .adapter()
            .answer_route(*event)
            .unwrap_or_else(|| panic!("Claude has no route for {event:?}"));
        let permission = arm(*event, "permission");
        let block = arm(*event, "block");
        match route.deny {
            DenyForm::Permission => assert!(permission.blocked, "{event:?}"),
            DenyForm::Block => assert!(
                block.deny_took_effect() && !permission.deny_took_effect(),
                "{event:?}"
            ),
            DenyForm::Ignored => assert!(
                !block.deny_took_effect() && !permission.deny_took_effect(),
                "{event:?}"
            ),
            DenyForm::StopPrompt | DenyForm::FollowUp | DenyForm::AsContext => {
                panic!("{event:?} takes a Cursor form: {route:?}")
            }
        }
        assert_eq!(
            route.context == ContextForm::AdditionalContext,
            permission.context,
            "{event:?}"
        );
    }
}
