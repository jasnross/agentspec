"""A stand-in for `grok-vm.sh`: the driver's commands, with no VM and no app.

The `grok_vm` fixture installs it. Its first argument is a folder of the test's own:

    config.json   what the test wants to happen; see below
    log.jsonl     every command it got, one JSON list of arguments each
    state.json    what it remembers between commands
    guest/        what is at /Users/admin in the VM

`config.json` holds, each optional:

    usage         the lines of the usage text
    versions      `run status`'s `versions`; null leaves the key out
    stopped       whether the VM has stopped, so that `run status` and `run exec` fail
    start_exit    the exit code of `run start`
    start_hangs   whether `run start` lasts until this is taken out of the config
    stop_hangs    the same for `run stop`
    stop_fails    whether `run stop` fails, leaving the VM and the record
    plugins       a list of plugins for each `app plugins`; the last one repeats
    texts         a list of texts for each `app texts`; the last one repeats
    imports       the third-party imports setting at first
    imports_stuck whether `app set-imports on|off` changes nothing
    sends         for each message sent, in order:
        lines       the capture lines its hooks add at once
        later       text added to the capture as it is, one item before each `run exec`
        reply       what the agent answers
        blocked     whether a hook blocks it; null leaves the key out of what is printed
        unapproved  the hook commands that stay unapproved, of those the caller named. In an
                    editor window, so does one that is approved already: it shows no prompt
        uses        the chats and messages it uses, by default one of each for a new chat
        hangs       whether the agent never finishes, so that `app wait-reply` lasts as long as
                    the run does
        replaced_by the ID of a run that someone else has started in place of this one by then
        appends_to  a file on this Mac that gets one more line, such as one of the driver's own

Once a run has used more than its limits, every `app` command fails, and `run status` prints
the count with no version of the background program, as when the driver has closed the app.
"""

import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, NoReturn

GUEST_HOME = "/Users/admin"

HOME = Path(sys.argv[1])
ARGS = sys.argv[2:]
RUN_DIR = Path(os.environ["XDG_STATE_HOME"]) / "grok-build-vm"
RUN_FILE = RUN_DIR / "run.json"
# How long a reply that never comes is waited for, should a test never end its run.
HANG_SECONDS = 60
VERSIONS = {"app": "3.36.19", "daemon": {"version": "3.36.19", "commit": "f95ea83"}}


def read(path: Path, default: Any) -> Any:
    return json.loads(path.read_text(encoding="utf-8")) if path.exists() else default


CONFIG: dict[str, Any] = read(HOME / "config.json", {})
STATE: dict[str, Any] = read(HOME / "state.json", {})


def write_whole(path: Path, value: Any) -> None:
    """Rename <value> into place, as the driver does, so that no reader sees part of it."""
    unfinished = path.with_suffix(f".{os.getpid()}")
    unfinished.write_text(json.dumps(value), encoding="utf-8")
    unfinished.replace(path)


def hang_while_told(key: str) -> None:
    """Wait until the test takes <key> out of the config, for at most `HANG_SECONDS`."""
    given_up = time.monotonic() + HANG_SECONDS
    while read(HOME / "config.json", {}).get(key) and time.monotonic() < given_up:
        time.sleep(0.05)


def save_state() -> None:
    write_whole(HOME / "state.json", STATE)


def fail(*lines: str, code: int = 1) -> NoReturn:
    print("Error: " + "\n".join(lines), file=sys.stderr)
    save_state()
    raise SystemExit(code)


def usage() -> NoReturn:
    print("\n".join(CONFIG.get("usage", ["Usage: grok-vm.sh"])), file=sys.stderr)
    raise SystemExit(1)


def on_host(guest_path: str) -> str:
    return guest_path.replace(GUEST_HOME, str(HOME / "guest"))


def next_of(key: str) -> Any:
    """The next item of the config's <key>, of which the last repeats."""
    items = CONFIG.get(key, [[]])
    index = STATE.get(f"{key}_read", 0)
    STATE[f"{key}_read"] = index + 1
    return items[min(index, len(items) - 1)]


def option(name: str) -> list[str]:
    return [ARGS[i + 1] for i, arg in enumerate(ARGS[:-1]) if arg == name]


def run_record() -> dict[str, Any]:
    if not RUN_FILE.exists():
        fail("no run is active")
    record: dict[str, Any] = read(RUN_FILE, None)
    return record


def used() -> dict[str, int]:
    count: dict[str, int] = STATE.setdefault("used", {"chats": 0, "messages": 0})
    return count


def past_limits() -> bool:
    limits = run_record()["limits"]
    return any(used()[kind] > limits[kind] for kind in ("chats", "messages"))


def add_to_capture(project: str, text: str) -> None:
    capture = Path(on_host(project)).parent / "capture" / "payloads.jsonl"
    capture.parent.mkdir(parents=True, exist_ok=True)
    with capture.open("a", encoding="utf-8") as file:
        file.write(text)


def send(kind: str, window: str, project: str, chat: str | None) -> dict[str, Any]:
    """Send the next of the config's `sends`, and return the entry the driver would record."""
    index = STATE.get("sent", 0)
    STATE["sent"] = index + 1
    sends = CONFIG.get("sends", [])
    config: dict[str, Any] = sends[index] if index < len(sends) else {}
    uses = config.get("uses", {"chats": int(kind == "chat"), "messages": 1})
    for counted in ("chats", "messages"):
        used()[counted] += uses.get(counted, 0)
    blocked = config.get("blocked", False)
    if kind == "chat":
        chat = f"00000000-0000-4000-8000-{index:012d}"
        STATE.setdefault("chats", {})[chat] = {"window": window, "project": project}
    if blocked and window == "agents" and kind == "chat":
        chat = None
    if kind == "chat" or window == "editor":
        STATE["current"] = None if blocked else chat
    STATE["last"] = {**config, "chat": chat}
    STATE["later"] = {"project": project, "texts": config.get("later", [])}
    add_to_capture(project, "".join(json.dumps(v) + "\n" for v in config.get("lines", [])))
    if other := config.get("replaced_by"):
        write_whole(RUN_FILE, {**run_record(), "id": other})
    if changed := config.get("appends_to"):
        with Path(changed).open("a", encoding="utf-8") as file:
            file.write("# changed\n")
    if blocked and "--allow-blocked" not in ARGS:
        fail("a hook blocked the message")
    approved = STATE.setdefault("approved", {"agents": [], "editor": []})[window]
    unapproved = [
        hook
        for hook in option("--approve-hook")
        if hook in config.get("unapproved", []) or (window == "editor" and hook in approved)
    ]
    approved += [hook for hook in option("--approve-hook") if hook not in unapproved]
    if unapproved:
        fail("the message was sent, but these hooks were not approved:", *unapproved)
    entry = {"kind": kind, "window": window, "project": project, "chat": chat, "blocked": blocked}
    return {key: value for key, value in entry.items() if key != "blocked" or value is not None}


def run_start() -> None:
    if RUN_FILE.exists():
        fail("a run is already active", code=3)
    if code := CONFIG.get("start_exit", 0):
        fail("the run could not start", code=code)
    started = STATE.get("started", 0)
    STATE["started"] = started + 1
    record = {
        "id": f"20261231-{120000 + started}",
        "master": option("--master")[0],
        "limits": {
            "chats": int(option("--max-chats")[0]),
            "messages": int(option("--max-messages")[0]),
        },
        "models": option("--model"),
    }
    RUN_DIR.mkdir(parents=True, exist_ok=True)
    hang_while_told("start_hangs")
    write_whole(RUN_FILE, record)
    STATE["used"] = {"chats": 0, "messages": 0}
    print(json.dumps(record, indent=2))


def run_status() -> None:
    record = run_record()
    if CONFIG.get("stopped"):
        fail("the run's VM has stopped")
    versions = CONFIG.get("versions", VERSIONS)
    if versions is not None:
        record["versions"] = {**versions, "daemon": None} if past_limits() else versions
    print(json.dumps({**record, "usage": used()}, indent=2))


def run_exec() -> None:
    run_record()
    if CONFIG.get("stopped"):
        fail("the run's VM has stopped")
    later = STATE.get("later", {})
    if later.get("texts"):
        add_to_capture(later["project"], later["texts"].pop(0))
    save_state()
    raise SystemExit(subprocess.run([on_host(arg) for arg in ARGS[2:]], check=False).returncode)


def copy(source: Path, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    if source.is_dir():
        shutil.copytree(source, destination)
    else:
        shutil.copy(source, destination)


def run_put() -> None:
    run_record()
    source, destination = Path(ARGS[2]), Path(on_host(ARGS[3]))
    if not source.exists():
        fail(f"nothing to copy at {source}")
    if destination.is_dir():
        fail(f"{ARGS[3]} exists in the VM")
    copy(source, destination)
    print(ARGS[3])


def run_get() -> None:
    run_record()
    source, destination = Path(on_host(ARGS[2])), Path(ARGS[3])
    if destination.exists():
        fail(f"{destination} already exists; choose another path")
    if not source.exists():
        fail(f"could not pack {ARGS[2]} in the VM")
    copy(source, destination)
    print(destination)


def run_stop() -> None:
    evidence = RUN_DIR / "evidence" / run_record()["id"]
    hang_while_told("stop_hangs")
    if CONFIG.get("stop_fails"):
        fail("the VM could not be deleted")
    evidence.mkdir(parents=True)
    shutil.move(RUN_FILE, evidence / "run.json")
    print(evidence)


def app_open_project() -> None:
    print(ARGS[2])


def app_new_chat() -> None:
    models = option("--model")
    if not set(models) <= set(run_record()["models"]):
        fail("--model names one that run start didn't")
    if not Path(option("--prompt-file")[0]).read_text(encoding="utf-8"):
        fail("the prompt is empty")
    entry = send("chat", option("--window")[0], option("--project")[0], None)
    print(json.dumps({**entry, "model": models[0]}, indent=2))


def app_send_message() -> None:
    chat = STATE.get("current")
    if chat is None:
        fail("there is no current chat")
    known = STATE["chats"][chat]
    print(json.dumps(send("message", known["window"], known["project"], chat), indent=2))


def app_wait_reply() -> None:
    last = STATE.get("last", {})
    if last.get("blocked"):
        fail("a hook blocked the last message, so it has no reply")
    # The driver waits for the last message sent, whichever chat is open.
    if last.get("chat") != STATE.get("current"):
        fail(f"no reply finished within {option('--timeout')[0]} seconds")
    if last.get("hangs"):
        given_up = time.monotonic() + HANG_SECONDS
        while RUN_FILE.exists() and time.monotonic() < given_up:
            time.sleep(0.05)
        # Not `fail`, which would write this command's old state over a later one's.
        raise SystemExit(1)
    print(last.get("reply", "Done."))


def app_open_chat() -> None:
    if ARGS[2] not in STATE.get("chats", {}):
        fail(f"no chat {ARGS[2]} in the list")
    STATE["current"] = ARGS[2]
    print(ARGS[2])


def app_restart() -> None:
    print("restarted")


def app_set_imports() -> None:
    value = ARGS[2:]
    if value and not CONFIG.get("imports_stuck"):
        STATE["imports"] = value[0] == "on"
    print("on" if STATE.get("imports", CONFIG.get("imports", True)) else "off")


def app_plugins() -> None:
    for plugin in next_of("plugins"):
        print(json.dumps(plugin))


def app_texts() -> None:
    for text in next_of("texts"):
        print(json.dumps(text, ensure_ascii=False))


def app_screen() -> None:
    screenshot = RUN_DIR / "screenshot.png"
    screenshot.write_bytes(b"")
    print(screenshot)


COMMANDS = {
    ("run", "start"): run_start,
    ("run", "status"): run_status,
    ("run", "exec"): run_exec,
    ("run", "put"): run_put,
    ("run", "get"): run_get,
    ("run", "stop"): run_stop,
    ("app", "open-project"): app_open_project,
    ("app", "new-chat"): app_new_chat,
    ("app", "send-message"): app_send_message,
    ("app", "wait-reply"): app_wait_reply,
    ("app", "open-chat"): app_open_chat,
    ("app", "restart"): app_restart,
    ("app", "set-imports"): app_set_imports,
    ("app", "plugins"): app_plugins,
    ("app", "texts"): app_texts,
    ("app", "screen"): app_screen,
}


def main() -> None:
    with (HOME / "log.jsonl").open("a", encoding="utf-8") as log:
        log.write(json.dumps(ARGS) + "\n")
    command = COMMANDS.get((ARGS[0], ARGS[1])) if len(ARGS) >= 2 else None
    if command is None:
        usage()
    if ARGS[0] == "app" and past_limits():
        fail("the run is past its limits, so Grok Build in the VM was closed")
    command()
    save_state()


if __name__ == "__main__":
    main()
