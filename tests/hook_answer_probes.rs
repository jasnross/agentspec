//! Holds agentspec's beliefs about Claude Code's hooks to what the probe
//! harness measured. Each probe's `expected` values are the binding record.
//!
//! `experiments/claude-hook-deny-forms` runs each hook event twice, once per
//! deny form, with added context beside the deny. A route that disagrees with
//! it would make the shim write a form Claude Code ignores.
//!
//! `experiments/claude-pre-compact-on-failure` runs `PreCompact` hooks that fail
//! and hooks that work. Where a failing hook did not stop compaction, or a
//! working one did, accepting `fail_closed` there would mislead an author.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;

use agentspec::hooks_canonical::answer_route::{ContextForm, DenyForm};
use agentspec::provider::Provider;
use agentspec::spec::HookEvent;
use clap::ValueEnum as _;
use serde::Deserialize;
use serde::de::DeserializeOwned;

#[derive(Deserialize)]
struct Manifest<A> {
    assertion: Assertion<A>,
}

#[derive(Deserialize)]
struct Assertion<A> {
    expected: BTreeMap<String, A>,
}

/// The `expected` value of each arm of `package`, by the arm's name.
fn expected<A: DeserializeOwned>(package: &str) -> Result<BTreeMap<String, A>, Box<dyn Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("experiments")
        .join(package)
        .join("probe.json");
    let manifest: Manifest<A> = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    Ok(manifest.assertion.expected)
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
    let arms = expected::<Arm>("claude-hook-deny-forms").expect("read the manifest");
    let arm = |event: HookEvent, form: &str| {
        let name = format!("{}-{form}", event.snake_case());
        arms.get(&name)
            .unwrap_or_else(|| panic!("no arm `{name}` in claude-hook-deny-forms"))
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

/// Whether an arm's session was compacted. The manifest's `requests` is not
/// read here.
#[derive(Deserialize)]
struct CompactionArm {
    compacted: bool,
}

#[test]
fn pre_compact_accepts_fail_closed_as_measured() {
    let arms =
        expected::<CompactionArm>("claude-pre-compact-on-failure").expect("read the manifest");
    // Each arm that sets `onFailure`, and whether its hook fails.
    let hook_fails = BTreeMap::from([
        ("exit-block", true),
        ("missing-block", true),
        ("timeout-block", true),
        ("invalid-json-block", true),
        ("silent-block", false),
        ("text-block", false),
        ("auto-exit-block", true),
        ("auto-silent-block", false),
    ]);
    let sets_on_failure: Vec<&str> = arms
        .keys()
        .map(String::as_str)
        .filter(|name| name.ends_with("-block"))
        .collect();
    let listed: Vec<&str> = hook_fails.keys().copied().collect();
    assert_eq!(
        sets_on_failure, listed,
        "`hook_fails` must list every arm whose name ends in `-block`"
    );

    let disagreeing: Vec<&str> = hook_fails
        .into_iter()
        .filter(|(name, fails)| arms[*name].compacted == *fails)
        .map(|(name, _)| name)
        .collect();
    assert_eq!(
        HookEvent::PreCompact.can_fail_closed(),
        disagreeing.is_empty(),
        "arms where a failing hook let compaction go ahead, or a working one stopped it: \
         {disagreeing:?}"
    );
}
