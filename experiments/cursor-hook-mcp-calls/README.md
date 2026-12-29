# Cursor — how do MCP calls reach hooks?

**Question.** Under which tool and server names do MCP calls reach Cursor's three tool-event hooks, and which of them do a matcher for one tool and a matcher for every MCP tool select?

**Why it matters.** A hook meant for one MCP tool has to be written for Cursor in the names Cursor gives hooks. Two servers can offer a tool with the same name, so whether these events' input names the server decides whether a hook on them can tell the two servers' calls apart.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

## Running it

```sh
experiments/probe run cursor-hook-mcp-calls
```

The run prints the steps and both prompts. Each chat makes eight small MCP calls and runs one shell command. Four things about the procedure matter to the result:

- **One chat runs in the Agents Window and one in an editor window.** Different parts of the app run the hooks of each. While the folder is open in no editor window, the app's background process runs them, and otherwise the editor window does, even for a chat in the Agents Window. The judge refuses a capture whose chats do not show both.
- **`home-setup.sh` changes files in your home directory.** `install` adds a server to `~/.cursor/mcp.json` and a small plugin under `~/.cursor/plugins/local/`, after a backup. `restore` puts everything back, and is needed however the run ends.
- **"Include Third-Party Plugins, Skills, and Other Configs" is off during the run.** It brings Claude Code hooks into an editor window, and one that blocks a call would change the result.
- **All three hook commands must be approved.** In the Agents Window, Cursor runs a project's hook command only once you have approved it. A missed approval of the command ending in `exact` or `server` looks exactly like a matcher that selects nothing, and the judge does not refuse it, because whether the matchers select a call is the question. Before trusting a record in which either case is missing from every call of a chat, make sure that its command was approved.

The two windows list MCP servers in different places, as seen on 3.36.4. In the Agents Window, a project's servers appear only under the chat's + button, in the MCP list, where they start switched off. Customize does not list them there. In an editor window, Customize > MCPs lists them with a `project` label. Servers from `~/.cursor/mcp.json` and from a plugin were already on in the Agents Window's list. In the editor window, the project's servers had to be enabled too.

## How a call is identified

Each prompt gives every call a `note` argument of its own, such as `probe-note-two`. A line of the capture belongs to a call when some string of its `tool_input` equals that note. The tool's and the server's names are never consulted, so a name nobody expected is recorded as an answer.

The five test servers all offer the tools `alpha` and `alpha_more`:

| Note | Server | Where it is configured |
| --- | --- | --- |
| `probe-note-one`, `probe-note-more`, `probe-note-deny` | `probe-one` | the project's `.cursor/mcp.json` |
| `probe-note-two` | `probe-two` | the project's `.cursor/mcp.json` |
| `probe-note-space` | `probe three`, a name with a space | the project's `.cursor/mcp.json` |
| `probe-note-home` | `probe-home` | `~/.cursor/mcp.json` |
| `probe-note-plugin` | `probe-plug` | a local plugin's `mcp.json` |

The first call of each chat, `probe-note-approve`, is not measured. It makes the app ask about the hook commands before a measured call depends on them.

## The assertion, part by part

The assertion gives the same three values for each window's chat:

- **`calls`** — for each measured note, the tool names and server names its lines carry, and the hook entries that fired on each event. `null` stands for a line with no server name. The entries are `any`, with no matcher; `exact`, with `^MCP:alpha$`; and `server`, with `^MCP:`.
- **`matched_other`** — every tool that is not an MCP one and that `exact` or `server` fired for.
- **`plugin_field`** — every value of `mcp_server_plugin`, a field the app's code has.

`wait_for` is true once each chat has finished its last shell command. It depends on no tool's or server's name.

The judge also refuses a chat in which a measured call never started or never finished, because an agent that skips a step would otherwise read as a change in Cursor. It leaves out whether `probe-note-deny` finished, because that call is meant to be blocked.

## What was measured

Both chats ran on Grok 4.7, in Cursor 3.36.4, and gave the same values. The operator chose it as Grok 4.7 High Fast.

- **An MCP call reaches all three events as `MCP:` and the tool's own name**, such as `MCP:alpha`.
- **None of the three events names the server**, in either window. That holds for a project's servers, for one in `~/.cursor/mcp.json`, and for a plugin's. The calls to `alpha` on `probe-one` and on `probe-two` differ in nothing that tells the servers apart.
- **`^MCP:alpha$` fires for `alpha` on every server, and not for `alpha_more`.**
- **`^MCP:` fires for every MCP call, and not for the shell command.**
- **A denied call reaches `postToolUseFailure`** under the same tool name.

**The app's code can also send the name, on a path these calls did not take.** This was read in the 3.36.17 app, and not measured. The part of the app that runs an MCP tool on the machine adds `mcp_server_name` to the input of these hooks. The agent's own loop can ask for the hook run instead, and its request has fields for the tool's name, input and call id, and none for the server. The captured payloads have their keys in the order that the agent loop's request gives. If a later version takes the other path, the names appear and the record of that run is `refuted`.

## The assertion discriminates

| Sample | Origin | What differs from `expected` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-done.json` | `prefix` | nothing | `false` | `"3.36.4"` |
| `confirming.json` | `capture` | nothing | `true` | `"3.36.4"` |
| `edited-server-named.json` | `edited` | the editor window's `probe-note-two` has the server `probe-two` | `true` | `"3.36.4"` |

`before-done.json` is the confirming capture cut with `--lines 95`, where the editor window's last command has started and not finished, which makes it `wait_for`'s false side. `edited-server-named.json` is synthetic, as its `note` records, because no fixture makes Cursor name a server.

The package has no discriminator variant for the same reason. `just probe-test` re-proves every result on every run.

## Oracle limits

- **The first chat's model is the operator's word.** The app's background process sends `headless` as the model too. The editor window's payloads carry `grok-4.7`, and nothing about its effort or speed, so "High Fast" is the operator's word for both chats.
- **Other models are not measured,** and neither are MCP servers that run on Cursor's backend.
- **`postToolUseFailure` was reached by a denied call only.** What a call that fails in its server sends is not measured.
- **`beforeMCPExecution` and `afterMCPExecution` are not measured.** Cursor's hooks page lists a server name for both.

## The capture hook

`fixtures/capture/dump-hook.sh` differs from the other packages' hooks in three ways:

- **It wraps each payload in its case**, the name of the `hooks.json` entry that ran it, because Cursor's payload does not say which entry it was sent to.
- **It takes a lock before it appends.** Several entries fire at once, and one interleaved line would make the judge refuse the whole capture.
- **It denies one call**, `probe-note-deny` on `preToolUse`, and only as the `any` case, so the call is blocked even when no matcher fires.

## Depth

`depth: null` — a finding about hook firing, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `_capture_version` in `probe.py`, reads the first `payload.cursor_version` that is not `headless`. Only the editor window's chat sends one: the app's background process, which runs the Agents Window's hooks while the folder is open in no editor window, sends `headless` in its place. `just probe-status` computes no version drift for this package, as for every other Cursor one.
