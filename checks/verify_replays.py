"""Fixed-build ShyDisplay replays. No window, user profile, or monitor I/O."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1] / ".local" / "replays"
SCREENS = {"sim-external", "sim-internal"}
TARGET_FILES = ("settings.json", "brightness-presets.json", "app-profiles.json")
CLI_EXTERNAL = r"ddc:\\?\DISPLAY#DELL01#A&UID2353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
CLI_INTERNAL = r"wmi:DISPLAY\BOE01\C_0"


def expect(condition, reason):
    if not condition:
        raise ValueError(reason)


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write_json(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest().upper()


def display_values(devices):
    return {device["id"]: device["value"] for device in devices if device["id"] in SCREENS}


def simulated(report):
    expect(report["simulated"] is True and report["no_real_display_write"] is True,
           "simulation markers are missing")


def brightness_writes(result, expected):
    writes = result["writes"]
    expect(len(writes) == len(expected), "unexpected number of brightness writes")
    for write in writes:
        identifier = write["device_id"]
        expect(identifier in expected, f"unexpected brightness target: {identifier}")
        value = expected[identifier]
        readback = write["before"] == value or write["verify_reads"] >= 1
        expect(write["property"] == "brightness" and write["requested"] == value
               and write["after"] == value and write["confirmed_percent"] == value
               and write["confirmed"] is True and readback
               and write["error"] is None, f"{identifier}: brightness {value} did not read back")
    expect({write["device_id"] for write in writes} == set(expected), "duplicate brightness target")


def verify_brightness(report, _):
    expect(report["simulated"] is True and report["operation"] == "brightness",
           "missing brightness simulation markers")
    expected = dict.fromkeys(SCREENS, 0)
    brightness_writes(report["result"], expected)
    expect(display_values(report["backend_state"]["devices"]) == expected,
           "persistent simulated device values do not match readback")
    return {"confirmed_percent": expected}


def verify_session(report, directory):
    simulated(report)
    expected = dict.fromkeys(SCREENS, 31)
    by_action = {step["operation"]: step for step in report["sequence"]}
    expect(list(by_action) == ["daily_target", "simulate_dark", "simulate_light",
                              "daily_target_after_recovery"], "incorrect session sequence")
    for name, step in by_action.items():
        values = dict.fromkeys(SCREENS, 0) if name == "simulate_dark" else expected
        expect(display_values(step["devices"]) == values, f"{name}: unexpected device values")
        if name.startswith("daily_target"):
            brightness_writes(step["result"], expected)
        else:
            changes = step["result"]["changes"]
            expect({item["id"] for item in changes} == SCREENS
                   and all(item["verify_reads"] >= 1 and item["result"] == {"Ok": True}
                           for item in changes),
                   f"{name}: expected exact reads on both channels")
    expect(report["recovery_pending_after_session"] is False
           and not (directory / "recovery.json").exists(), "session recovery journal was not cleared")
    return {"light_percent": expected, "recovery_cleared": True}


def verify_automation(report, _):
    simulated(report)
    actions = {item["sample"]: item for item in report["decisions"]}
    expect(all(item["selection_decision"] == item["decision"]
               for item in report["decisions"]),
           "pure automation selection differs from Schedule decision")
    expect(all(item["runtime_schedule_decision"] == item["decision"]
               for item in report["decisions"]),
           "automation replay did not use the Schedule decision")
    expect(actions["monday_night"]["decision"]["action"] == "simulated_dark"
           and actions["sunday_after_midnight"]["decision"]["action"] == "simulated_dark",
           "cross-midnight scheduling differs")
    expect(actions["manual_override"]["decision"]["kind"] == "skipped_manual_override"
           and actions["manual_override"]["action_replay"] is None, "manual priority differs")
    workday = {"sim-external": 35, "sim-internal": 45}
    expect(display_values(actions["monday_workday"]["action_replay"]["devices"]) == workday,
           "workday rule did not set its per-screen values")
    expect(actions["morning_light"]["action_replay"]["recovery_pending"] is False,
           "morning rule left simulated recovery")
    schedule = report["scheduler_roundtrip"]
    expect(all(schedule[name] is True for name in (
        "created_from_empty", "deleted_immediately", "failed_save_preserved_previous",
        "foreground_deferred", "same_occurrence_skipped",
    )), "scheduler state roundtrip differs")
    idle = report["idle_roundtrip"]
    expect(idle["before"] == idle["restored"] and idle["recovery_pending"] is False
           and all(idle[name] is True for name in ("fullscreen_blocked", "lock_deferred",
                                                    "media_blocked")), "idle recovery differs")
    runtime = report["runtime_schedule"]
    expect(runtime["source"] == "runtime_rules+Schedule::automation_tick_when"
           and runtime["display_rule_count"] >= 1
           and runtime["same_occurrence_skipped"]
           and runtime["manual_override_deferred"]
           and runtime["action_replay"]["recovery_pending"] is False,
           "production runtime schedule replay differs")
    return {"manual_override_window_ms": report["manual_override_window_ms"],
            "workday_percent": workday, "idle_baseline_restored": True}


def verify_physical(report, _):
    simulated(report)
    expect(report["passed"] is True, "physical replay reported failure")
    steps = report["sequence"]
    expect(steps["windows_route"] == "windows", "Windows route was not selected")

    def ddc(name, identifiers, pending):
        step = steps[name]["ddc"]
        requests = step["outcome"]["requests"]
        expect([request["device_id"] for request in requests] == identifiers
               and step["recovery_remaining"] == pending, f"{name}: wrong recovery scope")
        return requests

    selected = report["selected_ids"]
    changed = report["changed_selection"]
    expect(len(selected) == 2 and len(changed) == 1 and changed[0] not in selected,
           "physical fixture must change the selected screen")
    expect(all(req["sent"] and not req["confirmed"] and req["reconnect_required"]
               for req in ddc("ddc_off", selected, selected)),
           "0x05 must require reconnect")
    partial = ddc("ddc_partial_restore_after_reselection", selected, selected[-1:])
    expect(partial[0]["confirmed"] and not partial[1]["confirmed"], "offline recovery was lost")
    expect(ddc("ddc_retry_after_reconnect", selected[-1:], [])[0]["confirmed"],
           "reconnected original display was not confirmed")
    expect(ddc("ddc_dpms_off", changed, changed)[0]["confirmed"]
           and ddc("ddc_dpms_on", changed, [])[0]["confirmed"], "0x04 or 0x01 readback failed")
    expect(steps["recovery_cleared"] and all(device["power"] == "on" for device in report["devices"]),
           "physical baseline was not restored")
    return {"power_off_requires_reconnect": True, "dpms_and_wake_confirmed": True}


def verify_presets(report, _):
    simulated(report)
    results = report["results"]
    expect([item["preset"]["id"] for item in results] == ["two-screens"],
           "enabled preset missing or disabled preset applied")
    expected = {"sim-external": 0, "sim-internal": 65}
    brightness_writes(results[0]["operations"][0], expected)
    expect(display_values(report["backend_state"]["devices"]) == expected,
           "preset did not persist both confirmed values")
    return {"confirmed_percent": expected}


def verify_sdr(report, directory):
    simulated(report)
    expect(report["passed"] and report["recovery_cleared"], "SDR recovery did not complete")
    cases = report["cases"]
    for name in ("hdr_disabled", "stale_reading", "invalid_range", "failed_readback",
                 "wrong_screen_restore", "cancelled_restore", "restore_original",
                 "confirm_range_limits"):
        expect(cases[name]["passed"] is True, f"SDR check failed: {name}")
    original = cases["failed_readback"]["recovery"]["original"]
    expect(cases["failed_readback"]["raw_after_write"] == 6000
           and cases["wrong_screen_restore"]["writes"] == 0
           and cases["restore_original"]["restore"]["raw"] == original,
           "SDR raw recovery contract differs")
    hotkey = cases["hotkey_actions"]
    expect(
        hotkey["passed"]
        and hotkey["offset"]["raw"] == 5000
        and hotkey["set_nits"]["raw"] == 3000,
        "SDR 热键固定值或偏移回放 differs",
    )
    ends = cases["confirm_range_limits"]
    expect((ends["80_nit"]["raw"], ends["480_nit"]["raw"]) == (1000, 6000),
           "SDR endpoint readbacks differ")
    expect(not list(directory.rglob("sdr-white-recovery.json")), "SDR journal remains")
    return {"original_raw": original, "boundary_raw": [1000, 6000]}


def verify_vcp(report, directory):
    simulated(report)
    expected = {0x12: 70, 0x62: 35, 0xD6: 5, 0x60: 18, 0x90: 12}
    actual = {item["code"]: item["confirmed"] for item in report["operations"]}
    expect(actual == expected, "VCP simulation writes differ")
    readbacks = {item["code"]: item["value"] for item in report["readbacks"]}
    standard = {code: value for code, value in expected.items() if code != 0x90}
    expect(set(readbacks) == set(standard)
           and all(readbacks[code]["Ok"]["current"] == value for code, value in standard.items()),
           "standard refresh readback differs or touched a custom code")
    transaction = report["transaction"]
    expect(transaction["journal_cleared"], "VCP recovery journal was not cleared")
    steps = {item["step"]: item for item in transaction["steps"]}
    for label, code, value, maximum in (
        ("hotkey_contrast_offset", 0x12, 132, 255),
        ("hotkey_volume_set", 0x62, 41, 100),
        ("custom_apply", 0xE0, 12, 20),
        ("custom_restore", 0xE0, 12, 20),
    ):
        readbacks = {item["code"]: item["value"] for item in steps[label]["readbacks"]}
        expect(readbacks[code]["Ok"] == {"current": value, "maximum": maximum},
               f"{label}: VCP exact readback differs")
    expect(steps["custom_disconnect"]["pending"] == [0xE0]
           and steps["custom_wrong_display"]["readbacks"] is None
           and steps["custom_range_changed"]["readbacks"] is None,
           "VCP recoverable failure protection differs")
    expect(not list(directory.rglob("vcp-recovery.json")), "VCP journal remains")
    return {"contrast_raw": 132, "volume_raw": 41, "custom_restored_raw": 12}


def seed_presets(directory):
    write_json(directory / "brightness-presets.json", {
        "schema_version": 1,
        "presets": [
            {"id": "two-screens", "name": "Two screens", "enabled": True,
             "values": {"sim-external": 0, "sim-internal": 65}},
            {"id": "disabled", "name": "Disabled", "enabled": False,
             "values": {"sim-external": 99}},
        ],
    })


def import_fixtures(root):
    suffix = "#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
    source = [rf"\\?\DISPLAY#SIM7777#source&0&UID{uid}" + suffix for uid in (1, 2)]
    targets = [rf"\\?\display#sim7777#target&0&uid{uid}" + suffix for uid in (3, 4)]
    settings = root / "twinkle-fixture.json"
    known = root / "twinkle-displays.json"
    write_json(settings, {
        "names": dict(zip(source, ("Source left", "Source right"))),
        "order": [{"id": identity, "order": index + 1} for index, identity in enumerate(source)],
        "profiles": [{
            "uuid": "two-screens", "name": "Imported two screens", "setBrightness": True,
            "showInMenu": True, "path": r"C:\Fixture\Example.exe",
            "monitors": dict(zip(source, (0, 64))),
        }],
    })
    write_json(known, {
        str(index): {"id": identity, "name": "Same model", "brightness": 40 + index}
        for index, identity in enumerate(source)
    })
    return settings, known, source, targets


def seed_import(directory, conflict):
    local = {"id": "twinkle-two-screens" if conflict else "local-only",
             "name": "Local preset", "enabled": True, "values": {"ddc:local": 15}}
    write_json(directory / "settings.json", {"delay_ms": 23, "replay_keep": "fixture"})
    write_json(directory / "brightness-presets.json", {"schema_version": 1, "presets": [local]})
    write_json(directory / "app-profiles.json", {"schema_version": 1, "profiles": []})
    return {name: (directory / name).read_bytes() for name in TARGET_FILES}


def check_rejected_import(directory, original):
    expect(not (directory / "twinkle-import-applied.json").exists()
           and all((directory / name).read_bytes() == data for name, data in original.items())
           and not list(directory.glob("*.before-twinkle-import.json")),
           "rejected import mutated existing files")


def verify_import(directory, mode, source, targets, original):
    preview_path = directory / "twinkle-import-preview.json"
    if mode == "duplicate-target":
        check_rejected_import(directory, original)
        if preview_path.exists():
            expect(read_json(preview_path)["safe_to_apply"] is False,
                   "two source screens sharing a target were accepted in preview")
        else:
            expect("多个原版显示器指向同一目标" in
                   (directory / "stderr.txt").read_text(encoding="utf-8"),
                   "duplicate binding was rejected for a different reason")
        return {"applied": False, "original_files_equal": True}

    preview = read_json(preview_path)
    displays = {item["source_id"]: item for item in preview["displays"]}
    expect(set(displays) == set(source) and all(item["name"] == "Same model"
                                             for item in displays.values()),
           "distinct same-model displays were collapsed or lost")
    expect(preview["source"] == "twinkle_tray_v1.17.2", "unexpected source version")
    ambiguous = mode in {"preview", "unmapped"}
    for identity, target in zip(source, reversed(targets)):
        display = displays[identity]
        if ambiguous:
            expect(display["status"] == "needs_confirmation" and display["mapped_device_id"] is None,
                   "import guessed an identity for a same-model display")
        else:
            expect(display["status"] == "mapped" and display["mapped_device_id"] == f"ddc:{target}",
                   "explicit same-model mapping did not bind")
    if mode != "mapped":
        expect(preview["safe_to_apply"] is False,
               "unresolved or conflicting import was marked as applied")
        expect((mode != "conflict" and any("未映射" in item for item in preview["skipped"]))
               or (mode == "conflict" and any("身份冲突" in item for item in preview["skipped"])),
               "import report lacks its rejection reason")
        check_rejected_import(directory, original)
        return {"applied": False, "same_model_count": len(displays), "original_files_equal": True}

    report = read_json(directory / "twinkle-import-applied.json")
    expect(report["no_real_display_write"] is True
           and report["safe_to_apply"] and preview["safe_to_apply"]
           and (report["display_settings_count"], report["preset_count"], report["profile_count"]) ==
           (2, 1, 1), "explicit map did not apply both screens, preset and profile")
    settings = read_json(directory / "settings.json")
    expect(settings["delay_ms"] == 23 and settings["replay_keep"] == "fixture",
           "existing settings were discarded")
    names = settings["display_preferences"]
    expect(names[targets[1]]["name"] == "Source left" and names[targets[1]]["order"] == 1
           and names[targets[0]]["name"] == "Source right" and names[targets[0]]["order"] == 2,
           "same-model names or order were assigned to the wrong device")
    values = {f"ddc:{targets[1]}": 0, f"ddc:{targets[0]}": 64}
    presets = {item["id"]: item for item in read_json(directory / "brightness-presets.json")["presets"]}
    expect(presets["local-only"]["values"] == {"ddc:local": 15}
           and presets["twinkle-two-screens"]["values"] == values, "import overwrote a preset or lost a target")
    profiles = read_json(directory / "app-profiles.json")["profiles"]
    expect(len(profiles) == 1 and profiles[0]["values"] == values
           and profiles[0]["app_paths"] == [r"C:\Fixture\Example.exe"], "import lost profile paths or targets")
    for name, data in original.items():
        backup = directory / f"{Path(name).stem}.before-twinkle-import.json"
        expect(backup.read_bytes() == data, f"{name}: backup differs from original bytes")
    return {"applied": True, "same_model_count": len(displays), "backups_equal": True}


def local_cli_cases(exe, evidence):
    original = {CLI_EXTERNAL: 72, CLI_INTERNAL: 38}
    cases = (
        ("list", ["--List"], 0, original),
        ("set-zero", ["--MonitorNum=2", "--Set=0"], 0, {**original, CLI_INTERNAL: 0}),
        ("offset", ["--MonitorID=UID2353", "--Offset=-5", "--Overlay"], 0,
         {**original, CLI_EXTERNAL: 67}),
        ("vcp", ["--MonitorID=UID2353", "--VCP=0x12:72"], 0, original),
        ("use-time", ["--UseTime"], 0, {CLI_EXTERNAL: 26, CLI_INTERNAL: 17}),
        ("ambiguous-id", ["--MonitorID=DISPLAY", "--Set=0"], 1, original),
    )
    results = []
    for name, args, exit_code, expected in cases:
        directory = evidence / f"cli-{name}"
        directory.mkdir()
        hardware = directory / "simulated-hardware.json"
        write_json(hardware, {"simulated": True, "devices": [
            {"id": identity, "name": kind, "kind": kind, "min": 0, "max": 100, "value": value}
            for (identity, value), kind in zip(original.items(), ("external", "internal"))
        ]})
        if name == "use-time":
            action = {"set_brightness": expected}
            node = {"enabled": True, "priority": 0, "timing": "fixed_time",
                    "start_minute": 0, "end_minute": 0, "weekday_mask": 0}
            write_json(directory / "automation-rules.json", {"schema_version": 1, "rules": [
                {"id": "fixture-brightness", **node, "action": action},
                {"id": "fixture-power", **node, "timing": "window",
                 "priority": 10, "action": "physical_off"},
            ]})
        original_bytes = hardware.read_bytes()
        report_path = directory / "local-cli-simulation.json"

        def verify():
            if name == "ambiguous-id":
                expect(not report_path.exists() and hardware.read_bytes() == original_bytes,
                       "ambiguous monitor fragment reached a display write")
                return {"mutated": False}
            report = read_json(report_path)
            expect(report["no_real_display_write"] is True, "command used a real display backend")
            expect(report["overlay_requested"] is (name == "offset"),
                   "OSD request differs from command arguments")
            values = {device["id"]: device["value"] for device in report["devices_after"]}
            expect(values == expected, "command wrote an unexpected screen or value")
            result = report["result"]
            if name == "list":
                indexed = [(device["monitor_num"], device["id"]) for device in result["displays"]]
                expect(indexed == list(enumerate(original, start=1)),
                       "listed monitor numbers do not match device order")
                expect(hardware.read_bytes() == original_bytes, "list modified the input fixture")
            elif name == "vcp":
                readbacks = {item["code"]: item["value"] for item in result["vcp"]["readbacks"]}
                expect(readbacks[0x12] == {"Ok": {"current": 72, "maximum": 100}}
                       and result["recovery_pending"] is False,
                       "VCP contrast readback differs, or recovery is still pending")
                expect(hardware.read_bytes() == original_bytes, "VCP changed the brightness fixture")
            else:
                touched = {identity: value for identity, value in expected.items()
                           if value != original[identity]}
                brightness_writes(result["brightness"], touched)
            return {"devices_after": values}

        results.append(invoke(exe, directory, f"cli-{name}", ["--simulate-local-cli", *args],
                              exit_code, verify))
    return results


def invoke(exe, directory, case, command, expected, check):
    argv = [str(exe), *command, "--data-dir", str(directory)]
    result = {"case": case, "directory": str(directory), "argv": argv,
              "expected_exit": expected, "status": "failed"}
    start = time.monotonic()
    try:
        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = subprocess.SW_HIDE
        with (directory / "stdout.txt").open("wb") as stdout, (directory / "stderr.txt").open("wb") as stderr:
            run = subprocess.run(argv, cwd=directory, stdout=stdout, stderr=stderr,
                                 timeout=25, creationflags=subprocess.CREATE_NO_WINDOW,
                                 startupinfo=startup, check=False)
        result["exit"] = run.returncode
        expect(run.returncode == expected, f"exit {run.returncode}; expected {expected}")
        result["verified"] = check()
        result["status"] = "passed"
    except (OSError, subprocess.TimeoutExpired, ValueError, KeyError, TypeError) as error:
        result["error"] = f"{type(error).__name__}: {error}"
    result["elapsed_ms"] = round((time.monotonic() - start) * 1000)
    print(f'{case}: {result["status"]}' + (f' ({result["error"]})' if "error" in result else ""), flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="one frozen Release executable")
    parser.add_argument("--with-local-cli", action="store_true",
                        help="also replay the six local Twinkle-style command cases")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    if not exe.is_file() or exe.suffix.lower() != ".exe":
        parser.error("exe must be a Windows .exe file")
    before = sha256(exe)
    ROOT.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="replays-", dir=ROOT))
    results = []
    cases = (
        ("brightness", "brightness-runtime-simulation.json", verify_brightness),
        ("session", "display-session-simulation.json", verify_session),
        ("automation", "automation-simulation.json", verify_automation),
        ("physical", "physical-simulation.json", verify_physical),
        ("presets", "preset-simulation.json", verify_presets),
        ("sdr-white", "sdr-white-simulation.json", verify_sdr),
        ("vcp", "vcp-simulation.json", verify_vcp),
    )
    for case, report_name, verify in cases:
        directory = evidence / case
        directory.mkdir()
        if case == "presets":
            seed_presets(directory)
        result = invoke(exe, directory, case, [f"--simulate-{case}"], 0,
                        lambda: verify(read_json(directory / report_name), directory))
        result["report"] = str(directory / report_name)
        results.append(result)

    settings, known, source, targets = import_fixtures(evidence)
    for mode in ("preview", "unmapped", "mapped", "conflict", "duplicate-target"):
        directory = evidence / f"import-{mode}"
        directory.mkdir()
        original = seed_import(directory, mode == "conflict")
        if mode == "duplicate-target":
            mapping = [f"{old}=ddc:{targets[0]}" for old in source]
        elif mode in {"mapped", "conflict"}:
            mapping = [f"{old}=ddc:{new}" for old, new in zip(source, reversed(targets))]
        else:
            mapping = [f"ddc:{target}" for target in targets]
        command = ["--simulate-import", "--twinkle-settings", str(settings), "--twinkle-known",
                   str(known), "--twinkle-map", ",".join(mapping)]
        if mode != "preview":
            command.append("--apply-twinkle-import")
        results.append(invoke(exe, directory, f"import-{mode}", command,
                              0 if mode in {"preview", "mapped"} else 1,
                              lambda: verify_import(directory, mode, source, targets, original)))

    if args.with_local_cli:
        results.extend(local_cli_cases(exe, evidence))

    after = sha256(exe)
    verified = before == after and all(result["status"] == "passed" for result in results)
    summary = evidence / "verification.json"
    write_json(summary, {"exe": str(exe), "exe_sha256": before, "exe_sha256_after": after,
                         "passed": verified, "cases": results})
    print(summary, flush=True)
    return 0 if verified else 1


if __name__ == "__main__":
    raise SystemExit(main())
