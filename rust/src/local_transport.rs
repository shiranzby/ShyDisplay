use crate::{local_cli, win};
use serde_json::Value;
use std::{
    cell::RefCell,
    io::{self, Write},
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{
            GetLastError, ERROR_ACCESS_DENIED, HWND, LPARAM, LRESULT, WAIT_FAILED, WAIT_TIMEOUT,
            WPARAM,
        },
        System::{
            Console::{
                AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
                STD_OUTPUT_HANDLE,
            },
            DataExchange::COPYDATASTRUCT,
        },
        UI::WindowsAndMessaging::*,
    },
};

const COMMAND: usize = 0x534f_4710;
const TEST_COMMAND: usize = 0x534f_4711;
const RESPONSE: usize = 0x534f_4712;
const REQUEST_LIMIT: usize = 4096;
const RESPONSE_LIMIT: usize = 256 * 1024;
const REPLY_CLASS: PCWSTR = w!("ScreenToggleLocalReply");
type Reply = Result<Value, String>;
pub(crate) type Request = Result<local_cli::LocalRequest, String>;

struct ClientReply {
    controller: HWND,
    body: Option<Reply>,
}

thread_local! {
    static REPLY: RefCell<Option<ClientReply>> = const { RefCell::new(None) };
}

pub(crate) fn attach_parent_console() {
    // Keep inherited redirection handles intact when one stream is piped.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE)
            .ok()
            .filter(|h| !h.is_invalid());
        let err = GetStdHandle(STD_ERROR_HANDLE)
            .ok()
            .filter(|h| !h.is_invalid());
        if (out.is_none() || err.is_none()) && AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            if let Some(handle) = out {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, handle);
            }
            if let Some(handle) = err {
                let _ = SetStdHandle(STD_ERROR_HANDLE, handle);
            }
        }
    }
}

pub(crate) fn print_reply(value: &Value) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value)
        .map_err(|error| format!("无法输出命令结果：{error}"))?;
    writeln!(stdout).map_err(|error| format!("无法输出命令结果：{error}"))
}

#[derive(Clone, Copy)]
pub(crate) struct ReplyTo {
    window: HWND,
    process_id: u32,
}

impl ReplyTo {
    pub(crate) unsafe fn connected(self) -> bool {
        Self::new(self.window).is_some_and(|target| target.process_id == self.process_id)
    }

    unsafe fn new(window: HWND) -> Option<Self> {
        let mut process_id = 0;
        if GetWindowThreadProcessId(window, Some(&mut process_id)) == 0 || process_id == 0 {
            return None;
        }
        Some(Self { window, process_id })
    }

    pub(crate) unsafe fn send(self, controller: HWND, reply: Reply) {
        if !self.connected() {
            return;
        }
        if let Ok(mut payload) = serde_json::to_vec(&reply) {
            if payload.len() > RESPONSE_LIMIT {
                let error: Reply = Err("命令结果超出最大长度".into());
                payload = serde_json::to_vec(&error).expect("static error reply");
            }
            send_copy(self.window, controller, RESPONSE, &payload, 300);
        }
    }
}

/// A COPYDATA pointer is valid only inside the receiving window procedure.
unsafe fn copy_bytes(message: &COPYDATASTRUCT, limit: usize) -> Option<&[u8]> {
    let length = message.cbData as usize;
    if message.lpData.is_null() || !(1..=limit).contains(&length) {
        return None;
    }
    Some(std::slice::from_raw_parts(message.lpData.cast(), length))
}

pub(crate) unsafe fn receive(
    sender: WPARAM,
    data: LPARAM,
    test: bool,
) -> Option<(ReplyTo, Request)> {
    let message = (data.0 as *const COPYDATASTRUCT).as_ref()?;
    if message.dwData != if test { TEST_COMMAND } else { COMMAND } {
        return None;
    }
    let target = ReplyTo::new(HWND(sender.0 as *mut _))?;
    let request = copy_bytes(message, REQUEST_LIMIT)
        .ok_or_else(|| "本机命令长度无效".to_string())
        .and_then(|payload| {
            serde_json::from_slice::<Vec<String>>(payload)
                .map_err(|_| "本机命令无法读取".to_string())
        })
        .and_then(local_cli::parse_flags)
        .and_then(|request| request.ok_or_else(|| "缺少本机命令".into()));
    Some((target, request))
}

pub(crate) unsafe fn is_command(data: LPARAM) -> bool {
    (data.0 as *const COPYDATASTRUCT)
        .as_ref()
        .is_some_and(|message| matches!(message.dwData, COMMAND | TEST_COMMAND))
}

unsafe fn send_copy(
    to: HWND,
    from: HWND,
    code: usize,
    payload: &[u8],
    timeout_ms: u32,
) -> Option<usize> {
    let data = COPYDATASTRUCT {
        dwData: code,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr().cast_mut().cast(),
    };
    let mut result = 0;
    (SendMessageTimeoutW(
        to,
        WM_COPYDATA,
        WPARAM(from.0 as usize),
        LPARAM(std::ptr::from_ref(&data) as isize),
        SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
        timeout_ms,
        Some(&mut result),
    )
    .0 != 0)
        .then_some(result)
}

unsafe extern "system" fn reply_window(
    window: HWND,
    message: u32,
    sender: WPARAM,
    data: LPARAM,
) -> LRESULT {
    if message != WM_COPYDATA {
        return DefWindowProcW(window, message, sender, data);
    }
    let reply = (data.0 as *const COPYDATASTRUCT)
        .as_ref()
        .filter(|message| message.dwData == RESPONSE)
        .and_then(|message| copy_bytes(message, RESPONSE_LIMIT))
        .and_then(|bytes| serde_json::from_slice::<Reply>(bytes).ok());
    REPLY.with_borrow_mut(|slot| {
        if let Some(client) = slot {
            if client.controller.0 as usize == sender.0 && client.body.is_none() && reply.is_some()
            {
                client.body = reply;
                return LRESULT(1);
            }
        }
        LRESULT(0)
    })
}

struct Client(HWND);

impl Drop for Client {
    fn drop(&mut self) {
        REPLY.with_borrow_mut(|slot| *slot = None);
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(crate) unsafe fn forward(controller: HWND, flags: &[String], test: bool) -> Reply {
    let payload = serde_json::to_vec(flags).map_err(|error| error.to_string())?;
    if payload.len() > REQUEST_LIMIT {
        return Err("本机命令过长".into());
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(reply_window),
        hInstance: win::instance(),
        lpszClassName: REPLY_CLASS,
        ..Default::default()
    };
    if RegisterClassW(&class) == 0
        && GetLastError() != windows::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
    {
        return Err("无法注册本机命令回执窗口".into());
    }
    let client = Client(
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            REPLY_CLASS,
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            win::instance(),
            None,
        )
        .map_err(|error| format!("无法创建本机命令回执窗口：{error}"))?,
    );
    // Allow replies from a standard-user controller to an elevated CLI client.
    // `reply_window` still restricts acceptance strictly to `client.controller`.
    let _ = ChangeWindowMessageFilterEx(client.0, WM_COPYDATA, MSGFLT_ALLOW, None);
    REPLY.with_borrow_mut(|slot| {
        *slot = Some(ClientReply {
            controller,
            body: None,
        });
    });
    match send_copy(
        controller,
        client.0,
        if test { TEST_COMMAND } else { COMMAND },
        &payload,
        1_000,
    ) {
        Some(1) => {}
        Some(_) => return Err("运行中的实例未接受命令，请检查版本、配置或屏幕状态".into()),
        None => {
            if GetLastError() == ERROR_ACCESS_DENIED {
                return Err("权限级别不匹配，无法向运行中的实例发送命令".into());
            }
            return Err("未收到实例回执，请先检查当前状态再重试".into());
        }
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        // WM_COPYDATA is sent, not posted. PeekMessage dispatches it here.
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, client.0, 0, 0, PM_NOREMOVE);
        if let Some(reply) = REPLY.with_borrow_mut(|slot| slot.as_mut()?.body.take()) {
            return reply;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("本机命令回执超时，请先核对当前状态再重试".into());
        }
        let wait = MsgWaitForMultipleObjectsEx(
            None,
            remaining.as_millis() as u32,
            QS_SENDMESSAGE,
            MWMO_INPUTAVAILABLE,
        );
        if matches!(wait, WAIT_TIMEOUT | WAIT_FAILED) {
            return Err("未收到本机命令结果，请先核对当前状态再重试".into());
        }
    }
}
