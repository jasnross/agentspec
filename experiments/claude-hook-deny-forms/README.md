# claude-hook-deny-forms

**Question:** On each hook event, what do a hook's two deny forms, `permissionDecision: deny` and `decision: block`, do on Claude Code?

**Driver:** `unattended`. No login and no model quota: Claude Code runs against the harness's stand-in Messages API, in a home of its own.

**Depth:** `null`. The finding is about what Claude Code does with a hook's output, which sits off the config-rendering chain.

## Why it matters

A hook script prints one deny, and agentspec's shim turns it into the form each event acts on. `ClaudeAdapter::answer_route` states that form for every event, and `docs/hooks-canonical.md` tells authors what a deny does there. A form Claude Code ignores leaves the action unblocked with no message to anyone, and a field it rejects makes it report the hook as failed.

## The arms

Every arm registers `lib/stubs/claude_answer_hook.py` on all ten events. The hook prints the arm's answer the first time the arm's event fires. Each event has two arms, named by agentspec's name for the event:

| Arm | Hook output |
| --- | --- |
| `<event>-permission` | `hookSpecificOutput` with `hookEventName`, `permissionDecision: "deny"`, `permissionDecisionReason` and `additionalContext` |
| `<event>-block` | `decision: "block"` and `reason`, with `additionalContext` under `hookSpecificOutput`, which `pre_compact` and `session_end` leave out |

`pre_compact-block-with-context` prints the `block` form with `hookSpecificOutput` on `PreCompact`.

The stand-in scripts the call an event needs: `Bash` with `echo PROBE-OUTPUT` or `exit 3` for the tool events, and `Agent` for the subagent events. A `pre_compact` arm runs one turn and then `/compact` in the resumed session, and only the second run is measured.

## The oracle

The assertion returns four values per arm:

- `context` and `reason`: whether `PROBE-CONTEXT` or `PROBE-REASON` is a whole line of some request's text. In the hook's raw output passed along as text, a marker is never a line of its own, so only an answer Claude Code unpacked counts.
- `failed`: whether Claude Code's debug log says the event's hook failed to run. For `PreCompact` and `SessionEnd` hooks no stream event says so.
- `blocked`: on `PreToolUse`, that no tool result holds the command's output; on `SubagentStart`, that no request came from a subagent; on every other event, that the run sent no request.

An arm whose own event never fired is refused, so `blocked` cannot come from a hook that did not run.

## Findings

On 2.1.356:

- `permissionDecision: deny` blocks only on `PreToolUse`. On every other event Claude Code ignores it, and still delivers the context beside it wherever it accepts context.
- `decision: block` blocks a prompt, a compaction, and a tool call. On `PostToolUse`, `PostToolUseFailure`, `Stop` and `SubagentStop` its reason reaches the model.
- Neither form stops a subagent or a session from starting, and on `SubagentStart`, `SessionStart` and `SessionEnd` no reason reaches the model.
- `hookSpecificOutput` on `PreCompact` or `SessionEnd` makes Claude Code report the hook as failed. On `PreCompact`, a `decision: block` beside it is then lost.

`blocked` can never be true on `PostToolUse`, `PostToolUseFailure`, `Stop`, `SubagentStop` or `SessionEnd`: by the time one of them fires, the run has already sent a request. Its `false` measures nothing there, and `reason`, `context` and `failed` carry the finding.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run, and yields `expected`. `samples/refuting.json` is an edited copy in which the `stop-permission` arm's request holds `PROBE-REASON`, as it would if Claude Code acted on `permissionDecision` on `Stop`, and yields `reason: true` for that arm.

## Limits

The stand-in replies from a script, so this package shows what Claude Code does with hook output, not what a model does with it. `claude-hook-answers-live-api` checks five of these cases against the real API.

This package shows whether a reason reaches a request, not where a user sees one.
