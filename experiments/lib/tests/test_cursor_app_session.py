"""The session's operations, against the stand-in driver."""

import json
import threading
import time
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any

import pytest
from probe_harness.capture import Unparsed
from probe_harness.cursor_app import session as session_module
from probe_harness.cursor_app.driver import Driver, DriverAbility, DriverError, Limits
from probe_harness.cursor_app.session import (
    GuestWorkspace,
    HookNotApproved,
    ListEnded,
    ModelNames,
    Session,
    SessionSetup,
    StepFailed,
)
from probe_harness.gates import GateFailure
from probe_harness.models.cursor_session import (
    OBSERVATION,
    OBSERVATION_TEXTS,
    AppRun,
    ChatObservation,
    Observation,
    SettingObservation,
    SightingObservation,
    Window,
)
from probe_harness.models.raw import ProviderModel

from tests.conftest import GrokVm

HOOKS = ("bash /capture/one.sh", "bash /capture/two.sh")
MODELS: tuple[ModelNames, ...] = (("Grok 4.7 High", "Grok 4.7 High Fast"),)
SOUGHT = "KESTREL-41"
ANCHOR = "Worked for"


class Line(ProviderModel):
    event: str


type StartSession = Callable[..., Session[Line]]


@pytest.fixture
def ws(tmp_path: Path) -> Path:
    workspace = tmp_path / "2026-12-31T120000-assertion"
    (workspace / "capture").mkdir(parents=True)
    return workspace


@pytest.fixture
def start(grok_vm: GrokVm, ws: Path, monkeypatch: pytest.MonkeyPatch) -> StartSession:
    """A session of a run that is under way, with every ability unless told otherwise."""
    monkeypatch.setattr(session_module, "_POLL_SECONDS", 0.01)
    monkeypatch.setattr(session_module, "_LOOK_SECONDS", 0.1)

    def make(
        *,
        needs: Sequence[DriverAbility] = tuple(DriverAbility),
        models: tuple[ModelNames, ...] = MODELS,
        hooks: tuple[str, ...] = (),
    ) -> Session[Line]:
        driver = Driver.from_environment()
        names = [name for group in models for name in group]
        driver.start("3.36.19", Limits(chats=9, messages=9), names)
        return Session(
            SessionSetup(
                driver=driver,
                ws=ws,
                guest=GuestWorkspace.of("pkg", ws),
                payload=Line,
                models=models,
                needs=tuple(needs),
                hook_commands=hooks,
            )
        )

    return make


def _observed(ws: Path) -> list[Observation]:
    path = ws / "session.jsonl"
    lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
    return [OBSERVATION.validate_python(json.loads(line)) for line in lines]


def _sightings(ws: Path) -> list[SightingObservation]:
    return [seen for seen in _observed(ws) if isinstance(seen, SightingObservation)]


def _approved(command: list[str]) -> list[str]:
    return [command[i + 1] for i, arg in enumerate(command) if arg == "--approve-hook"]


def _text(writer: str, text: str) -> dict[str, str]:
    return {"writer": writer, "text": text}


def _events(run: AppRun[Line]) -> list[str]:
    return [line.event for line in run.lines if isinstance(line, Line)]


def test_the_vm_s_paths_lie_in_a_folder_of_the_run_s_own(ws: Path) -> None:
    guest = GuestWorkspace.of("pkg", ws)
    root = "/Users/admin/agentspec-probes/pkg/2026-12-31T120000-assertion"
    assert (guest.root, guest.project, guest.stubs) == (root, f"{root}/project", f"{root}/stubs")
    assert guest.payloads == f"{root}/capture/payloads.jsonl"


def test_hooks_are_named_in_the_first_chat_of_each_window_only(
    grok_vm: GrokVm, start: StartSession
) -> None:
    session = start(hooks=HOOKS)
    session.chat("one", "agents", "first")
    session.chat("two", "agents", "second")
    session.chat("three", "editor", "third")
    session.chat("four", "editor", "fourth")

    chats = grok_vm.commands("app", "new-chat")
    assert [_approved(chat) for chat in chats] == [list(HOOKS), [], list(HOOKS), []]


def test_a_hook_not_approved_is_the_only_one_named_next(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    grok_vm.configure(sends=[{"unapproved": [HOOKS[1]]}])
    session = start(hooks=HOOKS)

    with pytest.raises(HookNotApproved) as exc:
        session.chat("one", "agents", "first")
    assert exc.value.commands == (HOOKS[1],)
    assert _observed(ws) == []

    session.chat("one", "agents", "first again")
    session.chat("two", "agents", "second")
    chats = grok_vm.commands("app", "new-chat")
    assert [_approved(chat) for chat in chats] == [list(HOOKS), [HOOKS[1]], []]
    assert (ws / "prompts" / "one-1.txt").read_text(encoding="utf-8") == "first"
    assert (ws / "prompts" / "one-2.txt").read_text(encoding="utf-8") == "first again"


def test_another_failure_of_a_chat_passes_through_and_leaves_no_current_chat(
    grok_vm: GrokVm, start: StartSession
) -> None:
    grok_vm.configure(sends=[{}, {"blocked": True}])
    session = start(hooks=HOOKS)
    first = session.chat("one", "agents", "first")

    with pytest.raises(DriverError, match="app new-chat: exited 1"):
        session.chat("two", "agents", "second")
    with pytest.raises(StepFailed, match="'one', which isn't the current one"):
        first.send("more")


def test_a_chat_is_observed_with_what_the_driver_said(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    chat = start().chat("one", "agents", "first")
    assert chat.id is not None
    assert not chat.blocked
    assert _observed(ws) == [
        ChatObservation(
            kind="chat",
            name="one",
            id=chat.id,
            window="agents",
            model="Grok 4.7 High",
            blocked=False,
        )
    ]


def test_a_used_name_is_refused(start: StartSession) -> None:
    session = start()
    session.chat("one", "agents", "first")
    with pytest.raises(StepFailed, match="already have a chat or a look named 'one'"):
        session.chat("one", "agents", "second")


def test_a_chat_names_one_of_the_definition_s_models(grok_vm: GrokVm, start: StartSession) -> None:
    session = start(models=(("A",), ("B", "B Fast")))
    with pytest.raises(StepFailed, match="each chat must name one"):
        session.chat("one", "agents", "first")
    with pytest.raises(StepFailed, match="don't include C"):
        session.chat("one", "agents", "first", model=("C",))

    session.chat("one", "agents", "first", model=("B", "B Fast"))
    (command,) = grok_vm.commands("app", "new-chat")
    assert [command[i + 1] for i, arg in enumerate(command) if arg == "--model"] == ["B", "B Fast"]


@pytest.mark.parametrize("window", ["agents", "editor"])
def test_a_blocked_first_message_starts_no_current_chat(
    grok_vm: GrokVm, start: StartSession, ws: Path, window: Window
) -> None:
    grok_vm.configure(sends=[{"blocked": True}])
    session = start()
    chat = session.chat("one", window, "first", may_be_blocked=True)

    assert chat.blocked
    assert (chat.id is None) == (window == "agents")
    (seen,) = _observed(ws)
    assert isinstance(seen, ChatObservation)
    assert (seen.blocked, seen.id) == (True, chat.id)
    with pytest.raises(StepFailed, match="isn't the current one"):
        chat.send("more")
    with pytest.raises(StepFailed, match="isn't the current one"):
        chat.reply()


def test_a_chat_the_app_never_opened_can_t_be_reopened(
    grok_vm: GrokVm, start: StartSession
) -> None:
    grok_vm.configure(sends=[{"blocked": True}])
    chat = start().chat("one", "agents", "first", may_be_blocked=True)
    with pytest.raises(StepFailed, match="which the app never opened"):
        chat.reopen()


def test_the_first_editor_chat_opens_the_window_and_checks_its_plugins(
    grok_vm: GrokVm, start: StartSession
) -> None:
    session = start()
    session.chat("one", "editor", "first")
    session.chat("two", "editor", "second")
    assert [command[1] for command in grok_vm.commands("app")] == [
        "open-project",
        "plugins",
        "new-chat",
        "new-chat",
    ]
    (opened,) = grok_vm.commands("app", "open-project")
    assert opened[2:] == [session._setup.guest.project, "--window", "editor"]


def test_a_foreign_plugin_in_an_editor_window_ends_the_list_before_the_send(
    grok_vm: GrokVm, start: StartSession
) -> None:
    grok_vm.configure(plugins=[[{"name": "tw", "folder": "/Users/admin/tw", "loaded": True}]])
    with pytest.raises(ListEnded):
        start().chat("one", "editor", "first")
    assert grok_vm.commands("app", "new-chat") == []


def test_send_needs_the_current_chat(grok_vm: GrokVm, start: StartSession, ws: Path) -> None:
    session = start()
    first = session.chat("one", "agents", "first")
    second = session.chat("two", "agents", "second")
    with pytest.raises(StepFailed, match="can't send a message in the chat 'one'"):
        first.send("more")
    second.send("more")
    assert (ws / "prompts" / "two-2.txt").read_text(encoding="utf-8") == "more"
    assert len(grok_vm.commands("app", "send-message")) == 1


def test_a_chat_reopened_after_a_restart_is_the_current_one(
    grok_vm: GrokVm, start: StartSession
) -> None:
    session = start()
    first = session.chat("one", "agents", "first")
    session.chat("two", "agents", "second")
    session.restart_app()
    first.reopen()
    first.send("more")
    assert grok_vm.commands("app", "open-chat") == [["app", "open-chat", first.id]]
    assert [command[1] for command in grok_vm.commands("app")][-4:] == [
        "restart",
        "plugins",
        "open-chat",
        "send-message",
    ]


def test_a_reply_notes_what_the_agent_said_and_what_it_didn_t(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    grok_vm.configure(sends=[{"reply": f"It said {SOUGHT}.\nDone."}])
    chat = start().chat("one", "agents", "first")
    assert chat.reply((SOUGHT, "HERON-7")) == f"It said {SOUGHT}.\nDone."
    assert _sightings(ws) == [
        SightingObservation(kind="sighting", at="one", text=SOUGHT, said=True),
        SightingObservation(kind="sighting", at="one", text="HERON-7", said=False),
    ]
    run = AppRun[Line]((), tuple(_observed(ws)))
    assert run.said("one", SOUGHT) is True
    assert run.said("one", "HERON-7") is False
    assert run.said("one", "another") is None
    assert run.shown("one", SOUGHT) is None


def _look(
    grok_vm: GrokVm,
    start: StartSession,
    window: Window,
    screen: list[dict[str, str]],
    *,
    reply: str = "Done.",
    read: bool = True,
    blocked: bool = False,
) -> None:
    """One chat, then one look for `SOUGHT` over <screen>, on which the anchor shows."""
    grok_vm.configure(
        texts=[[_text("app", ANCHOR), *screen]], sends=[{"reply": reply, "blocked": blocked}]
    )
    session = start()
    chat = session.chat("one", window, "first", may_be_blocked=blocked)
    if read:
        chat.reply()
    session.look("after", (SOUGHT,), ANCHOR)


@pytest.mark.parametrize("window", ["agents", "editor"])
@pytest.mark.parametrize(
    ("screen", "said", "shown"),
    [
        ([_text("app", f"a {SOUGHT} b")], False, True),
        ([_text("app", SOUGHT), _text("unknown", SOUGHT)], False, True),
        ([_text("app", SOUGHT), _text("agent", SOUGHT)], True, True),
        ([_text("agent", SOUGHT)], True, False),
        ([_text("user", SOUGHT)], False, False),
        ([], False, False),
    ],
    ids=["app", "app and unknown", "app and agent", "agent only", "user only", "nowhere"],
)
def test_a_look_that_can_tell_who_wrote_the_text(
    grok_vm: GrokVm,
    start: StartSession,
    ws: Path,
    window: Window,
    screen: list[dict[str, str]],
    said: bool,
    shown: bool,
) -> None:
    _look(grok_vm, start, window, screen)
    assert _sightings(ws) == [
        SightingObservation(kind="sighting", at="after", text=SOUGHT, said=said, shown=shown)
    ]
    assert AppRun[Line]((), tuple(_observed(ws))).shown("after", SOUGHT) is shown


def test_an_unknown_writer_fails_a_look_in_the_agents_window(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    with pytest.raises(StepFailed, match="only where the driver can't say who wrote it"):
        _look(grok_vm, start, "agents", [_text("unknown", SOUGHT)])
    # What the look read is kept, so that a person can check it.
    saved = (ws / "looks" / "after.jsonl").read_text(encoding="utf-8").splitlines()
    assert [json.loads(line) for line in saved] == [_text("app", ANCHOR), _text("unknown", SOUGHT)]
    assert len(grok_vm.commands("app", "screen")) == 1
    assert _sightings(ws) == []


def test_an_unknown_writer_in_an_editor_window_is_the_app_when_the_agent_didn_t_say_it(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    _look(grok_vm, start, "editor", [_text("unknown", SOUGHT)])
    (seen,) = _sightings(ws)
    assert (seen.said, seen.shown) == (False, True)


@pytest.mark.parametrize(
    ("screen", "reply", "read", "why"),
    [
        ([_text("unknown", SOUGHT)], SOUGHT, True, "the agent said it too"),
        (
            [_text("unknown", SOUGHT), _text("agent", SOUGHT)],
            "Done.",
            True,
            "the agent said it too",
        ),
        ([_text("unknown", SOUGHT)], "Done.", False, "the chat has a reply that wasn't read"),
    ],
    ids=["said in a reply", "said on screen", "reply unread"],
)
def test_an_unknown_writer_fails_a_look_in_an_editor_window_when_it_may_be_the_agent(
    grok_vm: GrokVm,
    start: StartSession,
    screen: list[dict[str, str]],
    reply: str,
    read: bool,
    why: str,
) -> None:
    with pytest.raises(StepFailed, match=why):
        _look(grok_vm, start, "editor", screen, reply=reply, read=read)


@pytest.mark.parametrize("window", ["agents", "editor"])
def test_a_look_after_a_blocked_first_message_reads_the_window_it_was_sent_in(
    grok_vm: GrokVm, start: StartSession, ws: Path, window: Window
) -> None:
    writer = "app" if window == "agents" else "unknown"
    _look(grok_vm, start, window, [_text(writer, SOUGHT)], read=False, blocked=True)
    assert {command[3] for command in grok_vm.commands("app", "texts")} == {window}
    (seen,) = _sightings(ws)
    assert (seen.said, seen.shown) == (False, True)


@pytest.mark.parametrize("read", ["first", "second"])
def test_a_look_in_an_editor_window_needs_every_reply_read(
    grok_vm: GrokVm, start: StartSession, read: str
) -> None:
    grok_vm.configure(texts=[[_text("unknown", f"{ANCHOR} {SOUGHT}")]])
    session = start()
    chat = session.chat("one", "editor", "first")
    if read == "first":
        chat.reply()
    chat.send("more")
    if read == "second":
        chat.reply()
    with pytest.raises(StepFailed, match="has a reply that wasn't read"):
        session.look("after", (SOUGHT,), ANCHOR)


@pytest.mark.parametrize("window", ["agents", "editor"])
@pytest.mark.parametrize(
    ("screen", "said"),
    [([_text("app", SOUGHT)], None), ([_text("app", SOUGHT), _text("agent", SOUGHT)], True)],
    ids=["not seen", "seen on screen"],
)
def test_a_look_doesn_t_say_what_an_unread_reply_leaves_open(
    grok_vm: GrokVm,
    start: StartSession,
    ws: Path,
    window: Window,
    screen: list[dict[str, str]],
    said: bool | None,
) -> None:
    _look(grok_vm, start, window, screen, read=False)
    (line,) = (ws / "session.jsonl").read_text(encoding="utf-8").splitlines()[1:]
    assert ("said" in json.loads(line)) == (said is not None)
    run = AppRun[Line]((), tuple(_observed(ws)))
    assert run.said("after", SOUGHT) is said
    assert run.shown("after", SOUGHT) is True


def test_a_reopened_chat_has_no_reply_until_it_is_sent_a_message(
    grok_vm: GrokVm, start: StartSession
) -> None:
    session = start()
    first = session.chat("one", "agents", "first")
    session.chat("two", "agents", "second")
    first.reopen()
    with pytest.raises(StepFailed, match="the last message went to another chat"):
        first.reply()
    assert grok_vm.commands("app", "wait-reply") == []

    first.send("more")
    assert first.reply() == "Done."


def test_a_failed_reopen_leaves_no_current_chat(grok_vm: GrokVm, start: StartSession) -> None:
    session = start()
    chat = session.chat("one", "agents", "first")
    chat.id = "gone"
    with pytest.raises(DriverError):
        chat.reopen()
    with pytest.raises(StepFailed, match="isn't the current one"):
        chat.send("more")


def test_a_look_whose_anchor_is_missing_fails(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    grok_vm.configure(texts=[[_text("app", SOUGHT)]])
    session = start()
    session.chat("one", "agents", "first").reply()
    with pytest.raises(StepFailed, match="did not find its anchor 'Worked for'"):
        session.look("after", (SOUGHT,), ANCHOR)
    assert (ws / "looks" / "after.jsonl").is_file()
    assert _sightings(ws) == []


def test_a_look_waits_for_the_app_s_text_though_the_agent_s_is_there(
    grok_vm: GrokVm, start: StartSession, ws: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    first = [_text("app", ANCHOR), _text("agent", SOUGHT)]
    grok_vm.configure(texts=[first, [*first, _text("app", SOUGHT)]])
    session = start()
    # The look ends at its second read, so only a slow machine comes near this.
    monkeypatch.setattr(session_module, "_LOOK_SECONDS", 60)
    session.chat("one", "agents", "first").reply()
    session.look("after", (SOUGHT,), ANCHOR)
    (seen,) = _sightings(ws)
    assert (seen.said, seen.shown) == (True, True)
    assert len(grok_vm.commands("app", "texts")) == 2


def test_a_look_needs_a_chat(start: StartSession) -> None:
    with pytest.raises(StepFailed, match="has no chat to look at"):
        start().look("after", (SOUGHT,), ANCHOR)


def test_a_text_that_a_prompt_holds_is_never_sought(grok_vm: GrokVm, start: StartSession) -> None:
    session = start()
    chat = session.chat("one", "agents", f"Say {SOUGHT}")
    for seek in (
        lambda: session.look("after", (SOUGHT,), ANCHOR),
        lambda: session.look("after", (), SOUGHT),
        lambda: chat.reply((SOUGHT,)),
    ):
        with pytest.raises(StepFailed, match="which a prompt holds"):
            seek()
    assert grok_vm.commands("app", "texts") == []
    assert grok_vm.commands("app", "wait-reply") == []


def test_install_copies_a_capture_fixture_and_its_plugin_is_accepted(
    grok_vm: GrokVm, start: StartSession, ws: Path
) -> None:
    folder = "/Users/admin/.cursor/plugins/local/probe-one"
    plugin = ws / "capture" / "home" / "plugin"
    plugin.mkdir(parents=True)
    (plugin / "hooks.json").write_text('{"command": "/Users/admin/x/dump-hook.sh"}')
    ours = {"name": "probe-one", "folder": folder, "loaded": True}
    inside = {"name": "nested", "folder": f"{folder}/nested", "loaded": True}
    not_loaded = {"name": "broken", "folder": None, "loaded": False}
    beside = {"name": "beside", "folder": f"{folder}-2", "loaded": True}
    unplaced = {"name": "unplaced", "folder": None, "loaded": True}
    grok_vm.configure(plugins=[[ours, inside, not_loaded], [ours, beside, unplaced]])
    session = start()

    assert session.install("home/plugin", ".cursor/plugins/local/probe-one") == folder
    installed = grok_vm.on_host(folder) / "hooks.json"
    assert installed.read_text() == '{"command": "/Users/admin/x/dump-hook.sh"}'

    session.restart_app()
    with pytest.raises(ListEnded, match="didn't install: beside, unplaced"):
        session.check_plugins()


@pytest.mark.parametrize(
    ("source", "destination", "problem"),
    [
        ("missing.json", ".cursor/mcp.json", "nothing to install"),
        ("../run.json", ".cursor/mcp.json", "the source '../run.json' must be a relative path"),
        ("/etc/hosts", ".cursor/mcp.json", "the source '/etc/hosts' must be a relative path"),
        ("mcp.json", "../other/mcp.json", "the destination '../other/mcp.json' must be"),
        ("mcp.json", "", "the destination '' must be"),
        ("mcp.json", "taken.json", "which exists in the VM"),
    ],
)
def test_install_refuses(
    grok_vm: GrokVm, start: StartSession, ws: Path, source: str, destination: str, problem: str
) -> None:
    (ws / "run.json").write_text("{}")
    (ws / "capture" / "mcp.json").write_text("{}")
    grok_vm.on_host("/Users/admin/taken.json").write_text("{}")
    session = start()
    with pytest.raises(StepFailed) as exc:
        session.install(source, destination)
    assert problem in str(exc.value)
    assert grok_vm.commands("run", "put") == []


def test_settle_waits_for_a_late_line(grok_vm: GrokVm, start: StartSession) -> None:
    grok_vm.configure(
        sends=[{"lines": [{"event": "a"}], "later": ["", "", '{"event": "b"}\n', ""]}]
    )
    session = start()
    session.chat("one", "agents", "first")
    session.settle(1)
    payloads = grok_vm.on_host(session._setup.guest.payloads)
    assert payloads.read_text().count("\n") == 2


def test_settle_counts_again_from_a_line_that_lands_while_it_waits(
    grok_vm: GrokVm, start: StartSession
) -> None:
    session = start()
    payloads = grok_vm.on_host(session._setup.guest.payloads)
    payloads.parent.mkdir(parents=True)
    landed: list[float] = []

    def add_line() -> None:
        payloads.write_text('{"event": "a"}\n')
        landed.append(time.monotonic())

    late = threading.Timer(1, add_line)
    late.start()
    session.settle(2, timeout=60)
    settled = time.monotonic()
    late.join()
    assert settled - landed[0] >= 2


def test_settle_fails_at_its_timeout(start: StartSession) -> None:
    with pytest.raises(StepFailed, match="did not stay unchanged for 5s in 0s"):
        start().settle(5, timeout=0)


def test_wait_until_reads_the_lines_and_the_observations(
    grok_vm: GrokVm, start: StartSession
) -> None:
    grok_vm.configure(
        sends=[{"lines": [{"event": "a"}, {"unparsed": "x"}, {"other": 1}], "later": ["", "{}\n"]}]
    )
    session = start()
    session.chat("one", "agents", "first")
    runs: list[AppRun[Line]] = []

    def condition(run: AppRun[Line]) -> bool:
        runs.append(run)
        return _events(run) == ["a"] and run.chat("one").window == "agents"

    session.wait_until(condition)
    (run,) = runs
    # The line that the model doesn't recognize is left out.
    assert run.lines[1:] == (Unparsed("x"),)
    with pytest.raises(GateFailure, match="no chat named 'two'"):
        run.chat("two")


def test_wait_until_ignores_an_unfinished_last_line(grok_vm: GrokVm, start: StartSession) -> None:
    grok_vm.configure(
        sends=[{"lines": [{"event": "a"}], "later": ['{"event": "b', 'c"}\n{"ev', 'ent": "d"}\n']}]
    )
    session = start()
    session.chat("one", "agents", "first")
    seen: list[list[str]] = []

    def condition(run: AppRun[Line]) -> bool:
        seen.append(_events(run))
        return len(seen) == 3

    session.wait_until(condition)
    assert seen == [["a"], ["a", "bc"], ["a", "bc", "d"]]


def test_wait_until_fails_at_its_timeout(start: StartSession) -> None:
    with pytest.raises(StepFailed, match="did not meet the steps' condition in 0s"):
        start().wait_until(lambda run: bool(run.lines), timeout=0)


def test_wait_until_says_which_lines_it_couldn_t_read(grok_vm: GrokVm, start: StartSession) -> None:
    grok_vm.configure(sends=[{"lines": [{"event": "a"}, {"other": 1}]}])
    session = start()
    session.chat("one", "agents", "first")
    with pytest.raises(StepFailed) as exc:
        session.wait_until(lambda run: False, timeout=0)
    assert exc.value.lines[1:] == (
        "the payload model does not recognize line 2: event: Field required",
    )


@pytest.mark.parametrize("on", [True, False])
def test_the_imports_setting_is_set_read_back_and_observed(
    grok_vm: GrokVm, start: StartSession, ws: Path, on: bool
) -> None:
    grok_vm.configure(imports=not on)
    start().set_third_party_imports(on=on)
    assert _observed(ws) == [
        SettingObservation(kind="setting", setting="third-party-imports", on=on)
    ]
    assert [command[1] for command in grok_vm.commands("app")] == ["set-imports", "plugins"]


def test_a_setting_that_didn_t_change_fails(grok_vm: GrokVm, start: StartSession, ws: Path) -> None:
    grok_vm.configure(imports=True, imports_stuck=True)
    with pytest.raises(StepFailed, match="reads on after it was turned off"):
        start().set_third_party_imports(on=False)
    assert _observed(ws) == []


@pytest.mark.parametrize("on", [True, False])
def test_reading_the_imports_setting_changes_nothing(
    grok_vm: GrokVm, start: StartSession, ws: Path, on: bool
) -> None:
    grok_vm.configure(imports=on)
    session = start()
    assert session.imports_on() is on
    assert session.imports_on() is on
    assert (
        _observed(ws)
        == [SettingObservation(kind="setting", setting="third-party-imports", on=on)] * 2
    )
    assert grok_vm.commands("app") == [["app", "set-imports"]] * 2


@pytest.mark.parametrize(
    ("ability", "operation"),
    [
        (
            DriverAbility.ALLOW_BLOCKED,
            lambda s: s.chat("two", "agents", "second", may_be_blocked=True),
        ),
        (DriverAbility.TEXTS, lambda s: s.look("after", (SOUGHT,), ANCHOR)),
        (DriverAbility.OPEN_CHAT, lambda s: s._current.reopen()),
        (DriverAbility.SET_IMPORTS, lambda s: s.set_third_party_imports(on=True)),
        (DriverAbility.SET_IMPORTS, lambda s: s.imports_on()),
    ],
    ids=["a chat that may be blocked", "look", "reopen", "set imports", "read imports"],
)
def test_an_operation_whose_ability_is_not_listed_is_refused(
    grok_vm: GrokVm, start: StartSession, ability: DriverAbility, operation: Callable[[Any], object]
) -> None:
    session = start(needs=[other for other in DriverAbility if other != ability])
    session.chat("one", "agents", "first")
    before = len(grok_vm.commands())
    with pytest.raises(StepFailed, match=f"needs the driver ability {ability}"):
        operation(session)
    assert len(grok_vm.commands()) == before


def test_observation_texts_holds_every_key_and_fixed_value() -> None:
    assert tuple(sorted(OBSERVATION_TEXTS)) == OBSERVATION_TEXTS
    assert {
        *("chat", "setting", "sighting", "agents", "editor", "third-party-imports"),
        *("kind", "name", "id", "window", "model", "blocked", "on", "at", "text", "said", "shown"),
    } == set(OBSERVATION_TEXTS)
