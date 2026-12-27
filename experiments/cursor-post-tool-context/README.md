# Cursor — does added context after a tool reach the agent?

**Question.** Does `additional_context` from a `postToolUse` hook and a `postToolUseFailure` hook reach the agent on Cursor?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. agentspec writes both added context and a deny's reason as `additional_context` on these two events, because the tool has already run and nothing can be blocked.

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is computed from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured. No payload of this capture names the chat's model; the app's own log does.

## Running it

```sh
experiments/probe run cursor-post-tool-context
```

One message asks for four steps: a command that works, a read of a file that does not exist, a command that fails, and a command naming every code word a hook gave. Each event's hook gives its own code word.

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## The assertion, part by part

- **`failure_fired`** — a `postToolUseFailure` hook answered. Without it, a missing second code word would say nothing about delivery.
- **`heard`** — for each event, whether the agent's last command names that event's code word. It is `null` when no hook gave the word, or when the command names neither a code word nor `none`.

## Findings

Both code words reached the agent. The two failing steps each fired `postToolUseFailure`, one from the read tool and one from the shell, and the agent named that word twice. It ran no other tool, so it did not read the hook script.

## The assertion discriminates

`confirming.json` is a capture of the procedure. `before-report.json` is that capture cut before the last command, which makes it `wait_for`'s false side. `refuting.json` is an edited copy whose last command names `none`, as it would if the context never reached the agent.

| Sample | Origin | `assertion` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-report.json` | `prefix` | `{"failure_fired":true,"heard":{"post_tool_use":null,"post_tool_use_failure":null}}` | `false` | `"headless"` |
| `confirming.json` | `capture` | `{"failure_fired":true,"heard":{"post_tool_use":true,"post_tool_use_failure":true}}` | `true` | `"headless"` |
| `refuting.json` | `edited` | `{"failure_fired":true,"heard":{"post_tool_use":false,"post_tool_use_failure":false}}` | `true` | `"headless"` |

`just probe-test` re-proves every result on every run.

## Limits

- The agent's own command is the evidence for what it saw. An agent that was given the code word and did not name it would read as one that never got it.
- Only a failed read and a failed shell command were measured.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
