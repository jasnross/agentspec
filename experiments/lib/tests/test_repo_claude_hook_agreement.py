"""The billed check on the stand-in measures the same cases as the stand-in's own package.

`claude-hook-answers-live-api` exists to show that the stand-in's results hold against the
real API, which it can do only while each of its arms prints the answer the arm of that name
prints in `claude-hook-deny-forms`, and is expected to end the same way. Its arrange step is
checked here too, since otherwise only a paid run would show that it had gone wrong.
"""

import json
from pathlib import Path

import pytest
from probe_harness.families import load_package
from probe_harness.families.claude_fake import ClaudeFakeProbe
from probe_harness.families.claude_otel import ClaudeOtelProbe

from tests.conftest import EXPERIMENTS_DIR

LIVE = EXPERIMENTS_DIR / "claude-hook-answers-live-api"
STAND_IN = EXPERIMENTS_DIR / "claude-hook-deny-forms"


def _live_arms() -> list[str]:
    definition, _ = load_package(LIVE)
    assert isinstance(definition, ClaudeOtelProbe)
    return [arm.name for arm in definition.arms]


def _expected(package: Path) -> dict[str, dict[str, bool]]:
    manifest = json.loads((package / "probe.json").read_text(encoding="utf-8"))
    expected: dict[str, dict[str, bool]] = manifest["assertion"]["expected"]
    return expected


def test_the_live_package_expects_a_value_for_each_of_its_arms() -> None:
    assert sorted(_expected(LIVE)) == sorted(_live_arms())


@pytest.mark.parametrize("arm", _live_arms())
def test_each_live_arm_expects_what_the_stand_in_s_arm_does(arm: str) -> None:
    stand_in = _expected(STAND_IN)[arm]
    assert _expected(LIVE)[arm] == {key: stand_in[key] for key in ("context", "reason")}


@pytest.mark.parametrize("arm", _live_arms())
def test_each_live_arm_prints_the_stand_in_s_answer(arm: str) -> None:
    definition, _ = load_package(STAND_IN)
    assert isinstance(definition, ClaudeFakeProbe)
    (output,) = (a.output for a in definition.arms if a.name == arm)
    answer = LIVE / "fixtures" / "assertion" / "answers" / f"{arm}.json"
    assert json.loads(answer.read_text(encoding="utf-8")) == json.loads(output)


def test_each_live_arm_gets_its_answer_and_a_repository_free_of_the_operator_s_git_settings(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config = tmp_path / "gitconfig"
    config.write_text("[user]\n\tname = operator\n[init]\n\tdefaultBranch = theirs\n")
    elsewhere = tmp_path / "elsewhere"
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_DIR", str(elsewhere))
    # Loaded after the exports, as a run loads it.
    definition, _ = load_package(LIVE)
    assert isinstance(definition, ClaudeOtelProbe)
    assert definition.arrange_arm is not None
    assert {"GIT_CONFIG_GLOBAL", "GIT_DIR"} <= set(definition.unset_env)
    fixtures = LIVE / "fixtures" / "assertion"
    for arm in definition.arms:
        project = tmp_path / arm.name / "project"
        project.mkdir(parents=True)
        definition.arrange_arm(fixtures, tmp_path / arm.name, arm)
        answer = (tmp_path / arm.name / "answer.json").read_bytes()
        assert answer == (fixtures / "answers" / f"{arm.name}.json").read_bytes()
        assert (project / ".git" / "HEAD").read_text() == "ref: refs/heads/main\n"
        assert "name = probe" in (project / ".git" / "config").read_text()
    assert not elsewhere.exists()
