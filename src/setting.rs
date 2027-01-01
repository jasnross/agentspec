//! The provider-neutral vocabulary for settings a spec author writes.
//!
//! Depends on nothing else in the crate. `adapters`, `presets`, and `compile`
//! all name settings through this module, which is what keeps `presets.rs`
//! from having to import from `adapters` to say what a preset configures.

use std::borrow::Cow;

/// A setting an author writes, named as authors name it.
///
/// Provider-neutral by construction: Cursor composes [`SettingKey::Effort`]
/// into its `model` value and Claude emits it as its own key, and both record
/// `SettingKey::Effort`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum SettingKey {
    /// The spec's own content. A spec that produces no file for a provider
    /// loses this, which is how "this provider emits no hooks" is expressed
    /// without a dedicated variant.
    Body,
    Model,
    Effort,
    Fast,
    Context,
    Variant,
    /// A Cursor bracket option with no named field.
    Param(String),
    Tools,
    Paths,
    /// A `capabilities.mcp` grant, or a server of a hook's `mcp` table, keyed by
    /// the server's logical name.
    Mcp(String),
    /// A hook's `fail_closed`: a failure of the hook blocks the action.
    FailClosed,
    /// One thing a hook's `matcher` names: a canonical tool or subagent type by
    /// its canonical name, or an MCP tool by a provider's own name for it.
    Matcher(String),
}

impl SettingKey {
    /// The payload-free classification, for comparison against a capability
    /// table. Every [`SettingKey::Param`] payload maps to
    /// [`SettingKind::Param`].
    pub fn kind(&self) -> SettingKind {
        match self {
            Self::Body => SettingKind::Body,
            Self::Model => SettingKind::Model,
            Self::Effort => SettingKind::Effort,
            Self::Fast => SettingKind::Fast,
            Self::Context => SettingKind::Context,
            Self::Variant => SettingKind::Variant,
            Self::Param(_) => SettingKind::Param,
            Self::Tools => SettingKind::Tools,
            Self::Paths => SettingKind::Paths,
            Self::Mcp(_) => SettingKind::Mcp,
            Self::FailClosed => SettingKind::FailClosed,
            Self::Matcher(_) => SettingKind::Matcher,
        }
    }

    /// The user-facing name, as it appears in a report line.
    ///
    /// `Body` reads `"content"` because that is what an author calls the part
    /// of a spec file below the frontmatter; every other named field reads as
    /// the field itself.
    pub fn label(&self) -> Cow<'_, str> {
        match self {
            Self::Body => Cow::Borrowed("content"),
            Self::Model => Cow::Borrowed("model"),
            Self::Effort => Cow::Borrowed("effort"),
            Self::Fast => Cow::Borrowed("fast"),
            Self::Context => Cow::Borrowed("context"),
            Self::Variant => Cow::Borrowed("variant"),
            Self::Param(key) => Cow::Owned(format!("params.{key}")),
            Self::Tools => Cow::Borrowed("tools"),
            Self::Paths => Cow::Borrowed("paths"),
            Self::Mcp(server) => Cow::Owned(format!("mcp.{server}")),
            Self::FailClosed => Cow::Borrowed("fail_closed"),
            Self::Matcher(tool) => Cow::Owned(format!("matcher.{tool}")),
        }
    }
}

/// [`SettingKey`] without its payload, so a capability table is
/// const-constructible.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SettingKind {
    Body,
    Model,
    Effort,
    Fast,
    Context,
    Variant,
    /// Cursor's `params` is an open, author-defined key space by design — its
    /// option ids vary by model and the catalog is account-specific — so no
    /// static table can enumerate its members. Declaring `Param` says the
    /// provider accepts arbitrary bracket options, which is the only claim
    /// available and the true one.
    Param,
    Tools,
    Paths,
    /// Every [`SettingKey::Mcp`] payload maps here, so declaring `Mcp` says the
    /// adapter can carry a grant from any declared server. On `FileKind::Hooks`
    /// it says that the provider's hooks can select a server's listed tools.
    /// `Adapter::mcp_tool_matcher` says whether they can select a whole server.
    Mcp,
    FailClosed,
    /// Declaring `Matcher` says the provider carries hook matchers.
    /// `Adapter::matcher_tool_names` says for which canonical tools it has
    /// names, `Adapter::matcher_subagent_names` for which canonical subagent
    /// types, and `Adapter::spells_mcp_tool` which MCP names are its own.
    Matcher,
}

/// The settings a frontmatter struct is carrying, as populated.
///
/// Implemented on the serializable frontmatter structs themselves, so the
/// record comes from the struct that becomes bytes rather than from the inputs
/// the adapter was handed. Most implementations read `Some`-ness off the
/// serialized fields directly. Cursor's agent struct is the exception: it
/// composes every option into one `model` string that cannot be read back
/// without a second parser, so it carries the record in a `#[serde(skip)]`
/// field written by the same expression that builds the string.
pub(crate) trait Carries {
    fn carried(&self) -> Vec<SettingKey>;
}

#[cfg(test)]
mod tests {
    use super::{SettingKey, SettingKind};

    #[test]
    fn test_param_kind_erases_payload() {
        assert_eq!(
            SettingKey::Param("optimize_for".to_owned()).kind(),
            SettingKind::Param
        );
        assert_eq!(
            SettingKey::Param("anything".to_owned()).kind(),
            SettingKey::Param("else".to_owned()).kind()
        );
    }

    #[test]
    fn test_body_labels_as_content() {
        assert_eq!(SettingKey::Body.label(), "content");
    }

    #[test]
    fn test_param_label_is_namespaced() {
        assert_eq!(
            SettingKey::Param("optimize_for".to_owned()).label(),
            "params.optimize_for"
        );
    }

    #[test]
    fn test_matcher_kind_erases_payload() {
        assert_eq!(
            SettingKey::Matcher("question".to_owned()).kind(),
            SettingKind::Matcher
        );
    }

    #[test]
    fn test_matcher_label_is_namespaced() {
        assert_eq!(
            SettingKey::Matcher("question".to_owned()).label(),
            "matcher.question"
        );
    }
}
