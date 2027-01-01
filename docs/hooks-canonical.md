# Canonical Hook Payload Schema

agentspec's hook system uses a provider-neutral wire format on stdin and stdout, regardless of whether the hook is running under Claude Code or Cursor. This document is the reference for what that wire format looks like, when it diverges from provider behavior, and how to write portable hooks against it.

## Why a canonical schema

Claude Code and Cursor each have their own hook payload shape — different field names (`session_id` vs. `conversation_id`), different output dialects (nested `hookSpecificOutput.permissionDecision` vs. flat `permission`), and divergent semantics for subagent firings. A hook script written against one provider's shape doesn't port to the other without explicit translation.

agentspec wraps every user hook script with a per-event POSIX shell shim that translates between the provider's native shape and a single canonical shape. The user's script sees canonical JSON on stdin and emits canonical JSON on stdout. One script runs under both providers. What its answer does can still differ by event and provider, and [What each answer does, by event](#what-each-answer-does-by-event) lists the differences.

The shim is generated at agentspec-compile time, ships as plain `#!/usr/bin/env sh` + `jq`, and has no Rust-binary runtime dependency on the user's machine. Every shim carries both Claude and Cursor jq dialects and auto-detects the host at runtime, so inside a plugin compiled for one provider it still translates input and output for whichever provider runs it (cross-host scenarios). A hook with an `mcp` table has limits inside the other provider, which [Hooks on MCP tools](#hooks-on-mcp-tools) lists.

## Runtime prerequisites

The shim invokes [`jq`](https://jqlang.org/) three times per hook firing — once to detect the host provider, once to translate provider stdin into canonical JSON, and once to translate the script's canonical stdout into provider stdout. `jq` must be installed on the user's machine and on `PATH` at hook-fire time.

| Platform        | Install command                                         |
| --------------- | ------------------------------------------------------- |
| macOS           | `brew install jq`                                       |
| Debian / Ubuntu | `sudo apt install jq`                                   |
| Fedora / RHEL   | `sudo dnf install jq`                                   |
| Arch            | `sudo pacman -S jq`                                     |
| Alpine          | `apk add jq`                                            |
| Windows         | Not supported in v1 (POSIX shim is macOS / Linux only). |

If `jq` is not on `PATH` when the shim fires, the shim prints the following stderr message and exits 1 before the user's script runs:

```
agentspec [my-hook]: jq is required for canonical hook translation but was not found on PATH. Install jq (e.g., `brew install jq`, `apt install jq`) and reload the hook host.
```

The hook host (Claude Code / Cursor) sees the non-zero exit and surfaces the error.

Auto-installation of `jq` into each plugin's persistent-data directory (`${CLAUDE_PLUGIN_DATA}` / `${CURSOR_PLUGIN_DATA}`) is on the roadmap — see [Documented Limitations](#documented-limitations) below.

## Script invocation and argv

A hook entry in `hooks.toml` may set `args`, a list of literal strings passed to the script as positional arguments, alongside the canonical payload on stdin:

```toml
[hooks.audit-strict]
events = ["pre_tool_use"]
script = "scripts/audit-bash.sh"
args = ["--strict"]
```

The shim consumes its own positionals (the script path and the hook id) before invoking the script, so the script's positional numbering is independent of how the shim itself was invoked: an entry's `args` always start at the script's `$1`, in the order they're written in `hooks.toml`. A script that reads no positionals is unaffected by `args`, which add no field to the canonical payload. The hook id is consumed as a positional but delivered to the script as the canonical `hook_id` field, not as an argument. A script can detect whether it received arguments directly as `$#`.

An entry for a server of a hook's `mcp` table puts `--mcp` and a selection before the script path. The selection is JSON that names the tool calls the entry covers. The shim consumes both, so the script's own arguments still start at `$1`. When the provider's input names no tool, the shim can't check the call, so it prints an error and exits 1 without running the script.

agentspec quotes every value unconditionally before composing the provider's command string; `hooks.toml` resolves no templating inside `args`, so values are literal text, never shell syntax. Argument values are copied verbatim into the user's `settings.json` or `hooks.json` by `sync`, so they are not a place for secrets.

### The hook log

Set `AGENTSPEC_HOOK_LOG` to a file's path, in the environment the provider runs in, to see what each hook run did. Every hook run that reads its input appends to that file: the provider's input, the canonical input, the script's output and exit code, and any answer the provider got. A run that fails partway logs what it reached and prints its error to stderr. When `jq` is missing, or the script is missing or not executable, it logs nothing.

When an entry for an `mcp` server does not cover the called tool, the shim skips the script. The log then holds a `skipped` line, followed by the tool name the shim received and the tools the entry covers.

The file records each hook's full input, so it can hold private text, such as prompts and file contents.

## Canonical input fields

Every canonical input payload contains the same **envelope** fields, plus event-specific fields. The envelope is identical across events; only the event-specific tail differs.

### Envelope (all events)

| Field | Type | Optional | Source: Claude | Source: Cursor |
| --- | --- | --- | --- | --- |
| `schema_version` | `string` | no | literal `"1.4.0"` | literal `"1.4.0"` |
| `provider` | `"claude"`/`"cursor"` | no | literal `"claude"` | literal `"cursor"` |
| `event` | snake_case enum | no | derived from event | derived from event |
| `hook_id` | `string` \| `null` | yes | the invoking `hooks.toml` entry's id (the shim's argument after the script path) | the invoking `hooks.toml` entry's id (the shim's argument after the script path) |
| `session_id` | `string` | no | `session_id` | `parent_conversation_id` on `subagent_start` and `subagent_stop`; `parent_agent_id` on any other event inside a subagent; `conversation_id` otherwise |
| `agent_id` | `string` \| `null` | yes | `agent_id` (if present) | `subagent_id` on `subagent_start`; `child_conversation_id` on `subagent_stop`, or `subagent_id` when that is missing; `conversation_id` on any other event with `parent_agent_id`; `null` otherwise |
| `cwd` | `string` (path) | no | `cwd` | `workspace_roots[0]` |
| `transcript_path` | `string` \| `null` | yes | `transcript_path` | `transcript_path` (may be absent on first prompt of a new conversation) |
| `provider_raw` | object | no | full provider stdin verbatim | full provider stdin verbatim |

**Subagent identity model.** `agent_id` names the subagent a hook runs for, and is `null` in the main conversation. `session_id` names the conversation the hook belongs to. For a subagent, that is the conversation that started it on Cursor, and the main session on Claude Code, however deeply the subagent is nested. Claude Code sends both. Cursor gives each subagent a conversation of its own, so the shim works both out from the fields in the table. [Subagent IDs on Cursor](#subagent-ids-on-cursor) lists where the result differs from Claude Code's.

**Hook identity.** `hook_id` names the `hooks.toml` entry whose command invoked the shim, so one script registered under several entries can tell them apart. It is the same under both providers, because agentspec writes it into the hook command rather than reading it from the provider payload. It is `null` when the shim is invoked without a hook id; every command agentspec compiles supplies one. Payloads produced by shims compiled before schema 1.1.0 omit the field entirely, so a script reading it should treat `null` and absent alike, for example `jq -r '.hook_id // empty'`.

### Per-event tail

The event discriminator `event` is set to one of the snake_case names below. Event-specific fields:

| Event | Event-specific canonical fields |
| --- | --- |
| `pre_tool_use` | `tool_name: string`, `tool_use_id: string`, `tool_input: object`, optional `mcp_server` and `mcp_tools` |
| `post_tool_use` | `tool_name`, `tool_use_id`, `tool_input`, `tool_response`, optional `mcp_server` and `mcp_tools` |
| `post_tool_use_failure` | `tool_name`, `tool_use_id`, `tool_input`, `tool_response`, optional `mcp_server` and `mcp_tools` |
| `session_start` | (envelope only) |
| `session_end` | (envelope only) |
| `stop` | `stop_hook_active: boolean` |
| `pre_compact` | (envelope only) |
| `subagent_start` | (envelope only) |
| `subagent_stop` | `stop_hook_active: boolean` |
| `user_prompt_submit` | `prompt: string` |

**MCP tool calls.** The three tool events also carry two optional fields, `mcp_server: string | null` and `mcp_tools: string[]`. `mcp_server` is the server's name in `agentspec.toml`, or null when the provider did not say which server the call is for, as on Cursor. `mcp_tools` lists every name the called tool could be, as the hook or a `tool-names` map in `agentspec.toml` writes it, so it can hold more than one. A tool that neither names keeps its own name. Both are absent unless the script ran through a hook's `mcp` table, and in payloads from shims compiled before schema 1.4.0.

`tool_use_id` is always a string but may be the empty string when the provider omits the field (rare in practice — both providers normally populate it on tool events).

`tool_response` is provider-shaped in v1 (Claude emits an object; Cursor emits a JSON-encoded string). See [Documented Limitations](#documented-limitations).

**Repeat stops.** `stop_hook_active` is `true` when a stop hook has already kept the agent, or the subagent, working. A stop hook should check it before it keeps the agent working again. Claude Code limits how many times in a row a hook can do that, but the count restarts at each tool call, so the limit may never end the loop.

- On Claude Code, the value is the payload's own `stop_hook_active`.
- On Cursor, it is `true` when the payload's `loop_count` is above 0, on both events. `provider_raw.loop_count` holds the exact count, which returns to 0 after the user's next message.
- On Cursor's `subagent_stop`, it was `false` when measured on Cursor 3.36.4 on 2026-12-27, where a hook could not keep the subagent working. The run was one foreground subagent of Cursor's own kind, in an editor window: [`cursor-subagent-stop-follow-up`](../experiments/cursor-subagent-stop-follow-up/).
- Payloads produced by shims compiled before schema 1.2.0 omit the field. A missing value means `false`.

```sh
#!/usr/bin/env sh
INPUT=$(cat)
if [ "$(printf '%s' "$INPUT" | jq -r '.stop_hook_active // false')" = "true" ]; then
    exit 0  # A stop hook already kept the agent working, so let it stop.
fi
# Checks that may keep the agent working go here.
```

## Canonical output fields

Hook scripts emit canonical JSON on stdout to influence the host runtime. All fields are optional — a hook with no output (empty stdout) is the "no opinion" signal.

| Field | Type | What it is |
| --- | --- | --- |
| `schema_version` | `string` | The schema version the script was written for. Informational: neither provider gets it. |
| `permission_decision` | `"allow"` / `"deny"` / `"ask"` | The script's decision. What it stops depends on the event. |
| `decision_reason` | `string` | The reason for a deny, meant for the agent. |
| `user_facing_message` | `string` | The reason for a deny, meant for the user. |
| `additional_context` | `string` | Text for the agent, with or without a decision. |
| `updated_input` | object | A replacement for the tool's input. |

**Empty-output semantics.** A script that writes nothing to stdout (or only whitespace) produces no provider-shaped output — the shim skips the output-translation jq pass entirely when stdout is empty. Scripts that want to opt out of any decision should simply not write to stdout. An answer that the event cannot carry out is left out of the provider's output. On Claude Code that can leave no output at all, while Cursor then gets `{}`. The [table below](#what-each-answer-does-by-event) says which answers those are.

**Malformed-output handling.** If a script writes non-empty stdout that isn't valid canonical JSON, the output-translation jq fails and the shim exits 1 with an `agentspec [my-hook]: output translation failed …` stderr message. This intentionally overrides the script's own exit code: a hook bug should be loudly visible to the user, not silently hidden as "no decision".

A script prints one JSON object. The shim rejects more than one value, because a deny printed beside another object could be lost.

The shim also rejects output containing unrecognized field names or non-object types. The six recognized canonical output fields are: `schema_version`, `permission_decision`, `decision_reason`, `user_facing_message`, `additional_context`, `updated_input`. Any other field name causes validation to fail with an error naming the specific unrecognized fields:

```
agentspec [my-hook]: output translation failed (jq exited 5): jq: error (at <stdin>:2): unrecognized canonical output fields: hookEventName, hookSpecificOutput
```

The shim checks values too, on every event. `permission_decision` must be `"allow"`, `"deny"`, or `"ask"`. `updated_input` must be an object, and the other fields must be strings. A `null` counts as an absent field. For a script that prints Claude Code's own `"block"`:

```
agentspec [my-hook]: output translation failed (jq exited 5): jq: error (at <stdin>:2): invalid canonical output values: permission_decision must be "allow", "deny", or "ask"
```

This catches common mistakes such as emitting provider-shaped JSON (e.g., Claude's `hookSpecificOutput` wrapper), typos in canonical field names (e.g., `permmission_decision`), and a misspelled decision that would otherwise do nothing. The validation mirrors the types of the Rust-side `CanonicalOutput` and its `deny_unknown_fields` attribute.

### What each answer does, by event

A script prints the same fields on every event, and the shim writes the form that the provider accepts on that event. This table says what a deny, `additional_context`, and `ask` then do:

| Event | Deny on Claude Code | Deny on Cursor | Added context on Claude Code | Added context on Cursor | `ask` on Claude Code | `ask` on Cursor |
| --- | --- | --- | --- | --- | --- | --- |
| `pre_tool_use` | Blocks the call | Blocks the call | Reaches the agent | Sent, not measured | Asks the user | Sent, not measured |
| `user_prompt_submit` | Blocks the prompt | Blocks the prompt | Reaches the agent | Reaches the agent | Ignored | Ignored |
| `stop` | Keeps the agent working | Keeps the agent working | Keeps the agent working | Keeps the agent working | Ignored | Ignored |
| `subagent_stop` | Keeps the subagent working | Ignored | Keeps the subagent working | Ignored | Ignored | Ignored |
| `post_tool_use` | Reason reaches the agent | Reason reaches the agent | Reaches the agent | Reaches the agent | Ignored | Ignored |
| `post_tool_use_failure` | Reason reaches the agent | Reason reaches the agent | Reaches the agent | Reaches the agent | Ignored | Ignored |
| `pre_compact` | Stops compaction | Ignored | Becomes instructions for the summary | Ignored | Ignored | Ignored |
| `subagent_start` | Ignored | Blocks the subagent | Reaches the subagent | Ignored | Ignored | Treated as a deny |
| `session_start` | Ignored | Ignored | Reaches the agent | Reaches the agent | Ignored | Ignored |
| `session_end` | Ignored | Ignored | Ignored | Ignored | Ignored | Ignored |

An ignored answer is left out of the provider's output, and the action goes ahead.

`agentspec inspect` reports an ignored answer under `provider limitations`, in one line per event. It looks at each hook that got an entry on the provider, and names the provider in two cases:

- The provider ignores both a deny and added context on that event.
- The provider ignores one of the two, and another provider the same hook reaches acts on it.

The line says what the provider ignores, not that your script prints it, because agentspec cannot tell what a script intends. `inspect` reports neither an ignored `ask` nor an ignored deny on `session_start`, which no provider acts on. `agentspec validate` reports none of this.

**Print a deny rather than exit with code 2.** The shim passes exit codes through, and Cursor ignores exit code 2 on `stop`, by the app's code. agentspec has not measured this.

**`allow` and `updated_input` have an effect only on `pre_tool_use`,** except that Cursor also gets an `allow` on `subagent_start`. Elsewhere, `allow` means "no objection", and nothing is written for it.

**Which message a deny shows.** Before a tool call on Cursor, `decision_reason` and `user_facing_message` each have a field of their own. Everywhere else the provider has one place for the reason, and the shim picks by who reads it. When the preferred field is missing or empty, it uses the other one. On Claude Code's `pre_tool_use`, an empty `decision_reason` counts as a reason and is sent as it is.

| Who reads the reason | Where | Comes first |
| --- | --- | --- |
| The user | `user_prompt_submit` on both providers, `pre_compact` on Claude Code | `user_facing_message` |
| The agent | Every other event that acts on a deny | `decision_reason` |

- A deny with no reason still takes effect. On Cursor's `stop`, the agent is told "A hook asked you to keep working and gave no reason." After a tool call on Cursor, it is told "A hook objected to this tool call and gave no reason."
- An `ask` on `pre_tool_use` carries its reason in the same way. By Claude Code's reference, the user can read it in the permission prompt, and the shim still puts `decision_reason` first there.
- On Cursor's `subagent_start`, the reason reaches the agent and is not shown to the user, although Cursor names the field `user_message`.
- On Cursor's `pre_compact`, `user_facing_message` is sent with or without a deny. Cursor's reference says that the user sees it when compaction starts, and agentspec has not measured this.

**`ask` before a tool call on Cursor.** Cursor's reference says that it accepts `ask` on `preToolUse` without enforcing it. agentspec has not measured this, so a hook that must stop a call should deny it.

**Added context on Claude Code's `pre_compact`** reaches the summary request as plain text. When the text starts with a brace, the shim puts the line `Context from a hook:` before it, because Claude Code would otherwise try to read it as JSON. A deny there stops compaction, so context printed beside it is left out.

#### Keeping the agent working after a stop

On `stop`, a deny and added context do the same thing: the agent goes on, with the text to act on.

- **On Claude Code, a hook that always denies may never let the agent stop.** Claude Code ends the turn after 8 continuations in a row, or the number in `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`, but that count restarts each time the agent calls a tool, by its hooks reference. This is the main reason for a script to check [`stop_hook_active`](#per-event-tail).
- **On Cursor, the agent goes on only after a completed run, and at most 5 times in a row.** The shim sends the text only when the hook input's `status` is `completed` and its `loop_count` is below 5, so pressing Stop always stops the agent.
- **On Cursor, the text appears as a user message.** Cursor submits it as the next one. When a script prints a deny and added context, the message holds the reason, a blank line, and then the context.
- **On Cursor, only one `stop` hook is heard.** When several answer the same stop, Cursor delivers the message of the last one in `hooks.json` and drops the others. Combine hooks that answer on the same stop into one.
- **On Cursor's `subagent_stop`, both answers are ignored.** Cursor's reference says that a `followup_message` continues a completed subagent. On Cursor 3.36.4, in an editor window, Cursor accepted the message and the subagent did not go on. The run was one chat with a foreground subagent of Cursor's own kind.

#### Hooks that do not run in Cursor's Agents Window

When a folder is open in the Agents Window and in no editor window, the Agents Window runs no hooks from a plugin, as [Plugin hooks on Cursor](#plugin-hooks-on-cursor) describes. Cursor 3.36.4 also did not run two other kinds of hook there:

- **A `stop` hook in the project's `hooks.json`.** Cursor runs a command from that file only once the user has approved that exact command, and it can ask only while the agent is working. A command that appears only on `stop` is skipped. agentspec gives each event its own command, so a hook synced with `mode = "project"` should be skipped too, which is inferred and not measured with agentspec's own output. Hooks synced with `mode = "user"` should need no approval, by the app's code.
- **A `subagent_stop` hook.** The event did not fire, so a script there can't rely on a stop for every start. It did fire for both subagents of the same task in an editor window. Cursor 3.36.19 behaves the same: [`cursor-subagent-identity`](../experiments/cursor-subagent-identity/).

#### Context from a slow `session_start` hook on Cursor

In the Agents Window, context from a `session_start` hook arrives only when it is ready by the time the first prompt's `user_prompt_submit` hooks finish. Context from a slower hook can be lost. This was seen in chats on Cursor 3.35.11, and no probe in this repository covers it.

#### What was measured

The Claude Code results were measured on 2.1.356 on 2026-12-27, against a local stand-in for the Messages API:

- [`claude-hook-deny-forms`](../experiments/claude-hook-deny-forms/): what a deny does on each event
- [`claude-hook-added-context`](../experiments/claude-hook-added-context/): which events deliver added context
- [`claude-pre-compact-text`](../experiments/claude-pre-compact-text/): what a `pre_compact` hook's text becomes
- [`claude-stop-hook-active`](../experiments/claude-stop-hook-active/): when `stop_hook_active` is true
- [`claude-hook-answers-live-api`](../experiments/claude-hook-answers-live-api/): whether added context and a deny's reason reach the model in five of the same cases against the real API, with the same results

The Cursor results were measured on 3.36.4 on 2026-12-27, on one model, Grok 4.7. They come from the Agents Window, except the two marked as from an editor window. The two kinds of window can behave differently.

- [`cursor-prompt-block-output`](../experiments/cursor-prompt-block-output/): a deny blocks the prompt, and the app shows the reason, measured again on 3.36.19 on 2026-12-31
- [`cursor-stop-follow-up`](../experiments/cursor-stop-follow-up/): a follow-up on `stop`, and the two fields that decide it
- [`cursor-stop-several-hooks`](../experiments/cursor-stop-several-hooks/): whose message arrives when two `stop` hooks answer, and which hooks need approval
- [`cursor-subagent-stop-follow-up`](../experiments/cursor-subagent-stop-follow-up/): a follow-up on `subagent_stop` does nothing, in an editor window
- [`cursor-post-tool-context`](../experiments/cursor-post-tool-context/): text after a tool call, whether it succeeded or failed
- [`cursor-subagent-deny-output`](../experiments/cursor-subagent-deny-output/): a deny blocks the subagent, and who sees the reason
- [`cursor-subagent-start-context`](../experiments/cursor-subagent-start-context/): added context on `subagent_start` is ignored
- [`cursor-pre-compact-output`](../experiments/cursor-pre-compact-output/): both answers on `pre_compact` are ignored
- [`cursor-session-end-output`](../experiments/cursor-session-end-output/): both answers on `session_end` are ignored, in an editor window

These results rest on other evidence:

- On Cursor, a deny before a tool call was measured only together with exit code 2, which also blocks: [`cursor-gate-19-output-json`](../experiments/cursor-gate-19-output-json/).
- On Cursor, added context on `user_prompt_submit` was seen in chats on 3.35.11, with no probe in this repository.
- On Cursor, added context and a deny on `session_start`, and `ask` on `subagent_start`, follow Cursor's reference or its app's code.
- On Claude Code, `ask` on `pre_tool_use` follows Claude Code's reference. So does which agent gets the text on the two subagent events, and that the user reads the reason on `user_prompt_submit`. The probes show only whether a text reached a request.
- On Claude Code's `pre_compact`, the reference says that the user reads the message of a hook that blocks a manual `/compact` with exit code 2. It does not say who reads the reason of a deny.

On both providers, what these answers do to a compaction was measured only when the user starts it by hand, not when the app starts it itself. On Claude Code, what a failing hook does was also measured when the app compacts a full context by itself: see [Hooks that fail closed](#hooks-that-fail-closed).

## The `provider_raw` escape hatch

Every canonical input carries `provider_raw`, a verbatim copy of the original provider stdin. Use it when:

- You need a field the canonical schema doesn't expose (e.g. Claude's `permission_mode`, Cursor's `model` / `user_email`).
- You need to disambiguate provider-specific event variants (e.g. branching on Claude's `source == "resume"` for session_start).
- You want to capture provider-specific debug information.

```sh
#!/usr/bin/env sh
INPUT=$(cat)
# Canonical (portable):
SESSION_ID=$(printf '%s' "$INPUT" | jq -r '.session_id')

# Provider-specific (escape hatch):
SOURCE=$(printf '%s' "$INPUT" | jq -r '.provider_raw.source // empty')
if [ "$SOURCE" = "resume" ]; then
    # Claude-only path; Cursor doesn't fire session_start on resume.
    ...
fi
```

`provider_raw` is the only field that intentionally exposes provider-specific shape. Everything else in the canonical envelope is designed to be the same under either provider.

## The `provider` discriminator

Every canonical input carries `provider` as a top-level string: `"claude"` or `"cursor"`. This reflects the **detected host runtime**, not the provider whose plugin tree the shim was compiled into. In native scenarios (host matches plugin), the two are the same. In cross-host scenarios (e.g., a Claude Code plugin running inside Cursor), `provider` reflects the host — so a script reading `provider` always knows which provider's runtime is actually executing the hook.

Use `provider` when you need a single branch in the script for unbridgeable behavior:

```sh
#!/usr/bin/env sh
INPUT=$(cat)
PROVIDER=$(printf '%s' "$INPUT" | jq -r '.provider')

case "$PROVIDER" in
    claude) echo '{"additional_context": "claude-only context"}' ;;
    cursor) echo '{"additional_context": "cursor-only context"}' ;;
esac
```

Most hooks don't need this — the whole point of the canonical schema is to make provider-specific branches unnecessary. Reach for it when the documented limitations below force your hand.

## Cross-host detection

Every shim carries both Claude and Cursor jq dialects and auto-detects the host runtime at startup. Detection checks for the `cursor_version` field in the raw provider payload — always present on Cursor, never present on Claude:

- If `cursor_version` is present → Cursor host detected; the shim uses Cursor's input/output jq programs.
- If `cursor_version` is absent → Claude host detected; the shim uses Claude's input/output jq programs.

This means that the shim of a plugin compiled for Claude Code also translates when Cursor runs it, and vice versa. Canonical fields are extracted using the detected host's dialect, and output is translated to the detected host's format. A hook with an `mcp` table has limits inside the other provider: see [Hooks on MCP tools](#hooks-on-mcp-tools).

In native scenarios (host matches the plugin provider), behavior is unchanged from a single-dialect shim. The detection adds one lightweight `jq -e '.cursor_version'` invocation per hook firing (total: 3 jq invocations instead of 2).

Hook scripts do not need to be aware of cross-host detection — the canonical schema hides the difference. The `provider` field in canonical input reflects the detected host, so scripts that branch on `provider` automatically get the correct value regardless of which provider's plugin tree they were installed from.

## Hooks on MCP tools

A hook's `mcp` table names MCP tools by the names `agentspec.toml` declares, and agentspec writes one entry per event and server in each provider's own form. [`README.md`](../README.md#mcp-tools) describes the table itself.

| The table names | Claude Code matcher | Cursor matcher |
| --- | --- | --- |
| Listed tools | `mcp__<server>__<tool>`, joined with `\|` | `^MCP:<tool>$`, joined with `\|` |
| Listed tools of a server a plugin bundles | `mcp__plugin_<plugin>_<server>__<tool>`, joined with `\|` | the same as above |
| A whole server | `mcp__<server>__.*`, or the plugin form | no entry |

**On Cursor, the hook runs for the listed tool names on any server.** Cursor's names leave out the server, so a hook on `create_document` of `quip` can also block or change a `create_document` call to another server. `agentspec inspect` reports this under `provider limitations`.

**On Cursor, a hook on a whole server guards nothing.** No name there can select one server's tools, so the server gets no entry, and `agentspec inspect` reports `mcp.<server>` as not delivered. List the tools to cover them on Cursor.

### Reading the tool in a script

A script that runs through the `mcp` table finds two more fields in its input:

| Field | Value |
| --- | --- |
| `mcp_server` | The server's name in `agentspec.toml`, such as `quip`. Always `null` on Cursor |
| `mcp_tools` | Every name the called tool could be. Never empty |

`mcp_tools` is a list because `tool-names` can map several names to one real tool. When `create_issue` and `edit_issue` both name one `save_issue` tool, a call to it could mean either, so the list holds both. For a hook that lists tools, it holds the listed names that the called tool answers to. For a hook on a whole server, it holds every name `tool-names` maps to the called tool, or the tool's own name when the map has none.

This script blocks `create_document` of the server `quip`:

```sh
#!/usr/bin/env sh
INPUT=$(cat)
if printf '%s' "$INPUT" | jq -e '
    (.mcp_server == "quip" or .mcp_server == null)
    and (.mcp_tools // [] | any(. == "create_document"))
' > /dev/null; then
    echo '{"permission_decision": "deny", "decision_reason": "New documents need a review first."}'
fi
```

- **Check whether the list contains the name, rather than comparing one value.** A script that looks only at the first name can miss a call.
- **Treat a null `mcp_server` as a possible match in a script that blocks.** It means that the call may be for `quip`, or for another server's tool of the same name.
- **Claude Code's own input has a field called `mcp_server` too, and it holds an object.** It is still in `provider_raw`. A script moved from Claude Code that reads the object has to read `.provider_raw.mcp_server`, or compare the string in `.mcp_server` instead.

### When the shim skips the script

Each of these entries tells its shim which tools it covers. The shim compares that with the called tool, and on a call the entry does not cover it runs no script, prints `{}`, and exits 0. In a provider's own hook file the matcher has already picked the tool, so this happens only to Claude Code hooks that Cursor loads. [The hook log](#the-hook-log) shows each skip, with the tool the shim received and those the entry covers.

### Claude Code hooks on MCP tools inside Cursor

An editor window can load a user's Claude Code hooks, from plugins and from Claude Code's settings files. It does so while the setting ["Third-Party Plugins, Skills, and Configurations"](#plugin-hooks-on-cursor) is on, as it is by default. In the Agents Window only `hooks.json` files run, as long as the folder is open in no editor window.

By the app's code, read in 3.36.17 and not measured, Cursor rewrites `mcp__<server>__<tool>` to `MCP:<tool>` and `mcp__<server>__.*` to `MCP:.*`, and tests each as an unanchored pattern. The hook then starts for more calls than it covers, and the shim skips the others. Three limits remain:

- **A hook on a whole server never runs its script there.** Nothing says which calls are for that server, so the shim skips all of them. `agentspec inspect` can't report this, because it doesn't know where a hook ends up running.
- **A hook that lists tools also runs for other servers' tools of the same name,** as one compiled for Cursor does.
- **A hook that lists tools can miss the user's own copy of a server.** The rewritten matcher holds Claude Code's tool names, so the hook does not start for a tool that Cursor's `tool-names` map gives another name.

An `mcp` entry of a Cursor plugin never starts inside Claude Code, because its matcher holds Cursor's names.

### When a script runs twice for one call

Each entry has a command of its own, so two entries that match one call both run the script:

- on either provider, for a tool that both `matcher` and `mcp` cover
- on Cursor, for one tool name listed on two servers

A guard is no weaker for it, but a script that logs or sends something does so twice.

### Approving the commands on Cursor

With the folder open in no editor window, the Agents Window runs a command from a project's `hooks.json` only once the user has approved it, as [Hooks that do not run in Cursor's Agents Window](#hooks-that-do-not-run-in-cursors-agents-window) describes. Two things are particular to these hooks:

- **One hook has several commands to approve:** one for each event and server that gets an entry, beside those for `matcher`.
- **An edit to the configuration can call for a new approval.** A change to the hook's `mcp` table, or to the server's `[mcp.<name>]` section, can change the command. Until the user approves the new one, that entry guards nothing in the Agents Window.

### Testing one of these hooks

`agentspec hook test <hook-id>` runs a hook on one call, as `--provider` would, and shows each stage. `--provider` is `claude` unless you set it.

- **With no input, it calls one MCP tool that the hook covers on that provider.** For a whole server, that is a tool in the server's `tool-names` map, or a made-up `example_tool` when the map has none. The first line of the output names the tool. The tool input is empty, and on `post_tool_use` and `post_tool_use_failure` the result is a placeholder from a shell command.
- **To test another call, give the provider's own hook input** with `--payload`, `--payload-file`, or standard input:

  ```sh
  agentspec hook test guard-docs --provider cursor --payload '{
    "cursor_version": "3.36.4", "conversation_id": "c", "workspace_roots": ["/p"],
    "tool_name": "MCP:create_document", "tool_input": {"title": "Notes"}
  }'
  ```

- **A hook with both `matcher` and `mcp` needs an input to test its `matcher`,** because without one the call goes to an MCP tool. When agentspec can't read the pattern in `matcher`, it says so and runs the script as if it matched.
- **The script runs once for each entry that covers the call,** under a heading that names the entry, as [When a script runs twice for one call](#when-a-script-runs-twice-for-one-call) describes. The run for `matcher` has no `mcp_server` and `mcp_tools`. The command fails when any run does.
- **A "Skipped" section means that the script did not run, and is not an error.** It names the called tool and what the hook covers, or says that the provider gets no entry for the hook. agentspec makes the shim's check itself here, so a skipped call starts no shim and adds nothing to [the hook log](#the-hook-log). An input whose `tool_name` is missing or empty fails instead when the hook has an entry from `mcp`, as it does in a compiled hook.

**A run does not mean that the provider gets the hook.** When the hook's `providers` list leaves out the provider, the script still runs, and "Provider Registration" says that the provider gets no entry.

**An input from the other provider shows what the shim does, and not whether the hook would start.** An input that holds `cursor_version` comes from Cursor, whatever `--provider` says, and the output notes the difference. With `--provider claude`, it shows what the shim of Claude Code's build does with that call. The shim does not check `matcher`, so agentspec compares its names itself, and a name counts only when agentspec writes it for both providers. A "Skipped" section can therefore leave out a name that Cursor would match. Whether Cursor starts the hook also depends on how it reads Claude Code's matchers, which agentspec does not imitate. [Claude Code hooks on MCP tools inside Cursor](#claude-code-hooks-on-mcp-tools-inside-cursor) says what is known about that. An `mcp` entry built for Cursor never starts inside Claude Code, although its shim runs the script on a call from there.

### What was measured

- [`claude-hook-mcp-matchers`](../experiments/claude-hook-mcp-matchers/) measured the Claude Code matchers on 2.1.356 on 2026-12-28, before a tool runs. A matcher for one tool, and one for a whole server, each selected the calls it names and no others.
- [`cursor-hook-mcp-calls`](../experiments/cursor-hook-mcp-calls/) measured Cursor's names on 3.36.4 on 2026-12-28, in the Agents Window and in an editor window, with the same result in both. `^MCP:<tool>$` selected that tool on every server and no longer name. No call named its server.

These are not measured:

- **A matcher that joins several MCP tools with `|`, on either provider.** On Claude Code it follows the hooks reference, which says that a matcher made only of names joined with `|` is compared exactly. On Cursor, [`cursor-hook-tool-names`](../experiments/cursor-hook-tool-names/) measured the joined form for built-in tools.
- **Calls on Cursor to MCP servers that run on its backend.**
- **Calls on Cursor that fail in their server,** rather than being blocked.

## Documented limitations

### Cursor known limitations

Cursor has a partial implementation of three canonical output fields. Each row states the version it was last measured against and the probe that measured it — the probes are re-runnable, so a reader can check whether a row is still true rather than trusting its date.

| Field | Status | Last measured |
| --- | --- | --- |
| **`user_message`** on `pre_tool_use` | Does not surface in the Cursor UI. A denial shows a generic message. | Cursor 3.24.12, 2026-10-12 — [`cursor-gate-19-output-json`](../experiments/cursor-gate-19-output-json/) |
| **`user_message`** on `subagent_start` | Does not surface in the Cursor UI, which shows the subagent as "Stopped with error". The agent gets the message. | Cursor 3.36.4, 2026-12-27 — [`cursor-subagent-deny-output`](../experiments/cursor-subagent-deny-output/) |
| **`user_message`** on `user_prompt_submit` | **Does surface.** The app shows it when a deny blocks the prompt. | Cursor 3.36.19, 2026-12-31 — [`cursor-prompt-block-output`](../experiments/cursor-prompt-block-output/) |
| **`agent_message`** | **Does reach the agent context.** The agent can quote it back and identifies it as the hook's message to it. | Cursor 3.24.12, 2026-10-12 — [`cursor-gate-19-output-json`](../experiments/cursor-gate-19-output-json/) |
| **`additional_context`** | Required for context injection: plain stdout is not injected, so the JSON envelope is not optional. | Cursor 3.19.19, 2026-10-11 — [`cursor-gate-21-plain-stdout`](../experiments/cursor-gate-21-plain-stdout/) |

The `agent_message` row previously read "does not surface in the agent context," asserted against Cursor 3.2.21. That is **refuted** on 3.16.17: with the probe's capture apparatus placed outside the workspace and the agent's only tool call blocked by the hook under test, the agent still quoted both markers back — so the content reached its context rather than being read off disk. Whether the behavior changed between versions or the original observation was mistaken is not determinable from the records.

`Adapter::events_hiding_user_message` lists the events where a probe showed that the user does not see `user_message`. For Cursor these are `pre_tool_use` and `subagent_start`.

`agentspec inspect` reports this under `provider limitations` when Cursor's compiled hooks hold an entry on one of those events. A hook that got no entry there, such as one whose every tool Cursor has no name for, draws no line. `compile --verbose` and `sync --verbose` print it inline. It does not appear on a default `compile` or `sync` run, because it is a standing property of the provider rather than news about a particular run. The line is generic on Cursor version — version-specific status is tracked here.

When Cursor fixes the routing gap in a future release, no agentspec change is required at the user level: hook scripts emitting `user_facing_message` / `decision_reason` / `additional_context` will start surfacing automatically once agentspec updates its capability record for Cursor.

### Plugin hooks on Cursor

Cursor's app, now called Grok Build, may not run the hooks a plugin ships. Two things decide which hooks run:

- **The window a chat is in.** An editor window is the code editor. The Agents Window is a separate window for giving agents tasks and following their chats.
- **The setting "Third-Party Plugins, Skills, and Configurations",** under Settings → Agents → Imports. It is on until the user turns it off. Earlier versions called it "Include Third-Party Plugins, Skills, and Other Configs".

| Chat | Setting | A plugin's hooks | Hooks in the project's or the user's `hooks.json` |
| --- | --- | --- | --- |
| Agents Window | off or on | do not run | run |
| Editor window | off | do not run | run |
| Editor window | on | run | run |

[`cursor-plugin-hook-sources`](../experiments/cursor-plugin-hook-sources/) measured every row on Cursor 3.36.19 on 2026-12-31, with hooks on tool calls from a local plugin, the project's `.cursor/hooks.json`, and the user's `~/.cursor/hooks.json`. It did not measure a plugin's hooks on other events, such as `session_start`. In the last column, two kinds of hook still don't run in the Agents Window: a `stop` hook in the project's file whose command is on no other event, and any `subagent_stop` hook. See [Hooks that do not run in Cursor's Agents Window](#hooks-that-do-not-run-in-cursors-agents-window).

A plugin installed from a marketplace behaved the same in separate test chats on 3.35.11 and 3.36.19. Those chats are not a saved probe, so nothing in this repository repeats them.

- **An open editor window decides for the Agents Window too.** While a folder is open in an editor window, that window runs the folder's hooks, even for a chat in the Agents Window, as [`cursor-hook-mcp-calls`](../experiments/cursor-hook-mcp-calls/) describes for 3.36.4. The Agents Window row holds only while no editor window has the folder open. Whether a plugin's hooks run for a chat there while one does is not measured.
- **Don't expect a user to notice.** A hook that never runs can't say so, and on 3.35.11 the app's plugin page listed a plugin's hooks even though none of them ran. Say in the plugin's own README which setting its hooks need.

`agentspec inspect` reports this under `provider limitations` when `[sync.cursor]` has `mode = "plugin"` and at least one hook gets an entry for Cursor. It can't see which window or setting a user has, so it says that the hooks may not run.

**Two things work in both windows, whatever the setting:**

- **An always-on rule in the same plugin,** for anything the agent can be told to do. The same probe measured that such a rule reaches the model in all four cases. A rule only instructs, so it can't block a tool call, and the agent can ignore it.
- **Hooks synced with `mode = "user"` or `mode = "project"`,** for anything that has to be enforced. agentspec writes them to the user's or the project's `hooks.json` file, which the app runs. Four limits apply:
  - Whoever uses them has to run agentspec, or work in the repository that holds the project's file. They don't arrive with a plugin.
  - The app asks the user to approve each command from a project's file. In the Agents Window, a hook doesn't run until its command is approved.
  - In the Agents Window, no `subagent_stop` hook runs, and a `stop` hook synced with `mode = "project"` is not expected to. Hooks on tool calls are not affected. [Hooks that do not run in Cursor's Agents Window](#hooks-that-do-not-run-in-cursors-agents-window) has the details.
  - The probe's hook files were written by hand, not by agentspec. The README's note under [Sync modes](../README.md#sync-modes) says what is still unverified about agentspec's own.

### Tool matchers on Cursor

A canonical tool in a hook's `matcher` compiles to the name Cursor gives that tool's calls when it runs hooks, written as an exact match such as `^Shell$`. Cursor's code tests a matcher as an unanchored regular expression, so a bare `Read` would also match `ReadLints`. The probe shows that the exact form fires, not that the bare one over-matches.

[`cursor-hook-tool-names`](../experiments/cursor-hook-tool-names/) measured every row on Cursor 3.36.4 on 2026-12-27:

| Canonical | Name on Cursor |
| --- | --- |
| `read` | `Read` |
| `write` | `Write` |
| `edit` | `Write` |
| `grep` | `Grep` |
| `glob` | `Grep` |
| `shell` | `Shell` |
| `subagent` | `Task` on Grok 4.7, `Subagent` on GPT-6.2 Sol |
| `webfetch`, `websearch`, `question`, `tasks`, `skill` | none |

The names were measured before a tool runs and after it succeeds. The name after a failed call is taken to be the same.

**Five tools never fire a hook on Cursor.** The web fetch, web search, question, and to-do tools run without calling one. Cursor has no skill tool: an agent reads a skill's file with the read tool, so matching `skill` on `Read` would run the hook on every file read. agentspec leaves these tools out of the compiled matcher, and `agentspec inspect` reports each one under `not delivered`, naming the hook. A hook that matches nothing else gets no entry in `hooks.json`.

**Two pairs of tools share a name.** `edit` and `write` both reach hooks as `Write`, and `grep` and `glob` both reach them as `Grep`, so a hook that matches one tool of a pair also runs on the other's calls. `agentspec inspect` reports the pair under `provider limitations`; the line does not name the hook.

A script can tell the two searches apart by `pattern` in `tool_input`: a file-name search has `glob` and no `pattern`, and a content search always has a `pattern`. The `glob` value alone does not settle it, because a content search limited to some files may carry one too. The probe saw a file-name search with only `glob` and a content search with only `pattern`; the rest comes from Cursor's code. That code has one rare exception: when its search step rejects a file-name search for having no pattern, Cursor repeats the search with `pattern` set to `.`, and hooks run again for the repeat.

**A `subagent` hook does nothing on Composer 1 and 1.5.** Cursor's code names the subagent tool `mcp_task` on those two models. No probe has measured that name, so agentspec does not match it.

**A script reads the provider's own tool name.** The canonical payload does not translate `tool_name`, so for an edit a script sees `Write` on Cursor and `Edit` on Claude.

**A web search also runs hooks that match `write` or `edit`.** Cursor saves the text of some search results to files, and each save calls hooks as `Write`. A script can recognize a save by `tool_input.file_path`, which lies in an `agent-tools/` directory under `~/.cursor/projects/` for the editor window and under `~/.grok/agent-host-daemon/projects/` for the Agents Window. `agentspec inspect` does not report this.

**The Agents Window gives hooks no version.** A `cursor_version` of `headless` means that its background process ran the hook.

### Subagent-type matchers on Cursor

A canonical subagent type in the `matcher` of a `subagent_start` or `subagent_stop` hook compiles to every name Cursor gives that type when it runs hooks. [`cursor-subagent-type-names`](../experiments/cursor-subagent-type-names/) measured the names on Cursor 3.36.19 on 2026-12-31:

| Canonical | Name at a start | Name at a stop | Compiled matcher |
| --- | --- | --- | --- |
| `general` | `generalPurpose` | `general-purpose` | `^generalPurpose$\|^general-purpose$` |
| `explore` | `explore` | `explore` | `^explore$` |
| `plan` | none | none | left out |

Start names are the same in the Agents Window and in an editor window. Stop names were measured only in an editor window, because the Agents Window ran no `subagent_stop` hook: see [Hooks that do not run in Cursor's Agents Window](#hooks-that-do-not-run-in-cursors-agents-window).

**Each name is written as an exact match.** A hook on `explore` does not run for a custom subagent such as `code-explorer`. Cursor's code tests a matcher as an unanchored regular expression, so a bare `explore` would. The probe shows that the exact form fires, not that the bare one over-matches.

**The matcher for `general` holds both names,** so it fires whether or not Cursor treats the two as one type. By the app's code, read in 3.36.19 and not measured, Cursor treats the two as one type. On 3.36.4 it appeared not to.

**Cursor has no planning subagent.** The app's code on 3.36.19 defines none, and when an agent was asked to start one, once in each window, it started a subagent of another type. agentspec leaves `plan` out of the compiled matcher, and `agentspec inspect` reports it under `not delivered`, naming the hook. A hook that matches nothing else gets no entry in `hooks.json`.

**`^plan$` matches a custom subagent named `plan` that a project's or user's own files define,** on both providers. agentspec passes the pattern through as written, while `plan` alone means the provider's own planning subagent. For a subagent that a plugin ships, Claude Code's [hooks reference](https://code.claude.com/docs/en/hooks#subagentstart) says that the name has the plugin's in front, so there the pattern is `^my-plugin:plan$`.

**A script reads the provider's own type name.** On Cursor it is in `provider_raw.subagent_type`, so a script that checks for a general-purpose subagent has to accept both `generalPurpose` and `general-purpose`.

### MCP tool names in matchers

Each provider gives an MCP tool's calls a name of its own when it runs hooks, and that name is also what a script reads in `tool_name`:

| Provider | Name | Example |
| --- | --- | --- |
| Claude Code | `mcp__<server>__<tool>` | `mcp__quip__search_documents` |
| Claude Code, for a server a plugin bundles | `mcp__plugin_<plugin>_<server>__<tool>` | `mcp__plugin_work-tools_quip__search_documents` |
| Cursor | `MCP:<tool>` | `MCP:search_documents` |

[`claude-hook-mcp-matchers`](../experiments/claude-hook-mcp-matchers/) measured the Claude Code names on 2.1.356 on 2026-12-28, before a tool runs. [`cursor-hook-mcp-calls`](../experiments/cursor-hook-mcp-calls/) measured the Cursor names on 3.36.4 on the same day: before a tool runs, after it succeeds, and after a hook denies it. It measured them with the folder open only in the Agents Window, and with it open in an editor window.

**A name in one provider's form is written only for that provider.** It can't match when the other provider runs its own hooks. `agentspec inspect` reports it there under `not delivered`, naming the hook, and a hook that matches nothing else gets no entry. To cover the same tool on both, list it in the hook's `mcp` table, which writes each provider's form: see [Hooks on MCP tools](#hooks-on-mcp-tools). Naming both forms in `matcher`, as in `mcp__quip__search_documents|MCP:search_documents`, works too. The report then lists each form for the provider that leaves it out, which is expected: the hook fires on both.

**A Claude Code hook meant to run inside Cursor too needs Claude Code's form.** An editor window can load Claude Code's hooks, and Cursor's code then rewrites `mcp__<server>__<tool>` to `MCP:<tool>`. That was read in the 3.36.17 app, and no probe has measured it. A name in Cursor's form is left out of Claude Code's file, so it does not cover this case. The `mcp` table writes Claude Code's form in that file, so it does: see [Hooks on MCP tools](#hooks-on-mcp-tools).

**A hook on `MCP:<tool>` runs for every server's tool of that name.** Cursor's name leaves out the server, and nothing else in the input of these three events names it, so a script cannot tell the servers apart either.

**`MCP:<tool>` also matches a longer name that contains it.** Cursor's code tests a matcher as an unanchored regular expression, so `MCP:search` matches `MCP:search_all` too. `^MCP:search$` matches that one tool name.

**`agentspec inspect` does not recognize every pattern as an MCP name.** It recognizes a provider's prefix followed only by letters, digits, `_`, `-`, `.`, and `*`, with an optional `^` before it and `$` after it. A pattern with other characters, such as `mcp__quip__[a-z]+`, or with a group, such as `mcp__(a|b)__x`, goes to every provider as written, and nothing reports that it can't match on one of them.

### Session-start asymmetry

Cursor's `sessionStart` fires only on initial conversation creation, not on conversation resume. Claude's `SessionStart` fires on both. A single canonical `session_start` hook cannot achieve resume parity across the two providers.

For agentspec users targeting both Claude and Cursor with a `session_start` hook, `agentspec inspect` reports this under `provider limitations`; `compile --verbose` and `sync --verbose` print it inline, and a default run does not. A `session_start` hook that its `providers` list limits to one of the two does not count. To trigger logic on Claude's resume firings:

```sh
INPUT=$(cat)
SOURCE=$(printf '%s' "$INPUT" | jq -r '.provider_raw.source // empty')
if [ "$SOURCE" = "resume" ]; then
    # Claude-only path; Cursor cannot reach this branch.
    ...
fi
```

### Subagent IDs on Cursor

Cursor's IDs do not behave like Claude Code's in every case. What Cursor sends on a subagent's start, stop, and tool calls, and how often those hooks ran, was measured on Cursor 3.36.19 on 2026-12-31 by [`cursor-subagent-identity`](../experiments/cursor-subagent-identity/). The shim reads every other event inside a subagent the way it reads a tool call, which that probe did not cover. What Claude Code sends was measured on Claude Code 2.1.356 on 2026-12-28, in one session with subagents nested three deep.

- **At `subagent_start`, `agent_id` differs from the `agent_id` on the same subagent's tool calls and `subagent_stop`.** Cursor has not sent the subagent's conversation ID yet, so the start carries its launch ID, which is the ID of the tool call that launched it. On Claude Code, one `agent_id` covers all of these events.
- **A script pairs a start with its stop by the launch ID.** The command below works on both providers. `gsub` is there because the launch ID can hold a line break.

  ```sh
  LAUNCH=$(printf '%s' "$INPUT" | jq -r '(.provider_raw.subagent_id // .agent_id) | gsub("\n"; "-")')
  ```

- **A script can't match a start to that subagent's tool calls until the stop.** Nothing in a tool call's payload reliably names the launch ID. The stop carries both IDs.
- **When a subagent starts another subagent, the inner one's `session_id` is the outer one's ID, not the main conversation's.** Claude Code gave the main session's ID at all three depths.
- **`subagent_start` hooks can run twice for one subagent, with the same IDs both times.** This happened on Cursor 3.36.4 when an editor window had the project open, and not when only the Agents Window did. On 3.36.19 they ran once in both cases, and why is not certain. A script that counts starts should skip an `agent_id` it has already seen.
- **A start may have no `subagent_stop`.** These hooks are among those that [do not run in Cursor's Agents Window](#hooks-that-do-not-run-in-cursors-agents-window).
- **A Cursor version that doesn't send `parent_agent_id` makes a subagent's tool calls look like a main conversation's.** `agent_id` is then `null`, and `session_id` is the subagent's own ID.

### Hooks that fail closed

`fail_closed = true` on a `[hooks.<id>]` entry renders as `"onFailure": "block"` on Claude Code v2.1.295 or later. Older versions ignore the key, so a failing hook is expected to let the action through there.

`agentspec validate` accepts the option on `pre_tool_use`, `user_prompt_submit`, and `pre_compact`. A failure on `stop`, `subagent_stop`, and the other events cannot stop anything.

**On `pre_compact`, a hook that fails every time also stops automatic compaction.** The option covers the compaction a user starts with `/compact` and both kinds Claude Code starts by itself: as the context fills up and, by its hooks reference, once a long conversation has sat idle. agentspec accepts no `matcher` that would pick one. When an automatic compaction is stopped, the conversation goes on uncompacted. By Claude Code's hooks reference, when the API has already refused a request for being over the context limit, stopping the compaction makes that request fail.

[`claude-pre-compact-on-failure`](../experiments/claude-pre-compact-on-failure/) measured this on Claude Code 2.1.358. A hook that exits 1, is missing, times out, or prints invalid JSON stops `/compact`. A hook that works does not, whether it prints nothing or adds context. For automatic compaction, the probe covers a hook that exits 1 and one that prints nothing, both as the context fills up. Compaction of an idle conversation was not measured.

Cursor has a per-script `failClosed` setting, and agentspec does not render it. Cursor counts a hook's empty output as a failure, while a canonical hook allows an action by printing nothing (see the empty-output semantics above), so rendering it could block every allowed action. `agentspec inspect` reports `fail_closed` as not delivered on Cursor.

### Unreachable provider-specific outputs

These output fields are not bridgeable from canonical:

- **Cursor-only**: `loop_limit`, `env`, `updated_mcp_tool_output`.
- **Claude-only**: `defer`, `continue: false`/`stopReason`, `suppressOutput`, `systemMessage`, `sessionTitle`, `WorktreeCreate` plain-stdout, `retry`.

A script cannot print these fields itself. The shim rejects any field outside the canonical six, as "Malformed-output handling" above says. A hook that needs one has to be registered in the provider's own configuration, outside agentspec.

Cursor's `followup_message` needs no field of its own: a deny or added context on `stop` writes it. On `subagent_stop` nothing writes it, because Cursor ignores it there.

Claude Code's `$CLAUDE_ENV_FILE` is not an output field. It is an environment variable that names a file, and the shim passes the environment on, so a `session_start` script can write to that file itself.

### Tool-result type coercion

The canonical `tool_response` field is provider-shaped in v1:

- Claude emits an object (or sometimes a string).
- Cursor emits a JSON-encoded string.

A script that reads `tool_response` portably must accept both forms. Use `jq 'fromjson'` (not `jq -r '.'`) to parse Cursor's string-form into an object:

```sh
# Defensive: parse the string form into an object when on Cursor.
RESPONSE=$(printf '%s' "$INPUT" | jq -c '.tool_response')
if [ "$(printf '%s' "$INPUT" | jq -r '.provider')" = "cursor" ]; then
    # `RESPONSE` is currently a JSON-encoded string; `fromjson` parses it
    # into the equivalent object/array/etc.
    RESPONSE=$(printf '%s' "$RESPONSE" | jq 'fromjson')
fi
# `RESPONSE` is now an object on both providers; access fields normally:
# printf '%s' "$RESPONSE" | jq -r '.stdout'
```

v2 may normalize `tool_response` to always be an object. The provider's raw shape remains available via `provider_raw.tool_response` / `.tool_output`.

### Automatic jq installation

v1 requires `jq` to be installed by the user. A future enhancement will auto-install `jq` into each plugin's persistent-data directory (`${CLAUDE_PLUGIN_DATA}` / `${CURSOR_PLUGIN_DATA}`) on first session, with SHA256-pinned downloads and macOS quarantine handling. Tracked in `TODO.md` at the repo root.

### Platform support

v1 supports macOS and Linux only. Windows support is a follow-up (requires a PowerShell variant of the shim).

## Schema versioning policy

The canonical schema is SemVer-tracked via the `schema_version` field emitted on every canonical payload. Today: `"1.4.0"`. 1.1.0 added `hook_id` to the envelope. 1.2.0 added `stop_hook_active` to `stop` and `subagent_stop`. 1.3.0 corrected `session_id` and `agent_id` for Cursor subagents. Before it, both named the parent at a subagent's start and stop, while a tool call inside a subagent had the subagent's ID as `session_id` and no `agent_id`. 1.4.0 added `mcp_server` and `mcp_tools` to the three tool events.

agentspec is pre-1.0, so this schema can still change, whatever its own version number says. We try to keep existing scripts working, but a release can break them when a change needs it. We may also drop support for an older schema version rather than keep the code that supports it.

- **Minor bumps** add a field, or correct the value an existing field holds. A script that relied on the old value may need a change.
- **Major bumps** remove or rename fields. Scripts that read removed fields will see them as absent (canonical input) or as parse errors (canonical output, which has `deny_unknown_fields`).
- **Deprecations** are announced before a field is removed when we can, but a field can also be removed without one.

Scripts that want to gate on schema version can read it directly:

```sh
VERSION=$(printf '%s' "$INPUT" | jq -r '.schema_version')
case "$VERSION" in
    1.*) ... ;;  # no field removed or renamed since 1.0
    *)   echo "unsupported schema version: $VERSION" >&2; exit 1 ;;
esac
```

A script that depends on the exact value of a field should also check the minor version, because a minor bump can correct that value.

## Migration from provider-specific scripts

Most hook scripts in the wild read a small dominant set of fields: `tool_input.command`, `tool_name`, `cwd`, `session_id`, `hook_event_name`. The canonical schema is a strict superset on these fields — i.e., the canonical name of each is identical to the dominant provider's name. **No migration is needed for scripts that read only these fields.**

Scripts that read provider-specific fields fall into a few common patterns:

### Pattern: Claude PreToolUse Bash blocker

Before (Claude-native):

```sh
#!/usr/bin/env sh
INPUT=$(cat)
CMD=$(printf '%s' "$INPUT" | jq -r '.tool_input.command // empty')
if echo "$CMD" | grep -qE 'rm -rf /'; then
    cat <<'JSON'
{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "blocked"}}
JSON
fi
```

(The heredoc delimiter is quoted — `<<'JSON'` rather than `<<JSON` — to suppress shell variable expansion inside the body. The body here has no expansions, but quoting the delimiter is the safer default when the body is meant as a literal.)

After (canonical):

```sh
#!/usr/bin/env sh
INPUT=$(cat)
CMD=$(printf '%s' "$INPUT" | jq -r '.tool_input.command // empty')
if echo "$CMD" | grep -qE 'rm -rf /'; then
    echo '{"permission_decision": "deny", "decision_reason": "blocked"}'
fi
```

The canonical output is shorter, doesn't repeat the event name in the JSON (the shim already knows it), and works under Cursor too.

### Pattern: Cursor `beforeShellExecution` blocker

Before (Cursor-native):

```sh
#!/usr/bin/env sh
INPUT=$(cat)
CMD=$(printf '%s' "$INPUT" | jq -r '.tool_input.command // empty')
if echo "$CMD" | grep -qE 'rm -rf /'; then
    echo '{"permission": "deny", "agent_message": "blocked"}'
fi
```

After (canonical): same as the Claude migration above. The shim handles both routings.

### Pattern: reading Claude's `permission_mode`

Before (Claude-native, no Cursor analog):

```sh
MODE=$(printf '%s' "$INPUT" | jq -r '.permission_mode')
```

After (canonical with explicit escape hatch):

```sh
# Only meaningful under Claude — Cursor's payload has no permission_mode.
MODE=$(printf '%s' "$INPUT" | jq -r '.provider_raw.permission_mode // empty')
if [ -n "$MODE" ]; then
    ...
fi
```

The `provider_raw.permission_mode` works under Claude and is `null` on Cursor, so the `// empty` makes the script defensive about single-provider fields.

## Example: cross-provider deny hook

A complete worked example — block any shell command that writes to a `.env` file, surfacing a user-facing message under both providers:

```sh
#!/usr/bin/env sh
# block-env-writes.sh — deny `pre_tool_use` shell events that touch .env files.
set -eu

INPUT=$(cat)
TOOL=$(printf '%s' "$INPUT" | jq -r '.tool_name // empty')
CMD=$(printf '%s' "$INPUT" | jq -r '.tool_input.command // empty')

# Only act on shell tool firings: `Bash` on Claude, `Shell` on Cursor.
case "$TOOL" in
    Bash | Shell) ;;
    *) exit 0 ;;
esac

# Detect any redirection or write to a .env file.
if echo "$CMD" | grep -qE '\.env\b'; then
    cat <<'JSON'
{
  "permission_decision": "deny",
  "decision_reason": "writing to .env files is not allowed in this project",
  "user_facing_message": "Edit .env via your editor, not Bash."
}
JSON
fi
```

`spec/hooks/hooks.toml`:

```toml
[hooks.block-env-writes]
events = ["pre_tool_use"]
matcher = "shell"
script = "scripts/block-env-writes.sh"
description = "Block shell commands that touch .env files"
```

**Under Claude.** The shim translates the canonical output to:

```json
{
  "hookSpecificOutput": {
    "hookEventName": "PreToolUse",
    "permissionDecision": "deny",
    "permissionDecisionReason": "writing to .env files is not allowed in this project"
  }
}
```

The user sees the deny + reason in Claude's UI, and the model sees the reason in its context.

**Under Cursor.** The shim translates to:

```json
{
  "permission": "deny",
  "agent_message": "writing to .env files is not allowed in this project",
  "user_message": "Edit .env via your editor, not Bash."
}
```

The user sees the deny in Cursor's UI, though as a generic message: `user_message` does not render there. `agent_message` does reach the agent. Both were measured against Cursor 3.16.17 — see [Cursor known limitations](#cursor-known-limitations) for the versions and the probes. The deny itself is honored regardless.

**Under both providers**, the identical script with identical canonical output achieves the same semantic effect — the migration friction that existed before the canonical schema is eliminated.
