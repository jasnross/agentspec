"""`cursor-hook-mcp-calls`' `home-setup.sh`, which changes and restores the operator's home.

The script is arranged into a workspace as a run arranges it, then run with `HOME` naming a
temporary directory.
"""

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest
from probe_harness.families import manual

from tests.conftest import EXPERIMENTS_DIR

NAME = "cursor-hook-mcp-calls"

OWN_CONFIG = '{"mcpServers":   {"mine": {"command": "my-server"}}, "other": 1}'


def arrange() -> Path:
    """A new run's `capture/`, which holds the script."""
    return manual.arrange_human_workspace(EXPERIMENTS_DIR / NAME, NAME, "assertion") / "capture"


@pytest.fixture
def capture() -> Path:
    return arrange()


@pytest.fixture
def home(tmp_path: Path) -> Path:
    path = tmp_path / "home"
    path.mkdir()
    return path


def setup(capture: Path, home: Path, action: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(capture / "home-setup.sh"), action],
        env={**os.environ, "HOME": str(home)},
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=30,
        check=False,
    )


def mcp_json(home: Path) -> Path:
    return home / ".cursor" / "mcp.json"


def plugin(home: Path) -> Path:
    return home / ".cursor" / "plugins" / "local" / "agentspec-probe"


def put_config(home: Path, text: str) -> None:
    mcp_json(home).parent.mkdir()
    mcp_json(home).write_text(text, encoding="utf-8")


def servers(home: Path) -> list[str]:
    return sorted(json.loads(mcp_json(home).read_text(encoding="utf-8"))["mcpServers"])


def contents(*roots: Path) -> dict[Path, bytes]:
    """Every file under <roots>, with what it holds."""
    return {p: p.read_bytes() for root in roots for p in root.rglob("*") if p.is_file()}


def test_a_home_without_an_mcp_file_gets_one_and_loses_it_again(capture: Path, home: Path) -> None:
    result = setup(capture, home, "install")
    assert result.returncode == 0, result.stderr
    assert servers(home) == ["probe-home"]
    assert (plugin(home) / ".cursor-plugin" / "plugin.json").is_file()
    assert (plugin(home) / "mcp.json").is_file()

    result = setup(capture, home, "restore")
    assert result.returncode == 0, result.stderr
    assert contents(home) == {}
    assert not plugin(home).exists()
    assert not (capture / "backup").exists()


def test_an_operators_own_server_is_kept_and_their_file_restored(capture: Path, home: Path) -> None:
    put_config(home, OWN_CONFIG)

    result = setup(capture, home, "install")
    assert result.returncode == 0, result.stderr
    assert servers(home) == ["mine", "probe-home"]
    assert json.loads(mcp_json(home).read_text(encoding="utf-8"))["other"] == 1

    result = setup(capture, home, "restore")
    assert result.returncode == 0, result.stderr
    assert contents(home) == {mcp_json(home): OWN_CONFIG.encode()}
    assert not plugin(home).exists()


def test_a_second_install_fails_and_changes_nothing(capture: Path, home: Path) -> None:
    put_config(home, OWN_CONFIG)
    assert setup(capture, home, "install").returncode == 0
    before = contents(home, capture)

    result = setup(capture, home, "install")
    assert result.returncode == 1
    assert "already installed" in result.stderr
    assert contents(home, capture) == before


def test_an_mcp_file_jq_cannot_parse_is_left_alone(capture: Path, home: Path) -> None:
    put_config(home, '{"mcpServers": {} // mine\n}')
    before = contents(home, capture)

    result = setup(capture, home, "install")
    assert result.returncode == 1
    assert "is not plain JSON" in result.stderr
    assert contents(home, capture) == before
    assert not (capture / "backup").exists()
    assert not plugin(home).exists()


def test_an_incomplete_backup_is_never_restored(capture: Path, home: Path) -> None:
    put_config(home, OWN_CONFIG)
    (capture / "backup").mkdir()
    (capture / "backup" / "mcp.json.partial").write_text("{", encoding="utf-8")

    result = setup(capture, home, "restore")
    assert result.returncode == 1
    assert "the backup is incomplete" in result.stderr
    assert contents(home) == {mcp_json(home): OWN_CONFIG.encode()}


@pytest.mark.parametrize("left", ["both", "mcp.json", "plugin", "blank mcp.json"])
def test_an_unrestored_earlier_run_is_refused_and_named(
    capture: Path, home: Path, left: str
) -> None:
    # Backing up what the earlier run installed would make its changes the operator's own file.
    # A run cut short can leave only one of the two behind, or a file it never finished writing.
    put_config(home, OWN_CONFIG)
    assert setup(capture, home, "install").returncode == 0
    if left == "mcp.json":
        shutil.rmtree(plugin(home))
    if left == "plugin":
        mcp_json(home).write_text(OWN_CONFIG, encoding="utf-8")
    if left == "blank mcp.json":
        mcp_json(home).write_text("", encoding="utf-8")
    later = arrange()
    before = contents(home, later)

    result = setup(later, home, "install")
    assert result.returncode == 1
    assert f"run './home-setup.sh restore' in {capture} first" in result.stderr
    assert contents(home, later) == before

    assert setup(capture, home, "restore").returncode == 0
    assert contents(home) == {mcp_json(home): OWN_CONFIG.encode()}
    assert setup(later, home, "install").returncode == 0


@pytest.mark.parametrize("blank", ["", " \n"], ids=repr)
def test_a_blank_mcp_file_counts_as_one_with_no_servers(
    capture: Path, home: Path, blank: str
) -> None:
    put_config(home, blank)

    result = setup(capture, home, "install")
    assert result.returncode == 0, result.stderr
    assert servers(home) == ["probe-home"]

    assert setup(capture, home, "restore").returncode == 0
    assert contents(home) == {mcp_json(home): blank.encode()}


def test_a_linked_mcp_file_stays_a_link(capture: Path, home: Path, tmp_path: Path) -> None:
    target = tmp_path / "dotfiles.json"
    target.write_text(OWN_CONFIG, encoding="utf-8")
    mcp_json(home).parent.mkdir()
    mcp_json(home).symlink_to(target)

    assert setup(capture, home, "install").returncode == 0
    assert servers(home) == ["mine", "probe-home"]
    assert setup(capture, home, "restore").returncode == 0
    assert mcp_json(home).is_symlink()
    assert target.read_text(encoding="utf-8") == OWN_CONFIG


def test_a_link_to_a_missing_file_is_refused(capture: Path, home: Path, tmp_path: Path) -> None:
    mcp_json(home).parent.mkdir()
    mcp_json(home).symlink_to(tmp_path / "missing.json")

    result = setup(capture, home, "install")
    assert result.returncode == 1
    assert "is a link to a file that does not exist" in result.stderr
    assert mcp_json(home).is_symlink()
    assert not (tmp_path / "missing.json").exists()
    assert not (capture / "backup").exists()
    assert not plugin(home).exists()
