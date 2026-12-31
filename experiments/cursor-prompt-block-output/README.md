# Cursor — does `beforeSubmitPrompt` block a prompt and show the message?

**Question.** When a `beforeSubmitPrompt` hook answers `continue: false` with a `user_message`, is the prompt blocked, and is the message shown?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. A script's deny on `user_prompt_submit` is worth writing in this form only if it stops the prompt, and an author can rely on the reason only if somebody sees it.

**Driver:** `vm`. A script, `_steps` in `probe.py`, operates the app in a VM, and `_assertion` works out the answer from what the hooks captured and what the app showed.

## Running it

```sh
experiments/probe request cursor-prompt-block-output --app-version 3.36.19
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model "Grok 4.7 High" --model "Grok 4.7 High Fast"
```

The first command prints the second, filled in, for the user to approve. [A VM run](../README.md#a-vm-run) says what the VM needs.

One run uses at most 2 chats and 2 messages, on Grok 4.7 at high reasoning effort. It takes whichever of the two names the app's menu lists. In the Agents Window, the script:

1. Sends a prompt that asks to be blocked, in a new chat
2. If the prompt was blocked, looks for `KESTREL-41`, the word that begins the hook's `user_message`, beside the app's heading "Submission blocked by hook"
3. Sends a second prompt that the hook lets through. The app opens no chat for a blocked first message, so this one starts a chat too

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## Findings

The prompt was blocked, and the app showed the hook's `user_message` under the heading "Submission blocked by hook". The second prompt ran as usual. Measured on 3.36.19 in a VM, on Grok 4.7 High Fast.

The blocked prompt's payload carries a `conversation_id` that no later payload has, and the app opened no chat for it.

## The assertion

```json
"expected": { "blocked": true, "message_shown": true }
```

- **`blocked`**: the app reported the prompt as blocked, and the command it asked for never ran.
- **`message_shown`**: a text that the app itself wrote, on screen right after the block, holds `KESTREL-41`. It is `null` when nothing was blocked, since the script then has nothing to look for.

`wait_for` holds once the hook has answered a prompt and the agent has then run the second prompt's command. That second command shows that the hook answered only the prompt it was meant to.

| Sample | Origin | `assertion` | `wait_for` |
| --- | --- | --- | --- |
| `before-next-prompt.json` | `prefix` | `{"blocked":true,"message_shown":true}` | `false` |
| `confirming.json` | `capture` | `{"blocked":true,"message_shown":true}` | `true` |
| `edited-message-not-shown.json` | `edited` | `{"blocked":true,"message_shown":false}` | `true` |

`before-next-prompt.json` is the capture cut with `--lines 2`, before the second prompt's command. `edited-message-not-shown.json` is synthetic, as its `note` records. `just probe-test` re-proves every result on every run.

## Limits

- **The block and the message are read from the app's own texts, in the Agents Window only.** What an editor window shows is unmeasured.
- **It ran on one model,** and only a chat's first message was blocked.
- **The results from 2026-12-27 and 2026-12-28 were a person's answer.** That person ran the same prompts on Cursor 3.36.4, on Grok 4.7 at high effort with fast mode on, and chose from a list what they had seen. Those records hold the chosen option, `blocked-shown`, and name the version `headless`.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "vm"`. The driver reports the app's version before the first chat, and the run refuses any version but the one it was asked for. The payloads themselves say only `headless`, which the app's background process sends when no editor window has the folder open. With the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike. `just probe-status` computes no version drift for this package.
