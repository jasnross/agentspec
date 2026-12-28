# claude-hook-mcp-matchers

**Question:** Which MCP tool calls does a hook matcher for one tool, and one for a whole server, select on Claude Code, for a server outside a plugin and for one a plugin bundles?

**Driver:** `billed`. A command answers the question with no human step, but every arm spends a billed model call, so `just probe-run` withholds this package unless `--billed` is passed.

**Depth:** `null`. The finding is about which hooks run for a tool call, which sits off the config-rendering chain.

## Why it matters

Claude Code gives hooks an MCP tool's name with its server in it, `mcp__<server>__<tool>`, or `mcp__plugin_<plugin>_<server>__<tool>` for a server a plugin bundles. `ClaudeAdapter::mcp_tool_matcher` writes a hook's matcher from these names, and `docs/hooks-canonical.md` tells authors which names to expect. A matcher in a form Claude Code does not read never runs the hook and raises no error, and one that matches too much runs a hook on tools its author did not name.

## The arms

Each arm runs `claude -p` with its tools under `--allowedTools` and `--effort low`, and the prompt asks for every tool in turn. The stub server `lib/stubs/fx_server.py` serves the tools `alpha` and `alpha_more`, so a matcher for `alpha` that also matched longer names would show.

| Arm | Server | Tools called |
| --- | --- | --- |
| `config` | `probe-one` and `probe-two`, by file | `alpha` and `alpha_more` of the first, `alpha` of the second |
| `plugin` | `fx`, bundled in the plugin `fxp` | `alpha` and `alpha_more` |

Each arm's `.claude/settings.json` holds three `PreToolUse` entries:

| Case     | Matcher in `config`     | Matcher in `plugin`         |
| -------- | ----------------------- | --------------------------- |
| `any`    | absent                  | absent                      |
| `exact`  | `mcp__probe-one__alpha` | `mcp__plugin_fxp_fx__alpha` |
| `server` | `mcp__probe-one__.*`    | `mcp__plugin_fxp_fx__.*`    |

The marker travels in the prompt, so `marker_field` is `MarkerField.MESSAGES`.

## The oracle

Each hook adds context that holds the line `PROBE-FIRED <case> <tool>`, and Claude Code sends that context to the model in a later request. The assertion returns, for each arm, the distinct lines of that form in any request. Only a whole line counts, so the hook's raw output passed along as text would not.

Runs for `ToolSearch` are not counted. Claude Code offers that tool to load an MCP tool, and the `any` hook runs for it too, but whether the model calls it is the model's choice.

## The gates

A gate failure keeps the workspace and exits 1 without recording.

- **Model.** Every request declaring an effort ran on the pinned model.
- **ToolAnswered.** The model called each of the arm's tools, and at least one call to each was answered. `calls_ran` asks for more, and this gate names the arm and the tool when the model never called it.
- **`calls_ran`.** Some call to each tool was answered with the text its own server replies with. Without it, a call that failed, such as one to a server that never connected, would run no hook and read as a matcher that does not match.
- **`hooks_ran`.** The `any` hook ran for an MCP tool in every arm. Without it, a run whose hooks never loaded would read as three matchers that match nothing.

The run also refuses before it spends anything when `jq` is missing, because every hook command runs it.

## Isolation

The arms run on the operator's login, in the operator's real home.

- The arrange step makes each project a git repository, because Claude Code looks for project skills in every directory from the project up to the home or a repository's root. The repository has a git user of its own, since Claude Code tells the model the repository's user.
- The `plugin` arm blocks one tool by name, `mcp__claude-code-remote__list_events`. Claude Code 2.1.356 offers a signed-in run that tool by itself, and the family's isolation gate refuses a run that is offered it. `--strict-mcp-config` keeps the tool out of the `config` arm, but would remove the plugin's own server from this one.
- `ANTHROPIC_BASE_URL`, `ENABLE_TOOL_SEARCH`, `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS` and `CLAUDE_CODE_MCP_STARTUP_WAIT_MS` are removed from the run's environment, so it uses the real API and Claude Code's default way of loading MCP tools. Every `GIT_*` variable is removed too, so an exported one cannot point the run at the operator's repository or replace the project's git user.

A kept workspace can hold the account's details and the operator's home path. The committed samples hold neither.

## Findings

On 2.1.356, all three matcher forms select what they name, for a server from an MCP config file and for one a plugin bundles. The matcher for `alpha` ran for that tool alone and not for `alpha_more`. The matcher ending in `.*` ran for every tool called on its server, and in the `config` arm not for the second server's.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run on 2026-12-28, and yields `expected`. The other samples are edited copies of it:

| Sample | Edit | What it shows |
| --- | --- | --- |
| `edited-exact-missing` | the `config` arm's `exact` line is removed | the assertion differs |
| `edited-no-hooks` | the `plugin` arm's `PROBE-FIRED` lines are removed | `hooks_ran` refuses the run |
| `edited-call-failed` | the call to `probe-two` gets an error, and no hook runs for it | `calls_ran` refuses the run |

## Limits

Only `PreToolUse` is measured. No arm covers a list of tools joined by `|`. The measured names hold lowercase letters and `_`, and `-` only in the name of a server outside a plugin, so other characters are not covered.
