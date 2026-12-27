# Cursor — does `subagentStart` added context reach the subagent?

**Question.** Does `additional_context` from a `subagentStart` hook reach the subagent on Cursor?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. `agentspec inspect` tells an author when a provider ignores a hook's added context, and that report rests on this measurement.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-subagent-start-context
```

1. Ask for one subagent, whose prompt asks it to run a command naming every code word a hook gave it, and ask the parent to do the same afterwards
2. In a second chat, ask for a last command, which ends the run

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## The assertion, part by part

- **`fired`** — a `subagentStart` hook answered, so a code word was given.
- **`subagent_heard`** and **`parent_heard`** — whether each agent's command names the code word. Each is `null` when no hook gave one, or when the command names neither the word nor `none`. `subagent_heard` is also `null` when the subagent's prompt no longer held `WORDS`, since a parent that filled it in would have the subagent report the parent's answer, and when the report ran in the parent's conversation.

## Findings

The hook ran once, and neither agent named the code word. Cursor ignores `additional_context` on `subagentStart`.

Both agents searched the workspace before answering and read the hook script, which holds the code word. They still answered `none`. That exposure could only have pushed an answer towards the code word, so it does not weaken a `false`. A `true` from a run whose agents had read the script would prove nothing, so read the capture's `Read` calls before believing one.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-second-chat.json` is that capture cut before the second chat's command, which makes it `wait_for`'s false side; its assertion already holds, because both agents had reported. `refuting.json` is an edited copy in which the subagent's command names the code word, as it would if the context reached it.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-second-chat.json` | `prefix` | `{"fired":true,"parent_heard":false,"subagent_heard":false}` | `false` | `"headless"` |
| `confirming.json` | `capture` | `{"fired":true,"parent_heard":false,"subagent_heard":false}` | `true` | `"headless"` |
| `refuting.json` | `edited` | `{"fired":true,"parent_heard":false,"subagent_heard":true}` | `true` | `"headless"` |

`just probe-test` re-proves every result on every run.

## Limits

- The agent's own command is the evidence for what it saw. An agent that was given the code word and did not name it would read as one that never got it.
- The subagent was one of Cursor's own, not one the project defines.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
