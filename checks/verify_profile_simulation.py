"""Replay foreground application brightness rules with isolated simulated displays.

The replay uses the ordinary Release executable and a private data directory.
It never enumerates or writes the real display topology.
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[1] / ".local" / "replays"
BASELINE = {
    "sim-external": 72,
    "sim-internal": 38,
    "sim-hdr": 1,
}


def write_json(path: Path, value: object) -> None:
    path.write_text(
        json.dumps(value, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )


def read_json(path: Path) -> object:
    return json.loads(path.read_text(encoding="utf-8-sig"))


def sha256(path: Path) -> str:
    return hashlib.file_digest(path.open("rb"), "sha256").hexdigest().upper()


def expect(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(message)


def seed_case(directory: Path) -> None:
    write_json(
        directory / "simulated-hardware.json",
        {
            "simulated": True,
            "cursor_hidden": False,
            "devices": [
                {
                    "id": device_id,
                    "name": "模拟 DDC" if device_id == "sim-external" else "模拟 WMI",
                    "kind": "hdr" if device_id == "sim-hdr" else (
                        "external" if device_id == "sim-external" else "internal"
                    ),
                    "min": 0,
                    "max": 1 if device_id == "sim-hdr" else 100,
                    "value": value,
                }
                for device_id, value in BASELINE.items()
            ],
        },
    )
    write_json(
        directory / "app-profiles.json",
        {
            "schema_version": 1,
            "profiles": [
                {
                    "id": "fixture-game",
                    "name": "Fixture game",
                    "enabled": True,
                    "set_brightness": True,
                    "show_in_menu": True,
                    "app_paths": [r"C:\Fixture\game.exe"],
                    "values": {"sim-external": 25, "sim-internal": 45},
                    "overlay_type": "normal",
                },
                {
                    "id": "disabled",
                    "name": "Disabled",
                    "enabled": False,
                    "set_brightness": True,
                    "show_in_menu": True,
                    "app_paths": [r"C:\Fixture\disabled.exe"],
                    "values": {"sim-external": 1},
                    "overlay_type": "normal",
                },
            ],
        },
    )


def run(exe: Path, directory: Path, executable: str) -> tuple[int, str, str]:
    mode = ["--simulate-profile", executable] if executable else ["--restore-simulated-profile"]
    process = subprocess.run(
        [
            str(exe),
            *mode,
            "--data-dir",
            str(directory),
        ],
        cwd=directory,
        capture_output=True,
        creationflags=subprocess.CREATE_NO_WINDOW,
        timeout=20,
        check=False,
    )
    return (
        process.returncode,
        process.stdout.decode("utf-8", errors="replace"),
        process.stderr.decode("utf-8", errors="replace"),
    )


def values(directory: Path) -> dict[str, int]:
    hardware = read_json(directory / "simulated-hardware.json")
    return {
        device["id"]: device["value"]
        for device in hardware["devices"]
        if device["id"] in BASELINE
    }


def verify_case(
    exe: Path,
    evidence: Path,
    case_name: str,
    executable: str,
    expected: dict[str, int],
) -> dict:
    directory = evidence / case_name
    directory.mkdir()
    seed_case(directory)
    before = values(directory)
    exit_code, stdout, stderr = run(exe, directory, executable)
    expect(exit_code == 0, f"profile simulation exited with {exit_code}: {stderr}")
    report = read_json(directory / "profile-simulation.json")
    expect(report["no_real_display_write"] is True, "simulation marker is missing")
    expect(report["selected_profile"] == ("fixture-game" if expected else None),
           "foreground profile selection differs")
    after_values = {
        item["id"]: item["value"]
        for item in report["devices_after_apply"]
        if item["id"] in BASELINE
    }
    if expected:
        expect(
            after_values == {**BASELINE, **expected},
            "matched profile did not apply both display targets",
        )
    else:
        expect(values(directory) == BASELINE, "unmatched foreground changed simulated displays")
    expect(values(directory) == before, "profile simulation did not restore baseline")
    expect(report["devices"] and not report["recovery_exists_after_restore"],
           "profile recovery journal was left behind")
    expect(stdout == "" and stderr == "", "profile simulation emitted unexpected console output")
    return {
        "directory": str(directory),
        "selected_profile": report["selected_profile"],
        "applied_values": after_values,
        "restored_values": values(directory),
        "recovery_exists_after_restore": report["recovery_exists_after_restore"],
        "passed": True,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="ordinary Release EXE")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    expect(exe.is_file() and exe.suffix.lower() == ".exe", "exe must be a Windows .exe file")
    before = sha256(exe)
    ROOT.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="profile-simulation-", dir=ROOT))
    report = {
        "exe": str(exe),
        "exe_sha256": before,
        "cases": [],
        "physical_topology_replay": "run checks/verify_replays.py --with-local-cli separately",
    }
    try:
        report["cases"].append(
            verify_case(
                exe,
                evidence,
                "matched",
                r"C:\Fixture\game.exe",
                {"sim-external": 25, "sim-internal": 45},
            )
        )
        report["cases"].append(
            verify_case(
                exe,
                evidence,
                "unmatched",
                r"C:\Fixture\unmatched.exe",
                {},
            )
        )
        report["passed"] = before == sha256(exe)
    except (OSError, subprocess.TimeoutExpired, ValueError, KeyError, TypeError) as error:
        report["passed"] = False
        report["error"] = f"{type(error).__name__}: {error}"
    report["exe_sha256_after"] = sha256(exe)
    summary = evidence / "verification.json"
    write_json(summary, report)
    print(summary)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
