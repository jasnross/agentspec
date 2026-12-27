# Cursor — which tool names do hooks see?

**Question.** Under which tool names do the calls of each tool a canonical matcher names reach Cursor's `preToolUse` and `postToolUse` hooks, and does an exact matcher on each name fire?

**Why it matters.** agentspec compiles a hook's canonical `matcher`, such as `edit`, to the names Cursor gives hooks. A wrong name validates cleanly and then never fires. The names are encoded in `CursorAdapter::matcher_tool_names` in `src/adapters/cursor.rs`, and listed for authors in [`docs/hooks-canonical.md`](../../docs/hooks-canonical.md).

**Driver:** `manual`. A person must drive Cursor for the probe to run. The answer is counted from the capture by the assertion, `_assertion` in `probe.py`, so no person interprets it.

## Running it

```sh
experiments/probe run cursor-hook-tool-names
```

The run prints the steps and both prompts. Chat one, on a Grok model or Composer 2.5, takes 15 small steps, one tool each. Chat two, on a GPT model, starts one subagent. It exists because Cursor names the subagent tool by the model's prompt, so one model cannot show both names. Composer 1 and 1.5 are left out: the app's code gives them a third name, `mcp_task`, which this probe does not measure.

Two steps guard the capture:

- **Run both chats in the Editor window.** In the Agents Window Cursor does not give hooks its version; see [Version source](#version-source).
- **Turn off "Include Third-Party Plugins, Skills, and Other Configs".** It brings in hooks from Claude Code, and one that blocks a call would keep that call from ever reaching `postToolUse`.

Afterwards, check chat one's transcript for the `WebFetch`, `WebSearch` and `TodoWrite` calls. For the Editor window it is under `~/.cursor/projects/`, in the directory named for the workspace, at `agent-transcripts/<conversation id>/<conversation id>.jsonl`.

## How a call is identified

Each prompt dictates text that only one tool's call should carry, listed in `_MARKERS` in `probe.py`. A call belongs to a tool when its `tool_input` holds that tool's text. The tool's name is never consulted, so a name nobody expected is recorded as an answer.

`skill` has no such text. It counts a call that passes the skill's name, `probe-skill` or `/probe-skill`, as a whole string, since reading the skill's file and running its command carry the name inside a longer one. A search for exactly `probe-skill` would count too, so a `Grep` under `skill` is the agent looking for the skill, not a skill tool.

An edit reads its file before writing it, so it appears as a `Read` call and then a `Write` one. Only the second carries the new text.

## The assertion, part by part

- **`reached`** — for each canonical tool, the names its calls had on `preToolUse`.
- **`reached_after`** — the same on `postToolUse`.
- **`other`** — every name hooks saw that no tool in the two lists above has, such as `AskQuestion` if Cursor called a hook for a question the agent had reworded. It lists names, not calls: an unrecognized call under a name some tool already has, such as a second `Write`, does not show.
- **`matched`** — for each entry with an exact matcher, such as `^Read$`, the names it fired for. This shows that the matcher agentspec writes works. No name in the capture contains another, so it does not show that a longer name is left out.
- **`ran`** — whether chat one got past its `question`, `tasks` and `skill` steps, read from the shell command that follows each.

`wait_for` is true once each chat has run its last shell command. It depends on no tool's name.

## What was measured

| Canonical tool | Name hooks see |
| --- | --- |
| `read` | `Read` |
| `write`, `edit` | `Write` |
| `grep`, `glob` | `Grep` |
| `shell` | `Shell` |
| `subagent` | `Task` on Grok 4.7, `Subagent` on GPT-6.2 Sol |
| `webfetch`, `websearch`, `question`, `tasks`, `skill` | none |

The Agents Window and the Editor window gave the same names, both in the 3.36.4 app. The committed record comes from the Editor window.

**`webfetch` and `websearch` call no hook, although Cursor's code has hook calls for both**, under the names `WebFetch` and `WebSearch`. `.cursor/hooks.json` therefore keeps an exact matcher for each. If a later version calls them, `reached`, `reached_after` and `matched` all gain the name, and the record is `refuted`.

**A web search still fires `Write` hooks.** Cursor saves the text of some results to files in its own directory, `agent-tools/` beside the chat transcripts, and each save calls hooks as `Write`. The agent made no such call. A hook that matches `Write` therefore runs on files outside the project, and in the samples these are the `Write` calls whose content is all but blank.

## The assertion discriminates

| Sample | Origin | What differs from `expected` | `wait_for` | `capture_version` |
| --- | --- | --- | --- | --- |
| `before-chat-two-done.json` | `prefix` | `subagent` is `["Task"]` in `reached`, `reached_after` and `matched` | `false` | `"3.36.4"` |
| `confirming.json` | `capture` | nothing | `true` | `"3.36.4"` |
| `edited-edit-tool-name.json` | `edited` | `edit` is `["Edit"]` in `reached` | `true` | `"3.36.4"` |

`confirming.json` is the Editor window capture. It holds a third chat, chat two's prompt on Grok 4.7, which adds a second `Task` call and changes no result. The `model` on each subagent call's `postToolUse` line shows which model gave which name. `before-chat-two-done.json` is that capture cut with `--lines 50`, before the first `probe-chat-two-done`, which makes it `wait_for`'s false side. `edited-edit-tool-name.json` is synthetic, as its `note` records, because no fixture makes Cursor give an edit another name.

The package has no discriminator variant for the same reason: the names come from Cursor, not from anything a fixture sets. `just probe-test` re-proves every result on every run.

## Oracle limits

- **Five empty lists rest on evidence outside the capture.** No hook reports the web fetch, the web search, the question, the to-do list, or a skill tool, so the capture alone cannot tell a silent hook from a tool that never ran. That the question opened as a dialog is the operator's word. That the two web tools and the to-do tool were called is read from the chat's transcript, and for the recorded session Cursor's own log showed that all three succeeded. Cursor displays no to-do list, so its absence from the screen means nothing.
- **The name a hook gets after a failed call is not measured.** The probe registers no `postToolUseFailure` hook.
- **The subagent tool's name is measured on two models.** Which other models use which name is not.

## The capture hook

Two things in `fixtures/capture/dump-hook.sh` differ from the other packages' hooks:

- **It wraps each payload in its case**, the name of the `hooks.json` entry that ran it. Several entries match one call, and Cursor's payload does not say which of them it was sent to.
- **It takes a lock before it appends.** Those entries fire at once, and concurrent appends interleave. One interleaved line is not JSON, and the judge refuses the whole capture for it.

## Depth

`depth: null` — a finding about hook firing, which is off the config-rendering chain rather than a weaker point on it.

## Version source

`version_source.kind: "capture"`. The definition's capture version, `_capture_version` in `probe.py`, reads the first `payload.cursor_version` in the capture.

A `cursor_version` of `headless` means that the Agents Window's background process ran the hook, and it carries no version. A folder that is also open in an editor window has its hooks run by that window instead, with the real version. `just probe-status` computes no version drift for this package, as for every other Cursor one.
