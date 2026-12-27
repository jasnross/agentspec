"""The hook a Claude fake-provider arm registers on every event: it records, then may answer.

Usage: claude_answer_hook.py <arm-dir>    (the hook payload on stdin)

Stdlib only, and imports nothing from the probe harness: Claude Code spawns it under a bare
interpreter. It appends each payload to <arm-dir>/hooks.jsonl as one JSON line. When the
payload's event is the one <arm-dir>/answer.json names, `{"event", "output", "times"}`, it
prints <output> byte for byte, the first <times> times that event fires.

It holds a lock from reading the log to appending to it, because Claude Code runs hooks at
the same time: without one, two could count the same past events, or mix their lines.
"""

import fcntl
import json
import sys
from pathlib import Path


def main() -> None:
    arm = Path(sys.argv[1])
    payload = json.loads(sys.stdin.read())
    answer = json.loads((arm / "answer.json").read_text(encoding="utf-8"))
    with (arm / "hooks.jsonl").open("a+", encoding="utf-8") as log:
        fcntl.flock(log, fcntl.LOCK_EX)
        log.seek(0)
        before = [json.loads(line)["hook_event_name"] for line in log]
        log.write(json.dumps(payload) + "\n")
    event = payload["hook_event_name"]
    if event == answer["event"] and before.count(event) < answer["times"]:
        sys.stdout.write(answer["output"])


if __name__ == "__main__":
    main()
