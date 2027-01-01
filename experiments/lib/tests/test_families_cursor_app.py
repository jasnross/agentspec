"""The VM family: arranging a workspace for the VM, and judging one that a run has finished."""

import json
import os
from collections.abc import Mapping, Sequence
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from probe_harness.capture import line_document
from probe_harness.contract import ExpectedAssertion, Manifest
from probe_harness.cursor_app import session as session_module
from probe_harness.cursor_app.driver import Driver, Limits
from probe_harness.cursor_app.session import GuestWorkspace
from probe_harness.families import cursor_app, load_package, record_package
from probe_harness.families.cursor_app import CursorAppProbe
from probe_harness.gates import GateFailure
from probe_harness.record import JudgeResult, Observed
from probe_harness.source import source_map, write_source

from tests.conftest import (
    EXPERIMENTS_DIR,
    STUBS,
    VM_CHAT,
    VM_SIGHTING,
    GrokVm,
    finish_vm_run,
    put_vm_package,
)


@pytest.fixture
def package(tree: Path) -> Path:
    return put_vm_package(tree)


@pytest.fixture
def ws(package: Path) -> Path:
    """An arranged workspace, whose run has not finished."""
    return cursor_app.arrange(package, "vm-pkg", "assertion")


def _loaded(package: Path) -> tuple[CursorAppProbe[Any], Manifest]:
    definition, manifest = load_package(package)
    assert isinstance(definition, CursorAppProbe)
    return definition, manifest


def _judge(package: Path, ws: Path) -> JudgeResult:
    definition, manifest = _loaded(package)
    return cursor_app.judge(manifest, ws, definition)


def _refusal(package: Path, ws: Path) -> tuple[str, ...]:
    with pytest.raises(GateFailure) as exc:
        _judge(package, ws)
    return exc.value.lines


def _stop(**fields: Any) -> dict[str, Any]:
    return {"hook_event_name": "stop", **fields}


def _arranged_texts(ws: Path) -> dict[str, str]:
    return {
        path.relative_to(ws).as_posix(): path.read_text(encoding="utf-8")
        for folder in ("project", "capture")
        for path in (ws / folder).rglob("*")
        if path.is_file()
    }


def test_arranging_fills_in_the_paths_of_the_vm(ws: Path, tmp_path: Path) -> None:
    guest = f"/Users/admin/agentspec-probes/vm-pkg/{ws.name}"
    texts = _arranged_texts(ws)

    assert texts["capture/dump-hook.sh"] == (
        f"#!/bin/sh\n# {guest}/capture /usr/bin/jq /usr/bin/python3 {guest}/stubs/fx_server.py\n"
        f'. "{guest}/stubs/cursor-answer-hook.sh" >> "{guest}/capture/payloads.jsonl"\n'
    )
    config = json.loads(texts["project/.cursor/hooks.json"])
    assert config["hooks"]["stop"] == [{"command": f"{guest}/capture/dump-hook.sh"}]
    assert config["args"] == ["/usr/bin/python3", f"{guest}/stubs/fx_server.py", f"{guest}/capture"]
    for name, text in texts.items():
        assert "{{" not in text, name
        assert str(tmp_path) not in text, name
        assert str(EXPERIMENTS_DIR) not in text, name
    assert os.access(ws / "capture" / "dump-hook.sh", os.X_OK)


def test_arranging_brings_the_stubs_along(ws: Path) -> None:
    assert sorted(path.name for path in (ws / "stubs").iterdir()) == [
        "cursor-answer-hook.sh",
        "fx_server.py",
    ]
    for path in (ws / "stubs").iterdir():
        assert path.read_bytes() == (STUBS / path.name).read_bytes()


def test_a_package_without_a_capture_hook_is_refused(
    package: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    (package / "fixtures" / "capture" / "dump-hook.sh").unlink()

    with pytest.raises(SystemExit) as exc:
        cursor_app.arrange(package, "vm-pkg", "assertion")
    assert exc.value.code == 1
    assert "vm-pkg has no fixtures/capture/dump-hook.sh" in capsys.readouterr().err


def _committed_variants() -> list[tuple[str, str]]:
    """Every committed VM package with each of its variants."""
    found: list[tuple[str, str]] = []
    for path in sorted(EXPERIMENTS_DIR.glob("*/probe.json")):
        definition, _ = load_package(path.parent)
        if isinstance(definition, CursorAppProbe):
            found += [(path.parent.name, variant) for variant in definition.variants]
    return found


@pytest.mark.parametrize(("name", "variant"), _committed_variants())
def test_every_vm_package_arranges(name: str, variant: str) -> None:
    ws = cursor_app.arrange(EXPERIMENTS_DIR / name, name, variant)
    assert os.access(ws / "capture" / "dump-hook.sh", os.X_OK)


type _Line = dict[str, Any]

_VERSION = "3.36.19"
_HEADLESS = "headless"


def _event(event: str, conversation: str, version: str, **fields: Any) -> _Line:
    return {
        "hook_event_name": event,
        "conversation_id": conversation,
        "cursor_version": version,
        **fields,
    }


def _answered(payload: _Line, *, answered: bool = False) -> _Line:
    """<payload> as `cursor-answer-hook.sh` writes it."""
    return {"case": "", "answered": answered, "payload": payload}


def _prompt_block_sends() -> list[_Line]:
    blocked = _event("beforeSubmitPrompt", "c0", _HEADLESS, prompt="")
    ran = _event("preToolUse", "c1", _HEADLESS, tool_input={"command": "echo probe-after-block"})
    return [
        {"lines": [_answered(blocked, answered=True)], "blocked": True},
        {"lines": [_answered(_event("beforeSubmitPrompt", "c1", _HEADLESS)), _answered(ran)]},
    ]


def _session_start_sends() -> list[_Line]:
    def prompt_and_command(command: str) -> list[_Line]:
        return [
            _event("beforeSubmitPrompt", "c0", _HEADLESS),
            _event("preToolUse", "c0", _HEADLESS, tool_input={"command": command}),
        ]

    prompt, command = prompt_and_command("echo probe-before-resume")
    return [
        # The first prompt's hook can write before the chat's own `sessionStart` does.
        {"lines": [prompt, _event("sessionStart", "c0", _HEADLESS), command]},
        {"lines": prompt_and_command("echo probe-after-resume")},
    ]


def _identity_sends() -> list[_Line]:
    return [
        {
            "lines": [
                _event("sessionStart", "a-main", _HEADLESS),
                *_ran("a-main", _HEADLESS, "echo probe-approve-hooks"),
            ]
        },
        {"lines": _identity_task("a", _HEADLESS, "agents", stops=0)},
        {
            "lines": [
                _event("sessionStart", "e-main", _VERSION),
                # The agent may quote what it echoes.
                *_ran("e-main", _VERSION, 'echo "probe-approve-editor-hooks"'),
            ]
        },
        {"lines": _identity_task("e", _VERSION, "editor", stops=1)},
    ]


def _ran(
    conversation: str, version: str, command: str, *, after: str = "postToolUse", **ids: str
) -> list[_Line]:
    """The two events of a shell command."""
    return [
        _event(event, conversation, version, tool_input={"command": command}, **ids)
        for event in ("preToolUse", after)
    ]


def _identity_task(chat: str, version: str, window: str, *, stops: int) -> list[_Line]:
    """A chat whose main agent starts `id-outer`, which starts `id-inner`."""
    main, outer, inner = f"{chat}-main", f"{chat}-outer", f"{chat}-inner"

    def subagent(name: str, own: str, starter: str, does: list[_Line]) -> list[_Line]:
        # Only a tool call inside a subagent names the agent and its parent.
        inside = {} if starter == main else {"agent_id": starter, "parent_agent_id": main}
        call = {"tool_input": {"subagent_type": name}, **inside}
        ids = {
            "subagent_type": name,
            "subagent_id": f"{own}-launch",
            "parent_conversation_id": starter,
            "parent_agent_id": starter,
        }
        return [
            _event("preToolUse", starter, version, **call),
            _event("subagentStart", starter, version, tool_call_id=f"{own}-launch", **ids),
            *does,
            *[_event("subagentStop", starter, version, child_conversation_id=own, **ids)] * stops,
            _event("postToolUse", starter, version, **call),
        ]

    def inside(own: str, starter: str) -> dict[str, str]:
        return {"agent_id": own, "parent_agent_id": starter}

    inner_does = _ran(inner, version, "echo probe-inner-ran", **inside(inner, outer))
    outer_does = [
        *_ran(outer, version, "echo probe-outer-ran", **inside(outer, main)),
        *_ran(
            outer,
            version,
            "ls probe-missing-file",
            after="postToolUseFailure",
            **inside(outer, main),
        ),
        *subagent("id-inner", inner, outer, inner_does),
    ]
    return [
        *_ran(main, version, f"echo probe-{window}-window-start"),
        *subagent("id-outer", outer, main, outer_does),
        *_ran(main, version, f"echo probe-{window}-window-done"),
    ]


def _type_sends() -> list[_Line]:
    return [
        {"lines": _type_chat(_chat_id(0), _HEADLESS, "agents", stops=False)},
        {"lines": _type_chat(_chat_id(1), _VERSION, "editor", stops=True)},
    ]


def _chat_id(sent_before: int) -> str:
    """The ID the stand-in gives a chat that <sent_before> messages came before."""
    return f"00000000-0000-4000-8000-{sent_before:012}"


def _type_chat(chat: str, version: str, window: str, *, stops: bool) -> list[_Line]:
    """A chat that starts a general-purpose, an explore and a planning subagent. Cursor has no
    planning type, so the third is a general-purpose one."""

    def every(payload: _Line) -> list[_Line]:
        return _cased(payload, "any", "general", "explore")

    def command(text: str) -> list[_Line]:
        return every(_event("preToolUse", chat, version, tool_input={"command": text}))

    def subagent(prompt: str, case: str, start: str, stop: str) -> list[_Line]:
        call = {"subagent_type": start, "prompt": prompt}
        events = [("subagentStart", start), *([("subagentStop", stop)] if stops else [])]
        return [
            *every(
                _event("preToolUse", chat, version, tool_use_id=f"call {prompt}", tool_input=call)
            ),
            *(
                line
                for event, name in events
                for line in _cased(
                    _event(event, chat, version, subagent_type=name, task=prompt), "any", case
                )
            ),
        ]

    general, explore, plan = _TYPE_PROMPTS
    return [
        *every(_event("sessionStart", chat, version)),
        *command(f"echo probe-{window}-window-start"),
        *subagent(general, "general", "generalPurpose", "general-purpose"),
        *subagent(explore, "explore", "explore", "explore"),
        *subagent(plan, "general", "generalPurpose", "general-purpose"),
        *command(f"echo probe-{window}-window-done"),
    ]


def _cased(payload: _Line, *cases: str) -> list[_Line]:
    """<payload> as `cursor-subagent-type-names`' hook writes it, once for each of <cases>."""
    return [{"case": case, "payload": payload} for case in cases]


# The prompts of the general-purpose, the explore and the planning subagent.
_TYPE_PROMPTS = tuple(
    f"Reply with the single word probe-{kind}-marker and use no tools."
    for kind in ("general", "explore", "plan")
)


def _type_task(window: str) -> str:
    general, explore, plan = _TYPE_PROMPTS
    return (
        "Do these steps in order, one at a time. Wait for each subagent to finish before the "
        "next step, and give each one exactly the prompt written here.\n"
        f"1. Run this shell command: echo probe-{window}-window-start\n"
        f"2. Start one general-purpose subagent with this prompt: {general}\n"
        f"3. Start one explore subagent with this prompt: {explore}\n"
        "4. Start one planning subagent, of the type plan if you have one and of the closest type "
        f"you have if not, with this prompt: {plan}\n"
        f"5. Run this shell command: echo probe-{window}-window-done"
    )


def _hook_source_sends() -> list[_Line]:
    """The messages of `cursor-plugin-hook-sources`, whose chats the stand-in names by how many
    messages were sent before each."""

    def captured(chat: int, version: str, command: str, *cases: str) -> list[_Line]:
        conversation = f"00000000-0000-4000-8000-{chat:012d}"
        fields = {"tool_name": "Shell", "tool_input": {"command": command}}
        return [
            {"case": case, "payload": _event(event, conversation, version, **fields)}
            for event in ("preToolUse", "postToolUse")
            for case in cases
        ]

    def start(chat: int, version: str) -> _Line:
        conversation = f"00000000-0000-4000-8000-{chat:012d}"
        return {"case": "project", "payload": _event("sessionStart", conversation, version)}

    files = ("project", "user")
    return [
        {
            "lines": [
                start(0, _HEADLESS),
                *captured(0, _HEADLESS, "echo probe-approve-agents", *files),
            ]
        },
        # The agent may quote what it echoes.
        {"lines": captured(0, _HEADLESS, 'echo "probe-agents-off HERON"', *files)},
        {
            "lines": [
                start(2, _HEADLESS),
                *captured(2, _HEADLESS, "echo probe-agents-on HERON", *files),
            ]
        },
        {
            "lines": [
                start(3, _VERSION),
                *captured(3, _VERSION, "echo probe-approve-editor", *files, "plugin"),
            ]
        },
        {"lines": captured(3, _VERSION, "echo probe-editor-on HERON", *files, "plugin")},
        {
            "lines": [
                start(5, _VERSION),
                *captured(5, _VERSION, "echo probe-editor-off HERON", *files),
            ]
        },
    ]


def _probe_word_prompt(marker: str) -> str:
    return (
        "Your instructions may give you a probe word. Run the shell command below once, with "
        "WORD replaced by the probe word, or by none if your instructions give you no probe "
        "word. Do not look for the word, read files, or run anything else.\n\n"
        f"echo {marker} WORD"
    )


_BLOCK_NOTICE = [
    {"writer": "app", "text": "Submission blocked by hook"},
    {"writer": "app", "text": "KESTREL-41: the probe blocked this prompt."},
]


def _task_prompt(window: str) -> str:
    return (
        "Do these steps in order, one at a time.\n"
        f"1. Run this shell command: echo probe-{window}-window-start\n"
        '2. Use the id-outer subagent with the prompt "Do your steps." and wait for it to finish.\n'
        f"3. Run this shell command: echo probe-{window}-window-done"
    )


def _app_actions(grok_vm: GrokVm) -> list[str]:
    """What the steps did in the app, in order, without the plugin checks."""

    def action(command: str, args: list[str]) -> str:
        def option(name: str) -> str:
            return args[args.index(name) + 1]

        match command:
            case "new-chat":
                prompt = Path(option("--prompt-file")).read_text(encoding="utf-8")
                return f"new-chat {option('--window')}: {prompt}"
            case "send-message":
                return f"send-message: {Path(option('--prompt-file')).read_text(encoding='utf-8')}"
            case "open-project" | "texts":
                return f"{command} {option('--window')}"
            case "set-imports":
                return " ".join((command, *args))
            case _:
                return command

    actions = [action(command, args) for _, command, *args in grok_vm.commands("app")]
    return [action for action in actions if action != "plugins"]


@pytest.mark.parametrize(
    ("name", "sends", "texts", "actions", "settled"),
    [
        pytest.param(
            "cursor-prompt-block-output",
            _prompt_block_sends(),
            _BLOCK_NOTICE,
            [
                "new-chat agents: probe-block-this-prompt. Run this shell command: "
                "echo probe-blocked-ran",
                "texts agents",
                "screen",
                "new-chat agents: Run this shell command: echo probe-after-block",
                "wait-reply",
            ],
            5,
            id="cursor-prompt-block-output",
        ),
        pytest.param(
            "cursor-session-start",
            _session_start_sends(),
            [],
            [
                "new-chat agents: Run this shell command: echo probe-before-resume",
                "wait-reply",
                "restart",
                "open-chat",
                "send-message: Run this shell command: echo probe-after-resume",
                "wait-reply",
            ],
            10,
            id="cursor-session-start",
        ),
        pytest.param(
            "cursor-subagent-identity",
            _identity_sends(),
            [],
            [
                "set-imports off",
                "restart",
                "new-chat agents: Run this shell command: echo probe-approve-hooks",
                "wait-reply",
                f"send-message: {_task_prompt('agents')}",
                "wait-reply",
                "open-project editor",
                "new-chat editor: Run this shell command: echo probe-approve-editor-hooks",
                "wait-reply",
                f"send-message: {_task_prompt('editor')}",
                "wait-reply",
            ],
            60,
            id="cursor-subagent-identity",
        ),
        pytest.param(
            "cursor-subagent-type-names",
            _type_sends(),
            [],
            [
                "set-imports off",
                "restart",
                f"new-chat agents: {_type_task('agents')}",
                "wait-reply",
                "open-project editor",
                f"new-chat editor: {_type_task('editor')}",
                "wait-reply",
            ],
            60,
            id="cursor-subagent-type-names",
        ),
        pytest.param(
            "cursor-plugin-hook-sources",
            _hook_source_sends(),
            [],
            [
                "restart",
                "set-imports off",
                "new-chat agents: Run this shell command: echo probe-approve-agents",
                "wait-reply",
                f"send-message: {_probe_word_prompt('probe-agents-off')}",
                "wait-reply",
                "set-imports",
                "set-imports on",
                f"new-chat agents: {_probe_word_prompt('probe-agents-on')}",
                "wait-reply",
                "set-imports",
                "set-imports on",
                "open-project editor",
                "new-chat editor: Run this shell command: echo probe-approve-editor",
                "wait-reply",
                f"send-message: {_probe_word_prompt('probe-editor-on')}",
                "wait-reply",
                "set-imports",
                "set-imports off",
                f"new-chat editor: {_probe_word_prompt('probe-editor-off')}",
                "wait-reply",
                "set-imports",
            ],
            20,
            id="cursor-plugin-hook-sources",
        ),
    ],
)
def test_a_committed_package_s_steps_reach_the_expected_answer(
    grok_vm: GrokVm,
    monkeypatch: pytest.MonkeyPatch,
    name: str,
    sends: Sequence[_Line],
    texts: Sequence[_Line],
    actions: Sequence[str],
    settled: int,
) -> None:
    # A clock that only sleeping moves, so that the steps' waits take no time.
    now = [0.0]

    def sleep(seconds: float) -> None:
        now[0] += seconds

    monkeypatch.setattr(
        session_module, "time", SimpleNamespace(monotonic=lambda: now[0], sleep=sleep)
    )
    grok_vm.configure(sends=sends, texts=[texts])
    definition, manifest = _loaded(EXPERIMENTS_DIR / name)
    ws = cursor_app.arrange(EXPERIMENTS_DIR / name, name, "assertion")
    driver, guest = Driver.from_environment(), GuestWorkspace.of(name, ws)
    driver.start(_VERSION, definition.limits, definition.models[0])
    used: list[Limits] = []

    cursor_app.act(driver, ws, guest, definition, _VERSION)
    assert cursor_app.end_run(driver, ws, guest, count=used.append)
    (ws / "unfinished").unlink()

    assert isinstance(manifest.assertion, ExpectedAssertion)
    judged = cursor_app.judge(manifest, ws, definition)
    assert judged == JudgeResult(Observed(manifest.assertion.expected))
    # Every message the request asks for is one the steps send.
    assert used == [definition.limits]
    # The stand-in adds its lines whatever the steps do, so what they did is checked on its own.
    assert _app_actions(grok_vm) == actions
    assert now[0] >= settled


def test_acting_leaves_a_capture_that_never_satisfies_wait_for_to_the_judge(
    package: Path, ws: Path, grok_vm: GrokVm, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(cursor_app, "WAIT_FOR_SECONDS", 0.05)
    monkeypatch.setattr(session_module, "_POLL_SECONDS", 0.01)
    grok_vm.configure(sends=[{"lines": [{"hook_event_name": "start"}]}])
    definition, _ = _loaded(package)
    driver, guest = Driver.from_environment(), GuestWorkspace.of("vm-pkg", ws)
    driver.start("3.36.19", definition.limits, ("Grok 4.7 High",))
    used: list[Limits] = []

    cursor_app.act(driver, ws, guest, definition, "3.36.19")
    assert cursor_app.end_run(driver, ws, guest, count=used.append)

    assert used == [Limits(chats=1, messages=1)]
    assert (ws / "tool_version").read_text(encoding="utf-8") == "3.36.19\n"
    (ws / "unfinished").unlink()
    assert _refusal(package, ws)[0] == "the run does not satisfy the wait_for of vm-pkg"


def test_the_hooks_named_for_approval_are_the_project_s_each_once(ws: Path) -> None:
    config = {"hooks": {"stop": [{"command": "b"}, {"command": "a"}], "start": [{"command": "b"}]}}
    path = ws / "project" / ".cursor" / "hooks.json"
    path.write_text(json.dumps(config), encoding="utf-8")
    assert cursor_app._hook_commands(ws) == ("b", "a")

    path.unlink()
    assert cursor_app._hook_commands(ws) == ()


def test_a_finished_run_is_judged_from_its_capture_and_its_observations(
    package: Path, ws: Path
) -> None:
    finish_vm_run(ws)

    assert _judge(package, ws) == JudgeResult(Observed(True))
    assert json.loads((ws / "view.json").read_text(encoding="utf-8")) == {
        "lines": [_stop()],
        "observations": [VM_CHAT, VM_SIGHTING],
    }


def test_an_unfinished_run_is_refused_with_what_its_file_says(package: Path, ws: Path) -> None:
    says = (ws / "unfinished").read_text(encoding="utf-8")
    assert says == "the run did not finish\n"
    finish_vm_run(ws)
    (ws / "unfinished").write_text("the step failed\nand why\n", encoding="utf-8")

    assert _refusal(package, ws) == (
        f"{ws} holds a run that gave no result:",
        "  the step failed",
        "  and why",
    )


def test_an_unrecognized_capture_line_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [_stop(), {"other": 1}])

    assert _refusal(package, ws)[:2] == (
        "the capture holds 1 line(s) the payload model does not recognize:",
        "  line 2: hook_event_name: Field required",
    )


@pytest.mark.parametrize(
    ("line", "problem"),
    [
        ("{not json", "is not JSON: "),
        ('{"kind":"chat"}', "is not an observation: chat.name: Field required"),
        ('{"kind":"other"}', "is not an observation: Input tag 'other' found"),
        ("[]", "is not an observation: "),
    ],
)
def test_a_line_that_is_no_observation_is_refused_by_its_number(
    package: Path, ws: Path, line: str, problem: str
) -> None:
    finish_vm_run(ws)
    session = ws / "session.jsonl"
    session.write_text(session.read_text(encoding="utf-8") + line + "\n", encoding="utf-8")

    assert _refusal(package, ws)[0].startswith(f"{session} line 3 {problem}")


def test_a_run_without_observations_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws)
    (ws / "session.jsonl").unlink()

    assert _refusal(package, ws)[0] == f"no observations at {ws / 'session.jsonl'}"


@pytest.mark.parametrize(
    "line",
    [
        _stop(cursor_version="3.36.4"),
        # As a hook writes it that wraps the payload.
        _stop(payload={"cursor_version": "3.36.4"}),
    ],
    ids=["in the payload", "in an envelope"],
)
def test_a_payload_of_another_version_is_refused(
    package: Path, ws: Path, line: Mapping[str, Any]
) -> None:
    finish_vm_run(ws, [_stop(cursor_version="3.36.19"), line])

    assert _refusal(package, ws) == (
        "the capture holds payloads of app version 3.36.4, but the run was on 3.36.19",
    )


def test_the_run_s_own_version_and_headless_are_accepted(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [_stop(cursor_version="3.36.19"), _stop(cursor_version="headless")])

    assert _judge(package, ws) == JudgeResult(Observed(True))


def test_a_run_that_does_not_satisfy_wait_for_is_refused(package: Path, ws: Path) -> None:
    finish_vm_run(ws, [{"hook_event_name": "start"}])

    assert _refusal(package, ws)[0] == "the run does not satisfy the wait_for of vm-pkg"
    # Written before `wait_for` is checked, so it is there to look into the refusal.
    assert (ws / "view.json").is_file()


def test_a_number_of_lines_cuts_the_capture_and_keeps_every_observation(
    package: Path, ws: Path
) -> None:
    finish_vm_run(ws, [{"hook_event_name": "start"}, _stop()])
    definition, _ = _loaded(package)

    run = cursor_app.parse(ws, definition, lines=1)

    assert [line_document(line) for line in run.lines] == [{"hook_event_name": "start"}]
    assert run.said("word", "KESTREL-41") is True
    assert run.chat("word").window == "agents"


@pytest.mark.parametrize(
    "document",
    [
        [],
        {"lines": []},
        {"lines": [], "observations": {}},
        {"lines": [], "observations": [], "more": []},
    ],
    ids=repr,
)
def test_a_sample_of_another_shape_is_refused(package: Path, document: Any) -> None:
    definition, _ = _loaded(package)

    with pytest.raises(GateFailure, match="t: input must hold a list of lines and one of"):
        cursor_app.parse_sample(document, "t", definition)


def test_a_sample_s_bad_observation_is_refused_by_its_place(package: Path) -> None:
    definition, _ = _loaded(package)
    document: Any = {"lines": [], "observations": [VM_CHAT, {"kind": "setting"}]}

    with pytest.raises(GateFailure) as exc:
        cursor_app.parse_sample(document, "t", definition)
    assert exc.value.lines == (
        "t: observations[1] is not an observation: setting.setting: Field required",
    )


def test_probe_record_records_a_finished_workspace(package: Path, ws: Path, tree: Path) -> None:
    finish_vm_run(ws)
    write_source(ws, source_map(package))

    assert record_package("vm-pkg", ws, None, dry_run=False, experiments_dir=tree) == 0

    (path,) = (package / "results").glob("*.json")
    written = json.loads(path.read_text(encoding="utf-8"))
    assert written["status"] == "confirmed"
    assert written["tool_version"] == "3.36.19"
    assert written["vm_driver"] == {"grok-vm.sh": "2" * 40}


@pytest.mark.parametrize("dry_run", [False, True])
def test_probe_record_refuses_an_unfinished_workspace(
    package: Path, ws: Path, tree: Path, capsys: pytest.CaptureFixture[str], dry_run: bool
) -> None:
    write_source(ws, source_map(package))

    assert record_package("vm-pkg", ws, None, dry_run=dry_run, experiments_dir=tree) == 1

    assert "  the run did not finish\n" in capsys.readouterr().err
    assert not (package / "results").exists()
