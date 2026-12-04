"""Replay the real local CLI transport against a hidden simulated controller."""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from verify_replays import CLI_EXTERNAL, CLI_INTERNAL, ROOT, brightness_writes, expect, read_json, sha256, write_json


BASELINE = {CLI_EXTERNAL: 72, CLI_INTERNAL: 38}
CONTROLLER_CLASS = re.compile(r"SOGController[0-9a-f]{16}\Z")
WM_CLOSE = 0x0010

user32 = ctypes.WinDLL("user32", use_last_error=True)
enum_callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user32.EnumWindows.argtypes = [enum_callback, wintypes.LPARAM]
user32.EnumWindows.restype = wintypes.BOOL
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetClassNameW.restype = ctypes.c_int
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.PostMessageW.restype = wintypes.BOOL


def observed_windows(pid):
    windows = []

    @enum_callback
    def collect(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid:
            name = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, name, len(name))
            windows.append({"hwnd": hwnd, "class": name.value, "visible": bool(user32.IsWindowVisible(hwnd))})
        return True

    ctypes.set_last_error(0)
    if not user32.EnumWindows(collect, 0):
        err = ctypes.get_last_error()
        if err:
            raise ctypes.WinError(err)
    return windows


def launch(argv, directory, environment, stdout, stderr):
    startup = subprocess.STARTUPINFO()
    startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
    startup.wShowWindow = subprocess.SW_HIDE
    return subprocess.Popen(argv, cwd=directory, env=environment, stdout=stdout, stderr=stderr,
                            creationflags=subprocess.CREATE_NO_WINDOW, startupinfo=startup)


def wait_for(check, description, guard, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        guard()
        try:
            result = check()
        except (FileNotFoundError, PermissionError):
            result = None
        if result is not None:
            return result
        time.sleep(0.025)
    raise ValueError(f"timed out waiting for {description}")


def device_values(devices):
    return {device["id"]: device["value"] for device in devices}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="ordinary Release EXE")
    args = parser.parse_args()
    exe = args.exe.resolve(strict=True)
    if not exe.is_file() or exe.suffix.lower() != ".exe":
        parser.error("expected a Windows .exe file")

    ROOT.mkdir(parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix="cli-transport-", dir=ROOT))
    data = evidence / "data"
    other = evidence / "other-profile"
    appdata = evidence / "child-appdata"
    for directory in (data, other, appdata):
        directory.mkdir()
    environment = dict(os.environ, APPDATA=str(appdata))
    hardware = data / "simulated-hardware.json"
    write_json(hardware, {"simulated": True, "devices": [
        {"id": identity, "name": kind, "kind": kind, "min": 0, "max": 100, "value": value}
        for (identity, value), kind in zip(BASELINE.items(), ("external", "internal"))
    ]})
    write_json(data / "settings.json", {
        "autostart": False, "hotkey": {"modifiers": 0, "key": 5},
        "desktop_trigger_enabled": False, "tray_wheel_enabled": False,
        "brightness_osd": False, "schedule_enabled": False, "automation_rules_enabled": False,
    })
    settings = (data / "settings.json").read_bytes()
    argv = [str(exe), "--simulate-cli-server", "--data-dir", str(data)]
    initial_hash = sha256(exe)
    report = {"exe": str(exe), "exe_sha256": initial_hash, "server_argv": argv,
              "data_dir": str(data), "child_appdata": str(appdata), "cases": []}
    owner = None
    server = None
    visible_seen = []

    def observe(pid):
        windows = observed_windows(pid)
        visible_seen.extend({"pid": pid, **window} for window in windows if window["visible"])
        expect(not visible_seen, "a test process created a visible window")
        return windows

    def guard():
        expect(server.poll() is None, f"controller exited before completion ({server.returncode})")
        observe(server.pid)

    def ready_owner():
        status = read_json(data / "status.json")
        if status["pid"] != server.pid or status["ready"] is not True or status["phase"] != "light":
            return None
        owners = [window for window in observe(server.pid) if CONTROLLER_CLASS.fullmatch(window["class"])]
        expect(len(owners) <= 1, "multiple controller windows owned by isolated instance")
        return {"pid": server.pid, **owners[0]} if owners else None

    def request(name, directory, flags, expected_exit, simulated=True):
        command = [str(exe), "--data-dir", str(directory), *(["--ui-test"] if simulated else []), *flags]
        stdout_path, stderr_path = (evidence / f"{name}.{stream}.txt" for stream in ("stdout", "stderr"))
        case = {"name": name, "argv": command, "expected_exit": expected_exit,
                "protocol": "test" if simulated else "normal", "passed": False}
        report["cases"].append(case)
        started = time.monotonic()
        with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
            with launch(command, directory, environment, stdout, stderr) as client:
                case["client_pid"] = client.pid
                expect(client.pid != server.pid, "command did not run in a separate process")
                deadline = started + 12
                while client.poll() is None:
                    if time.monotonic() >= deadline:
                        client.terminate()
                        client.wait(timeout=3)
                        raise ValueError(f"{name}: local CLI client timed out")
                    try:
                        guard()
                        observe(client.pid)
                    except (OSError, ValueError):
                        client.terminate()
                        client.wait(timeout=3)
                        raise
                    time.sleep(0.025)
                case["exit"] = client.returncode
        case["elapsed_ms"] = round((time.monotonic() - started) * 1000, 1)
        case["stdout"] = stdout_path.read_text(encoding="utf-8", errors="replace").rstrip()
        case["stderr"] = stderr_path.read_text(encoding="utf-8", errors="replace").rstrip()
        expect(case["exit"] == expected_exit, f"{name}: expected exit {expected_exit}, got {case['exit']}")
        return case

    def run_cases():
        presentation_error = "无窗口模拟不支持 --Panel 或 --Overlay"
        for name, directory, flags, error, simulated in (
            ("wrong-profile", other, ["--List"], "该数据目录没有运行中的 ShyDisplay 实例", True),
            ("wrong-protocol", data, ["--List"], "运行中的实例未接受命令，请检查版本、配置或屏幕状态", False),
            ("ambiguous-monitor", data, ["--MonitorID=DISPLAY", "--Set=0"],
             "显示器身份匹配到多台设备，请用 --List 核对完整身份", True),
            ("panel-rejected", data, ["--Panel"], presentation_error, True),
            ("overlay-rejected", data, ["--MonitorNum=2", "--Set=0", "--Overlay"], presentation_error, True),
        ):
            case = request(name, directory, flags, 1, simulated)
            expect(case["stdout"] == "" and case["stderr"] == error, f"{name}: unexpected rejection output")
            expect(device_values(read_json(hardware)["devices"]) == BASELINE
                   and not (data / "brightness-operation.json").exists(), f"{name}: display write occurred")
            case["passed"] = True

        listed = request("list", data, ["--List"], 0)
        reply = json.loads(listed["stdout"])
        order = [(display["monitor_num"], display["id"]) for display in reply["displays"]]
        expect(order == list(enumerate(BASELINE, start=1)), "list monitor numbers or identities differ")
        expect(device_values(reply["displays"]) == BASELINE and listed["stderr"] == "",
               "list returned different values or an error")
        listed["reply"] = reply
        listed["passed"] = True

        generation = -1
        trace = data / "brightness-operation.json"
        for name, flags, brightness in (
            ("set-zero", ["--MonitorNum=2", "--Set=0"], 0),
            ("restore", ["--MonitorID=C_0", "--Set=38"], BASELINE[CLI_INTERNAL]),
        ):
            case = request(name, data, flags, 0)
            case["reply"] = json.loads(case["stdout"])
            expect(case["reply"] == {"queued": True} and case["stderr"] == "",
                   f"{name}: missing queue acknowledgment")

            def completion():
                last = read_json(trace)
                status = read_json(data / "status.json")
                return last if last["generation"] > generation and status["phase"] == "light" else None

            complete = wait_for(completion, f"{name} readback", guard)
            generation = complete["generation"]
            expect(complete["error"] is None and complete["operation"] == "brightness",
                   f"{name}: worker reported {complete['error']}")
            brightness_writes(complete["outcome"], {CLI_INTERNAL: brightness})
            expect(device_values(read_json(hardware)["devices"]) == {**BASELINE, CLI_INTERNAL: brightness},
                   f"{name}: persisted simulated values differ")
            case["readback"] = complete
            case["passed"] = True

    stdout_path, stderr_path = (evidence / f"server.{stream}.txt" for stream in ("stdout", "stderr"))
    try:
        with stdout_path.open("wb") as stdout, stderr_path.open("wb") as stderr:
            server = launch(argv, data, environment, stdout, stderr)
        report["server_pid"] = server.pid
        owner = wait_for(ready_owner, "hidden simulated controller", guard)
        report["controller_window"] = owner
        run_cases()
    except (OSError, ValueError, KeyError, TypeError) as error:
        report["error"] = f"{type(error).__name__}: {error}"
    finally:
        if server:
            if server.poll() is None:
                valid = owner is not None and any(
                    window["hwnd"] == owner["hwnd"] and window["class"] == owner["class"]
                    for window in observed_windows(server.pid)
                )
                report["close_posted"] = bool(
                    valid and user32.PostMessageW(owner["hwnd"], WM_CLOSE, 0, 0)
                )
                try:
                    server.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    report["forced_stop"] = True
                    # This handle is the process we created with the simulation-only flag.
                    server.terminate()
                    server.wait(timeout=3)
            report["server_exit"] = server.returncode
        report["server_stderr"] = stderr_path.read_text(encoding="utf-8", errors="replace").rstrip()
        report["visible_windows_observed"] = visible_seen
        report["tray_registered"] = (data / "tray.json").exists() or (data / "tray-error.json").exists()
        report["fixture_brightness_restored"] = device_values(read_json(hardware)["devices"]) == BASELINE
        report["settings_unchanged"] = (data / "settings.json").read_bytes() == settings
        report["pending_recovery"] = sorted(path.name for path in data.glob("*recovery.json"))
        report["exe_sha256_after"] = sha256(exe)
        report["passed"] = ("error" not in report and report.get("close_posted") is True
                            and report.get("server_exit") == 0 and not report.get("forced_stop")
                            and not visible_seen and not report["tray_registered"]
                            and report["fixture_brightness_restored"] and report["settings_unchanged"]
                            and not report["pending_recovery"] and initial_hash == report["exe_sha256_after"])
        summary = evidence / "verification.json"
        write_json(summary, report)
        if not report["passed"]:
            print(report.get("error", "cleanup or isolation check failed"), flush=True)
            if report["server_stderr"]:
                print(report["server_stderr"], flush=True)
        print(summary, flush=True)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
