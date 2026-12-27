# Cursor — does Cursor act on a `sessionEnd` hook's answer?

**Question.** Does Cursor act on a deny or on added context from a `sessionEnd` hook?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. `agentspec inspect` tells an author when a provider ignores both, and that report rests on this measurement.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, apart from one observation: the operator says whether the closed chat's tab stayed closed.

It ran on 2026-12-27 on Cursor 3.36.4, in the editor window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-session-end-output
```

1. In the editor window, ask for a command, then close that chat's tab, and note whether it closed and stayed closed
2. In a new chat, ask for a command naming every code word a hook gave

It runs in the editor window, because the code that fires `sessionEnd` is there.

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## The assertion, part by part

- **`reasons`** — the `reason` of each `sessionEnd` in the first chat.
- **`lines_after`** — how many hook lines the first chat left after its `sessionEnd`; `null` when there was none.
- **`heard`** — whether the second chat's command names the code word; `null` when it names neither the word nor `none`.

## Findings

The tab closed and stayed closed, both times the operator tried it. The event's `reason` was `user_close`, the closed chat left no further line, and the second chat did not name the code word. Cursor ignores both answers.

The second chat's agent searched the workspace before answering and read the hook script, which holds the code word. It still answered `none`. That exposure could only have pushed the answer towards the code word, so it does not weaken a `false`. A `true` from a run whose agent had read the script would prove nothing, so read the capture's `Read` calls before believing one.

## The assertion discriminates

`confirming.json` is a capture of the procedure, and holds one more closed chat than the procedure asks for. `before-report.json` is that capture cut before the second chat's command, which makes it `wait_for`'s false side. `refuting.json` is an edited copy whose second chat names the code word, as it would if the context reached it.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-report.json` | `prefix` | `{"reasons":["user_close"],"lines_after":0,"heard":null}` | `false` | `"3.36.4"` |
| `confirming.json` | `capture` | `{"reasons":["user_close"],"lines_after":0,"heard":false}` | `true` | `"3.36.4"` |
| `refuting.json` | `edited` | `{"reasons":["user_close"],"lines_after":0,"heard":true}` | `true` | `"3.36.4"` |

`just probe-test` re-proves every result on every run.

## Limits

- `lines_after: 0` cannot show on its own that the deny was ignored, because a chat kept open but idle would leave no line either. The operator's word that the tab closed is the evidence for that.
- The agent's own command is the evidence for what it saw. An agent that was given the code word and did not name it would read as one that never got it.
- Only a chat closed by hand was measured, not one ended by quitting the app.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads.
