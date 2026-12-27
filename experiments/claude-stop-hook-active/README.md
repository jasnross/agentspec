# claude-stop-hook-active

**Question:** Does Claude Code set `stop_hook_active` once a stop hook has kept the agent working?

**Driver:** `unattended`. No login and no model quota: Claude Code runs against the harness's stand-in Messages API, in a home of its own.

**Depth:** `null`. The finding is about what Claude Code passes a hook, which sits off the config-rendering chain.

## Why it matters

A stop hook that always denies can keep the agent working without end, and a script can avoid that only if its input says whether a stop hook has already kept the agent working. `ClaudeAdapter::answer_route` states that a deny on a stop event does keep it working, and `docs/hooks-canonical.md` tells authors how to tell a repeat from a first stop.

## The arms

`stop` and `subagent_stop` each register `lib/stubs/claude_answer_hook.py`, which prints `decision: "block"` the first time the arm's event fires and nothing after that. The stand-in scripts one `Agent` call in `subagent_stop`.

## The oracle

The hook records every payload it receives. The assertion returns each arm's `stop_hook_active` values on its own event, in order, with `null` for a payload that lacks the field.

## Findings

On 2.1.356 the field is `false` on the first stop and `true` on the one after the block, on both events.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run, and yields `expected`. `samples/refuting.json` is an edited copy with the `stop` arm's second value set to `false`, and yields `[false, false]` for that arm.

## Limits

The stand-in replies from a script, so this package shows what Claude Code does with hook output, not what a model does with it. `claude-hook-answers-live-api` checks five cases of `claude-hook-deny-forms` against the real API, a block on `Stop` among them.

Each arm measures one block followed by a stop with no tool call in between, so it does not show what the field holds once the agent has gone on to call tools.
