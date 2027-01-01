# Cursor — which type names do subagent hooks get?

**Question.** Under which type names do Cursor's general-purpose and explore subagents reach `subagentStart` and `subagentStop` hooks, does an exact matcher on those names fire, and does Cursor start a planning subagent when asked for one?

The names are encoded in `CursorAdapter::matcher_subagent_names`, and listed in [Subagent-type matchers on Cursor](../../docs/hooks-canonical.md#subagent-type-matchers-on-cursor).

**Why it matters.** A hook's `matcher` on these two events is tested against the subagent's type name. A matcher that names a type Cursor never sends does not fire, and Cursor reports no error.

**Driver:** `vm`. A script, `_steps` in `probe.py`, runs one chat in each of the app's two windows, in a VM. The answer is computed from the capture by `_assertion`, so no person interprets it.

## Running it

```sh
experiments/probe request cursor-subagent-type-names --app-version 3.36.19
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model <name>...
```

The first command prints the second, filled in, for the user to approve. [A VM run](../README.md#a-vm-run) says what the VM needs.

One run uses at most 2 chats and 2 messages. Both chats run on Grok 4.7 at high reasoning effort, each on the first of the two names that the app's menu lists. Cursor picks the explore subagent's model itself, so the request also names the four models it may choose, marked `(subagent)`. The script:

1. Turns off the setting that imports hooks, skills and rules from other tools' folders, and restarts the app. The value is read back and saved with the run's observations.
2. Starts a chat in the Agents Window with the task below, waits for the reply, and then until no hook has run for 30 seconds.
3. Opens the same folder in an editor window, with the Agents Window still open, and does the same there in a new chat.

The task runs one command, starts a general-purpose subagent, an explore subagent and a planning subagent, one after another, and runs a last command. Each subagent gets a prompt of its own, and only has to reply with one word.

**Why the Agents Window's chat comes first.** An editor window that has the folder open runs the hooks of every chat in that folder. Before one is open, the app's background process runs them, and that is what the first chat measures.

**Why there is no approval message.** The app runs a project hook only after its exact command was approved, once in each window. This probe has three commands, and an approval is lost when the reply finishes first, so a short first message could lose the last one. Each command is therefore also registered on `sessionStart` and `preToolUse`, where the app asks early in the long task. `_judge` refuses a run in which one was approved too late.

## How a subagent is recognized

**A subagent is recognized by its prompt, never by its type.** Cursor sends the prompt in `task`, at a start and at a stop. A type name nobody expected is therefore recorded as an answer, and does not read as a subagent that never started.

A chat is recognized by its ID. Its own events, and the starts and stops of its subagents, carry it in `conversation_id`.

`hooks.json` has three kinds of entry on the two subagent events, and the first argument of each command names its kind:

| Case | Matcher | What it shows |
| --- | --- | --- |
| `any` | none | every type name |
| `general` | `^generalPurpose$\|^general-purpose$` | which subagents this matcher fires for |
| `explore` | `^explore$` | which subagents this matcher fires for |

## The assertion

`expected` holds the same keys for `agents_window` and `editor_window`:

| Key | What it says |
| --- | --- |
| `sends_version` | Some payload of the chat carries a real `cursor_version`, not the text `headless` |
| `start`, `stop` | For the general-purpose and the explore subagent, the type names its `subagentStart` or `subagentStop` hooks got. Empty when no such hook ran |
| `matched_at_start`, `matched_at_stop` | For the `general` and the `explore` matcher, which of those two subagents it fired for |
| `starts_a_plan_type` | The subagent asked to plan started under a type whose name contains "plan" |

**`sends_version` also checks the procedure.** It shows whether an editor window had the folder open during the first chat. Rule that out before reading a `true` for the Agents Window as a change in Cursor.

**An absence is part of the answer.** `stop` is empty in the Agents Window, which a broken hook would also give. The same `hooks.json` and the same hook script do record stops in the editor window, so the registration is known to work.

**How often a hook ran is not part of it.** The answer holds which names arrived and which matchers fired, so a hook that ran twice for one subagent changes nothing.

## What stops a bad run from being recorded

`_wait_for` holds once each chat ran its last command, and the editor window's chat has a stop for both the general-purpose and the explore subagent. A run with a skipped step therefore gives no result. The same goes for an editor window that runs no stop hook: that is never recorded as a change in Cursor, and the capture is kept. The Agents Window's chat is not held to its stops, because Cursor may run none there.

`_judge` then refuses nine captures that could give a false result:

- **One with an `unparsed` line.** The hook could not read a payload, and it may be a start or a stop that would then count as never run.
- **One where the editor window continued the Agents Window's chat.** The two chats then share one ID, and each window's answer would hold the other's names.
- **One where no hook captured a chat's first command.** The hooks were probably approved too late, so more of the chat may be missing.
- **One where another chat ran a chat's first command.** That command belongs to one window's task, so the two sets of subagents may be mixed.
- **One where one of the three hook commands had not run before a chat's first subagent started.** It may not have been approved yet, and a matcher that never fired would then say nothing about its names.
- **One where no subagent started with one of the three prompts.** A step that was skipped, or a prompt that was changed, would read as a type whose hooks never ran, or as Cursor having no planning type.
- **One where the agent did not ask exactly once for the type that a step names,** for the general-purpose or the explore step. The `preToolUse` line of the call that starts a subagent holds the type the agent asked for. If it asked for another one, the agent's choice would be recorded as a name that Cursor changed. If it asked twice, the names could come from two subagents. The type asked for and the type that hooks get are separate values, so a change in Cursor's names is still recorded.
- **One where a subagent of the Agents Window's chat stopped after the editor window's chat began.** The editor window ran that hook, so it would count as a stop hook of the Agents Window that never ran there.
- **One with a start or a stop that carries neither chat's ID, none of the three prompts, or no type.** The answer would leave it out, so a stop hook that did run would read as one that never ran.

## Limits

- **It ran on one chat model and one app version:** Grok 4.7 High Fast in both windows, on 3.36.19. In both, the general-purpose subagent and the one asked to plan ran on `grok-4.7-high-fast`, and the explore subagent on `composer-2.5-fast`, as `subagent_model` says in the kept capture's starts.
- **It measured foreground subagents,** one at a time, as the task asks. `_judge` does not check that the agent kept to it. In the recorded run it did: `run_in_background` is `false` on every call that started one.
- **`task`, `conversation_id` and `subagent_type` are taken from what Cursor sends.** If a start or a stop lacked its prompt or its type, or carried another ID than its chat's, the run would give no result rather than record the change.
- **The types an agent can ask for are taken from the app's code and earlier captures.** If Cursor renamed those, `_judge` would refuse the capture too. When a second run is refused in the same way, read the kept capture before asking for another.
- **`starts_a_plan_type: false` shows that one request in each chat started no such type.** The agent asked for `generalPurpose` both times. That does not prove that none exists. That part rests on the app's code, which on 3.36.19 defines general-purpose, explore, shell and several other built-in subagents, but no planning one.
- **`stop` says nothing about the subagent asked to plan.** If Cursor ran a stop hook for that one alone in the Agents Window, the answer would not show it.
- **An exact matcher that fires says nothing about one without anchors.** The probe registers none.

## Samples

| Sample | Origin | `assertion` | `wait_for` |
| --- | --- | --- | --- |
| `confirming.json` | `capture` | equals `expected` | `true` |
| `before-editor-window-done.json` | `prefix` | equals `expected` | `false` |
| `edited-explore-name.json` | `edited` | `start.explore` is `["Explore"]` for the editor window | `true` |

`before-editor-window-done.json` is the capture cut with `--lines 51`, before the editor window's last command. `edited-explore-name.json` is synthetic, as its `note` records, because no fixture makes Cursor rename a type. `just probe-test` re-proves every result on every run. `lib/tests/test_repo_subagent_type_names.py` makes one slip at a time in `confirming.json`, and shows that `_judge` refuses it.

The package has no discriminator variant, for the same reason: Cursor writes these names, and nothing in a fixture changes them.

## Depth

`depth: null` — a finding about hook payloads and matchers, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "vm"`. The driver reports the app's version before the first chat, and the run refuses any version but the one it was asked for. The editor window's payloads carry the same version, and the judge refuses one that differs. The Agents Window's payloads say only `headless`. `just probe-status` computes no version drift for this package.
