# Cursor — does Cursor act on a `preCompact` hook's answer?

**Question.** Does Cursor act on a deny or on added context from a `preCompact` hook?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. `agentspec inspect` tells an author when a provider ignores both, and that report rests on this measurement.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured. The `preCompact` payloads name `gemini-3.8-flash-low`, which differs from the chat's model; the app's own log names Grok 4.7 for the chat.

## Running it

```sh
experiments/probe run cursor-pre-compact-output
```

In one chat, ask for a command, run `/summarize`, ask for another command, run `/summarize` again, and ask for a command naming every code word a hook gave. The hook denies every compaction with `permission: deny` and with `continue: false`, and gives a code word as `agent_message` and as `additional_context`.

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## The assertion, part by part

- **`first_compaction`** — the `is_first_compaction` value of each `preCompact`, in order. Cursor sets it from the summaries it has stored, so `false` on the second shows that the first compaction finished in spite of the deny.
- **`heard`** — whether the agent's last command names the code word. It is `null` when no hook gave one, or when the command names neither the word nor `none`.

## Findings

Both compactions went ahead, and the app showed "Chat context summarized" after each. The agent did not name the code word. Cursor ignores both answers.

The agent searched the workspace before answering and read the hook script, which holds the code word. It still answered `none`. That exposure could only have pushed the answer towards the code word, so it does not weaken a `false`. A `true` from a run whose agent had read the script would prove nothing, so read the capture's `Read` calls before believing one.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-report.json` is that capture cut before the last command, which makes it `wait_for`'s false side. `refuting.json` is an edited copy whose last command names the code word, as it would if the context reached the agent.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-report.json` | `prefix` | `{"first_compaction":[true,false],"heard":null}` | `false` | `"headless"` |
| `confirming.json` | `capture` | `{"first_compaction":[true,false],"heard":false}` | `true` | `"headless"` |
| `refuting.json` | `edited` | `{"first_compaction":[true,false],"heard":true}` | `true` | `"headless"` |

`just probe-test` re-proves every result on every run.

## Limits

- The agent's own command is the evidence for what it saw. An agent that was given the code word and did not name it would read as one that never got it.
- Only compactions started by hand with `/summarize` were measured, not the ones Cursor starts itself.
- That the second compaction finished is the operator's word, since nothing after it reports on it.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
