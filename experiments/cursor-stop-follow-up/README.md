# Cursor — does a `stop` hook's `followup_message` start another turn?

**Question.** On Cursor's `stop`, does `followup_message` start another turn after a completed run, and what `status` and `loop_count` does each stop report?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. agentspec writes a deny on `stop` as a follow-up, limits it by `loop_count`, withholds it after a run the user stopped, and derives `stop_hook_active` from the same counter.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-stop-follow-up
```

1. Ask for a command, and wait while the hook asks for two follow-ups
2. In the same chat, ask for another command, and wait the same way
3. In the same chat, ask for `sleep 120`, press Stop while it runs, and wait
4. In a second chat, ask for a last command, which ends the run

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## The assertion, part by part

- **`first`** and **`second`** — for each of the first two messages, the `loop_count` of every completed stop after it, and how many times the follow-up's own command ran. Each is `null` when that message's command never ran in the first chat, since a skipped step measures nothing.
- **`stopped`** — the distinct `status` values of the stops after `sleep 120`, and how many commands ran after the first of them. `commands_after` is `null` when no stop followed.

## Findings

- A completed run with a `followup_message` goes on: the agent ran the command the message asked for, every time it was sent.
- `loop_count` is 0 on the first stop and rises by one with each follow-up. It returns to 0 after the user's next message, although Cursor's reference describes it as a count for the conversation.
- A run stopped by hand reports `aborted` with `loop_count` 0, and the agent ran nothing more.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-second-chat.json` is that capture cut before the second chat's command, which makes it `wait_for`'s false side; its assertion already holds, because the first chat was complete. `refuting.json` is an edited copy in which the first stop after the second message reports `loop_count` 3, as it would if Cursor counted over the whole conversation.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-second-chat.json` | `prefix` | `{"first":{"loop_counts":[0,1,2],"follow_ups":2},"second":{"loop_counts":[0,1,2],"follow_ups":2},"stopped":{"statuses":["aborted"],"commands_after":0}}` | `false` | `"headless"` |
| `confirming.json` | `capture` | `{"first":{"loop_counts":[0,1,2],"follow_ups":2},"second":{"loop_counts":[0,1,2],"follow_ups":2},"stopped":{"statuses":["aborted"],"commands_after":0}}` | `true` | `"headless"` |
| `refuting.json` | `edited` | `{"first":{"loop_counts":[0,1,2],"follow_ups":2},"second":{"loop_counts":[3,1,2],"follow_ups":2},"stopped":{"statuses":["aborted"],"commands_after":0}}` | `true` | `"headless"` |

`just probe-test` re-proves every result on every run.

## Limits

- `commands_after: 0` shows that a stopped agent ran no more commands. The hook offers no follow-up after an abort, so it does not show what Cursor would do with one.
- The hook answers twice at most, so how many follow-ups Cursor would allow is not measured.
- In the Agents Window, Cursor asks for approval of a project's hook command while the agent works, and skips a command it could not ask about. This probe's `stop` hook runs because `preToolUse` registers the same command. `cursor-stop-several-hooks` describes the case where it does not.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
