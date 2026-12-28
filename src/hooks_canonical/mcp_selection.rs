//! The MCP tool calls one hook entry covers.
//!
//! An entry written for a server of a hook's `mcp` table passes the shim an
//! [`McpSelection`] as its `--mcp` option. The shim skips the script when the
//! selection does not cover the called tool, fails when the hook input names no
//! tool, and otherwise gives the script the [`McpCall`].
//!
//! The shim checks the call in `jq`, in `shim_template.rs`.
//! [`McpSelection::call`] is the reference implementation that parity tests
//! hold that program to. One rule applies on both hosts.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_with::skip_serializing_none;

use super::ProviderName;
use crate::mcp::{McpToolName, McpToolNames};
use crate::spec::McpTools;

/// The calls one hook entry covers, on every host that can run it. A host with
/// no candidates can run no call the entry covers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct McpSelection {
    /// Holds every host that runs hooks, because the shim fails on a host that
    /// is missing.
    pub hosts: BTreeMap<ProviderName, Vec<McpCandidate>>,
}

/// One way a host's hook input can name the calls a selection covers.
#[skip_serializing_none]
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct McpCandidate {
    /// The server's name in `agentspec.toml`, or `None` where the host's tool
    /// names do not say which server a call is for.
    pub server: Option<String>,
    /// The text before the tool's own name.
    pub prefix: String,
    /// Real tool name → the names a script may know it by.
    pub tools: BTreeMap<String, Vec<String>>,
    /// Whether every other tool is covered too, under its own name.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

/// What a script learns about the MCP call it runs for.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct McpCall {
    /// The server's name in `agentspec.toml`, or `None` when the host did not
    /// say which server the call is for.
    pub mcp_server: Option<String>,
    /// Every name the called tool could be. Never empty.
    pub mcp_tools: Vec<String>,
}

impl McpCandidate {
    /// The candidate for `tools` under one provider's `tool-names`, or `None`
    /// when `false` entries leave no listed tool.
    ///
    /// A listed tool the map lacks keeps its listed name, because a hook
    /// written for one provider still names the calls it covers on the other.
    pub fn covering(
        server: Option<String>,
        prefix: String,
        names: Option<&McpToolNames>,
        tools: &McpTools,
    ) -> Option<Self> {
        let mut covered: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let all = match tools {
            McpTools::All => {
                for (name, real) in names.into_iter().flatten() {
                    if let McpToolName::Real(real) = real {
                        covered.entry(real.clone()).or_default().push(name.clone());
                    }
                }
                true
            }
            McpTools::Named(listed) => {
                for name in listed {
                    let real = match names.and_then(|names| names.get(name)) {
                        Some(McpToolName::Real(real)) => real,
                        Some(McpToolName::Absent) => continue,
                        None => name,
                    };
                    covered.entry(real.clone()).or_default().push(name.clone());
                }
                false
            }
        };
        (all || !covered.is_empty()).then_some(Self {
            server,
            prefix,
            tools: covered,
            all,
        })
    }

    fn names(&self, tool_name: &str) -> Option<Vec<String>> {
        let tool = tool_name.strip_prefix(&self.prefix)?;
        match self.tools.get(tool) {
            Some(names) => Some(names.clone()),
            None => self.all.then(|| vec![tool.to_owned()]),
        }
    }
}

impl McpSelection {
    /// The value of the shim's `--mcp` option, as JSON.
    pub fn option_value(&self) -> Result<String> {
        let json = serde_json::to_string(self).context("serializing an MCP selection")?;
        // The Agents Window strips `//` and `/*` from `hooks.json`, even inside
        // strings. `is_mcp_name` keeps a slash out of every name here.
        debug_assert!(
            !json.contains('/'),
            "an MCP selection holds a slash: {json}"
        );
        Ok(json)
    }

    /// What the script learns about the call in `hook_input`, or `None` when
    /// this selection does not cover the called tool and the shim skips the
    /// script. A `host` missing from `hosts` gives `None` as well, although the
    /// shim fails there.
    ///
    /// Fails, as the shim does, when `tool_name` is missing, empty, or not a
    /// string: a skip there would turn a guard off without a sign.
    pub fn call(&self, host: ProviderName, hook_input: &Value) -> Result<Option<McpCall>> {
        // Ignores a `mcp_server_name` in Cursor's input. No call measured on
        // 3.36.4 carries one, so acting on it needs a probe first.
        let tool_name = hook_input
            .get("tool_name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .context("the hook input names no tool")?;
        let covering: Vec<(&McpCandidate, Vec<String>)> = self
            .hosts
            .get(&host)
            .into_iter()
            .flatten()
            .filter_map(|candidate| Some((candidate, candidate.names(tool_name)?)))
            .collect();
        // One host's candidates describe one declared server, so they agree on
        // its name.
        let Some((first, _)) = covering.first() else {
            return Ok(None);
        };
        let mcp_server = first.server.clone();
        let mut mcp_tools: Vec<String> =
            covering.into_iter().flat_map(|(_, names)| names).collect();
        mcp_tools.sort_unstable();
        mcp_tools.dedup();
        Ok(Some(McpCall {
            mcp_server,
            mcp_tools,
        }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CLAUDE_PREFIX: &str = "mcp__quip__";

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

    fn listed(tools: &[&str]) -> McpTools {
        McpTools::Named(tools.iter().map(|tool| (*tool).to_owned()).collect())
    }

    fn on_claude(names: Option<&McpToolNames>, tools: &McpTools) -> Option<McpCandidate> {
        McpCandidate::covering(
            Some("quip".to_owned()),
            CLAUDE_PREFIX.to_owned(),
            names,
            tools,
        )
    }

    fn on_cursor(names: Option<&McpToolNames>, tools: &McpTools) -> Option<McpCandidate> {
        McpCandidate::covering(None, "MCP:".to_owned(), names, tools)
    }

    fn selection(
        claude: impl IntoIterator<Item = McpCandidate>,
        cursor: impl IntoIterator<Item = McpCandidate>,
    ) -> McpSelection {
        McpSelection {
            hosts: BTreeMap::from([
                (ProviderName::Claude, claude.into_iter().collect()),
                (ProviderName::Cursor, cursor.into_iter().collect()),
            ]),
        }
    }

    fn call(selection: &McpSelection, host: ProviderName, tool_name: &str) -> Option<McpCall> {
        selection
            .call(host, &json!({ "tool_name": tool_name }))
            .expect("the input names a tool")
    }

    fn known_as(server: Option<&str>, tools: &[&str]) -> McpCall {
        McpCall {
            mcp_server: server.map(str::to_owned),
            mcp_tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        }
    }

    #[test]
    fn covering_resolves_each_listed_tool() {
        let names = tool_names(&[("read", Some("fetch")), ("delete", None)]);
        let candidate = on_claude(Some(&names), &listed(&["read", "delete", "unmapped"]))
            .expect("two tools are left");
        assert_eq!(
            serde_json::to_value(candidate).expect("serialize"),
            json!({
                "server": "quip",
                "prefix": CLAUDE_PREFIX,
                "tools": { "fetch": ["read"], "unmapped": ["unmapped"] },
            })
        );
    }

    #[test]
    fn covering_keeps_every_listed_name_of_one_real_tool() {
        let names = tool_names(&[("create", Some("save")), ("edit", Some("save"))]);
        let candidate =
            on_cursor(Some(&names), &listed(&["edit", "create"])).expect("one tool is left");
        assert_eq!(
            serde_json::to_value(candidate).expect("serialize"),
            json!({ "prefix": "MCP:", "tools": { "save": ["edit", "create"] } })
        );
    }

    #[test]
    fn covering_is_none_when_every_listed_tool_is_false() {
        let names = tool_names(&[("read", None), ("delete", None)]);
        assert_eq!(on_claude(Some(&names), &listed(&["read", "delete"])), None);
    }

    #[test]
    fn covering_a_whole_server_carries_the_names_its_map_holds() {
        let names = tool_names(&[("read", Some("fetch")), ("delete", None)]);
        for (names, tools) in [
            (Some(&names), json!({ "fetch": ["read"] })),
            (None, json!({})),
        ] {
            let candidate = on_claude(names, &McpTools::All).expect("a whole server is covered");
            assert_eq!(
                serde_json::to_value(candidate).expect("serialize"),
                json!({
                    "server": "quip",
                    "prefix": CLAUDE_PREFIX,
                    "tools": tools,
                    "all": true,
                })
            );
        }
    }

    #[test]
    fn call_on_cursor_has_no_server_and_needs_the_exact_tool() {
        let selection = selection(None, on_cursor(None, &listed(&["search"])));
        assert_eq!(
            call(&selection, ProviderName::Cursor, "MCP:search"),
            Some(known_as(None, &["search"]))
        );
        for other in ["MCP:search_all", "MCP:", "search", "Shell"] {
            assert_eq!(
                call(&selection, ProviderName::Cursor, other),
                None,
                "{other}"
            );
        }
    }

    #[test]
    fn call_on_cursor_joins_the_names_of_every_covering_candidate() {
        let bundled = tool_names(&[("create", Some("save")), ("edit", Some("save"))]);
        let own = tool_names(&[("create", Some("save")), ("edit", Some("update"))]);
        let tools = listed(&["edit", "create"]);
        let selection = selection(
            None,
            on_cursor(Some(&bundled), &tools)
                .into_iter()
                .chain(on_cursor(Some(&own), &tools)),
        );
        assert_eq!(
            call(&selection, ProviderName::Cursor, "MCP:save"),
            Some(known_as(None, &["create", "edit"]))
        );
        assert_eq!(
            call(&selection, ProviderName::Cursor, "MCP:update"),
            Some(known_as(None, &["edit"]))
        );
    }

    #[test]
    fn call_on_cursor_ignores_a_server_name_in_the_input() {
        let selection = selection(None, on_cursor(None, &listed(&["search"])));
        for server in ["quip", "another"] {
            let input = json!({ "tool_name": "MCP:search", "mcp_server_name": server });
            assert_eq!(
                selection
                    .call(ProviderName::Cursor, &input)
                    .expect("the input names a tool"),
                Some(known_as(None, &["search"])),
                "{server}"
            );
        }
    }

    #[test]
    fn call_on_a_host_without_candidates_is_never_covered() {
        let selection = selection(on_claude(None, &McpTools::All), None);
        for tool_name in ["MCP:search", "mcp__quip__search", "Shell"] {
            assert_eq!(
                call(&selection, ProviderName::Cursor, tool_name),
                None,
                "{tool_name}"
            );
        }
    }

    #[test]
    fn call_on_claude_names_the_server() {
        let names = tool_names(&[("read", Some("fetch"))]);
        let selection = selection(on_claude(Some(&names), &McpTools::All), None);
        for (tool_name, expected) in [
            ("mcp__quip__fetch", Some(known_as(Some("quip"), &["read"]))),
            ("mcp__quip__other", Some(known_as(Some("quip"), &["other"]))),
            ("mcp__another__fetch", None),
            ("Bash", None),
        ] {
            assert_eq!(
                call(&selection, ProviderName::Claude, tool_name),
                expected,
                "{tool_name}"
            );
        }
    }

    #[test]
    fn call_without_a_usable_tool_name_fails() {
        let selection = selection(on_claude(None, &McpTools::All), None);
        for input in [
            json!({}),
            json!({ "tool_name": null }),
            json!({ "tool_name": 5 }),
            json!({ "tool_name": "" }),
        ] {
            for host in [ProviderName::Claude, ProviderName::Cursor] {
                let err = selection
                    .call(host, &input)
                    .expect_err("an input that names no tool");
                assert!(err.to_string().contains("names no tool"), "{host:?}: {err}");
            }
        }
    }
}
