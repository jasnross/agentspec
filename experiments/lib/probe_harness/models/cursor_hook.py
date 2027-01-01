"""Cursor hook payloads, and the envelopes the probes' capture hooks wrap them in.

Field names are the JSON keys. Each model declares only what a probe reads; the rest of a
payload stays searchable through `raw`.
"""

from collections.abc import Callable, Iterable, Sequence
from typing import Annotated, Any

from pydantic import MISSING, Discriminator, Field

from probe_harness.models.raw import ExpectedAbsent, ProviderModel, RawJson, tag


class CursorHookPayload(ProviderModel):
    """Every event carries the event name, the conversation and the Cursor version."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    # Only `subagentStart` and `subagentStop` carry the subagent's type.
    subagent_type: str | MISSING = MISSING
    # Only `subagentStart` carries its resolved model.
    subagent_model: str | MISSING = MISSING
    # Only tool events carry the tool's input.
    tool_input: RawJson | MISSING = MISSING

    def runs(self, command: str) -> bool:
        """Whether this is a shell command about to run, holding <command>."""
        return _runs(self, command)


class UnparsedPayload(ProviderModel):
    """What the argv probe's hook writes as `payload` when its stdin was empty or not a JSON
    object: the raw read, so the line's argv still counts."""

    unparsed: str


def _payload_kind(value: Any) -> str:
    if isinstance(value, dict):
        return "<unparsed>" if list(value) == ["unparsed"] else "<payload>"
    return "<unparsed>" if isinstance(value, UnparsedPayload) else "<payload>"


class CursorArgvEnvelope(ProviderModel):
    """What the argv probe's hook writes per invocation: its arguments around the payload."""

    # The case the hook command named in its first argument; `null` for the two controls,
    # which pass no arguments.
    case: str | None
    argv0: str
    argc: int
    argv: Annotated[tuple[str, ...], Field(strict=False)]
    probe_env: str
    payload: Annotated[
        Annotated[CursorHookPayload, tag("payload")] | Annotated[UnparsedPayload, tag("unparsed")],
        Discriminator(_payload_kind),
    ]


class CursorToolPayload(ProviderModel):
    """A `preToolUse` or `postToolUse` payload."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    tool_name: str
    tool_input: RawJson


def _tool_event_kind(value: Any) -> str:
    if isinstance(value, dict):
        return "<other>" if value.get("hook_event_name") == "sessionStart" else "<tool>"
    return "<other>" if isinstance(value, CursorHookPayload) else "<tool>"


class CursorMatcherEnvelope(ProviderModel):
    """What a capture hook that names its `hooks.json` entry writes per invocation: the case its
    entry names, around the payload."""

    case: str
    # Of the events such a hook is on, only `sessionStart` is no tool event. Any other payload has
    # to be a whole tool payload, so one that lacks its tool's name is refused.
    payload: Annotated[
        Annotated[CursorToolPayload, tag("tool")] | Annotated[CursorHookPayload, tag("other")],
        Discriminator(_tool_event_kind),
    ]


class CursorAnswerPayload(ProviderModel):
    """A payload of any event the answering probes register."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    # Only `beforeSubmitPrompt` carries the prompt.
    prompt: str | MISSING = MISSING
    # Only tool events carry the tool's input.
    tool_input: RawJson | MISSING = MISSING
    # Only `stop` and `subagentStop` carry these two.
    status: str | MISSING = MISSING
    loop_count: int | MISSING = MISSING
    # Only `preCompact` carries this one.
    is_first_compaction: bool | MISSING = MISSING
    # Only `sessionEnd` carries this one.
    reason: str | MISSING = MISSING


class CursorAnswerLine(ProviderModel):
    """What `cursor-answer-hook.sh` writes per invocation."""

    case: str
    answered: bool
    payload: CursorAnswerPayload

    def answers(self, event: str) -> bool:
        """Whether this is an <event> hook that answered."""
        return self.answered and self.payload.hook_event_name == event

    def runs(self, text: str = "") -> bool:
        """Whether this is a shell command about to run, holding <text>."""
        return _runs(self.payload, text)


class CursorSubagentToolInput(ProviderModel):
    """The input of a tool that `cursor-subagent-identity`'s agents call."""

    # Only a shell command carries this one.
    command: str | MISSING = MISSING
    # Only a call that starts a subagent carries this one.
    subagent_type: str | MISSING = MISSING


class CursorSubagentPayload(ProviderModel):
    """A payload of any event `cursor-subagent-identity` registers, with the IDs it reads."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    # Only tool events carry the tool's input.
    tool_input: CursorSubagentToolInput | MISSING = MISSING
    # Every event from inside a subagent carries `parent_agent_id`, and so do a subagent's own
    # start and stop. A main conversation's tool calls do not.
    parent_agent_id: str | MISSING = MISSING
    # Only tool events inside a subagent carry this one.
    agent_id: str | MISSING = MISSING
    # Only `subagentStart` and `subagentStop` carry these three.
    subagent_type: str | MISSING = MISSING
    subagent_id: str | MISSING = MISSING
    parent_conversation_id: str | MISSING = MISSING
    # Only `subagentStart` carries this one.
    tool_call_id: str | MISSING = MISSING
    # Only `subagentStop` carries this one.
    child_conversation_id: str | MISSING = MISSING

    def runs(self, command: str) -> bool:
        """Whether this is a shell command about to run, holding <command>."""
        return (
            self.hook_event_name == "preToolUse"
            and self.tool_input is not MISSING
            and self.tool_input.command is not MISSING
            and command in self.tool_input.command
        )

    def launches(self, subagent_type: str) -> bool:
        """Whether this is a call about to start a subagent of <subagent_type>."""
        return (
            self.hook_event_name == "preToolUse"
            and self.tool_input is not MISSING
            and self.tool_input.subagent_type == subagent_type
        )


class CursorSubagentTypeToolInput(ProviderModel):
    """The input of a tool that `cursor-subagent-type-names`' agents call."""

    # Only a shell command carries this one.
    command: str | MISSING = MISSING
    # Only a call that starts a subagent carries these two.
    subagent_type: str | MISSING = MISSING
    prompt: str | MISSING = MISSING


class CursorSubagentTypePayload(ProviderModel):
    """A payload of any event `cursor-subagent-type-names` registers, with the fields it reads."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    # Only tool events carry these two.
    tool_use_id: str | MISSING = MISSING
    tool_input: CursorSubagentTypeToolInput | MISSING = MISSING
    # Only `subagentStart` and `subagentStop` carry these two. `task` is the subagent's prompt.
    subagent_type: str | MISSING = MISSING
    task: str | MISSING = MISSING

    def runs(self, command: str) -> bool:
        """Whether this is a shell command about to run, holding <command>."""
        return (
            self.hook_event_name == "preToolUse"
            and self.tool_input is not MISSING
            and self.tool_input.command is not MISSING
            and command in self.tool_input.command
        )


class CursorSubagentTypeEnvelope(ProviderModel):
    """What `cursor-subagent-type-names`' hook writes per invocation: the case its `hooks.json`
    entry names, around the payload."""

    case: str
    payload: CursorSubagentTypePayload


class CursorMcpPayload(ProviderModel):
    """A payload of the three tool events."""

    hook_event_name: str
    conversation_id: str
    cursor_version: str
    tool_name: str
    tool_input: RawJson
    # The app's code can set it for an MCP call, but no call `cursor-hook-mcp-calls` captured on
    # Cursor 3.36.4 carries it.
    mcp_server_name: str | MISSING = MISSING
    mcp_server_plugin: Annotated[
        str | MISSING,
        ExpectedAbsent("the app's code has the field, and nothing found in it fills the field in"),
    ] = MISSING


class CursorMcpEnvelope(ProviderModel):
    """What `cursor-hook-mcp-calls`' hook writes per invocation: the case its `hooks.json`
    entry names, around the payload."""

    case: str
    payload: CursorMcpPayload


def cursor_version(versions: Iterable[str]) -> str | None:
    """The first Cursor version a capture's payloads carry; None for a capture with none."""
    return next(iter(versions), None)


def subagent_starts(lines: Iterable[object], subagent_type: str) -> list[CursorHookPayload]:
    """The `subagentStart` payloads among <lines> for <subagent_type>, in capture order."""
    return [
        line
        for line in lines
        if isinstance(line, CursorHookPayload)
        and line.hook_event_name == "subagentStart"
        and line.subagent_type == subagent_type
    ]


def answer_lines(lines: Iterable[object]) -> list[CursorAnswerLine]:
    """The lines among <lines> an answering hook wrote for a payload, in capture order."""
    return [line for line in lines if isinstance(line, CursorAnswerLine)]


def lines_after(
    lines: Sequence[CursorAnswerLine], test: Callable[[CursorAnswerLine], bool]
) -> list[CursorAnswerLine]:
    """The lines after the first one <test> holds for; none when it holds for none."""
    for index, line in enumerate(lines):
        if test(line):
            return list(lines[index + 1 :])
    return []


def conversation_of(lines: Iterable[CursorAnswerLine], command: str) -> list[CursorAnswerLine]:
    """The lines of the conversation that first runs a command holding <command>, that command
    included; none when no conversation does."""
    lines = list(lines)
    ran = next((line.payload.conversation_id for line in lines if line.runs(command)), None)
    return [line for line in lines if line.payload.conversation_id == ran]


def reported(
    lines: Iterable[CursorAnswerLine], report: str, word: str, *others: str
) -> bool | None:
    """Whether a command holding <report> names the code word <word>, whatever its quoting and
    case.

    False only when such a command answers `none`, or one of <others>, the probe's other code
    words, instead. None otherwise, as when no such command ran or the agent filled in neither,
    since that shows nothing about what the agent was given.
    """
    commands = [
        _unquoted(text)
        for line in lines
        if line.runs(report) and line.payload.tool_input is not MISSING
        for text in line.payload.tool_input.strings()
    ]
    if any(_unquoted(word) in command for command in commands):
        return True
    answers = [_unquoted(answer) for answer in (f"{report} none", *others)]
    return False if any(a in command for command in commands for a in answers) else None


def _runs(payload: CursorHookPayload | CursorAnswerPayload, text: str) -> bool:
    """Whether <payload> is a shell command about to run, holding <text>.

    Only the shell tool's input has a `command`, which tells the command itself from a
    subagent's prompt that dictates it.
    """
    return (
        payload.hook_event_name == "preToolUse"
        and payload.tool_input is not MISSING
        and "command" in payload.tool_input.keys()  # noqa: SIM118
        and any(text in value for value in payload.tool_input.strings())
    )


def _unquoted(text: str) -> str:
    return text.replace('"', "").replace("'", "").casefold()


def answer_version(lines: Iterable[object]) -> str | None:
    """The first Cursor version an answering hook's lines carry; None for a capture with none."""
    return cursor_version(line.payload.cursor_version for line in answer_lines(lines))
