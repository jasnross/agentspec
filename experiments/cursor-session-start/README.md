# Cursor — does `sessionStart` fire again on resume?

**Question.** Does Cursor's `sessionStart` hook fire again when a conversation is resumed?

**Why it matters.** It drives shipped adapter behavior — see `CursorAdapter::session_start_fires_on_resume` in `src/adapters/cursor.rs` and `compile_specs`'s parity gate in `src/compile.rs`. Cursor's answer differs from Claude's, which is why the two providers need separate handling and why this is a separate package from `claude-session-start`.

**Driver:** `vm`. A script, `_steps` in `probe.py`, operates the app in a VM. The answer is counted from the capture by `_assertion`, so no person interprets it.

## Running it

```sh
experiments/probe request cursor-session-start --app-version 3.36.19
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model "Grok 4.7 High" --model "Grok 4.7 High Fast"
```

The first command prints the second, filled in, for the user to approve. [A VM run](../README.md#a-vm-run) says what the VM needs.

One run uses at most 1 chat and 2 messages, on Grok 4.7 at high reasoning effort. It takes whichever of the two names the app's menu lists. In the Agents Window, the script:

1. Sends a prompt in a new chat, which asks for the command `echo probe-before-resume`
2. Quits the app, opens it again, and opens that same chat
3. Sends a second prompt there, which asks for `echo probe-after-resume`

## The assertion has three parts, and all three must hold

```json
"expected": { "resumed": true, "fired": true, "after_resume": 0 }
```

- **`resumed`** — at least two `beforeSubmitPrompt` payloads, all carrying one `conversation_id`. This is the check that the second prompt went to the resumed chat rather than to a new one.
- **`fired`** — `sessionStart` fired at least once _for that conversation_. The positive signal: the event demonstrably works here.
- **`after_resume`** — `sessionStart` fired zero times for that conversation after the first prompt's command. The finding itself.

"That conversation" is the prompts' conversation, or the lexically first of them when the prompts disagree, which is the case `resumed` already reports as `false`. With no prompt there is no conversation to count for, so `fired` is `false` and `after_resume` is `0`.

**Why the count starts at the first command, not at the first prompt.** The app starts the `sessionStart` hook and the first prompt's hook at the same time, so either can write its line first. In this package's run the `sessionStart` line came first. In an earlier run in a VM, on the same version, one chat's prompt line came first, and a count from the prompt would have taken the chat's own `sessionStart` for one of the resume. The agent's command comes after both. The wrong version `counted-from-the-first-prompt` holds the samples to this.

Every part was added because a run without it produced a misleading verdict.

**Why `fired` exists.** A first run recorded `confirmed` from a capture containing _zero_ `sessionStart` payloads. The absence was satisfied, but the capture could not distinguish "resume does not fire it" from "the event never fires, or is misregistered" — a typo in the `hooks.json` event name yields a byte-identical capture, since `beforeSubmitPrompt` still fires and still proves the file loaded. That is the trap the contract opens with: assert on a positive signal, never on absence of an error.

**Why `resumed` exists.** A second run recorded `refuted` — and `refuted` is the harness's _strong_ signal, meaning shipped behavior changed. It had not. The capture showed the two prompts in different conversations (`064d52e7` and `095153f3`): two fresh conversations had been created and the second prompt went into a new one. Cursor behaved exactly as documented; the probe simply never observed a resume. The evidence was in the capture all along — `conversation_id` is on every payload — so the probe now reads it instead of trusting the procedure.

**Why both `fired` and `after_resume` are scoped to that conversation.** Cursor may open a conversation of its own on relaunch, firing a legitimate `sessionStart` for a different id. Counting unscoped would read that as the resume firing and record a false `refuted`.

**`wait_for` blocks recording until the procedure is complete.** The definition's `wait_for`, `_wait_for` in `probe.py`, is true once at least two prompts all share one `conversation_id`, a `sessionStart` has been seen for it, and both prompts' commands ran.

**`_judge` then refuses three captures whose count could be wrong:**

- **One with an `unparsed` line.** The hook could not read a payload, and it may be a `sessionStart` of the resume.
- **One in which the first command ran only after the second prompt.** The count would start too late to see a `sessionStart` of the resume.
- **One in which the chat's own `sessionStart` had not run before the first command.** It would count as one of the resume.

Such a run gives no result, and its workspace is kept. That is the right failure, because a false answer about `CursorAdapter::session_start_fires_on_resume` costs a real investigation.

## Prior context, not a current result

A hand-run experiment gave this answer before this package existed. The manifest's `expected` value holds it as the hypothesis this probe tests, not as a claim that it still holds.

The finding is shipped and load-bearing. It is stated under [`docs/hooks-canonical.md` § Session-start asymmetry](../../docs/hooks-canonical.md#session-start-asymmetry) — "Cursor's `sessionStart` fires only on initial conversation creation, not on conversation resume" — and encoded as `Adapter::session_start_fires_on_resume` returning `false` for Cursor (`src/adapters/cursor.rs`), which `compile_specs`'s parity gate in `src/compile.rs` reads to warn when a canonical `session_start` hook targets both providers.

## The assertion discriminates

| Capture | `after_resume` |
| --- | --- |
| `sessionStart`, prompt, command, prompt, command — the finding holds | `0` |
| prompt, `sessionStart`, command, prompt, command — the first two hooks in the other order | `0` |
| `sessionStart`, prompt, command, `sessionStart`, prompt, command — the resume **did** fire | `1` |

Distinct values for distinct inputs, and the other hook order counts the same as the usual one.

The counting form matters for a second reason: a probe asserting "no second firing" against a provider that _did_ fire sees `1`, an observable value, rather than a silence indistinguishable from a broken hook. That is what keeps this from being an assertion on absence of error.

The package has no discriminator variant. `wait_for` releases only once `resumed` and `fired` already hold, and `after_resume` counts `sessionStart` events that Cursor does not emit on resume, so no fixture can make Cursor produce a capture the assertion refutes. The refuting side therefore rests on a synthetic capture, the committed edited sample below.

`confirming.json` is the run. `before-resume.json` is that capture cut with `--lines 3`, after the first prompt's command, which makes it `wait_for`'s false side. The two edited samples are synthetic, as their `note`s record. `edited-session-start-after-resume.json` repeats the `sessionStart` line after the first command, and is the package's only refuting sample. `edited-other-hook-order.json` swaps the first two lines, and is the one on which `counted-from-the-first-prompt` fails.

| Sample | Origin | `assertion` | `wait_for` |
| --- | --- | --- | --- |
| `before-resume.json` | `prefix` | `{"resumed":false,"fired":true,"after_resume":0}` | `false` |
| `confirming.json` | `capture` | `{"resumed":true,"fired":true,"after_resume":0}` | `true` |
| `edited-other-hook-order.json` | `edited` | `{"resumed":true,"fired":true,"after_resume":0}` | `true` |
| `edited-session-start-after-resume.json` | `edited` | `{"resumed":true,"fired":true,"after_resume":1}` | `true` |

The confirming sample equals `expected`, and the refuting one differs from it in `after_resume` alone. `just probe-test` re-proves every result on every run.

## The assumption that used to be here

This package once documented an assumption — that it trusted the operator to have resumed, since the evidence was "the operator's word rather than a field in the payload." That was wrong on the facts: `conversation_id` is a field in the payload, and the `resumed` term now checks it.

The script itself quits the app between the two prompts and opens the chat again, and the run fails when either can't be done. So the restart no longer rests on anyone's word either.

## Limits

The run measured the Agents Window, on one model. A chat resumed in an editor window is unmeasured on this version.

## Depth

`depth: null` — a finding about hook firing semantics, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "vm"`. The driver reports the app's version before the first chat, and the run refuses any version but the one it was asked for. The payloads say only `headless`, because the app's background process runs the hooks when no editor window has the folder open. `just probe-status` computes no version drift for this package.
