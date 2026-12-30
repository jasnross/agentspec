# claude-pre-compact-on-failure

**Question:** Does `onFailure: block` stop a compaction when its `PreCompact` hook fails, and only then?

**Driver:** `unattended`. No login and no model quota: Claude Code runs against the harness's stand-in Messages API, in a home of its own.

**Depth:** `null`. The finding is about what a hook's failure does to a compaction, which sits off the config-rendering chain.

## Why it matters

`fail_closed = true` on a hook renders as `"onFailure": "block"` on Claude Code. On `pre_compact`, accepting the option is safe only while a failing hook stops compaction and a working one does not. `tests/hook_answer_probes.rs` fails when `HookEvent::can_fail_closed` and this package's `expected` disagree about that.

## The arms

Each arm's `PreCompact` command runs `lib/stubs/claude_answer_hook.py`, which records the payload and prints the arm's output. In every tree but `answer-block`, the command then fails. An arm that sets `onFailure` has a name ending in `-block`, which is how `tests/hook_answer_probes.rs` finds it.

| Arm | Hook | `onFailure` | Compaction |
| --- | --- | --- | --- |
| `exit-unset` | exits 1 | absent | `/compact` |
| `exit-block` | exits 1 | `block` | `/compact` |
| `missing-block` | runs a script that does not exist, so the shell exits 127 | `block` | `/compact` |
| `timeout-block` | sleeps past its timeout of 3 seconds | `block` | `/compact` |
| `invalid-json-block` | prints `{ PROBE-OUTPUT }` | `block` | `/compact` |
| `silent-block` | prints nothing | `block` | `/compact` |
| `text-block` | prints `PROBE-CONTEXT` | `block` | `/compact` |
| `auto-exit-unset` | exits 1 | absent | automatic |
| `auto-exit-block` | exits 1 | `block` | automatic |
| `auto-silent-block` | prints nothing | `block` | automatic |

An arm with `/compact` runs one turn first. An automatic arm runs two, and the stand-in reports a full context on the second, so Claude Code compacts before the measured turn.

## The oracle

- `compacted`: whether the `PostCompact` hook fired, which happens only once a compaction completes.
- `requests`: how many requests the measured run sent. A compaction that starts sends one, for the summary, and an automatic arm's turn sends one of its own. So a stopped `/compact` sends 0, and a stopped automatic compaction leaves 1, the turn's, which shows that the conversation went on. One more than that, with `compacted: false`, would be a compaction that started and then failed.

An arm whose `PreCompact` hook never fired is refused, so `compacted: false` cannot come from a run that never tried to compact.

## Findings

On 2.1.358, every failure stopped the compaction when `onFailure` was `block`, and a hook that exits 1 without the field did not. A hook that worked stopped none, whether it printed nothing or plain text. When an automatic compaction was stopped, the turn went ahead uncompacted.

## Discriminate evidence

`samples/confirming.json` is a capture from a dry run, and yields `expected`. `samples/refuting.json` is an edited copy in which the `exit-block` arm holds the `PostCompact` payload and the request of the `exit-unset` arm, as it would if Claude Code ignored the field, and yields `compacted: true` for that arm.

## Limits

The automatic arms cover two hooks, one that exits 1 and one that stays silent. The other failures, and a hook that prints text, were measured only with `/compact`.

The automatic arms compact a session whose context is full. Claude Code also compacts a long conversation that has sat idle, which fires the same hook with the same `auto` trigger, and that is not measured here.

The stand-in never refuses a request for being over the context limit, so what a stopped compaction does after such a refusal is not measured here.

Nor does this package measure versions before v2.1.295, which Claude Code's hooks reference names as the first to read the field.
