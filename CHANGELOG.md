# Changelog

## [0.9.0](https://github.com/jasnross/agentspec/compare/v0.8.0...v0.9.0) (2027-01-01)


### ⚠ BREAKING CHANGES

* **hooks:** `AdapterConfig` has a new public field, `sync_mode`, and `DegradationKind` has a new variant, `PluginHooksMayNotRun`. Code that builds the struct without `..Default::default()`, or matches the enum exhaustively, has to handle them.
* **hooks:** On Cursor, `explore` and `plan` in a hook's `matcher` no longer match a custom subagent whose name contains the word. To match one again, add a pattern beside the word, as in `explore|.*explore.*`, or `plan|^plan$` for a custom subagent named `plan`. Keep the word, because the pattern goes to Claude Code too, where it does not match the built-in `Explore` and `Plan`. Beside a pattern, Claude Code reads the whole matcher as an unanchored regular expression, so the hook also runs there for a custom subagent whose name contains the text. Claude Code puts the plugin's name in front of a subagent that a plugin ships, so `^plan$` does not match that one, and `^my-plugin:plan$` does.
* **hooks:** `Adapter::hook_command_preview` is replaced by the required `Adapter::preview_hook_entries`, which returns every entry a hook would get. `Adapter::matcher_fires` is a new required method. `matcher_keeps_entry` is removed; use `kept_matcher` or `Adapter::preview_hook_entries`.
* **hooks:** `HookFrontmatter` and `EmittedHookEntry` each have a new field, `mcp`. `Adapter` has three new required methods: `mcp_tool_matcher`, `mcp_candidates`, and `bundled_mcp_server`.
* **hooks:** The `PreToolUse`, `PostToolUse`, and `PostToolUseFailure` variants of `CanonicalInputBody` have a new field, `mcp`. `CanonicalInput::from_provider_stdin` and `from_provider_stdin_auto` take a new last parameter, `mcp`; pass `None` for an entry without an MCP selection.
* **hooks:** `Adapter` has a new required method, `spells_mcp_tool`, and `EmittedHookEntry::matched_tools` is replaced by `carried`, a list of `SettingKey`. A hook matched on a provider's own MCP name no longer compiles that name into the other provider's hook file.
* **hooks:** A Cursor hook script that used `session_id` to tell subagents' tool calls apart must use `agent_id` instead, because those calls now share the `session_id` of the conversation that started the subagent. Hooks change on the next `agentspec compile` or `agentspec sync`.
* **inspect:** In the library, `Adapter::fully_implements_canonical_output` is replaced by `Adapter::events_hiding_user_message`, which returns the events where the provider does not show the user a hook's `user_facing_message`.
* **hooks:** Denies and added context that a provider ignored now take effect, as listed above. A stop hook that always denies keeps the agent working, so it should check `stop_hook_active`. A script that prints an invalid value in a known output field, or more than one JSON value, now fails with exit code 1. In the library, `CanonicalOutput::to_provider_stdout` takes the provider's hook input as a new last parameter, `Adapter::answer_route` is a new required method, and deserializing a `CanonicalOutput` rejects an `updated_input` that is not an object.
* **hooks:** `CanonicalInputBody::Stop` and `CanonicalInputBody::SubagentStop` gain a public `stop_hook_active` field, so library code that builds or matches either variant must name it or use `..`. Hook scripts need no change.
* **hooks:** `DegradationKind` gains the `EditWriteHookNameShared` and `GrepGlobHookNameShared` variants, so an exhaustive match on it in code that uses the library must handle both.
* **hooks:** A matcher that relied on a canonical name being translated inside a group, such as `(a|shell|b)`, must use the provider's own name there. In the library, `Adapter::matcher_tool_name` is replaced by `Adapter::matcher_tool_names`, which returns every name a tool has and an empty list for none. `EmittedHookEntry` gains a `matched_tools` field, and `SettingKey` and `SettingKind` each gain a `Matcher` variant.
* **hooks:** `HookFrontmatter` gains a public `providers` field, so library code building it by struct literal must set it. The `hooks.toml` format change is additive.
* **hooks:** `hooks_canonical::CanonicalInput` gains a public `hook_id` field, so library code building it by struct literal must set it. `CanonicalInput::from_provider_stdin` and `from_provider_stdin_auto` take a new `hook_id: &str` argument; pass "" for no id.

### Features

* **hooks:** carry the invoking hook's id in the canonical hook input ([b9b115a](https://github.com/jasnross/agentspec/commit/b9b115ac4f7a68660350400844208ebffbe77085))
* **hooks:** let a hook limit which providers emit it ([218ea68](https://github.com/jasnross/agentspec/commit/218ea680f05edc2104f0df0054301b469afab655))
* **hooks:** let a hook name MCP tools once for every provider ([76d422a](https://github.com/jasnross/agentspec/commit/76d422a856d8937a589795550da0aba01661a633))
* **hooks:** let fail_closed guard pre_compact ([e5a8ebe](https://github.com/jasnross/agentspec/commit/e5a8ebe8d605f37e8cbe895a985d9063ce2f09c1))
* **hooks:** make denies and added context work on every event that supports them ([3ec736c](https://github.com/jasnross/agentspec/commit/3ec736cb8185a8ff133d30ba61585e63b45a0897))
* **hooks:** report hooks that match one of two tools sharing a Cursor name ([28538f6](https://github.com/jasnross/agentspec/commit/28538f6792ebe58dbcc9d4f559611eaeb42d60a6))
* **hooks:** report that Cursor may not run a plugin's hooks ([df0bd0e](https://github.com/jasnross/agentspec/commit/df0bd0e699ccc31331a159204b3b91dbee85d49f))
* **hooks:** show in hook test whether an MCP hook would run ([bc2ba92](https://github.com/jasnross/agentspec/commit/bc2ba92353754eb85e5a149f0a2d31149afd6c7c))
* **hooks:** tell a hook script which MCP tool it runs for ([8b2cf25](https://github.com/jasnross/agentspec/commit/8b2cf25596e70d402e9847bfdec84ced7236afc5))
* **hooks:** tell stop hooks when they already kept the agent working ([91168e2](https://github.com/jasnross/agentspec/commit/91168e22b6b5c8027ced1671fa3d0035bbeedbd0))
* **inspect:** report hook answers a provider ignores ([8431f4d](https://github.com/jasnross/agentspec/commit/8431f4d5363fb809de69b67ff24f322ae1f1d055))


### Bug Fixes

* **hooks:** compile Cursor matchers to the names its hooks see ([b4d48f3](https://github.com/jasnross/agentspec/commit/b4d48f347ee07c9c769f6d05578164320b43c907))
* **hooks:** compile subagent-type matchers to the names Cursor's hooks see ([1aa35e8](https://github.com/jasnross/agentspec/commit/1aa35e8a5038ce0e0f55c8de2f7ae672ff541e82))
* **hooks:** give Cursor subagent hooks the subagent's own ID ([8bdc5ae](https://github.com/jasnross/agentspec/commit/8bdc5ae4dbfe12c7e5486954598e76ec1fabb019))
* **hooks:** give the subagent ID correction a schema version of its own ([7a04752](https://github.com/jasnross/agentspec/commit/7a0475249eec6d1e8de31ea06a2dea3ee71c3c85))
* **hooks:** write a provider's own MCP names only for that provider ([f65d3e3](https://github.com/jasnross/agentspec/commit/f65d3e3357c73cade3074dead2f9ea7461b84c01))


### Refactoring

* **probes:** share the capture code between probe families ([7e643f0](https://github.com/jasnross/agentspec/commit/7e643f038600f3ea15e88a107b90b310b6b96a6c))
* **probes:** share the check for a shell command about to run ([a735e74](https://github.com/jasnross/agentspec/commit/a735e742e58dcaffcfb3bafdedbe5b98d2dc9dba))


### Documentation

* **hooks:** keep one full statement on stops in Cursor's Agents Window ([c047af7](https://github.com/jasnross/agentspec/commit/c047af790f94081fbd4ea1e750794c58d534cc27))
* **hooks:** make the limits of Cursor's plugin hooks clearer ([3322d5f](https://github.com/jasnross/agentspec/commit/3322d5f0db672157fd7b90f8a7a7267b3eef2376))
* **probes:** say which MCP servers Cursor turns on by itself ([51d337a](https://github.com/jasnross/agentspec/commit/51d337add6176091b6b8ba6c168f26294ca197eb))
* say to declare development tools in mise.toml ([029fb6b](https://github.com/jasnross/agentspec/commit/029fb6b08e913ad98cc9c6b42037d27146727dd1))
* **todo:** drop the hook entries tracked outside this file ([0b514d8](https://github.com/jasnross/agentspec/commit/0b514d889e4561b0b2988bf001fc5dc35ec1714b))
* **todo:** track Cursor matcher names that never fire ([213f95d](https://github.com/jasnross/agentspec/commit/213f95d16d23faf5fa302a00d8f4fb3241f1ff21))
* **todo:** track Cursor's MCP-only hook events ([f5a62c6](https://github.com/jasnross/agentspec/commit/f5a62c6a211e88348177b67c6f81ef0cecbf5bfd))
* **todo:** track stop hooks that Cursor's Agents Window skips ([9fbaf0d](https://github.com/jasnross/agentspec/commit/9fbaf0d5ee0378a3144b7e2ccdbcd7816fd715e9))
* **todo:** track two gaps in the Claude Code hook probes ([28fad71](https://github.com/jasnross/agentspec/commit/28fad71f5e921f7af455a4d9c994f4b60ae95bdb))


### Tests

* **probes:** expect one start hook per subagent in Cursor's editor window ([4b5476a](https://github.com/jasnross/agentspec/commit/4b5476a387c19dc50eff81615085825e5b03857a))
* **probes:** judge the plugin-hook sources run again after a rebase ([1ad3790](https://github.com/jasnross/agentspec/commit/1ad3790985c8756e2f88fe2ba13223c8cb80f899))
* **probes:** measure Claude Code's hook matchers on MCP tools ([a6b3c9e](https://github.com/jasnross/agentspec/commit/a6b3c9e6206c3fcab030ddfecd70e9e9b4a6461c))
* **probes:** measure how MCP calls reach Cursor's hooks ([2e0f4a6](https://github.com/jasnross/agentspec/commit/2e0f4a65ecf8e487376d4366d6a6182c887cb974))
* **probes:** measure the IDs Cursor gives subagent hooks ([1326292](https://github.com/jasnross/agentspec/commit/132629214b32419e1c3cd6c7097e566fc431c2b4))
* **probes:** measure the names Cursor gives subagent types ([2986468](https://github.com/jasnross/agentspec/commit/2986468f4a19ccc1d4725ef3e1cf02ef06a0c04b))
* **probes:** measure the tool names Cursor gives hooks ([47ad4dc](https://github.com/jasnross/agentspec/commit/47ad4dc5f9ee84e0f535c127c443aa4c0db59cfb))
* **probes:** measure what a failing PreCompact hook does ([9c0cefe](https://github.com/jasnross/agentspec/commit/9c0cefef86a3737cc09f9efe8b3e810d1bac6dc1))
* **probes:** measure what Claude Code does with hook answers ([40fb390](https://github.com/jasnross/agentspec/commit/40fb390a5f3833e5710496b623a95bd666841bcc))
* **probes:** measure what Cursor does with hook answers ([754c68d](https://github.com/jasnross/agentspec/commit/754c68d3f5421126007b06738f7fdf51e1314469))
* **probes:** measure where Cursor runs a plugin's hooks ([5ea6974](https://github.com/jasnross/agentspec/commit/5ea697431f757bf3176d2c0e1a4cf6809b462db5))
* **probes:** record Claude Code 2.1.356's hook matchers on MCP tools ([1be2a74](https://github.com/jasnross/agentspec/commit/1be2a748e6c279fdc357f654bd2395f594c80b81))
* **probes:** record how MCP calls reach Cursor's hooks on 3.36.4 ([f7bc207](https://github.com/jasnross/agentspec/commit/f7bc2076f5a241f534c4ce300ca257d77e0ba950))
* **probes:** record the hook answer probes against the merged harness ([cf228e2](https://github.com/jasnross/agentspec/commit/cf228e2b2458620abb9cbad70059f1c2db87328f))
* **probes:** record the IDs Cursor 3.36.4 gives subagent hooks ([5680d2f](https://github.com/jasnross/agentspec/commit/5680d2f2bf62fb9a3e1ed5bd0de869a3ac845259))
* **probes:** record the MCP hook probes against the merged harness ([e55b8f5](https://github.com/jasnross/agentspec/commit/e55b8f59c6231c1cfd50081b7012edaaa093409b))
* **probes:** record the names Cursor gives subagent types ([a9c6163](https://github.com/jasnross/agentspec/commit/a9c616365b2fe95b222c93980fa2c08e67e06a76))
* **probes:** record the subagent ID probe against the merged harness ([118d3b8](https://github.com/jasnross/agentspec/commit/118d3b8eaceee85b7fc063537e351d5c1e9f8f42))
* **probes:** record the tool names Cursor gives hooks on 3.36.4 ([eb5a6aa](https://github.com/jasnross/agentspec/commit/eb5a6aaa25f10c4431a5a0991cfc59552cd6edec))
* **probes:** record three Cursor probes on 3.36.19 ([8eaeece](https://github.com/jasnross/agentspec/commit/8eaeece8d989d372728c409d1117172bf20f846b))
* **probes:** record what a failing PreCompact hook does ([8910fd0](https://github.com/jasnross/agentspec/commit/8910fd09426d83a26a0cc7f6dca8c9366efa6620))
* **probes:** record what Claude Code 2.1.356 does with hook answers ([ce8ea9b](https://github.com/jasnross/agentspec/commit/ce8ea9ba5bc334957c020c68f8ed314205b95f0e))
* **probes:** record what Cursor 3.36.4 does with hook answers ([a9ea090](https://github.com/jasnross/agentspec/commit/a9ea0902d5a1e57ef4a82139f6875497121eecb5))
* **probes:** record where Cursor 3.36.19 runs a plugin's hooks ([0f7ffcc](https://github.com/jasnross/agentspec/commit/0f7ffccfeebb0cb6007817a9fcb345407888ac37))
* **probes:** run three Cursor probes in a VM ([f303701](https://github.com/jasnross/agentspec/commit/f303701d64e4ccb04eb55a6a636db1fd74be0169))


### Miscellaneous Chores

* declare cargo-deny in mise.toml ([3735f17](https://github.com/jasnross/agentspec/commit/3735f176e1a6d8074ec0cfeb9f734a33c741af0b))
* **mise:** add node ([e40d8c5](https://github.com/jasnross/agentspec/commit/e40d8c5e8b4c5a442526419b32325c836c82247d))
* **probes:** accept probes that run in a VM ([68c32ae](https://github.com/jasnross/agentspec/commit/68c32ae2150e0a3980d55d7067f50b5ecd7ea828))
* **probes:** judge, record, and sample a finished VM run ([7525dd8](https://github.com/jasnross/agentspec/commit/7525dd82314ca600e3b423cbce5fa9db87fcd49a))
* **probes:** let a probe's steps operate Cursor in a VM ([4fd6ddc](https://github.com/jasnross/agentspec/commit/4fd6ddc796eb5914cd78df9d3f81e590a8daf978))
* **probes:** run an approved list of VM probes ([406f9d1](https://github.com/jasnross/agentspec/commit/406f9d10c6d6f62bf2b4a22e66b7110c95209a8d))

## [0.8.0](https://github.com/jasnross/agentspec/compare/v0.7.0...v0.8.0) (2026-12-20)


### ⚠ BREAKING CHANGES

* **spec:** `AgentFrontmatter`, `SkillFrontmatter`, and `RuleFrontmatter` gain a public `providers` field, so library code building them by struct literal must set it. The spec format change is additive.
* **templating:** `templating::resolve_fragments`, `templating::TemplateContext`, and `Templating::build_environment` are no longer public, and `TemplateContext::from_specs` is removed. Templates render per provider through `compile::render`.
* **mcp:** `McpToolNames` maps to the new `McpToolName` enum instead of `String`; wrap existing values in `McpToolName::Real`. `real_tool_name` returns `Option<&str>`, `None` for a `false` entry. `CompileDiagnostics` gains `config_drops()`, and `ConfigDrop` is a new public type.
* **mcp:** the `Adapter` trait gains the required method `mcp_tool_names`, and `ClaudeMcpServer`, `CursorMcpServer`, and `OpenCodeMcpServer` gain a public `tool_names` field. Code implementing `Adapter` or building these structs with struct literals must add them.

### Features

* **hooks:** let a hook fail closed on Claude Code ([8ddb788](https://github.com/jasnross/agentspec/commit/8ddb788233982e338aa84f32ca9126fa90995eba))
* **mcp:** let several logical tools share one real tool ([4c384df](https://github.com/jasnross/agentspec/commit/4c384dff43696245bc99dcb83e8a78fff1fe8467))
* **mcp:** map MCP tool names per provider block ([05ebea5](https://github.com/jasnross/agentspec/commit/05ebea5b395fb824a1a1c2e51c7320a5ce553a2e))
* **mcp:** mark a tool with no equivalent as `false` in tool-names ([09aa8de](https://github.com/jasnross/agentspec/commit/09aa8de258ce36a78f11de37c6a64b85751fc1c8))
* **spec:** let agents, skills, and rules limit which providers emit them ([425d46e](https://github.com/jasnross/agentspec/commit/425d46e16201167e65ab4925ff74ff682522354b))
* **templating:** add emitted() to guard a mention of a provider-limited spec ([ecbab94](https://github.com/jasnross/agentspec/commit/ecbab94ef6d13b6f9b9b34d6f5e76436730a9758))


### Refactoring

* **probes:** accept schema 2 manifests and record the source that judged them ([498bbcf](https://github.com/jasnross/agentspec/commit/498bbcf489f5e4d13c4f7cd6a856112e0a48b268))
* **probes:** arrange every family from fixtures/&lt;variant&gt;/ ([2b887ee](https://github.com/jasnross/agentspec/commit/2b887ee30636dfd38e4db16e6a75bfb457d56843))
* **probes:** declare the manifest and record formats as pydantic models ([29f6ccc](https://github.com/jasnross/agentspec/commit/29f6ccce86b4e133282c977081970a2bacd6c84c))
* **probes:** declare the request and response bodies as pydantic models ([93e1187](https://github.com/jasnross/agentspec/commit/93e11872d435e8e61246388b11d7188b9097dfab))
* **probes:** give every family typed callables and prove them with samples ([c5d2513](https://github.com/jasnross/agentspec/commit/c5d2513e9227a133f20a6f578aefb690a9707c41))
* **probes:** judge every workspace through one path ([1be530b](https://github.com/jasnross/agentspec/commit/1be530b871c940459a1ad1deb1734d348726f64d))
* **probes:** keep jq for the expressions probe authors write ([847187b](https://github.com/jasnross/agentspec/commit/847187b1d16faf99b9165898a5d33646c585f68f))
* **probes:** make the recorder return a record and leave printing to its callers ([956deab](https://github.com/jasnross/agentspec/commit/956deabda9e7060cf73155349f104a9de0bafb7c))
* **probes:** read every manifest through the typed contract ([933ba68](https://github.com/jasnross/agentspec/commit/933ba68ea07f90b1c3e6b7d7f9effe5233f59a42))
* **probes:** read request bodies through a typed model in the gates ([e09c7be](https://github.com/jasnross/agentspec/commit/e09c7be9f7252793ccc2f568fb3bfcc1e5c02e99))
* **probes:** remove the jq evaluator and the schema 1 manifest path ([720ac28](https://github.com/jasnross/agentspec/commit/720ac28064ef0e6af25071a6666849557de169e2))
* **templating:** render validate per provider through compile's render step ([e77ee6a](https://github.com/jasnross/agentspec/commit/e77ee6a2bb0ed56df3511e9855b6aba937ffd1d4))


### Documentation

* add probe-harness follow-ups to TODO ([#52](https://github.com/jasnross/agentspec/issues/52)–[#56](https://github.com/jasnross/agentspec/issues/56)) ([fb9af86](https://github.com/jasnross/agentspec/commit/fb9af86804728131fe821db6ba3e5b3886ec67e2))
* correct remove's host-file deletion and hooks_merge's location ([069149e](https://github.com/jasnross/agentspec/commit/069149ebc7933e53ab51c3cfe8e11c63aa2eff2b))
* note that model-invoked skills apply effort on Claude Code 2.1.306 ([3e255ef](https://github.com/jasnross/agentspec/commit/3e255efb5f5f8f533716b337bbc2360b714e2e6c))
* **probes:** say where Claude Code repeats an agent's tool grant ([5c66640](https://github.com/jasnross/agentspec/commit/5c666409ba9f706f4ea8f223de47f43391a26377))
* **todo:** add templating for skill supporting files ([#71](https://github.com/jasnross/agentspec/issues/71)) ([1b30528](https://github.com/jasnross/agentspec/commit/1b3052844e8f491e3308f96651e68c5e187a6569))
* track fitting CustomProbe to per-variant fixture trees ([#57](https://github.com/jasnross/agentspec/issues/57)) ([5448dec](https://github.com/jasnross/agentspec/commit/5448dec6cd239185e52efb6d8bb2bf126330def3))


### Tests

* **probes:** account for every string a committed sample keeps ([d524612](https://github.com/jasnross/agentspec/commit/d524612ba23012a30aee7c110bae6242ca8c2296))
* **probes:** add a Claude family that reads the stream-json init event ([397aa4c](https://github.com/jasnross/agentspec/commit/397aa4c11eac56b3abc3c1d0209e2d19cc7274dc))
* **probes:** add discriminator fixtures for the billed Claude probes ([b50a7de](https://github.com/jasnross/agentspec/commit/b50a7decb982b8c629b2ca982b90001595b420b9))
* **probes:** add discriminator fixtures for the manual projection probes ([690154e](https://github.com/jasnross/agentspec/commit/690154e9f08af069a36851625231dbcdd2bd54ba))
* **probes:** add discriminator fixtures for the unattended OpenCode probes ([f9f11c8](https://github.com/jasnross/agentspec/commit/f9f11c85562d4d45c4866f00578e25af5766790d))
* **probes:** adopt claude-agent-effort's refuting capture ([de779be](https://github.com/jasnross/agentspec/commit/de779bec51ffd11bd825daf99b37842b7077aaa3))
* **probes:** build schema 2 packages throughout the harness tests ([923a19b](https://github.com/jasnross/agentspec/commit/923a19be88db98e0541530a08fce8f32c4cd0fd3))
* **probes:** confirm claude-skill-effort under its moved expectation ([b88ca3a](https://github.com/jasnross/agentspec/commit/b88ca3a263630417b3babac39a11af738b9dfd85))
* **probes:** cut samples to the text their expressions need ([58a8faf](https://github.com/jasnross/agentspec/commit/58a8faf163efa4a7890791ea9015ce5731f0f756))
* **probes:** exclude subagent requests from the effort control set ([7f3c6cc](https://github.com/jasnross/agentspec/commit/7f3c6cc9c21c496e423d773aa05a0da818e92675))
* **probes:** expect claude-skill-effort's inline arm to apply the skill's effort ([cfa870b](https://github.com/jasnross/agentspec/commit/cfa870ba290d231700e8c92d513136da8bd542ec))
* **probes:** group the harness tests by the module they exercise ([6bd4ce3](https://github.com/jasnross/agentspec/commit/6bd4ce339b67e99721a1f239a2e7d37493b8246d))
* **probes:** isolate every harness-launched run from the operator's configuration ([8a0bd1c](https://github.com/jasnross/agentspec/commit/8a0bd1ce6e309cc4d8845a916381facea6fb1679))
* **probes:** keep each sample's case through the cut ([0d280c7](https://github.com/jasnross/agentspec/commit/0d280c75932242afc380a3354e4cb057bee8ec87))
* **probes:** measure whether onFailure block stops a tool call when its hook fails ([31ed1c3](https://github.com/jasnross/agentspec/commit/31ed1c308b6658de33d68a4251115321e07f7c59))
* **probes:** measure whether OpenCode loads instruction files above the project ([1886a58](https://github.com/jasnross/agentspec/commit/1886a5859d2062f4aa6a0f3f8a5d607a7b080235))
* **probes:** measure which MCP sources a Claude run loads under each flag ([04ff5b5](https://github.com/jasnross/agentspec/commit/04ff5b5afed306ae24ab7e3a60952bdae1082644))
* **probes:** migrate claude-agent-effort to a Python assertion ([8612990](https://github.com/jasnross/agentspec/commit/8612990d8379294b39d6ee098cdd3b72c7d486a0))
* **probes:** migrate claude-background-subagent-mcp-tools to a Python assertion ([6d85720](https://github.com/jasnross/agentspec/commit/6d857201c4fe776cc04222320f665c6a35ccd396))
* **probes:** migrate claude-fork-subagent-mcp-tools to a Python assertion ([aad152e](https://github.com/jasnross/agentspec/commit/aad152e7906cdd3d3ca2c8247f3abfae069ec572))
* **probes:** migrate claude-session-start to a Python assertion ([f9f168e](https://github.com/jasnross/agentspec/commit/f9f168e3f66db9c822b9e11c271f8907f2d33605))
* **probes:** migrate claude-skill-effort to a Python assertion ([9522a5f](https://github.com/jasnross/agentspec/commit/9522a5fe623136a428d82d69eccca3da523091ab))
* **probes:** migrate claude-skill-mcp-allowed-tools to a Python assertion ([582fe5c](https://github.com/jasnross/agentspec/commit/582fe5cea4ddbc46fd589c310a27ba982c27e44b))
* **probes:** migrate claude-skill-plugin-mcp-named-tool to a Python assertion ([a27ab50](https://github.com/jasnross/agentspec/commit/a27ab50a1a69ac246c019db59b4545f66f443bf5))
* **probes:** migrate claude-subagent-mcp-resource-tools to a Python assertion ([d9c32a6](https://github.com/jasnross/agentspec/commit/d9c32a68f23fbdfe21cdb44899c01c69972f2b6a))
* **probes:** migrate claude-subagent-mcp-tools to a Python assertion ([784ca3a](https://github.com/jasnross/agentspec/commit/784ca3a61ae07cd7d1c916f4cb2fdc7d197bea31))
* **probes:** migrate claude-subagent-plugin-mcp-tools to a Python assertion ([760ab27](https://github.com/jasnross/agentspec/commit/760ab274a2cb3eecb2096b8d330bc23bc6f717f9))
* **probes:** migrate claude-subagent-tools-empty to a Python assertion ([f532fcc](https://github.com/jasnross/agentspec/commit/f532fcc2b8c734c922babdc68c723ebf21eed4b5))
* **probes:** migrate cursor-gate-19-output-json to Python callables ([7af26d1](https://github.com/jasnross/agentspec/commit/7af26d1239468885e94eba00e34b13b9bfabf475))
* **probes:** migrate cursor-gate-21-plain-stdout to Python callables ([5882816](https://github.com/jasnross/agentspec/commit/58828164b9246dea9dbdc263c9894decf98974c8))
* **probes:** migrate cursor-hook-command-argv to a Python assertion ([575f503](https://github.com/jasnross/agentspec/commit/575f5037e8ce06a1f02a47cef2260c0eb2c57fcb))
* **probes:** migrate cursor-session-start to a Python assertion ([f8708f1](https://github.com/jasnross/agentspec/commit/f8708f1a3c17fd3622d517bceff6399c78447478))
* **probes:** migrate cursor-subagent-bracket-tolerance to a Python assertion ([600ce71](https://github.com/jasnross/agentspec/commit/600ce71e075222ec0f11734891168db350153f55))
* **probes:** migrate cursor-subagent-effort to a Python assertion ([0c21737](https://github.com/jasnross/agentspec/commit/0c2173760991430e856819960778b69f5ecf30ec))
* **probes:** migrate cursor-subagent-model-options to a Python assertion ([b5f2d9a](https://github.com/jasnross/agentspec/commit/b5f2d9a9d61d1bc1a729a8037c827efc71e66af0))
* **probes:** migrate opencode-agent-mcp-resource-read to a Python assertion ([cdec35e](https://github.com/jasnross/agentspec/commit/cdec35e03980c8aa002591591a3cc50bbd621d27))
* **probes:** migrate opencode-agent-mcp-server-glob to a Python assertion ([b05d187](https://github.com/jasnross/agentspec/commit/b05d187d121113053e766751e164e7587652fd6a))
* **probes:** migrate opencode-agent-mcp-unrestricted to a Python assertion ([3228366](https://github.com/jasnross/agentspec/commit/322836698b45e72224619bf9401b47518220045f))
* **probes:** migrate opencode-agent-permission-deny-all to a Python assertion ([a3e392b](https://github.com/jasnross/agentspec/commit/a3e392bb4241dfe18131616380d251b7da30e868))
* **probes:** migrate opencode-agent-permission-external-read to a Python assertion ([43cf1c4](https://github.com/jasnross/agentspec/commit/43cf1c4ae00663124096d54b0efaa37cb3986b7a))
* **probes:** migrate opencode-agent-tools-deny-all to a Python assertion ([459f304](https://github.com/jasnross/agentspec/commit/459f304c3038ed9c99461d19a1846f62ee3e53b4))
* **probes:** migrate opencode-agent-variant to a Python assertion ([115f81a](https://github.com/jasnross/agentspec/commit/115f81a8de303d2e32dcc2224cbe74a478018738))
* **probes:** migrate opencode-command-variant to a Python assertion ([1d57e7c](https://github.com/jasnross/agentspec/commit/1d57e7caa1dadb6f3a1335ca82525108bf6d6ef6))
* **probes:** migrate opencode-skill-frontmatter-discard to a Python assertion ([71552e6](https://github.com/jasnross/agentspec/commit/71552e60c521d30ada0baeafcbdd2021ff944ab4))
* **probes:** port the Claude OTEL probes and require probe.py in every package ([4dc8b82](https://github.com/jasnross/agentspec/commit/4dc8b82e3fdfa03cca9f0d6025e7a0921b62f6a3))
* **probes:** port the manual probes to Python definitions ([40636c3](https://github.com/jasnross/agentspec/commit/40636c3e45465b1f764d10141c8dddbda2706b12))
* **probes:** port the OpenCode debug probes and settle their fixture variants ([e2c3d3f](https://github.com/jasnross/agentspec/commit/e2c3d3fd3de46f05f5944322cffd6301fcae310f))
* **probes:** port the OpenCode fake-provider probes and share the stub servers ([3fa1108](https://github.com/jasnross/agentspec/commit/3fa11086659730f98dee74639a8344ceb68cac4d))
* **probes:** port the probe harness core to Python ([f301719](https://github.com/jasnross/agentspec/commit/f3017195a7f1933393ff69db349309cf86d9bb6a))
* **probes:** prove resource-tools' all-three branch and tidy the Claude migrations ([c780e8a](https://github.com/jasnross/agentspec/commit/c780e8afeafbd36022b6e696dd8dba93cfd2ebcb))
* **probes:** re-judge the records naming a blob no ref reaches ([d8ab1f7](https://github.com/jasnross/agentspec/commit/d8ab1f7821afe3725cc2ec1e8050f7435ece2956))
* **probes:** read only the listing lines as tools a request offers ([143ca03](https://github.com/jasnross/agentspec/commit/143ca03a97acef06c1900191645ae73e839fc2ad))
* **probes:** record claude-subagent-plugin-mcp-tools under isolation ([1eb0646](https://github.com/jasnross/agentspec/commit/1eb0646483a30921fceedff1f1d00aed78c6710a))
* **probes:** record opencode-agent-variant under schema 2 ([44f11c3](https://github.com/jasnross/agentspec/commit/44f11c342ac6002009dae2507dca83557f064939))
* **probes:** record that onFailure block stops a tool call on Claude Code 2.1.306 ([8b3806e](https://github.com/jasnross/agentspec/commit/8b3806e6b336c8a4881a11c4aeb355e2bd9d937d))
* **probes:** record the Claude probes under isolation ([01c0011](https://github.com/jasnross/agentspec/commit/01c00110b13490bc42853605efe1f2a2370fe187))
* **probes:** record the measurements from the Python port's parity runs ([43ca49b](https://github.com/jasnross/agentspec/commit/43ca49b6f11b7ce192c79d0de6a42c695796e155))
* **probes:** require a committed sample for every provider model ([4e72839](https://github.com/jasnross/agentspec/commit/4e72839474bfb6bf1f216dcc776c9bd3749fe517))


### Miscellaneous Chores

* **probes:** document the Python probe harness ([67f7751](https://github.com/jasnross/agentspec/commit/67f775140a629616b97976fa201cf9e652af43ba))
* **probes:** give each probe subcommand one message prefix and exit 2 on usage errors ([f9dcffd](https://github.com/jasnross/agentspec/commit/f9dcffd6037c32acb029cd31e227dd0419eabd6a))
* **probes:** keep every run's workspace with the version and code behind it ([23dfe14](https://github.com/jasnross/agentspec/commit/23dfe1491eb66a5b7eda50b27a6c7b3a760404cd))
* **probes:** keep only the lines a search reads when reducing a sample ([261071f](https://github.com/jasnross/agentspec/commit/261071fab827d7359a7a93b73e30ff7bc07fcd66))
* **probes:** let probe sample --regenerate rewrite schema 2 results ([90cd017](https://github.com/jasnross/agentspec/commit/90cd017f64d6227e835b649f863fb15c61312024))
* **probes:** model Claude and Cursor hook payloads ([f16a5fb](https://github.com/jasnross/agentspec/commit/f16a5fbe6c5ed24cbddeddb560fc4a0e38facf26))
* **probes:** model Claude tool-result errors and add the offered-tools helper ([900843f](https://github.com/jasnross/agentspec/commit/900843f40bce410a056fce63322f15b6a1e741c9))
* **probes:** model OpenCode request tools and string message content ([617c4f3](https://github.com/jasnross/agentspec/commit/617c4f31f296ec014bbbabe52b006237af55471d))
* **probes:** pin jq to 1.8.2 for probe parity ([2e51723](https://github.com/jasnross/agentspec/commit/2e51723d3665d19a0409e49f0ec47d3bf01586ed))
* **probes:** run the harness inside a uv-locked environment ([f006acd](https://github.com/jasnross/agentspec/commit/f006acd54fb11caf64f4d46327483ae58c6f9bf1))
* **probes:** turn off OpenCode's external skill scan under isolation ([37ee507](https://github.com/jasnross/agentspec/commit/37ee507ccae69b10b5dcfa13889add53ed1f4da4))
* **todos:** add [#48](https://github.com/jasnross/agentspec/issues/48) for measuring OpenCode's automatic external_directory allows ([49d47f2](https://github.com/jasnross/agentspec/commit/49d47f238af87e720540d562405010c031ffa759))
* **todos:** add [#49](https://github.com/jasnross/agentspec/issues/49) for removing the probe harness's jq dependency ([3216350](https://github.com/jasnross/agentspec/commit/32163504bc9a34fc8350d21d7a48f2709273507a))
* **todos:** add [#51](https://github.com/jasnross/agentspec/issues/51) for the fate of jq-projection probe records ([38ab6ea](https://github.com/jasnross/agentspec/commit/38ab6ea94d164a3f779682b5bfd6a2a95e415fb5))
* **todos:** restate cited reasoning in place and drop finished entries ([2af94ed](https://github.com/jasnross/agentspec/commit/2af94edc94cd37e45df4462336fa5ddd3ae5c1c6))

## [0.7.0](https://github.com/jasnross/agentspec/compare/v0.6.0...v0.7.0) (2026-10-04)


### ⚠ BREAKING CHANGES

* **templating:** Adapter gains the required method body_mcp_tool_name.
* **opencode:** DegradationKind gains McpServerGlobOverMatch, which agentspec inspect reports whenever an agent grants a whole server, because OpenCode's <server>_* also matches tools of any server or custom tool named <server>_...
* **opencode:** restricted OpenCode agents that declare `read` lose the MCP resource access they had. OpenCode still offers its three resource tools to them and refuses every call, which agentspec inspect reports through the new
* library API additions that break exhaustive construction or matching: Declarations gains a pub `mcp` field, CapabilitiesFrontmatter gains a pub `mcp` field, SettingKey gains Mcp(String) and SettingKind gains Mcp, and CompileCtx gains a required `mcp_servers` field.
* **validate:** a spec whose capabilities.tools lists a tool more than once now fails validation, and so fails compile and sync. Remove the repeated entry to fix it.
* Specs::validate and validate_semantics take &Declarations instead of &ProviderPresetsMap. ValidatedSpecs::presets() is replaced by ValidatedSpecs::declarations(). Adapter::validate_declarations is a new required trait method with no default body. ProviderPresets::validate and
* **opencode:** Generated OpenCode agent files change.
    - OpenCode agents that declare `capabilities.tools` get a `permission`
      map instead of a `tools` map, and no longer receive MCP, `lsp`, or
      custom tools.
    - Those agents are asked before touching paths outside the project,
      overriding OpenCode's automatic allows for tmp and skill directories
      and any user-level `external_directory` rules.
    - OpenCode agents that declare no tools now receive every built-in
      instead of none.

### Features

* **claude:** write MCP grants into agent tools and skill allowed-tools ([fc11f10](https://github.com/jasnross/agentspec/commit/fc11f10895df2796bd87505e65f36d8015ed0c22))
* declare MCP servers and accept MCP grants in specs ([51df8b9](https://github.com/jasnross/agentspec/commit/51df8b9f11d8c015ca1f562d85d355b8a25cb798))
* **opencode:** write MCP grants into agent permission maps ([f261823](https://github.com/jasnross/agentspec/commit/f26182380b830a6924be6454934c97d9a06c5398))
* **templating:** expose agent_invocable on skill entries in the specs variable ([eee340f](https://github.com/jasnross/agentspec/commit/eee340f883a08f2ed782223877076ce81a9e746a))
* **templating:** name MCP tools in spec bodies with mcp_tool() ([df7efe7](https://github.com/jasnross/agentspec/commit/df7efe77747d934be8a78fcc07ff9c56eb912634))
* **validate:** reject a capabilities.tools list that names a tool twice ([f77f907](https://github.com/jasnross/agentspec/commit/f77f907414e5fd7f0240a5bff9707df70160d798))


### Bug Fixes

* **opencode:** withhold MCP resources from agents that declare read ([8497bff](https://github.com/jasnross/agentspec/commit/8497bfff90522ee25306f9d0850f0a2e259cc690))
* **opencode:** write declared tools as a deny-all-first permission map and omit it when none is declared ([588f2b1](https://github.com/jasnross/agentspec/commit/588f2b1176cdfc3c7537076844d2fef62bc2c40e))


### Refactoring

* validate provider config blocks in their adapters ([bda25a7](https://github.com/jasnross/agentspec/commit/bda25a7591dd6cf20f14c8d7537f37d0e1d587cf))


### Documentation

* describe deployment scenarios and keep runtime checks off the compiling machine ([e1c9c0e](https://github.com/jasnross/agentspec/commit/e1c9c0e0d184ed5a90cfc2c1877da4cea45f0c30))
* **rules:** allow config types to name providers while keeping block interpretation in adapters ([514ae1f](https://github.com/jasnross/agentspec/commit/514ae1f1135b249a48be3ccb1c4339ff663a6694))


### Tests

* **pipeline:** make the missing-spec reference test reach template rendering ([ec1b954](https://github.com/jasnross/agentspec/commit/ec1b954626779133a639278d6a817ff62e1d7926))
* **probes:** measure Claude skill allowed-tools pre-approval for a named plugin MCP tool ([02bb5d6](https://github.com/jasnross/agentspec/commit/02bb5d6a8df6aae25f4857e5c9fa2192e7de3edd))
* **probes:** measure Claude skill allowed-tools pre-approval for MCP spellings ([42e45f3](https://github.com/jasnross/agentspec/commit/42e45f3b6679326b184279cb80fe3c019d7edda5))
* **probes:** measure Claude subagent grants for plugin-bundled MCP servers ([232c58b](https://github.com/jasnross/agentspec/commit/232c58b6be31f4fe6ed14d3cb58be25ee1e87fa1))
* **probes:** measure MCP tools offered to a restricted Claude background subagent ([00636e4](https://github.com/jasnross/agentspec/commit/00636e44d6f93c63d90ef3aa395e5767299605b4))
* **probes:** measure MCP tools offered to a restricted Claude subagent under fork mode ([6c03e30](https://github.com/jasnross/agentspec/commit/6c03e30c70b3572437225cef96a8d52dbdf3c6e6))
* **probes:** measure OpenCode MCP resource calls under a read pattern map ([3a4074b](https://github.com/jasnross/agentspec/commit/3a4074b45d331b0011506a48eff654f9a89b98d1))
* **probes:** measure OpenCode outside-the-project reads under a deny-all permission map ([28ea02f](https://github.com/jasnross/agentspec/commit/28ea02f20b11820dcce9dbc69db92d75728fe328))
* **probes:** measure OpenCode tool maps that deny all before allowing an MCP tool ([521e5d2](https://github.com/jasnross/agentspec/commit/521e5d2e37722d24a2b56460726b4042618ddc20))
* **probes:** measure OpenCode tools offered under a permission map that leads with deny-all ([a27ae07](https://github.com/jasnross/agentspec/commit/a27ae07e60499064c546a7640f22ffdf85608909))
* **probes:** measure the tools a Claude subagent with an empty tools list receives ([30d48b8](https://github.com/jasnross/agentspec/commit/30d48b8cbe35885eb56a7ad6e02afb21858639d0))
* **probes:** measure what an OpenCode whole-server permission allow offers ([fdf4dfb](https://github.com/jasnross/agentspec/commit/fdf4dfb6674b9a3260374caa977a233cfe8a9797))
* **probes:** measure whether an OpenCode agent with no permission map is offered MCP tools ([5737f29](https://github.com/jasnross/agentspec/commit/5737f29d18092d80f68aecc9feafa3c20f8f17bf))
* **probes:** measure which MCP resource tools a restricted Claude subagent receives ([ce6e86a](https://github.com/jasnross/agentspec/commit/ce6e86a8b4696a085971d1e79e3abfae93e1f620))
* **probes:** measure which MCP tools a Claude subagent receives per tools spelling ([c949491](https://github.com/jasnross/agentspec/commit/c949491cd3baa2877987d5634130822b0d047d05))
* **probes:** record confirmed runs against Claude Code 2.1.287 and opencode 1.18.34 ([175c06a](https://github.com/jasnross/agentspec/commit/175c06aa08d696bef05953f9607c1312bb582a17))
* **templating:** pass mcp_servers in the agent_invocable fragment tests ([216a36e](https://github.com/jasnross/agentspec/commit/216a36eac6b6c161f5a74050a8f74ea57353a157))


### Miscellaneous Chores

* **ci:** move Node 20 actions to their Node 24 releases ([7e76bae](https://github.com/jasnross/agentspec/commit/7e76baef4a28ecc0bb1e57d40c45df8af00715b7))
* **just:** deny clippy warnings in just lint to match CI ([2605e21](https://github.com/jasnross/agentspec/commit/2605e21905ebf4b7628c0ad29b4e489d46562aae))
* pin the Rust toolchain to 1.98.1 ([8387194](https://github.com/jasnross/agentspec/commit/838719427437dfd5455b9f783b11523727e200f9))
* **todos:** add [#46](https://github.com/jasnross/agentspec/issues/46) for checking body tool references against declarations ([6fdd839](https://github.com/jasnross/agentspec/commit/6fdd8392844b6e11d1b71057b3ea6594ff20fb09))
* **todos:** add OpenCode MCP tool allowlist gap ([f4d1506](https://github.com/jasnross/agentspec/commit/f4d1506b8c6bac8d6b2270f9603b03166bbda4c6))
* **todos:** list the MCP degradation kinds in [#23](https://github.com/jasnross/agentspec/issues/23) and add [#47](https://github.com/jasnross/agentspec/issues/47) for the OpenCode .env prompt ([7be371d](https://github.com/jasnross/agentspec/commit/7be371d4d539b2d1a9e554bc178b112321d6c15c))
* **todos:** remove done items ([7935590](https://github.com/jasnross/agentspec/commit/79355903586bbfeb589415a0124b4a86d793389c))

## [0.6.0](https://github.com/jasnross/agentspec/compare/v0.5.0...v0.6.0) (2026-09-24)


### ⚠ BREAKING CHANGES

* **templating:** Two reversals in how include paths resolve. A symlink reached by `{% include %}` or `{% extends %}` now resolves to its target wherever that target lives, rather than being refused for leaving the include root. And an absolute include path is now an error rather than a silent miss — such an include contributed nothing to compiled output before, so a spec set carrying one was already producing something its author did not intend, but it now fails the build and must be rewritten as a relative path, a symlink, or an `extra_include_dirs` prefix.
* `IgnoredPath` loses its `pruned` field, so a consumer reading it no longer compiles, and `LoadReport` gains a private field. `--verbose` drops the `(N pruned subtrees)` parenthetical and the `, pruned` suffix, and now lists plain files under `skills/` and ignored roots that do not exist. A spec tree whose `hooks.toml` declares an ignored script exits non-zero where it previously exited 0 — remove the pattern or remove the hook entry.
* A symlinked .md spec under agents/ or rules/, or a symlinked skill directory under skills/, now loads instead of being silently ignored, so a spec tree containing one emits specs it did not before. A dangling symlink under the spec tree is now a compile-time error rather than a silent skip.
* `CompileDiagnostics` gains a `losses` channel. `DegradationKind` loses `HooksUnsupported` and `PathScopedRulesUnsupported`, and `Degradation` loses `for_spec`. `Adapter` loses `emits_hooks` and `supports_path_scoped_rules`; the session-start parity gate reads `carriable(FileKind::Hooks)` instead.
* `Adapter::carriable` is a new required trait method with no default body, so every external `Adapter` implementation must supply its table. `GeneratedFile` gains a public `spec_id` field and `AdapterOutput` gains a public `deliveries` field, so struct-literal construction of either must supply them.

### Features

* add `agentspec inspect` and move the loss report off the default run ([6300f76](https://github.com/jasnross/agentspec/commit/6300f76c03fb5c1a842ea28f97d90505c71aaff3))
* decide `[spec].ignore` membership before resolving anything ([8466e74](https://github.com/jasnross/agentspec/commit/8466e7404b1c3364c18a7ee4fcfde7feaebd294e))
* derive dropped values by subtraction instead of adapter assertion ([bfe9987](https://github.com/jasnross/agentspec/commit/bfe998737492fa6eea758e5dd24dadcc912947d3))
* follow symlinks in every spec load walk ([2df4981](https://github.com/jasnross/agentspec/commit/2df4981eef8c03821dbced6228387afef1e69bcd))
* record what each adapter delivers into generated files ([3542fad](https://github.com/jasnross/agentspec/commit/3542fad0302f87e306ba39957b0e3265d8835777))
* **templating:** resolve includes through symlinks, and name every refusal ([37497ea](https://github.com/jasnross/agentspec/commit/37497ea84aa9a1eacf7b09a402d31dff17c9405a))
* **templating:** resolve the extra include dir collision gate through symlinks ([680ff2b](https://github.com/jasnross/agentspec/commit/680ff2b203fbce6b79079c83a59bdacb776ce12c))


### Refactoring

* **specs:** collapse the twin markdown loaders into one generic ([896c7d1](https://github.com/jasnross/agentspec/commit/896c7d1d6b735ef9b38ffc01ded7aec2949b9a95))
* **symlink:** move the load stage's symlink helpers into src/symlink.rs ([82032f3](https://github.com/jasnross/agentspec/commit/82032f3f29d15d492c3d7d2fbe0eb43aa1b5e159))


### Documentation

* **readme:** correct stale claims and document missing surface ([7fd1f96](https://github.com/jasnross/agentspec/commit/7fd1f9673038376fdc92906e5dcd1d9ebbf9f32c))


### Miscellaneous Chores

* add TODO.md to .prettierignore ([59eb0aa](https://github.com/jasnross/agentspec/commit/59eb0aa7e8e061acc97116295457542d24c1eb5f))
* migrate TODO.md to new format ([a1c5fa0](https://github.com/jasnross/agentspec/commit/a1c5fa07d7b1f118e2be04812225c11dca26ecd0))
* **mise:** add rust-analyzer ([74a43eb](https://github.com/jasnross/agentspec/commit/74a43ebd8df0f8c1c39f4910a44a4bd16689bdfe))
* **todos:** capture the compile/inspect setup duplication ([4002b5d](https://github.com/jasnross/agentspec/commit/4002b5d43834eda16a24a2e703929067b7f4c04b))
* **todos:** drop the completed hook-args and warnings-system entries ([eab6c29](https://github.com/jasnross/agentspec/commit/eab6c291f994caacd6f2cbef2504d47c5888d37f))
* **todos:** drop the completed ignore-prune-first entry ([cd75a04](https://github.com/jasnross/agentspec/commit/cd75a04f39d4ae29448ad18e698eac0fd8adb31d))

## [0.5.0](https://github.com/jasnross/agentspec/compare/v0.4.0...v0.5.0) (2026-09-01)


### ⚠ BREAKING CHANGES

* **presets:** library signatures changed. `compile::run` no longer takes `presets` (it reads them from `ValidatedSpecs`); `Specs::validate` and `validate_semantics` take a `config_path`. `CursorPreset` gains `params`, and `AgentspecConfig` gains `config_file`, so struct-literal construction of either must be updated.
* **presets:** A Cursor preset's `model` carrying hand-written bracket options is now rejected. Move each option to its named field:
* **opencode:** OpenCode skill files no longer carry `model:`, `variant:`, or `tools:`. Anything reading those generated files expecting a `tools:` block will not find one. OpenCode itself never surfaced them.
* **opencode:** OpenCode command files now carry a `variant:` key when the spec's preset sets one. A consumer who worked around the drop by hand-editing generated commands should remove the workaround.
* **compile:** `CompileWarning` and `SkippedHook` are removed from the library crate's public API, replaced by `Degradation`, `DegradationKind`, `Presentation`, and `ParityWarning`. `CompileDiagnostics::skipped_hooks` and `::warnings` were public fields and are now private behind the `degradations()` and `parity()` accessors. `AdapterOutput` gains a required `degradations` field, so out-of-tree adapter implementations must construct it.
* **templating:** Fragment includes must add "fragments/" prefix ({% include "shared.md" %} → {% include "fragments/shared.md" %}). extra_fragment_dirs config is replaced by extra_include_dirs with { name, path } entries.
* **sync:** `--dest` no longer implies `--mode=plugin`. Existing invocations of `agentspec sync --dest <path>` must add `--mode plugin`.

### Features

* **cli:** add `agentspec prune` command for orphaned entry cleanup ([24cd210](https://github.com/jasnross/agentspec/commit/24cd2107fe551fce1844dea6981578c7f53b9919))
* **cli:** add global --config flag for explicit config file selection ([3d1eb32](https://github.com/jasnross/agentspec/commit/3d1eb3207d8b06bd62fef67da391799105c675a2))
* **hooks:** add args to hooks.toml entries ([4f05fd2](https://github.com/jasnross/agentspec/commit/4f05fd2018cc54868f13e25a894ce8d37e1e77da))
* **hooks:** reproduce parameterized invocations in hook test ([82f8fbf](https://github.com/jasnross/agentspec/commit/82f8fbfafa6739057e56e33e27dde28bcdd01dbf))
* **presets:** add Claude effort to execution presets ([f1e67d4](https://github.com/jasnross/agentspec/commit/f1e67d48e9fc78e856c8dcdba37008a21765749f))
* **presets:** add Cursor model options to execution presets ([5e8cd9a](https://github.com/jasnross/agentspec/commit/5e8cd9a9f133ccc8a200e86ababf3dfaf1e539e8))
* **presets:** add Cursor params escape hatch and harden preset validation ([369d451](https://github.com/jasnross/agentspec/commit/369d4517292d1174d877a1eb76499fbc44680f2c))
* **remove:** thread --verbose to surface destinations with no manifest ([e0e8a72](https://github.com/jasnross/agentspec/commit/e0e8a72c1eff00ec5439a327571938b9064da398))
* **sync:** decouple dir from mode, allowing project-mode dest overrides ([e1961c2](https://github.com/jasnross/agentspec/commit/e1961c290ec2f0246dfb666d1c940cfd57d92fa3))
* **templating:** add required block support and template documentation ([34cf1fe](https://github.com/jasnross/agentspec/commit/34cf1fe63a0ca59f493696bc341aadfcb379083f))
* **templating:** add template inheritance via MiniJinja {% extends %} ([7585ee9](https://github.com/jasnross/agentspec/commit/7585ee914205605d9b26bb2c4350430d76b1cf18))
* **templating:** add unrecognized-slot validation for template inheritance ([8f11207](https://github.com/jasnross/agentspec/commit/8f112077809b4914968238f55f4c336e4ee14870))
* **templating:** replace eager fragment loading with spec-relative lazy loader ([68323c9](https://github.com/jasnross/agentspec/commit/68323c936dea0d6b429606c2b770a88d6ff224cc))


### Bug Fixes

* **claude:** remove TaskStop from Tasks tool fan-out ([e247147](https://github.com/jasnross/agentspec/commit/e2471477ee0508691b8d88c80ee60c953082664f))
* **opencode:** emit `variant` on generated command frontmatter ([7fd7d27](https://github.com/jasnross/agentspec/commit/7fd7d2786687aa79f050d267cda608ccf3d3993c))
* **opencode:** stop emitting frontmatter keys OpenCode discards on skills ([f14be60](https://github.com/jasnross/agentspec/commit/f14be60b14e60f510e0d16939d315565cfcbd3e2))
* **templating:** harden include resolution and template validation ([208f5f8](https://github.com/jasnross/agentspec/commit/208f5f80addc0b13140f6833ae403c81b7371cc8))


### Refactoring

* **compile:** originate degradation warnings in adapters ([2d063b1](https://github.com/jasnross/agentspec/commit/2d063b198fd45d97e6f6c93bdaa6d51c50c02b0d))
* **hooks:** forward positional arguments through the shim ([00683f6](https://github.com/jasnross/agentspec/commit/00683f68085c751c850e25390c2f9ea6d3e21244))
* **plan:** split ConfigPatch into ForwardPatch + ReversePatch ([877ba9c](https://github.com/jasnross/agentspec/commit/877ba9c4765c874807426e6bb67ef0d68b96f93e))
* **probes:** extract freshness derivation into a shared lib ([75d79b1](https://github.com/jasnross/agentspec/commit/75d79b1c6eecd8d87e6a913c84ba65b00726a4f4))
* **probes:** remove the capture resume path and its run stamp ([d70db8e](https://github.com/jasnross/agentspec/commit/d70db8ee0edf81da5b0e61eef51ae79232ccfe7e))
* **probes:** retire the two packages that never measured anything ([059595c](https://github.com/jasnross/agentspec/commit/059595c25d751e41b0e3a6bb0af50012ac44e81b))
* **probes:** split the three legacy packages into six ([27d311d](https://github.com/jasnross/agentspec/commit/27d311dc97584017417a9ab9e84501aca3a16f0b))


### Documentation

* anchor citations to symbols instead of line numbers ([1421522](https://github.com/jasnross/agentspec/commit/1421522d0dda6cea4157db96a811319ea00002d2))
* document typed-fields-over-passthrough design principle ([4da6418](https://github.com/jasnross/agentspec/commit/4da6418fc792423aa8023d7761101a8b8a0cece3))
* **hooks-canonical:** correct the Cursor agent_message claim ([3cf6ea3](https://github.com/jasnross/agentspec/commit/3cf6ea348281c273559b60090768a0f72befa8cb))
* **hooks:** publish the shim argv contract ([10aeaba](https://github.com/jasnross/agentspec/commit/10aeaba84832d0692e6a021442deba12267732ce))
* point degradation-refactor references at their archived paths ([3a0105a](https://github.com/jasnross/agentspec/commit/3a0105a2b860f0f0405351d91356a2c3741b563f))
* **probes:** correct depth vocabulary and sharpen probe diagnostics ([b41324c](https://github.com/jasnross/agentspec/commit/b41324cffa6bac6f42307539806cd772dd8d9eae))
* **probes:** make the records usable from a future feature conversation ([d5b62ab](https://github.com/jasnross/agentspec/commit/d5b62ab3847ebf09cf702234bb09b241f949b945))
* **probes:** reconcile in-repo claims against the Set 0 records ([9702944](https://github.com/jasnross/agentspec/commit/9702944f5945b74694903cd70c37debd69190c1b))
* **probes:** record that Cursor's `context` oracle no longer blocks Set 2 ([fbd2a20](https://github.com/jasnross/agentspec/commit/fbd2a20abc4835080280fab7e854c36e6091a719))
* **probes:** record the unmeasurable Cursor context option ([db63eb1](https://github.com/jasnross/agentspec/commit/db63eb1a0d903528c878b697b03cc9a9476a6231))
* **probes:** reframe probe guidance as a reference, not a citation rule ([af8c923](https://github.com/jasnross/agentspec/commit/af8c923b62fb3888ae7b011d89c7a558158eef1d))
* **provider-verification:** add provider rendering verification doc ([da05765](https://github.com/jasnross/agentspec/commit/da05765505245f7c9937af6bfcd810f407f3e4fd))
* **provider-verification:** record OpenCode skill probe results ([54c2160](https://github.com/jasnross/agentspec/commit/54c21600f27deefdfe6c43abaa55213f1a34d94b))
* re-point citations after the degradation refactor ([1a84abd](https://github.com/jasnross/agentspec/commit/1a84abd3eaee02ff295a1f2bd5a4add58b757e73))
* **readme:** record that OpenCode drops a variant on model mismatch ([7caba90](https://github.com/jasnross/agentspec/commit/7caba90f65e52e3cc8f3723b5a6e1e8c9c5d5ea4))
* record the open question on PROBE_FIXTURE reachability ([4b83a33](https://github.com/jasnross/agentspec/commit/4b83a336b89d2b0b0c2a7ed1f726d7a77224b0a9))
* replace provider-verification.md with the probe packages ([b3d5fcd](https://github.com/jasnross/agentspec/commit/b3d5fcdef2072ba3559e7963925bb668d10a54f2))
* rule probe-harness changes out of the semver signal ([6addf00](https://github.com/jasnross/agentspec/commit/6addf001e0090e94e2b9bf6879ed9336df67ba23))
* **templating:** improve inheritance documentation and add follow-up TODOs ([5dd8924](https://github.com/jasnross/agentspec/commit/5dd89241d3a8f25fc3ff2ccee3022e407ec0399b))
* **todo:** add dry-run mode for the probe harness ([c3fa804](https://github.com/jasnross/agentspec/commit/c3fa804590a01a1729a9b874a07c218c308f9e86))
* **todo:** add OpenCode tool-id mapping verification follow-up ([7afeb31](https://github.com/jasnross/agentspec/commit/7afeb3118907f7343a891bcf4bcf73c177204c1e))
* **todo:** add the driver vocabulary and delegated-subagent items ([195468e](https://github.com/jasnross/agentspec/commit/195468e47145b7c48d0b28a4448bdad484185601))
* **todo:** file the unmeasured typed-slash cell and close [#11](https://github.com/jasnross/agentspec/issues/11) ([5ee18ec](https://github.com/jasnross/agentspec/commit/5ee18ec59336e697984c6b912f1d4331d89f32c7))
* **todo:** replace the proxy oracle plan in [#11](https://github.com/jasnross/agentspec/issues/11) with the settled OTEL sink ([4192303](https://github.com/jasnross/agentspec/commit/41923033e7968f16e5e6212ef3426316c39f8ca6))
* **todo:** report the --agent effort contradiction upstream ([e2a1ade](https://github.com/jasnross/agentspec/commit/e2a1adeb0b83f7abe52534179be7cb37d65bd782))


### Tests

* **compile:** pin stderr diagnostic order and cardinality ([a84cebd](https://github.com/jasnross/agentspec/commit/a84cebd7af0026ecf969f390ebd96719a7db94cc))
* **probes:** add the human-driven Cursor subagent-effort probe ([10fd2d2](https://github.com/jasnross/agentspec/commit/10fd2d28af62dad1e2588e5263367959d03f158b))
* **probes:** add the OpenCode agent-variant probe ([80cb565](https://github.com/jasnross/agentspec/commit/80cb5654c192d40dc04b8d17cba9c41a631b6b92))
* **probes:** gate the options-implies-human-judge correspondence ([db44daf](https://github.com/jasnross/agentspec/commit/db44daf6310afa23b251e94ebffcd1c4b232951f))
* **probes:** measure Claude agent effort at the outbound request ([fa42999](https://github.com/jasnross/agentspec/commit/fa42999a6c96353ccff9692f471d32924a2ac618))
* **probes:** measure Claude skill effort at the outbound request ([aa43c3d](https://github.com/jasnross/agentspec/commit/aa43c3d7010492326c01c116cbe3584bee66556a))
* **probes:** measure Cursor's comma-separated bracket options ([d8f50dc](https://github.com/jasnross/agentspec/commit/d8f50dcab54fe4352cf8ecd3491af37719c1e94b))
* **probes:** measure how Cursor parses a hooks.json command string ([3ac3f3e](https://github.com/jasnross/agentspec/commit/3ac3f3ee27275571000909a8a921538494395075))
* **probes:** measure OpenCode's command variant acceptance ([242bc64](https://github.com/jasnross/agentspec/commit/242bc64b3fe3b53fb5abbde23ad352af3c540e2d))
* **probes:** measure OpenCode's skill frontmatter discard ([885d25c](https://github.com/jasnross/agentspec/commit/885d25cefe41600fede2b1600573d6b80662a2c2))
* **probes:** measure that a Cursor bracket carrying context costs effort nothing ([fb65bce](https://github.com/jasnross/agentspec/commit/fb65bce165005d63a21e538644420b1a1e4c71ae))
* **probes:** move the capture apparatus outside the opened workspace ([3dba3fe](https://github.com/jasnross/agentspec/commit/3dba3fed33693b0509760ab7ee685416babbf0f6))
* **probes:** re-measure opencode-agent-variant at 1.18.21 ([9c1aa5a](https://github.com/jasnross/agentspec/commit/9c1aa5abff842d2ef26d230af8c97af1414fd3df))
* **probes:** reconfirm gate-19 under the corrected expected ([fa8b6c0](https://github.com/jasnross/agentspec/commit/fa8b6c0ff9351c7d3c46d82b634e7f7849ba61c8))
* **probes:** reconfirm subagent effort on the post-removal apparatus ([c8fe339](https://github.com/jasnross/agentspec/commit/c8fe33926df643450bb2c37331b127bf852bff5a))
* **probes:** record claude session-start, claude skill-effort, and opencode agent-variant results ([75a9c17](https://github.com/jasnross/agentspec/commit/75a9c170017facfe8d2205bdf685fceadbb97850))
* **probes:** record the provider verification baseline ([db5a18f](https://github.com/jasnross/agentspec/commit/db5a18fbad3cfe47aae66cd03a03d4acdfefb1cf))
* **probes:** remove a wall-clock race from the option-status tests ([6b7953b](https://github.com/jasnross/agentspec/commit/6b7953bfc1b4658a91d345957d244ba2f9254831))
* **probes:** strengthen the session-start and gate-19 assertions ([54ee2d1](https://github.com/jasnross/agentspec/commit/54ee2d163ba02c0d145d474e818a24e988006dbc))


### Miscellaneous Chores

* **ci:** authenticate release automation with a GitHub App ([071c3b1](https://github.com/jasnross/agentspec/commit/071c3b18fb697ad3ebd652050df4373a9a6659d1))
* **probes:** add probe harness contract and shared shell ([193feac](https://github.com/jasnross/agentspec/commit/193feac710afedaa880a9226c99c12889116d637))
* **probes:** add probe recipes, status reporting, and shell gates ([92bc705](https://github.com/jasnross/agentspec/commit/92bc7056c14ac4fa3d3ba06fc91dc6be3914054b))
* **probes:** add record.sh --dry-run to verify wiring without writing a record ([ac78bcd](https://github.com/jasnross/agentspec/commit/ac78bcda8e7e7e8a2c2e2abab548dbe336c9f400))
* **probes:** authorize probe-run by driver set ([ff38655](https://github.com/jasnross/agentspec/commit/ff386551561389e0855dcd30c2986d6a4f77d394))
* **probes:** narrow the manifest's option status and depth enums ([4619e0c](https://github.com/jasnross/agentspec/commit/4619e0cdc4143d23d30409b30995ea96baf2b35e))
* **probes:** rebuild driver as a scheduling enum ([2437809](https://github.com/jasnross/agentspec/commit/243780986d29ab20dffd00cc0aebce238c60e010))
* remove completed TODO items ([3d92bcb](https://github.com/jasnross/agentspec/commit/3d92bcbc70e5ea8591c7da04696094d6f7bcb9aa))
* remove completed TODOs ([#2](https://github.com/jasnross/agentspec/issues/2) config flag, [#7](https://github.com/jasnross/agentspec/issues/7) remove verbose) ([06f4288](https://github.com/jasnross/agentspec/commit/06f42885bbd0a549ff016fb3622fe102a5338984))
* **todos:** capture hook args and provider budget validation follow-ups ([4ad7ce2](https://github.com/jasnross/agentspec/commit/4ad7ce2ef83d0cb740ab213dcc3212f7f60deae2))
* **todos:** capture Set 2 review follow-ups ([6227f7b](https://github.com/jasnross/agentspec/commit/6227f7b99d2b0383332c5cf4a3cd7ef4fb4fd31e))
* **todos:** capture warnings-system reevaluation ([c789b0d](https://github.com/jasnross/agentspec/commit/c789b0d6aa046f11b6247b7e4c7720afc641f702))


### Styles

* keep the template block examples on one line ([11412bd](https://github.com/jasnross/agentspec/commit/11412bddb391f75696be9b803123d0b2d4fb9246))
* normalize emphasis markers in TODO.md ([7b9edfe](https://github.com/jasnross/agentspec/commit/7b9edfeec10a1174ec422f8ae2fe06ed2c086e70))
* **todo:** normalize emphasis markers in item 19 ([89f549b](https://github.com/jasnross/agentspec/commit/89f549b6815ecbe6e0a688a64503f2dabd06162f))

## [0.4.0](https://github.com/jasnross/agentspec/compare/v0.3.0...v0.4.0) (2026-05-22)


### ⚠ BREAKING CHANGES

* **validate:** `SemanticError` renamed to `ValidationError` in the public `validate` module.
* **spec:** spec files using `tools: [bash]` and templates using `{{ tool("bash") }}` must update to `shell`. Compiled output is unchanged — adapters continue emitting provider-specific names (Claude "Bash", Cursor "Run shell commands", OpenCode "bash").
* **plugin:** `plugin-author` now requires an inline table (`plugin-author = { name = "...", email = "..." }`) instead of a bare string. The `email` field is optional.
* **spec:** `hooks.toml` entries must now use `events = ["..."]` (array) instead of `event = "..."`. A hook can now list multiple events and will emit one provider entry per event. Validation rejects an empty list, duplicates within the list, and matchers paired with non-tool events (reporting each offending event by name).
* **sync:** \`mode = "path"\` no longer parses — migrate to \`mode = "plugin"\` and set \`plugin-name = "<id>"\`. Cursor hook commands now use \`\${CURSOR_PLUGIN_ROOT}\` instead of \`\${CLAUDE_PLUGIN_ROOT}\`; hook scripts that hardcode the Claude name need to reference Cursor's env var on Cursor (or use \`"\${CLAUDE_PLUGIN_ROOT:-\$CURSOR_PLUGIN_ROOT}"\` for provider-neutral scripts).
* **adapters:** collapse ProviderAdapter+HookAdapter into single Adapter trait
* **spec:** removes NormalizedSpec, NormalizedSpecs, NormalizedAgentSpec, NormalizedSkillSpec, NormalizedRuleSpec, NormalizedHookSpec, and their *Frontmatter mirrors from the agentspec library crate's public API. ProviderAdapter::adapt, ProviderAdapter::model_facing_name, and HookAdapter::synthesize_hooks now take Spec/&Spec/&[&HookSpec] instead of the Normalized* variants. Specs::normalize is gone; advance directly via Specs::validate.
* **plan:** agentspec::plan::{FileWrite, WriteMode, WritePlan} are removed from the library API. The replacements are CleanSlateWrite, ManifestTrackedWrite, RemoveWrite, CompilePlan, SyncPlan, and RemovePlan. The agentspec binary is the only known external consumer today and updates in this same commit; pre-1.0 status means no stability guarantee to preserve. Plan: thoughts/plans/2026-05-07-filewrite-typestate-refactor.md

### Features

* **claude:** fan out Subagent to Agent + SendMessage ([759e050](https://github.com/jasnross/agentspec/commit/759e05072a03c854d6896f172d963bec773c1f9f))
* **compile:** cross-provider hook portability warnings + shim manifest round-trip ([9d72624](https://github.com/jasnross/agentspec/commit/9d7262436f48e3c1b3e22a04742e41bd9a122cc4))
* **hooks:** add --force override and honor umask for fresh-file creates ([2894280](https://github.com/jasnross/agentspec/commit/2894280d5b73aeb6863fe869efe896c9cc215662))
* **hooks:** add `agentspec hook test` CLI subcommand ([5d3d1e9](https://github.com/jasnross/agentspec/commit/5d3d1e9299f85304777cc93913080fe149beeb45))
* **hooks:** add AGENTSPEC_HOOK_LOG env-var-gated shim debug logging ([1fe96c3](https://github.com/jasnross/agentspec/commit/1fe96c3e2f128dc6f9bb98566473fc9d1f84e9e7))
* **hooks:** add canonical hook payload schema types ([7b281be](https://github.com/jasnross/agentspec/commit/7b281be1c308c2781c31a6c13ad8cf3aaafe38d0))
* **hooks:** add CST-aware merge for Project/User-scope sync (Phase 2) ([fcf0986](https://github.com/jasnross/agentspec/commit/fcf0986846bed923d4a1b050f70386a1422d39b0))
* **hooks:** add deny_unknown_fields-equivalent validation to shim output jq ([b426d74](https://github.com/jasnross/agentspec/commit/b426d74bf90590f50a44be0195101664151561b3))
* **hooks:** add provider-neutral hooks pipeline (Phase 1) ([65bf27e](https://github.com/jasnross/agentspec/commit/65bf27e58111096f537e22db1f8d90f1a6d20fe3))
* **hooks:** add runtime cross-host detection to canonical shim ([8a2a1cb](https://github.com/jasnross/agentspec/commit/8a2a1cb653a9600c25576c5f1d83297e892226b6))
* **hooks:** add subagent-type matcher translation ([5defa1b](https://github.com/jasnross/agentspec/commit/5defa1b06c6adce3f178784e6ba69b45cb53a1ea))
* **hooks:** generate per-(provider, event) POSIX shell shims ([2934389](https://github.com/jasnross/agentspec/commit/2934389358afdd5e9b2a8085ba4323356423793d))
* **hooks:** tag shim error messages with hook ID ([c7f50f9](https://github.com/jasnross/agentspec/commit/c7f50f99c9360496fbb6deb11fbba0f1f18cd9b9))
* **hooks:** translate canonical matcher tokens per provider ([e848ab9](https://github.com/jasnross/agentspec/commit/e848ab91eaecb1a6c9eaa69a7ef0c882ed8549ae))
* **hooks:** wire shim into adapter compile path ([fa69595](https://github.com/jasnross/agentspec/commit/fa69595a573935da241fc3f926eaf7ec02ba6013))
* **load:** follow symlinks in skill and hook script walks ([def53ee](https://github.com/jasnross/agentspec/commit/def53eeb67706b19c2251495f11a9651c2c2999f))
* **plugin:** add repository and license manifest fields ([d36f2a6](https://github.com/jasnross/agentspec/commit/d36f2a646d2586bc7afdce0ba6115c07d7a13ca1))
* **plugin:** change plugin-author to inline table with email support ([ca18c2b](https://github.com/jasnross/agentspec/commit/ca18c2b721a1bddac2805d1cf33735d419608478))
* preserve verbatim file modes for SupportingFile emission ([d3b0aee](https://github.com/jasnross/agentspec/commit/d3b0aeef779de38b78521f5ec8498dddb3cd549d))
* **remove:** activate deletion pipeline behind `WriteMode::Remove` ([5bd98aa](https://github.com/jasnross/agentspec/commit/5bd98aad4ab9f23e91e09f5ffdc881099e4e0702))
* **remove:** delete empty host config files ([4d50a87](https://github.com/jasnross/agentspec/commit/4d50a87a29cef59a8913c0c8806523f423472b18))
* **remove:** predict dest-dir teardown in dry-run mode ([5f32a3b](https://github.com/jasnross/agentspec/commit/5f32a3b222ab0d9ed81417784250cc998e8955c5))
* **remove:** scaffold `agentspec remove` subcommand ([ba83e83](https://github.com/jasnross/agentspec/commit/ba83e83c8051adc7c6cdf0b9e0863069b036f1b4))
* **remove:** tag every dry-run stderr line with [dry-run] prefix ([cb04424](https://github.com/jasnross/agentspec/commit/cb044248d615d806dffc9c4589d4758c8760434a))
* **remove:** tidy Claude/Cursor settings JSON via post-write hooks ([20f7cdd](https://github.com/jasnross/agentspec/commit/20f7cdda8fbf82dbeef895bb4a1772fde9dc8624))
* **remove:** tidy OpenCode `instructions[]` via post-write hook ([2d4aeed](https://github.com/jasnross/agentspec/commit/2d4aeedbec73704f717d569e3ddbda28d33b2546))
* **rules:** add path-scoped rule support via paths frontmatter field ([205877d](https://github.com/jasnross/agentspec/commit/205877d4dd796d325ef64c88a005d307019e58f1))
* **spec:** rename canonical shell tool from `Bash` to `Shell` ([d9e68a0](https://github.com/jasnross/agentspec/commit/d9e68a090a5a10f0a5c82bd5864007b354751b9e))
* **spec:** replace hook `event` with `events` array for multi-event targeting ([72488c5](https://github.com/jasnross/agentspec/commit/72488c5045923b824d17c34715c1d8a04ecf7aef))
* **sync:** replace `mode = "path"` with first-class `mode = "plugin"` ([c93f655](https://github.com/jasnross/agentspec/commit/c93f655509294b1997c28d388d6568ef8f5e8dc0))
* **templating:** add `extra_fragment_dirs` config for cross-directory fragment sharing ([b6b74b7](https://github.com/jasnross/agentspec/commit/b6b74b7b8fe7a72425e251f8d1a651056221f9b5))
* **templating:** add script_path() and body_skill_root() adapter method ([c85b312](https://github.com/jasnross/agentspec/commit/c85b31212509b2ea6a9c43d368c0f14625a365aa))
* **templating:** gate script_path() to skill bodies ([dfec2c3](https://github.com/jasnross/agentspec/commit/dfec2c3529ca439c44e23bc4789e6d9940aec823))
* **validate:** hoist plugin-mode config validations to load time ([1fc0e64](https://github.com/jasnross/agentspec/commit/1fc0e642b48253dd2d65d7f0be3fc5f5a3c01adb))


### Bug Fixes

* **adapters:** always construct OpenCodeInstructionsPatch to preserve orphan cleanup ([2d993c7](https://github.com/jasnross/agentspec/commit/2d993c7f17fcd10195193106ccb662e3a38f3208))
* **cst:** use platform-safe cast for mode_t to u32 conversion ([02bce70](https://github.com/jasnross/agentspec/commit/02bce70ee52879382788e1a6e1fe27789f4eb366))
* **hooks:** address review findings across hooks pipeline ([20112ea](https://github.com/jasnross/agentspec/commit/20112eafd7b1808638350d16b943d14cec6eae72))
* **hooks:** use real cwd in hook test default fixture ([bf430c4](https://github.com/jasnross/agentspec/commit/bf430c4bab4242006d21ef3aa05ea9529f87bdd7))
* **sync:** restore error when path mode has no dir configured ([b478d1e](https://github.com/jasnross/agentspec/commit/b478d1e0c2af6c67ca619a06f1b027c551972e47))


### Refactoring

* **adapters:** add Adapter + ConfigPatch trait surface (bridge phase) ([150d45a](https://github.com/jasnross/agentspec/commit/150d45a450de32253417ebddbe75c0f213f62ce9))
* **adapters:** bridge `impl Adapter` for all three providers ([b296853](https://github.com/jasnross/agentspec/commit/b29685395932a713c0dfe1b7a37d3c6ef0abe2c6))
* **adapters:** collapse ProviderAdapter+HookAdapter into single Adapter trait ([a87fbe0](https://github.com/jasnross/agentspec/commit/a87fbe07469ec989499bca6704a36523c68ec0d6))
* **adapters:** drop dead trait surface and AdapterConfig field ([d639932](https://github.com/jasnross/agentspec/commit/d63993257ff4a7bdc4652568a3fe9307f0b73f10))
* **adapters:** drop hook_adapter dispatch, parameterize dotdir ([b88220b](https://github.com/jasnross/agentspec/commit/b88220b604ac1898478d1a2740a78957e6aa913b))
* **adapters:** extract shared synthesize_hooks into hook_compile ([2b036af](https://github.com/jasnross/agentspec/commit/2b036af1005c7ff91ca32bfe555bec7f8ffb16a7))
* **adapters:** relocate hook helpers from compile.rs into adapters subtree ([73f7aa0](https://github.com/jasnross/agentspec/commit/73f7aa071424aa667626610873eb5cf063d31676))
* **adapters:** switch orchestrator + plans through `Adapter::compile` ([6f9c9da](https://github.com/jasnross/agentspec/commit/6f9c9da96cc9e88d2eab1110b218c0d62964857c))
* **claude:** replace deprecated TodoWrite with TaskCreate as Tasks representative ([fbf325a](https://github.com/jasnross/agentspec/commit/fbf325a539a223efe23cd60ba820de5e4e770448))
* **compile:** move skipped-hooks diagnostics into compile::run ([21184e4](https://github.com/jasnross/agentspec/commit/21184e44e2577473a5b3ca29e8e1a967593f87d1))
* extract ProviderAdapter and HookAdapter traits ([b419b8d](https://github.com/jasnross/agentspec/commit/b419b8dfaa4f4dcb2df1fe5df2d0209c76f81bc5))
* extract shared CST file I/O helpers into cst_io module ([15fa5ae](https://github.com/jasnross/agentspec/commit/15fa5ae5184eb8faa574e7433331f6eb31615c09))
* lift hook-merge JSON shape into HookAdapter trait ([cf2c0ce](https://github.com/jasnross/agentspec/commit/cf2c0ce08222b3770ae922f2e25efa6f2d50a6a5))
* **opencode:** migrate instructions tidy to CST-aware jsonc-parser ([6c52244](https://github.com/jasnross/agentspec/commit/6c522446b9eb07a00dd013196eca1dcec7ce20ad))
* **plan:** split FileWrite into per-mode typed variants ([7d73bf5](https://github.com/jasnross/agentspec/commit/7d73bf5a20fbee6ac89691448d7c70ee01a86fa5))
* **remove:** post-review polish ([be6b885](https://github.com/jasnross/agentspec/commit/be6b8855ebf4ee0c508cb03d696097d01e99673a))
* **spec:** add Clone derives and accessor methods to Spec ([e3bc367](https://github.com/jasnross/agentspec/commit/e3bc3676facfecb832fe7ef1170760f2e3d875d4))
* **spec:** delete Normalized* types and collapse normalize stage ([6768d40](https://github.com/jasnross/agentspec/commit/6768d40b8d678ff211763620eb4836134f24e9d0))
* **spec:** key supporting_files by relative path in IndexMap ([341a0af](https://github.com/jasnross/agentspec/commit/341a0af2b2888f18a877fdb02d3a46485ebcd844))
* **sync:** make Manifest::load strict-by-default ([9b6ba46](https://github.com/jasnross/agentspec/commit/9b6ba46f4c2ea0501565168b92a82d0778caedaa))
* **templating:** address code review minors from script() rename ([6f5190f](https://github.com/jasnross/agentspec/commit/6f5190f428c6145cb62f1121a0196d307e79078d))
* **templating:** move env construction into environment.rs ([e983bdf](https://github.com/jasnross/agentspec/commit/e983bdfa1007bd698fcbd026a5b1a560d5909bbe))
* **templating:** rename script_path() to script(), auto-prefix scripts/ ([36c3463](https://github.com/jasnross/agentspec/commit/36c3463966462ac0fd45d38c3a04dfda0ff90014))
* **test:** migrate inline TOML writes onto write_sync_config ([a5d72ed](https://github.com/jasnross/agentspec/commit/a5d72edcab9e62c8a74539b4fae9bf57a61086c3))
* **test:** rename write_remove_config helper to write_sync_config ([a1cdf7b](https://github.com/jasnross/agentspec/commit/a1cdf7b2d6975082df9ccb0cd3029f9db53ee3ee))


### Documentation

* add TODO for shared spec directory support ([cc47445](https://github.com/jasnross/agentspec/commit/cc47445b1854b77ea5a886bbef896900978cd6a7))
* capture jsonc-parser + manifest-version TODOs ([4e2cc54](https://github.com/jasnross/agentspec/commit/4e2cc547799fc7f1f350a02b81a587a65b023d4f))
* clarify adapter-implementations vs shared-helpers distinction ([051111f](https://github.com/jasnross/agentspec/commit/051111fcf368cf8f33e28d1ec924723141e526b7))
* **claude.md:** add pre-1.0 project status and design philosophy ([ad719d1](https://github.com/jasnross/agentspec/commit/ad719d190db61214d36c2d8575759cf6b61efe53))
* **hooks:** add canonical schema reference for hook authors ([055f3be](https://github.com/jasnross/agentspec/commit/055f3be41fdfeef919ada8c5530070479d0c59af))
* README cleanup ([3bac083](https://github.com/jasnross/agentspec/commit/3bac0838683aecaf169e3877e2cedc5551ee8026))
* **readme:** document canonical matcher tokens ([bf2e4cc](https://github.com/jasnross/agentspec/commit/bf2e4cc1a633499617ec3ebcf2d83c0e791b845f))
* **remove:** add `## Removing` section + cross-cutting round-trip test ([8b570ea](https://github.com/jasnross/agentspec/commit/8b570eae070e6d1bd5d3700ac573d37f3cb45272))
* **rules:** drop stale code citations from provider-logic-in-adapters ([3cb8d62](https://github.com/jasnross/agentspec/commit/3cb8d62b9fdee9579dfced3b17aee6e9c51fafaa))
* scrub Phase N milestone labels from hooks-pipeline doc comments ([8262b2a](https://github.com/jasnross/agentspec/commit/8262b2a494f9b4719cab1d32d73d8cf79ca5a437))
* **todo:** add todo for supporting plugin and repository fields in plugins ([bdeef5b](https://github.com/jasnross/agentspec/commit/bdeef5b34b9d140759b27c101a81b13e4ee40c85))
* **todo:** add todos for TodoWrite deprecation and single-spec stdout compile ([d55cfb4](https://github.com/jasnross/agentspec/commit/d55cfb45f2645866f170d51ee012772b2af83935))
* **todo:** mark FileWrite typestate refactor done; track verbose-on-remove parity ([c489a3d](https://github.com/jasnross/agentspec/commit/c489a3d23901bc329267199e2130a37074f2ab79))
* **todo:** track Phase N label scrub from doc comments ([a3d3be7](https://github.com/jasnross/agentspec/commit/a3d3be73a45b3b0d9eb806e085cb6cab09eb427b))


### Tests

* **adapters:** backfill cursor dest_dir tests, tidy discover_rules helper ([24aa727](https://github.com/jasnross/agentspec/commit/24aa727eefd6c16bd43aa03209c4ff0781059c86))
* **pipeline:** add Project-mode hook sync integration test ([14d2273](https://github.com/jasnross/agentspec/commit/14d2273d5c4d2241d22b3ab8a8ad11292838089c))


### Miscellaneous Chores

* add Claude rules ([4c70661](https://github.com/jasnross/agentspec/commit/4c70661bb47327c5a445a58b976ab485a903e9d8))
* add graphify and watch recipes to justfile ([e361b5c](https://github.com/jasnross/agentspec/commit/e361b5c3dcd9b0e86bc5fda87c74ac6ed872083f))
* add prettier formatting for markdown ([44b2ed4](https://github.com/jasnross/agentspec/commit/44b2ed4a6790a057079ad93089cfd1e1cc2be86b))
* add TODO for jq auto-install via plugin persistent-data dir ([e75703e](https://github.com/jasnross/agentspec/commit/e75703e99a155fdf2cdc46233b3542666c95cb77))
* add TODO to clean up cli_sync_intent_sufficient ([4ac4915](https://github.com/jasnross/agentspec/commit/4ac49151b8d232db83ab15e9f7e028e3a58ed6b9))
* **cargo:** sort dependencies alphabetically ([d67b9db](https://github.com/jasnross/agentspec/commit/d67b9db1cf041cad199548d284f200f2d84eaa85))
* cleanup and backlog updates ([b6cb5ca](https://github.com/jasnross/agentspec/commit/b6cb5ca85ade3cf985f0488c1a92b88ade5893f2))
* **experiments:** add session-id-resume, cursor-output-gates, and cursor-plugin-mode-probes probe suites ([68c41bd](https://github.com/jasnross/agentspec/commit/68c41bd2b7503f63308a927b6c7fb1590068a95a))
* formatting ([b6bb611](https://github.com/jasnross/agentspec/commit/b6bb611edc13832fdc85389bc7e663b7318fbb21))
* gitignore graphify-out/ entirely ([c55587b](https://github.com/jasnross/agentspec/commit/c55587bb8ead50789076c728ed3ddc6516eeb45a))
* **justfile:** add graphify-watch recipe ([9fad849](https://github.com/jasnross/agentspec/commit/9fad849b1832013ae8a70a00761834845df82891))
* **justfile:** update check recipe to run cargo check instead of build ([3e45711](https://github.com/jasnross/agentspec/commit/3e457119f0d86b876a88d0c40d8df574f1e0c0c9))
* prettier format ([df8596b](https://github.com/jasnross/agentspec/commit/df8596bed94c2dee21a34d28ea22d9801e26ee0e))
* reflow README markdown tables under prettier ([b6ef6cb](https://github.com/jasnross/agentspec/commit/b6ef6cbc8fa9c8a55f066cd0bd04385b9f02baa4))
* remove completed TODOs ([e5cb6d5](https://github.com/jasnross/agentspec/commit/e5cb6d5f514a403e0e021f1b1f651ae61b40de87))
* remove completed TODOs ([0ef4c4b](https://github.com/jasnross/agentspec/commit/0ef4c4b7c9981187c66b154547d47952c7eab23b))
* remove outdated TODO item ([e48c1d0](https://github.com/jasnross/agentspec/commit/e48c1d0ddc1ab6db118ad367d6e2922ef8aae100))
* remove stale TODO.md items ([39c015b](https://github.com/jasnross/agentspec/commit/39c015b538e1195d2a26d2c8c563189ac89e33c1))
* run graphify ([0de7e2b](https://github.com/jasnross/agentspec/commit/0de7e2be67cd7ef2b2f529e3c2413f0df9a9861e))
* **todos:** add follow-up items for Tasks tool fan-out ([c21056d](https://github.com/jasnross/agentspec/commit/c21056d27008cd67f7a86246b76ba6334b9944fb))
* update graphify output ([70e73da](https://github.com/jasnross/agentspec/commit/70e73dadac81bb3bbd162ae3e393f7a38fb88fa9))
* update graphify output ([afc15fe](https://github.com/jasnross/agentspec/commit/afc15fecb8b0f0dbf3658ad19d4ce58d4e9ba865))
* update pre-commit instructions ([5b072bd](https://github.com/jasnross/agentspec/commit/5b072bd5f312dc368cf46fa0c4344a6509cd36c8))
* update TODO with hook-matcher gap, provider-specific specs, and plugin-author email items ([315783c](https://github.com/jasnross/agentspec/commit/315783cc61c7ad312f6cb5765b09361f8cb76f91))

## [0.3.0](https://github.com/jasnross/agentspec/compare/v0.2.0...v0.3.0) (2026-04-23)


### Features

* **cli:** surface [spec].ignore diagnostics via --verbose and validate ([78671ec](https://github.com/jasnross/agentspec/commit/78671ec82b072a09e0f1225601634ad70796bdb2))
* **config:** add content-prefix field for independent content-reference namespacing ([d7202ba](https://github.com/jasnross/agentspec/commit/d7202ba998dc1b26d16c60e6e8863fe86a99539c))
* **emit:** introduce BatchStats and kind field for sync report (phase 1) ([2b31348](https://github.com/jasnross/agentspec/commit/2b3134879a4276af087c84a7c3012c862571a2b6))
* **emit:** replace per-batch eprintln with unified sync report table ([96f0514](https://github.com/jasnross/agentspec/commit/96f0514dbe3e995583ae85d57a863b8ce457c7b7))
* **spec:** add IgnoreMatcher type and [spec].ignore config field ([efe2716](https://github.com/jasnross/agentspec/commit/efe2716a43d2994ab68da725889eb800d8075ff9))
* **spec:** add subagent/skill canonicals and rewrite Cursor body_tool_name policy ([9300162](https://github.com/jasnross/agentspec/commit/930016257778fc48f048007fd38dbc23848d17d2))
* **specs:** apply [spec].ignore during load-stage walks ([698745c](https://github.com/jasnross/agentspec/commit/698745c58856cfdfd2b73c5ce83f25d921ed8b41))
* **templating:** add tool() MiniJinja function for provider-aware tool name resolution ([e8c10e8](https://github.com/jasnross/agentspec/commit/e8c10e83e9446fbdb0c7e56329ec0e8e179e0936))


### Bug Fixes

* **clippy:** replace map().unwrap_or() with is_ok_and/map_or on Result values ([e0eadd7](https://github.com/jasnross/agentspec/commit/e0eadd7e6d8d62883e08635ae84eef3c5a39f6c2))


### Documentation

* fix doc comment accuracy and CLI flag consistency ([bf29b5d](https://github.com/jasnross/agentspec/commit/bf29b5d01725d25b137ea0fd0a66d659f32a85b5))
* **opencode:** correct non-canonical tool list in build_tool_map comment ([c137b36](https://github.com/jasnross/agentspec/commit/c137b360b20d8431c5c681b2322541b64bbb4cb2))
* update shell tool TODO with Claude PowerShell coverage note ([c744b92](https://github.com/jasnross/agentspec/commit/c744b92ebe0d2ec963c76172b12bf7b8a002363c))


### Miscellaneous Chores

* add just recipes and document developer workflow ([09ec37e](https://github.com/jasnross/agentspec/commit/09ec37e043ec42fe3e73fb0497c144221484ade1))

## [0.2.0](https://github.com/jasnross/agentspec/compare/v0.1.0...v0.2.0) (2026-04-12)


### Features

* **spec:** add optional tags field to all spec types ([aaa02c2](https://github.com/jasnross/agentspec/commit/aaa02c2980bd4fadf8ef859af7d0b17adac04d1a))
* **templating:** add built-in specs template variable ([997b68f](https://github.com/jasnross/agentspec/commit/997b68f1aaaed4e9da8040dda9efc0e0a281bd93))
* **templating:** add prefix-aware keyed spec access in templates ([a662802](https://github.com/jasnross/agentspec/commit/a662802e1523299708aed01184bebe3734aeb691))
* **validate:** detect underscore-normalization collisions ([8ba26bd](https://github.com/jasnross/agentspec/commit/8ba26bd00018285f4f10ac0da392d87b6e649a68))


### Bug Fixes

* **config:** allow prefix and strip_name to be used together ([16d38f6](https://github.com/jasnross/agentspec/commit/16d38f60d8319c36423647f053a069763dc9f88e))
* **emit:** simplify collision error message ([8b2c6dd](https://github.com/jasnross/agentspec/commit/8b2c6dde3dc3fc577feb3a98ab5c7d73a236c47b))
* **manifest:** sort manifest keys for deterministic output ([41982c8](https://github.com/jasnross/agentspec/commit/41982c853fd00322dde32522faeabc774225dfbf))
* **release:** drop component prefix from release tags ([19f4530](https://github.com/jasnross/agentspec/commit/19f453094b7cb5f835f4b7c75eb8c144abcfe4a9))
* **release:** run checksum verification from dist directory to match generated paths ([e5e7a05](https://github.com/jasnross/agentspec/commit/e5e7a05eb78fb22940c14adc1bbac97b079b8cbc))
* **release:** update tap automation to patch URLs instead of version line ([7dad772](https://github.com/jasnross/agentspec/commit/7dad77232b5d66905f6da54f6c574bb658b6f3ce))
* **release:** use macos-14 for x86_64 cross-compile after macos-13 retirement ([6d98da8](https://github.com/jasnross/agentspec/commit/6d98da82debe44c4133b7aaa715c10e17c92acc8))
* **release:** use temporary tap for homebrew gate after standalone formula rejection ([cc6e7b4](https://github.com/jasnross/agentspec/commit/cc6e7b4f2e103facaf1affd91b210932d07a72c1))


### Refactoring

* **compile:** move template resolution into compile loop ([3c53c9c](https://github.com/jasnross/agentspec/commit/3c53c9ca13c4fd12a7fdc5cc73927ff87436b50a))
* simplify config schema, remove strip_name, add --prefix CLI flag ([ad892d7](https://github.com/jasnross/agentspec/commit/ad892d755105e7448559b6c391b3df1547927b8c))
* **sync:** rename has_provider to has_provider_arg for clarity ([b2f5390](https://github.com/jasnross/agentspec/commit/b2f53904886c7b50f2467838bfbe1b457b625c86))


### Documentation

* document keyed spec access and tags frontmatter field ([ed17026](https://github.com/jasnross/agentspec/commit/ed1702689ac1e0e33e6eaa7abc9e287af3d6926b))
* expand README with quick start, spec format, and configuration reference ([d71551f](https://github.com/jasnross/agentspec/commit/d71551fb34ca9b0d03b706151d0c5e1eeac555f8))


### Tests

* add integration tests and fixture for spec references ([fb555e2](https://github.com/jasnross/agentspec/commit/fb555e2adf4ff8327485002e814052f5c9f69d5d))


### Miscellaneous Chores

* add git-town.toml ([cea5581](https://github.com/jasnross/agentspec/commit/cea5581ad16cd2ef3e4a201244ab6bed8df9a385))
* formatting ([8ae5727](https://github.com/jasnross/agentspec/commit/8ae57277f221d2dee499672adc23f4d3005eb648))

## 0.1.0 (2026-04-03)

### Features

- **adapters:** add frontmatter name prefixing for Cursor agents and skills ([bb97d59](https://github.com/jasnross/agentspec/commit/bb97d598e57d510351f5def83f6fa3be4bfbdac7))
- **adapters:** apply file prefix to rule output paths ([395ee46](https://github.com/jasnross/agentspec/commit/395ee46e6e65a666663bfc4a3965cb5d096270b5))
- add SpecKind::Rule and compile rules to all four providers ([39f10bc](https://github.com/jasnross/agentspec/commit/39f10bc55e38949936a9501b091f3ca253be0ca6))
- add sync command ([e860de7](https://github.com/jasnross/agentspec/commit/e860de781f2b34faaabcd52307f86875b7931140))
- **compile:** embed provider mappings and externalize model profiles ([ec73dc2](https://github.com/jasnross/agentspec/commit/ec73dc291ffd20cfdbe816bb53bd05c59ffaa1ef))
- **config:** reject unknown fields in SpecConfig and OutputConfig ([b90b3eb](https://github.com/jasnross/agentspec/commit/b90b3eb1635ac5b9f588d5ddd9d1035c323c1e84))
- **plan:** introduce WritePlan and move dest resolution to library ([9411b76](https://github.com/jasnross/agentspec/commit/9411b768949e727d3d9f0e31a7bdf24b345eb70b))
- **release:** automate binary releases and distribution docs ([c395045](https://github.com/jasnross/agentspec/commit/c395045de17d70b080aa7f5b0a4c597e24b23433))
- **release:** automate homebrew tap update PRs ([6ec93c0](https://github.com/jasnross/agentspec/commit/6ec93c09065f5f858175634b3f3c225376e9884f))
- **spec:** deny unknown fields in frontmatter structs ([a196d17](https://github.com/jasnross/agentspec/commit/a196d1756d1869d0c4feea61bbb7df0af498a552))
- **sync:** add namespace prefixing and collision-safe overwrite controls ([5af8293](https://github.com/jasnross/agentspec/commit/5af8293191a418ea1ed53f0c05ac31d4beaf45b6))
- **sync:** require explicit sync intent for provider selection ([aa50c29](https://github.com/jasnross/agentspec/commit/aa50c291848e413c8e2189335ff5302b2052900e))

### Bug Fixes

- **adapters:** remove redundant newline before closing --- in frontmatter ([c74205b](https://github.com/jasnross/agentspec/commit/c74205ba48288c771f361610cbf7c60f29da7164))
- **adapters:** sort Claude tools by serialized name, remove unnecessary Result wrappers ([1a92dff](https://github.com/jasnross/agentspec/commit/1a92dff882cb0ed959d5b5eafb36c6409b4c04f5))
- address correctness and type issues ([a17b3b2](https://github.com/jasnross/agentspec/commit/a17b3b278e23dcfd1cd9bef49272d8db82f30820))
- **ci:** pin release workflows to full action SHAs ([9c5f3ef](https://github.com/jasnross/agentspec/commit/9c5f3ef77a217092bbd6443df1c231de141ba216))
- **emit:** make strip_name idempotent, scope to skills, remove ad-hoc logging ([45149fb](https://github.com/jasnross/agentspec/commit/45149fb961a5c8d6aaacbb6db90d4f20fcdc3f58))
- **emit:** remove unnecessary Result wrapper from check_generated_state ([2ef9a89](https://github.com/jasnross/agentspec/commit/2ef9a890898106557982ff12ba343271c60c8d96))
- **main:** use home crate for cross-platform home directory resolution ([8c07dbf](https://github.com/jasnross/agentspec/commit/8c07dbff883e6e7475c5d776ce4b895f3e268310))
- **manifest:** reject unknown fields in ManifestEntry ([9522413](https://github.com/jasnross/agentspec/commit/952241363f127a6d2f69759fead3fc012319bae7))
- **parse:** load skill supporting files from nested paths ([8abfbd7](https://github.com/jasnross/agentspec/commit/8abfbd7844bb96c429a093001969a1c63bbef310))
- **plan:** correct Cursor file_kinds, add Debug derives, remove dead function ([7235a1b](https://github.com/jasnross/agentspec/commit/7235a1bdc91541766ad4fcaa95b682f6e278782d))
- **sync:** preserve backward compat with old manifests ([a8f384b](https://github.com/jasnross/agentspec/commit/a8f384bd2222a1f8ee4e19731e7208395635ee39))
- **sync:** require --provider when --dest is given ([3edfd25](https://github.com/jasnross/agentspec/commit/3edfd25473bed6d9afc5621f7bbdc77ba10e42aa))
- **test:** update fixtures for typed frontmatter structs ([bfe2cf6](https://github.com/jasnross/agentspec/commit/bfe2cf654c42000cab2d71dada335f90bcc364ce))
- **test:** update integration test assertions for new pipeline ([2645855](https://github.com/jasnross/agentspec/commit/264585565eb57972629f4bf738d026c2eccec4a3))

### Refactoring

- **adapters:** rename post_write_hook parameter and update emit doc comment ([e3c2211](https://github.com/jasnross/agentspec/commit/e3c2211fc6406a894c557dbe497287280196b411))
- **compile:** move prefix/strip transforms from emit into adapters ([3f2ef54](https://github.com/jasnross/agentspec/commit/3f2ef54d2495355f372b6b13cb80fa3ec054cab2))
- **config:** replace SyncIntent with validated_sync_target returning Result ([7457052](https://github.com/jasnross/agentspec/commit/7457052c2bc0f98e69fd5edae9c9a97e4d0a4ca1))
- **core:** rename presets and simplify compile pipeline ([895bc4e](https://github.com/jasnross/agentspec/commit/895bc4eeaabecb4ff942e486c27fdbf2901e65b4))
- create lib.rs and split library from binary modules ([09970f4](https://github.com/jasnross/agentspec/commit/09970f49b1669b96078cd19d3acb4a1159c4aeb9))
- decouple compile stage from templating, add compile::run ([4255c3e](https://github.com/jasnross/agentspec/commit/4255c3e1a2154fda79d7cbe36c5ae7aeb01ad779))
- **emit,sync:** consolidate sync helper modules into their consumers ([ec458ce](https://github.com/jasnross/agentspec/commit/ec458ce84c8e274181ed5bca7f456b11d6e21556))
- **emit:** delegate post-write actions to adapter-provided hooks ([5f2fdd2](https://github.com/jasnross/agentspec/commit/5f2fdd2085eb22b4784fe1992a784b1ea78cbfbb))
- **emit:** replace file-based emit with plan-based write ([d891a78](https://github.com/jasnross/agentspec/commit/d891a7890c3f2631ad13bde015ac8fa22ebb6f6b))
- **emit:** store GeneratedFile paths relative to provider root ([66b91c5](https://github.com/jasnross/agentspec/commit/66b91c5e8f1632319619f8d9d07247aa1f65511e))
- extract Provider to its own module ([4a699f4](https://github.com/jasnross/agentspec/commit/4a699f4a3546b95f06dfa52babc616f9fc222ba3))
- extract templating module, introduce ResolvedSpecs ([2764359](https://github.com/jasnross/agentspec/commit/27643593e286b520d2cfd1487d271bc691fe23ad))
- introduce typestate spec pipeline in specs.rs ([9cac907](https://github.com/jasnross/agentspec/commit/9cac9079d00c53f77dd4b2b4e87ed64f690ca544))
- overhaul spec model, remove Codex and profiles ([2c85703](https://github.com/jasnross/agentspec/commit/2c85703515095608865c67dc77f98cc761b2d8a0))
- remove unnecessary Result wrappers from infallible functions ([a494a21](https://github.com/jasnross/agentspec/commit/a494a219d0a5eddb22fd2e5132eee47175bfbb90))
- **spec:** use struct-level rename_all on ToolFrontmatter ([d87ea0e](https://github.com/jasnross/agentspec/commit/d87ea0ef61b51944758c78ada424d448d842262e))
- **sync:** remove SyncStrategy and symlink upgrade path ([c309485](https://github.com/jasnross/agentspec/commit/c309485427724147de0db732eac1740185a363f1))
- **sync:** unify sync into plan/emit pipeline, drop symlink strategy ([17ca1f2](https://github.com/jasnross/agentspec/commit/17ca1f22530ee1b14036fb945127f9a168e2e1d5))
- tighten visibility and remove stale comments ([83f490b](https://github.com/jasnross/agentspec/commit/83f490b044dca85582f40207db68f76f5361ea24))

### Documentation

- add CLAUDE project workflow and architecture guide ([9c949af](https://github.com/jasnross/agentspec/commit/9c949af3cb9031a0262ec6667d909fa88f9a2f30))
- add design principles section to CLAUDE.md ([0208e3f](https://github.com/jasnross/agentspec/commit/0208e3f6a32a82cd2629c8cac5a1f980404fe602))
- **ci:** require clippy all-targets in local and CI workflows ([3ed0280](https://github.com/jasnross/agentspec/commit/3ed028037858de9ad8eb9857b38a237a3a793ea6))
- **cli:** rename --mapping-profile flag to --profile ([571f804](https://github.com/jasnross/agentspec/commit/571f8042a6e2fb1ebc9d530a4e51491be7a13bae))
- prefer adapters.rs over adapters/mod.rs; apply convention now ([15e3a9e](https://github.com/jasnross/agentspec/commit/15e3a9e439e869e80484ae20972ab9286c93ea7a))
- **readme:** document profiles and profile-overrides configuration ([ec3ceea](https://github.com/jasnross/agentspec/commit/ec3ceea87346bebe95bdf4546f634ca8e2080dbb))
- remove schema sync requirement and update pipeline/matrix for rules ([e358fe6](https://github.com/jasnross/agentspec/commit/e358fe6107f6665fea54f703497b31f8ccc728b4))
- update CLAUDE.md and README.md for accuracy ([7bd95d7](https://github.com/jasnross/agentspec/commit/7bd95d79f3ab4d9be063090e0f5a395552922a71))
- update CLAUDE.md and README.md for plan/emit pipeline ([c832864](https://github.com/jasnross/agentspec/commit/c832864f10eaa7e24483a215922ed549bfc29b0d))
- update pipeline docs and TODO for post-write hook refactor ([24385dd](https://github.com/jasnross/agentspec/commit/24385dd3200420d8e636c4b753c12c4ba08abb8f))
- update TODO to reflect rule prefix work and revised post-write approach ([4ecfaf5](https://github.com/jasnross/agentspec/commit/4ecfaf5aecbf45e5b5f2f521d57e253a12b006bc))

### Tests

- **clippy:** remove unwraps and make all-target lint pass ([5325fea](https://github.com/jasnross/agentspec/commit/5325fea3a8cb4881a3bc5a152e1660fc1daa93f4))
- **integration:** use self-contained fixture for dotfiles spec tests ([08fdf12](https://github.com/jasnross/agentspec/commit/08fdf1286dc92a2fae7bfd9f8e57634602c29125))
- **sync:** add unit tests for files_for_kind and sync_plan structure ([46fafad](https://github.com/jasnross/agentspec/commit/46fafad4a799574a969fc3d9c0038d7bfe3712d3))

### Miscellaneous Chores

- add mise.toml ([4e86293](https://github.com/jasnross/agentspec/commit/4e8629383aa6bff92a37e852ade6c9a708e91d7d))
- add tests to just check target ([984d0f8](https://github.com/jasnross/agentspec/commit/984d0f817ce5ac15939555854081e13f413a9e0e))
- **ci:** pin workflow actions to full commit SHAs ([c2a645e](https://github.com/jasnross/agentspec/commit/c2a645efd1338410855115284bd63a929a51f53a))
- **clippy:** adopt new lint denials and fix violations ([d550eda](https://github.com/jasnross/agentspec/commit/d550eda197835951aea5f047259e209f440102d2))
- **clippy:** centralize test expect policy and fix strict lints ([f7384d9](https://github.com/jasnross/agentspec/commit/f7384d97696f2ed37e772bab5c10fea052b5b290))
- **clippy:** enforce expect_used with test-only allowances ([5b3c76a](https://github.com/jasnross/agentspec/commit/5b3c76adacdcfb7a67ffd73197e6b5ba8cb45762))
- format ([18e1113](https://github.com/jasnross/agentspec/commit/18e1113f20bd8a424e831d9646ad316294ca39b1))
- format and remove unnecessary files ([625bffa](https://github.com/jasnross/agentspec/commit/625bffac4f57767452847da0e39a6167975d0633))
- install just ([afff409](https://github.com/jasnross/agentspec/commit/afff409b9aed852f469b867651b1b8a7fa607286))
- misc cleanup in config.rs and spec.rs ([768bf0e](https://github.com/jasnross/agentspec/commit/768bf0eeeed1504b50ea464f88830cf93b5d156f))
- note remaining cleanup items in TODO ([fbd0e8f](https://github.com/jasnross/agentspec/commit/fbd0e8f39e757969e7b97dd406ae15c96a802224))
- **release:** add MIT license and reset manifest for v0.1.0 first release ([55920c0](https://github.com/jasnross/agentspec/commit/55920c0a38f921952d947f431e9750abdb9dca01))
- remove cargo-sort-derives dev dependency ([d2f9271](https://github.com/jasnross/agentspec/commit/d2f92711de5aef9ec31357129f44b0dd22ce812b))
- remove Codex remnants and clean up adapters ([3012acb](https://github.com/jasnross/agentspec/commit/3012acbd90b410706fa4c70ccc5080505c8fa4eb))
- remove subagent support for now ([2ec8690](https://github.com/jasnross/agentspec/commit/2ec86905518ebcdd2a65ca1b62a9a70085ac6a37))
- Update TODO.md ([86674e0](https://github.com/jasnross/agentspec/commit/86674e008d80384a9317e1b2abc7454672426a5d))
- update TODOs ([e0b3a10](https://github.com/jasnross/agentspec/commit/e0b3a100d1a4254b0016dfa6635abc529479a2e2))

### Styles

- **adapters:** use struct-level serde attributes to reduce repetition ([67c9e56](https://github.com/jasnross/agentspec/commit/67c9e56ff18c85a7063a6711315a070d548c4be8))
- apply rustfmt and update formatting guidance ([1d2380a](https://github.com/jasnross/agentspec/commit/1d2380a6897d61b116d2b130285f54a6f967069d))

## Changelog

All notable changes to this project are documented in this file.

The format is based on Keep a Changelog, and this project adheres to
Semantic Versioning.
