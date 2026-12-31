"""The operations a VM probe's steps call. Each acts on the app through the driver.

An operation that can't do what it says raises, which ends the try without a result:
`StepFailed` for a rule of the session, `DriverError` for a driver command. `ListEnded` ends
the whole list of approved probes, because each later one would meet the same problem.

Each observation goes to `<ws>/session.jsonl` as it happens, so a run that is cut off still
shows how far it got.
"""

import time
from collections import Counter
from collections.abc import Callable, Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any

from pydantic import MISSING

from probe_harness import json_values
from probe_harness.capture import (
    CAPTURE_DIR,
    Unrecognized,
    finished_text,
    parse_lines,
    recognized,
)
from probe_harness.cursor_app.driver import Driver, DriverAbility, DriverError, ScreenText
from probe_harness.models.cursor_session import (
    AppRun,
    ChatObservation,
    Observation,
    SettingObservation,
    SightingObservation,
    Window,
)
from probe_harness.models.raw import ProviderModel
from probe_harness.workspace import GUEST_HOME, GUEST_WORKSPACE_ROOT

# The menu's names for the models one kind of chat may use, in the order they are tried.
type ModelNames = tuple[str, ...]

_POLL_SECONDS = 2.0

# How long a look waits for its texts to appear.
_LOOK_SECONDS = 10.0

# How long one read of the capture may take, so that a VM that stops answering can't hold a
# wait far past its own limit.
_READ_SECONDS = 120.0


class StepFailed(Exception):
    """A step that couldn't be carried out, so the try gives no result; a `console.Refusal`."""

    def __init__(self, *lines: str, detail: tuple[str, ...] = ()) -> None:
        super().__init__("\n".join(lines))
        self.lines = lines
        self.detail = detail


class HookNotApproved(StepFailed):
    """The app still held <commands> back once their chat had been sent.

    The chat ran without them. The next chat in that window names them again, so steps may
    catch this and start another.
    """

    def __init__(self, commands: tuple[str, ...], detail: tuple[str, ...]) -> None:
        super().__init__(
            "these hook commands were not approved in time:",
            *(f"  {command}" for command in commands),
            detail=detail,
        )
        self.commands = commands


class ListEnded(Exception):
    """A problem that every later probe of the list would meet too; a `console.Refusal`."""

    def __init__(self, *lines: str, detail: tuple[str, ...] = ()) -> None:
        super().__init__("\n".join(lines))
        self.lines = lines
        self.detail = detail


@dataclass(frozen=True)
class GuestWorkspace:
    """Where one run's files are in the VM."""

    root: str

    @classmethod
    def of(cls, package: str, ws: Path) -> GuestWorkspace:
        return cls(f"{GUEST_WORKSPACE_ROOT}/{package}/{ws.name}")

    @property
    def project(self) -> str:
        return f"{self.root}/project"

    @property
    def capture(self) -> str:
        return f"{self.root}/{CAPTURE_DIR}"

    @property
    def stubs(self) -> str:
        return f"{self.root}/stubs"

    @property
    def payloads(self) -> str:
        return f"{self.capture}/payloads.jsonl"


@dataclass(frozen=True)
class SessionSetup[P: ProviderModel]:
    """What a session needs to know about its run."""

    driver: Driver
    ws: Path
    guest: GuestWorkspace
    # The model one capture line is parsed against.
    payload: type[P]
    # For each kind of chat, the names it may use.
    models: tuple[ModelNames, ...]
    needs: tuple[DriverAbility, ...]
    # Every command of the project's hooks, each once.
    hook_commands: tuple[str, ...]


class Session[P: ProviderModel]:
    """One run of the app, as a probe's steps act on it.

    The current chat is the one last started or reopened. There is none after a chat whose
    first message was blocked, or one that failed to start.
    """

    def __init__(self, setup: SessionSetup[P]) -> None:
        self._setup = setup
        self._observations: list[Observation] = []
        self._current: Chat | None = None
        # The chat a look reads: the current one, or one whose first message was blocked.
        self._on_screen: Chat | None = None
        # The chat of the last message sent, whose reply is the one the driver waits for.
        self._last_sent: Chat | None = None
        self._editor_opened = False
        self._unapproved: dict[Window, tuple[str, ...]] = {
            "agents": setup.hook_commands,
            "editor": setup.hook_commands,
        }
        self._prompts: list[str] = []
        self._prompt_files: Counter[str] = Counter()
        # The names of chats and looks. A sighting says where it was made by one of them.
        self._names: set[str] = set()
        self._installed: list[PurePosixPath] = []

    def chat(
        self,
        name: str,
        window: Window,
        prompt: str,
        *,
        model: ModelNames | None = None,
        may_be_blocked: bool = False,
    ) -> Chat:
        """Start a chat in <window> and make it the current one.

        <model> is one of the definition's `models`, and may be left out when it has only one.
        The first chat in a window also approves the project's hook commands there, and raises
        `HookNotApproved` when the app didn't ask about one in time; the message was sent all
        the same. A message that a hook blocks fails the step unless <may_be_blocked>. The chat
        then has `blocked` set and never becomes the current one.
        """
        if may_be_blocked:
            self._require(DriverAbility.ALLOW_BLOCKED, "a chat that may be blocked")
        models = self._model_names(model)
        self._refuse_used_name(name)
        if window == "editor" and not self._editor_opened:
            self._open_editor()
        prompt_file = self._write_prompt(name, prompt)
        # The driver drops its current chat before it sends, so a failed send leaves none.
        self._current = self._on_screen = None
        hooks = self._unapproved[window]
        try:
            sent = self._setup.driver.new_chat(
                window,
                self._setup.guest.project,
                models,
                prompt_file,
                hooks=hooks,
                allow_blocked=may_be_blocked,
            )
        except DriverError as e:
            missing = tuple(command for command in hooks if command in e.detail)
            if not missing:
                raise
            self._unapproved[window] = missing
            raise HookNotApproved(missing, e.detail) from None
        self._unapproved[window] = ()
        chat = Chat(self, name, window, sent.chat, blocked=sent.blocked)
        self._names.add(name)
        self._on_screen = self._last_sent = chat
        if not sent.blocked:
            self._current = chat
        self._observe(
            ChatObservation(
                kind="chat",
                name=name,
                id=sent.chat,
                window=window,
                model=sent.model,
                blocked=sent.blocked,
            )
        )
        return chat

    def look(self, name: str, texts: Sequence[str], anchor: str) -> None:
        """Note whether the app shows each of <texts>, and whether the agent said it.

        The second is left out for a text that the agent wasn't seen to say while the chat has a
        reply that wasn't read.

        It reads the window of the chat last started or reopened. <anchor> is a text that is on
        screen at that moment whatever the answer, so that a window that shows something else
        fails the step instead of reading as "not shown". The step also fails when the driver
        can't say who wrote a text and the agent may have. What was read is saved to
        `<ws>/looks/<name>.jsonl`, and the evidence gets a screenshot.
        """
        self._require(DriverAbility.TEXTS, "a look")
        self._refuse_prompted((*texts, anchor))
        self._refuse_used_name(name)
        chat = self._on_screen
        if chat is None:
            raise StepFailed(f"the look {name!r} has no chat to look at")
        self._names.add(name)
        screen = self._read_screen(chat.window, texts, anchor)
        saved = self._setup.ws / "looks" / f"{name}.jsonl"
        saved.parent.mkdir(exist_ok=True)
        saved.write_text(
            "".join(json_values.dumps_line(t.model_dump(mode="json")) + "\n" for t in screen),
            encoding="utf-8",
        )
        self._setup.driver.screen()
        if not any(anchor in text.text for text in screen):
            raise StepFailed(f"the look {name!r} did not find its anchor {anchor!r}; see {saved}")
        for text in dict.fromkeys(texts):
            self._observe(self._sighting(name, text, chat, screen, saved))

    def wait_until(self, condition: Callable[[AppRun[P]], bool], *, timeout: int = 300) -> None:
        """Wait until <condition> holds for the capture and the observations so far."""
        deadline = time.monotonic() + timeout
        while True:
            lines = parse_lines(self._capture_text(), self._setup.payload)
            if condition(AppRun(tuple(recognized(lines)), tuple(self._observations))):
                return
            if time.monotonic() >= deadline:
                raise StepFailed(
                    f"the capture did not meet the steps' condition in {timeout}s",
                    *(
                        f"the payload model does not recognize {line.problem}"
                        for line in lines
                        if isinstance(line, Unrecognized)
                    ),
                )
            time.sleep(_POLL_SECONDS)

    def settle(self, seconds: int, *, timeout: int = 300) -> None:
        """Wait until no hook has added a line to the capture for <seconds>."""
        deadline = time.monotonic() + timeout
        count = -1
        changed = 0.0
        while True:
            lines = self._capture_text().count("\n")
            now = time.monotonic()
            if lines != count:
                count, changed = lines, now
            elif now - changed >= seconds:
                return
            if now >= deadline:
                raise StepFailed(f"the capture did not stay unchanged for {seconds}s in {timeout}s")
            time.sleep(_POLL_SECONDS)

    def install(self, source: str, destination: str) -> str:
        """Copy <source>, a path beneath the package's `fixtures/capture/`, to <destination>
        beneath the VM's home folder, and return its absolute path there.

        A plugin copied this way is one that `check_plugins` accepts. The app loads it at its
        next start. Fails when <destination> exists.
        """
        copied = self._setup.ws / CAPTURE_DIR / _beneath(source, "source")
        target = PurePosixPath(GUEST_HOME) / _beneath(destination, "destination")
        if not copied.exists():
            raise StepFailed(f"nothing to install at fixtures/{CAPTURE_DIR}/{source}")
        found = self._setup.driver.exec(
            *("sh", "-c", 'if test -e "$1" || test -L "$1"; then echo yes; else echo no; fi'),
            *("find-destination", str(target)),
        )
        if found.strip() != "no":
            raise StepFailed(f"can't install over {target}, which exists in the VM")
        self._setup.driver.put(copied, str(target))
        self._installed.append(target)
        return str(target)

    def restart_app(self) -> None:
        """Quit the app and open it again. It then shows the chat it showed before."""
        self._setup.driver.restart()
        self.check_plugins()

    def set_third_party_imports(self, *, on: bool) -> None:
        """Set whether the app takes hooks, skills and rules from other tools' folders."""
        self._require(DriverAbility.SET_IMPORTS, "setting the third-party imports")
        read_back = self._setup.driver.set_imports(on=on)
        if read_back != on:
            raise StepFailed(
                f"the third-party imports setting reads {_switch(read_back)} after it was turned "
                f"{_switch(on)}"
            )
        self._observe_imports(read_back)
        self.check_plugins()

    def imports_on(self) -> bool:
        """Whether the third-party imports setting is on; changes nothing."""
        self._require(DriverAbility.SET_IMPORTS, "reading the third-party imports")
        on = self._setup.driver.imports_on()
        self._observe_imports(on)
        return on

    def check_plugins(self) -> None:
        """Raise `ListEnded` when the app has loaded a plugin that `install` didn't put there.

        The user's account brings its plugins along, and one that loaded can change what the
        agent does. One that didn't load can't, so it is ignored.
        """
        foreign = [
            plugin.name
            for plugin in self._setup.driver.plugins()
            if plugin.loaded and not self._is_installed(plugin.folder)
        ]
        if foreign:
            raise ListEnded(
                f"the app loaded a plugin that the probe didn't install: {', '.join(foreign)}",
                "take it off the Grok account or turn it off, then run the list again.",
            )

    def _open_editor(self) -> None:
        """Open the project in an editor window, which loads plugins itself."""
        self._setup.driver.open_project(self._setup.guest.project, "editor")
        self._editor_opened = True
        self.check_plugins()

    def _send(self, chat: Chat, prompt: str) -> None:
        self._refuse_not_current(chat, "send a message in")
        # The driver returns only what follows the last message, so a reply that is still
        # unread now can't be read any more.
        chat._reply_missed = chat._reply_missed or chat._reply_unread
        chat._reply_unread = True
        self._last_sent = chat
        self._setup.driver.send_message(self._write_prompt(chat.name, prompt))

    def _reply(self, chat: Chat, texts: Sequence[str], timeout: int) -> str:
        self._refuse_not_current(chat, "wait for a reply in")
        if chat is not self._last_sent:
            raise StepFailed(
                f"can't wait for a reply in the chat {chat.name!r}: the last message went to "
                "another chat"
            )
        self._refuse_prompted(texts)
        reply = self._setup.driver.wait_reply(timeout)
        for text in dict.fromkeys(texts):
            self._observe(
                SightingObservation(kind="sighting", at=chat.name, text=text, said=text in reply)
            )
        return reply

    def _reopen(self, chat: Chat) -> None:
        self._require(DriverAbility.OPEN_CHAT, "reopening a chat")
        if chat.id is None:
            raise StepFailed(f"can't reopen the chat {chat.name!r}, which the app never opened")
        self._current = self._on_screen = None
        self._setup.driver.open_chat(chat.id)
        # The driver opens every chat there, whichever window it was started in.
        chat.window = "agents"
        self._current = self._on_screen = chat

    def _read_screen(
        self, window: Window, texts: Sequence[str], anchor: str
    ) -> tuple[ScreenText, ...]:
        """<window>'s texts, once <anchor> and every text sought are there or time is up."""
        deadline = time.monotonic() + _LOOK_SECONDS
        while True:
            screen = self._setup.driver.texts(window)
            # Only a text that shows the sought one ends the wait. The agent's own can be on
            # screen before the app's is.
            if any(anchor in text.text for text in screen) and all(
                any(sought in text.text and _shows(text, window) for text in screen)
                for sought in texts
            ):
                return screen
            if time.monotonic() >= deadline:
                return screen
            time.sleep(_POLL_SECONDS)

    def _sighting(
        self, at: str, sought: str, chat: Chat, screen: Iterable[ScreenText], saved: Path
    ) -> SightingObservation:
        """What <screen> shows of <sought>, refusing where the agent may have written it."""
        writers = {text.writer for text in screen if sought in text.text}
        said = "agent" in writers or any(sought in reply for reply in chat._replies)
        all_read = not (chat._reply_unread or chat._reply_missed)
        shown = "app" in writers
        if not shown and "unknown" in writers:
            if chat.window == "agents":
                raise StepFailed(
                    f"the look {at!r} found {sought!r} only where the driver can't say who wrote "
                    f"it; see {saved}"
                )
            if said or not all_read:
                why = "the agent said it too" if said else "the chat has a reply that wasn't read"
                raise StepFailed(
                    f"the look {at!r} can't say whether the app or the agent wrote {sought!r}: "
                    f"{why}; see {saved}"
                )
            shown = True
        return SightingObservation(
            kind="sighting",
            at=at,
            text=sought,
            said=said if said or all_read else MISSING,
            shown=shown,
        )

    def _capture_text(self) -> str:
        """The capture's finished lines so far; empty before the first hook has fired."""
        text = self._setup.driver.exec(
            *("sh", "-c", 'test ! -f "$1" || cat "$1"', "read-capture", self._setup.guest.payloads),
            timeout=_READ_SECONDS,
        )
        return finished_text(text.encode("utf-8"))

    def _model_names(self, model: ModelNames | None) -> ModelNames:
        models = self._setup.models
        if model is None:
            if len(models) != 1:
                raise StepFailed("the definition has several models, so each chat must name one")
            return models[0]
        if model not in models:
            raise StepFailed(f"the definition's models don't include {', '.join(model)}")
        return model

    def _write_prompt(self, name: str, prompt: str) -> Path:
        """Save <prompt> where the driver can read it, and count it as sent."""
        self._prompts.append(prompt)
        self._prompt_files[name] += 1
        path = self._setup.ws / "prompts" / f"{name}-{self._prompt_files[name]}.txt"
        path.parent.mkdir(exist_ok=True)
        path.write_text(prompt, encoding="utf-8")
        return path

    def _require(self, ability: DriverAbility, operation: str) -> None:
        if ability not in self._setup.needs:
            raise StepFailed(
                f"{operation} needs the driver ability {ability}, which the definition's needs "
                "don't list"
            )

    def _refuse_used_name(self, name: str) -> None:
        if name in self._names:
            raise StepFailed(f"the steps already have a chat or a look named {name!r}")

    def _refuse_not_current(self, chat: Chat, action: str) -> None:
        if chat is not self._current:
            raise StepFailed(f"can't {action} the chat {chat.name!r}, which isn't the current one")

    def _refuse_prompted(self, texts: Iterable[str]) -> None:
        """Refuse to seek a text that a prompt holds, which would be found for that alone."""
        for text in texts:
            if any(text in prompt for prompt in self._prompts):
                raise StepFailed(f"can't look for {text!r}, which a prompt holds")

    def _is_installed(self, folder: str | None) -> bool:
        return folder is not None and any(
            PurePosixPath(folder).is_relative_to(path) for path in self._installed
        )

    def _observe_imports(self, on: bool) -> None:
        self._observe(SettingObservation(kind="setting", setting="third-party-imports", on=on))

    def _observe(self, observation: Observation) -> None:
        self._observations.append(observation)
        with (self._setup.ws / "session.jsonl").open("a", encoding="utf-8") as file:
            file.write(json_values.dumps_line(observation.model_dump(mode="json")) + "\n")


class Chat:
    """A chat the steps started. `Session.chat` makes one."""

    def __init__(
        self, session: Session[Any], name: str, window: Window, id: str | None, *, blocked: bool
    ) -> None:
        self.name = name
        self.window = window
        # None when the app opened no chat, because a hook blocked its first message.
        self.id = id
        # Whether a hook blocked its first message.
        self.blocked = blocked
        self._session = session
        self._replies: list[str] = []
        self._reply_unread = not blocked
        # Whether a reply was still unread when the next message was sent.
        self._reply_missed = False

    def send(self, prompt: str) -> None:
        """Send another message, which must be in the current chat. One that a hook blocks fails
        the step."""
        self._session._send(self, prompt)

    def reply(self, texts: Sequence[str] = (), *, timeout: int = 300) -> str:
        """Wait until the agent has finished, and return what it wrote since the last message.

        Notes for each of <texts> whether the agent said it.
        """
        reply = self._session._reply(self, texts, timeout)
        self._replies.append(reply)
        self._reply_unread = False
        return reply

    def reopen(self) -> None:
        """Show the chat again and make it the current one."""
        self._session._reopen(self)


def _shows(text: ScreenText, window: Window) -> bool:
    """Whether finding a sought text in <text> can mean that the app showed it.

    In the Agents Window the driver marks as `app` only the texts it knows to be the app's own, and
    any other text of the app's is `unknown`. In an editor window every text is `unknown`.
    """
    return text.writer == "app" or (window == "editor" and text.writer == "unknown")


def _beneath(path: str, what: str) -> PurePosixPath:
    relative = PurePosixPath(path)
    if relative.is_absolute() or ".." in relative.parts or not relative.parts:
        raise StepFailed(f"the {what} {path!r} must be a relative path that stays in its folder")
    return relative


def _switch(on: bool) -> str:
    return "on" if on else "off"
