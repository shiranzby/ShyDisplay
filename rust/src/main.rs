#![windows_subsystem = "windows"]
mod about;
mod antialias;
mod app;
mod automation_editor;
#[cfg(feature = "direct2d")]
mod d2d;
mod desktop_mouse;
mod diagnostics_editor;
mod display_editor;
mod display_identify;
mod display_picker;
mod editor_ui;
mod guide_dialog;
mod idle_environment;
mod import_editor;
mod local_cli;
mod local_transport;
mod osd;
mod panel;
mod preset_editor;
mod profile_editor;
mod sdr_editor;
mod theme;
mod tray_popup;
mod tray_wheel;
mod vcp_editor;
mod vcp_hotkey_editor;
mod vcp_worker;
mod win;

fn main() {
    let command_line = std::env::args()
        .skip(1)
        .any(|arg| local_cli::is_local_arg(&arg) || arg == "--brightness-command");
    if command_line {
        local_transport::attach_parent_console();
    }
    if let Err(error) = app::run() {
        let background = std::env::args().skip(1).any(|arg| {
            arg.starts_with("--simulate-")
                || matches!(
                    arg.as_str(),
                    "--probe"
                        | "--selftest"
                        | "--restore-simulated-profile"
                        | "--apply-twinkle-import"
                )
                || (arg == "--ui-test" && std::env::var_os("SOG_TEST_WORKAREA").is_some())
        });
        if background || command_line {
            // Report command failures without opening a modal on the work screen.
            eprintln!("{error}");
            std::process::exit(1);
        }
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                None,
                windows::core::PCWSTR(win::wide(&error).as_ptr()),
                windows::core::w!("ShyDisplay"),
                windows::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }
}
