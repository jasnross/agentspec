# Cursor — whose `followup_message` arrives when two `stop` hooks answer?

**Question.** When two `stop` hooks answer at once on Cursor, whose `followup_message` arrives?

**Why it matters.** agentspec emits one `hooks.json` entry per hook, so a library with two `stop` hooks can answer one stop twice. If only one message arrives, `docs/hooks-canonical.md` has to tell authors to combine such hooks into one.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-stop-several-hooks
```

1. Open the folder in the Agents Window only, and approve each hook the app asks about
2. Ask for a command, and wait until the agent has been idle for 30 seconds
3. In a second chat, ask for a last command, which ends the run

Two entries on `stop` reach the same hook under the cases `first` and `second`, in that order. Each answers the first completed stop with a command naming its own case. The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

**`preToolUse` registers the same two commands, and the probe measures nothing without them.** In the Agents Window, Cursor 3.36.4 runs a command from a project's `hooks.json` only once the user has approved that exact command, and it can ask only while the agent is working. A `stop` hook runs after that. With the commands on `preToolUse` too, the operator was asked to approve hooks twice. In a run whose two commands appeared on `stop` alone, neither ran, and the only sign was a line in the app's log: `workspace hook approval question failed, skipping the command: Agent host question has no active turn`.

## The assertion, part by part

- **`answered`** — the cases that answered a stop in the first chat.
- **`ran`** — the cases whose command the agent then ran there.

`wait_for` holds only once both cases have answered a stop in the first chat, so a run whose hooks were skipped is refused rather than recorded.

## Findings

Both hooks answered, and only the second one's message arrived. The second chat ended the same way. Its two hooks wrote their lines in the opposite order, so the message that arrives follows the order of the entries in `hooks.json` and not which hook finishes last. Cursor's hooks reference agrees: it says that for a field such as `followup_message`, the last response wins.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-second-chat.json` is that capture cut before the second chat, which makes it `wait_for`'s false side; its assertion already holds, because the first chat was complete. `refuting.json` is an edited copy in which the first chat ran the first hook's command, as it would if that message arrived. `edited-first-chat-skipped.json` is an edited copy whose first chat has no stops, as when only the second chat's hooks were approved, and `wait_for` refuses it.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-second-chat.json` | `prefix` | `{"answered":["first","second"],"ran":["second"]}` | `false` | `"headless"` |
| `confirming.json` | `capture` | `{"answered":["first","second"],"ran":["second"]}` | `true` | `"headless"` |
| `edited-first-chat-skipped.json` | `edited` | `{"answered":[],"ran":[]}` | `false` | `"headless"` |
| `refuting.json` | `edited` | `{"answered":["first","second"],"ran":["first"]}` | `true` | `"headless"` |

`just probe-test` re-proves every result on every run.

## Limits

- Two entries in one project file were measured. Hooks from different sources, such as a project's and a user's, were not. The reference gives an order for those: enterprise, team, project, user, then plugins.
- That the order of entries decides rests on two stops.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
