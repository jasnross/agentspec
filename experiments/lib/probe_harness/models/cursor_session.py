"""What the steps of a VM probe observed in the app, and the run that expressions read.

An observation names the texts the steps sought, which are literals in the package's
`probe.py`, beside facts such as a chat's ID and its model. It copies nothing from the screen
or from a reply: the app shows the account holder's name, and observations go into committed
samples.
"""

from dataclasses import dataclass
from typing import Annotated, Literal, get_args

from pydantic import MISSING, Field, TypeAdapter

from probe_harness.capture import Unparsed
from probe_harness.contract import HarnessModel, NonEmpty
from probe_harness.gates import GateFailure
from probe_harness.models.raw import ProviderModel

type Window = Literal["agents", "editor"]
type SettingName = Literal["third-party-imports"]


class ChatObservation(HarnessModel):
    """A chat the steps started."""

    kind: Literal["chat"]
    # The steps' name for it, unique in the run.
    name: NonEmpty
    # None for a new Agents Window chat whose first message was blocked: the app opens none.
    id: NonEmpty | None
    window: Window
    model: NonEmpty
    # Whether a hook blocked its first message.
    blocked: bool


class SettingObservation(HarnessModel):
    """A setting's value as read from the app, after the steps changed it or on its own."""

    kind: Literal["setting"]
    setting: SettingName
    on: bool


class SightingObservation(HarnessModel):
    """Whether one text was found, by `Chat.reply` or by `Session.look`."""

    kind: Literal["sighting"]
    # The look's name, or for a reply the chat's.
    at: NonEmpty
    text: NonEmpty
    # Left out when a look can't tell: the chat has a reply that wasn't read, and nothing on
    # screen shows that the agent said it.
    said: bool | MISSING = MISSING
    # Whether the app showed it. Only a look says.
    shown: bool | MISSING = MISSING


type Observation = Annotated[
    ChatObservation | SettingObservation | SightingObservation, Field(discriminator="kind")
]

OBSERVATION: TypeAdapter[Observation] = TypeAdapter(Observation)


def _observation_texts() -> tuple[str, ...]:
    texts = {*get_args(Window.__value__), *get_args(SettingName.__value__)}
    for model in (ChatObservation, SettingObservation, SightingObservation):
        texts.update(model.model_fields)
        texts.update(get_args(model.model_fields["kind"].annotation))
    return tuple(sorted(texts))


# Every key and every fixed value an observation can hold.
OBSERVATION_TEXTS = _observation_texts()


@dataclass(frozen=True)
class AppRun[P: ProviderModel]:
    """A run, as every expression reads it: the parsed capture and the observations."""

    lines: tuple[P | Unparsed, ...]
    observations: tuple[Observation, ...]

    def chat(self, name: str) -> ChatObservation:
        """The chat the steps named <name>; refuses when they started none."""
        for seen in self.observations:
            if isinstance(seen, ChatObservation) and seen.name == name:
                return seen
        raise GateFailure(f"the run holds no chat named {name!r}")

    def said(self, at: str, text: str) -> bool | None:
        """Whether the agent said <text>, as noted at <at>; None when nothing there sought it, or
        a look there couldn't tell."""
        found = self._sighting(at, text)
        return None if found is None or found.said is MISSING else found.said

    def shown(self, at: str, text: str) -> bool | None:
        """Whether the app showed <text> at the look <at>; None when no such look sought it."""
        found = self._sighting(at, text)
        return None if found is None or found.shown is MISSING else found.shown

    def _sighting(self, at: str, text: str) -> SightingObservation | None:
        return next(
            (
                seen
                for seen in reversed(self.observations)
                if isinstance(seen, SightingObservation) and (seen.at, seen.text) == (at, text)
            ),
            None,
        )
