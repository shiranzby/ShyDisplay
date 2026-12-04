//! Incoming desktop-session evidence. Process names only locate a provider;
//! resident services, network heartbeats and outgoing sessions never count.
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    mem::size_of,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{PCWSTR, PWSTR},
    Win32::{
        Foundation::{
            CloseHandle, BOOL, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, LPARAM,
            RPC_E_CHANGED_MODE,
        },
        Storage::FileSystem::{
            CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            Diagnostics::ToolHelp as processes,
            Pipes::*,
            Threading as threading,
        },
        UI::{
            Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Subtree},
            WindowsAndMessaging::{
                EnumWindows, GetSystemMetrics, GetWindowThreadProcessId, IsWindowVisible,
                SM_REMOTESESSION,
            },
        },
    },
};

#[derive(Debug, Serialize)]
pub struct Status {
    pub active: bool,
    pub rdp: bool,
    /// None means unavailable/unconfirmed, rather than an active session.
    pub uu_is_controlled: Option<bool>,
    pub uu_diagnostic: UuDiagnostic,
    pub rustdesk_desktop_sessions: Option<u64>,
    pub todesk_is_controlled: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UuDiagnosticStage {
    ComInitializationFailed,
    GameViewerProcessNotFound,
    GameViewerWindowNotFound,
    UiaCreationFailed,
    ElementFromHandleFailed,
    CreateConditionFailed,
    FindAllFailed,
    ControlledMarkerNotFound,
    ControlledMarkerFound,
    WindowEnumerationFailed,
}

#[derive(Debug, Serialize)]
pub struct UuDiagnostic {
    pub stage: UuDiagnosticStage,
    pub gameviewer_processes: usize,
    pub gameviewer_pids: Vec<u32>,
    pub gameviewer_names: Vec<String>,
    pub matched_windows: usize,
    pub hwnd: Option<isize>,
    pub pid: Option<u32>,
    pub element_count: Option<i32>,
    pub controlled_marker_candidates: usize,
    pub automation_id_matches: usize,
    pub visible_controlled_marker_matches: usize,
    pub name_controlled_marker_matches: usize,
    pub inspected_elements: usize,
    pub hresult: Option<i32>,
}

impl UuDiagnostic {
    fn new(stage: UuDiagnosticStage, gameviewer_entries: &[(u32, String)]) -> Self {
        Self {
            stage,
            gameviewer_processes: gameviewer_entries.len(),
            gameviewer_pids: gameviewer_entries.iter().map(|(pid, _)| *pid).collect(),
            gameviewer_names: gameviewer_entries
                .iter()
                .map(|(_, name)| name.clone())
                .collect(),
            matched_windows: 0,
            hwnd: None,
            pid: None,
            element_count: None,
            controlled_marker_candidates: 0,
            automation_id_matches: 0,
            visible_controlled_marker_matches: 0,
            name_controlled_marker_matches: 0,
            inspected_elements: 0,
            hresult: None,
        }
    }
}

struct UuCheck {
    controlled: Option<bool>,
    diagnostic: UuDiagnostic,
}

pub fn detect() -> Status {
    let rdp = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    // Process presence only locates UU. The active signal comes from its own
    // visible accessibility state and is absent when the client is idle.
    let uu = uu_ui_controlled();
    let rustdesk_desktop_sessions = rustdesk_sessions();
    let todesk_is_controlled = todesk_state();
    Status {
        active: rdp
            || uu.controlled == Some(true)
            || rustdesk_desktop_sessions.is_some_and(|count| count > 0)
            || todesk_is_controlled == Some(true),
        rdp,
        uu_is_controlled: uu.controlled,
        uu_diagnostic: uu.diagnostic,
        rustdesk_desktop_sessions,
        todesk_is_controlled,
    }
}

/// Read UU's visible "被控中" marker through UI Automation. This avoids
/// the private UU IPC protocol, which may change the client state when queried.
fn uu_ui_controlled() -> UuCheck {
    let processes = process_entries();
    let gameviewer_entries: Vec<_> = processes
        .iter()
        .filter(|(_, name)| name.eq_ignore_ascii_case("gameviewer.exe"))
        .cloned()
        .collect();
    let _com = match ComGuard::new() {
        Ok(guard) => guard,
        Err(hresult) => {
            let mut diagnostic = UuDiagnostic::new(
                UuDiagnosticStage::ComInitializationFailed,
                &gameviewer_entries,
            );
            diagnostic.hresult = Some(hresult);
            return UuCheck {
                controlled: None,
                diagnostic,
            };
        }
    };
    let known_pids: HashSet<u32> = processes.iter().map(|(pid, _)| *pid).collect();
    let mut search = UiSearch {
        controlled: false,
        processes,
        known_pids,
        gameviewer_entries,
        automation: None,
        matched_windows: 0,
        last_hwnd: None,
        last_pid: None,
        controlled_marker_candidates: 0,
        automation_id_matches: 0,
        visible_controlled_marker_matches: 0,
        name_controlled_marker_matches: 0,
        inspected_elements: 0,
        diagnostic: None,
    };
    let enumeration_result = unsafe {
        EnumWindows(
            Some(find_uu_window),
            LPARAM((&mut search as *mut UiSearch) as isize),
        )
    };
    let enumeration_ok = enumeration_result.is_ok();
    let diagnostic = search.diagnostic.unwrap_or_else(|| {
        let stage = final_uu_diagnostic_stage(
            enumeration_ok,
            search.gameviewer_entries.len(),
            search.matched_windows,
            search.controlled,
        );
        UuDiagnostic {
            stage,
            gameviewer_processes: search.gameviewer_entries.len(),
            gameviewer_pids: search
                .gameviewer_entries
                .iter()
                .map(|(pid, _)| *pid)
                .collect(),
            gameviewer_names: search
                .gameviewer_entries
                .iter()
                .map(|(_, name)| name.clone())
                .collect(),
            matched_windows: search.matched_windows,
            hwnd: search.last_hwnd,
            pid: search.last_pid,
            element_count: None,
            controlled_marker_candidates: search.controlled_marker_candidates,
            automation_id_matches: search.automation_id_matches,
            visible_controlled_marker_matches: search.visible_controlled_marker_matches,
            name_controlled_marker_matches: search.name_controlled_marker_matches,
            inspected_elements: search.inspected_elements,
            hresult: enumeration_result.err().map(|error| error.code().0),
        }
    });
    let controlled = search.controlled.then_some(true);
    UuCheck {
        controlled,
        diagnostic,
    }
}

fn final_uu_diagnostic_stage(
    enumeration_ok: bool,
    gameviewer_processes: usize,
    matched_windows: usize,
    controlled: bool,
) -> UuDiagnosticStage {
    if !enumeration_ok {
        UuDiagnosticStage::WindowEnumerationFailed
    } else if gameviewer_processes == 0 {
        UuDiagnosticStage::GameViewerProcessNotFound
    } else if matched_windows == 0 {
        UuDiagnosticStage::GameViewerWindowNotFound
    } else if controlled {
        UuDiagnosticStage::ControlledMarkerFound
    } else {
        UuDiagnosticStage::ControlledMarkerNotFound
    }
}

struct ComGuard {
    uninit: bool,
}
impl ComGuard {
    fn new() -> Result<Self, i32> {
        // Use MTA (compatible with WMI on the hardware worker thread and
        // recommended for UI Automation clients). If the thread already entered
        // STA, proceed without calling CoUninitialize on drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() || hr.0 == 1 {
            Ok(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { uninit: false })
        } else {
            Err(hr.0)
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct UiSearch {
    controlled: bool,
    processes: Vec<(u32, String)>,
    known_pids: HashSet<u32>,
    gameviewer_entries: Vec<(u32, String)>,
    automation: Option<IUIAutomation>,
    matched_windows: usize,
    last_hwnd: Option<isize>,
    last_pid: Option<u32>,
    controlled_marker_candidates: usize,
    automation_id_matches: usize,
    visible_controlled_marker_matches: usize,
    name_controlled_marker_matches: usize,
    inspected_elements: usize,
    diagnostic: Option<UuDiagnostic>,
}

unsafe extern "system" fn find_uu_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let search = &mut *(lparam.0 as *mut UiSearch);
    if pid == 0 {
        return BOOL(1);
    }
    let is_uu = search
        .processes
        .iter()
        .any(|(process_id, name)| *process_id == pid && name == "gameviewer.exe");
    if !is_uu {
        if search.known_pids.contains(&pid) {
            return BOOL(1);
        }
        search.known_pids.insert(pid);
        let direct_match = process_path_for_pid(pid)
            .and_then(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.eq_ignore_ascii_case("GameViewer.exe"))
            })
            .unwrap_or(false);
        if !direct_match {
            return BOOL(1);
        }
        search.processes.push((pid, "gameviewer.exe".to_string()));
        if !search
            .gameviewer_entries
            .iter()
            .any(|(process_id, _)| *process_id == pid)
        {
            search
                .gameviewer_entries
                .push((pid, "gameviewer.exe".to_string()));
        }
    }
    search.matched_windows += 1;
    search.last_hwnd = Some(hwnd.0 as isize);
    search.last_pid = Some(pid);
    if search.automation.is_none() {
        match CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
            Ok(value) => search.automation = Some(value),
            Err(error) => {
                let mut diagnostic = UuDiagnostic::new(
                    UuDiagnosticStage::UiaCreationFailed,
                    &search.gameviewer_entries,
                );
                diagnostic.matched_windows = search.matched_windows;
                diagnostic.hwnd = Some(hwnd.0 as isize);
                diagnostic.pid = Some(pid);
                diagnostic.hresult = Some(error.code().0);
                search.diagnostic.get_or_insert(diagnostic);
                return BOOL(1);
            }
        }
    }
    let Some(automation) = search.automation.as_ref() else {
        return BOOL(1);
    };
    let element = match automation.ElementFromHandle(hwnd) {
        Ok(value) => value,
        Err(error) => {
            let mut diagnostic = UuDiagnostic::new(
                UuDiagnosticStage::ElementFromHandleFailed,
                &search.gameviewer_entries,
            );
            diagnostic.matched_windows = search.matched_windows;
            diagnostic.hwnd = Some(hwnd.0 as isize);
            diagnostic.pid = Some(pid);
            diagnostic.hresult = Some(error.code().0);
            search.diagnostic.get_or_insert(diagnostic);
            return BOOL(1);
        }
    };
    let condition = match automation.CreateTrueCondition() {
        Ok(value) => value,
        Err(error) => {
            let mut diagnostic = UuDiagnostic::new(
                UuDiagnosticStage::CreateConditionFailed,
                &search.gameviewer_entries,
            );
            diagnostic.matched_windows = search.matched_windows;
            diagnostic.hwnd = Some(hwnd.0 as isize);
            diagnostic.pid = Some(pid);
            diagnostic.hresult = Some(error.code().0);
            search.diagnostic.get_or_insert(diagnostic);
            return BOOL(1);
        }
    };
    let elements = match element.FindAll(TreeScope_Subtree, &condition) {
        Ok(value) => value,
        Err(error) => {
            let mut diagnostic =
                UuDiagnostic::new(UuDiagnosticStage::FindAllFailed, &search.gameviewer_entries);
            diagnostic.matched_windows = search.matched_windows;
            diagnostic.hwnd = Some(hwnd.0 as isize);
            diagnostic.pid = Some(pid);
            diagnostic.hresult = Some(error.code().0);
            search.diagnostic.get_or_insert(diagnostic);
            return BOOL(1);
        }
    };
    let length = match elements.Length() {
        Ok(value) => value,
        Err(error) => {
            let mut diagnostic =
                UuDiagnostic::new(UuDiagnosticStage::FindAllFailed, &search.gameviewer_entries);
            diagnostic.matched_windows = search.matched_windows;
            diagnostic.hwnd = Some(hwnd.0 as isize);
            diagnostic.pid = Some(pid);
            diagnostic.hresult = Some(error.code().0);
            search.diagnostic.get_or_insert(diagnostic);
            return BOOL(1);
        }
    };
    for index in 0..length {
        if let Ok(child) = elements.GetElement(index) {
            search.inspected_elements += 1;
            if let Ok(name) = child.CurrentName() {
                if name == "被控中" {
                    search.name_controlled_marker_matches += 1;
                    let is_offscreen = child
                        .CurrentIsOffscreen()
                        .map(|value| value.as_bool())
                        .unwrap_or(true);
                    let automation_id_matches = child
                        .CurrentAutomationId()
                        .map(|value| value == "ControllerInfoTitle.controlledStatusLabel")
                        .unwrap_or(false);
                    let _class_name = child.CurrentClassName().ok();
                    search.controlled_marker_candidates += 1;
                    if automation_id_matches {
                        search.automation_id_matches += 1;
                    }
                    if !is_offscreen {
                        search.visible_controlled_marker_matches += 1;
                    }
                    if automation_id_matches && !is_offscreen {
                        search.controlled = true;
                    }
                    let mut diagnostic = UuDiagnostic::new(
                        if search.controlled {
                            UuDiagnosticStage::ControlledMarkerFound
                        } else {
                            UuDiagnosticStage::ControlledMarkerNotFound
                        },
                        &search.gameviewer_entries,
                    );
                    diagnostic.matched_windows = search.matched_windows;
                    diagnostic.hwnd = Some(hwnd.0 as isize);
                    diagnostic.pid = Some(pid);
                    diagnostic.element_count = Some(length);
                    diagnostic.controlled_marker_candidates = search.controlled_marker_candidates;
                    diagnostic.automation_id_matches = search.automation_id_matches;
                    diagnostic.visible_controlled_marker_matches =
                        search.visible_controlled_marker_matches;
                    diagnostic.name_controlled_marker_matches =
                        search.name_controlled_marker_matches;
                    search.diagnostic = Some(diagnostic);
                    if search.controlled {
                        return BOOL(0);
                    }
                }
            }
        }
    }
    BOOL(1)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn rustdesk_sessions() -> Option<u64> {
    let pipe = Pipe::open(r"\\.\pipe\RustDesk\query", "rustdesk.exe")?;
    // Upstream src/ipc.rs counts only authenticated incoming desktop sessions.
    // ControlledSessionCount also includes file/terminal/unauthorized sessions.
    let body = br#"{"t":"VideoConnCount","c":null}"#;
    let mut frame = vec![(body.len() << 2) as u8];
    frame.extend_from_slice(body);
    pipe.write(&frame)?;
    let deadline = Instant::now() + Duration::from_millis(350);
    let mut header = [0u8; 4];
    pipe.read(&mut header[..1], deadline)?;
    let header_size = usize::from((header[0] & 3) + 1);
    if header_size > 1 {
        pipe.read(&mut header[1..header_size], deadline)?;
    }
    let size = (u32::from_le_bytes(header) >> 2) as usize;
    if size > 16 * 1024 {
        return None;
    }
    let mut response = vec![0u8; size];
    pipe.read(&mut response, deadline)?;
    let value: Value = serde_json::from_slice(&response).ok()?;
    parse_rustdesk_count(&value)
}
fn parse_rustdesk_count(value: &Value) -> Option<u64> {
    if value.get("t").and_then(Value::as_str) != Some("VideoConnCount") {
        return None;
    }
    value.get("c").and_then(Value::as_u64)
}

// ToDesk documents -status. Only explicit incoming-session fields/phrases
// count. This adapter still needs real connected/disconnected samples for
// each supported ToDesk version; a generic "online/connected" stays unknown.
fn todesk_state() -> Option<bool> {
    let path = process_path("todesk.exe")?;
    let output = command_output(&path, &["-status"])?;
    parse_todesk_state(&output)
}
fn parse_todesk_state(output: &str) -> Option<bool> {
    if let Ok(value) = serde_json::from_str::<Value>(output) {
        return value
            .get("isControlled")
            .or_else(|| value.get("is_controlled"))
            .and_then(Value::as_bool);
    }
    for line in output.lines().map(str::trim) {
        if matches!(line, "被控中" | "正在被控" | "Being controlled") {
            return Some(true);
        }
        if matches!(line, "未被控" | "Not being controlled") {
            return Some(false);
        }
    }
    None
}
fn command_output(path: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(path)
        .args(args)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let output = child.wait_with_output().ok()?;
                return String::from_utf8(output.stdout).ok();
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(8)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

struct Pipe(HANDLE);
impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
impl Pipe {
    fn open(path: &str, executable: &str) -> Option<Self> {
        let name = wide(path);
        unsafe {
            // No idle wait when the provider is absent; never start a vendor app.
            if !WaitNamedPipeW(PCWSTR(name.as_ptr()), 1).as_bool() {
                return None;
            }
            let pipe = Self(
                CreateFileW(
                    PCWSTR(name.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
                .ok()?,
            );
            let mut pid = 0;
            GetNamedPipeServerProcessId(pipe.0, &mut pid).ok()?;
            if process_name(pid).as_deref() != Some(executable) {
                return None;
            }
            Some(pipe)
        }
    }
    fn write(&self, bytes: &[u8]) -> Option<()> {
        let mut written = 0u32;
        unsafe {
            WriteFile(self.0, Some(bytes), Some(&mut written as *mut u32), None).ok()?;
        }
        (written as usize == bytes.len()).then_some(())
    }
    fn read(&self, bytes: &mut [u8], deadline: Instant) -> Option<()> {
        let mut offset = 0;
        while offset < bytes.len() && Instant::now() < deadline {
            let mut available = 0;
            unsafe {
                PeekNamedPipe(self.0, None, 0, None, Some(&mut available), None).ok()?;
            }
            if available == 0 {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            let size = (bytes.len() - offset).min(available as usize);
            let mut read = 0u32;
            unsafe {
                ReadFile(
                    self.0,
                    Some(&mut bytes[offset..offset + size]),
                    Some(&mut read as *mut u32),
                    None,
                )
                .ok()?;
            }
            if read == 0 {
                return None;
            }
            offset += read as usize;
        }
        (offset == bytes.len()).then_some(())
    }
}
fn process_entries() -> Vec<(u32, String)> {
    unsafe {
        let Ok(snapshot) = processes::CreateToolhelp32Snapshot(processes::TH32CS_SNAPPROCESS, 0)
        else {
            return vec![];
        };
        let mut entry = processes::PROCESSENTRY32W {
            dwSize: size_of::<processes::PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut result = Vec::new();
        if processes::Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
                result.push((
                    entry.th32ProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..length]).to_ascii_lowercase(),
                ));
                if processes::Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        result
    }
}
fn process_name(pid: u32) -> Option<String> {
    process_entries()
        .into_iter()
        .find(|(id, _)| *id == pid)
        .map(|(_, name)| name)
}
fn process_path_for_pid(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle =
            threading::OpenProcess(threading::PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
                .ok()?;
        let mut buffer = [0u16; 32768];
        let mut length = buffer.len() as u32;
        let queried = threading::QueryFullProcessImageNameW(
            handle,
            threading::PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(handle);
        queried.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..length as usize],
        )))
    }
}
fn process_path(name: &str) -> Option<PathBuf> {
    let pid = process_entries()
        .into_iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(name))?
        .0;
    process_path_for_pid(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rustdesk_requires_authenticated_desktop_count() {
        assert_eq!(
            parse_rustdesk_count(&json!({"t":"VideoConnCount","c":2})),
            Some(2)
        );
        assert_eq!(
            parse_rustdesk_count(&json!({"t":"VideoConnCount","c":0})),
            Some(0)
        );
        assert_eq!(
            parse_rustdesk_count(&json!({"t":"ControlledSessionCount","c":2})),
            None
        );
        assert_eq!(
            parse_rustdesk_count(&json!({"t":"VideoConnCount","c":null})),
            None
        );
    }
    #[test]
    fn service_online_is_not_an_incoming_session() {
        for output in [
            "service=running\nnetwork=connected",
            "online",
            "Remote control is enabled",
            "Not connected",
        ] {
            assert_eq!(parse_todesk_state(output), None);
        }
        assert_eq!(parse_todesk_state("被控中"), Some(true));
        assert_eq!(parse_todesk_state("未被控"), Some(false));
    }

    #[test]
    fn final_uu_stage_distinguishes_missing_process_and_window() {
        assert!(matches!(
            final_uu_diagnostic_stage(false, 0, 0, false),
            UuDiagnosticStage::WindowEnumerationFailed
        ));
        assert!(matches!(
            final_uu_diagnostic_stage(true, 0, 0, false),
            UuDiagnosticStage::GameViewerProcessNotFound
        ));
        assert!(matches!(
            final_uu_diagnostic_stage(true, 1, 0, false),
            UuDiagnosticStage::GameViewerWindowNotFound
        ));
        assert!(matches!(
            final_uu_diagnostic_stage(true, 1, 1, true),
            UuDiagnosticStage::ControlledMarkerFound
        ));
    }
}
