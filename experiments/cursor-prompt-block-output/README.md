# Cursor — does `beforeSubmitPrompt` block a prompt and show the message?

**Question.** When a `beforeSubmitPrompt` hook answers `continue: false` with a `user_message`, is the prompt blocked, and is the message shown?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. A script's deny on `user_prompt_submit` is worth writing in this form only if it stops the prompt, and an author can rely on the reason only if somebody sees it.

**Driver:** `manual`. A person must drive Cursor for the probe to run, and only a person can see what the app shows, so the manifest declares an option set and `probe.py` defines no `_assertion`.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-prompt-block-output
```

1. Send a prompt that asks to be blocked, and note whether the agent answers it and whether the app shows a message holding `KESTREL-41`
2. In the same chat, send a second prompt that the hook lets through

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## Findings

`blocked-shown`. The agent did not answer the first prompt, and the app showed a box reading "Submission blocked by hook" with the hook's `user_message` under it. The second prompt ran as usual.

Each blocked prompt carries a `conversation_id` that no later payload has, and the operator found no chat for it in the app.

## The option set discriminates

The options are mutually exclusive: the prompt was answered or it was not, and if not, the message showed or it did not. `couldnt-tell` records `inconclusive`. A person answers, so no sample carries an assertion result, and the samples prove `wait_for` and the capture version only. `wait_for` holds once the hook has blocked a prompt and the agent has then run the second prompt's command. `confirming.json` departs from the procedure in two ways: it holds two blocked prompts, and it ends with an unrelated chat of two messages that the hook let through.

| Sample                    | Origin    | `wait_for` | `capture_version` |
| ------------------------- | --------- | ---------- | ----------------- |
| `before-next-prompt.json` | `prefix`  | `false`    | `"headless"`      |
| `confirming.json`         | `capture` | `true`     | `"headless"`      |

`just probe-test` re-proves every result on every run.

## Limits

The capture proves that the hook answered and that a later prompt ran. That the first prompt was blocked, and what the app showed, is the operator's word.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
