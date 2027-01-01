# agentspec

`agentspec` is a utility for managing skills, rules, and custom subagents for AI coding applications.

Every AI coding tool has its own format for defining agents, skills, and rules, which means that if you use more than one tool you'll end up duplicating your prompts for each tool. Inevitably this results in drift, leaving prompts for outdated or poorly configured.

`agentspec` fills this gap by providing a single provider-neutral format which can be compiled to provider-specific formats. It currently supports Claude Code, Cursor, and OpenCode. Each tool gets output tailored to its own conventions while you maintain a single source of truth.

## Installation

### Homebrew

```sh
brew tap jasnross/tap
brew install agentspec
```

### Cargo

```sh
cargo install --git https://github.com/jasnross/agentspec
```

## Quick start

1. Create a spec file at `spec/agents/my-agent.md`:

   ```markdown
   ---
   id: my-agent
   description: A helpful assistant
   ---

   You are a helpful assistant.
   ```

2. Run `agentspec compile`
3. Check `generated/` for provider-specific output (one subdirectory per provider)

## Spec format

Specs are Markdown files with YAML frontmatter. The Markdown body contains the instructions that get delivered to the AI tool. There are three spec types, each stored in a subdirectory under `spec/`:

### Agents

Agents are subagents that can be dispatched for focused tasks. Each agent is a single `.md` file in `spec/agents/`.

`spec/agents/code-reviewer.md`:

```yaml
---
id: code-reviewer
description: Reviews code changes and provides actionable feedback.
execution:
  preset: architect
capabilities:
  tools:
    - shell
    - glob
    - grep
    - read
---
Review the proposed changes for correctness, security, and maintainability.
```

### Skills

Skills are reusable prompts that can be invoked by users or agents. Each skill is a directory in `spec/skills/` containing a `SKILL.md` file (or a single `.md` file, if unambiguous) and any supporting files (scripts, templates, other colocated `.md` files, etc.).

`spec/skills/commit/SKILL.md`:

```yaml
---
id: commit
description: Create git commits with user approval.
user_invocable: true
agent_invocable: true
execution:
  preset: balanced
capabilities:
  tools:
    - shell
---
Create a git commit for the current changes.
```

#### Supporting files

Any file in a skill directory other than the primary spec file is bundled as a supporting file and synced alongside the skill. This is useful for scripts that the skill references in its instructions. For example:

```
spec/skills/deploy/
├── SKILL.md            # skill spec (the .md file)
└── scripts/
    └── deploy.sh       # supporting file
```

Supporting files preserve their relative paths and executable permissions in the compiled output. The skill's instructions can then reference the script by its relative path (e.g., `scripts/deploy.sh`). A supporting file may be a symlink into a pool shared with other spec directories — see [Sharing spec content](#sharing-spec-content).

#### Ignoring files

The `[spec].ignore` option in `agentspec.toml` is a list of glob patterns for files (and subtrees) to skip when reading the spec directory. Use it to keep test files, fixtures, or editor artifacts colocated with the code they relate to without shipping them to downstream tool config dirs.

Patterns are matched against paths **relative to `sources_dir`**. Slashless patterns match only top-level entries — use `**/` explicitly to match at any depth:

- `*.bats` matches `test.bats` only if it's directly under `sources_dir/`.
- `**/*.bats` matches `.bats` files anywhere in the tree.
- `foo/**` prunes the `foo` subtree entirely (neither descended into nor stat'd).

Example — bats tests colocated with a skill's scripts:

```
spec/skills/deploy/
├── SKILL.md
├── scripts/
│   └── deploy.sh
└── tests/
    └── deploy.bats    # colocated test; ignored
```

```toml
[spec]
ignore = ["**/*.bats"]
```

A pattern excludes a path before agentspec reads it, so an ignored path is never a source of load errors — see [Sharing spec content](#sharing-spec-content) for what that means for a broken symlink.

`agentspec validate` reports which files were ignored and warns about patterns that matched zero files. Use `agentspec compile --verbose` or `agentspec sync --verbose` (or `--dry-run`) to see the same listing during a build.

Gitignore-style negation (`!pattern`) and trailing-slash directory sugar (`foo/`) are **not** supported — write `foo/**` explicitly.

### Rules

Rules are always-on instructions injected into every conversation. Each rule is a single `.md` file in `spec/rules/`.

`spec/rules/cli-tools.md`:

```yaml
---
id: cli-tools
description: Prefer dedicated CLI tools over inline scripts
---
Use `jq` for JSON, `yq` for YAML, and purpose-built CLI tools over inline Python or Ruby scripts.
```

### Hooks

Hooks are scripts that fire on session events (e.g., before a tool runs, when a session starts). agentspec compiles a single `spec/hooks/hooks.toml` plus a `spec/hooks/scripts/` directory into provider-native `hooks/hooks.json` (Claude Code, Cursor) — OpenCode is out of scope for hook output in v1.

`spec/hooks/hooks.toml`:

```toml
[hooks.init-thoughts]
events = ["user_prompt_submit"]
script = "scripts/init-thoughts.sh"
description = "Seed THOUGHTS_DIR context at the start of each turn"
timeout = 30

[hooks.audit-bash]
events = ["pre_tool_use"]
matcher = "shell"
script = "scripts/audit-bash.sh"

[hooks.audit-bash-strict]
events = ["pre_tool_use"]
matcher = "shell"
script = "scripts/audit-bash.sh"
args = ["--strict"]
```

`spec/hooks/scripts/` contains both entry scripts (referenced by `[hooks.<id>].script`) and any helper scripts they `source` — agentspec walks the directory and copies all files. Helper conventions like `_common.sh` are supported. The `_agentspec_*` filename prefix is reserved for future use and rejected at load time.

Ignoring a script that a `hooks.toml` entry declares fails the load, naming the hook, the script, and the pattern — remove the pattern or remove the hook entry. This is the one place where excluding a path produces an error, and the error is about the declaration rather than about the excluded path: agentspec would otherwise emit a hook command pointing at a file it never writes.

`args` is an optional list of literal strings passed to the script as positional arguments (`$1`, `$2`, …), alongside the canonical payload on stdin — the same script can back several entries with different parameters, as `audit-bash` and `audit-bash-strict` do above. agentspec quotes every value unconditionally; `hooks.toml` resolves no templating inside `args`, so values are literal text, never shell syntax. Argument values are copied verbatim into the user's `settings.json` or `hooks.json` by `sync`, so they are not a place for secrets. See [`docs/hooks-canonical.md`](docs/hooks-canonical.md#script-invocation-and-argv) for the full argv contract.

`fail_closed = true` blocks the action when the hook itself fails — it cannot start, exits with an unexpected code, times out, or prints invalid JSON — rather than letting the action through. `agentspec validate` accepts it only on `pre_tool_use`, `user_prompt_submit`, and `pre_compact`. It renders as `"onFailure": "block"` on Claude Code, which needs v2.1.295 or later, and is not delivered on Cursor, where `agentspec inspect` reports it. On Claude Code's `pre_compact`, a hook that fails every time also stops automatic compaction, both as the context fills up and, by its hooks reference, once a long conversation has sat idle, so the conversation keeps growing toward the context limit. See [`docs/hooks-canonical.md`](docs/hooks-canonical.md#hooks-that-fail-closed).

`tags` is an optional list of strings, accepted on `[hooks.<id>]` entries the same way it is on agent, skill, and rule frontmatter. It is used for categorization and exposed in the `specs` template variable.

`providers` is an optional list of the providers that emit the hook, such as `["claude"]`, with the same rules as the [`providers` frontmatter field](#frontmatter-reference): absent means every provider, and an empty list or a repeated name is rejected. A provider left out gets no entry for the hook, and no shim for an event that none of its other hooks uses. As long as another hook reaches that provider, it still gets every file under `scripts/`, because agentspec cannot tell an entry script from a helper that another hook sources. The limit governs what agentspec emits, not what a runtime loads, so a script that must not act under another host still checks the canonical `provider`.

#### Canonical payload format

Hook scripts receive **canonical JSON** on stdin and emit canonical JSON on stdout — a provider-neutral wire format, so one script runs under both Claude Code and Cursor. What a deny or added context does can still differ by event and provider: see [What each answer does, by event](docs/hooks-canonical.md#what-each-answer-does-by-event). agentspec generates a per-event POSIX shell shim (one per `(provider, HookEvent)` pair) that translates between each provider's native shape and the canonical shape; scripts never see raw provider stdin.

`jq` is a runtime prerequisite. Install via `brew install jq` / `apt install jq` / your package manager of choice. If `jq` is missing at hook-fire time, the shim prints a clear `agentspec [<hook id>]: jq is required …` error and exits 1.

See [`docs/hooks-canonical.md`](docs/hooks-canonical.md) for the full canonical schema reference (per-event input/output field tables, `provider_raw` escape hatch, documented limitations, schema-versioning policy, and migration examples).

#### Hook events

| Canonical event         | Claude               | Cursor               |
| ----------------------- | -------------------- | -------------------- |
| `pre_tool_use`          | `PreToolUse`         | `preToolUse`         |
| `post_tool_use`         | `PostToolUse`        | `postToolUse`        |
| `post_tool_use_failure` | `PostToolUseFailure` | `postToolUseFailure` |
| `session_start`         | `SessionStart`       | `sessionStart`       |
| `session_end`           | `SessionEnd`         | `sessionEnd`         |
| `stop`                  | `Stop`               | `stop`               |
| `pre_compact`           | `PreCompact`         | `preCompact`         |
| `subagent_start`        | `SubagentStart`      | `subagentStart`      |
| `subagent_stop`         | `SubagentStop`       | `subagentStop`       |
| `user_prompt_submit`    | `UserPromptSubmit`   | `beforeSubmitPrompt` |

#### Matchers

The optional `matcher` field filters which tool calls or subagent invocations a hook fires for. agentspec accepts **canonical lowercase tokens** and translates them to each provider's native name at compile time — so spec authors write `matcher = "shell"` once and each provider receives its own identifier in the compiled output.

`matcher` is valid on five events: `pre_tool_use`, `post_tool_use`, `post_tool_use_failure`, `subagent_start`, `subagent_stop`.

**Tool matchers** (canonical → provider):

| Canonical   | Claude            | Cursor               |
| ----------- | ----------------- | -------------------- |
| `read`      | `Read`            | `Read`               |
| `write`     | `Write`           | `Write`              |
| `edit`      | `Edit`            | `Write`              |
| `grep`      | `Grep`            | `Grep`               |
| `glob`      | `Glob`            | `Grep`               |
| `shell`     | `Bash`            | `Shell`              |
| `webfetch`  | `WebFetch`        | never fires          |
| `websearch` | `WebSearch`       | never fires          |
| `question`  | `AskUserQuestion` | never fires          |
| `tasks`     | `TaskCreate`      | never fires          |
| `subagent`  | `Agent`           | `Task` or `Subagent` |
| `skill`     | `Skill`           | never fires          |

Two of the Cursor names are shared: `edit` and `write` are both `Write`, and `grep` and `glob` are both `Grep`. A hook that matches only one tool of a pair also runs on the other's calls there, and `agentspec inspect` reports the pair under `provider limitations`; the line does not name the hook.

**Subagent-type matchers** (canonical → provider):

| Canonical | Claude            | Cursor                                |
| --------- | ----------------- | ------------------------------------- |
| `general` | `general-purpose` | `generalPurpose` or `general-purpose` |
| `explore` | `Explore`         | `explore`                             |
| `plan`    | `Plan`            | never fires                           |

Multi-token matchers join with `|` (e.g., `matcher = "read|write|edit"`); each token is translated independently.

- **A canonical tool or subagent type compiles to an exact match on its provider name.** `shell` becomes `^Shell$` on Cursor, and `explore` becomes `^explore$`. Claude Code gets the plain name, such as `Bash`, which it compares exactly as long as the whole matcher holds only plain names. A pattern beside a canonical name, as in `shell|mcp__memory__.*`, makes Claude Code read the whole matcher as an unanchored pattern, so `Bash` then also matches a longer name that contains it.
- **A canonical tool or subagent type with no equivalent on a provider is left out there**, and `agentspec inspect` reports it. A hook left with nothing to match gets no entry for that event.
- **An MCP tool named in one provider's own form reaches only that provider.** `mcp__<server>__<tool>` is written for Claude Code and `MCP:<tool>` for Cursor, with or without `^`, `$`, and `.*`. `agentspec inspect` reports the name for the other provider, and a hook left with nothing to match gets no entry there. To name a tool once for both providers, use the [`mcp` table](#mcp-tools) instead. See [MCP tool names in matchers](docs/hooks-canonical.md#mcp-tool-names-in-matchers).
- **Other tokens pass through unchanged**: provider-specific names, custom subagent types, and patterns. A canonical name inside a pattern's parentheses or brackets, as in `mcp__files__(read|write)`, is part of the pattern and is not translated. On Cursor such a token may match part of a longer name. `plan` alone means the provider's own planning subagent, so write `^plan$` to match a custom subagent named `plan` that a project's or user's own files define, on both providers. Claude Code puts the plugin's name in front for one that a plugin ships, so match that one with `^my-plugin:plan$`.

[Tool matchers on Cursor](docs/hooks-canonical.md#tool-matchers-on-cursor) says how the Cursor names were measured and why some tools never fire. [Subagent-type matchers on Cursor](docs/hooks-canonical.md#subagent-type-matchers-on-cursor) says the same for the subagent types.

##### MCP tools

The optional `mcp` table names the MCP tools a hook runs on, by the logical names of servers declared under [`[mcp.<name>]`](#mcp-servers). agentspec writes each provider's own names for them:

```toml
[hooks.guard-docs]
events = ["pre_tool_use"]
matcher = "shell"
mcp = { quip = { tools = ["create_document"] }, atlassian = { tools = "all" } }
script = "scripts/guard-docs.sh"
```

Each server names its tools as a list, each tool at most once, or every tool the server offers with `"all"`. `matcher` and `mcp` add to each other:

| `matcher` | `mcp`   | The hook runs on       |
| --------- | ------- | ---------------------- |
| absent    | absent  | every tool             |
| present   | absent  | the tools in `matcher` |
| absent    | present | the tools in `mcp`     |
| present   | present | the tools in either    |

`mcp` is valid on `pre_tool_use`, `post_tool_use`, and `post_tool_use_failure`. A hook that sets it can target no other event.

Each server gets an entry of its own, beside the one for `matcher`. With `quip` and `atlassian` declared as in [MCP servers](#mcp-servers), the hook above compiles to these matchers:

| Entry for | Claude Code | Cursor |
| --- | --- | --- |
| `matcher` | `Bash` | `^Shell$` |
| `atlassian` | `mcp__plugin_work-tools_atlassian__.*` | no entry |
| `quip` | `mcp__quip__create_document` | `^MCP:create_document$` |

**Cursor does not tell a hook which server a call is for.** A hook there runs for the listed tool names on any server, and a server with `tools = "all"` gets no entry. `agentspec inspect` reports both.

The script reads the tool's names from `mcp_tools` in its input, as `agentspec.toml` and the hook write them. See [Hooks on MCP tools](docs/hooks-canonical.md#hooks-on-mcp-tools) for a script that blocks a tool, and for the limits of these hooks.

To see whether such a hook would run for a call, use `agentspec hook test`, which says why when it would not. See [Testing one of these hooks](docs/hooks-canonical.md#testing-one-of-these-hooks).

#### Sync modes

- **Plugin mode** (`mode = "plugin"`): agentspec writes a self-contained plugin tree under the configured `dir`: `agents/`, `skills/`, `rules/`, `hooks/scripts/<file>`, `hooks/hooks.json`, plus `.claude-plugin/plugin.json` for Claude (always emitted in plugin mode; populated from the `plugin-name` / `plugin-version` / `plugin-description` / `plugin-author` fields under `[sync.<provider>]`) and `.cursor-plugin/plugin.json` for Cursor (same shape, but Cursor accepts plugins without a manifest entirely). Hook command anchors use the provider's plugin-root env var: `${CLAUDE_PLUGIN_ROOT}/hooks/scripts/<f>` for Claude, `${CURSOR_PLUGIN_ROOT}/hooks/scripts/<f>` for Cursor. Requires `plugin-name` under `[sync.<provider>]`; absence is a parse-time error.
- **User mode** (`mode = "user"`): scripts land at `~/.<provider>/hooks/scripts/`; entries are merged into `~/.<provider>/settings.json` (Claude) or `~/.cursor/hooks.json` (Cursor) via a CST-aware patcher. Comments, trailing commas, and user-authored entries round-trip unchanged. Each agentspec entry carries an `_agentspec_id` sentinel so re-syncing replaces only entries it owns.
- **Project mode** (`mode = "project"`): same as User mode but rooted at the project directory.

**Cursor may not run a plugin's hooks.** Its app, now called Grok Build, has two kinds of window to chat with an agent in: an editor window, which is the code editor, and the Agents Window, a separate window for giving agents tasks. It runs no plugin hooks in the Agents Window. In an editor window it runs them only while its third-party imports setting is on, as it is by default. If something has to happen on Cursor, do not rely on a plugin hook for it. [Plugin hooks on Cursor](docs/hooks-canonical.md#plugin-hooks-on-cursor) says what was measured and what to use instead.

> **Note**: Cursor support for the merged-mode path (User/Project) is currently shipped as best-effort. Several Cursor runtime behaviors — event-name aliases, `${CLAUDE_PLUGIN_ROOT}` resolution outside plugin scope, and tolerance of unknown sub-fields like `_agentspec_id` — are inferred from documentation rather than empirically verified against a real Cursor build. Empirical verification is a pre-1.0 blocker; if you hit a Cursor-specific issue, please open an issue with the failing config.

#### OpenCode behavior

If your spec set contains hooks and `[sync.opencode]` is configured, agents/skills/rules sync normally and each hook is reported by `agentspec inspect` as a lost spec body: ``opencode: 3 specs lost `content` — opencode emitted no hook``. A hook whose `providers` list leaves out `opencode` is reported under `limited by spec` instead. Use `--verbose` to list each hook id.

**A rule's `paths` does not reach OpenCode, and the rule widens as a result.** OpenCode has no native path scoping, so a rule that Claude and Cursor activate only when matching files are in context is emitted for OpenCode as an always-on instruction registered in `instructions[]` — injected into every conversation. This is the one dropped value whose consequence is more than a missing default: the rule still applies, to more than it was scoped to. `agentspec inspect` reports it as `opencode: N specs lost \`paths\``.

### Sharing spec content

A spec, or a file a spec brings with it, may be a symlink. agentspec follows it at load time and emits the target's content as a regular file at the symlink's own path, so a skill's instructions reference a shared script exactly as they would a local one. This applies to everything the load stage reads: `spec/agents/`, `spec/skills/`, `spec/rules/`, `spec/hooks/hooks.toml`, and `spec/hooks/scripts/`. A fragment or template reached by `{% include %}` or `{% extends %}` follows the same rule: the link resolves to its target wherever that target lives, and a link that does not resolve is a compile-time error naming the link and the target it points at. A directory link works too, so one link can supply a whole pool of fragments.

The target may live anywhere, including outside `sources_dir`. This is how several spec directories share one pool of helper scripts:

```
repo/
├── shared/scripts/detect-host.sh
├── plugin-a/spec/skills/deploy/scripts/detect-host.sh   → ../../../../../shared/scripts/detect-host.sh
└── plugin-b/spec/hooks/scripts/detect-host.sh           → ../../../../shared/scripts/detect-host.sh
```

A spec directory is trusted input, the way an executable is. agentspec reads whatever a link resolves to and copies those bytes into `generated/`, and `sync` installs them into a tool config directory — so a link pointing at a readable file anywhere on the host puts that file's contents there. It is the same trust a spec directory asks for by way of hook scripts, which are installed and then run, and it covers every file a spec brings with it. Take symlinked content only from a spec directory you would run code from.

Prefer relative symlinks that stay inside the repository, since those survive a clone. A directory link whose target encloses the directory the link sits in is refused before the walk descends into it — at each spec root, at each entry under `skills/`, and at each directory a walk reaches — and the error names the link.

A dangling target or a symlink loop is a compile-time error that has to be repaired or removed, so a target that exists only on one machine fails loudly elsewhere rather than producing incomplete output. `[spec].ignore` is what takes a path out of that at load time: a pattern decides membership in the loaded set before anything is resolved, so naming a broken or looping link — or any directory above it — keeps the load off it entirely. An include resolves at render time, against a name rather than a member of that set, so a pattern does not exempt a broken link an `{% include %}` reaches. Neither does `ignore missing`, which suppresses a name with no file at it and not a link that fails to resolve.

`sources_dir` itself is held to the same standard, and must exist: every spec directory is a path underneath it, so a `sources_dir` that is missing, unreadable, or a broken link would otherwise look like a spec library that had become empty — and `sync` would remove every file an earlier run installed. `agentspec remove` reads the manifest rather than the spec directory, so it still uninstalls when the sources are gone.

Whole specs can be shared the same way. A symlinked `.md` file under `agents/` or `rules/`, or a symlinked skill directory under `skills/`, loads exactly as a real one would — a skill directory brings its supporting files along:

```
repo/
├── shared/skills/deploy/SKILL.md
├── shared/skills/deploy/scripts/deploy.sh
└── plugin-a/spec/skills/deploy   → ../../../shared/skills/deploy
```

A spec's `id` comes from its frontmatter, so sharing one spec into two spec directories is unremarkable — they compile separately. Symlinking the same spec twice into one directory is a duplicate id, reported as the usual validation error.

Content shared into more than one spec directory should address its own includes through a prefix every consumer registers — an `extra_include_dirs` name, or a directory symlink both consumers create under the same name — rather than by a bare path each consumer has to happen to satisfy. Sharing a file does not share what that file includes: a bare include name resolves against whichever tree is compiling, so a consumer holding a different file at that path renders the shared content differently, and agentspec reports nothing, because it compiles one tree at a time and cannot see how the name resolved anywhere else. A consumer holding no file at that path is the loud case, and fails the compile.

### Frontmatter reference

| Field | Agent | Skill | Rule | Description |
| --- | --- | --- | --- | --- |
| `id` | required | required | required | Unique identifier. Must be unique across all spec types. |
| `description` | required | optional | optional | Short description of what this spec does. |
| `user_invocable` | — | required | — | Whether users can invoke this skill directly (e.g., via `/commit`). |
| `agent_invocable` | — | required | — | Whether agents can invoke this skill. At least one of `user_invocable` or `agent_invocable` must be `true`. Exposed in the `specs` template variable. |
| `execution.preset` | optional | optional | — | Name of a model preset defined in `agentspec.toml`. See [Model presets](#model-presets). |
| `tags` | optional | optional | optional | List of string tags for categorization. Exposed in the `specs` template variable. |
| `providers` | optional | optional | optional | List of provider names that emit this spec, such as `[cursor]`. Absent means every provider; an empty list or a repeated name is rejected. A provider left out emits no file for the spec, and reading a field through a keyed reference to it from that provider's specs, such as `{{ specs.skill.<key>.name }}`, fails to render. The limit governs what agentspec emits, not what a runtime loads: Cursor and OpenCode can load skills from `.claude/skills/`, and Grok Build loads Claude plugins when third-party imports are on. Only template references are checked; a hook argument, a prose name, or a script path naming the spec is not. |
| `capabilities.tools` | optional | optional | — | List of tools the agent/skill can use. Each tool may appear once. See [Tools reference](#tools-reference) below. |
| `capabilities.mcp` | optional | optional | — | MCP tools granted per declared server: `<server>: { tools: [<tool>, ...] }` or `<server>: { tools: all }`. An agent that declares it must declare `capabilities.tools`. See [MCP grants](#mcp-grants) below. |

### Tools reference

| Tool        | Description                                   |
| ----------- | --------------------------------------------- |
| `read`      | Read file contents                            |
| `write`     | Create or overwrite files                     |
| `edit`      | Make targeted edits to existing files         |
| `grep`      | Search file contents with regex patterns      |
| `glob`      | Find files by name patterns                   |
| `shell`     | Run shell commands                            |
| `webfetch`  | Fetch content from a URL                      |
| `websearch` | Search the web                                |
| `question`  | Ask the user a question                       |
| `tasks`     | Create and manage tasks for tracking progress |
| `subagent`  | Dispatch work to a subagent                   |
| `skill`     | Invoke a named skill                          |

`capabilities.tools` on an agent is an allowlist: a declared list gives the agent those tools and no others, MCP tools included. Omitting the field gives the agent every tool its provider offers, and an empty list gives it no tools at all. On OpenCode, agentspec writes a declared list as the agent's `permission` map, with these consequences:

- A restricted agent is asked before it touches a path outside the project. That prompt replaces OpenCode's automatic allows for its tmp, tool-output, and skill directories, and any `external_directory` rules in your own OpenCode config.
- A declared tool's `allow` also overrides your OpenCode config's rules for that permission, such as a `bash` pattern deny, because agent rules take precedence over config rules.
- `edit` and `write` share one OpenCode permission, so declaring either grants both. `agentspec inspect` warns when any agent declares only one; the warning does not name the agent.
- A restricted agent that declares `read` is offered OpenCode's three MCP resource tools and is refused every call to them, because agentspec writes `read` as `{"*": "allow", "mcp:*": "deny"}`. `agentspec inspect` reports this; the warning does not name the agent. The `mcp:*` pattern also refuses reads of a project file whose path starts with `mcp:`.

Cursor applies no tool restriction at all; see [Execution presets reach skill files on Claude only](#execution-presets-reach-skill-files-on-claude-only).

#### MCP grants

`capabilities.mcp` grants MCP tools, keyed by the logical name of a server declared under [`[mcp.<name>]`](#mcp-servers):

```yaml
capabilities:
  tools: [read, grep] # required on an agent that declares mcp; [] means only MCP tools
  mcp:
    quip: { tools: [search_documents, get_document] }
    atlassian: { tools: all }
```

A grant names its tools as a list, each tool at most once, or grants every tool the server offers with `all`. On an agent, `capabilities.mcp` adds to the `capabilities.tools` allowlist, so an agent that declares `mcp` must also declare `tools`: `tools: []` grants the MCP tools alone, and leaving out both fields gives the agent every tool. On a skill, a grant pre-approves the granted tools for the turn that runs the skill, as the skill's built-in `tools` do. `agentspec inspect` reports each grant a provider cannot carry as `mcp.<server>` not delivered.

### Templating

Spec bodies support [MiniJinja](https://docs.rs/minijinja/latest/minijinja/syntax/index.html) template syntax. This is primarily useful for including shared fragments across specs, but the full syntax is available (`{% if %}`, `{% for %}`, filters, etc.).

#### Templates

Templates are structural skeletons that define a layout with named slots. Specs derive from a template with `{% extends %}` and override specific slots, keeping the surrounding structure consistent across a family of specs.

Templates are `.md` files stored in `spec/templates/`:

```
spec/templates/
├── critique.md
└── script-contract.md
```

A template defines slots with `{% block %}`:

```markdown
# Code Review

{% block purpose required %}{% endblock %}

## Guidelines

{% block guidelines %} Follow standard review practices. {% endblock %}

## Output Format

{% block output required %}{% endblock %}
```

- `{% block name required %}{% endblock %}` — mandatory slot; derived specs must override it or compilation fails
- `{% block name %}...{% endblock %}` — optional slot with default content; derived specs can override or keep the default

A spec derives from a template by starting with `{% extends %}` and overriding blocks:

```markdown
---
id: security-review
description: Security-focused code review
---

{% extends "templates/critique.md" %}

{% block purpose %}Review code for security vulnerabilities.{% endblock %}

{% block output %}Return findings as a numbered list with severity ratings.{% endblock %}
```

The optional `guidelines` block keeps its default content since the derived spec doesn't override it.

**`{{ super() }}`** augments rather than replaces a parent block's content:

```
{% block guidelines %}{{ super() }}
Additionally, check for OWASP Top 10 vulnerabilities.
{% endblock %}
```

**Multi-level inheritance** works natively — a template can extend another template. Block overrides accumulate through the chain.

**Fragments inside blocks** compose with templates using the same `{% include %}` and `{% with %}` syntax:

```
{% block details %}
{% with scope = "security" %}{% include "review/checklist.md" %}{% endwith %}
{% endblock %}
```

**Error behavior**:

- Missing template (`{% extends "templates/nonexistent.md" %}`) — compile error naming the spec and template
- Missing required override — compile error from MiniJinja identifying the required block
- Unrecognized block name (typo) — compile error listing the block name(s) and spec path

#### Fragments

Fragments are reusable Markdown snippets stored in `spec/fragments/`. They help avoid duplicating instructions across multiple skills or agents.

All include paths are relative to `sources_dir` (default: `spec/`). Fragments use the `fragments/` prefix:

```
spec/fragments/
├── review-guidelines.md          → {% include "fragments/review-guidelines.md" %}
└── review/
    └── prompt-contract.md        → {% include "fragments/review/prompt-contract.md" %}
```

Include a fragment in any spec body with:

```
{% include "fragments/review-guidelines.md" %}
```

#### Colocated content

`.md` files placed alongside a spec can be included using `./` self-relative syntax (preferred — survives directory renames) or the full spec-relative path:

```
spec/skills/code-review/
├── SKILL.md                      ← the spec
└── review-contract.md            ← colocated content
```

```
{% include "./review-contract.md" %}
{% include "skills/code-review/review-contract.md" %}
```

Both syntaxes resolve to the same file. `./` includes can nest — a colocated file that itself uses `{% include "./subsection.md" %}` resolves relative to its own directory.

`../` is not supported — use full paths for cross-directory references. An absolute include path is an error for the same reason. A symlink, or a directory registered under `extra_include_dirs`, is how an include reaches outside the spec tree.

#### Variables

Use `{% with %}` to pass variables into a fragment. The fragment references them with `{{ variable_name }}`:

Fragment (`spec/fragments/review/prompt-contract.md`):

```
Review scope: {{ scope }}
Base reference: {{ base_reference }}
{% if focus %}Focus on: {{ focus }}{% endif %}
```

Spec body:

```
{% with scope = "changes against main", base_reference = "main" %}
{% include "fragments/review/prompt-contract.md" %}
{% endwith %}
```

#### Indented include

When including a fragment inside an indented context (e.g., a numbered list), use `{% filter indent() %}` to preserve the surrounding indentation:

```
1. First step

2. Review the changes:

   {% filter indent(3, first=false) %}
   {%- include "fragments/review-guidelines.md" %}
   {%- endfilter %}

3. Next step
```

The `first=false` parameter skips indenting the first line (since it's already at the correct indentation from the call site). The `{%-` trim markers prevent extra whitespace around the included content.

Fragments can include other fragments (nesting is supported).

#### Include directories outside the spec tree

`[spec].extra_include_dirs` registers directories outside `sources_dir` whose files can be included. Each entry has a `name`, which becomes the path prefix in includes, and a `path`, resolved relative to the config file's directory (a leading `~/` expands to `$HOME`):

```toml
[spec]
extra_include_dirs = [{ name = "shared", path = "../shared-fragments" }]
```

A file in that directory is then included under its registered prefix:

```
{% include "shared/note.md" %}
```

A registered `name` may not match a directory at the top level of `sources_dir`, and a symlinked directory counts as one. Both would answer to the same include prefix, so the name is rejected at validate time rather than left to resolve against whichever tree the loader reaches first. Registering any name also means a top-level entry that does not resolve — a dangling link — is reported, since a name missing from the comparison is a collision that goes unnoticed. With no `extra_include_dirs` there is nothing to compare against, so the top level is not scanned at all.

#### Built-in variables

In addition to user-defined `{% with %}` variables, agentspec provides built-in variables that expose metadata about the specs the provider being compiled emits.

##### `specs`

The `specs` variable contains the specs the provider being compiled emits, accessible as sorted lists (for iteration) and as keyed maps (for direct lookup by ID). A spec that provider does not emit is absent from the keyed maps, as a nonexistent one is: reading a field through it, such as `.name`, fails the render, while the bare reference renders empty and tests false.

**Lists** (for iteration):

| Field          | Type            | Description                  |
| -------------- | --------------- | ---------------------------- |
| `specs.agents` | list of entries | All agent specs              |
| `specs.skills` | list of entries | All skill specs              |
| `specs.rules`  | list of entries | All rule specs               |
| `specs.all`    | list of entries | All specs regardless of type |

**Keyed maps** (for direct lookup):

| Field | Type | Description |
| --- | --- | --- |
| `specs.agent` | map of key → entry | Agents keyed by underscore-normalized ID |
| `specs.skill` | map of key → entry | Skills keyed by underscore-normalized ID |
| `specs.rule` | map of key → entry | Rules keyed by underscore-normalized ID |

**Key normalization**: hyphens in spec IDs are replaced with underscores for keyed access. A spec with `id: gh-safe` is accessed as `specs.skill.gh_safe`.

Each entry has:

| Field | Description |
| --- | --- |
| `name` | The spec's name as the model sees it (uses `content-prefix` if set, else `prefix`) |
| `description` | The spec's description (empty string if not set) |
| `type` | One of `agent`, `skill`, or `rule` |
| `tags` | List of tags from frontmatter (empty list if not set) |

Skill entries also have:

| Field | Description |
| --- | --- |
| `agent_invocable` | Whether an agent can load the skill on its own, from frontmatter |

Agent and rule entries do not have this field. A skill entry carries it in `specs.skills`, `specs.skill`, and `specs.all` alike. When iterating `specs.all`, check `spec.type == "skill"` before reading `agent_invocable`: on an agent or rule entry the field is undefined, which is falsy in conditions (it renders empty and does not equal `false`), so `{% if not spec.agent_invocable %}` is true for every agent and rule.

When compiled with a sync prefix, the `name` field resolves to the prefix-aware model-facing name. By default this is `{prefix}-{id}` (e.g., `tw-gh-safe`), but when `content-prefix` is set explicitly (e.g., `"tw:"`), the `name` uses that format instead (e.g., `tw:gh-safe`). Without any prefix, `name` is the canonical ID.

> **Best practice**: Use keyed references (`{{ specs.skill.gh_safe.name }}`) instead of hardcoding spec names in body text. This ensures references stay correct when the sync prefix changes, and produces a compile error if the referenced spec is renamed or removed.

Example — referencing a specific skill by name:

```
Load the '{{ specs.skill.gh_safe.name }}' skill before proceeding.
```

This also applies to `subagent_type` values in tool-call examples:

```
subagent_type: "{{ specs.agent.code_reviewer.name }}"
```

Example — listing all available agents in a rule:

```
{% for agent in specs.agents %}
- **{{ agent.name }}**: {{ agent.description }}
{% endfor %}
```

Example — listing all specs with their type:

```
{% for spec in specs.all %}
- [{{ spec.type }}] {{ spec.name }}
{% endfor %}
```

Example — noting a skill only the user can start:

```
`/{{ specs.skill.critique_design.name }}`{% if not specs.skill.critique_design.agent_invocable %} (only the user can start it){% endif %}
```

Built-in variables are available in both spec bodies and included fragments. Additional built-in variables may be added in future versions.

#### Mentioning a provider-limited spec

`{% if emitted("<id>") %}…{% endif %}` includes text only for the providers that emit the spec with that id, so a spec emitted everywhere can mention one limited by its [`providers`](#frontmatter-reference) list without pointing other providers at a spec they do not have. `emitted()` takes the spec's `id` as written (`emitted("cursor-only")`), not the underscore key `specs.skill.cursor_only` uses. An id that names no agent, skill, or rule fails the render under both `validate` and `compile`.

Prefer it over `{% if specs.skill.<key> %}`. That test is false for an unknown key too, so renaming the limited spec would silently drop the guarded text for every provider, where `emitted()` fails instead.

#### MCP tool names

`{{ mcp_tool("<server>", "<tool>") }}` names one tool of a server declared under [`[mcp.<name>]`](#mcp-servers) in each provider's spelling, so a body can refer to a granted MCP tool without hardcoding one provider's id. For the declarations in [MCP servers](#mcp-servers):

| Provider | `{{ mcp_tool("quip", "search_documents") }}` | `{{ mcp_tool("atlassian", "get_issue") }}` |
| --- | --- | --- |
| Claude | `mcp__quip__search_documents` | `mcp__plugin_work-tools_atlassian__get_issue` |
| OpenCode | `quip_search_documents` | `jira_get_issue` |
| Cursor | `quip:search_documents` | `atlassian:get_issue` |

A provider block's [`tool-names`](#mcp-servers) replaces the tool argument of `mcp_tool()` with the mapped name in that provider's spelling.

Cursor documents no name its model sees for an MCP tool, so agentspec uses `<server>:<tool>`, the form Cursor's permission docs use; `[mcp.<name>.cursor] server` overrides `<server>`. The server must be declared and the tool name must match `[A-Za-z0-9_-]+`, or rendering fails. Rendering also fails when a declared `tool-names` map lacks the tool or sets it to `false`. `mcp_tool()` does not check that the spec grants the tool it names, so pair each reference with a matching `capabilities.mcp` grant.

## Usage

```sh
agentspec compile                # compile only
agentspec validate               # validate specs and render each provider's templates, without generating output
agentspec sync                   # compile and sync to all configured targets
agentspec sync --dry-run         # preview without making changes
agentspec sync --force           # allow overwriting user-owned destination files
agentspec sync --provider claude --mode user # CLI-only sync for one provider
agentspec remove                 # reverse a prior sync
agentspec inspect                # report configured values that reached no generated file
agentspec prune                  # strip orphaned entries from host config files
agentspec hook test <hook-id>    # run a hook through the shim, showing each stage
agentspec completions <shell>    # print a shell completion script
```

## Configuration

Place an `agentspec.toml` in your project root.

```toml
# All sections are optional. Defaults shown where applicable.

[spec]
sources_dir = "spec" # Directory where your spec sources are located. Must exist. Can use relative or absolute paths.
ignore = [] # See "Ignoring files" above for details.

[compile]
output_dir = "generated" # Output for the compile command. Can be a relative or absolute path.

[presets.architect] # See "Model presets" documentation below
claude = { model = "opus" }
opencode = { model = "openai/gpt-5.3-codex", variant = "xhigh" }
cursor = { model = "claude-opus-4-6" }

[sync.<claude|cursor|opencode>] # See "Sync" documentation below
mode = "user"
# prefix = "tw"             # namespace prefix for synced file names
# content-prefix = "tw:"    # content-reference prefix (defaults to "{prefix}-")
# overwrite = false         # allow overwriting user-owned files
# dir = "/path/to/output"   # base directory (only used with mode = "plugin")
# plugin-name = "my-plugin"  # required when mode = "plugin"; controls skill namespace + marketplace slug
# plugin-version = "0.1.0"   # optional; any string (neither provider enforces SemVer)
# plugin-description = "..."  # optional human-readable description
# plugin-author = { name = "Name", email = "name@example.com" }  # optional author (email optional)
# plugin-repository = "https://github.com/you/repo"  # optional; passed through to the plugin manifest
# plugin-license = "MIT"     # optional; passed through to the plugin manifest
```

## Model presets

Model presets allow you to specify models in your specs in a provider-neutral way. Rather than hard-coding a specific model name you define "presets" for each of your use-cases in `agentspec.toml`:

```toml
[presets.architect]
claude = { model = "opus", effort = "high" }
opencode = { model = "openai/gpt-5.3-codex", variant = "xhigh" }
cursor = { model = "claude-opus-4-6" }

[presets.balanced]
claude = { model = "sonnet" }
opencode = { model = "openai/gpt-5.3-codex", variant = "medium" }
cursor = { model = "claude-sonnet-4-5" }

[presets.fast]
claude = { model = "haiku" }
opencode = { model = "openai/gpt-5.3-codex", variant = "low" }
cursor = { model = "fast" }
```

Besides naming a model, a preset can say how hard that model should think. Each provider block uses **that provider's own spelling** for the setting, because there is no provider-neutral effort vocabulary to translate between: the legal values are a function of the model in all three providers. A key is only accepted in the block whose provider defines it; an unrecognized key is a parse error rather than a silent no-op.

| Provider | Preset key | Renders as |
| --- | --- | --- |
| Claude | `effort` | an `effort:` frontmatter key |
| Cursor | `effort`, `fast`, `context`, `params` | a `[effort=…,fast=…,context=…,…]` suffix on the model id |
| OpenCode | `variant` | a `variant:` frontmatter key, sibling to `model:` |

Claude's `effort` is a closed enum: `low`, `medium`, `high`, `xhigh`, or `max`. Anything else fails when `agentspec.toml` is parsed, with an error naming the offending field, so a typo never reaches a generated file. It renders as an `effort:` frontmatter key alongside `model:`, and it is independent of `model` — a Claude block may set `effort` with no `model` beside it.

**Claude applies `effort` on some invocation paths and not others**, and it says nothing on the paths where it does not. Measured against Claude Code's outbound requests: an agent's `effort` governs the request when that agent is invoked as a **delegated subagent**, but not when it is the session's own agent. A skill's `effort` governs when the skill is the session's **entry prompt** or is **forked**. When the skill is model-invoked mid-session, its `effort` governed the turn that follows on Claude Code 2.1.306, the newest version measured, and did not on 2.1.232 through 2.1.287. On those earlier versions a skill that is only agent-invocable carries `effort:` into its generated file and never has it applied. agentspec emits the key wherever the preset sets it and does not warn about this.

agentspec does **not** verify that an effort value is supported by the model named beside it. That is deliberate: all three providers degrade silently when it is not — Claude clamps an unsupported level down to the highest supported one at or below it, without warning — so agentspec warrants the format it composes, not that the value is meaningful for that model.

### Cursor's model options

Cursor encodes its options as a bracket suffix on the model id rather than as separate frontmatter keys, so agentspec composes one from the named fields you set:

```toml
[presets.deep_review]
cursor = { model = "claude-opus-5", effort = "high", fast = false, context = "300k" }
# renders as → model: claude-opus-5[effort=high,fast=false,context=300k]
```

| Field | Type | Notes |
| --- | --- | --- |
| `effort` | string | Not an enum, unlike Claude's. Cursor documents its legal values as varying by model and discoverable only at runtime, so there is no static set to encode — an enum would reject values Cursor already accepts. |
| `fast` | bool | Written `false`, not `"false"`. agentspec renders a `false` rather than skipping it; whether Cursor acts on an option whose value matches the model's default is not observable — `experiments/cursor-subagent-effort/` records `fast=false` as uninformative on that oracle. |
| `context` | string | A magnitude such as `"300k"`. See the note below. |
| `params` | table | Escape hatch for any other bracket option — `params = { optimize_for = "cost" }` composes `[optimize_for=cost]`. |

**Cursor's option set is open-ended, so `params` is not optional trivia.** Cursor documents bracket options as using "the same `id=value` pairs as the SDK's model parameters", states that parameter ids and values vary by model, and makes the catalog account- and team-specific — discoverable only through `Cursor.models.list()`. `optimize_for` (`cost` / `balanced` / `intelligence`, on Router models) is a documented example with no named field here. The three named fields are the ones agentspec can type and document; `params` carries the rest under the same rules.

**Cursor's `model` must be a bare identifier.** agentspec is the sole writer of the bracket string, so a hand-written `model = "claude-opus-5[effort=high]"` is rejected — the error names the field to move the option to. Two spellings of one option cannot coexist, which is also why a `params` key matching a named field is rejected rather than merged. The ban relocates a setting rather than removing one, because `params` accepts whatever agentspec has no field for.

One thing stays inexpressible: Cursor's `composer-2.5[]`, where _empty_ brackets select the standard variant rather than the fast one. agentspec emits a bare model when no options are set, so there is no way to ask for an empty bracket. Use `fast = false`, which Cursor documents as selecting the same standard variant explicitly.

For the same reason as the bracket ban, none of `[`, `]`, `,`, or `=` may appear in `model`, `effort`, `context`, or any `params` key or value. Cursor documents no escaping syntax for its bracket grammar, so a delimiter inside a value would forge an option the preset never declared — `effort = "high,context=1m"` would otherwise compose `model: claude-opus-5[effort=high,context=1m]`. These are rejected at validation time rather than escaped, since there is no escaping convention to compose against.

**About `context`:** agentspec composes it from Cursor's published syntax, but Cursor exposes no way to observe the option taking effect — its resolved view flattens the model string and hides `context` whether it was honored or discarded. What _is_ measured, by `experiments/cursor-subagent-bracket-tolerance/`, is that a bracket carrying `context` still applies the options beside it. So agentspec passes `context` through without warranting its effect.

### Execution presets reach skill files on Claude only

This covers `model` as well as `effort`. Cursor's skill schema has no model field at all, so nothing from a preset's Cursor block reaches a generated Cursor skill file. OpenCode reads `variant` on agents and commands but does not surface it on skills, so a skill that is only agent-invocable carries neither `model` nor `variant` in its generated OpenCode file, whatever its preset sets. Only Claude's `SKILL.md` carries them. A preset set on a skill spec is silently inert on the other two providers.

The same is true of `capabilities.tools`: OpenCode reads a `permission` map on agents but no tool restriction on skills, so declared tools do not reach a generated OpenCode skill file either.

**Cursor reads no tool restriction on any file kind.** Its documented subagent fields are `name`, `description`, `model`, `readonly`, and `is_background`, and a subagent inherits every tool from the parent conversation; Custom Modes, which could restrict tools per mode, were removed in Cursor 2.1, and every remaining control gates approval rather than availability. So `capabilities.tools` reaches no generated Cursor file at all — not an agent file, not a skill file. `agentspec inspect` reports this as a loss against each spec that declares tools; on a library of any size it is the largest single group in the report.

An OpenCode `variant` set with no `model` beside it is accepted and inert — unlike Cursor's options, which are rejected without a `model`, because Cursor cannot express them apart from one.

**OpenCode applies a `variant` only when the agent's declared model is the one the session actually resolves.** Reading OpenCode's source, an agent's `variant` survives only if the agent declares a `model`, the resolved model equals that declared model, and that model's catalog entry lists the variant name. So an agent generated from a preset that sets both `model` and `variant` still loses its variant whenever the session is running a different model — switching models mid-session is enough. agentspec cannot detect this: which model a session resolves is decided long after `agentspec sync` has run. The generated frontmatter is correct in every such case; the value simply does not reach the request.

### Referring to a preset

Name the preset in a spec's `execution` block. For example, in `spec/agents/example-agent.md`:

```
id: example-agent
description: Example agent
execution:
  preset: architect # Refers to a preset in your `agentspec.toml`
```

## MCP servers

A spec grants an MCP server's tools by the server's logical name, which `agentspec.toml` declares once under `[mcp.<name>]`. A hook names the MCP tools it runs on through the same declarations, in its [`mcp` table](#mcp-tools). Each provider block says how that provider registers the server, when it differs from the logical name:

```toml
# Registered as `quip` by every provider, outside any plugin. An empty
# table is a complete declaration.
[mcp.quip]

# Bundled in the Claude plugin `work-tools`, registered as `jira` in
# OpenCode, and as `atlassian` (the logical name) on Cursor.
[mcp.atlassian.claude]
plugin = "work-tools"

[mcp.atlassian.opencode]
server = "jira"
```

| Block | Keys | Default |
| --- | --- | --- |
| `[mcp.<name>.claude]` | `server`, `plugin`, `tool-names` | `server` is the logical name; no plugin; every tool keeps its logical name |
| `[mcp.<name>.opencode]` | `server`, `tool-names` | the logical name; every tool keeps its logical name |
| `[mcp.<name>.cursor]` | `server`, `tool-names` | the logical name; every tool keeps its logical name |

An absent block, or a block with no `server`, means the provider registers the server under its logical name. Every name — the logical name, each `server`, and `plugin` — must match `[A-Za-z0-9_-]+`, the only characters every provider leaves unchanged in a tool id.

`tool-names` maps a logical tool name, as specs grant it and name it in `mcp_tool()`, to the real name of the server that provider reaches, so one spec can serve servers whose equivalent tools are named differently. A value is either a real name or `false`, which marks a tool that server has no equivalent of. Every key, and every real name, must match `[A-Za-z0-9_-]+`. Several keys may share a value, for a server whose one tool serves several logical tools; Claude and OpenCode then grant that tool once, and every `mcp_tool()` reference to those logical tools names it. A grant then reaches the whole real tool, so granting one of those logical tools grants what the others name too. Once a block declares the map, `agentspec validate` requires an entry, a real name or `false`, for every named tool that provider writes: Claude writes agent and skill grants, OpenCode writes agent grants only, Claude and Cursor write hook matchers, and every provider writes `mcp_tool()` references. A tool that a hook lists therefore needs an entry on both Claude and Cursor, unless the hook's `providers` list leaves one out. A whole server, granted or named by a hook, needs no entry. Use an identity entry (`x = "x"`) for a tool whose name is unchanged. A tool set to `false` is left out of every grant and hook matcher the provider writes, `mcp_tool()` fails on it, and `agentspec inspect` lists it under `dropped by config`.

```toml
[mcp.tracker.claude]
server = "company_jira"
tool-names = { getJiraIssue = "get_issue", searchJiraIssuesUsingJql = "search", getAccessibleAtlassianResources = false }
```

A hook does not use `[mcp.<name>.cursor] server`, because Cursor does not tell hooks which server a call is for.

**OpenCode server names must not overlap.** OpenCode names an MCP tool `<server>_<tool>`, so the permission key granting one server's tools also matches the tools of any server whose name extends it past an underscore. `agentspec validate` rejects two declared servers whose OpenCode names are equal, or where one is the other followed by `_` (`fx` beside `fx_extra`), and asks for a distinct `[mcp.<name>.opencode] server`. The same rule reserves the names of the two permissions agentspec writes into every restricted agent's map, `external_directory` and `doom_loop`, and of OpenCode's built-in `plan_enter` and `plan_exit`, so a server named `external` or `plan` is rejected too.

**Declared names are a contract the generated output places on whoever runs it**, such as a published plugin's consumers or a teammate who clones the project. agentspec never checks them against the MCP servers installed on the machine that compiles, which in CI is usually none.

### Claude

agentspec writes each grant into an agent's `tools` and a skill's `allowed-tools`. The MCP entries follow the built-in tools, sorted by id:

| Grant | Server outside a plugin | Server bundled in a plugin |
| --- | --- | --- |
| `{ tools: [<tool>] }` | `mcp__<server>__<tool>` | `mcp__plugin_<plugin>_<server>__<tool>` |
| `{ tools: all }` | `mcp__<server>__*` | `mcp__plugin_<plugin>_<server>__*` |

`<server>` is `[mcp.<name>.claude] server`, or the logical name. `<tool>` is the tool's real name under `tool-names`, or its name in the grant; a tool set to `false` writes no entry, and a grant whose every tool is `false` writes none for that server. Because Claude joins the parts of an id with `__`, and a plugin to its server with `_`, `agentspec validate` rejects a Claude server or plugin name that contains `__` or starts or ends with `_`, and two declarations whose prefixes compose to the same string, such as `[mcp.a.claude] server = "x"` beside `[mcp.x]`. The whole-server form is `__*` for both kinds of server, because a plugin-bundled server has no bare `mcp__plugin_<plugin>_<server>` spelling that agentspec has confirmed. On an agent the list restricts what the subagent is offered; on a skill it pre-approves the tools for the turn that runs the skill.

agentspec writes neither of Claude's MCP resource tools (`ListMcpResourcesTool`, `ReadMcpResourceTool`), so an agent that declares `capabilities.tools` reads no MCP resources.

### OpenCode

agentspec writes each grant on an agent as an `allow` in its `permission` map, after the built-in tools' allows and before the restated `external_directory` and `doom_loop`, sorted by key:

| Grant                 | Permission key    |
| --------------------- | ----------------- |
| `{ tools: [<tool>] }` | `<server>_<tool>` |
| `{ tools: all }`      | `<server>_*`      |

`<server>` is `[mcp.<name>.opencode] server`, or the logical name. `<tool>` is the tool's real name under `tool-names`, or its name in the grant; a tool set to `false` writes no entry, and a grant whose every tool is `false` writes none for that server.

**A whole-server grant matches by name, not by server.** OpenCode names an MCP tool `<server>_<tool>` and matches `<server>_*` against every tool whose name begins `<server>_`, so it also allows the tools of an undeclared server named `<server>_...` (`experiments/opencode-agent-mcp-server-glob/`), and by the same name match, though unmeasured, a custom tool named that way. agentspec cannot detect this, because which servers and tools exist is decided where the output runs, so `agentspec inspect` warns whenever an agent grants a whole server. The [overlap rule](#mcp-servers) keeps two declared servers from matching each other's tools. As with a built-in tool's `allow`, a grant's `allow` also overrides your OpenCode config's rules for the tools it names, so `quip: { tools: all }` re-allows a `quip_` tool your config denies.

OpenCode reads no tool restriction on skills or commands, so a grant on a skill reaches neither file, and `agentspec inspect` reports it as not delivered there.

## Sync

`agentspec sync` compiles specs and distributes the generated output to the appropriate location for each provider. Sync targets are configured in `agentspec.toml` under `[sync.<provider>]`.

```toml
# All fields are optional. Only mode is shown; the rest default to off/absent.

[sync.claude]
mode = "user"
# prefix = "tw"
# content-prefix = "tw:"
# overwrite = false
# dir = "/path/to/output"
```

| Field | Default | Description |
| --- | --- | --- |
| `mode` | `"user"` | `"user"` syncs to the tool's user-level config dir (e.g. `~/.claude/`).<br>`"project"` syncs to the project-local config dir (e.g. `.claude/`).<br>`"plugin"` syncs a self-contained plugin tree (including provider plugin manifest) to an explicit directory set by `dir`; requires `plugin-name`. |
| `prefix` | `null` | Namespace prefix applied to synced file names. Can be useful for avoiding collisions with user-owned files or specs from plugins. See [Prefix behavior](#prefix-behavior) below. |
| `content-prefix` | `null` | Literal prefix for content references (model-facing names). Includes its separator (e.g., `"tw:"` → `tw:skill-name`). When unset, defaults to `"{prefix}-"`. See [Content-reference prefix](#content-reference-prefix). |
| `overwrite` | `false` | When `true`, allows overwriting user-owned files at sync destinations (with backup). Can also be set per-invocation with `--force`. |
| `dir` | `null` | Base directory for synced output when `mode = "plugin"`. Subdirectories (`agents/`, `skills/`, `rules/`, `commands/`, `hooks/`, `.claude-plugin/`, `.cursor-plugin/`) are created automatically. |
| `plugin-repository` | `null` | Optional string written to the plugin manifest's `repository` field when `mode = "plugin"`. |
| `plugin-license` | `null` | Optional string written to the plugin manifest's `license` field when `mode = "plugin"`. |

### Prefix behavior

When `prefix` is set, the naming convention varies by provider:

| Provider | Prefix behavior | Invocation example |
| --- | --- | --- |
| Claude | Dash prefix on paths (`tw-commit.md` for agents, `tw-commit/` for skills) | `tw-commit` |
| OpenCode | Commands sync under a prefix subdirectory (`commands/tw/commit.md`); agents/skills use dash-prefixed names | `/tw/commit` |
| Cursor | Path uses dash prefix (`tw-commit/...`) | `tw-commit` |

#### Content-reference prefix

By default, content references (via `{{ specs.skill.foo.name }}`) use the same prefix format as file paths: `{prefix}-{id}`. To use a different format (for example, Claude Code plugins require the colon-namespaced form `tw:skill-name`) set `content-prefix` explicitly:

| Config                                    | File path    | Content reference |
| ----------------------------------------- | ------------ | ----------------- |
| `prefix = "tw"`                           | `tw-commit/` | `tw-commit`       |
| `content-prefix = "tw:"`                  | `commit/`    | `tw:commit`       |
| `prefix = "tw"`, `content-prefix = "tw:"` | `tw-commit/` | `tw:commit`       |

`content-prefix` is a literal string prepended directly to the spec ID. The separator (`:`, `-`, etc.) is part of the value itself.

### Collision detection

By default, `sync` will error when a user-owned file already exists at a destination path. To resolve a collision you can choose one of:

- Use `--force` to overwrite the file
- Set a `prefix` so the synced files will have a different name
- Enable `overwrite` in your `agentspec.toml` (with backup)
- Remove the conflicting file manually

#### Manifest tracking

`sync` writes a `.agentspec-manifest.json` file in each destination directory it manages (e.g. `~/.claude/agents/.agentspec-manifest.json`). This manifest tracks which files agentspec owns so it can distinguish them from your hand-written files.

On each sync, the manifest enables:

- **Stale cleanup** — files that were previously synced but are no longer produced by the current compile are automatically deleted.
- **Collision detection** — if a file exists at a destination path but isn't in the manifest, sync treats it as user-owned and errors rather than overwriting it (unless `--force` is used).
- **Skip unchanged** — files whose content hasn't changed since the last sync are left untouched.

When `--force` overwrites a user-owned file, the original is backed up as `<filename>.bak.<timestamp>` in the same directory before being replaced.

## Remove

`agentspec remove` reverses a prior `sync` by removing all agentspec-tracked files and configuration.

```sh
agentspec remove                       # every provider configured under [sync.<provider>]
agentspec remove --provider claude     # narrow to one provider (repeatable / comma-separated)
agentspec remove --dry-run             # preview every file/manifest deletion without writing
```

### What is not removed

- **`generated/<provider>/`** — `compile` output is independent of `sync`; `remove` reverses `sync`, not `compile`.
- **`.bak.<timestamp>` files** — backups created when `sync --force` overwrites a user-owned file are not in the manifest. Clean them up by hand if you no longer need them: `find ~/.claude -name '*.bak.*' -delete`.
- **Files agentspec did not write** — anything not recorded in `.agentspec-manifest.json` is treated as user-owned and left alone, even if it looks like agentspec output. The manifest is the source of truth.

## Inspect

`agentspec inspect` reports every value you configured that reached no generated file, each tool a `tool-names` entry dropped, each spec a `providers` list keeps from a provider, and the measured limitations of the providers it covers. It writes nothing.

Unlike `sync`, it defaults to every provider agentspec supports rather than the ones configured under `[sync.<provider>]` — a value dropped by a provider you have not configured yet is still worth seeing before you configure it. Use `--provider` to narrow.

```sh
agentspec inspect                    # every provider
agentspec inspect --provider cursor  # narrow to one provider (repeatable / comma-separated)
agentspec inspect --verbose          # list the specs behind each counted line
```

`compile --verbose` and `sync --verbose` print the same report inline; a default `compile` or `sync` prints none of it. A loss is a permanent consequence of a configuration you chose on purpose, equally true on the first sync and the hundredth, so it is something to consult rather than something to be told repeatedly.

### The four sections claim different things

**`not delivered`** is agentspec's own warranty about its own output, and it is certain. agentspec composed the bytes, so "no Cursor skills file carries `model`" is a fact about a file you can open. A per-spec line names the spec, the setting, and the file kind the value failed to reach; where every spec configuring a setting lost it, the group collapses to one counted line and `--verbose` lists the specs behind it. A lost `matcher.<name>` is never collapsed: each line names the hook whose matcher leaves the name out on that provider. The name is a canonical tool, a canonical subagent type, or a provider's own name for an MCP tool. A hook that names an MCP tool in both providers' forms always gets one such line for each, and still fires on both. A lost `mcp.<server>` of a hook always has a line of its own too: that provider's hooks cannot select a whole server. A lost spec body names no file kind, because the point is that no file was emitted. For a hook, whose script is copied either way, it means that nothing registers the script to run.

**`provider limitations`** are measured claims about how a provider's runtime treats bytes agentspec delivered successfully. These are probe-backed rather than inferred, and each cites [`docs/hooks-canonical.md`](docs/hooks-canonical.md) so you can check what was measured, against which version, and when. The line for hooks that list MCP tools on Cursor names no hook, because it is true of every one. The line saying that Cursor may not run a plugin's hooks depends on how you ship: it appears only when `[sync.cursor]` has `mode = "plugin"`, or when `sync` runs in that mode.

**`dropped by config`** names each tool that a spec grants or a hook's `mcp` table lists, and that your own `[mcp.<server>.<provider>] tool-names` entry sets to `false`. A grant is named here only on a file kind where that provider writes it; elsewhere the grant was never written, so it stays under `not delivered`. Unlike a loss, the fix, if one is needed, is in that entry: a wrong `false` for a tool the server offers under another name strips the tool from every spec that names it. One line counts the agents and skills a tool was dropped from, and `--verbose` lists them. A hook that loses a tool always has a line of its own.

**`limited by spec`** counts, per provider, the specs whose `providers` list leaves that provider out. It reports a choice you made, so no `not delivered` line is raised for those specs on that provider. `--verbose` lists the specs behind each line.

### Nothing renders as delivered

The report has no success state, and that is deliberate. agentspec can warrant that a value reached a file; it cannot warrant that the provider honors it. The standing example is documented above: OpenCode discards an agent's `variant` whenever the session resolves a model other than the one the agent declares, which is decided long after `sync` has run. A "delivered ✓" beside that would read as "working" and would be worse than saying nothing.

For the same reason `inspect` exits zero whether or not it finds anything. A loss is a fact, not a failure — `validate` is the command that fails, and it keeps its own meaning: a clean run means these specs are safe to compile.

## Prune

`agentspec prune` strips orphaned agentspec entries from host config files. It consults no `[sync.<provider>]` configuration, so it reaches entries left behind by a provider you have already deleted from `agentspec.toml` — which `remove` can no longer act on.

```sh
agentspec prune                    # every provider
agentspec prune --provider claude  # narrow to one provider (repeatable / comma-separated)
agentspec prune --dry-run          # preview without writing
agentspec prune --verbose          # list every checked path, including those with no entries
```
