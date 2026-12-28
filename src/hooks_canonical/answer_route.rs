//! What a provider does with a hook script's answers on one event.
//!
//! Each adapter states its provider's routes through
//! [`Adapter::answer_route`](crate::adapters::Adapter::answer_route). Which
//! script fields each form reads is documented in `docs/hooks-canonical.md`.

/// How one provider treats a script's answers on one event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AnswerRoute {
    pub deny: DenyForm,
    /// Who reads a deny's reason. `None` where a deny is ignored.
    pub reason_reader: Option<ReasonReader>,
    pub context: ContextForm,
    pub ask: AskForm,
    /// Whether `user_facing_message` is shown even without a deny, as on
    /// Cursor's `pre_compact`.
    pub shows_user_message: bool,
}

impl AnswerRoute {
    /// The route of an event that carries no answer.
    pub const IGNORED: Self = Self {
        deny: DenyForm::Ignored,
        reason_reader: None,
        context: ContextForm::Ignored,
        ask: AskForm::Ignored,
        shows_user_message: false,
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DenyForm {
    /// The tool-call or subagent permission field.
    Permission,
    /// Claude Code's top-level `decision: "block"`.
    Block,
    /// Cursor's `continue: false`.
    StopPrompt,
    /// Cursor's `followup_message`.
    FollowUp,
    /// The reason travels as added context.
    AsContext,
    Ignored,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextForm {
    AdditionalContext,
    /// Plain text that becomes instructions for the compaction summary.
    SummaryInstructions,
    /// Cursor's `followup_message`.
    FollowUp,
    Ignored,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReasonReader {
    /// One slot, shown to the user: `user_facing_message` comes first.
    User,
    /// One slot, read by the agent: `decision_reason` comes first.
    Agent,
    /// A slot for each, so neither message falls back to the other.
    Both,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AskForm {
    /// The tool-call permission field.
    Permission,
    /// Written as a deny, so that the script's reason is kept.
    AsDeny,
    Ignored,
}
