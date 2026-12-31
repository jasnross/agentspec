"""The manifest-and-definition agreement table: each disagreement is refused by `probe run`
before any workspace exists, since each could otherwise fail only once a run had begun.
`probe run` takes no VM package, so those are refused as they load."""

import json
import textwrap
from pathlib import Path
from typing import Any

import pytest
from probe_harness.families import load_package
from probe_harness.preflight import PreflightError

from tests.conftest import Cli, put_vm_package, workspaces

MANUAL = textwrap.dedent("""\
    from probe_harness.families.manual import ManualProbe
    from probe_harness.models.raw import ProviderModel


    class Line(ProviderModel):
        hook_event_name: str


    PROBE = ManualProbe(instructions="", {fields})
""")

DEBUG = textwrap.dedent("""\
    from probe_harness.families.base import CustomCheck, WrongVersion
    from probe_harness.families.opencode_debug import OpenCodeDebugProbe
    from probe_harness.families.opencode_env import OpenCodeIsolation
    from probe_harness.models.raw import ProviderModel


    class Doc(ProviderModel):
        variant: str


    PROBE = OpenCodeDebugProbe(
        argv=("agent", "x"), output=Doc, isolation=OpenCodeIsolation(), {fields}
    )
""")

PAYLOAD = "payload=Line"
WAIT_FOR = "wait_for=lambda lines: True"
ASSERTION = "assertion=lambda value: 1"
CAPTURE_VERSION = "capture_version=lambda lines: None"
CHECK = 'custom_checks=(CustomCheck("c", lambda d: True, ("no",)),)'
TWO_CHECKS = (
    'custom_checks=(CustomCheck("c", lambda d: True, ("no",)), '
    'CustomCheck("c", lambda d: True, ("no",)))'
)

MANUAL_EXPECTED = {"schema_version": 2, "assertion": {"expected": 1}}
MANUAL_OPTIONS = {
    "schema_version": 2,
    "assertion": {"options": [{"id": "a", "text": "A"}], "expected": "a"},
}
DEBUG_EXPECTED = {"schema_version": 2, "assertion": {"expected": 1}}

CASES: list[tuple[str, str, list[str], dict[str, Any], str]] = [
    (
        "expected requires an assertion",
        DEBUG,
        [],
        DEBUG_EXPECTED,
        "pkg's manifest declares expected, but an OpenCodeDebugProbe",
    ),
    (
        "options forbids an assertion",
        MANUAL,
        [PAYLOAD, WAIT_FOR, ASSERTION],
        MANUAL_OPTIONS,
        "pkg's manifest declares options, which a person answers, but its definition carries",
    ),
    (
        "capture source requires a capture_version",
        MANUAL,
        [PAYLOAD, WAIT_FOR, ASSERTION],
        {**MANUAL_EXPECTED, "version_source": {"kind": "capture"}},
        "pkg's manifest declares a capture version source, but its definition carries no "
        "capture_version",
    ),
    (
        "other source forbids a capture_version",
        MANUAL,
        [PAYLOAD, WAIT_FOR, ASSERTION, CAPTURE_VERSION],
        MANUAL_EXPECTED,
        "pkg's definition carries a capture_version, but its manifest's version source is not "
        "a capture",
    ),
    (
        "custom check names are unique",
        DEBUG,
        [ASSERTION, TWO_CHECKS],
        DEBUG_EXPECTED,
        "pkg's definition declares custom check c more than once",
    ),
    (
        "a wrong version stands in for a carried expression",
        DEBUG,
        [ASSERTION, 'wrong_versions=(WrongVersion("w", "wait_for", lambda d: 2),)'],
        DEBUG_EXPECTED,
        "pkg's wrong version w stands in for wait_for, which its definition does not carry",
    ),
    (
        "wrong version names are unique",
        DEBUG,
        [
            ASSERTION,
            'wrong_versions=(WrongVersion("w", "assertion", lambda d: 2), '
            'WrongVersion("w", "assertion", lambda d: 3))',
        ],
        DEBUG_EXPECTED,
        "pkg's definition declares wrong version w more than once",
    ),
    (
        "a custom check a wrong version could stand in for has no expression's name",
        DEBUG,
        [
            ASSERTION,
            'custom_checks=(CustomCheck("assertion", lambda d: True, ("no",)),)',
            'wrong_versions=(WrongVersion("w", "assertion", lambda d: 2),)',
        ],
        DEBUG_EXPECTED,
        "pkg's custom check assertion shares its name with an expression",
    ),
    (
        "a manual probe does not run in a VM",
        MANUAL,
        [PAYLOAD, WAIT_FOR, ASSERTION],
        {**MANUAL_EXPECTED, "driver": "vm", "version_source": {"kind": "vm"}},
        'pkg is a ManualProbe, but its manifest declares driver "vm"',
    ),
    (
        "a vm driver needs a family that captures",
        DEBUG,
        [ASSERTION],
        {**DEBUG_EXPECTED, "driver": "vm", "version_source": {"kind": "vm"}},
        "pkg is an OpenCodeDebugProbe, which records without a capture, but its manifest "
        'declares driver "vm"',
    ),
]


@pytest.mark.parametrize(
    ("template", "fields", "manifest", "message"),
    [case[1:] for case in CASES],
    ids=[case[0] for case in CASES],
)
def test_a_disagreement_is_refused_before_any_workspace(
    cli: Cli,
    tree: Path,
    opencode_debug_stub: Path,
    template: str,
    fields: list[str],
    manifest: dict[str, Any],
    message: str,
) -> None:
    package = tree / "pkg"
    (package / "fixtures" / "assertion").mkdir(parents=True)
    manual = template is MANUAL
    if manual:
        (package / "fixtures" / "capture").mkdir()
        (package / "fixtures" / "capture" / "dump-hook.sh").write_text("#!/bin/sh\n")
    document: dict[str, Any] = {
        "provider": "cursor" if manual else "opencode",
        "driver": "manual" if manual else "unattended",
        "depth": None,
        "question": "q",
        "version_source": {"kind": "none"},
        **manifest,
    }
    (package / "probe.json").write_text(json.dumps(document), encoding="utf-8")
    (package / "probe.py").write_text(template.format(fields=", ".join(fields)), encoding="utf-8")

    result = cli("run", "pkg")

    assert result.returncode == 1, result.output
    assert f"probe run: {message}" in result.stderr
    assert workspaces("pkg") == []


@pytest.mark.parametrize(
    ("changes", "message"),
    [
        (
            {"driver": "manual", "version_source": "none"},
            'vm-pkg is a CursorAppProbe, but its manifest declares driver "manual"',
        ),
        (
            {"variants": '("assertion", "capture")'},
            "vm-pkg declares fixture variant capture, the name a VM probe's capture apparatus "
            "reserves",
        ),
        (
            {"variants": '("assertion", "other")'},
            "vm-pkg declares fixture variant other, but has no fixtures/other/",
        ),
        ({"models": "()"}, "vm-pkg's definition names no model for its chats"),
        (
            {"models": "((),)"},
            "vm-pkg's definition holds an empty list of models or an empty model name",
        ),
        (
            {"models": '(("a model", ""),)'},
            "vm-pkg's definition holds an empty list of models or an empty model name",
        ),
        ({"limits": "Limits(chats=0, messages=1)"}, "vm-pkg's limits allow no chat"),
        (
            {"limits": "Limits(chats=2, messages=1)"},
            "vm-pkg's limits allow 2 chats but only 1 messages, and starting a chat sends one",
        ),
    ],
    ids=lambda value: str(value) if isinstance(value, dict) else "",
)
def test_a_vm_disagreement_is_refused_as_the_package_loads(
    tree: Path, changes: dict[str, str], message: str
) -> None:
    package = put_vm_package(tree, **changes)

    with pytest.raises(PreflightError) as exc:
        load_package(package)
    assert exc.value.lines == (message,)


def test_probe_run_refuses_a_vm_package_before_any_workspace(cli: Cli, tree: Path) -> None:
    put_vm_package(tree)

    result = cli("run", "vm-pkg")

    assert result.returncode == 1, result.output
    assert result.stderr == (
        "probe run: vm-pkg sends chats in a VM; ask for a run with: experiments/probe request "
        "vm-pkg\n"
    )
    assert workspaces("vm-pkg") == []
