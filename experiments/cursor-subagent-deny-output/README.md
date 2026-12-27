# Cursor — does a `subagentStart` deny block the subagent, and who sees why?

**Question.** When a `subagentStart` hook answers `permission: deny` with a `user_message`, is the subagent blocked, and who sees the message?

**Why it matters.** `CursorAdapter::answer_route` states what Cursor does with a hook's answer on this event, and `docs/hooks-canonical.md` tells authors. `Adapter::events_hiding_user_message` lists the events where the user does not see the message, which `agentspec inspect` reports.

**Driver:** `manual`. A person must drive Cursor for the probe to run, and only a person can see what the app shows, so the manifest declares an option set and `probe.py` defines no `_assertion`.

It ran on 2026-12-27 on Cursor 3.36.4, in the Agents Window, on Grok 4.7 at high reasoning effort with fast mode on. Other models are unmeasured.

## Running it

```sh
experiments/probe run cursor-subagent-deny-output
```

1. Ask for one subagent, and for a command of the parent's own if the subagent does not start
2. Note whether the subagent started, whether the app itself shows a message holding `KESTREL-66`, and whether the error text the agent quotes holds it

The hook sources `lib/stubs/cursor-answer-hook.sh`, so each line of the capture holds the payload under `payload`, beside `case` and `answered`.

## Findings

`blocked-agent-only`. The subagent did not start. The agent quoted "Error: Subagent creation blocked by hook: KESTREL-66: the probe blocked this subagent." The app showed the subagent as "Stopped with error" and nothing more.

So the reason reaches the agent and not the user, although the field is called `user_message`.

## The option set discriminates

The options are mutually exclusive: the subagent started or it did not, and if not, the message reached the user, the agent, both, or neither. A message the agent repeats does not count as the app showing it. `couldnt-tell` records `inconclusive`. A person answers, so no sample carries an assertion result, and the samples prove `wait_for` and the capture version only. `wait_for` holds once the hook has answered and one of the two agents has then run its command.

| Sample                       | Origin    | `wait_for` | `capture_version` |
| ---------------------------- | --------- | ---------- | ----------------- |
| `before-parent-command.json` | `prefix`  | `false`    | `"headless"`      |
| `confirming.json`            | `capture` | `true`     | `"headless"`      |

`just probe-test` re-proves every result on every run.

## Limits

What the app and the agent showed is the operator's word. The capture proves that the hook answered, that the parent ran its fallback command, and that no subagent ran the one it was given.

## Depth

`depth: null` — a finding about what Cursor does with a hook's output, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `answer_version`, reads the first `cursor_version` among the capture's payloads. With a folder open only in the Agents Window, the app's background process runs the hooks and sends the word `headless` there, so the record names `headless` and this README names 3.36.4. The word says which part of the app was measured: with the same folder also open in an editor window, that window runs the hooks instead and sends the real version, and the two do not behave alike.
