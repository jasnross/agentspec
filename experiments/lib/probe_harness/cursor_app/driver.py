"""The only caller of `grok-vm.sh`, the driver that starts the VM and operates the app in it.

The driver belongs to agentconfig's grok-build-vm plugin and is found through
`PROBE_GROK_VM`. A comment at the top of `grok-vm.sh` documents every command. Each command
that fails, runs too long, or prints something unexpected raises `DriverError`.
"""

import contextlib
import os
import signal
import subprocess
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import Annotated, Any, Literal

from pydantic import MISSING, BaseModel, ConfigDict, Field

from probe_harness import json_values
from probe_harness.contract import HarnessModel, NonEmpty
from probe_harness.models.cursor_session import Window
from probe_harness.source import hash_objects

# `run start` waits up to 5 minutes for the VM, and several more for the app.
_COMMAND_SECONDS = 1200

# What a reply's own limit doesn't cover: the driver's checks before and after the wait.
_REPLY_MARGIN_SECONDS = 300

# How long a driver told to stop may take to clean up after itself. An unfinished `run start`
# stops its VM, for which the driver allows 60 seconds, and then deletes it.
_CLEAN_UP_SECONDS = 90

# `run start`'s exit code when another run, or the VM of one, is in the way.
_RUN_EXISTS = 3


class Limits(HarnessModel):
    """A number of chats and messages: a probe's most, an approval's total, or what a run used."""

    chats: Annotated[int, Field(ge=0)]
    messages: Annotated[int, Field(ge=0)]


class DriverAbility(StrEnum):
    """A command or option that not every version of the driver has."""

    ALLOW_BLOCKED = "allow-blocked"
    OPEN_CHAT = "open-chat"
    SET_IMPORTS = "set-imports"
    TEXTS = "texts"


# The texts that one line of the driver's usage holds when it has an ability.
_USAGE: dict[DriverAbility, tuple[str, ...]] = {
    DriverAbility.ALLOW_BLOCKED: ("app new-chat", "--allow-blocked"),
    DriverAbility.OPEN_CHAT: ("app open-chat",),
    DriverAbility.SET_IMPORTS: ("app set-imports",),
    DriverAbility.TEXTS: ("app texts",),
}

# The same for what every run needs.
_USAGE_OF_EVERY_RUN: tuple[tuple[str, ...], ...] = (
    ("app plugins",),
    ("app new-chat", "--model <name>..."),
)


class DriverError(Exception):
    """A driver command that gave no usable answer; a `console.Refusal`.

    The one line names the command without its other arguments, which can hold a whole
    prompt. `detail` is the driver's stderr.
    """

    def __init__(self, args: Sequence[str], problem: str, detail: tuple[str, ...] = ()) -> None:
        line = f"{' '.join(('grok-vm.sh', *args[:2]))}: {problem}"
        super().__init__(line)
        self.lines = (line,)
        self.detail = detail


class RunExists(DriverError):
    """`run start` found another run, or the VM of one, in the way."""


@dataclass(frozen=True)
class RunStatus:
    """What a run has used, and the versions the driver reports; None for one it doesn't."""

    used: Limits
    app_version: str | None
    daemon_version: str | None


@dataclass(frozen=True)
class Send:
    """A chat the driver started."""

    # None for a blocked first message in the Agents Window, which then opens no chat.
    chat: str | None
    # The one name used, of those given.
    model: str
    blocked: bool


class _Output(BaseModel):
    """What a driver command prints. Unknown keys are ignored: a newer driver may add some."""

    model_config = ConfigDict(extra="ignore", strict=True, frozen=True)


class Plugin(_Output):
    name: str
    # Its absolute path in the VM; None when no file of the plugin arrived.
    folder: str | None
    loaded: bool


class ScreenText(_Output):
    # `unknown` is anything the driver can't be sure of, such as every text in an editor window.
    writer: Literal["app", "agent", "user", "unknown"]
    text: str


class _Run(_Output):
    id: NonEmpty


class _Usage(_Output):
    chats: Annotated[int, Field(ge=0)]
    messages: Annotated[int, Field(ge=0)]


class _Status(_Output):
    usage: _Usage
    # `{"app": <version>, "daemon": {"version": <version>, …}}`, read by `_text_at`.
    versions: Any = None


class _Sent(_Output):
    chat: NonEmpty | None
    model: NonEmpty
    blocked: bool | MISSING = MISSING


@dataclass(frozen=True)
class Driver:
    """`grok-vm.sh`, at <script>. One run exists at a time, so no command names one."""

    script: Path

    @classmethod
    def from_environment(cls) -> Driver:
        """The driver that `PROBE_GROK_VM` names."""
        script = Path(os.environ.get("PROBE_GROK_VM", ""))
        if not script.is_absolute() or not script.is_file() or not os.access(script, os.X_OK):
            raise DriverError(
                (),
                "set PROBE_GROK_VM to the absolute path of grok-vm.sh, in the drive-app skill "
                "of agentconfig's grok-build-vm plugin",
            )
        return cls(script)

    def require(self, needs: Iterable[DriverAbility]) -> None:
        """Refuse a driver that lacks what every run needs, or one of <needs>, naming each."""
        wanted = [*_USAGE_OF_EVERY_RUN, *(_USAGE[need] for need in needs)]
        usage = self._usage()
        missing = [
            " with ".join(texts)
            for texts in dict.fromkeys(wanted)
            if not any(all(text in line for text in texts) for line in usage)
        ]
        if missing:
            raise DriverError((), f"this version of the driver lacks {', '.join(missing)}")

    def file_ids(self) -> dict[str, str]:
        """The git blob id of each of the driver's files, keyed by its path beneath the
        driver's folder. Raises `SourceMapError` when git fails."""
        script = self.script.resolve()
        common = script.parent / "_common"
        files = [path for path in common.rglob("*") if path.is_file() and not path.is_symlink()]
        named = {path.relative_to(script.parent).as_posix(): path for path in (script, *files)}
        names = sorted(named)
        return dict(zip(names, hash_objects([named[name] for name in names]), strict=True))

    def active_run(self) -> str | None:
        """The ID of the run that exists, whoever started it; None when there is none."""
        # Read from the driver's own record, because `run status` fails once the VM has
        # stopped, and the ID is still needed then.
        state = os.environ.get("XDG_STATE_HOME") or str(Path.home() / ".local" / "state")
        path = Path(state) / "grok-build-vm" / "run.json"
        try:
            return _Run.model_validate(json_values.loads(path.read_text(encoding="utf-8"))).id
        except FileNotFoundError:
            return None
        except (OSError, ValueError) as e:
            # `ValidationError` is a `ValueError`.
            raise DriverError((), f"the active run's record can't be read: {path}: {e}") from None

    def start(self, version: str, limits: Limits, models: Sequence[str]) -> str:
        """Start a run on app <version> and return its ID; `RunExists` when one is in the way."""
        args = (
            *("run", "start", "--master", version),
            *("--max-chats", str(limits.chats), "--max-messages", str(limits.messages)),
            *_repeated("--model", models),
        )
        return _parsed(_Run, args, self._call(*args)).id

    def status(self) -> RunStatus:
        """What the run has used. Never fails over a version: the driver closes the app when a
        run passes a limit, and the count beside the missing version still matters then."""
        args = ("run", "status")
        status = _parsed(_Status, args, self._call(*args))
        return RunStatus(
            used=Limits(chats=status.usage.chats, messages=status.usage.messages),
            app_version=_text_at(status.versions, "app"),
            daemon_version=_text_at(status.versions, "daemon", "version"),
        )

    def exec(self, *command: str, timeout: float = _COMMAND_SECONDS) -> str:
        """Run <command> in the VM, with no shell and no input, and return its stdout."""
        return self._call("run", "exec", *command, timeout=timeout)

    def put(self, source: Path, destination: str) -> None:
        """Copy a file or folder into the VM, to exactly <destination>, making its parents. It
        replaces a file and refuses an existing folder."""
        self._call("run", "put", str(source), destination)

    def get(self, source: str, destination: Path) -> None:
        """Copy a file or folder out of the VM; refuses a <destination> that exists."""
        self._call("run", "get", source, str(destination))

    def stop(self) -> Path:
        """End the run, delete its VM, and return the folder of evidence it left on this Mac."""
        return self._path_from("run", "stop")

    def open_project(self, folder: str, window: Window) -> None:
        self._call("app", "open-project", folder, "--window", window)

    def new_chat(
        self,
        window: Window,
        project: str,
        models: Sequence[str],
        prompt: Path,
        *,
        hooks: Sequence[str],
        allow_blocked: bool,
    ) -> Send:
        """Start a chat with the text of <prompt>, on the first of <models> the menu lists.

        Approves each of <hooks>, the project's hook commands. When one isn't approved in
        time, the chat was sent all the same, and the error's `detail` holds that command on a
        line of its own. A message that a hook blocks fails too, unless <allow_blocked>.
        """
        args = (
            *("app", "new-chat", "--window", window, "--project", project),
            *_repeated("--model", models),
            *("--prompt-file", str(prompt)),
            *_repeated("--approve-hook", hooks),
            *(("--allow-blocked",) if allow_blocked else ()),
        )
        sent = _parsed(_Sent, args, self._call(*args))
        if sent.blocked is MISSING and allow_blocked:
            raise DriverError(args, "didn't say whether a hook blocked the message")
        blocked = sent.blocked is True
        if sent.chat is None and not blocked:
            raise DriverError(args, "gave no ID for a chat that no hook blocked")
        return Send(sent.chat, sent.model, blocked)

    def send_message(self, prompt: Path) -> None:
        """Send the text of <prompt> in the chat last started or opened; a block fails."""
        self._call("app", "send-message", "--prompt-file", str(prompt))

    def wait_reply(self, timeout: int) -> str:
        """Everything the agent wrote since the last message, once it has finished; fails when
        it hasn't within <timeout> seconds."""
        return self._call(
            *("app", "wait-reply", "--timeout", str(timeout)),
            timeout=timeout + _REPLY_MARGIN_SECONDS,
        ).removesuffix("\n")

    def open_chat(self, chat: str) -> None:
        self._call("app", "open-chat", chat)

    def restart(self) -> None:
        self._call("app", "restart")

    def set_imports(self, *, on: bool) -> bool:
        """Set the third-party imports setting, and return the value read back."""
        return self._imports("on" if on else "off")

    def imports_on(self) -> bool:
        """The third-party imports setting; changes nothing."""
        return self._imports()

    def plugins(self) -> tuple[Plugin, ...]:
        """Every plugin the app has tried to load, once loading is over."""
        args = ("app", "plugins")
        return _parsed_lines(Plugin, args, self._call(*args))

    def texts(self, window: Window) -> tuple[ScreenText, ...]:
        """Every text <window> shows, with who wrote it."""
        args = ("app", "texts", "--window", window)
        return _parsed_lines(ScreenText, args, self._call(*args))

    def screen(self) -> Path:
        """Save a screenshot and return its path, which `stop` moves into the evidence."""
        return self._path_from("app", "screen")

    def _path_from(self, *args: str) -> Path:
        path = Path(self._call(*args).removesuffix("\n"))
        if not path.is_absolute():
            raise DriverError(args, "printed no absolute path")
        return path

    def _imports(self, *value: str) -> bool:
        args = ("app", "set-imports", *value)
        printed = self._call(*args).strip()
        if printed not in ("on", "off"):
            raise DriverError(args, f"printed {printed!r}, not on or off")
        return printed == "on"

    def _usage(self) -> tuple[str, ...]:
        """The lines of the driver's usage text, which it prints to stderr, exiting 1, when it
        is given no arguments."""
        try:
            self._call()
        except DriverError as e:
            if e.detail:
                return e.detail
            raise
        raise DriverError((), "printed no usage text when given no arguments")

    def _call(self, *args: str, timeout: float = _COMMAND_SECONDS) -> str:
        # In a process group of its own, so that ending a command also ends what it started, and
        # Ctrl-C reaches the harness alone, which still has a VM to end.
        try:
            process = subprocess.Popen(
                [str(self.script), *args],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                start_new_session=True,
            )
        except OSError as e:
            raise DriverError(args, f"could not be run: {e}") from None
        try:
            out, err = process.communicate(timeout=timeout)
        except BaseException as e:
            _end_group(process)
            if isinstance(e, subprocess.TimeoutExpired):
                raise DriverError(args, f"did not finish within {timeout:.0f}s") from None
            raise
        if process.returncode != 0:
            exists = args[:2] == ("run", "start") and process.returncode == _RUN_EXISTS
            kind = RunExists if exists else DriverError
            raise kind(args, f"exited {process.returncode}", detail=tuple(err.splitlines()))
        return out


def _end_group(process: subprocess.Popen[str]) -> None:
    """End a command and everything it started, giving it time to clean up after itself."""
    try:
        _signal_group(process, signal.SIGTERM)
        # Reads on as well as waits, since a command that can't write can't finish.
        with contextlib.suppress(subprocess.TimeoutExpired):
            process.communicate(timeout=_CLEAN_UP_SECONDS)
    finally:
        _signal_group(process, signal.SIGKILL)
        process.wait()
        for stream in (process.stdout, process.stderr):
            if stream is not None:
                stream.close()


def _signal_group(process: subprocess.Popen[str], sent: signal.Signals) -> None:
    # The group's ID is the command's own process ID. macOS refuses to signal a group whose
    # processes have all ended, rather than finding none.
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(process.pid, sent)


def _text_at(value: Any, *keys: str) -> str | None:
    """The text at <keys> in nested JSON objects; None when there is none."""
    for key in keys:
        value = value.get(key) if isinstance(value, dict) else None
    return value if isinstance(value, str) else None


def _repeated(option: str, values: Iterable[str]) -> tuple[str, ...]:
    return tuple(part for value in values for part in (option, value))


def _parsed[T: _Output](output: type[T], args: Sequence[str], text: str) -> T:
    try:
        return output.model_validate(json_values.loads(text))
    except ValueError as e:
        # `ValidationError` is a `ValueError`.
        detail = tuple(str(e).splitlines())
        raise DriverError(args, "printed something it doesn't document", detail) from None


def _parsed_lines[T: _Output](output: type[T], args: Sequence[str], text: str) -> tuple[T, ...]:
    # Not `splitlines`, which also splits at characters a JSON string may hold as they are.
    return tuple(_parsed(output, args, line) for line in text.split("\n") if line.strip())
