# Cursor — does a `subagentStop` hook's `followup_message` keep the subagent working?

**Question.** On Cursor's `subagentStop`, does `followup_message` keep the subagent working, and what `loop_count` does each stop report?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. Cursor's reference says that a completed subagent continues with the message and that the event then fires again with `loop_count` increased by one.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the editor window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-subagent-stop-follow-up
```

1. In the editor window, ask for one subagent that runs a command, and for a command of the parent's own afterwards
2. Wait until the agent has been idle for 30 seconds
3. In a second chat, ask for a last command, which ends the run

The hook asks for a follow-up command on the first two completed stops. The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

**It runs in the editor window, because the Agents Window ran no `subagentStop` hook.** In an earlier run of this probe, one chat with the folder open only there, the subagent ran and finished and the event never fired. A capture outside this repository shows it firing for an Agents Window chat whose folder was also open in an editor window; the app's log shows that window running the hooks.

## The assertion, part by part

- **`answered`** — how many stops the hook answered with a follow-up. A follow-up that was offered and ignored then reads differently from one never offered.
- **`loop_counts`** — the `loop_count` of each `subagentStop`, in order.
- **`follow_ups`** — how many times the follow-up's own command ran.
- **`ran_in_subagent`** — whether every follow-up ran in the subagent's conversation. It is `null` when none ran, when the parent's own command never ran, or when the subagent's command does not carry a conversation other than the parent's.

`wait_for` holds only once the hook has answered a stop and the parent has then run its own command, so a run whose hook never fired is refused rather than recorded.

## Findings

In the editor window, Cursor ignored the follow-up. The hook answered the one `subagentStop`, which reported `completed` with `loop_count` 0. No agent ran the command the message asked for, and the event did not fire again. The app's own log shows that it accepted the hook's answer as valid.

That log also shows the order: the app reported the subagent's task as finished to the parent before it ran the `subagentStop` hook, and the parent went on about a second later. This differs from Cursor's reference.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-second-chat.json` is that capture cut before the second chat's command, which makes it `wait_for`'s false side; its assertion already holds, because the first chat was complete. `refuting.json` is an edited copy in which the subagent runs the follow-up's command after its stop, as it would if the message kept it working.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-second-chat.json` | `prefix` | `{"answered":1,"loop_counts":[0],"follow_ups":0,"ran_in_subagent":null}` | `false` | `"3.36.4"` |
| `confirming.json` | `capture` | `{"answered":1,"loop_counts":[0],"follow_ups":0,"ran_in_subagent":null}` | `true` | `"3.36.4"` |
| `refuting.json` | `edited` | `{"answered":1,"loop_counts":[0],"follow_ups":1,"ran_in_subagent":true}` | `true` | `"3.36.4"` |

`just probe-test` re-proves every result on every run.

## Limits

- One subagent in one chat was measured, of Cursor's own `general-purpose` kind, started in the foreground. Subagents a project defines, background subagents, and cloud agents were not.
- What the Agents Window would do with a follow-up is unmeasured, because the event did not fire there.
- A second `subagentStop` hook, from outside the project, also ran and answered `{}`. Cursor merges the answers of one event field by field, by the app's code, so an answer without `followup_message` does not remove another hook's.
- The second chat began about 12 seconds after the first one ended, not 30. The app's log shows no later activity in the first chat, so no follow-up came late.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads.
