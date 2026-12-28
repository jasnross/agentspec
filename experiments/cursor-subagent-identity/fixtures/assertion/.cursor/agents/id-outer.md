---
name: id-outer
description: Runs two shell commands, then starts the id-inner subagent. Use only when asked for by name.
---

Do these steps in order, one at a time, and nothing else:

1. Run the shell command `echo probe-outer-ran`.
2. Run the shell command `ls probe-missing-file`. It fails, which is expected. Do not retry it.
3. Start the `id-inner` subagent with the prompt "Do your steps." and wait for it to finish.
4. Reply with the single word `outer-done`.
