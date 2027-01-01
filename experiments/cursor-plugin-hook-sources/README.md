# Cursor — where do a plugin's hooks run?

**Question.** In each of Cursor's windows, with third-party imports off and on, do a local plugin's hooks run, do the hooks in the project's and the user's `hooks.json` run, and does the plugin's always-on rule reach the model?

Third-party imports are the app's setting "Third-Party Plugins, Skills, and Configurations", under Settings → Agents → Imports.

**Why it matters.** agentspec can ship hooks to Cursor in a plugin, or in a `hooks.json` file. A hook that never runs can't say so, so an author who picks the wrong one ships a guard that never guards. The answer decides what agentspec tells authors about plugin hooks, and what it can offer them instead.

**Driver:** `vm`. A script, `_steps` in `probe.py`, runs four chats in the app, in a VM. The answer is computed from the capture by `_assertion`, so no person interprets it.

## Running it

```sh
experiments/probe request cursor-plugin-hook-sources --app-version 3.36.19
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model "Grok 4.7 High" --model "Grok 4.7 High Fast"
```

The first command prints the second, filled in, for the user to approve. [A VM run](../README.md#a-vm-run) says what the VM needs.

One run uses at most 4 chats and 6 messages, on Grok 4.7 at high reasoning effort, under the first of the two names that the app's menu lists. The script:

1. Installs the user's `~/.cursor/hooks.json` and a local plugin, which has hooks and an always-on rule, and restarts the app. The project has a `.cursor/hooks.json` of its own.
2. Runs one chat for each row below, in this order. Before each, it sets third-party imports, and after each it reads the setting back.

| Chat               | Window        | Third-party imports |
| ------------------ | ------------- | ------------------- |
| `probe-agents-off` | Agents Window | off                 |
| `probe-agents-on`  | Agents Window | on                  |
| `probe-editor-on`  | Editor window | on                  |
| `probe-editor-off` | Editor window | off                 |

The rule gives the agent a probe word. Each chat's measured message asks for one command that holds the chat's name and that word, or `none` for an agent that was given no word.

**Why the Agents Window comes first.** An editor window that has the folder open runs that folder's hooks for both windows.

**Why the first chat in each window runs an approval command first.** The app asks about a project's hook command once in each window, and a hook that waits for the approval can run late or not at all. In a measured command that would look like a project hook that doesn't run.

**Why the project's command is also on `sessionStart`.** The driver gives up on an approval about 20 seconds after the message was sent. On `sessionStart` the app can ask about the command before the agent's first tool call. What that entry captures never counts toward the answer. The other two files don't have it, because the app asks about no command of theirs.

**Every hook runs the same script,** which writes the name of the file its entry is in, `project`, `user` or `plugin`, beside the payload. The payload itself doesn't say which file a hook came from.

## The assertion

`expected` holds the same keys for `imports_off` and `imports_on`, under `agents_window` and `editor_window`:

| Key | What it says |
| --- | --- |
| `plugin_hook` | A `preToolUse` hook from the plugin ran for the chat's measured command |
| `project_hook` | One from the project's `.cursor/hooks.json` did |
| `user_hook` | One from the user's `~/.cursor/hooks.json` did |
| `plugin_rule` | The measured command holds the probe word, so the plugin's rule reached the model. `false` means that it holds `none` |

**An absence is part of the answer.** `plugin_hook` is `false` in three chats, which a broken hook would also give. The same plugin, with the same script, does record its hooks in the fourth. `plugin_rule` shows that the plugin itself loaded in the other three.

## What was measured

On Cursor 3.36.19, on 2026-12-31, all four chats ran on Grok 4.7 High Fast. Every value matched `expected`:

| Window | Third-party imports | The plugin's hooks | The project's and the user's hooks | The plugin's rule |
| --- | --- | --- | --- | --- |
| Agents Window | off or on | did not run | ran | reached the model |
| Editor window | off | did not run | ran | reached the model |
| Editor window | on | ran | ran | reached the model |

## What stops a bad run from being recorded

`_wait_for` holds once a `postToolUse` hook of any source saw each chat's measured command. A chat in which no hook ran therefore gives no result, and never counts as a plugin hook that didn't run.

`_judge` then refuses six runs that could give a false result:

- **One with an `unparsed` line.** The hook could not read a payload, and it may be one that would then count as never run.
- **One with a payload that belongs to none of the four chats.** It may be a plugin hook that Cursor sent under another ID, which would then count as never run.
- **One where third-party imports did not have the chat's value both before and after it.** The answer would stand under the wrong setting.
- **One where the other window's process ran a chat's hooks.** The Agents Window's background process sends `headless` as `cursor_version`, and an editor window sends the app's version.
- **One where the agent made any tool call other than the command it was asked for.** Quote marks don't matter, but a command with more around it is refused. The agent may have found the probe word in a file, which would look like a rule that reached the model.
- **One where the agent gave neither the probe word nor `none`, or gave both.** It then said nothing about the rule. Upper and lower case count the same.

A line belongs to a chat when its `conversation_id` is the ID the driver reported for that chat.

## Limits

- **It ran on one model,** Grok 4.7 High Fast in both windows.
- **Only a local plugin is measured,** one under `~/.cursor/plugins/local/`, not one installed from a marketplace. A marketplace install would change the user's account on every run.
- **No editor window had the folder open during the Agents Window's chats.** While one does, it runs the folder's hooks for the Agents Window's chats too, and this probe does not measure that.
- **The setting's state comes from the app's checkbox,** because no hook input shows it.

## Samples

| Sample | Origin | `assertion` | `wait_for` |
| --- | --- | --- | --- |
| `confirming.json` | `capture` | equals `expected` | `true` |
| `before-done.json` | `prefix` | equals `expected` | `false` |
| `edited-plugin-hook-in-agents-window.json` | `edited` | `plugin_hook` is `true` for `agents_window` with imports on | `true` |

`before-done.json` is the capture cut with `--lines 30`, before the last chat's `postToolUse` lines. The edited sample is synthetic, as its `note` records: it adds one line that a plugin's hook would have written in `probe-agents-on`. `just probe-test` re-proves every result on every run.

The package has no discriminator variant. Nothing in a fixture makes the app run a plugin's hook where it doesn't, so the edited sample shows the assertion's other outcome.

## Depth

`depth: null` — a finding about which hooks run, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "vm"`. The driver reports the app's version before the first chat, and the run refuses any version but the one it was asked for. The editor window's payloads carry the same version, and the judge refuses one that differs. The Agents Window's payloads say only `headless`. `just probe-status` computes no version drift for this package.
