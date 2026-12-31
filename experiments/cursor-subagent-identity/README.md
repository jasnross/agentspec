# Cursor — which IDs do a subagent's hooks get?

**Question.** Which IDs do Cursor's hook payloads give a subagent, and the conversation that started it, when the subagent starts, calls a tool, and stops?

**Why it matters.** A hook script needs to know which subagent it runs for. agentspec's shim works that out from Cursor's ID fields: see `cursor_ids` in `src/hooks_canonical.rs`, and [`docs/hooks-canonical.md`](../../docs/hooks-canonical.md) for what a script then sees. A wrong belief about one of these fields gives a script the parent's ID in place of the subagent's, with no error.

**Driver:** `vm`. A script, `_steps` in `probe.py`, runs one chat in each of the app's two windows, in a VM. The answer is computed from the capture by `_assertion`, so no person interprets it.

Three terms are used below:

- **Starter:** the conversation that started a subagent. It is the main conversation, or another subagent.
- **Conversation ID:** a subagent's own `conversation_id`.
- **Launch ID:** the ID of the tool call that started a subagent, which Cursor sends as `subagent_id`.

## Running it

```sh
experiments/probe request cursor-subagent-identity --app-version 3.36.19
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model "Grok 4.7 High" --model "Grok 4.7 High Fast"
```

The first command prints the second, filled in, for the user to approve. [A VM run](../README.md#a-vm-run) says what the VM needs.

One run uses at most 2 chats and 4 messages. Both chats run on Grok 4.7 at high reasoning effort, each on the first of the two names that the app's menu lists. The script:

1. Turns off the setting that imports hooks, skills and rules from other tools' folders, and restarts the app. The value is read back and saved with the run's observations.
2. Starts a chat in the Agents Window that runs one command, to get the hook approved.
3. Sends the first task in the same chat, waits for the reply, and then until no hook has run for 30 seconds.
4. Opens the same folder in an editor window, with the Agents Window still open, and does the same there in a new chat, with an approval command and a task of its own.

Each task starts the `id-outer` subagent, which runs one command that works and one that fails, then starts `id-inner`, which runs one command.

**Why two windows.** Two processes can run a chat's hooks, and they behave differently. When no editor window has the directory open, the app's background process runs them. When an editor window has it open, that window runs them.

**Why each chat runs an approval command first.** The app runs a project hook only after its exact command was approved, once in each window. A hook approved during the measured part would miss events. The hook is also registered on `sessionStart`, so that the app can ask about it before the agent's first tool call. `probe.py` leaves those lines out of what it measures.

## The assertion

`expected` holds the same keys for `agents_window` and `editor_window`:

| Key | What it says |
| --- | --- |
| `sends_version` | Some payload of the chat carries a real `cursor_version`, not the text `headless` |
| `main_calls_name_a_parent` | A tool call of the main conversation carries `parent_agent_id`. A `true` would mean that the field does not mark a subagent |
| `outer`, `inner` | What the events of `id-outer` and `id-inner` carry, in the keys below |

Each subagent has these keys. A key that asks about events that never ran is `null`.

| Key | What it says |
| --- | --- |
| `starts` | How many times `subagentStart` hooks ran |
| `start_id` | Which ID `subagent_id` holds at the start: `launch`, `conversation`, `missing`, `other`, or `mixed` when the events disagree |
| `start_names_starter` | At the start, `conversation_id` and `parent_conversation_id` both name the starter |
| `calls` | The tool events that ran inside the subagent |
| `calls_name_starter` | `parent_agent_id` names the starter on every one of them |
| `calls_name_self` | `agent_id` equals `conversation_id` on every one of them |
| `stops` | How many times `subagentStop` hooks ran |
| `stop_id` | Which ID `child_conversation_id` holds at the stop |
| `stop_launch_id` | Which ID `subagent_id` holds at the stop |
| `stop_names_starter` | At the stop, `conversation_id` and `parent_conversation_id` both name the starter |

**`sends_version` also checks the procedure.** It shows whether an editor window had the folder open during the first chat. If it is `true` for the Agents Window, that chat did not measure the background process alone. The probe still records such a run, as `refuted`, because the same value would also mean that the background process had begun to send a version. Rule out an open editor window before reading it as a change in Cursor.

**The editor window's part of the capture begins with its own conversation,** whatever that chat does first. Its approval command, which carries a real version, therefore never counts as the Agents Window's.

**An absence is part of the answer.** `stops` is `0` in the Agents Window, which a broken hook would also give. The same `hooks.json` and the same hook script do record stops in the editor window, so the registration is known to work.

## What stops a bad run from being recorded

`_wait_for` holds once each chat ran its first command, its last command, and all three subagent commands, and the editor window's chat has a stop for both subagents. A run with a skipped step therefore gives no result, and is never recorded as a change in Cursor. The same goes for an editor window that runs no stop hook, and its capture is kept. The Agents Window's chat is not held to its stops, because Cursor may run none there.

`_judge` then refuses seven captures that could give a false result:

- **One with an `unparsed` line.** The hook could not read a payload, and it may be a stop that would then count as never run.
- **One where two chats ran the same first command.** Their two sets of subagents could not be told apart.
- **One where the editor window continued the Agents Window's chat.** The two chats then share one conversation.
- **One where a chat started the same subagent twice.** The second start would read as a repeated hook. A start hook that Cursor itself repeats carries the same launch ID, so it is not refused.
- **One where the main agent and the two subagents did not each do their own steps.** The steps are the commands, and starting `id-outer` and `id-inner`. A subagent that was never started would read as one whose hooks never ran, and one started by the wrong agent would seem to name the wrong starter.
- **One where the command that has to fail was run with more after it.** Text such as `|| true` makes it succeed, and `calls` then lacks `postToolUseFailure`.
- **One where a subagent of the Agents Window's chat stopped after the editor window's chat began,** its approval command included. Neither window's stops can then be counted.

Agents are told apart by `conversation_id`. If Cursor began to give a subagent's tool calls their starter's `conversation_id`, `_judge` would refuse the capture rather than record the change. When a second run is refused in the same way, read the kept capture before asking for another.

## The editor window's start hooks

**On Cursor 3.36.4 the editor window ran each `subagentStart` hook twice, and on 3.36.19 it ran each once.** `expected` holds the later answer. Every other key was the same on both versions. The record from 2026-12-31 says `refuted` because `expected` still held two starts when it was written.

- **Three captures on 3.36.4 show the double start:** the one behind the records from 2026-12-28, and two hand captures. Both starts of a pair carried one launch ID.
- **The run on 3.36.19 missed no start.** The app's own hook log for that run holds one request and one hook run for each of the two subagents.
- **The cause is not certain.** A change in the app is likely, since neither the model nor the third-party setting explains the difference: see "Limits". But the older captures came from a person's own Mac, and the run on 3.36.19 from a clean VM, where the editor window's chat also ran an approval command first.

## Limits

- **It ran on one model,** Grok 4.7 High Fast in both windows.
- **The records from 2026-12-28 had two models.** They are of Cursor 3.36.4. The Agents Window's chat used Grok 4.7 and the editor window's chat used GPT-6.2 Sol, so those records alone can't separate the window from the model. A hand capture of an editor window on Grok 4.7 and Cursor 3.36.4 showed the same IDs, the same double start, and one stop per subagent, which points to the window.
- **The Agents Window stayed open during the editor window's chat.** The record can't say what an editor window does alone.
- **The third-party setting was off.** On 3.36.4, starts ran twice with it off and with it on, so imported hooks were not the cause there.

## Samples

| Sample | Origin | `assertion` | `wait_for` |
| --- | --- | --- | --- |
| `confirming.json` | `capture` | equals `expected` | `true` |
| `before-editor-window-done.json` | `prefix` | equals `expected` | `false` |
| `edited-editor-starts-twice.json` | `edited` | `starts` is `2` for both of the editor window's subagents | `true` |
| `edited-stop-names-starter.json` | `edited` | `stop_id` is `"other"` for the editor window's `id-outer` | `true` |

`before-editor-window-done.json` is the capture cut with `--lines 38`, before the editor window's last command. The two edited samples are synthetic, as their `note`s record. `edited-editor-starts-twice.json` repeats the editor window's `subagentStart` lines, as Cursor 3.36.4 left them. `edited-stop-names-starter.json` exists because no fixture makes Cursor name the starter as the subagent that stopped. `just probe-test` re-proves every result on every run.

The package has no discriminator variant, for the same reason: Cursor writes these IDs, and nothing in a fixture changes them.

## Depth

`depth: null` — a finding about hook payloads, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "vm"`. The driver reports the app's version before the first chat, and the run refuses any version but the one it was asked for. The editor window's payloads carry the same version, and the judge refuses one that differs. The Agents Window's payloads say only `headless`. `just probe-status` computes no version drift for this package.
