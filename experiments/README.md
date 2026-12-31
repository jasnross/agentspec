# Provider probes

A **probe** measures what a provider actually does with a rendering, in that provider's own resolved view. agentspec's unit and integration tests compare emitted bytes against agentspec's belief about what each provider reads; nothing in the test suite checks that belief against the provider itself, and the belief has been wrong.

This directory is where that check lives. Each package holds one probe: its fixtures, its definition, and its results.

## The workflow: probe before you implement

When you are about to make agentspec emit a new rendering:

1. Check whether a probe already answers it: `jq -r '.question' experiments/*/probe.json`. Every package has a manifest, so this list is complete.
2. If nothing covers it, write a probe and run it.
3. Design against the measurement — and against what its `depth` licenses you to conclude.

**Absent from that list means nobody has measured it**, not that it works. OpenCode's _skill_ surface is the worked example, and it is now on the list rather than absent from it: `experiments/opencode-skill-frontmatter-discard/` records that `variant:`, `model:`, and `tools:` are all parsed and discarded there, while `experiments/opencode-agent-variant/` and `experiments/opencode-command-variant/` record the agent and command surfaces reading the same `variant:` key.

That the three disagree is the lesson: one key, read on two surfaces of one provider and discarded on the third.

The skill finding also shows what "absent from that list" costs. It was a record once, in `docs/provider-verification.md`; when that document was replaced by this harness on 2026-08-15 it survived only as prose, and it stayed prose until a package re-measured it on 2026-08-24. Throughout, agentspec kept emitting the discarded fields — and a prose claim, unlike a record, is not something `probe status` can report as stale.

Probes verify the _provider's_ contract, so they use hand-authored provider config files rather than `agentspec compile` output. Nothing here requires an agentspec feature to exist first, which is why a probe can precede the change it de-risks instead of gating it afterward.

**Probe first when the outcome could change the design; defer when it can only confirm.** A rendering with no records has simply not been measured. This harness deliberately keeps no list of what ought to be — it reports measurements, and "unprobed" is a state that lasts exactly as long as it takes to write the probe.

## Authoring a new probe

1. **Pick the driver.** It names what running the package costs, which is what `probe run` must be authorized to spend before it will execute it. `unattended` if a command answers the question at no cost, with no credentials beyond a login the operator already holds. `billed` if a command answers it but the run spends model quota, so it needs an explicit opt-in. `manual` if a person must drive the provider. `vm` if a script carries out the probe's steps in the provider's app in a VM, which needs totals of chats and messages that the user approved.
2. **Create the package.** `experiments/<probe-name>/`, where the directory name is the probe's identity. No file restates it — `probe status` reads records by path and already knows it.
3. **Write the fixtures and the definition.** Fixtures go under `fixtures/assertion/` (see [Fixture variants](#fixture-variants)). A human-driven probe and a VM probe also need a capture hook, `fixtures/capture/dump-hook.sh`, that appends each payload as one JSON line to `capture/payloads.jsonl` — the payload as the provider sent it, with nothing added. When the hook must answer, its `dump-hook.sh` sources `{{HOOK_LIB}}`, which is `lib/stubs/cursor-answer-hook.sh`. That library records the payload and prints the answer, and each line it appends holds the payload under `payload`, beside `case`, the hook command's first argument, and `answered`, whether this invocation answered. Use `{{PLACEHOLDER}}` for anything absolute; the harness fills them in at _Arrange_ (`template_file` in `lib/probe_harness/workspace.py`) so no operator ever hand-edits a path. A manual probe may keep other files under `fixtures/capture/`, such as a script the operator runs, and each one reaches the same place under the workspace's `capture/`. Every fixture of a manual or VM probe can use `{{CAPTURE}}` (the workspace's `capture/` directory), `{{PYTHON}}` (the harness's interpreter), and `{{FX_SERVER}}` (the stub MCP server). Those under `fixtures/capture/` can also use `{{JQ}}`, `{{PAYLOADS}}`, and `{{HOOK_LIB}}`, and those of a variant `{{CAPTURE_SCRIPT}}`. A VM probe's placeholders are filled in with paths in the VM, where `{{PYTHON}}` is `/usr/bin/python3` and `{{JQ}}` is `/usr/bin/jq`. The definition is `probe.py`, which sets a module-level `PROBE` to one family's definition type: `ManualProbe`, `CursorAppProbe` (see [Writing a VM probe](#writing-a-vm-probe)), `OpenCodeDebugProbe`, `OpenCodeFakeProbe`, `ClaudeOtelProbe`, `ClaudeInitProbe`, or `ClaudeFakeProbe`. That family's runner does the setup, the provider invocation, and the run-soundness gates, so the definition states only the arms, prompts, and checks specific to this probe. A probe new to every family writes a `CustomProbe`, supplying its own arrange, act, and judge steps.
4. **Author the assertion.** The manifest declares the `expected` value, or an option set with an expected id. The definition carries every expression the record is judged by — the assertion, a manual or VM probe's `wait_for`, a manual probe's `capture_version`, and any custom checks — as private callables in `probe.py`, typed against the family's parsed input: each arm's request (and, with `requires_responses`, response) models for the arm families, the `output` model for `opencode debug`, the capture lines its `payload` model parses for a manual probe, and for a VM probe an `AppRun`, which holds such lines beside what the steps observed. Every field an expression reads is declared in a model under `lib/probe_harness/models/`.
5. **Validate that it discriminates** (see below). This is a required step, not a nicety. Run two dry runs, each of which keeps its workspace: `PROBE_DRY_RUN=1 experiments/probe run <probe-name>` for the assertion fixture, and `PROBE_FIXTURE=discriminator PROBE_DRY_RUN=1 experiments/probe run <probe-name>` for the discriminator. Iterate the assertion by editing it and re-judging each kept workspace with `experiments/probe record <probe-name> <workspace> --dry-run`, which runs every gate and the edited assertion for free. Then write the two workspaces as [samples](#samples), `experiments/probe sample <probe-name> <workspace> confirming` and `… refuting`, plus any prefix or edited samples a `wait_for` or custom check needs for its false side, and run `just probe-test`, which proves every expression takes both outcomes.
6. **Run it** with `experiments/probe run <probe-name>`. The family runner writes the record.
7. **Commit the fixtures, the manifest, the definition, the README, and the record.**

**The definition is authored first, and committed only with samples that show each of its expressions discriminates.** Writing the assertion in the definition first is what makes step 5 honest: `--dry-run` evaluates the callable the definition actually carries, the same way a real record does, so the expression validated is the expression that will run. Evaluating something else at the shell and transcribing its result afterwards leaves two separately-written expressions, and a slip that makes one return `[]` records `refuted` — a false finding rather than a loud failure. The samples keep the proof alive: a later edit that makes an expression constant fails `just probe-test` rather than waiting for the next live run. What the rule forbids is a _committed_ definition whose expressions have never been shown to distinguish two inputs, not a draft one on disk.

### Writing a VM probe

A VM probe runs in the Grok Build desktop app (formerly Cursor), in a disposable VM, with nobody at the app. Its definition is a `CursorAppProbe`, whose `steps` is a function that carries out the probe:

```python
def _steps(session: Session[CursorHookPayload]) -> None:
    chat = session.chat("asked", "agents", "Run this shell command: echo probe-ran")
    chat.reply()
    session.settle(5)
```

`Session` and `Chat`, in `lib/probe_harness/cursor_app/session.py`, are the only way for steps to act on the app. A probe names no button and no driver command. An operation that can't do what it says raises, and the run then gives no result.

| Operation | What it does |
| --- | --- |
| `session.chat(name, window, prompt)` | Starts a chat in the `agents` or `editor` window, and returns it. `model=` picks one of the definition's `models`, and `may_be_blocked=True` allows a hook to block the message. |
| `chat.send(prompt)` | Sends another message in the current chat, the one last started or reopened. |
| `chat.reply(texts)` | Waits until the agent has finished, returns what it wrote since the last message, and notes for each text whether the agent said it. |
| `chat.reopen()` | Shows a chat again, in the Agents Window, and makes it the current one. |
| `session.look(name, texts, anchor)` | Notes for each text whether the app shows it, and whether the agent said it. |
| `session.wait_until(condition)` | Waits until a condition holds for the capture and the observations so far. |
| `session.settle(seconds)` | Waits until no hook has added a line to the capture for that long. |
| `session.install(source, destination)` | Copies a path beneath `fixtures/capture/` into the VM's home folder, such as a plugin. The app loads a plugin at its next start. |
| `session.restart_app()` | Quits the app and opens it again. |
| `session.set_third_party_imports(on=…)` | Turns the import of other tools' hooks, skills and rules on or off, and notes the value read back. |
| `session.imports_on()` | Notes and returns that setting's value, and changes nothing. |
| `session.check_plugins()` | Ends the whole list of approved probes when the app has loaded a plugin that `install` didn't put there. The operations that make the app load plugins call it themselves. |

**Expressions read an `AppRun`.** `wait_for`, the assertion, and the condition of `wait_until` get the parsed capture as `run.lines`, and what the steps observed through `run.chat(name)`, `run.said(at, text)` and `run.shown(at, text)`. An observation names the texts the steps sought and facts such as a chat's ID. It copies nothing from the screen or a reply, because the app shows the account holder's name. `said` and `shown` give `None` for a text that nothing sought there. `shown` also does for a text that only a `reply` sought, since only a look sees the screen, and `said` when a look can't tell.

**The app asks about each hook command once in each window, while the agent works.** The first chat in a window approves every command in the project's `hooks.json`. Its own hooks wait for that, and may run late or not at all, so where that matters, start a chat first whose only job is to get them approved.

**Every hook command must be one that the app asks about at the start of a chat.** The driver fails when a command still isn't approved about 20 seconds after the message was sent. So list a command that first runs late in a chat, or may never run, on an early event such as `sessionStart` too. The app remembers an approval by the command and not by the event, and the expressions ignore what the extra entry captures.

**A command that wasn't approved in time raises `HookNotApproved`,** which names it. The message was sent all the same, and counts against the limits. Steps may catch the exception and start another chat in that window, which asks only for the missing commands.

**A blocked prompt fails the step unless `may_be_blocked` is set.** The chat then has `blocked`. The app opens no chat for a first message that a hook blocked in the Agents Window, so the chat has no `id` there, and in either window the next prompt needs a new `session.chat`. `chat.send` never allows a block.

**`look` refuses to guess.** The anchor is a text that is on screen at that moment whatever the answer, so a window that shows something else fails the step instead of reading as "not shown". Neither `look` nor `reply` accepts a text that a prompt of the run holds, because it would be found for that alone. A text that the app is known to have written counts as shown, whoever else wrote it. Otherwise the step fails when the driver can't say who wrote one of the texts that hold it and the agent may have. In the Agents Window that is always so. There, a text of the app's own that the driver doesn't know is `unknown` too, so a look for a new notice gives no result until the driver learns it. In an editor window, where the driver never knows who wrote a text, it is so when the agent said the text too, or when the chat has a reply that wasn't read; if neither holds, the text counts as shown. So read the reply before a look.

These fields of the definition say what the run may use:

- **`needs`** lists the driver's abilities that the steps use, such as `DriverAbility.TEXTS` for `look`. An operation whose ability isn't listed fails. The list lets the harness refuse a driver that is too old before a VM starts.
- **`models`** holds, for each kind of chat, the names the app's model menu may use, in the order they are tried. The menu's name for one model changes from day to day. With more than one entry, each `chat` must name its own.
- **`subagent_models`** names the models that the probe's subagents ask for themselves. The driver can neither see nor limit those, so the user has to approve them by name.
- **`limits`** is the most chats and messages one run may use. Count the messages that hooks send and the chats that steps start again after `HookNotApproved`.

### The two rules that replace a control arm

There is no control arm in this harness. Two rules do its work instead.

**Expected values must be non-default.** A pass must be positive proof, not a possible reading of the provider's default. Cursor's own documented example, `claude-opus-5[effort=high]`, is a default collision on that model — an arm that would pass whether or not the option was honored.

**An assertion must be shown to discriminate, once, at authoring time.** For an assertion, show it returns distinct values for two different inputs; for an option set, show the options are mutually exclusive and exhaust the outcomes the probe can produce. Without this, a misspelled field returns `null` forever and nobody notices. The evidence is a package's samples: one whose assertion equals `expected` and one whose does not, and for `wait_for` and each custom check one sample where it holds and one where it does not. `just probe-test` re-proves all of it on every run, so the proof does not go stale when the code it reads changes.

**The apparatus must be unreachable from what the provider can read.** A human-driven probe generates two sibling directories: `<ws>/project/`, which the operator opens the provider on, and `<ws>/capture/`, which holds the hook script and its payloads. The separation is not tidiness. When a probe's oracle is the agent's _answer_, a marker string sitting in a capture script inside the opened project is findable by filesystem search — and "the hook injected it" becomes indistinguishable from "the agent grepped for it." That is a control-arm failure, and it cost two live sessions before it was noticed: an agent asked whether it knew a planted fact answered correctly, having found the fact in the hook script rather than in its context.

**Every human-judged option set includes an explicit "couldn't tell" option** mapping to `status: "inconclusive"`. It is the same principle applied to a human oracle: without it, a tired operator picking the first plausible option produces a false pass. The runner also machine-checks whatever it can _before_ asking, so the human answers only the question no machine can.

## Why absence of error proves nothing

All three providers degrade silently on a rendering they do not understand:

- **OpenCode** looks an unrecognized variant up in a per-model map and collapses the miss to `{}` via `mergeOptions` — no error, no warning, no log line. _(Uncited: this behavior was established by reading provider source, but no line reference was recorded. Wants a source.)_
- **Claude** clamps an unsupported effort level down to the highest supported one at or below it, without warning.
- **Cursor** falls back to the parent conversation's model when a model specification fails to resolve, and silently ignores unrecognized model options — neither an unrecognized option key nor an unrecognized option value is rejected.

A probe must therefore assert on a **positive signal** — the setting is present and correct in the provider's own resolved view — never on the absence of an error.

Relatedly, OpenCode's `Provider.parseModel` splits on `/` only (`packages/opencode/src/provider/provider.ts:1997-2003`); no `#` parser exists anywhere in that repository, so a `#variant` suffix produces a well-formed model id that no catalog contains.

These three behaviors were established by reading provider source, so no runner can regenerate them. They are the reasoning behind the methodology rather than measurements, which is why they are prose here and not records.

## Depth

Verification depth is recorded **per result**, because the available oracles are not equivalent and calling them all "verified" would flatten a real difference. The chain is:

```
preset config → emitted bytes → provider parses file → provider's resolved config → outbound model request
```

agentspec's own tests cover the first hop only. Each record states how far along the chain its evidence actually reached — or `null`, when the finding is not on this chain at all.

**What each depth licenses you to conclude**, which is the part that matters when designing against a record:

| Depth | Proves | Does **not** prove |
| --- | --- | --- |
| `resolved-config` | the field reached the provider's own resolved view | that the provider **acts** on it; the value can still be dropped at request-build time |
| `outbound-request` | the setting reached the model provider | nothing further — this is the end of the chain |
| `null` | the finding is off this chain entirely (output handling, hook firing) | any position on it |

**The enum is shorter than the chain, deliberately.** `emitted-bytes` is the hop agentspec's own tests already cover, and `provider-parses` would be an assertion that no error occurred — which the rule above forbids. Naming either as a depth would invite a record claiming evidence the contract prohibits gathering, so the recorder and the test suite both reject them.

The gap between `resolved-config` and `outbound-request` is the one that bites. `opencode debug agent` prints the _declared_ variant; OpenCode collapses an unrecognized one to `{}` later, when it builds the request. So a `confirmed` at `resolved-config` says the provider **read** your field — design on that, but do not claim the model saw it.

For Cursor that gap is permanent: all traffic including BYOK terminates in Cursor's own backend, so no Cursor probe can ever exceed `resolved-config`.

## Package layout

```
experiments/
  README.md                   # this file — the probe contract
  probe                       # the harness CLI: run, record, status
  pyproject.toml  uv.lock     # the harness's locked environment: its runtime library (pydantic) and dev tools
  lib/
    probe_harness/            # the harness package: recorder, run loop, status, family runners, gates
    stubs/                    # the stub MCP server, the stub model endpoint, the stub Messages API endpoint, and the answering hooks
    tests/                    # pytest coverage for the above
  <probe-name>/
    README.md                 # question, procedure, discriminates evidence, oracle limits
    probe.json                # the manifest — the only hand-authored contract file
    probe.py                  # the definition: PROBE, run by its family's runner
    fixtures/                 # provider config the runner materializes
    results/*.json            # records, one per run, append-only
```

`experiments/probe` syncs `uv.lock` into `experiments/.venv` with `uv sync --locked` and re-executes itself there, so a harness feature takes a library by declaring it in `pyproject.toml`; a missing uv or a stale lock is refused with a `probe:` line before any harness code runs. The harness reads and writes JSON itself, including every record, and each family leaves a `view.json` in the workspace for inspection — for the OpenCode fake-provider and billed Claude families an object mapping each arm to its request bodies (and responses when the definition requires them), for the Claude init family each arm to its `init` and `result` events, and for the Claude fake-provider family each arm to its hook payloads and then its request bodies, written by the judge; the oracle's own output for `opencode debug`, which the oracle run writes; the list of captured payloads for a manual probe, written by the judge; and for a VM probe an object with that list as `lines` and the steps' observations as `observations`, also written by the judge. A `CustomProbe` writes none of its own.

Request bodies, `opencode debug` output and hook payloads are read through pydantic models in `lib/probe_harness/models/`, one module per format, and gates, assertions and custom checks read the same models. A field is required unless a provider is known to omit it; only then does it default to `MISSING`, with a comment naming the evidence. A model's source JSON is reachable only through `RawJson`'s `contains`, `strings` and `keys`, never by key, so an expression reads only fields a model declares. A body that fails its model is refused, naming its file and the field's path, and the workspace is kept. `lib/tests/test_repo_model_coverage.py` requires every `MISSING`-able field of a sampled model to be present in some committed sample; a field declared for a shape no capture shows carries `ExpectedAbsent(reason)` in its `Annotated` metadata instead.

**One package holds exactly one probe, and one probe answers one question.** A package needing two answers is two packages.

**A package never depends on another package.** Apparatus shared across a family's probes — the stub MCP server, the stub model endpoint, the stub Messages API endpoint, and the answering hooks — lives in `lib/stubs/` and is parameterized per probe; the files a provider reads stay in the package.

**A probe package has measured something.** Every directory here except `lib/` carries a manifest, a definition, and at least one record. A probe that cannot run, or that nobody has attempted, is intent rather than evidence: its question belongs in `TODO.md`, alongside every other unmeasured provider question.

## Samples

**`samples/<name>.json` holds an input and what each of the definition's expressions yields on it.** `input` is the family's sample format — `{"<arm>": {"requests": [...], "responses": [...]}}` for a billed Claude probe, `{"<arm>": {"init": {...}, "result": {...}}}` for a Claude init one, `{"<arm>": {"hooks": [...], "requests": [...], "failed": [...]}}` for a Claude fake-provider one, `{"<arm>": {"requests": [...]}}` for an OpenCode fake-provider one, the oracle's document for `opencode debug`, a list of capture lines for a manual probe, and `{"lines": [...], "observations": [...]}` for a VM one. `results` declares exactly the expressions the definition carries: `assertion`, `wait_for`, `capture_version` (`null` for no version) and `custom_checks`, keyed by each check's `name`. `origin` is `capture`, `prefix` or `edited`, and an `edited` sample carries a `note` saying what was edited and why. Conventional names are `confirming`, `refuting`, `before-<event>` and `edited-<what>`.

**`probe sample <package> <workspace> <name>` writes one from a kept workspace.** It parses the workspace through the family and evaluates every expression over the full capture; those results are the oracle. It builds the input from every body's full source JSON, anonymizes it, refuses if the anonymized input yields anything but the oracle, cuts it by the removal test, and writes the sample only when the accounting check vouches for every string the cut input keeps; it never overwrites.

- **The removal test** (`samples.cut`) cuts away the text the accounting check cannot vouch for, wherever it sits, unless the expressions need it to yield the oracle. Text the check does vouch for, authored or provider text, is never tried, except as the key of an entry holding nothing else accounted for, so a sample keeps the text its case rests on even where today's recorded results do not need it. Raw content is a `RawJson` field's value, or the value of a key a model does not declare. Three passes run in order, each in document order: removing each entry of an object inside raw content, key and value together, when its key is unaccounted or nothing in it is accounted for; emptying each string none of whose text is accounted for; and removing each unaccounted line of a multi-line string not accounted for whole. Passes repeat until one removes nothing, so the result is a fixed point even for an expression whose result is not monotone in its input. A removal stands only when the input still parses through the family, every model position keeps its class and every model its set fields, every expression still yields the oracle, and every wrong version that catches on the uncut input still catches the same way. Modelled structure is never touched: its keys, list lengths and non-string scalars stay, as do a model's undeclared keys, so `raw.keys()` is unchanged. A VM probe's observations are kept whole: they hold only what the harness wrote, so one that the accounting check can't vouch for refuses the sample instead of being cut.
- **A wrong version** (`WrongVersion(name, stands_in_for, function)` in a definition's `wrong_versions`) is a deliberately wrong version of one of its expressions — `assertion`, `wait_for`, `capture_version`, or a custom check by name — written down so a sample is held to the case it was made for. It catches on a sample when it yields a value other than the recorded one, or raises. The removal test keeps each catch a catch of the same kind, so a cut cannot strip the text that tells the wrong version apart; a wrong version that catches nothing on a sample places no demand on it. `probe run` refuses a wrong version standing in for an expression the definition does not carry, or two sharing a name.
- **Anonymization** rewrites the workspace root, wherever `XDG_STATE_HOME` puts it, to `/home/probe/.local/state/agentspec/probe-workspaces`, and the VM's folder of workspaces, `/Users/admin/agentspec-probes`, to the same. It then rewrites the VM's home folder, `/Users/admin`, and the home directory to `/home/probe`, macOS temp directories (and their `-`-encoded forms) to `/tmp/`, `/private/tmp/` to `/tmp/`, and the username to `probe`.
- **The accounting check** (`samples.unaccounted`) refuses a sample keeping any string, key or line no source vouches for, so an operator's configuration is refused wherever in a capture it sits, without knowing in advance what it says. A unit is a single-line string, or each line of a multi-line string unless the whole string is a fixture file; the keys the harness writes (arm names, the family's format keys, the `results` keys) are exempt. Every test is equality with a whole text, never containment. Three sources vouch for a unit:
  - **The package's authored files:** a string literal of `probe.py` (docstrings included), a string or key of `probe.json`, a whole line or whole file under `fixtures/`, or the value of a `key: value` fixture line, as a provider parses frontmatter. A key is also vouched for when it is a whole word of those files, as a fixture's capture hook names its fields. The package's README is not a source.
  - **The catalog,** `lib/probe_harness/provider_text.py`: text a provider or the harness writes, each entry naming its source (`claude`, `opencode`, `cursor` or `harness`) and what it is. An entry is a literal, or a template whose placeholders each admit one narrow shape — digits, hex, a UUID, a timestamp, a path in the package's own workspace layout, a word of its authored files — and none a free word. A `harness` entry's text is the harness constant itself. New provider text a capture carries is refused until someone adds an entry for it.
  - **The sample's `authored` list,** allowed only on an `edited` sample: each piece of text its author typed into `input`, which must equal a whole string there, or a whole line of one. It rests on review alone. `note` and `authored` are exempt from accounting and checked instead for what needs no knowledge of the machine: anything email-shaped, `/Users/`, `/var/folders/`, `var-folders` and `mcp__claude_ai_`.

  `just probe-test` runs the check over every committed sample, so its verdict depends only on the repository.

- **`--lines N`** samples the first N lines of a manual or VM probe's capture, for a `wait_for`'s false side: choose the largest N that leaves the awaited event out. A VM probe's sample keeps every observation whatever N is.
- **An edited sample** is a hand-edited copy of a cut one, for a false side no fixture makes a provider produce. After editing, `probe sample <package> --regenerate --accept-results` records the edit's results: `--regenerate` recomputes every sample's `results` from its `input` with the definition's expressions, then re-cuts every input against its results. It prints `<sample>: <key>: <before> → <after>` per changed result and `<sample>: cut <n> strings, <m> lines` per re-cut input, rewrites only the samples whose results or input changed, and never changes their `origin`, `note` or `authored`. It refuses, rewriting nothing, when a re-cut sample keeps text the accounting check cannot vouch for. Re-cutting only removes text, so it cannot bring data into a sample.
- **A changed result is refused** unless `--accept-results` is passed: regenerate cannot tell whether an expression now needs text an earlier cut removed, and a result computed on that gutted input would agree with the code by construction. The refusal names each change and the remedies: re-cut the sample from its kept capture with `probe sample`, re-run the probe, or pass `--accept-results` for a change that cannot depend on cut text, such as a hand edit or a renamed custom check. An author passing it reviews the printed changes and the diff before committing.

`lib/tests/test_repo_samples.py` holds each package to the both-outcomes rule: every declared result reproduced by the definition, the assertion equal to `expected` on one sample and not on another, `wait_for` and each custom check both true and false, and a `capture_version` yielding a version on at least one. Every package must have samples, every sample must be minimal (the removal test, run on its input against its recorded results, changes nothing), and every wrong version a definition names must fail on at least one committed sample.

## Fixture variants

**Every family arranges from a full-copy tree per variant, `fixtures/<variant>/`.** Everything a provider reads for one variant lives in that variant's tree, so `diff -r fixtures/assertion fixtures/discriminator` shows exactly what a discriminator varies. The capture apparatus of a manual or VM probe is the exception: it is not provider configuration, and it stays once in `fixtures/capture/`, shared by every variant and templated outside the project the provider is opened on. A `CustomProbe` receives the selected variant in its arrange step and reads `fixtures/<variant>/` itself.

**Every fixture a package commits is reachable through its definition.** Each entry directly under `fixtures/` must be a declared variant, or `capture/` for a manual or VM probe. The manual, VM, OpenCode fake-provider, and debug families copy a variant tree whole. The Claude fake-provider family templates only `.claude/settings.json` from each tree an arm names, `project/` unless the arm says otherwise, so its variant tree holds nothing else. A probe of the billed Claude or Claude init family reads its variant tree piecemeal, so each entry inside one must be an arm's tree, a shared input an arm names (an MCP config template, a plugin source, a user-scope config template), or a name the definition lists in a module-level `FIXTURE_PATHS`, which must exist in every variant tree. A fixture no run can reach is evidence nobody can reproduce, so `lib/tests/test_repo_fixture_reachability.py` fails on one.

**A definition declares its variants, and `assertion` is the only one a run can record.** `variants` defaults to `("assertion",)`. A probe that shows its assertion discriminates with a second fixture — conventionally `discriminator`, built so the assertion must disagree with it — declares that variant too, and keeps its tree beside `assertion/`. A declared variant with no `fixtures/<variant>/` is refused before a workspace exists, and so is a Claude variant tree missing an arm's tree, MCP config template, or plugin source.

**`PROBE_FIXTURE` names a declared variant, and any other variant runs only under `PROBE_DRY_RUN=1`.** It defaults to `assertion`. An undeclared name exits 2 before a workspace exists, and so does a non-`assertion` variant without `PROBE_DRY_RUN=1`: a run of a fixture built to disagree would record `refuted`, and committing that record would be a false finding. So the discriminator run is

```sh
PROBE_FIXTURE=discriminator PROBE_DRY_RUN=1 experiments/probe run <probe-name>
```

and it prints the record it would have written, which should be `refuted`.

## The manifest (`probe.json`)

The only hand-authored file in the contract.

**A manifest carries no expression.** Its `assertion` is `{expected}` or `{options, expected}`, and a capture version source is `{"kind": "capture"}`: every expression it is judged by is Python on the package's definition. A `projection`, `wait_for` or `jq` key is refused by its path, as every unknown key is.

| Field | Meaning |
| --- | --- |
| `schema_version` | `2`. |
| `provider` | `claude`, `cursor`, or `opencode`. |
| `driver` | `unattended`, `billed`, `manual`, or `vm` — what running the probe requires. A `vm` probe's steps are carried out by a script in the app in a VM, which needs totals of chats and messages that the user approved. Read by `probe run` to decide what it can execute, by the recorder, which refuses a `manual` or `vm` probe's workspace whose capture is empty, and for the options correspondence below. Never on a record. |
| `depth` | Required: `resolved-config`, `outbound-request`, or `null`. |
| `question` | Required. What this probe answers, in one sentence. |
| `version_source` | Where the tool version comes from. See below. |
| `assertion` | `{expected}` or `{options, expected}`. An `options` assertion additionally requires `driver: "manual"` — see below. |

**`depth: null` is the right answer for a finding that is not on the config-rendering chain at all.** Output handling and hook-firing semantics are not weaker points on that chain; they are off it, and claiming a position on a chain the evidence never touched is a category error.

**`question` appears only at the top level.** A human-judged probe shows this same string to the operator rather than carrying a second copy inside `assertion`, and no assertion restates it.

**`parse_manifest` in `lib/probe_harness/contract.py` checks the type and value of every field described here.** `probe run` and `probe record` both parse through it, so they refuse a malformed manifest the same way, before any workspace exists, rather than at the step that would first read the bad value. A key not described here is refused too, and the refusal lists every invalid field by its path.

**There is no timeout field.** The poll timeout is a runner constant with a `PROBE_TIMEOUT_SECONDS` override, because it is a property of the operator's session rather than of the probe.

### `version_source`

| `kind` | Extra field | Behavior |
| --- | --- | --- |
| `command` | `command` | Run it; take the first line. |
| `capture` | — | The definition's `capture_version` reads it from the parsed capture. |
| `vm` | — | The driver of the VM reports the app's version, and the run writes it to the workspace. |

`kind` is one of `command`, `capture`, `vm`, or `none`; an omitted `version_source` or `kind` means `none`, but a `null` one is refused. A `command` must be a non-empty, single-line string.

**`kind: "none"` is deliberately absent from that table, but accepted.** The recorder records a `null` version for it, and the harness's own test fixtures declare it, which is how they avoid running a version command. No committed manifest uses it, and the reason not to reach for it: a result carrying no tool version cannot drift, so `probe status` has nothing to compare and the result is never reconfirmed against anything. If a version is genuinely unobtainable, say so in the package README.

**A `command` is split on whitespace and exec'd directly — never through a shell.** So `opencode --version` works and `sh -c "…; …"` does not: `;`, `|`, `>`, `$()`, and quoting are not interpreted. `just probe-status` runs these commands on every `just check`, and a manifest is reviewed as data rather than as code, so it must not be able to express arbitrary code. The command also runs with stdin closed and under a timeout, because a version command that blocks would wedge the build — which is worse than failing it.

**A Cursor probe declares `kind: "capture"`, or `kind: "vm"` when it runs in the VM, and never a CLI command.** `vm` goes with `driver: "vm"`, and neither is accepted without the other. The probe exercises the IDE. In a person's session its version arrives in the hook payload as `cursor_version` — the field agentspec itself trusts for host detection (`detect_provider` in `src/hooks_canonical.rs`) — and in the VM the driver reads it from the app. `cursor-agent --version` reports a different artifact on a different versioning scheme (`2026.05.28-a70ca7c`), so comparing against it would produce a drift signal about something no probe touched.

### Option sets

```json
"question": "After the hook denied the command, which marker strings appeared?",
"assertion": {
  "options": [
    { "id": "both-markers", "text": "Both the user_message and agent_message markers were visible" },
    { "id": "user-only", "text": "Only the user_message marker was visible" },
    { "id": "neither", "text": "Neither marker was visible — only a generic deny" },
    { "id": "couldnt-tell", "text": "Could not determine", "status": "inconclusive" }
  ],
  "expected": "neither"
}
```

**`options` is a non-empty list of `{id, text}` objects, each optionally carrying `status`.** Every `id` is a non-empty string, unique within the list, and every `text` is a string. Any other key on an option is refused, so a misspelled `status` cannot silently drop the couldn't-tell option's verdict.

**An options assertion requires `driver: "manual"`, and the recorder refuses a manifest that declares one without it.** An option set is a person choosing from a list, so running the probe requires a person present — which is exactly what `manual` declares and what no other value can supply. A manifest with any other driver declaring one describes a runner that would have to prompt an operator no scheduler put there. The implication runs one way only — a `manual` probe may still be machine-answered, which is what `claude-session-start` is, and its assertion over a capture is perfectly legitimate.

This is what makes the runner's read safe: the manual family's judge (`manual.judge`) decides whether to prompt from the assertion's shape rather than from `driver`, because the shape is the fact and the driver was a second copy of it. `lib/probe_harness/contract.py` holds the gate, and the recorder, every runner's preflight, and the test suite all read the manifest through it, so they cannot drift apart on it.

**An option may declare `status`, and `inconclusive` is the only legitimate value.** A declared status replaces the comparison against `expected` — that is how the couldn't-tell option yields `inconclusive` rather than `refuted`. Any other value would let a manifest fix the verdict in advance, which is the caller-supplied status the record contract exists to prevent; it would simply arrive through the manifest instead of the command line. Both the recorder and the test suite reject it, so a committed manifest cannot carry one.

## The record (`results/<date>T<HHMMSS>-<provider>-<version>.json`)

**Every record is produced by a run or by `probe record`, from a judged workspace.** Nothing is hand-written, so there is one record shape and no exception to the never-hand-edit rule. Records are append-only: superseding a result means adding a newer file, never editing an existing one. `experiments/*/results/` is prettier-ignored so a probe run is the last thing that touches its own record.

A schema 2 record has ten keys, `arranged` and `vm_driver` among them only when they apply. A schema 1 record, the shape every record written before the harness evaluated Python takes, has seven; the harness reads it and never writes one. `probe status` reads `provider`, `status`, `depth`, `date` and `tool_version`; `schema_version` decides which format the record is read as, and `assertion` and the source maps are what a reader recovers the finding and its code from.

| Key | Meaning |
| --- | --- |
| `schema_version` | `1` (read only) or `2`. |
| `provider` | Groups the report. |
| `status` | `confirmed`, `refuted`, or `inconclusive`. |
| `depth` | Nullable; copied from the manifest. |
| `date` | UTC date of the judge that wrote the record: the run's, or the `probe record` invocation's. |
| `tool_version` | Nullable. |
| `source` | _Schema 2._ The git blob id of every file that judged the workspace — the package's `probe.json`, `probe.py` and fixtures, and the harness — keyed by repository-relative path. |
| `arranged` | _Schema 2, optional._ The same map for the code that arranged the workspace, present only when it differs from `source`: a workspace re-judged by `probe record` after the code changed. |
| `vm_driver` | _Schema 2, optional._ The git blob id of each file of the VM driver that ran the probe, keyed by its path beneath the driver's folder. Present only for a `vm` probe. The files belong to the agentconfig repository, which holds the driver, and their ids resolve there rather than here, so [the reachability rule](#the-reachability-rule) and `probe source` leave these ids alone. |
| `assertion` | Schema 1: `{projection, expected, observed}` or `{options, expected, observed}`. Schema 2: `{expected, observed}` or `{options, expected, observed}`. |

Fields that would merely restate a derivable fact — the probe's name, its driver, the workspace it was judged from — are absent, because storing a derivable fact means storing a way for it to disagree with its source. `source` is not one: the package's files change after a record is written, and nothing in the package's layout names the content that judged it. An assertion is Python on the definition, so `source` is the only way back to it. A schema 1 record carries its jq projection's text inside `assertion` instead.

**`probe source <record> <dir> [--arranged]` writes a schema 2 record's files back out.** Each file the record names is written to `<dir>/<path>` from the record's repository's object store, `--arranged` choosing the arranging code over the judging code (the same files when the record carries no `arranged`). It refuses to overwrite an existing file, lists each path whose object is missing and exits 1, and refuses a schema 1 record, whose assertion text is in the record. Like `probe status`, it executes no probe-authored code.

### The clean-tree rule

**A record is written only when every file its `source` names matches `HEAD`.** A blob id names committed content only if the content was committed, so a real `probe run` checks the map in preflight, before the workspace exists, and `probe record` checks it before judging. A covered path added, deleted or modified since the last commit refuses, naming up to ten of them; commit them and re-run. The map is computed again just before the record is written, and a change since the first computation refuses too, keeping the workspace. A dry run makes neither check: it prints the record a real run would write, from the files on disk. A package outside any git work tree has no `HEAD` and its records cannot be committed, so the rule is skipped for it — which is how the harness's own tests record end to end.

### The reachability rule

**Every id a package's newest record, when it is schema 2, names in `source` must be reachable from `HEAD`.** A rebase or squash that rewrites the commit holding a probe's code before it reaches `main` leaves the record naming objects no ref reaches, and `git gc` eventually deletes them. `lib/tests/test_repo_record_sources.py` enumerates `HEAD`'s objects and fails naming each unreachable file, so `just check` run after the branch's last `git town sync` is the moment it catches a lost id. The repair is to re-judge the kept workspace with `probe record`, which writes a newer record naming the code as it now stands. `arranged` is not checked: it names code that may never have been committed.

**`blocked` is not a status.** A probe that cannot run makes its runner exit nonzero with a diagnostic, which produces no record at all. Recording "this could not run" would mean writing a record for a run that never happened. Nor is there anywhere for such a status to live: a probe that cannot run has no package at all, so its question sits in `TODO.md` until someone can measure it.

The filename carries a UTC time component because date plus version does not disambiguate a same-day re-run at the same provider version — and re-running to confirm a `refuted` result is the first thing anyone would do. The full name also sorts lexicographically in run order, which is how `probe status` finds the newest.

### `probe record`

```sh
experiments/probe record <probe-name> <workspace> [--selection <id>] [--dry-run]
```

`probe record` judges a kept workspace and records it. It loads the definition, checks the manifest's fields and the definition's consistency with it as a run does, runs the family's own judge — the same one `probe run` uses: every gate, the custom checks, `wait_for` for a manual or VM probe, view assembly — over the workspace as it stands, and records the result. A workspace its gates refuse is never recorded. It reads only the workspace, never the provider: the version a `command` source names comes from the workspace's `tool_version`, so a real record over a workspace without one is refused. The checks a run makes only to arrange — the definition's own preflight function, the run's required tools beyond git, the other `PROBE_*` variables — are not made, since judging needs none of them. It computes the source map before judging, and a real recording applies [the clean-tree rule](#the-clean-tree-rule) to it then and again before writing. The record's `source` is that map; when the workspace's `source.json`, written by the run that arranged it, names different content, the record also carries it as `arranged`. A real recording refuses a workspace whose `source.json` is missing or is not a source map, since its record could not say which code arranged it; such a workspace can still be judged with `--dry-run`. `PROBE_DRY_RUN=1` makes it a dry run, as `--dry-run` does. It refuses a workspace whose `run.json` names another package, and writes a record only over one whose `run.json` names the `assertion` variant: a discriminator's run is dry-run only, as it is under `probe run`, and a workspace with no `run.json` can only be judged dry. The judge may write `view.json` into the workspace, as a live run's does.

A manual probe with an option set asks for a selection when stdin is a terminal; otherwise, and always under `--dry-run`, it needs `--selection <id>` naming the option, and exits 2 without one. `--selection` with a manifest declaring no options is a usage error.

### `probe record --dry-run`

`--dry-run` judges the workspace end to end — every gate, the assertion, the structural comparison, version resolution, record assembly — and prints what a record would contain instead of writing one. No `results/` directory is created and no record is written. A workspace with no recorded tool version reports `null` with a warning rather than refusing.

**Re-judging a kept workspace is `probe record --dry-run`.** It is free to run against a workspace from a billed or manual run, and it is how a gate or assertion change is checked against real captures without paying for new ones. The workspace must have the layout its family's runner creates.

**A runner takes no arguments, so `--dry-run` is not one of them.** Every runner reads `PROBE_DRY_RUN=1` from the environment and passes the flag on to the recorder itself — the same shape as `PROBE_FIXTURE`. Every run keeps its workspace.

It exits **0 whatever status the comparison computes**, including `refuted`. Validating that an assertion discriminates means running it against an input it is supposed to refute, so a nonzero exit would fail the primary use case every time; it would also make dry-run disagree with real-run semantics, where `refuted` is a finding rather than a failure.

Every gate still fires. A manifest failing a manifest check, a capture whose payloads are absent or empty, an assertion that raises or yields no JSON value — all still refuse, because those are the wiring being verified.

**Its stdout is not a record.** It is what a record would contain, and it must never be redirected into `results/`: every record in this repository is produced by a run or by `probe record`, and that invariant is what makes hand-editing one a defect rather than a workflow. `--dry-run` exists to reduce the pressure to violate that rule, not to work around it.

## Running probes and reading the report

```sh
just probe-run                   # the free probes; costlier ones are listed with what frees them
just probe-run --billed          # + the probes that spend model quota
just probe-run --manual          # + the probes that block on a live provider session
just probe-run --all             # every driver but vm
just probe-run --stale --all     # every probe owed a run, but vm ones
just probe-status                # report on the committed records; invokes no probe
just probe-test                  # the harness test suite
just probe-lint                  # ruff and mypy over the harness and every definition
just shellcheck                  # lint the scripts a provider runs

experiments/probe run <probe-name>   # run one package, whatever its driver but vm

experiments/probe request <name>... --app-version <version>   # ask for a run of vm probes
experiments/probe run --approval <id> …                       # run them, as the request printed it
experiments/probe stop <workspace>                            # end the run of a workspace's VM
```

A `vm` probe runs only within totals the user approved; see [A VM run](#a-vm-run).

The harness and its dev tools need Python 3.14 or newer, and `mise` supplies it along with uv and the pinned jq the manual capture hooks and the harness's own tests run. `probe-run`, `probe-status`, and the probe summary call `experiments/probe`; `probe-test` and `probe-lint` run through `uv`.

**Messages and exit codes.** Every diagnostic line the harness writes starts with the subcommand that printed it — `probe run: …`, `probe record: …`, `probe status: …` — whichever family, gate, or recorder step it came from. A provider's own output, such as the stderr of an arm that exited nonzero, is printed unprefixed after the line that introduces it. So is the text a manual run addresses to its operator: the workspace it prepared, the procedure, and the selection prompt. The timeout that ends a run whose capture never arrived is a prefixed refusal like any other. Exit 0 is success, 1 a refusal (a missing tool included), and 2 a usage error or an invalid `PROBE_*` variable.

`just check` ends with a one-line probe summary. That line can never fail the build.

### Selection and authorization

`probe run` decides each package with two independent questions, in this order:

|  | question | flags |
| --- | --- | --- |
| **selection** | is this package interesting to this run? | `--stale` |
| **authorization** | may this run pay what the package costs? | `--billed`, `--manual`, `--all` |

**Every probe but a `vm` one is runnable by a batch run, including the manual ones.** Every manual package defines a `ManualProbe`, whose family runner arranges the workspace, prints the procedure, blocks until the capture lands, and records. So what separates the drivers is not capability — it is cost. An `unattended` probe costs nothing, a `billed` one spends model quota, and a `manual` one spends an afternoon of a person's attention. A run is therefore defined by what it is willing to spend, and the default spends nothing: a batch run that costs money or blocks for hours on every invocation is a batch run people stop invoking.

**Authorization is a set, not a level.** Each flag adds its own driver; `--billed` never implies `--manual` and neither implies the other. They stack in any order, repeat harmlessly, and `--all` is the union of the two. `PROBE_AUTHORIZE_DRIVERS="billed manual"` seeds the same set for a caller that cannot pass arguments, and composes with flags rather than overriding them. The set is built from `BATCH_DRIVERS` in `lib/probe_harness/contract.py`, so another driver that a flag can authorize costs one entry there plus its flag — not a new combination in the run loop, and not a hand-maintained line in the summary breakdown.

**No flag authorizes a `vm` probe.** It sends chats from the user's account, and the user approves the most chats and messages a run may use, which a flag cannot carry. So `--all` leaves it out, naming `vm` in `PROBE_AUTHORIZE_DRIVERS` exits 2, and a batch run lists it with the command that asks for a run; see [A VM run](#a-vm-run).

A withheld package is printed with what would free it, a flag or an approved run, and the summary counts by driver for the same reason: the only useful thing to tell a reader looking at a skip is what to type next.

**`--stale` narrows the run to the packages actually owed one.** A package is owed a run when it has never produced a readable record, or when its recorded `tool_version` is comparable against the installed one and differs. Everything else is passed over as `fresh`, with the reason printed, so the filter is auditable without running anything.

Selection is evaluated before authorization, so a fresh package is passed over whatever it would have cost — a `--stale` run does not ask you to authorize a probe whose answer cannot have changed. The two are otherwise independent: being owed a run is not permission to pay for one, so `--stale` alone reports a drifted `billed` package as needing `--billed`, and `--stale --billed` runs it.

**"Cannot compare" counts as fresh, not as owed.** A Cursor probe's version comes from its capture (`capture`) or from its VM run (`vm`), and either is knowable only by running the probe, and a `none`-sourced one only by a human. Treating unknowable as owed would put those packages permanently in the run set, which is the same as having no filter at all. `probe status` still shows them, annotated with why no comparison was possible. The two commands share one implementation of this judgement (`lib/probe_harness/state.py`) precisely so the report and the runner cannot come to disagree about what stale means.

Beside a package's name, or the four options of [an approved run](#a-vm-run), `probe run` accepts no argument beyond those four flags. It exits 2 on one — as does an unknown driver in `PROBE_AUTHORIZE_DRIVERS` — rather than silently ignoring a token that was meant to authorize spending.

### What the summary line can and cannot see

```
probes: 8 recorded · 0 refuted · 0 inconclusive · 1 version drift · 2 billed (drift not tracked)
```

The drift count is **not** a claim that everything else is current. A Cursor probe's version comes from its capture or from its VM run, and either is knowable only by running the probe — which `probe status` never does. So no drift is computable for those packages, and they contribute nothing to that count. Read `0 version drift` as "nothing computable drifted," not as "everything is current."

**Billed packages sit in their own segment, and their drift is deliberately uncounted.** A batch run never refreshes one, so its recorded version falls behind the installed one and stays there until somebody pays for a `--billed` run. Counted, that drift would be structurally unable to reach zero — and a count that can never reach zero is a muted alarm: it hides the genuine drift of a package a free batch run could clear. The row still shows the installed version and names what would refresh it. The segment is omitted entirely when no package declares `billed`.

### The two drift signals are not equally strong

**Version drift** — the recorded `tool_version` differs from the installed one — is weak. It means only that the result has not been reconfirmed against the version you are running.

**Assertion drift** — a re-run produced a different `observed` — is strong. It means provider behavior changed. Since `probe status` invokes no probe, it cannot produce assertion drift itself; it surfaces `refuted` records, which are assertion drift already recorded.

## A human-driven run is one invocation

The manual family's runner materializes the workspace, prints the procedure, polls, and records — one blocking invocation with no resume path. That is what makes a stale capture unreachable rather than merely discouraged: the workspace was created by the invocation still running, so there is no earlier run to point at and nothing for a freshness check to prove. The recorder asks only that `payloads.jsonl` exists and is non-empty, which catches the failure that actually happens — a hook that never fired.

The cost is that an interrupt or a timeout ends the run. The workspace is kept either way, because discarding one an operator spent a live session on is the single unrecoverable mistake a runner could make, and reading the capture is how they tell a hook that never fired from a procedure that went off the rails. But finishing that run is not possible: **re-run the probe.** The poll timeout is generous for the same reason — an hour, overridable with `PROBE_TIMEOUT_SECONDS`. Its job is diagnostic, not resource protection, and a premature expiry would cost a session outright.

**Every family keeps every workspace,** at `$XDG_STATE_HOME/agentspec/probe-workspaces/<package>/<YYYY-MM-DDTHHMMSS>-<variant>/` (`~/.local/state/…` when `XDG_STATE_HOME` is unset). The harness never deletes one; its owner deletes it once the branch carrying its record ships. The root must lie outside every git work tree, with no provider instruction file (`CLAUDE.md`, `AGENTS.md`, `.claude/`, `.cursor/`) in any directory above it below `$HOME`, since a provider opened on a workspace would read those. Inside a workspace, the billed Claude family plants one instruction file on purpose: `<ws>/<arm>/CLAUDE.md`, a canary above the arm's project holding a fresh token. It refuses an arm whose requests carry the token, which shows instruction files were loaded despite `CLAUDE_CODE_DISABLE_CLAUDE_MDS`. An OpenCode run checks part of the rule itself, and past `$HOME`: it refuses before its workspace exists when `AGENTS.md`, `CLAUDE.md` or `CONTEXT.md` sits in any directory from the workspace root up to `/`, because OpenCode searches for those names up to the git worktree, `/` for a workspace outside any repository. It refuses the same way for an `.opencode/` directory in any of those directories, because OpenCode's skill search reads one above the project; an operator who keeps `~/.opencode` moves it, or sets `XDG_STATE_HOME` to a directory outside their home.

A workspace records what produced its capture. `run.json` names the package and fixture variant it was arranged for. `source.json` holds the git blob id of every file that affects evaluation — the package's `probe.json`, `probe.py` and `fixtures/`, and the harness itself — as it was on disk when the run started. `tool_version` holds a `command` version source's output, read once just before Act; every later judge of the workspace reads the version from there rather than running the command, so a provider updated after the run cannot change the version its record carries.

`probe record <package> <workspace>` records a kept manual capture after a fix, and refuses one whose `wait_for` does not hold. A runner itself takes no arguments.

**Each capture line is parsed on its own while the run polls.** A manual definition names the `payload` model one line is parsed against, and its `wait_for` reads the parsed lines. A line that is not JSON, or fails the model, is reported once as it lands, with its line number and the field's path, and a `wait_for` that raises is reported once per distinct message; neither stops the poll, because the operator may still be mid-session. The judge then refuses any unrecognized line before an expression reads the capture, keeping the workspace — so a payload shape the model did not expect costs a model fix and a `probe record`, never the session.

**A toolchain failure cannot cost a capture.** The Python version, the locked environment, the harness's imports, the manifest's gates, the required tools — the family's (jq, for a manual probe, whose capture hook runs it), git, and a `command` version source's — the `PROBE_*` environment variables, and for a real run [the clean-tree rule](#the-clean-tree-rule) are all checked before the workspace exists, so a failure among them surfaces before the operator is asked to open a provider. A manual workspace is kept whatever happens after that.

## A VM run

A VM probe is run in two steps, because it sends chats from the user's account and the user approves how many:

```sh
export PROBE_GROK_VM=<absolute path of grok-vm.sh>
experiments/probe request <name>... --app-version <version>
experiments/probe run --approval <id> --max-chats <n> --max-messages <n> --model <name>...
```

**`PROBE_GROK_VM` names the driver,** `grok-vm.sh`, in the `drive-app` skill of agentconfig's grok-build-vm plugin. The driver needs a VM of its own for the app version asked for, signed in to the user's Grok account (`grok-vm.sh masters list` shows them), and Grok Build closed on this Mac. A driver that lacks an ability the probes need is refused before a VM starts.

**`probe request` prints what the user decides on, and starts nothing.** It lists each probe with the most chats and messages one run of it may use, the models, the totals, and the totals with room to repeat each probe once. A model marked `(subagent)` is one that a probe's subagents ask for themselves, which the driver can neither see nor limit. The request is saved under an ID, and its last line is the command to run once the user has said yes, with the larger totals filled in. Change the totals there when the user agreed to less.

**The first `probe run --approval` saves what the user granted, and one approval covers the whole list.** The totals have to cover every probe in the request, and the models have to include every one it lists. Each probe gets a VM of its own, started with only that probe's limits and chat models. Other totals or models under the same ID are refused, and so is a probe whose models or limits changed since the request: both need a new request. The checks a run makes before a workspace exists, [the clean-tree rule](#the-clean-tree-rule) among them, are made for every probe that is still to run before the first VM starts.

**The same command again goes on where the last one stopped.** A probe with a result is not run again under that approval, whatever the result says. There is one exception: when a command is killed right after a probe's record was written and before the approval was marked, the next one runs that probe again, within the same totals. Only one command at a time can use an approval.

**A probe that gave no result is repeated once, after every probe on the list has had its first try.** A failing probe therefore can't use up what a later one was approved for. No result means that a step failed, the judge refused the capture, the driver's files changed during the run, or the result could not be recorded, as when the probe's own code changed during it. A try that was cut off, by an interruption or by something every later probe would meet too, doesn't count as one of the two. After two tries without a result, the probe needs a new request.

**What a try used is counted before it is used.** The approval, in `$XDG_STATE_HOME/agentspec/probe-approvals/<id>.json` (`~/.local/state/…` when `XDG_STATE_HOME` is unset), gets each try with its probe's full limits before its VM starts. The driver's own count replaces them when the run ends, even one that is above them. A probe starts only when what is left covers its limits, and when its code, the harness's included, is still what it was when the command began. When that code changed, a result could not be recorded, so the list ends there; a dry run goes on. When a command was killed, the next one with the same approval first counts what it used and ends the VM it left behind, as soon as its totals and models are found to match. It does so even when a later check, such as the clean-tree rule, then refuses. One killed while its VM was still starting never learned the run's ID, so the next command only names the run that is active, for you to end with `grok-vm.sh run stop` if nobody else started it.

**`<package>:<variant>` in a request runs another [fixture variant](#fixture-variants),** always as a dry run, and `PROBE_FIXTURE` is refused. `PROBE_DRY_RUN=1` makes the whole list a dry run. A dry run sends the same chats, so it needs the same approval and counts as the probe's result. The workspace it keeps of the `assertion` variant can be recorded later with `experiments/probe record <package> <workspace>`, which sends nothing. That is how a new probe gets its samples and its record from one set of chats, since a record needs the committed samples first.

**One run exists at a time.** A command waits for its turn behind another one, and behind a run that someone started with the driver itself, for up to `PROBE_TIMEOUT_SECONDS`. It then refuses, naming that run. A command never ends a run it did not start. One that another probe command left behind ends with `experiments/probe stop <workspace>`.

**A plugin that the probe didn't install ends the list.** The user's account brings its plugins into the VM, where they could change what the agent does. The app is checked before the first chat, each time it loads plugins, and once the steps are done. The message names the plugin, to be taken off the account or turned off. An app version other than the one asked for ends the list too, and so do a driver that reports no version and a VM that can't be started.

A VM run's workspace also holds these. They stay on this Mac, because the evidence and the looks hold what the app showed:

| File | What it is |
| --- | --- |
| `session.jsonl` | What the steps observed, which the expressions read. |
| `vm_driver.json` | The git blob id of each of the driver's files, which the record names. |
| `vm_run.json` | The driver's ID of the run, and the ID of the approval. |
| `prompts/` | Each message sent. |
| `looks/` | Every text the app showed at each `look`. |
| `evidence/` | What the driver saved when the run ended: transcripts, logs, and screenshots. |
| `unfinished` | Why the run gave no result. The judge refuses a workspace that has it, so a run that didn't finish can never be recorded. A run that finished and that the judge refused has none, and can be recorded once the definition is right. |

**`PROBE_KEEP_VM=1` keeps the VM when a step fails,** to look at the app as the steps left it. The VM of a run whose steps all passed is ended even when the judge then refuses the run. It is accepted only for an approval of one probe, since a kept VM holds up every other run. `experiments/probe stop <workspace>` ends it and counts what it used, and the approval can't go on before that. `probe stop` also ends the run of a command that was killed. It ends a run only when it is the workspace's own.

## Re-verification

When a captured result goes stale, the thing that aged is the third-party tool, not any file in this repository — so nothing here can be checked by CI, and no probe ever runs there. Re-verification is triggered by judgment: a provider version bump, a changed rendering, or a new provider surface.

A re-run that produces a different `observed` is **assertion drift**, and it is the strong signal — it means provider behavior changed. Treat it as a finding, not a failure.

### The life of a refutation

`expected` is **agentspec's current belief about the provider**, not a historical record. That distinction decides what to do at each stage, and getting it wrong in either direction breaks the harness:

1. **A run records `refuted`.** Do not touch `expected`. Adjusting it here erases the drift the harness exists to surface, and the record is the only evidence anything changed.
2. **Investigate.** Read the capture, not just the record. Rule out apparatus artifacts — a procedure not followed, an option set that did not cover the outcome, an agent that reached the probe's own files. Most early refutations are the probe being wrong, not the provider.
3. **Act on it** if the provider really did change: correct whatever encoded the old belief — documentation, a capability accessor, an adapter's emission.
4. **Then update `expected` to the measured value**, and record the history in the package README: what the old answer was, what the new one is, and what could not be determined between them.

**Step 4 is not optional.** A refutation that has been investigated and acted on but left with a stale `expected` makes the probe report `refuted` on every future run, forever, for a question that is settled. `just check` then prints a permanent alarm, and a permanent alarm is a muted one. The record of the original refutation stays — records are append-only — so nothing is lost by moving the belief forward.

**Updating `expected` does not clear the report — the next run does.** A record stores the status computed when it was written, and records are never edited. So after step 4 the newest record still reads `refuted` until the probe runs again under the corrected belief. That is honest: the belief moved, but nothing has yet confirmed it. Re-run when convenient; a human-driven probe may reasonably wait for the next session.

The failure this guards against is the one that motivated the whole harness: a belief about a provider living in two places that can drift apart. A manifest's `expected` and an adapter's capability accessor are both assertions about provider behavior, and they must agree. The manifest is the binding one: it is the copy `probe status` can read, and a refuted record stays loud until somebody acts on it. Naming the probe from the accessor is a courtesy to whoever reads that code next, not the mechanism that keeps the two in step.
