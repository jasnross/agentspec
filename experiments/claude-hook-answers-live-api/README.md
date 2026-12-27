# claude-hook-answers-live-api

**Question:** Against the real API, does Claude Code treat hook answers as it does against the probe harness's stand-in?

**Driver:** `billed`. A command answers the question with no human step, but every arm spends a billed model call, so `just probe-run` withholds this package unless `--billed` is passed.

**Depth:** `null`. The finding is about what Claude Code does with a hook's output, which sits off the config-rendering chain.

## Why it matters

The measurements behind `ClaudeAdapter::answer_route` and the table in `docs/hooks-canonical.md` run Claude Code against a stand-in Messages API that replies from a script. They hold for users only if Claude Code handles a hook's answer the same way when the real API replies. This package runs five of the same cases against the real API.

## The arms

Each arm runs `claude -p` with one hook, which prints the same answer as the arm of the same name in `claude-hook-deny-forms`:

| Arm | What Claude Code does with the deny, against the stand-in |
| --- | --- |
| `user_prompt_submit-permission` | ignores it |
| `stop-permission` | ignores it |
| `post_tool_use-permission` | ignores it |
| `stop-block` | delivers its reason to the model |
| `post_tool_use-block` | delivers its reason to the model |

Every arm passes `--strict-mcp-config --effort low`. The `post_tool_use` arms also allow `Bash` and ask for `echo PROBE-OUTPUT`. A stop hook stays silent when `stop_hook_active` is true, so it answers once. The marker travels in the prompt, so `marker_field` is `MarkerField.MESSAGES`.

Each answer is a file under `fixtures/assertion/answers/`. The arrange step copies it beside the arm's project, where the hook reads it and the model does not look.

`lib/tests/test_repo_claude_hook_agreement.py` fails when an arm's answer, or its expected `context` or `reason`, differs from the stand-in's.

## The oracle

`context` and `reason` say whether `PROBE-CONTEXT` or `PROBE-REASON` is a whole line of some request's text. In the hook's raw output passed along as text, a marker is never a line of its own, so only an answer Claude Code unpacked counts. In the three ignored cases, `context: true` shows that Claude Code read the answer, so `reason: false` means that it ignored the deny.

## The gates

A gate failure keeps the workspace and exits 1 without recording.

- **HookRan.** Every arm's hook appended its input to `<arm>/hooks.jsonl`. Without it, a hook that never ran would read as an answer Claude Code ignored.
- **Model.** Every request declaring an effort ran on the pinned model.
- **ToolAnswered.** The model in each `post_tool_use` arm called Bash, and the call was answered.

## Isolation

The arms run on the operator's login, in the operator's real home.

- The arrange step makes each project a git repository, because Claude Code looks for project skills in every directory from the project up to the home or a repository's root. The repository has a git user of its own, since Claude Code tells the model the repository's user.
- `--strict-mcp-config` keeps out `mcp__claude-code-remote__list_events`, a tool Claude Code 2.1.356 offered a signed-in run that arranged no MCP server. The family's isolation gate refuses a run offered it.

A signed-in run still sends the account's email address and the operator's home path, so a kept workspace holds both. The committed samples hold neither.

## Findings

On 2.1.356, `context` and `reason` match the stand-in's in all five arms: Claude Code delivers the added context in every arm, and the reason only in `stop-block` and `post_tool_use-block`.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run on 2026-12-27, and yields `expected`. `samples/refuting.json` is an edited copy in which the `stop-permission` arm's request holds `PROBE-REASON`, and yields `reason: true` for that arm.

## Limits

Five cases stand for the rest. A difference that shows only on an event no arm covers, such as a compaction, would not be seen here. Nor would one in `blocked` or `failed`, which `claude-hook-deny-forms` also returns and this package does not.

If Claude Code blocked the prompt in `user_prompt_submit-permission`, the arm would send no request, and the family would refuse the run rather than record it as refuted. A refusal saying that this arm captured no request files is therefore a difference from the stand-in, not a fault in the apparatus.
