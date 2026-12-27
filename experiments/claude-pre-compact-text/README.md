# claude-pre-compact-text

**Question:** What does Claude Code's compaction request hold when a `PreCompact` hook prints plain text?

**Driver:** `unattended`. No login and no model quota: Claude Code runs against the harness's stand-in Messages API, in a home of its own.

**Depth:** `null`. The finding is about what Claude Code does with a hook's output, which sits off the config-rendering chain.

## Why it matters

`PreCompact` rejects `additionalContext`, as `claude-hook-added-context` measures, so plain text is the form left for a hook to add to a compaction. `ClaudeAdapter::answer_route` states that added context goes there as text, and `docs/hooks-canonical.md` tells authors what becomes of it. The shim has to know which text Claude Code would take for JSON.

## The arms

Each arm runs one turn and then `/compact` in the resumed session, with a `PreCompact` hook that prints one text:

| Arm | Hook output |
| --- | --- |
| `plain` | `PROBE-CONTEXT` |
| `empty-object` | `{}` |
| `braced` | `{ PROBE-CONTEXT }` |
| `braced-after-line` | `Context from a hook:`, then `{ PROBE-CONTEXT }` on the next line |
| `silent` | nothing |

## The oracle

The assertion reads the last request's last message, which asks for the summary. It returns the text between the line `Additional Instructions:` and the next blank line, or `null` when that line is absent. An arm whose `PreCompact` hook never fired is refused.

## Findings

On 2.1.356, the text reaches the request word for word, including `{}`, a valid JSON object with no field Claude Code knows. Text that starts and ends with a brace and is not valid JSON is dropped. The same text is kept when another line comes before it.

In the `braced` arm, Claude Code's debug log also says that the hook failed to run, which `samples/confirming.json` holds under `failed`. The assertion does not check it, so a version that dropped the text without reporting a failure would still confirm.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run, and yields `expected`. `samples/refuting.json` is an edited copy with the `PROBE-CONTEXT` line removed from the `plain` arm's request, and yields an empty string for that arm.

## Limits

The stand-in replies from a script, so this package shows what Claude Code does with hook output, not what a model does with it. `claude-hook-answers-live-api` checks five cases of `claude-hook-deny-forms` against the real API, and none of them is a compaction.

The assertion stops at a blank line, so it could not show text that holds one, and no arm prints any. Only a manual `/compact` is measured, not an automatic compaction.
