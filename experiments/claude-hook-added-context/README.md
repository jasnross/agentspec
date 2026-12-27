# claude-hook-added-context

**Question:** On which hook events does `hookSpecificOutput.additionalContext` reach the model on Claude Code?

**Driver:** `unattended`. No login and no model quota: Claude Code runs against the harness's stand-in Messages API, in a home of its own.

**Depth:** `null`. The finding is about what Claude Code does with a hook's output, which sits off the config-rendering chain.

## Why it matters

`ClaudeAdapter::answer_route` states, for every event, whether agentspec's shim writes a script's added context as `additionalContext`, and `docs/hooks-canonical.md` tells authors where that context goes. On an event that rejects the field, writing it loses the context and makes Claude Code report a working hook as failed.

## The arms

One arm per event, named by agentspec's name for it. Every arm registers `lib/stubs/claude_answer_hook.py` on all ten events, and the hook prints only `hookSpecificOutput` with `hookEventName` and `additionalContext` the first time the arm's event fires. The stand-in scripts the call an event needs: `Bash` for the tool events, and `Agent` for the subagent events. The `pre_compact` arm runs one turn and then `/compact` in the resumed session, and only the second run is measured.

## The oracle

`context` says whether `PROBE-CONTEXT` is a whole line of some request's text. In the hook's raw output passed along as text, the marker is never a line of its own, so only context Claude Code unpacked counts. `failed` says whether Claude Code's debug log says the event's hook failed to run. An arm whose own event never fired is refused.

## Findings

On 2.1.356, the context reaches a request on every event except `PreCompact` and `SessionEnd`, where Claude Code rejects the output and reports the hook as failed. `claude-pre-compact-text` measures what `PreCompact` accepts instead.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run, and yields `expected`. `samples/refuting.json` is an edited copy with the `PROBE-CONTEXT` line removed from the `stop` arm's request, and yields `context: false` for that arm.

## Limits

The stand-in replies from a script, so this package shows what Claude Code does with hook output, not what a model does with it. `claude-hook-answers-live-api` checks five cases of `claude-hook-deny-forms`, each with added context beside its deny, against the real API.

The assertion counts the context in any request, so it does not say whether a subagent event's context reached the subagent or its parent.
