# Cursor — which IDs do a subagent's hooks get?

**Question.** Which IDs do Cursor's hook payloads give a subagent, and the conversation that started it, when the subagent starts, calls a tool, and stops?

**Why it matters.** A hook script needs to know which subagent it runs for. agentspec's shim works that out from Cursor's ID fields: see `cursor_ids` in `src/hooks_canonical.rs`, and [`docs/hooks-canonical.md`](../../docs/hooks-canonical.md) for what a script then sees. A wrong belief about one of these fields gives a script the parent's ID in place of the subagent's, with no error.

**Driver:** `manual`. A person runs one chat in each of Cursor's two windows. The answer is computed from the capture by `_assertion` in `probe.py`, so no person interprets it.

Three terms are used below:

- **Starter:** the conversation that started a subagent. It is the main conversation, or another subagent.
- **Conversation ID:** a subagent's own `conversation_id`.
- **Launch ID:** the ID of the tool call that started a subagent, which Cursor sends as `subagent_id`.

## Running it

```sh
experiments/probe run cursor-subagent-identity
```

It prints the full procedure, with the text to send. In short:

1. Turn off "Include Third-Party Plugins, Skills, and Other Configs", then fully quit and reopen Cursor.
2. Open the printed directory in the Agents Window, and nowhere else. Run one command there to get the hooks approved.
3. In the same chat, run the first task, and wait 30 seconds after it ends.
4. Leave the Agents Window open, open the same directory in an editor window, and run the second task in a new chat on the same model. Wait 30 seconds again.

Each task starts the `id-outer` subagent, which runs one command that works and one that fails, then starts `id-inner`, which runs one command.

**Why two windows.** Two processes can run a chat's hooks, and they behave differently. When no editor window has the directory open, the app's background process runs them. When an editor window has it open, that window runs them.

**Why the approval command comes first.** The Agents Window runs a project hook only after the user approves its exact command, and it can ask only while the agent is working. A hook approved during the measured part would miss events.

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

**`sends_version` also checks the procedure.** It shows whether an editor window had the directory open during the first chat. If it is `true` for the Agents Window, that chat did not measure the background process alone. The probe still records such a run, as `refuted`, because the same value would also mean that the background process had begun to send a version. Rule out an open editor window before reading it as a change in Cursor.

**An absence is part of the answer.** `stops` is `0` in the Agents Window, which a broken hook would also give. The same `hooks.json` and the same hook script do record stops in the editor window, so the registration is known to work.

## What stops a bad session from being recorded

`_wait_for` holds once each chat ran its first command, its last command, and all three subagent commands, and the editor window's chat has a stop for both subagents. A skipped step therefore times out, and is never recorded as a change in Cursor. An editor window that runs no stop hook also times out, with its capture kept. The Agents Window's chat is not held to its stops, because Cursor may run none there.

`_judge` then refuses seven captures that could give a false result:

- **One with an `unparsed` line.** The hook could not read a payload, and it may be a stop that would then count as never run.
- **One where two chats ran the same first command.** A restarted chat mixes two sets of subagents. Start over in a new directory instead.
- **One where the editor window continued the Agents Window's chat.** The two chats then share one conversation.
- **One where a chat started the same subagent twice.** The second start would read as a repeated hook. Cursor's own repeated start hooks carry one launch ID, so they are not refused.
- **One where the main agent and the two subagents did not each do their own steps.** The steps are the commands, and starting `id-outer` and `id-inner`. A subagent that was never started would read as one whose hooks never ran, and one started by the wrong agent would seem to name the wrong starter.
- **One where the command that has to fail was run with more after it.** Text such as `|| true` makes it succeed, and `calls` then lacks `postToolUseFailure`.
- **One where a subagent of the Agents Window's chat stopped after the editor window's chat began.** Neither window's stops can then be counted.

Agents are told apart by `conversation_id`. If Cursor began to give a subagent's tool calls their starter's `conversation_id`, `_judge` would refuse the capture rather than record the change. When a careful second run is refused in the same way, read the kept capture before running it again.

## Limits

- **The app was 3.36.4.** The record names that version because the editor window's chat sends it. The Agents Window's chat sends only `headless`, which names no version.
- **The two chats ran on different models.** The procedure asks for one model, but the Agents Window's chat used Grok 4.7 and the editor window's chat used GPT-6.2 Sol. This record alone therefore can't separate the window from the model. A hand capture of an editor window on Grok 4.7 and Cursor 3.36.4 showed the same IDs, the same double start, and one stop per subagent, which points to the window. Other models are unmeasured.
- **The Agents Window stayed open during the editor window's chat.** The record can't say what an editor window does alone.
- **The third-party setting was off, and starts still ran twice.** Two hand captures with it on showed the same double start, so imported hooks are not the cause. The payloads don't carry the setting, so this rests on the procedure.

## Samples

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `confirming.json` | `capture` | equals `expected` | `true` | `"3.36.4"` |
| `before-editor-window-done.json` | `prefix` | equals `expected` | `false` | `"3.36.4"` |
| `edited-stop-names-starter.json` | `edited` | `stop_id` is `"other"` for the editor window's `id-outer` | `true` | `"3.36.4"` |

`before-editor-window-done.json` is the capture cut with `--lines 36`, before the editor window's last command. `edited-stop-names-starter.json` is the refuting sample. It is synthetic, as its `note` records, because no fixture makes Cursor name the starter as the subagent that stopped. `just probe-test` re-proves every result on every run.

The package has no discriminator variant, for the same reason: Cursor writes these IDs, and nothing in a fixture changes them.

## Depth

`depth: null` — a finding about hook payloads, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. `_capture_version` in `probe.py` reads the first `cursor_version` that is not `headless`. `just probe-status` therefore computes no version drift for this package.
