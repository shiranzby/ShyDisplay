//! UI state belongs to this thread. Never hold a RefCell borrow across a Win32 call.
use crate::{
    about as about_window, automation_editor, diagnostics_editor, display_editor, display_identify,
    display_picker::DisplayScope,
    editor_ui, guide_dialog, idle_environment, import_editor,
    local_cli::{self, LocalCliArgs, LocalIntent, LocalOperation, LocalPresentation, LocalRequest},
    local_transport, osd, panel as p, preset_editor, profile_editor, sdr_editor, theme, tray_popup,
    tray_wheel, vcp_editor, vcp_hotkey_editor, vcp_worker,
    win::*,
};
use sog::{
    ambient_light::{self, AmbientController, AmbientDecision},
    automation::{
        evaluate as evaluate_automation, load_if_present as load_automation_if_present,
        load_or_recover, runtime_rules, AutomationAction, AutomationDecision, AutomationRule,
        AutomationTiming, RuntimeAutomationRules,
    },
    brightness::{
        BrightnessAction, BrightnessCommand, BrightnessOperationResult, BrightnessQueue,
        BrightnessState, BrightnessValue, BrightnessWrite, RememberedBrightness,
    },
    brightness_route::{self, Snapshot as BrightnessSnapshot},
    brightness_transition::BrightnessTransition,
    config::*,
    diagnostics,
    engine::{
        measurement_config, Backend, BrightnessAccess, Change, ChangeResult, Device, Engine,
        FileJournal, Inventory, JournalStore, Kind, Outcome, PresentationAck, RestoreBatch,
        ScanRequest, SdrChange, SdrChangeResult,
    },
    gamma_dim,
    i18n::{self, t, tr, Locale},
    idle_dimming::{IdleAction, IdleCompletion, IdleDimming, IdleObservation, IdleRequest},
    idle_restore, import as twinkle_import,
    native::Native,
    physical::{
        apply as apply_physical, pending_ddc_recovery, restore_ddc, run_ddc_toggle, set_ddc_power,
        simulation_devices, DdcOffMode, PhysicalCommand, PhysicalDevice, PhysicalDispatch,
        PhysicalOperationResult, PhysicalPower,
    },
    preset::{
        self, load_or_recover as load_presets, record_writes, resolve as resolve_preset,
        BrightnessPreset, PresetHotkey,
    },
    profile,
    schedule::{LocalMinute, Schedule},
    sdr_recovery::FileSdrRecovery,
    sdr_simulation, sdr_white, storage,
    udp_server::{self, UdpDispatch, UdpHandler, UdpMonitorView, UdpServerHandle},
    updater,
    vcp::{
        parse_capabilities, read_advertised_values, VcpAdjustment, VcpCapability, VcpProperty,
        VcpReading,
    },
};
use std::{
    cell::RefCell,
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet, VecDeque},
    fs,
    hash::{Hash, Hasher},
    mem::size_of,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Devices::Display::GUID_DEVINTERFACE_MONITOR,
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{
            DataExchange::COPYDATASTRUCT, Power::*, Registry::*, RemoteDesktop::*,
            SystemInformation::*, Threading::*,
        },
        UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

pub const WM_PANEL: u32 = WM_APP + 2;
pub const WM_CANCEL_CAPTURE: u32 = WM_APP + 3;
const WM_REPORT: u32 = WM_APP + 4;
const WM_SHOW: u32 = WM_APP + 5;
const WM_CAPTURE_KEY: u32 = WM_APP + 6;
const WM_RELEASE_HOOK: u32 = WM_APP + 7;
pub const WM_CAPTURE_FOCUS: u32 = WM_APP + 17;
const WM_DESKTOP_TOGGLE: u32 = WM_APP + 8;
const WM_DISPLAY_SELECTION: u32 = WM_APP + 9;
const WM_TRAY_BRIGHTNESS: u32 = WM_APP + 10;
pub const WM_TRAY_ACTION: u32 = WM_APP + 11;
const WM_MONITOR_TOPOLOGY: u32 = WM_APP + 12;
const WM_LOCAL_CLI: u32 = WM_APP + 14;
pub const WM_PANEL_BRIGHTNESS: u32 = WM_APP + 15;
const WM_TRAY_LINK: u32 = WM_APP + 16;
const WM_UDP_REQUEST: u32 = WM_APP + 18;
const WM_TRAY: u32 = WM_APP + 1;
const TRAY_ICON_ID: u32 = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const TIMER_CLOCK: usize = 1;
const INTERPOLATION_RETRY_MS: u64 = 5000;
const TIMER_FADE: usize = 2;
const TIMER_SELFTEST: usize = 4;
const TIMER_EDIT: usize = 5;
const TIMER_PHYSICAL: usize = 6;
const TIMER_TRAY_BRIGHTNESS: usize = 7;
const TIMER_PANEL_IDLE: usize = 8;
const PANEL_IDLE_RELEASE_MS: u32 = 180_000;
const TRAY_BRIGHTNESS_INTERVAL_MS: u64 = 200;
const CMD_TOGGLE: usize = 1001;
const CMD_SETTINGS: usize = 1002;
const CMD_ABOUT: usize = 1003;
const CMD_EXIT: usize = 1004;
const CMD_PHYSICAL: usize = 1005;
const CMD_DIAGNOSTICS: usize = 1006;
const CMD_CHECK_UPDATES: usize = 1007;
const CMD_CURSOR: usize = 1100;
const CMD_ORDER: usize = 1200;
const CMD_BRIGHTNESS_UP: usize = 1300;
const CMD_BRIGHTNESS_DOWN: usize = 1301;
const CMD_BRIGHTNESS_CYCLE: usize = 1302;
const CMD_PRESETS: usize = 1303;
const CLI_BRIGHTNESS: usize = 0x534f_4701;
const CLI_BRIGHTNESS_TEST: usize = 0x534f_4702;
const CLI_BRIGHTNESS_LIMIT: usize = 2048;
const CLI_USE_TIME: &str = "use-time";
// Up to 16 property and 16 preset shortcuts, with room for a replacement set.
const DISPLAY_ACTION_HOTKEY_IDS: std::ops::Range<i32> = 200..264;
static NEXT_BACKGROUND_PROPERTY_TICKET: AtomicU64 = AtomicU64::new(1 << 40);
static NEXT_TRAY_PROPERTY_TICKET: AtomicU64 = AtomicU64::new(1 << 48);
static NEXT_VCP_PREFETCH_TICKET: AtomicU64 = AtomicU64::new(1);

fn next_background_property_ticket() -> u64 {
    NEXT_BACKGROUND_PROPERTY_TICKET.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone)]
struct Options {
    dir: PathBuf,
    isolated: bool,
    test: bool,
    selftest: bool,
    silent: bool,
    simulate_brightness: bool,
    simulate_session: bool,
    simulate_automation: bool,
    simulate_physical: bool,
    simulate_presets: bool,
    simulate_sdr_white: bool,
    simulate_vcp: bool,
    simulate_import: bool,
    simulate_diagnostics: bool,
    simulate_udp: bool,
    simulate_gamma: bool,
    simulate_ambient_light: bool,
    simulate_updater: bool,
    cleanup_old_exe: Option<PathBuf>,
    udp_override: Option<Option<u16>>,
    simulate_profile: Option<String>,
    simulate_cli: Option<String>,
    simulate_local_cli: bool,
    simulate_cli_server: bool,
    local_flags: Vec<String>,
    brightness_command: Option<String>,
    brightness_device: Option<String>,
    apply_import: bool,
    twinkle_settings: Option<PathBuf>,
    twinkle_known: Option<PathBuf>,
    twinkle_map: Option<String>,
    restrict_id: Option<String>,
    probe: Option<PathBuf>,
    key: String,
}

const TEST_NO_SHELL_TRAY: &str = "SOG_TEST_NO_SHELL_TRAY";
impl Options {
    fn parse() -> Result<Self, String> {
        let mut args = std::env::args().skip(1);
        let (mut dir, mut test, mut selftest, mut silent) = (None, false, false, false);
        let mut simulate_profile = None;
        let mut simulate_cli = None;
        let mut simulate_local_cli = false;
        let mut simulate_cli_server = false;
        let mut local_flags = Vec::new();
        let mut local_args = LocalCliArgs::default();
        let mut brightness_command = None;
        let mut brightness_device = None;
        let (
            mut simulate_brightness,
            mut simulate_session,
            mut simulate_automation,
            mut simulate_physical,
            mut simulate_presets,
            mut simulate_sdr_white,
            mut simulate_vcp,
            mut simulate_import,
            mut simulate_diagnostics,
            mut simulate_udp,
            mut simulate_gamma,
            mut simulate_ambient_light,
            mut simulate_updater,
            mut apply_import,
        ) = (
            false, false, false, false, false, false, false, false, false, false, false, false,
            false, false,
        );
        let mut cleanup_old_exe: Option<PathBuf> = None;
        let mut udp_override: Option<Option<u16>> = None;
        let (mut twinkle_settings, mut twinkle_known, mut twinkle_map, mut probe, mut restrict_id) =
            (None, None, None, None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--data-dir" => {
                    dir = Some(PathBuf::from(args.next().ok_or("--data-dir 缺少路径")?))
                }
                "--ui-test" => test = true,
                "--selftest" => {
                    selftest = true;
                    test = true;
                }
                "--silent" => silent = true,
                "--simulate-brightness" => simulate_brightness = true,
                "--simulate-session" => simulate_session = true,
                "--simulate-automation" => simulate_automation = true,
                "--simulate-physical" => simulate_physical = true,
                "--simulate-presets" => simulate_presets = true,
                "--simulate-sdr-white" => simulate_sdr_white = true,
                "--simulate-vcp" => simulate_vcp = true,
                "--simulate-local-cli" => simulate_local_cli = true,
                "--simulate-cli-server" => simulate_cli_server = true,
                "--simulate-profile" => {
                    let path = args.next().ok_or("--simulate-profile 缺少前台程序路径")?;
                    if path.trim().is_empty() {
                        return Err("--simulate-profile 缺少前台程序路径".into());
                    }
                    simulate_profile = Some(path);
                }
                "--restore-simulated-profile" => simulate_profile = Some(String::new()),
                "--simulate-cli" => {
                    let command = args.next().ok_or(
                        "--simulate-cli 缺少命令，例如 list、set:50、offset:-5、cycle 或 use-time",
                    )?;
                    simulate_cli = Some(command);
                }
                "--brightness-command" => {
                    let raw = args.next().ok_or("--brightness-command 缺少操作")?;
                    if brightness_command.replace(raw).is_some() {
                        return Err("每次只能发送一个亮度命令".into());
                    }
                }
                "--brightness-device" => {
                    brightness_device =
                        Some(args.next().ok_or("--brightness-device 缺少设备身份")?);
                }
                "--simulate-import" => simulate_import = true,
                "--simulate-diagnostics" => simulate_diagnostics = true,
                "--simulate-udp" => simulate_udp = true,
                "--simulate-gamma" => simulate_gamma = true,
                "--simulate-ambient-light" => simulate_ambient_light = true,
                "--simulate-updater" => simulate_updater = true,
                "--cleanup-old-exe" => {
                    cleanup_old_exe = Some(PathBuf::from(
                        args.next().ok_or("--cleanup-old-exe 缺少路径")?,
                    ));
                }
                other
                    if other.eq_ignore_ascii_case("--udp")
                        || other
                            .split_once('=')
                            .is_some_and(|(k, _)| k.eq_ignore_ascii_case("--udp")) =>
                {
                    let port = match other.split_once('=') {
                        Some((_, raw)) => {
                            let port = raw
                                .trim()
                                .parse::<u16>()
                                .ok()
                                .filter(|&p| p >= 1024)
                                .ok_or("--UDP 端口须为 1024–65535 的整数")?;
                            Some(port)
                        }
                        None => None,
                    };
                    udp_override = Some(port);
                }
                "--apply-twinkle-import" => {
                    apply_import = true;
                    simulate_import = true;
                }
                "--twinkle-settings" => {
                    twinkle_settings = Some(PathBuf::from(
                        args.next().ok_or("--twinkle-settings 缺少路径")?,
                    ))
                }
                "--twinkle-known" => {
                    twinkle_known = Some(PathBuf::from(
                        args.next().ok_or("--twinkle-known 缺少路径")?,
                    ))
                }
                "--twinkle-map" => twinkle_map = Some(args.next().ok_or("--twinkle-map 缺少映射")?),
                "--restrict-id" => {
                    let value = args.next().ok_or("--restrict-id 缺少设备身份")?;
                    if !matches!(value.split_once(':'), Some(("ddc" | "wmi" | "hdr", _))) {
                        return Err("--restrict-id 必须是 ddc:/wmi:/hdr: 设备身份".into());
                    }
                    restrict_id = Some(value);
                }
                "--probe" => {
                    probe = Some(PathBuf::from(args.next().ok_or("--probe 缺少输出路径")?))
                }
                _ => {
                    local_flags.push(arg.clone());
                    if !local_args.take_arg(
                        &arg,
                        &mut args
                            .by_ref()
                            .inspect(|value| local_flags.push(value.clone())),
                    )? {
                        return Err(format!("不支持的参数：{arg}"));
                    }
                }
            }
        }
        let local_command = local_args.finish()?.is_some();
        if simulate_local_cli && (!local_command || dir.is_none()) {
            return Err("--simulate-local-cli 需要本机命令和隔离的 --data-dir".into());
        }
        if selftest && dir.is_none() {
            dir = Some(std::env::temp_dir().join(format!("sog-selftest-{}", std::process::id())));
        }
        if test && dir.is_none() {
            return Err("--ui-test 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_brightness && dir.is_none() {
            return Err("--simulate-brightness 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_session && dir.is_none() {
            return Err("--simulate-session 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_automation && dir.is_none() {
            return Err("--simulate-automation 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_physical && dir.is_none() {
            return Err("--simulate-physical 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_presets && dir.is_none() {
            return Err("--simulate-presets 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_sdr_white && dir.is_none() {
            return Err("--simulate-sdr-white 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_vcp && dir.is_none() {
            return Err("--simulate-vcp 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_profile.is_some() && dir.is_none() {
            return Err("应用亮度模拟必须指定 --data-dir".into());
        }
        if simulate_cli.is_some() && dir.is_none() {
            return Err("--simulate-cli 必须指定 --data-dir，避免修改日用配置".into());
        }
        if brightness_device.is_some() && brightness_command.is_none() && simulate_cli.is_none() {
            return Err("--brightness-device 需要亮度命令".into());
        }
        if brightness_device.is_some()
            && (brightness_command.as_deref() == Some(CLI_USE_TIME)
                || simulate_cli.as_deref() == Some(CLI_USE_TIME))
        {
            return Err("--UseTime 使用亮度规则自己的屏幕范围".into());
        }
        if simulate_import && dir.is_none() {
            return Err("--simulate-import 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_import && twinkle_settings.is_none() {
            return Err("--simulate-import 必须指定 --twinkle-settings".into());
        }
        if simulate_diagnostics && dir.is_none() {
            return Err("--simulate-diagnostics 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_udp && dir.is_none() {
            return Err("--simulate-udp 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_gamma && dir.is_none() {
            return Err("--simulate-gamma 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_ambient_light && dir.is_none() {
            return Err("--simulate-ambient-light 必须指定 --data-dir，避免修改日用配置".into());
        }
        if simulate_updater && dir.is_none() {
            return Err("--simulate-updater 必须指定 --data-dir，避免修改日用配置".into());
        }
        let headless = simulate_brightness
            || simulate_session
            || simulate_automation
            || simulate_physical
            || simulate_presets
            || simulate_sdr_white
            || simulate_vcp
            || simulate_profile.is_some()
            || simulate_cli.is_some()
            || simulate_import
            || simulate_diagnostics
            || simulate_udp
            || simulate_gamma
            || simulate_ambient_light
            || simulate_updater;
        if simulate_cli_server {
            if dir.is_none()
                || headless
                || test
                || silent
                || local_command
                || brightness_command.is_some()
                || probe.is_some()
                || restrict_id.is_some()
            {
                return Err("--simulate-cli-server 只接受独立的 --data-dir".into());
            }
            test = true;
            silent = true;
        }
        if local_command
            && (headless
                || selftest
                || brightness_command.is_some()
                || probe.is_some()
                || restrict_id.is_some()
                || silent
                || (simulate_local_cli && test))
        {
            return Err("本机命令与其他运行方式冲突".into());
        }
        let simulated = test || headless || simulate_local_cli;
        if (simulate_cli.is_some() || brightness_command.is_some())
            && (simulate_brightness
                || simulate_session
                || simulate_automation
                || simulate_physical
                || simulate_presets
                || simulate_sdr_white
                || simulate_vcp
                || simulate_profile.is_some()
                || simulate_import
                || simulate_diagnostics
                || selftest
                || probe.is_some()
                || restrict_id.is_some()
                || (brightness_command.is_some() && simulate_cli.is_some()))
        {
            return Err("亮度命令与其他运行方式冲突".into());
        }
        if cfg!(feature = "development-build") && !simulated && probe.is_none() {
            return Err(
                "开发版请使用 --ui-test --data-dir <隔离目录>，或使用无窗口模拟命令".into(),
            );
        }
        let isolated = dir.is_some();
        let daily_dir = storage::default_dir();
        let dir = dir.unwrap_or_else(|| daily_dir.clone());
        if !dir.is_absolute() {
            return Err("--data-dir 必须是绝对路径".into());
        }
        // Resolve aliases once before choosing the mutex. Two spellings of one
        // profile must never run separate hardware engines against its journal.
        let identity = if brightness_command.is_some() || (local_command && !simulate_local_cli) {
            normal_profile_path(
                fs::canonicalize(&dir).map_err(|e| format!("无法打开目标数据目录：{e}"))?,
            )
        } else {
            canonical_profile(dir.clone())?
        };
        if simulated {
            let canonical = fs::canonicalize(&daily_dir).unwrap_or(daily_dir);
            if profile_key(&identity) == profile_key(&normal_profile_path(canonical)) {
                return Err("模拟运行需要独立数据目录，日用配置不可用于模拟".into());
            }
        }
        let mut hasher = DefaultHasher::new();
        profile_key(&identity).hash(&mut hasher);
        Ok(Self {
            key: format!("{:016x}", hasher.finish()),
            dir,
            isolated,
            test,
            selftest,
            silent,
            simulate_brightness,
            simulate_session,
            simulate_automation,
            simulate_physical,
            simulate_presets,
            simulate_sdr_white,
            simulate_vcp,
            simulate_import,
            simulate_diagnostics,
            simulate_udp,
            simulate_gamma,
            simulate_ambient_light,
            simulate_updater,
            cleanup_old_exe,
            udp_override,
            simulate_profile,
            simulate_cli,
            simulate_local_cli,
            simulate_cli_server,
            local_flags,
            brightness_command,
            brightness_device,
            apply_import,
            twinkle_settings,
            twinkle_known,
            twinkle_map,
            restrict_id,
            probe,
        })
    }
}
fn trigger_press(first: &mut Option<u32>, double: bool, now: u32, interval: u32) -> bool {
    if !double {
        *first = None;
        return true;
    }
    if first
        .take()
        .is_some_and(|previous| now.wrapping_sub(previous) <= interval)
    {
        true
    } else {
        *first = Some(now);
        false
    }
}
fn canonical_profile(dir: PathBuf) -> Result<PathBuf, String> {
    fs::create_dir_all(&dir).map_err(|e| format!("无法准备数据目录：{e}"))?;
    let resolved = fs::canonicalize(&dir).map_err(|e| format!("无法确认数据目录身份：{e}"))?;
    // Keep the normal spelling compatible with the previous release's mutex.
    Ok(normal_profile_path(resolved))
}
fn normal_profile_path(resolved: PathBuf) -> PathBuf {
    let text = resolved.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(path) = text.strip_prefix(r"\\?\") {
        PathBuf::from(path)
    } else {
        resolved
    }
}
fn profile_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}
#[derive(Clone, Debug)]
enum Operation {
    Dark,
    Light,
    Measure,
    Brightness {
        cycle_by_trigger: bool,
        transition_ms: u32,
    },
    BrightnessSnapshot(u64),
    LocalInventory(u64),
    Physical(Option<PhysicalPower>),
    Profile,
    Idle(IdleRequest),
    Property,
    ToggleHdr {
        target_ids: Option<Vec<String>>,
        enable: bool,
    },
    VcpPrefetch {
        ticket: u64,
        display_revision: u64,
        device_id: String,
        binding: Arc<AtomicBool>,
    },
    Quit,
}
struct Work {
    requested_at: Instant,
    op: Operation,
    cfg: Config,
    generation: u64,
    brightness: Option<BrightnessCommand>,
    profile_executable: Option<String>,
    property: Option<PropertyRequest>,
}

enum PropertyAction {
    Vcp(vcp_worker::Action),
    Sdr(sdr_white::Action),
}

impl PropertyAction {
    fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::Vcp(vcp_worker::Action::Editor(
                vcp_editor::Request::Refresh | vcp_editor::Request::ReadCustom(_),
            )) | Self::Sdr(sdr_white::Action::Refresh)
        )
    }
}

struct PropertyRequest {
    ticket: u64,
    device_id: String,
    action: PropertyAction,
    binding: Arc<AtomicBool>,
}

enum PropertyUpdate {
    Vcp(vcp_editor::Update),
    Sdr(sdr_white::Update),
}

impl PropertyUpdate {
    fn pending(&self) -> bool {
        match self {
            Self::Vcp(update) => !update.pending.is_empty(),
            Self::Sdr(update) => update.pending,
        }
    }

    fn succeeded(&self) -> bool {
        match self {
            Self::Vcp(update) => update.report.is_ok(),
            Self::Sdr(update) => update.raw.is_some() && !update.pending,
        }
    }

    fn message(self) -> String {
        match self {
            Self::Vcp(update) => update.message,
            Self::Sdr(update) => update.message,
        }
    }
}

#[derive(Clone, Copy)]
enum PropertyOrigin {
    Editor(HWND),
    TrayPopup(HWND),
    Background,
}

struct PropertyActivity {
    ticket: u64,
    binding: Arc<AtomicBool>,
    origin: PropertyOrigin,
    device_id: String,
    is_write: bool,
    is_vcp_recover: bool,
}

struct DisplayActionHotkeySave {
    editor: HWND,
    registrations: Vec<(Hotkey, i32)>,
    reserved: Vec<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemThemeSource {
    Tray,
    Header,
    Settings,
    Preset,
    Schedule,
}

enum SaveRequest {
    Settings(Box<Config>),
    SystemTheme(SystemTheme),
    LoadImport {
        editor: usize,
        path: PathBuf,
    },
    ApplyImport {
        preview: Box<twinkle_import::ImportPreview>,
        current: Box<Config>,
    },
}

enum Report {
    AutostartError(String),
    SystemTheme(SystemTheme, Result<(), String>),
    AmbientSample(Result<f32, String>),
    Presentation {
        generation: u64,
        dark: bool,
        hidden: bool,
        reply: mpsc::Sender<PresentationAck>,
    },
    Ready {
        result: Result<Outcome, String>,
        dark_pending: bool,
        idle_pending: bool,
        profile_pending: bool,
    },
    Hardware {
        op: Operation,
        generation: u64,
        result: Result<Outcome, String>,
        pending: bool,
    },
    Brightness {
        generation: u64,
        result: Result<BrightnessOperationResult, String>,
    },
    BrightnessSnapshot {
        display_revision: u64,
        generation: u64,
        result: Result<BrightnessSnapshot, String>,
        hdr_states: Vec<sog::native::HdrDisplayState>,
    },
    HdrToggled {
        #[allow(dead_code)]
        target_ids: Option<Vec<String>>,
        enable: bool,
        result: Result<sog::native::HdrToggleReport, String>,
    },
    VcpPrefetched {
        ticket: u64,
        display_revision: u64,
        device_id: String,
        binding: Arc<AtomicBool>,
        update: vcp_editor::Update,
    },
    LocalInventory {
        request: u64,
        generation: u64,
        result: Result<Inventory, String>,
    },
    Physical {
        generation: u64,
        result: Result<Option<PhysicalDispatch>, String>,
        simulated_recovery_pending: bool,
        idle_recovery_pending: bool,
    },
    Profile {
        generation: u64,
        result: Result<profile::ProfileOutcome, String>,
        recovery_pending: bool,
    },
    Idle {
        generation: u64,
        request: IdleRequest,
        result: Result<idle_restore::IdleOutcome, String>,
        recovery_pending: bool,
    },
    Property {
        ticket: u64,
        update: PropertyUpdate,
    },
    Saved {
        cfg: Box<Config>,
        result: Result<(), String>,
    },
    ImportLoaded {
        editor: usize,
        result: Result<Box<(twinkle_import::ImportSource, twinkle_import::ImportPreview)>, String>,
    },
    ImportApplied(Result<twinkle_import::ImportCounts, String>),
    UpdateChecked {
        manual: bool,
        result: Result<updater::UpdateCheckOutcome, String>,
    },
    UpdateStaged {
        manual: bool,
        result: Result<updater::StagedUpdate, String>,
    },
}
enum LocalCommand {
    Received(local_transport::ReplyTo, local_transport::Request),
    Reading {
        reply: local_transport::ReplyTo,
        request: LocalRequest,
        id: u64,
        display_revision: u64,
    },
}

#[derive(Clone, Copy)]
enum BrightnessReapply {
    Startup,
    DisplayEvent,
}

impl BrightnessReapply {
    fn command(
        self,
        cfg: &Config,
        remembered: &BTreeMap<String, RememberedBrightness>,
        remembered_sdr: &BTreeMap<String, u32>,
    ) -> Option<BrightnessCommand> {
        let allowed = |id: &str| matches!(self, Self::Startup) || !cfg.skips_auto_reapply(id);
        let standard: BTreeMap<_, _> = remembered
            .iter()
            .filter(|(id, _)| allowed(id))
            .map(|(id, value)| (id.clone(), *value))
            .collect();
        let sdr: BTreeMap<_, _> = remembered_sdr
            .iter()
            .filter(|(id, value)| {
                allowed(id)
                    && cfg.sdr_as_main_slider_for(id)
                    && (sdr_white::MIN_RAW..=sdr_white::MAX_RAW).contains(value)
            })
            .map(|(id, value)| (id.clone(), *value))
            .collect();
        let device_ids: BTreeSet<_> = standard.keys().chain(sdr.keys()).cloned().collect();
        if device_ids.is_empty() {
            return None;
        }
        Some(BrightnessCommand {
            device_ids: device_ids.into_iter().collect(),
            property: "brightness".into(),
            action: BrightnessAction::RestoreConfirmed { standard, sdr },
        })
    }
}

#[cfg(test)]
mod brightness_reapply_tests {
    use super::*;

    #[test]
    fn display_events_skip_only_the_selected_instance_and_startup_keeps_its_own_setting() {
        let skipped = r"\\?\DISPLAY#ABC123#instance0#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let regular = r"\\?\DISPLAY#ABC123#instance1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let skipped_id = format!("ddc:{skipped}");
        let regular_id = format!("ddc:{regular}");
        let cfg = Config {
            display_preferences: BTreeMap::from([(
                skipped.into(),
                DisplayPreference {
                    skip_auto_reapply: true,
                    ..DisplayPreference::default()
                },
            )]),
            ..Config::default()
        };
        let original = RememberedBrightness {
            value: 179,
            min: 0,
            max: 255,
            access: BrightnessAccess::Vcp10,
        };
        let remembered = BTreeMap::from([
            (skipped_id.clone(), original),
            (regular_id.clone(), original),
        ]);
        let event = BrightnessReapply::DisplayEvent
            .command(&cfg, &remembered, &BTreeMap::new())
            .unwrap();
        assert_eq!(event.device_ids, std::slice::from_ref(&regular_id));
        assert_eq!(
            event.action,
            BrightnessAction::RestoreConfirmed {
                standard: BTreeMap::from([(regular_id, original)]),
                sdr: BTreeMap::new(),
            }
        );
        let startup = BrightnessReapply::Startup
            .command(&cfg, &remembered, &BTreeMap::new())
            .unwrap();
        assert_eq!(
            startup.action,
            BrightnessAction::RestoreConfirmed {
                standard: remembered,
                sdr: BTreeMap::new(),
            }
        );
        assert!(BrightnessReapply::DisplayEvent
            .command(
                &cfg,
                &BTreeMap::from([(skipped_id, original)]),
                &BTreeMap::new(),
            )
            .is_none());
    }
}

struct PendingBrightness {
    command: BrightnessCommand,
    scope: Option<Vec<String>>,
    announce: bool,
    slider: bool,
    not_before_ms: u64,
}

impl PendingBrightness {
    fn slider_references(&self) -> &[String] {
        if !self.slider {
            return &[];
        }
        match &self.command.action {
            BrightnessAction::LinkedPercent { reference, .. } => std::slice::from_ref(reference),
            _ => &self.command.device_ids,
        }
    }
}

#[derive(Default)]
struct TrayClick {
    last: Option<(u32, u32)>,
}

impl TrayClick {
    fn activate(&mut self, event: u32, at: u32, interval: u32) -> bool {
        match event {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | NIN_KEYSELECT => {
                self.last = None;
                event == NIN_KEYSELECT
            }
            WM_LBUTTONUP | NIN_SELECT => {
                // The shell can report both for one release. A new press resets
                // the pair, even if it happened at the same coordinates.
                if self.last.take().is_some_and(|(previous, before)| {
                    previous != event && at.wrapping_sub(before) <= interval
                }) {
                    return false;
                }
                self.last = Some((event, at));
                true
            }
            _ => false,
        }
    }
}

struct App {
    owner: HWND,
    settings: HWND,
    last_panel_page: p::Page,
    tray_popup: HWND,
    profile_editor: HWND,
    display_editor: HWND,
    display_ids: display_identify::Windows,
    import_editor: HWND,
    diagnostics_editor: HWND,
    update_checking: bool,
    update_installing: bool,
    pending_staged_update: Option<updater::StagedUpdate>,
    pending_import: Option<(u64, twinkle_import::ImportPreview)>,
    vcp_editor: HWND,
    vcp_cache: BTreeMap<String, vcp_editor::Update>,
    vcp_prefetch_queue: VecDeque<String>,
    vcp_prefetch_active: Option<(u64, String, u64, Arc<AtomicBool>)>,
    sdr_editor: HWND,
    property_activity: Option<PropertyActivity>,
    hdr_states: Vec<sog::native::HdrDisplayState>,
    hdr_pending: bool,
    vcp_hotkey_editor: HWND,
    display_action_hotkey_registrations: Vec<(Hotkey, i32)>,
    display_action_hotkey_save: Option<DisplayActionHotkeySave>,
    automation_editor: HWND,
    preset_editor: HWND,
    osd: HWND,
    guide_dialog: HWND,
    tray_open_pending: bool,
    tray_contents: Option<tray_popup::Contents>,
    system_theme_pending: Option<SystemThemeSource>,
    brightness_snapshot_pending: Option<(u64, u64)>,
    snapshot_refresh_pending: bool,
    display_power_status: Option<u32>,
    brightness_targets: Vec<String>,
    local_command: Option<LocalCommand>,
    local_request: u64,
    display_revision: u64,
    about: HWND,
    display_picker: HWND,
    display_scope: DisplayScope,
    overlays: Vec<HWND>,
    overlay_capture_excluded: bool,
    displays: Vec<sog::native::DisplayInfo>,
    brightness_state: BrightnessState,
    pending_brightness: Option<PendingBrightness>,
    automation_rules: Vec<AutomationRule>,
    runtime_rules: RuntimeAutomationRules,
    brightness_presets: Vec<preset::BrightnessPreset>,
    app_profiles: Vec<profile::AppProfile>,
    active_profile: Option<String>,
    profile_reconcile: bool,
    profile_recovery_pending: bool,
    profile_retry_after_ms: u64,
    dark_selection: Option<Vec<String>>,
    dark_hdr_off: bool,
    hdr_toggle_until_tick: u64,
    cursor_hidden: bool,
    presentation_trace: Vec<serde_json::Value>,
    opts: Options,
    saved: Config,
    draft: Config,
    saving: bool,
    reserved: Option<i32>,
    hotkey_id: i32,
    hotkey_registered: bool,
    physical_hotkey_id: i32,
    physical_hotkey_registered: bool,
    brightness_hotkey_ids: [Option<i32>; 4],
    brightness_sequence_ids: Vec<Option<i32>>,
    capture: bool,
    capture_target: i32,
    hook: HHOOK,
    mouse_capture_hook: HHOOK,
    captured_down: u32,
    captured_mouse_down: u32,
    first_hotkey: Option<u32>,
    first_physical: Option<u32>,
    physical_request: Option<(u64, Option<Hotkey>)>,
    desired: bool,
    phase: &'static str,
    ready: bool,
    exiting: bool,
    ending_session: bool,
    hardware_done: bool,
    pending_edit: i32,
    fade: u8,
    reports: mpsc::Receiver<Report>,
    reports_tx: mpsc::Sender<Report>,
    work: mpsc::Sender<Work>,
    saves: mpsc::Sender<SaveRequest>,
    generation: Arc<AtomicU64>,
    schedule: Schedule,
    theme_schedule: Schedule,
    idle: IdleDimming,
    media_probe: idle_environment::MediaProbe,
    session_locked: Option<bool>,
    system_suspended: bool,
    automation_resume_at: u64,
    interpolated_brightness_generation: Option<u64>,
    brightness_reapply: Option<BrightnessReapply>,
    message: String,
    taskbar: u32,
    tray_registered: bool,
    last_shell_dark: Option<bool>,
    tray_v4: bool,
    tray_click: TrayClick,
    tray_wheel: Option<tray_wheel::Listener>,
    tray_wheel_steps: tray_wheel::Steps,
    wheel_brightness_delta: i32,
    live_wheel_percent: Option<u32>,
    live_wheel_updated_ms: u64,
    tray_brightness_last_submit_ms: u64,
    announce_brightness: bool,
    desktop_mouse: Option<(
        crate::desktop_mouse::Bindings,
        crate::desktop_mouse::DesktopMouse,
    )>,
    mouse_token: usize,
    udp_server: Option<(UdpServerConfig, UdpServerHandle)>,
    gamma_dim_applied: GammaDimConfig,
    ambient_controller: AmbientController,
    ambient_last_poll_ms: u64,
    ambient_pending: bool,
}

const HDR_TOGGLE_SETTLE_MS: u64 = 4_000;
const GUID_SESSION_DISPLAY_STATUS: windows::core::GUID =
    windows::core::GUID::from_u128(0x2b84c20e_ad23_4ddf_93db_05ffbd7efca5);

fn is_own_hdr_toggle(
    phase: &str,
    hdr_off_active: bool,
    hdr_pending: bool,
    hdr_toggle_until_tick: u64,
    now: u64,
) -> bool {
    hdr_pending
        || now < hdr_toggle_until_tick
        || (hdr_off_active && matches!(phase, "darkening" | "restoring" | "measuring"))
}

impl App {
    fn in_own_hdr_toggle(&self, now: u64) -> bool {
        is_own_hdr_toggle(
            self.phase,
            self.saved.hdr_off || self.dark_hdr_off,
            self.hdr_pending,
            self.hdr_toggle_until_tick,
            now,
        )
    }

    fn can_read_brightness_snapshot(&self) -> bool {
        self.ready && !self.exiting && self.phase == "light" && self.physical_request.is_none()
    }

    fn queue_brightness_snapshot(&mut self) -> Result<(), &'static str> {
        let generation = self.generation.load(Ordering::Acquire);
        let revision = self.display_revision;
        let ticket = (revision, generation);
        if self.brightness_snapshot_pending != Some(ticket) {
            self.work
                .send(Work {
                    requested_at: Instant::now(),
                    op: Operation::BrightnessSnapshot(revision),
                    cfg: self.saved.clone(),
                    generation,
                    brightness: None,
                    profile_executable: None,
                    property: None,
                })
                .map_err(|_| "调光线程已停止，请重启程序")?;
            self.brightness_snapshot_pending = Some(ticket);
        }
        Ok(())
    }

    fn invalidate_display_snapshot(&mut self) {
        self.tray_contents = None;
        self.brightness_targets.clear();
        self.vcp_cache.clear();
        self.vcp_prefetch_queue.clear();
        if let Some((_, _, _, binding)) = &self.vcp_prefetch_active {
            binding.store(false, Ordering::Release);
        }
        clear_pending_slider_brightness(self);
        self.display_revision = self.display_revision.wrapping_add(1);
        self.profile_reconcile = true;
    }
}

fn vcp_cache_key(device_id: &str) -> String {
    let stripped = if let Some((prefix, rest)) = device_id.split_once(':') {
        if prefix.eq_ignore_ascii_case("ddc") || prefix.eq_ignore_ascii_case("hdr") {
            rest
        } else {
            device_id
        }
    } else {
        device_id
    };
    stripped.to_ascii_lowercase()
}

fn hdr_summary(states: &[sog::native::HdrDisplayState]) -> (bool, bool) {
    let supported = states.iter().any(|state| state.supported);
    let enabled = states.iter().any(|state| state.supported && state.enabled);
    (supported, enabled)
}

fn apply_vcp_cache_update(
    cache: &mut BTreeMap<String, vcp_editor::Update>,
    device_id: &str,
    update: &vcp_editor::Update,
    was_recover: bool,
) {
    let key = vcp_cache_key(device_id);
    if !update.pending.is_empty() {
        cache.clear();
        cache.insert(key, update.clone());
    } else if update.report.is_err() {
        cache.remove(&key);
    } else {
        if was_recover
            || cache
                .values()
                .any(|entry| !entry.pending.is_empty() || entry.writable.is_empty())
        {
            cache.clear();
        }
        cache.insert(key, update.clone());
    }
}

fn is_vcp_candidate_id(device_id: &str, test_mode: bool) -> bool {
    if test_mode
        && (device_id.eq_ignore_ascii_case("sim-external")
            || device_id.eq_ignore_ascii_case("ddc:sim-external"))
    {
        return true;
    }
    device_id.strip_prefix("ddc:").is_some_and(valid_display_id)
}

fn enqueue_vcp_prefetch(s: &mut App, snapshot: &BrightnessSnapshot) {
    for device in &snapshot.inventory.devices {
        if device.kind != Kind::External || !is_vcp_candidate_id(&device.id, s.opts.test) {
            continue;
        }
        let key = vcp_cache_key(&device.id);
        if s.vcp_cache.contains_key(&key) {
            continue;
        }
        if s.vcp_prefetch_active
            .as_ref()
            .is_some_and(|(_, active_id, _, _)| vcp_cache_key(active_id) == key)
        {
            continue;
        }
        if s.vcp_prefetch_queue
            .iter()
            .any(|queued| vcp_cache_key(queued) == key)
        {
            continue;
        }
        s.vcp_prefetch_queue.push_back(device.id.clone());
    }
}

fn pump_vcp_prefetch() {
    let work = state(|s| {
        if !s.ready
            || s.exiting
            || s.saving
            || s.capture
            || s.phase != "light"
            || s.property_activity.is_some()
            || s.vcp_prefetch_active.is_some()
            || s.pending_brightness.is_some()
            || !s.overlays.is_empty()
            || s.physical_request.is_some()
            || s.desired
        {
            return None;
        }
        while let Some(device_id) = s.vcp_prefetch_queue.pop_front() {
            if s.vcp_cache.contains_key(&vcp_cache_key(&device_id)) {
                continue;
            }
            let ticket = NEXT_VCP_PREFETCH_TICKET.fetch_add(1, Ordering::Relaxed);
            let display_revision = s.display_revision;
            let binding = Arc::new(AtomicBool::new(true));
            s.vcp_prefetch_active = Some((
                ticket,
                device_id.clone(),
                display_revision,
                Arc::clone(&binding),
            ));
            return Some((
                s.work.clone(),
                Work {
                    requested_at: Instant::now(),
                    op: Operation::VcpPrefetch {
                        ticket,
                        display_revision,
                        device_id,
                        binding,
                    },
                    cfg: s.saved.clone(),
                    generation: s.generation.load(Ordering::Acquire),
                    brightness: None,
                    profile_executable: None,
                    property: None,
                },
            ));
        }
        None
    })
    .flatten();
    if let Some((tx, command)) = work {
        if tx.send(command).is_err() {
            state(|s| s.vcp_prefetch_active = None);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_monitor_detail_state(
    device_id: &str,
    display_name: String,
    channel: String,
    can_vcp: bool,
    hdr: Option<&sog::native::HdrDisplayState>,
    hdr_pending: bool,
    cached: Option<&vcp_editor::Update>,
    loading: bool,
    busy: bool,
    status_override: Option<&str>,
) -> tray_popup::MonitorDetailState {
    let mut contrast = None;
    let mut volume = None;
    let mut input_source = None;
    let mut pending_recovery = false;

    if let Some(update) = cached {
        pending_recovery = !update.pending.is_empty();
        if let Ok(report) = &update.report {
            if let Some(reading) = report
                .readbacks
                .iter()
                .find(|entry| entry.code == 0x12)
                .and_then(|entry| entry.value.as_ref().ok())
            {
                if let Some(max) = reading.maximum.filter(|&m| m > 0) {
                    contrast = Some(tray_popup::VcpSliderState {
                        code: 0x12,
                        current: reading.current.min(max),
                        maximum: max,
                        writable: update.writable.contains(&0x12),
                    });
                }
            }
            if let Some(reading) = report
                .readbacks
                .iter()
                .find(|entry| entry.code == 0x62)
                .and_then(|entry| entry.value.as_ref().ok())
            {
                if let Some(max) = reading.maximum.filter(|&m| m > 0) {
                    volume = Some(tray_popup::VcpSliderState {
                        code: 0x62,
                        current: reading.current.min(max),
                        maximum: max,
                        writable: update.writable.contains(&0x62),
                    });
                }
            }
            if let Some(values) = report
                .advertised
                .iter()
                .find(|feature| feature.code == 0x60)
                .and_then(|feature| feature.values.as_ref())
                .filter(|values| !values.is_empty())
            {
                let current = report
                    .readbacks
                    .iter()
                    .find(|entry| entry.code == 0x60)
                    .and_then(|entry| entry.value.as_ref().ok())
                    .map(|reading| reading.current);
                let options = values
                    .iter()
                    .take(6)
                    .map(|&code| {
                        let code = u32::from(code);
                        (code, vcp_editor::mccs_input_short_label(code))
                    })
                    .collect();
                input_source = Some(tray_popup::InputSourceState {
                    current,
                    options,
                    writable: update.writable.contains(&0x60),
                });
            }
        }
    }

    let hdr_supported = hdr.is_some_and(|state| state.supported);
    let hdr_enabled = hdr.is_some_and(|state| state.supported && state.enabled);
    let status = if let Some(msg) = status_override.filter(|msg| !msg.is_empty()) {
        msg.to_owned()
    } else if loading {
        t("正在读取显示器属性…", "Reading monitor properties…").into()
    } else if busy {
        t("正在应用更改…", "Applying changes…").into()
    } else if let Some(update) = cached {
        if !update.message.is_empty() {
            update.message.clone()
        } else if let Err(error) = &update.report {
            error.clone()
        } else {
            t("已就绪", "Ready").into()
        }
    } else if !can_vcp && hdr_supported {
        t("支持 HDR 与 SDR 白级调节", "Supports HDR & SDR white level").into()
    } else {
        String::new()
    };

    tray_popup::MonitorDetailState {
        device_id: device_id.to_owned(),
        display_name,
        channel,
        loading,
        busy,
        can_vcp,
        hdr_supported,
        hdr_enabled,
        hdr_pending,
        contrast,
        volume,
        input_source,
        pending_recovery,
        status,
    }
}

fn monitor_detail_from_app(
    s: &App,
    device_id: &str,
    cached_override: Option<&vcp_editor::Update>,
    loading: bool,
    busy: bool,
    status_override: Option<&str>,
) -> tray_popup::MonitorDetailState {
    let key = vcp_cache_key(device_id);
    let display = s.tray_contents.as_ref().and_then(|contents| {
        contents
            .displays
            .iter()
            .find(|item| vcp_cache_key(&item.id) == key || item.id.eq_ignore_ascii_case(device_id))
    });
    let hdr = s
        .hdr_states
        .iter()
        .find(|state| sog::native::same_hdr_display(device_id, &state.display_id));
    let display_name = display
        .map(|d| d.name.clone())
        .or_else(|| hdr.map(|h| h.name.clone()))
        .unwrap_or_else(|| device_id.to_owned());
    let channel = display.map(|d| d.channel.clone()).unwrap_or_else(|| {
        if hdr.is_some_and(|h| h.enabled) {
            t("HDR · SDR 白级", "HDR · SDR White").into()
        } else if device_id.starts_with("ddc:") {
            "DDC/CI".into()
        } else {
            "WMI".into()
        }
    });
    let can_vcp = display
        .map(|d| d.can_vcp)
        .unwrap_or_else(|| is_vcp_candidate_id(device_id, s.opts.test));
    let cached = cached_override.or_else(|| s.vcp_cache.get(&key));
    build_monitor_detail_state(
        device_id,
        display_name,
        channel,
        can_vcp,
        hdr,
        s.hdr_pending,
        cached,
        loading,
        busy,
        status_override,
    )
}

pub(crate) unsafe fn vcp_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.vcp_editor == hwnd {
            s.vcp_editor = HWND::default();
        }
    });
}

pub(crate) fn vcp_hotkey_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.vcp_hotkey_editor == hwnd {
            s.vcp_hotkey_editor = HWND::default();
        }
        if let Some(save) = &mut s.display_action_hotkey_save {
            if save.editor == hwnd {
                save.editor = HWND::default();
            }
        }
    });
}

pub(crate) fn cached_vcp_update(device_id: &str) -> Option<vcp_editor::Update> {
    state(|s| s.vcp_cache.get(&vcp_cache_key(device_id)).cloned()).flatten()
}

pub(crate) unsafe fn submit_vcp_editor(
    hwnd: HWND,
    command: vcp_editor::Command,
) -> Result<(), String> {
    if !state(|s| s.vcp_editor == hwnd).unwrap_or(false) {
        return Err("高级显示属性窗口已经关闭".into());
    }
    submit_property(
        PropertyOrigin::Editor(hwnd),
        command.ticket,
        command.device_id,
        PropertyAction::Vcp(vcp_worker::Action::Editor(command.request)),
    )
}

pub(crate) fn sdr_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.sdr_editor == hwnd {
            s.sdr_editor = HWND::default();
        }
    });
}

pub(crate) fn submit_sdr_editor(
    hwnd: HWND,
    ticket: u64,
    device_id: String,
    action: sdr_white::Action,
) -> Result<(), String> {
    if !state(|s| s.sdr_editor == hwnd).unwrap_or(false) {
        return Err("SDR 白级窗口已经关闭".into());
    }
    submit_property(
        PropertyOrigin::Editor(hwnd),
        ticket,
        device_id,
        PropertyAction::Sdr(action),
    )
}

fn submit_property(
    origin: PropertyOrigin,
    ticket: u64,
    device_id: String,
    action: PropertyAction,
) -> Result<(), String> {
    let (work, request) = state(|s| {
        if !s.ready
            || s.exiting
            || s.saving
            || s.capture
            || s.phase != "light"
            || s.property_activity.is_some()
            || !s.overlays.is_empty()
            || !s.display_picker.0.is_null()
            || s.physical_request.is_some()
        {
            return Err::<_, String>("请先完成屏幕切换或保存，再调整高级属性".into());
        }
        let is_write = action.is_write();
        let is_vcp_recover = matches!(
            &action,
            PropertyAction::Vcp(vcp_worker::Action::Editor(vcp_editor::Request::Recover))
        );
        if is_write && matches!(&action, PropertyAction::Vcp(_)) {
            s.vcp_cache.remove(&vcp_cache_key(&device_id));
        }
        let binding = Arc::new(AtomicBool::new(true));
        s.property_activity = Some(PropertyActivity {
            ticket,
            binding: Arc::clone(&binding),
            origin,
            device_id: device_id.clone(),
            is_write,
            is_vcp_recover,
        });
        s.phase = "property";
        Ok((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Property,
                cfg: s.saved.clone(),
                generation: s.generation.load(Ordering::Acquire),
                brightness: None,
                profile_executable: None,
                property: Some(PropertyRequest {
                    ticket,
                    device_id,
                    action,
                    binding,
                }),
            },
        ))
    })
    .ok_or("程序尚未初始化")??;
    work.send(request).map_err(|_| {
        state(|s| {
            s.property_activity = None;
            s.phase = "light";
        });
        "高级显示属性线程已停止".into()
    })
}
thread_local! {static UI:RefCell<Option<App>>=const{RefCell::new(None)};}
// Callbacks below only copy or update Rust values in this closure.
fn state<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    UI.with(|cell| cell.borrow_mut().as_mut().map(f))
}
fn wake(sender: &mpsc::Sender<Report>, owner: usize, report: Report) {
    if sender.send(report).is_ok() {
        unsafe {
            let _ = PostMessageW(HWND(owner as *mut _), WM_REPORT, WPARAM(0), LPARAM(0));
        }
    }
}
fn load(opts: &Options) -> (Config, Option<String>) {
    let path = opts.dir.join("settings.json");
    match fs::read_to_string(&path) {
        Ok(s) => match Config::decode(&s) {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(e)),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !opts.isolated {
                if let Some(root) = std::env::var_os("APPDATA") {
                    let legacy = PathBuf::from(root).join("sog.json");
                    if let Ok(s) = fs::read_to_string(legacy) {
                        return match Config::migrate(&s) {
                            Ok(c) => (c, Some("已读取旧偏好；首次修改时保存新配置".into())),
                            Err(e) => (Config::default(), Some(e)),
                        };
                    }
                }
            }
            (Config::default(), None)
        }
        Err(e) => (
            Config::default(),
            Some(format!("无法读取配置，原文件保留：{e}")),
        ),
    }
}

fn load_brightness_state(opts: &Options) -> BrightnessState {
    fs::read_to_string(opts.dir.join("brightness-state.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn simulation_config(opts: &Options) -> Result<Config, String> {
    let (cfg, error) = load(opts);
    error.map_or(Ok(cfg), Err)
}

fn write_brightness_simulation(opts: &Options) {
    if !opts.isolated {
        return;
    }
    let values = std::collections::BTreeMap::from([
        (
            "sim-external".to_string(),
            BrightnessValue {
                value: 55,
                min: 0,
                max: 100,
            },
        ),
        (
            "sim-internal".to_string(),
            BrightnessValue {
                value: 38,
                min: 10,
                max: 100,
            },
        ),
    ]);
    let mut queue = BrightnessQueue::default();
    queue.submit(
        BrightnessCommand {
            device_ids: vec!["sim-external".into(), "sim-internal".into()],
            property: "brightness".into(),
            action: BrightnessAction::Set(0),
        },
        &values,
    );
    queue.submit(
        BrightnessCommand {
            device_ids: vec!["sim-external".into()],
            property: "contrast".into(),
            action: BrightnessAction::Set(66),
        },
        &values,
    );
    let drained = queue.drain();
    let _ = storage::atomic_json(
        &opts.dir.join("brightness-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "commands": drained,
            "zero_is_valid": true,
            "same_device_properties_are_independent": true
        }),
    );
}

fn run_brightness_simulation(opts: &Options) -> Result<(), String> {
    let mut backend = Sim::new(&opts.dir);
    let command = BrightnessCommand {
        device_ids: vec!["sim-external".into(), "sim-internal".into()],
        property: "brightness".into(),
        action: BrightnessAction::Set(0),
    };
    let result = apply_brightness_command(&mut backend, &Config::default(), &command, &|| true)?;
    storage::atomic_json(
        &opts.dir.join("brightness-runtime-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "operation": "brightness",
            "result": result,
            "backend_state": fs::read_to_string(opts.dir.join("simulated-hardware.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()),
            "queue_properties_are_independent": true,
            "zero_is_valid": true
        }),
    )
}

fn cli_brightness_command(raw: &str, device: Option<&str>) -> Result<BrightnessCommand, String> {
    let action = match raw.split_once(':') {
        Some(("set", value)) => BrightnessAction::SetPercent(
            value
                .parse::<u32>()
                .ok()
                .filter(|value| *value <= 100)
                .ok_or("set 命令需要 0 到 100 的整数")?,
        ),
        Some(("offset", value)) => BrightnessAction::OffsetPercent(
            value
                .parse::<i32>()
                .ok()
                .filter(|value| (-100..=100).contains(value))
                .ok_or("offset 命令需要 -100 到 100 的整数百分比点")?,
        ),
        None if raw == "cycle" => BrightnessAction::CyclePercent(vec![25, 50, 75, 100]),
        _ => return Err("亮度命令无效，请使用 set:0-100、offset:<百分比点> 或 cycle".into()),
    };
    let device_ids = match device {
        Some(id) if id.is_empty() || id.starts_with('@') || id.chars().any(char::is_control) => {
            return Err("请输入完整的显示器设备身份".into())
        }
        Some(id) => vec![id.into()],
        None => vec!["@external".into(), "@internal".into()],
    };
    Ok(BrightnessCommand {
        device_ids,
        property: "brightness".into(),
        action,
    })
}

fn run_cli_simulation(opts: &Options, raw: &str) -> Result<(), String> {
    let device = opts.brightness_device.as_deref();
    let mut cfg = simulation_config(opts)?;
    let (command, transition_ms) = match raw {
        "list" if device.is_none() => (None, 0),
        CLI_USE_TIME => {
            let rules =
                load_automation_if_present(&opts.dir)?.map_or_else(Vec::new, |saved| saved.rules);
            let presets = preset::load(&opts.dir)?;
            let (command, interpolated) =
                time_brightness_command(&rules, &presets, cfg.automation_interpolation_enabled)?;
            cfg.selected_displays = Some(simulated_brightness_scope(&command.device_ids));
            (Some(command), scheduled_transition(&cfg, interpolated))
        }
        _ => (Some(cli_brightness_command(raw, device)?), 0),
    };
    let mut backend = Sim::new(&opts.dir);
    let before = backend.scan()?.devices;
    let result = command
        .as_ref()
        .map(|cmd| apply_brightness(&mut backend, &cfg, cmd, transition_ms, None, &|| true))
        .transpose()?;
    let after = backend.scan()?.devices;
    storage::atomic_json(
        &opts.dir.join("cli-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "command": raw,
            "device": device,
            "before": before,
            "result": result,
            "after": after,
            "no_real_display_write": true,
            "same_command_path_as_panel": true
        }),
    )?;
    if result.is_some_and(|result| result.writes.is_empty() || result.failed_count() != 0) {
        return Err("模拟亮度命令未确认，详见 cli-simulation.json".into());
    }
    Ok(())
}

fn run_local_command_simulation(opts: &Options) -> Result<(), String> {
    let request = local_cli::parse_flags(opts.local_flags.clone())?.ok_or("缺少本机命令")?;
    let mut backend = Sim::new(&opts.dir);
    let mut cfg = simulation_config(opts)?;
    let mut inventory = brightness_inventory(&mut backend, &cfg)?.inventory;
    apply_display_preferences(&mut inventory, &cfg);
    let intent = request.resolve(&inventory.devices)?;
    let result = match intent {
        LocalIntent::List(devices) => {
            serde_json::json!({ "displays": devices, "warnings": inventory.warnings })
        }
        LocalIntent::Brightness(command) => {
            let result = apply_brightness_command(&mut backend, &cfg, &command, &|| true)?;
            if result.writes.is_empty() || result.failed_count() != 0 {
                return Err("模拟本机亮度命令未确认".into());
            }
            serde_json::json!({ "brightness": result })
        }
        LocalIntent::Vcp(command) => {
            let mut worker = vcp_worker::Worker::new(opts.dir.clone(), true, None);
            let update = worker.handle(&vcp_worker::Request {
                device_id: command.device_id,
                request: vcp_worker::Action::Adjust {
                    property: command.property,
                    adjustment: command.adjustment,
                },
                binding: Arc::new(AtomicBool::new(true)),
            });
            let report = update.report?;
            serde_json::json!({
                "vcp": { "advertised": report.advertised, "readbacks": report.readbacks },
                "recovery_pending": !update.pending.is_empty(),
            })
        }
        LocalIntent::UseTime => {
            let rules =
                load_automation_if_present(&opts.dir)?.map_or_else(Vec::new, |saved| saved.rules);
            let presets = preset::load(&opts.dir)?;
            let (command, interpolated) =
                time_brightness_command(&rules, &presets, cfg.automation_interpolation_enabled)?;
            cfg.selected_displays = Some(simulated_brightness_scope(&command.device_ids));
            let result = apply_brightness(
                &mut backend,
                &cfg,
                &command,
                scheduled_transition(&cfg, interpolated),
                None,
                &|| true,
            )?;
            if result.writes.is_empty() || result.failed_count() != 0 {
                return Err("模拟时点亮度命令未确认".into());
            }
            serde_json::json!({ "brightness": result, "interpolated": interpolated })
        }
        LocalIntent::Present => serde_json::json!({ "presentation": true }),
    };
    storage::atomic_json(
        &opts.dir.join("local-cli-simulation.json"),
        &serde_json::json!({
            "result": result,
            "panel_requested": request.presentation.panel,
            "overlay_requested": request.presentation.overlay,
            "devices_after": backend.scan()?.devices,
            "no_real_display_write": true
        }),
    )
}

fn run_simulated_session(opts: &Options) -> Result<(), String> {
    let journal = FileJournal(opts.dir.join("recovery.json"));
    let mut engine = Engine::new(Sim::new(&opts.dir), journal)?;
    let cfg = simulation_config(opts)?;
    let target = BrightnessCommand {
        device_ids: vec!["sim-external".into(), "sim-internal".into()],
        property: "brightness".into(),
        action: BrightnessAction::SetPercent(31),
    };
    let target_result = apply_brightness_command(&mut engine.backend, &cfg, &target, &|| true)?;
    let after_target = engine.backend.scan()?.devices;
    let dark = engine.dark(&cfg, || true)?;
    let after_dark = engine.backend.scan()?.devices;
    let light = engine.light(|| true)?;
    let after_light = engine.backend.scan()?.devices;
    let target_again = apply_brightness_command(&mut engine.backend, &cfg, &target, &|| true)?;
    let after_target_again = engine.backend.scan()?.devices;
    storage::atomic_json(
        &opts.dir.join("display-session-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "sequence": [
                {"operation": "daily_target", "result": target_result, "devices": after_target},
                {"operation": "simulate_dark", "result": dark, "devices": after_dark},
                {"operation": "simulate_light", "result": light, "devices": after_light},
                {"operation": "daily_target_after_recovery", "result": target_again, "devices": after_target_again}
            ],
            "recovery_pending_after_session": engine.has_pending_recovery(),
            "target_is_separate_from_recovery": true,
            "no_real_display_write": true
        }),
    )
}

fn replay_automation_action(
    dir: &std::path::Path,
    action: &AutomationAction,
    presets: &[preset::BrightnessPreset],
    cfg: &Config,
) -> Result<serde_json::Value, String> {
    let mut engine = Engine::new(Sim::new(dir), FileJournal(dir.join("recovery.json")))?;
    let replay = match action {
        AutomationAction::SimulatedDark => serde_json::json!({
            "dark": engine.dark(cfg, || true)?,
        }),
        AutomationAction::SimulatedLight => serde_json::json!({
            "dark": engine.dark(cfg, || true)?,
            "light": engine.light(|| true)?,
        }),
        AutomationAction::SetBrightness(values) => {
            let command = brightness_map_command(values.clone());
            let result = apply_brightness(
                &mut engine.backend,
                cfg,
                &command,
                cfg.automation_transition_ms,
                None,
                &|| true,
            )?;
            serde_json::json!({ "brightness": [result] })
        }
        AutomationAction::ApplyPreset(id) => {
            let preset = find_available_preset(presets, id)?;
            let mut cfg = cfg.clone();
            cfg.selected_displays = None;
            let result = preset
                .command()
                .map(|command| {
                    apply_brightness(
                        &mut engine.backend,
                        &cfg,
                        &command,
                        cfg.automation_transition_ms,
                        None,
                        &|| true,
                    )
                })
                .transpose()?;
            if let Some(target) = preset.system_theme {
                theme::set_system_dark(target.is_dark(), Some(dir))?;
            }
            serde_json::json!({ "preset": id, "brightness": result, "system_theme": preset.system_theme })
        }
        AutomationAction::SetSystemTheme(target) => {
            theme::set_system_dark(target.is_dark(), Some(dir))?;
            serde_json::json!({ "system_theme": target })
        }
        AutomationAction::Sequence(actions) => {
            let mut results = Vec::with_capacity(actions.len());
            for (index, action) in actions.iter().enumerate() {
                results.push(replay_automation_action(
                    &dir.join(format!("step-{index}")),
                    action,
                    presets,
                    cfg,
                )?);
            }
            serde_json::json!({ "sequence": results })
        }
        AutomationAction::PhysicalOff | AutomationAction::PhysicalOn => {
            let mut data = engine.backend.physical_devices.clone();
            let ids = data
                .iter()
                .map(|device| device.id.clone())
                .collect::<Vec<_>>();
            let power = if *action == AutomationAction::PhysicalOn {
                PhysicalPower::On
            } else {
                PhysicalPower::Off
            };
            let mut set_power = |power| {
                set_ddc_power(dir, power, Some(&ids), DdcOffMode::DpmsOff, |command| {
                    apply_physical(&mut data, command)
                })
            };
            if power == PhysicalPower::On {
                set_power(PhysicalPower::Off)?;
            }
            serde_json::json!({ "power": set_power(power)? })
        }
    };
    Ok(serde_json::json!({
        "replay": replay,
        "devices": engine.backend.scan()?.devices,
        "recovery_pending": engine.has_pending_recovery()
    }))
}

fn run_physical_simulation(opts: &Options) -> Result<(), String> {
    let replay_dir = opts
        .dir
        .join(format!("physical-replay-{}", std::process::id()));
    fs::create_dir(&replay_dir)
        .map_err(|error| format!("无法创建独立物理电源回放目录：{error}"))?;
    let mut backend = Sim::new(&replay_dir);
    let selected = [
        backend.physical_devices[0].id.clone(),
        backend.physical_devices[1].id.clone(),
    ];
    let changed = [backend.physical_devices[2].id.clone()];
    let windows = dispatch_physical(
        &mut backend,
        &replay_dir,
        None,
        DdcOffMode::PowerOff,
        &|| true,
    )?;
    let off = dispatch_physical(
        &mut backend,
        &replay_dir,
        Some(&selected),
        DdcOffMode::PowerOff,
        &|| true,
    )?;
    let after_off = backend.physical_devices.clone();
    backend.physical_devices[1].connected = false;
    let partial = dispatch_physical(
        &mut backend,
        &replay_dir,
        Some(&changed),
        DdcOffMode::DpmsOff,
        &|| true,
    )?;
    let after_partial = backend.physical_devices.clone();
    let pending = pending_ddc_recovery(&replay_dir)?;
    backend.physical_devices[1].connected = true;
    let last_id = &selected[1..];
    let retry = restore_ddc(&replay_dir, |command| {
        backend.apply_physical(command, &|| true)
    })?;
    let recovery_cleared = !pending_ddc_recovery(&replay_dir)?;
    let dpms_off = dispatch_physical(
        &mut backend,
        &replay_dir,
        Some(&changed),
        DdcOffMode::DpmsOff,
        &|| true,
    )?;
    let dpms_on = restore_ddc(&replay_dir, |command| {
        backend.apply_physical(command, &|| true)
    })?;
    let matches_ddc =
        |dispatch: &PhysicalDispatch, expected, ids: &[String], remaining: &[String]| {
            matches!(dispatch, PhysicalDispatch::Ddc {
            power,
            outcome,
            recovery_remaining,
            journal_error: None,
        } if *power == expected
            && outcome.requests.iter().map(|request| &request.device_id).eq(ids)
            && recovery_remaining.as_slice() == remaining)
        };
    let passed = matches!(windows, PhysicalDispatch::Windows)
        && matches_ddc(&off, PhysicalPower::Off, &selected, &selected)
        && matches!(&off, PhysicalDispatch::Ddc { outcome, .. }
            if outcome.requests.iter().all(|request| request.sent
                && !request.confirmed && request.reconnect_required))
        && after_off[0..2]
            .iter()
            .all(|device| device.power == PhysicalPower::Off)
        && matches_ddc(&partial, PhysicalPower::On, &selected, last_id)
        && pending
        && after_partial[0].power == PhysicalPower::On
        && after_partial[1].power == PhysicalPower::Off
        && matches_ddc(&retry, PhysicalPower::On, last_id, &[])
        && recovery_cleared
        && matches_ddc(&dpms_off, PhysicalPower::Off, &changed, &changed)
        && matches!(&dpms_off, PhysicalDispatch::Ddc { outcome, .. }
            if outcome.requests.iter().all(|request| request.sent
                && request.confirmed && !request.reconnect_required))
        && matches_ddc(&dpms_on, PhysicalPower::On, &changed, &[])
        && !pending_ddc_recovery(&replay_dir)?
        && backend
            .physical_devices
            .iter()
            .all(|device| device.power == PhysicalPower::On)
        && after_off[2..] == after_partial[2..]
        && after_partial[2..] == backend.physical_devices[2..];
    storage::atomic_json(
        &opts.dir.join("physical-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "passed": passed,
            "sequence": {
                "windows_route": windows,
                "ddc_off": off,
                "ddc_partial_restore_after_reselection": partial,
                "ddc_retry_after_reconnect": retry,
                "recovery_cleared": recovery_cleared,
                "ddc_dpms_off": dpms_off,
                "ddc_dpms_on": dpms_on,
            },
            "selected_ids": selected,
            "changed_selection": changed,
            "after_off": after_off,
            "after_partial_restore": after_partial,
            "devices": backend.physical_devices,
            "no_real_display_write": true
        }),
    )?;
    if !passed {
        return Err("物理电源回放结果不符合恢复约束".into());
    }
    fs::remove_dir(replay_dir).map_err(|error| format!("无法清理已完成的回放目录：{error}"))
}

fn run_vcp_simulation(opts: &Options) -> Result<(), String> {
    let advertised = parse_capabilities("(prot(monitor)vcp(12 60(11 12) 62 D6(01 05) 90))")?;
    let mut values = std::collections::BTreeMap::from([
        ("contrast".to_string(), 50_u32),
        ("volume".to_string(), 20_u32),
        ("power_state".to_string(), 1_u32),
        ("input_source".to_string(), 17_u32),
        ("custom_0x90".to_string(), 4_u32),
    ]);
    let capabilities = [
        VcpCapability {
            property: VcpProperty::Contrast,
            current: 50,
            maximum: 100,
        },
        VcpCapability {
            property: VcpProperty::Volume,
            current: 20,
            maximum: 100,
        },
        VcpCapability {
            property: VcpProperty::PowerState,
            current: 1,
            maximum: 5,
        },
        VcpCapability {
            property: VcpProperty::InputSource,
            current: 17,
            maximum: 255,
        },
        VcpCapability {
            property: VcpProperty::Custom(0x90),
            current: 4,
            maximum: 20,
        },
    ];
    let operations = [
        (VcpProperty::Contrast, 70_i32),
        (VcpProperty::Volume, 35),
        (VcpProperty::PowerState, 5),
        (VcpProperty::InputSource, 18),
        (VcpProperty::Custom(0x90), 12),
    ];
    let mut trace = Vec::new();
    for (property, requested) in operations {
        let capability = capabilities
            .iter()
            .find(|capability| capability.property == property)
            .ok_or_else(|| format!("{}没有能力报告", property.label()))?;
        let key = match property {
            VcpProperty::Contrast => "contrast",
            VcpProperty::Volume => "volume",
            VcpProperty::PowerState => "power_state",
            VcpProperty::InputSource => "input_source",
            VcpProperty::Custom(0x90) => "custom_0x90",
            _ => return Err("模拟属性键缺失".into()),
        };
        let feature = advertised
            .iter()
            .find(|feature| Some(feature.code) == property.code())
            .ok_or_else(|| format!("{}未被设备声明", property.label()))?;
        let value = capability.validate(requested)?;
        if feature
            .values
            .as_ref()
            .is_some_and(|values| !values.iter().any(|&entry| u32::from(entry) == value))
        {
            return Err(format!("{}不支持该枚举值", property.label()));
        }
        let before = values.insert(key.into(), value);
        trace.push(serde_json::json!({
            "property": property,
            "code": property.code(),
            "before": before,
            "requested": requested,
            "confirmed": values.get(key),
        }));
    }
    let readbacks = read_advertised_values(&advertised, |code| {
        let (key, maximum) = match code {
            0x12 => ("contrast", Some(100)),
            0x60 => ("input_source", None),
            0x62 => ("volume", Some(100)),
            0xD6 => ("power_state", None),
            _ => return Err("模拟属性不可读取".into()),
        };
        Ok(VcpReading {
            current: values[key],
            maximum,
        })
    });
    storage::atomic_json(
        &opts.dir.join("vcp-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "capabilities": capabilities,
            "advertised": advertised,
            "readbacks": readbacks,
            "operations": trace,
            "values": values,
            "transaction": vcp_worker::simulate_runtime(&opts.dir)?,
            "no_real_display_write": true,
        }),
    )
}

fn run_preset_simulation(opts: &Options) -> Result<(), String> {
    let loaded = load_presets(&opts.dir)?;
    let cfg = simulation_config(opts)?;
    let runtime_dir = opts.dir.join("preset-runtime");
    let mut backend = Sim::new(&runtime_dir);
    let values = backend
        .scan()?
        .devices
        .into_iter()
        .map(|device| {
            (
                device.id,
                BrightnessValue {
                    value: device.value,
                    min: device.min,
                    max: device.max,
                },
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut results = Vec::new();
    let mut cfg = cfg;
    cfg.selected_displays = None;
    for preset in loaded.presets.iter().filter(|preset| preset.is_available()) {
        let resolution = resolve_preset(preset, &values, &cfg);
        let mut operations = Vec::new();
        let confirmed = if let Some(command) = preset.command() {
            let operation = apply_brightness_command(&mut backend, &cfg, &command, &|| true)?;
            let confirmed = record_writes(&resolution, &operation.writes);
            operations.push(operation);
            confirmed
        } else {
            0
        };
        if let Some(target) = preset.system_theme {
            theme::set_system_dark(target.is_dark(), Some(&runtime_dir))?;
        }
        results.push(serde_json::json!({
            "preset": preset,
            "resolution": resolution,
            "confirmed": confirmed,
            "operations": operations,
            "system_theme": preset.system_theme
        }));
    }
    storage::atomic_json(
        &opts.dir.join("preset-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "presets_source": loaded.source,
            "recovered_from": loaded.recovered_from,
            "results": results,
            "backend_state": fs::read_to_string(runtime_dir.join("simulated-hardware.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()),
            "no_real_display_write": true
        }),
    )
}

fn run_profile_simulation(opts: &Options, executable: &str) -> Result<(), String> {
    // Keep simulated hardware and recovery separate from the screen-off engine.
    let dir = opts.dir.join("profile-runtime");
    let mut backend = Sim::new(&dir);
    let journal = FileJournal(dir.join("profile-recovery.json"));
    let sdr_journal = FileSdrRecovery(dir.join(profile::PROFILE_SDR_RECOVERY_FILE_NAME));
    let profiles = if executable.is_empty() {
        Vec::new()
    } else {
        profile::load(&opts.dir)?
    };
    let selected = profile::select(&profiles, executable);
    let cfg = simulation_config(opts)?;
    let applied = profile::apply(
        &mut backend,
        &journal,
        &sdr_journal,
        selected,
        &cfg,
        &|| true,
    )?;
    let devices_after_apply = backend.scan()?.devices;
    let restored = profile::apply(&mut backend, &journal, &sdr_journal, None, &cfg, &|| true)?;
    storage::atomic_json(
        &opts.dir.join("profile-simulation.json"),
        &serde_json::json!({
            "selected_profile": selected.map(|profile| profile.id.clone()),
            "applied": applied,
            "devices_after_apply": devices_after_apply,
            "restored": restored,
            "devices": backend.scan()?.devices,
            "recovery_exists_after_restore": opts.dir.join("profile-runtime/profile-recovery.json").exists(),
            "no_real_display_write": true,
        }),
    )
}

fn run_import_simulation(opts: &Options) -> Result<(), String> {
    let settings = opts
        .twinkle_settings
        .as_deref()
        .ok_or("--simulate-import 缺少 --twinkle-settings")?;
    let current_ids = opts
        .twinkle_map
        .as_deref()
        .map(|mapping| {
            mapping
                .split(',')
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut preview =
        twinkle_import::preview(settings, opts.twinkle_known.as_deref(), &current_ids)?;
    twinkle_import::write_preview(&opts.dir.join("twinkle-import-preview.json"), &preview)?;
    if opts.apply_import {
        let applied = match twinkle_import::apply(&opts.dir, &preview) {
            Ok(applied) => applied,
            Err(error) => {
                preview.safe_to_apply = false;
                if preview.skipped.is_empty() {
                    preview.skipped.push(error.clone());
                }
                twinkle_import::write_preview(
                    &opts.dir.join("twinkle-import-preview.json"),
                    &preview,
                )?;
                return Err(error);
            }
        };
        storage::atomic_json(
            &opts.dir.join("twinkle-import-applied.json"),
            &serde_json::json!({
                "source": preview.source,
                "preset_count": applied.preset_count,
                "profile_count": applied.profile_count,
                "display_settings_count": applied.display_settings_count,
                "hotkey_count": applied.hotkey_count,
                "profile_file": "app-profiles.json",
                "safe_to_apply": preview.safe_to_apply,
                "backup": if opts.dir.join("brightness-presets.before-twinkle-import.json").exists() {
                    Some("brightness-presets.before-twinkle-import.json")
                } else {
                    None
                },
                "profile_backup": if opts.dir.join("app-profiles.before-twinkle-import.json").exists() {
                    Some("app-profiles.before-twinkle-import.json")
                } else {
                    None
                },
                "settings_backup": if opts.dir.join("settings.before-twinkle-import.json").exists() {
                    Some("settings.before-twinkle-import.json")
                } else {
                    None
                },
                "no_real_display_write": true
            }),
        )?;
    }
    Ok(())
}

fn run_automation_simulation(opts: &Options) -> Result<(), String> {
    let cfg = simulation_config(opts)?;
    let loaded = load_or_recover(&opts.dir)?;
    let rules = loaded.rules;
    let presets = preset::load(&opts.dir)?;
    let runtime = runtime_rules(&rules, &presets);
    let samples = [
        ("monday_night", 20261130, 1380, 0, 1_000_000, None),
        ("sunday_after_midnight", 20261206, 120, 6, 1_100_000, None),
        ("monday_workday", 20261130, 720, 0, 1_200_000, None),
        (
            "manual_override",
            20261130,
            720,
            0,
            1_300_000,
            Some(1_000_001),
        ),
        ("morning_light", 20261201, 420, 1, 1_400_000, None),
    ];
    let decisions = samples
        .into_iter()
        .map(
            |(name, date, minute, weekday, now_ms, last_manual_ms)| -> Result<_, String> {
                // Keep the pure selector as an oracle, but drive the replay with the
                // same display-rule set and Schedule state used by TIMER_CLOCK.
                let selection_decision =
                    evaluate_automation(&runtime.displays, minute, weekday, now_ms, last_manual_ms);
                let mut runtime_schedule = Schedule::default();
                if let Some(manual_ms) = last_manual_ms {
                    runtime_schedule.manual(manual_ms);
                }
                let decision = runtime_schedule
                    .automation_tick_when(date, minute, weekday, now_ms, &runtime.displays, |_| {
                        true
                    })
                    .unwrap_or(AutomationDecision::None);
                let action_replay = match &decision {
                    sog::automation::AutomationDecision::Apply { action, .. } => {
                        let action_dir = opts.dir.join(format!("automation-action-{name}"));
                        Some(replay_automation_action(
                            &action_dir,
                            action,
                            &presets,
                            &cfg,
                        )?)
                    }
                    _ => None,
                };
                Ok(serde_json::json!({
                    "sample": name,
                    "date": date,
                    "minute": minute,
                    "weekday": weekday,
                    "decision": decision.clone(),
                    "selection_decision": selection_decision,
                    "runtime_schedule_decision": decision,
                    "action_replay": action_replay
                }))
            },
        )
        .collect::<Result<Vec<_>, _>>()?;
    let runtime_schedule = replay_runtime_schedule(
        &opts.dir.join("runtime-schedule-roundtrip"),
        &rules,
        &presets,
        &cfg,
    )?;
    let scheduler = replay_scheduled_rules(&opts.dir.join("scheduler-roundtrip"))?;
    let idle = replay_idle_brightness(&opts.dir.join("idle-roundtrip"))?;
    storage::atomic_json(
        &opts.dir.join("automation-simulation.json"),
        &serde_json::json!({
            "simulated": true,
            "rules": rules,
            "rules_source": loaded.source,
            "recovered_from": loaded.recovered_from,
            "decisions": decisions,
            "runtime_schedule": runtime_schedule,
            "scheduler_roundtrip": scheduler,
            "idle_roundtrip": idle,
            "manual_override_window_ms": 600_000,
            "no_real_display_write": true
        }),
    )
}

fn replay_runtime_schedule(
    dir: &Path,
    rules: &[AutomationRule],
    presets: &[BrightnessPreset],
    cfg: &Config,
) -> Result<serde_json::Value, String> {
    let runtime = runtime_rules(rules, presets);
    let mut schedule = Schedule::default();
    let matched =
        schedule.automation_tick_when(20261130, 720, 0, 1_000_000, &runtime.displays, |_| true);
    let action_replay = match matched.as_ref() {
        Some(AutomationDecision::Apply { action, .. }) => Some(replay_automation_action(
            &dir.join("matched-action"),
            action,
            presets,
            cfg,
        )?),
        _ => None,
    };
    let repeated =
        schedule.automation_tick_when(20261130, 720, 0, 1_000_001, &runtime.displays, |_| true);
    let mut manual = Schedule::default();
    manual.manual(1_000_001);
    let deferred =
        manual.automation_tick_when(20261130, 720, 0, 1_000_002, &runtime.displays, |_| true);
    let applicable = matched.is_some();
    let same_occurrence_skipped = repeated.is_none();
    let manual_override_deferred = matches!(
        deferred,
        Some(AutomationDecision::SkippedManualOverride { .. })
    );
    if !applicable || !same_occurrence_skipped || !manual_override_deferred {
        return Err("生产规则转换与 Schedule 隔离回放未达到去重和手动覆盖条件".into());
    }
    Ok(serde_json::json!({
        "source": "runtime_rules+Schedule::automation_tick_when",
        "display_rule_count": runtime.displays.len(),
        "system_theme_rule_count": runtime.system_theme.len(),
        "matched": matched,
        "action_replay": action_replay,
        "same_occurrence_skipped": same_occurrence_skipped,
        "manual_override_deferred": manual_override_deferred
    }))
}

fn save_live_rules(
    dir: &Path,
    schedule: &mut Schedule,
    current: &mut Vec<AutomationRule>,
    next: Vec<AutomationRule>,
) -> Result<(), String> {
    sog::automation::save_rules(dir, &next)?;
    replace_live_rules(schedule, current, next);
    Ok(())
}

fn replace_live_rules(
    schedule: &mut Schedule,
    current: &mut Vec<AutomationRule>,
    next: Vec<AutomationRule>,
) {
    schedule.automation_rules_changed(current, &next);
    *current = next;
}

fn replay_scheduled_rules(dir: &Path) -> Result<serde_json::Value, String> {
    use sog::automation::AutomationTiming;
    let mut backend = Sim::fresh(dir);
    let mut schedule = Schedule::default();
    let mut rules = Vec::new();
    let tick = |schedule: &mut Schedule, rules: &[AutomationRule], minute, allowed| {
        schedule.automation_tick_when(20261130, minute, 0, 1_000_000, rules, |_| allowed)
    };
    let cfg = Config {
        automation_transition_ms: 650,
        ..Config::default()
    };
    let first = AutomationRule {
        id: "fixed-wmi-and-ddc".into(),
        enabled: true,
        priority: 0,
        timing: AutomationTiming::FixedTime,
        start_minute: 720,
        end_minute: 720,
        weekday_mask: 0,
        action: AutomationAction::SetBrightness(BTreeMap::from([
            ("sim-internal".into(), 17),
            ("sim-external".into(), 26),
        ])),
    };
    let before = tick(&mut schedule, &rules, 720, true);
    save_live_rules(dir, &mut schedule, &mut rules, vec![first.clone()])?;
    let deferred = tick(&mut schedule, &rules, 720, false);
    let decision = tick(&mut schedule, &rules, 721, true);
    let Some(AutomationDecision::Apply {
        action: AutomationAction::SetBrightness(values),
        ..
    }) = &decision
    else {
        return Err("隔离日程回放未命中刚保存的亮度规则".into());
    };
    let command = brightness_map_command(values.clone());
    let result = apply_brightness(
        &mut backend,
        &cfg,
        &command,
        cfg.automation_transition_ms,
        None,
        &|| true,
    )?;
    let repeated = tick(&mut schedule, &rules, 722, true);
    let duplicate_rejected = save_live_rules(
        dir,
        &mut schedule,
        &mut rules,
        vec![first.clone(), first.clone()],
    )
    .is_err()
        && rules == [first]
        && load_automation_if_present(dir)?.is_some_and(|saved| saved.rules == rules);
    save_live_rules(dir, &mut schedule, &mut rules, Vec::new())?;
    let deleted = tick(&mut schedule, &rules, 723, true);
    let devices = backend.scan()?.devices;
    if before.is_some()
        || deferred.is_some()
        || repeated.is_some()
        || deleted.is_some()
        || !duplicate_rejected
        || result.confirmed_count() != 2
        || !devices
            .iter()
            .any(|device| device.kind == Kind::Internal && device.value == 17)
        || !devices
            .iter()
            .any(|device| device.kind == Kind::External && device.value == 26)
    {
        return Err("隔离日程回放未达到保存、去重和逐屏回读条件".into());
    }
    Ok(serde_json::json!({
        "decision": decision, "brightness": result, "devices": devices,
        "created_from_empty": before.is_none(),
        "foreground_deferred": deferred.is_none(),
        "same_occurrence_skipped": repeated.is_none(),
        "failed_save_preserved_previous": duplicate_rejected,
        "deleted_immediately": deleted.is_none(),
        "transition_ms": cfg.automation_transition_ms
    }))
}

fn replay_idle_brightness(dir: &Path) -> Result<serde_json::Value, String> {
    let mut backend = Sim::fresh(dir);
    let baseline = backend.scan()?.devices;
    let mut idle = IdleDimming::default();
    let mut sample = IdleObservation {
        last_input_tick: Some(100),
        dim_after_ms: Some(1000),
        ready: true,
        fullscreen: true,
        ..IdleObservation::default()
    };
    let fullscreen_blocked = idle.tick(1_100, sample).is_none();
    sample.fullscreen = false;
    sample.media_playing = true;
    let playback_blocked = idle.tick(1_200, sample).is_none();
    sample.media_playing = false;
    let enter = idle.tick(1_300, sample).ok_or("空闲回放未进入压暗")?;
    let cfg = Config::default();
    let dimmed = idle_restore::enter(&mut backend, dir, &cfg, &|| true)?;
    idle.complete(
        enter,
        1_350,
        IdleCompletion {
            succeeded: dimmed.succeeded(),
            recovery_pending: idle_restore::pending(dir),
        },
    );
    let after_dim = backend.scan()?.devices;
    sample.session_locked = true;
    sample.last_input_tick = Some(1_500);
    let lock_deferred = idle.tick(1_500, sample).is_none() && idle.recovery_pending();
    sample.session_locked = false;
    let restore = idle
        .tick(1_600, sample)
        .ok_or("解锁后没有产生空闲恢复请求")?;
    let restored = idle_restore::restore(&mut backend, dir, &|| true)?;
    let pending = idle_restore::pending(dir);
    idle.complete(
        restore,
        1_750,
        IdleCompletion {
            succeeded: restored.succeeded(),
            recovery_pending: pending,
        },
    );
    let after_restore = backend.scan()?.devices;
    if !fullscreen_blocked
        || !playback_blocked
        || !lock_deferred
        || pending
        || !dimmed.succeeded()
        || !restored.succeeded()
        || after_dim
            .iter()
            .any(|d| d.kind != Kind::Hdr && d.value != d.min)
        || !baseline
            .iter()
            .zip(&after_restore)
            .all(|(a, b)| a.id == b.id && a.value == b.value)
    {
        return Err("隔离空闲回放未达到压暗、抑制和原值恢复条件".into());
    }
    Ok(serde_json::json!({
        "before": baseline, "dimmed": after_dim, "restored": after_restore,
        "fullscreen_blocked": fullscreen_blocked, "media_blocked": playback_blocked,
        "lock_deferred": lock_deferred, "recovery_pending": pending
    }))
}
fn registry(opts: &Options, enabled: bool) -> Result<(), String> {
    if opts.test {
        return isolated_autostart_file(opts, enabled);
    }
    unsafe {
        let sub = if opts.isolated {
            format!("Software\\ShyDisplayTests\\{}", opts.key)
        } else {
            "Software\\Microsoft\\Windows\\CurrentVersion\\Run".into()
        };
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide(&sub).as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_CREATE_SUB_KEY,
            None,
            &mut key,
            None,
        )
        .ok()
        .map_err(|e| e.to_string())?;
        let result = if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let isolated = if opts.isolated {
                format!(" --data-dir \"{}\"", opts.dir.display())
            } else {
                String::new()
            };
            let value = wide(&format!("\"{}\"{isolated} --silent", exe.display()));
            RegSetValueExW(
                key,
                w!("ShyDisplay"),
                0,
                REG_SZ,
                Some(std::slice::from_raw_parts(
                    value.as_ptr().cast(),
                    value.len() * 2,
                )),
            )
            .ok()
            .map_err(|e| e.to_string())
        } else {
            let code = RegDeleteValueW(key, w!("ShyDisplay"));
            if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                code.ok().map_err(|e| e.to_string())
            }
        };
        let _ = RegCloseKey(key);
        result
    }
}

fn isolated_autostart_file(opts: &Options, enabled: bool) -> Result<(), String> {
    let path = opts.dir.join("autostart-command.txt");
    if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let command = format!(
            "\"{}\" --data-dir \"{}\" --ui-test --silent",
            exe.display(),
            opts.dir.display(),
        );
        storage::atomic_write(&path, command.as_bytes())
    } else {
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}
fn save_settings(
    path: &Path,
    cfg: &Config,
    previous_autostart: bool,
    mut set_autostart: impl FnMut(bool) -> Result<(), String>,
) -> Result<(), String> {
    cfg.validate()?;
    match fs::read_to_string(path) {
        Ok(original) => {
            Config::decode(&original).map_err(|e| format!("{e}；请先修复配置文件，未覆盖原件"))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!("无法读取配置 {}：{e}；未覆盖原件", path.display()));
        }
    }
    let changed = previous_autostart != cfg.autostart;
    if changed {
        set_autostart(cfg.autostart)?;
    }
    if let Err(error) = storage::atomic_json(path, cfg) {
        if changed {
            if let Err(rollback) = set_autostart(previous_autostart) {
                return Err(format!("{error}；自启回滚失败：{rollback}"));
            }
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod settings_save_tests {
    use super::*;

    #[test]
    fn unreadable_settings_preserve_original_and_skip_autostart_change() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("test-data-settings-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Invalid UTF-8 is a read error. The file is still replaceable.
        let original = [0xff, 0x01];
        fs::write(&path, original).unwrap();
        let cfg = Config {
            autostart: true,
            ..Config::default()
        };
        let mut changes = Vec::new();
        let result = save_settings(&path, &cfg, false, |enabled| {
            changes.push(enabled);
            Ok(())
        });
        let contents = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::remove_dir(&dir).unwrap();

        assert!(result.unwrap_err().contains("未覆盖原件"));
        assert_eq!(contents, original);
        assert!(changes.is_empty());
    }
}

fn save_loop(
    rx: mpsc::Receiver<SaveRequest>,
    sender: mpsc::Sender<Report>,
    owner: usize,
    opts: Options,
    mut autostart: bool,
) {
    // Repair a missing/stale registration when a validated saved preference
    // already enables it. Keep this serialized with later user save requests.
    if autostart && !opts.simulate_cli_server {
        if let Err(error) = registry(&opts, true) {
            wake(&sender, owner, Report::AutostartError(error));
        }
    }
    for request in rx {
        let cfg = match request {
            SaveRequest::Settings(cfg) => cfg,
            SaveRequest::SystemTheme(target) => {
                let result = theme::set_system_dark(
                    target.is_dark(),
                    opts.test.then_some(opts.dir.as_path()),
                );
                let notify = result.is_ok() && !opts.test;
                wake(&sender, owner, Report::SystemTheme(target, result));
                if notify {
                    theme::notify_system_theme_change();
                }
                continue;
            }
            SaveRequest::LoadImport { editor, path } => {
                let result = (|| {
                    let known = path.with_file_name("known-displays.json");
                    let has_known = known
                        .try_exists()
                        .map_err(|error| format!("无法检查显示器记录：{error}"))?;
                    let source = twinkle_import::ImportSource::load(
                        &path,
                        has_known.then_some(known.as_path()),
                    )?;
                    let preview = source.preview(&[])?;
                    Ok(Box::new((source, preview)))
                })();
                wake(&sender, owner, Report::ImportLoaded { editor, result });
                continue;
            }
            SaveRequest::ApplyImport { preview, current } => {
                let result = twinkle_import::apply_with_defaults(&opts.dir, &preview, &current);
                wake(&sender, owner, Report::ImportApplied(result));
                continue;
            }
        };
        if opts.test {
            if let Some(ms) = fs::read_to_string(opts.dir.join("save-delay-ms"))
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
            {
                thread::sleep(Duration::from_millis(ms.min(2000)));
            }
        }
        let result = save_settings(
            &opts.dir.join("settings.json"),
            &cfg,
            autostart,
            |enabled| registry(&opts, enabled),
        );
        if result.is_ok() {
            autostart = cfg.autostart;
        }
        wake(&sender, owner, Report::Saved { cfg, result });
    }
}

// A persistent simulation exercises the real Engine/journal without touching the desktop.
struct Sim {
    path: PathBuf,
    devices: Vec<Device>,
    physical_devices: Vec<PhysicalDevice>,
    hidden: bool,
}
impl Sim {
    fn new(dir: &std::path::Path) -> Self {
        let path = dir.join("simulated-hardware.json");
        let old = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        Self::initialize(path, old)
    }
    fn fresh(dir: &Path) -> Self {
        Self::initialize(dir.join("simulated-hardware.json"), None)
    }
    fn initialize(path: PathBuf, old: Option<serde_json::Value>) -> Self {
        let devices = old
            .as_ref()
            .and_then(|v| serde_json::from_value(v["devices"].clone()).ok())
            .unwrap_or_else(|| {
                vec![
                    Device {
                        id: "sim-external".into(),
                        name: "模拟 DDC".into(),
                        kind: Kind::External,
                        access: BrightnessAccess::Dxva2,
                        min: 0,
                        value: 72,
                        max: 100,
                    },
                    Device {
                        id: "sim-internal".into(),
                        name: "模拟 WMI".into(),
                        kind: Kind::Internal,
                        access: BrightnessAccess::Dxva2,
                        min: 0,
                        value: 38,
                        max: 100,
                    },
                    Device {
                        id: "sim-hdr".into(),
                        name: "模拟 HDR".into(),
                        kind: Kind::Hdr,
                        access: BrightnessAccess::Dxva2,
                        min: 0,
                        value: 1,
                        max: 1,
                    },
                ]
            });
        Self {
            path,
            devices,
            physical_devices: simulation_devices(),
            hidden: old.is_some_and(|v| v["cursor_hidden"] == true),
        }
    }
    fn persist(&self) -> Result<(), String> {
        storage::atomic_json(
            &self.path,
            &serde_json::json!({"simulated":true,"devices":self.devices,"cursor_hidden":self.hidden}),
        )
    }
}
impl Backend for Sim {
    fn scan(&mut self) -> Result<Inventory, String> {
        Ok(Inventory {
            devices: self.devices.clone(),
            warnings: vec![],
        })
    }
    fn scan_selected(
        &mut self,
        request: ScanRequest,
        selected: Option<&[String]>,
    ) -> Result<Inventory, String> {
        let mut inventory = self.scan_required(request)?;
        inventory.devices.retain(|device| {
            display_is_selected(&device.id, selected)
                || (device.id.starts_with("sim-")
                    && selected.is_some_and(|ids| ids.contains(&device.id)))
        });
        Ok(inventory)
    }
    fn write(&mut self, id: &str, kind: Kind, value: u32) -> Result<(), String> {
        thread::sleep(Duration::from_millis(45));
        self.devices
            .iter_mut()
            .find(|d| d.id == id && d.kind == kind)
            .ok_or("模拟设备不存在")?
            .value = value;
        self.persist()
    }
    fn read(&mut self, id: &str, kind: Kind) -> Result<u32, String> {
        self.devices
            .iter()
            .find(|d| d.id == id && d.kind == kind)
            .map(|d| d.value)
            .ok_or("模拟设备不存在".into())
    }
    fn cursor(&mut self, hidden: bool) -> Result<(), String> {
        self.hidden = hidden;
        self.persist()
    }
    fn remote_active(&self) -> bool {
        false
    }
}
/// Hardware stays on its worker; all visible transitions belong to the UI.
struct Presented<B> {
    inner: B,
    sender: mpsc::Sender<Report>,
    owner: usize,
    generation: Arc<AtomicU64>,
    command_generation: u64,
    op: Operation,
    reveal_delay: u32,
    reveal_on_write: bool,
    test: bool,
}
impl<B: Backend> Backend for Presented<B> {
    fn configure_brightness(&mut self, cfg: &Config) {
        self.inner.configure_brightness(cfg);
    }
    fn set_active_generation(&mut self, expected: Option<u64>) {
        self.inner.set_active_generation(expected);
    }
    fn scan(&mut self) -> Result<Inventory, String> {
        self.inner.scan()
    }
    fn scan_required(&mut self, request: ScanRequest) -> Result<Inventory, String> {
        self.inner.scan_required(request)
    }
    fn scan_selected(
        &mut self,
        request: ScanRequest,
        selected: Option<&[String]>,
    ) -> Result<Inventory, String> {
        self.inner.scan_selected(request, selected)
    }
    fn prepare_restore(
        &mut self,
        entries: &[Device],
        allow_reuse: bool,
    ) -> Result<Vec<String>, String> {
        self.inner.prepare_restore(entries, allow_reuse)
    }
    fn rebind_brightness(&mut self, entries: &[Device]) -> Result<Vec<String>, String> {
        self.inner.rebind_brightness(entries)
    }
    fn read(&mut self, id: &str, kind: Kind) -> Result<u32, String> {
        self.inner.read(id, kind)
    }
    fn write(&mut self, id: &str, kind: Kind, value: u32) -> Result<(), String> {
        self.inner.write(id, kind, value)
    }
    fn active_hdr_display_paths(&mut self) -> Vec<String> {
        self.inner.active_hdr_display_paths()
    }
    fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
        self.inner.sdr_level(id)
    }
    fn standalone_sdr_level(
        &mut self,
        path: &str,
    ) -> Result<Option<(String, String, Kind, u32)>, String> {
        self.inner.standalone_sdr_level(path)
    }
    fn read_sdr(&mut self, id: &str) -> Result<u32, String> {
        self.inner.read_sdr(id)
    }
    fn write_sdr(
        &mut self,
        id: &str,
        raw: u32,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        self.inner.write_sdr(id, raw, current)
    }
    fn apply_sdr(
        &mut self,
        changes: &[SdrChange],
        current: &(dyn Fn() -> bool + Sync),
    ) -> Vec<SdrChangeResult> {
        self.inner.apply_sdr(changes, current)
    }
    fn apply_brightness_batch(
        &mut self,
        changes: &[Change],
        sdr: &[SdrChange],
        current: &(dyn Fn() -> bool + Sync),
    ) -> (Vec<ChangeResult>, Vec<SdrChangeResult>) {
        self.inner.apply_brightness_batch(changes, sdr, current)
    }
    fn cursor(&mut self, hidden: bool) -> Result<(), String> {
        self.inner.cursor(hidden)
    }
    fn remote_active(&self) -> bool {
        self.inner.remote_active()
    }
    fn apply(
        &mut self,
        changes: &[Change],
        current: &(dyn Fn() -> bool + Sync),
    ) -> Vec<ChangeResult> {
        self.inner.apply(changes, current)
    }
    fn apply_restore(
        &mut self,
        changes: &[Change],
        current: &(dyn Fn() -> bool + Sync),
        hidden: bool,
    ) -> RestoreBatch {
        if !self.reveal_on_write || self.test {
            return RestoreBatch {
                changes: self.inner.apply(changes, current),
                presentation: None,
            };
        }
        let (reply, received) = mpsc::channel();
        let posted = AtomicBool::new(false);
        let sender = &self.sender;
        let owner = self.owner;
        let generation = self.command_generation;
        let all_written = || {
            if current() && !posted.swap(true, Ordering::AcqRel) {
                // Only post here: the last write lane immediately starts its
                // read while the UI reveals the desktop independently.
                wake(
                    sender,
                    owner,
                    Report::Presentation {
                        generation,
                        dark: false,
                        hidden,
                        reply: reply.clone(),
                    },
                );
            }
        };
        let changes = self
            .inner
            .apply_with_write_ack(changes, current, &all_written);
        let presentation = if posted.load(Ordering::Acquire) {
            Some(
                received
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|_| PresentationAck {
                        result: Err("界面未确认屏幕与光标切换，恢复记录已保留".into()),
                        at: Instant::now(),
                    }),
            )
        } else {
            None
        };
        RestoreBatch {
            changes,
            presentation,
        }
    }
    fn present(&mut self, dark: bool, hidden: bool) -> Result<(), String> {
        if matches!(self.op, Operation::Measure) {
            return Ok(());
        }
        let current = || self.generation.load(Ordering::Acquire) == self.command_generation;
        if !dark && self.reveal_delay > 0 {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(u64::from(self.reveal_delay)) && current()
            {
                thread::sleep(Duration::from_millis(5));
            }
        }
        if !current() {
            return Err("显示切换已被新指令替代".into());
        }
        let (reply, received) = mpsc::channel();
        wake(
            &self.sender,
            self.owner,
            Report::Presentation {
                generation: self.command_generation,
                dark,
                hidden,
                reply,
            },
        );
        received
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "界面未确认屏幕与光标切换，恢复记录已保留".to_string())?
            .result?;
        if self.test {
            self.inner.present(dark, hidden)?;
        }
        Ok(())
    }
}

trait PhysicalBackend {
    fn apply_physical(
        &mut self,
        command: &PhysicalCommand,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<PhysicalOperationResult, String>;
}

impl PhysicalBackend for Native {
    fn apply_physical(
        &mut self,
        command: &PhysicalCommand,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<PhysicalOperationResult, String> {
        Ok(self.apply_selected_ddc_power(
            Some(&command.device_ids),
            command.power,
            command.off_mode,
            current,
        ))
    }
}

impl PhysicalBackend for Sim {
    fn apply_physical(
        &mut self,
        command: &PhysicalCommand,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<PhysicalOperationResult, String> {
        if !current() {
            return Err("物理电源请求已取消".into());
        }
        apply_physical(&mut self.physical_devices, command)
    }
}

impl<B: PhysicalBackend> PhysicalBackend for Presented<B> {
    fn apply_physical(
        &mut self,
        command: &PhysicalCommand,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<PhysicalOperationResult, String> {
        self.inner.apply_physical(command, current)
    }
}

fn dispatch_physical(
    backend: &mut impl PhysicalBackend,
    dir: &std::path::Path,
    selected: Option<&[String]>,
    off_mode: DdcOffMode,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<PhysicalDispatch, String> {
    if !current() {
        return Err("物理电源请求已取消".into());
    }
    run_ddc_toggle(dir, selected, off_mode, |command| {
        backend.apply_physical(command, current)
    })
}

fn brightness_inventory<B: Backend>(
    backend: &mut B,
    cfg: &Config,
) -> Result<BrightnessSnapshot, String> {
    brightness_route::scan(backend, cfg, cfg.selected_displays.as_deref())
}

fn apply_brightness_command<B: Backend>(
    backend: &mut B,
    cfg: &Config,
    command: &BrightnessCommand,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<BrightnessOperationResult, String> {
    apply_brightness(backend, cfg, command, 0, None, current)
}

fn hdr_disable_blocked_by_sdr_recovery(
    dir: &Path,
    target_ids: Option<&[String]>,
) -> Result<bool, String> {
    let manual = sdr_white::pending_display(dir)?;
    let automatic = pending_automatic_sdr(dir)?;
    let matches_target = |pending_id: &str| match target_ids {
        Some(ids) => {
            let raw_pending = pending_id
                .split_once(':')
                .filter(|(p, _)| p.eq_ignore_ascii_case("hdr") || p.eq_ignore_ascii_case("ddc"))
                .map_or(pending_id, |(_, rest)| rest);
            ids.iter()
                .any(|target| sog::native::same_hdr_display(target, raw_pending))
        }
        None => true,
    };
    Ok(manual.as_deref().is_some_and(matches_target)
        || automatic.iter().any(|id| matches_target(id)))
}

fn pending_automatic_sdr(dir: &Path) -> Result<Vec<String>, String> {
    let mut pending = Vec::new();
    for name in [
        idle_restore::SDR_RECOVERY_FILE_NAME,
        profile::PROFILE_SDR_RECOVERY_FILE_NAME,
    ] {
        pending.extend(FileSdrRecovery(dir.join(name)).load()?.into_keys());
    }
    Ok(pending)
}

fn apply_brightness<B: Backend>(
    backend: &mut B,
    cfg: &Config,
    command: &BrightnessCommand,
    transition_ms: u32,
    recovery_dir: Option<&Path>,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<BrightnessOperationResult, String> {
    let started = Instant::now();
    if !current() {
        return Err("调光请求被新指令替代".into());
    }
    let mut snapshot = brightness_inventory(backend, cfg)?;
    if let Some(dir) = recovery_dir.filter(|_| !snapshot.sdr.is_empty()) {
        snapshot.exclude_manual_sdr(sdr_white::pending_display(dir));
    }
    if let Some(dir) =
        recovery_dir.filter(|_| matches!(command.action, BrightnessAction::RestoreConfirmed { .. }))
    {
        // A remembered target must not overtake restoration of an older baseline.
        let mut pending = pending_automatic_sdr(dir)?;
        for name in [
            idle_restore::RECOVERY_FILE_NAME,
            profile::PROFILE_RECOVERY_FILE_NAME,
        ] {
            if let Some(journal) = FileJournal(dir.join(name)).load()? {
                pending.extend(journal.entries.into_iter().map(|device| device.id));
            }
        }
        snapshot.inventory.devices.retain(|device| {
            if pending
                .iter()
                .any(|id| same_brightness_display(id, &device.id))
            {
                snapshot
                    .inventory
                    .warnings
                    .push(format!("{}：原始亮度尚未恢复，暂缓重应用", device.name));
                false
            } else {
                true
            }
        });
    }
    let devices = &snapshot.inventory.devices;
    let values = devices
        .iter()
        .map(|device| (device.id.clone(), BrightnessValue::from(device)))
        .collect::<BTreeMap<_, _>>();
    let mut seen_ids = BTreeSet::new();
    let resolved_ids = command
        .device_ids
        .iter()
        .flat_map(|id| match id.as_str() {
            "@external" => devices
                .iter()
                .filter(|device| device.kind == Kind::External)
                .map(|device| device.id.clone())
                .collect::<Vec<_>>(),
            "@internal" => devices
                .iter()
                .filter(|device| device.kind == Kind::Internal)
                .map(|device| device.id.clone())
                .collect::<Vec<_>>(),
            "@tray" => devices
                .iter()
                .filter(|device| device.kind != Kind::Hdr && cfg.show_in_tray(&device.id))
                .map(|device| device.id.clone())
                .collect(),
            "@all" => devices.iter().map(|device| device.id.clone()).collect(),
            _ => vec![devices
                .iter()
                .find(|device| same_brightness_display(&device.id, id))
                .map_or_else(|| id.clone(), |device| device.id.clone())],
        })
        .filter(|id| seen_ids.insert(id.to_ascii_lowercase()))
        .collect::<Vec<_>>();
    let missing = resolved_ids
        .iter()
        .filter(|id| !values.contains_key(*id))
        .count();
    let mut resolved = BrightnessCommand {
        device_ids: resolved_ids,
        ..command.clone()
    };
    if let BrightnessAction::LinkedPercent { reference, target } = &command.action {
        let (id, current) = values
            .iter()
            .find(|(id, _)| same_brightness_display(id, reference))
            .ok_or("联动的基准屏已离线，请刷新亮度")?;
        let start = current.percent_with(snapshot.calibration(cfg, id));
        resolved.action = BrightnessAction::OffsetPercent(*target as i32 - start as i32);
    }
    if let BrightnessAction::SetPercentPerDevice(targets) = &command.action {
        resolved.action = BrightnessAction::SetPercentPerDevice(
            resolved
                .device_ids
                .iter()
                .filter_map(|id| {
                    targets
                        .iter()
                        .find(|(target, _)| same_brightness_display(id, target))
                        .map(|(_, value)| (id.clone(), *value))
                })
                .collect(),
        );
    }
    if let BrightnessAction::SetPercentWithOverrides {
        default_percent,
        overrides,
    } = &command.action
    {
        resolved.action = BrightnessAction::SetPercentWithOverrides {
            default_percent: *default_percent,
            overrides: resolved
                .device_ids
                .iter()
                .filter_map(|id| {
                    overrides
                        .iter()
                        .find(|(target, _)| same_brightness_display(id, target))
                        .map(|(_, value)| (id.clone(), *value))
                })
                .collect(),
        };
    }
    if let BrightnessAction::RestoreConfirmed { standard, sdr } = &command.action {
        let matching: BTreeMap<_, _> = resolved
            .device_ids
            .iter()
            .filter_map(|id| {
                let (_, old) = standard
                    .iter()
                    .find(|(target, _)| target.eq_ignore_ascii_case(id))?;
                if snapshot.sdr.contains_key(id) {
                    return None;
                }
                let device = devices.iter().find(|device| device.id == *id)?;
                (device.access == old.access && (device.min, device.max) == (old.min, old.max))
                    .then_some((id.clone(), *old))
            })
            .collect();
        let matching_sdr: BTreeMap<_, _> = resolved
            .device_ids
            .iter()
            .filter_map(|id| {
                let provider = snapshot.sdr.get(id)?;
                let raw = sdr.get(provider).or_else(|| {
                    sdr.iter()
                        .find(|(target, _)| same_brightness_display(target, id))
                        .map(|(_, value)| value)
                })?;
                (sdr_white::MIN_RAW..=sdr_white::MAX_RAW)
                    .contains(raw)
                    .then_some((id.clone(), *raw))
            })
            .collect();
        if matching.len() + matching_sdr.len() + missing != resolved.device_ids.len() {
            snapshot
                .inventory
                .warnings
                .push("部分屏幕的亮度接口或量程已变化，保留当前亮度".into());
        }
        resolved.action = BrightnessAction::RestoreConfirmed {
            standard: matching,
            sdr: matching_sdr,
        };
    }
    let transition_targets = match &resolved.action {
        BrightnessAction::SetPercentPerDevice(targets) if transition_ms > 500 => {
            Some(targets.clone())
        }
        _ => None,
    };
    let mut queue = BrightnessQueue::default();
    queue.submit_calibrated(resolved, &values, |id| snapshot.calibration(cfg, id));

    let mut result = BrightnessOperationResult {
        warnings: std::mem::take(&mut snapshot.inventory.warnings),
        ..BrightnessOperationResult::default()
    };
    if missing != 0 {
        result
            .warnings
            .push(format!("{missing} 个目标不在当前可调光范围内"));
    }
    let mut changes = Vec::new();
    let mut sdr_changes = Vec::new();
    for (device_id, property, requested) in queue.drain() {
        let Some(device) = devices.iter().find(|device| device.id == device_id) else {
            continue;
        };
        if property != "brightness" {
            result.writes.push(BrightnessWrite {
                device_id,
                property,
                requested,
                before: Some(device.value),
                after: None,
                confirmed_percent: None,
                confirmed: false,
                verify_reads: 0,
                error: Some("当前模拟与原生逐屏入口只接通亮度通道".into()),
            });
            continue;
        }
        if let Some(change) = snapshot.sdr_change(device, requested) {
            sdr_changes.push(change);
        } else {
            changes.push(Change {
                device: device.clone(),
                value: requested,
            });
        }
    }

    if let Some(percentages) = transition_targets.as_ref().filter(|_| {
        changes
            .iter()
            .any(|change| change.device.value != change.value)
            || sdr_changes
                .iter()
                .any(|change| change.before != change.value)
    }) {
        apply_brightness_frames(
            backend,
            cfg,
            (&changes, &sdr_changes),
            percentages,
            transition_ms,
            current,
        )?;
    }
    if !current() {
        return Err("调光请求被新指令替代".into());
    }
    let (changes_result, sdr_result) =
        brightness_route::apply(backend, cfg, &changes, &sdr_changes, current);
    for change in changes_result {
        let confirmed = matches!(change.result, Ok(true));
        let error = match &change.result {
            Ok(true) => None,
            Ok(false) => Some("调光请求被新指令替代".into()),
            Err(error) => Some(error.clone()),
        };
        let Some(applied) = changes.iter().find(|item| item.device.id == change.id) else {
            continue;
        };
        let requested = applied.value;
        if confirmed {
            result.remembered.insert(
                change.id.clone(),
                RememberedBrightness {
                    value: requested,
                    min: applied.device.min,
                    max: applied.device.max,
                    access: applied.device.access,
                },
            );
        }
        result.writes.push(BrightnessWrite {
            device_id: change.id.clone(),
            property: "brightness".into(),
            requested,
            before: Some(applied.device.value),
            after: confirmed.then_some(requested),
            confirmed_percent: values.get(&change.id).filter(|_| confirmed).map(|value| {
                BrightnessValue {
                    value: requested,
                    ..*value
                }
                .percent_with(cfg.calibration_for(&change.id))
            }),
            confirmed,
            verify_reads: change.verify_reads,
            error,
        });
        result.elapsed_ms = result.elapsed_ms.max(change.elapsed_ms.ceil() as u32);
    }
    for change in sdr_result {
        let error = change
            .error
            .or_else(|| (!change.confirmed).then_some("调光请求被新指令替代".into()));
        if change.confirmed {
            result
                .remembered_sdr
                .insert(change.device_id, change.requested);
        }
        result.writes.push(BrightnessWrite {
            device_id: change.logical_id,
            property: "brightness".into(),
            requested: change.requested,
            before: Some(change.before),
            after: change.after,
            confirmed_percent: change
                .confirmed
                .then(|| brightness_route::sdr_percent(change.requested)),
            confirmed: change.confirmed,
            verify_reads: change.verify_reads,
            error,
        });
        result.elapsed_ms = result.elapsed_ms.max(change.elapsed_ms.ceil() as u32);
    }
    result.elapsed_ms = result
        .elapsed_ms
        .max(started.elapsed().as_millis().min(u32::MAX as u128) as u32);
    Ok(result)
}

fn apply_brightness_frames(
    backend: &mut impl Backend,
    cfg: &Config,
    batch: (&[Change], &[SdrChange]),
    percentages: &BTreeMap<String, u32>,
    duration_ms: u32,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let (changes, sdr) = batch;
    let mut last_raw = BTreeMap::new();
    let mut targets: BTreeMap<_, _> = changes
        .iter()
        .filter(|change| change.device.value != change.value)
        .filter_map(|change| {
            let id = &change.device.id;
            let to = *percentages.get(id)?;
            let from = BrightnessValue::from(&change.device).percent_with(cfg.calibration_for(id));
            last_raw.insert(id.clone(), change.device.value);
            Some((id.clone(), (from, to)))
        })
        .collect();
    for change in sdr.iter().filter(|change| change.before != change.value) {
        let id = &change.logical_id;
        if let Some(to) = percentages.get(id) {
            last_raw.insert(id.clone(), change.before);
            targets.insert(
                id.clone(),
                (brightness_route::sdr_percent(change.before), *to),
            );
        }
    }
    if targets.is_empty() || targets.values().all(|(from, to)| from == to) {
        return Ok(());
    }
    let target_count = targets.len();
    let duration_ms = u64::from(duration_ms);
    let transition = BrightnessTransition::new(targets, 0, duration_ms, 1)?;
    let start = Instant::now();
    let mut unavailable = BTreeSet::new();
    let mut due_ms = 500.min(duration_ms);
    loop {
        if unavailable.len() >= target_count {
            return Ok(());
        }
        let elapsed = start.elapsed().as_millis() as u64;
        if !current() {
            return Err("调光请求被新指令替代".into());
        }
        if elapsed < due_ms {
            thread::sleep(Duration::from_millis((due_ms - elapsed).min(20)));
            continue;
        }
        let frame = transition.sample(elapsed).expect("monotonic elapsed time");
        if frame.finished {
            return Ok(());
        }
        let batch = changes
            .iter()
            .filter_map(|change| {
                let id = &change.device.id;
                let percent = *frame.percentages.get(id)?;
                let original = last_raw.get_mut(id)?;
                let raw = BrightnessValue::from(&change.device)
                    .raw_at_percent(percent, cfg.calibration_for(id));
                if raw == *original || unavailable.contains(id) {
                    return None;
                }
                *original = raw;
                Some(Change {
                    device: change.device.clone(),
                    value: raw,
                })
            })
            .collect::<Vec<_>>();
        let sdr_batch: Vec<_> = sdr
            .iter()
            .filter_map(|change| {
                let id = &change.logical_id;
                let percent = *frame.percentages.get(id)?;
                let original = last_raw.get_mut(id)?;
                let raw = brightness_route::sdr_raw_at_percent(percent);
                if raw == *original || unavailable.contains(id) {
                    return None;
                }
                let frame = SdrChange {
                    before: *original,
                    value: raw,
                    ..change.clone()
                };
                *original = raw;
                Some(frame)
            })
            .collect();
        let (standard, white) = brightness_route::apply(backend, cfg, &batch, &sdr_batch, current);
        for completed in standard {
            if !matches!(completed.result, Ok(true)) {
                unavailable.insert(completed.id);
            }
        }
        for completed in white {
            if !completed.confirmed {
                unavailable.insert(completed.logical_id);
            }
        }
        // Skip elapsed frames instead of queueing writes a slow monitor missed.
        due_ms = (elapsed + 500).min(duration_ms);
    }
}

struct TriggerCycle {
    key: Hotkey,
    levels: Vec<u32>,
    position: usize,
}

fn apply_trigger_cycle<B: Backend>(
    backend: &mut B,
    cfg: &Config,
    command: &BrightnessCommand,
    cursor: &mut Option<TriggerCycle>,
    recovery_dir: &Path,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<BrightnessOperationResult, String> {
    let key = cfg.brightness_hotkeys.keys[3].ok_or("循环调光热键未绑定")?;
    let levels = &cfg.brightness_hotkeys.cycle_percentages;
    if levels.is_empty() {
        return Err("循环调光热键缺少档位".into());
    }
    let previous = cursor
        .as_ref()
        .filter(|cycle| cycle.key == key && cycle.levels == *levels)
        .map_or(0, |cycle| cycle.position);
    // Twinkle Tray starts at index 0 and advances on the first eligible press.
    let position = (previous + 1) % levels.len();
    let target = BrightnessCommand {
        device_ids: command.device_ids.clone(),
        property: command.property.clone(),
        action: BrightnessAction::SetPercent(levels[position]),
    };
    let result = apply_brightness(backend, cfg, &target, 0, Some(recovery_dir), current)?;
    if !result.writes.is_empty() {
        *cursor = Some(TriggerCycle {
            key,
            levels: levels.clone(),
            position,
        });
    }
    Ok(result)
}

fn profile_recovery_pending(dir: &Path) -> bool {
    [
        dir.join(profile::PROFILE_RECOVERY_FILE_NAME),
        dir.join(profile::PROFILE_SDR_RECOVERY_FILE_NAME),
    ]
    .iter()
    .any(|path| path.try_exists().unwrap_or(true))
}

fn recover_display_baselines<B: Backend>(
    engine: &mut Engine<B, FileJournal>,
    profiles: &FileJournal,
    profile_sdr: &FileSdrRecovery,
    dir: &Path,
) -> Result<Outcome, String> {
    let mut outcome = engine.light(|| true)?;
    if !engine.has_pending_recovery() {
        if idle_restore::pending(dir) {
            match idle_restore::restore(&mut engine.backend, dir, &|| true) {
                Ok(restored) => outcome.warnings.extend(restored.warnings),
                Err(error) => outcome.warnings.push(format!("空闲亮度恢复失败：{error}")),
            }
            if idle_restore::pending(dir) {
                outcome
                    .warnings
                    .push("空闲亮度原值尚未全部恢复，记录已保留".into());
            }
        }
        // The simulated screen snapshot can contain a profile's temporary
        // value. Restore that layer first, then the pre-profile baseline.
        match profile::apply(
            &mut engine.backend,
            profiles,
            profile_sdr,
            None,
            &Config::default(),
            &|| true,
        ) {
            Ok(profile) => {
                if !profile.pending.is_empty() {
                    outcome.warnings.push(format!(
                        "{} 台显示器的应用亮度原值尚未恢复，记录已保留",
                        profile.pending.len()
                    ));
                }
                outcome.warnings.extend(profile.warnings);
                outcome.warnings.extend(
                    profile
                        .changes
                        .into_iter()
                        .filter_map(|change| change.result.err()),
                );
                outcome.warnings.extend(
                    profile
                        .sdr_changes
                        .into_iter()
                        .filter_map(|change| change.error),
                );
            }
            Err(error) => outcome.warnings.push(format!("应用亮度恢复失败：{error}")),
        }
    }
    Ok(outcome)
}

fn worker<B: Backend + PhysicalBackend>(
    backend: B,
    rx: mpsc::Receiver<Work>,
    sender: mpsc::Sender<Report>,
    owner: usize,
    opts: Options,
    generation: Arc<AtomicU64>,
) {
    let backend = Presented {
        inner: backend,
        sender: sender.clone(),
        owner,
        generation: generation.clone(),
        command_generation: 0,
        op: Operation::Light,
        reveal_delay: 0,
        reveal_on_write: false,
        test: opts.test,
    };
    let mut engine = Engine::new(backend, FileJournal(opts.dir.join("recovery.json")));
    let profile_recovery = FileJournal(opts.dir.join(profile::PROFILE_RECOVERY_FILE_NAME));
    let profile_sdr = FileSdrRecovery(opts.dir.join(profile::PROFILE_SDR_RECOVERY_FILE_NAME));
    let initial = match &mut engine {
        Ok(e) => recover_display_baselines(e, &profile_recovery, &profile_sdr, &opts.dir),
        Err(e) => Err(e.clone()),
    };
    let pending = engine.as_ref().is_ok_and(|e| e.has_pending_recovery());
    wake(
        &sender,
        owner,
        Report::Ready {
            result: initial,
            dark_pending: pending,
            idle_pending: idle_restore::pending(&opts.dir),
            profile_pending: profile_recovery_pending(&opts.dir),
        },
    );
    let mut trigger_cycle = None;
    let mut vcp = vcp_worker::Worker::new(opts.dir.clone(), opts.test, opts.restrict_id.clone());
    let mut simulated_sdr = std::collections::BTreeMap::<String, sdr_simulation::SimDisplay>::new();
    while let Ok(command) = rx.recv() {
        if let Operation::Idle(request) = command.op {
            let current = || generation.load(Ordering::Acquire) == command.generation;
            let result = match &mut engine {
                Err(error) => Err(error.clone()),
                Ok(engine) if engine.has_pending_recovery() => {
                    Err("模拟熄屏尚未恢复，暂缓空闲亮度操作".into())
                }
                Ok(engine) => {
                    engine
                        .backend
                        .set_active_generation(Some(command.generation));
                    match request.action {
                        IdleAction::Enter => idle_restore::enter(
                            &mut engine.backend.inner,
                            &opts.dir,
                            &command.cfg,
                            &current,
                        ),
                        IdleAction::Restore => {
                            idle_restore::restore(&mut engine.backend.inner, &opts.dir, &current)
                        }
                    }
                }
            };
            wake(
                &sender,
                owner,
                Report::Idle {
                    generation: command.generation,
                    request,
                    result,
                    recovery_pending: idle_restore::pending(&opts.dir),
                },
            );
            continue;
        }
        if let Some(request) = command.property {
            let error = match &engine {
                Err(error) => Some(error.clone()),
                Ok(engine) if engine.has_pending_recovery() => {
                    Some("存在未完成的模拟熄屏恢复记录，请先完成恢复".into())
                }
                Ok(_) => None,
            };
            let update = match request.action {
                PropertyAction::Vcp(action) => {
                    let request = vcp_worker::Request {
                        device_id: request.device_id,
                        request: action,
                        binding: request.binding,
                    };
                    PropertyUpdate::Vcp(match error {
                        Some(error) => vcp.failed(&request, error),
                        None => vcp.handle(&request),
                    })
                }
                PropertyAction::Sdr(action) => {
                    let id = request.device_id;
                    let current = || request.binding.load(Ordering::Acquire);
                    let result = (|| {
                        if let Some(error) = error {
                            return Err(error);
                        }
                        if !current() {
                            return Err("显示器连接已变化，请重新选择".into());
                        }
                        let automatic = pending_automatic_sdr(&opts.dir)?
                            .iter()
                            .any(|pending| pending.eq_ignore_ascii_case(&id));
                        let busy = "请先结束空闲压暗或应用亮度规则，恢复该屏的 SDR 白级原值";
                        if automatic && !matches!(action, sdr_white::Action::Refresh) {
                            return Err(busy.into());
                        }
                        let mut update = if opts.test {
                            let display = simulated_sdr.entry(id.to_ascii_lowercase()).or_default();
                            sdr_white::execute(&opts.dir, &id, action, display, current)
                        } else {
                            let native = match &opts.restrict_id {
                                Some(id) => Native::restricted_to(vec![id.clone()])?,
                                None => Native::new(false),
                            };
                            let mut display = native.bind_sdr(&id)?;
                            sdr_white::execute(&opts.dir, &id, action, &mut display, current)
                        }?;
                        if automatic {
                            update.writable = false;
                            update.message = busy.into();
                        }
                        Ok(update)
                    })();
                    PropertyUpdate::Sdr(
                        result.unwrap_or_else(|error| sdr_white::failure(&opts.dir, &id, error)),
                    )
                }
            };
            wake(
                &sender,
                owner,
                Report::Property {
                    ticket: request.ticket,
                    update,
                },
            );
            continue;
        }
        if let Operation::ToggleHdr { target_ids, enable } = command.op {
            let current = || generation.load(Ordering::Acquire) == command.generation;
            let result = if !current() {
                Err("HDR 切换已被新指令取消".into())
            } else {
                match &engine {
                    Err(error) => Err(error.clone()),
                    Ok(engine) if engine.has_pending_recovery() => {
                        Err("存在未完成的模拟熄屏恢复记录，请先完成恢复".into())
                    }
                    Ok(_) => (|| {
                        if !enable
                            && hdr_disable_blocked_by_sdr_recovery(
                                &opts.dir,
                                target_ids.as_deref(),
                            )?
                        {
                            return Err("存在未恢复的 SDR 白级记录，请先恢复后再关闭 HDR".into());
                        }
                        sog::native::set_hdr_state(
                            target_ids.as_deref(),
                            enable,
                            opts.restrict_id.as_deref(),
                            opts.test,
                            &current,
                        )
                    })(),
                }
            };
            wake(
                &sender,
                owner,
                Report::HdrToggled {
                    target_ids,
                    enable,
                    result,
                },
            );
            continue;
        }
        if let Operation::VcpPrefetch {
            ticket,
            display_revision,
            device_id,
            binding,
        } = command.op
        {
            let engine_blocked = match &engine {
                Ok(engine) => engine.has_pending_recovery(),
                Err(_) => true,
            };
            let skip = engine_blocked
                || !binding.load(Ordering::Acquire)
                || generation.load(Ordering::Acquire) != command.generation;
            let update = if skip {
                vcp_editor::Update {
                    report: Err("预读已取消".into()),
                    writable: Vec::new(),
                    pending: Vec::new(),
                    message: String::new(),
                }
            } else {
                let request = vcp_worker::Request {
                    device_id: device_id.clone(),
                    request: vcp_worker::Action::Editor(vcp_editor::Request::Refresh),
                    binding: Arc::clone(&binding),
                };
                vcp.handle(&request)
            };
            wake(
                &sender,
                owner,
                Report::VcpPrefetched {
                    ticket,
                    display_revision,
                    device_id,
                    binding,
                    update,
                },
            );
            continue;
        }
        if let Operation::BrightnessSnapshot(id) | Operation::LocalInventory(id) = command.op {
            if opts.test && matches!(command.op, Operation::BrightnessSnapshot(_)) {
                if let Some(ms) = fs::read_to_string(opts.dir.join("brightness-scan-delay-ms"))
                    .ok()
                    .and_then(|text| text.trim().parse::<u64>().ok())
                {
                    thread::sleep(Duration::from_millis(ms.min(2000)));
                }
            }
            let result = match &mut engine {
                Ok(engine)
                    if !engine.has_pending_recovery()
                        && generation.load(Ordering::Acquire) == command.generation =>
                {
                    engine
                        .backend
                        .set_active_generation(Some(command.generation));
                    brightness_inventory(&mut engine.backend, &command.cfg).map(|mut snapshot| {
                        if matches!(command.op, Operation::BrightnessSnapshot(_)) {
                            snapshot.exclude_manual_sdr(sdr_white::pending_display(&opts.dir));
                        }
                        snapshot
                    })
                }
                _ => Err("屏幕正在切换，恢复后可重新打开亮度面板".into()),
            };
            let report = if matches!(command.op, Operation::LocalInventory(_)) {
                Report::LocalInventory {
                    request: id,
                    generation: command.generation,
                    result: result.map(|snapshot| snapshot.inventory),
                }
            } else {
                let hdr_states = sog::native::hdr_states(opts.restrict_id.as_deref(), opts.test)
                    .unwrap_or_default();
                Report::BrightnessSnapshot {
                    display_revision: id,
                    generation: command.generation,
                    result,
                    hdr_states,
                }
            };
            wake(&sender, owner, report);
            continue;
        }
        if let Operation::Physical(requested) = command.op {
            let simulated_recovery_pending = engine
                .as_ref()
                .is_ok_and(|engine| engine.has_pending_recovery());
            let current = || generation.load(Ordering::Acquire) == command.generation;
            let result = match &mut engine {
                Err(error) => Err(error.clone()),
                Ok(_) if !current() => Err("物理电源请求已取消".into()),
                Ok(_) if simulated_recovery_pending && requested == Some(PhysicalPower::Off) => {
                    Err("模拟熄屏尚未恢复，暂缓物理熄屏".into())
                }
                Ok(engine) if simulated_recovery_pending => restore_ddc(&opts.dir, |command| {
                    engine.backend.apply_physical(command, &current)
                })
                .map(Some),
                Ok(engine) => {
                    engine
                        .backend
                        .set_active_generation(Some(command.generation));
                    let pending_power = pending_ddc_recovery(&opts.dir);
                    match pending_power {
                        Err(error) => Err(error),
                        Ok(pending_power) => (|| {
                            if !pending_power
                                && !matches!(requested, Some(PhysicalPower::On))
                                && idle_restore::pending(&opts.dir)
                            {
                                idle_restore::restore(
                                    &mut engine.backend.inner,
                                    &opts.dir,
                                    &current,
                                )?;
                                if idle_restore::pending(&opts.dir) {
                                    return Err("请先恢复空闲亮度再物理熄屏".into());
                                }
                            }
                            if let Some(power) = requested {
                                set_ddc_power(
                                    &opts.dir,
                                    power,
                                    command.cfg.physical_selected_displays.as_deref(),
                                    command.cfg.physical_ddc_off_mode,
                                    |request| engine.backend.apply_physical(request, &current),
                                )
                            } else {
                                dispatch_physical(
                                    &mut engine.backend,
                                    &opts.dir,
                                    command.cfg.physical_selected_displays.as_deref(),
                                    command.cfg.physical_ddc_off_mode,
                                    &current,
                                )
                                .map(Some)
                            }
                        })(),
                    }
                }
            };
            if opts.isolated {
                let trace = serde_json::json!({
                    "generation": command.generation,
                    "operation": "physical",
                    "outcome": result.as_ref().ok(),
                    "error": result.as_ref().err(),
                    "requested_to_complete_ms": command.requested_at.elapsed().as_secs_f64() * 1000.0
                });
                let _ = storage::atomic_json(&opts.dir.join("physical-operation.json"), &trace);
            }
            wake(
                &sender,
                owner,
                Report::Physical {
                    generation: command.generation,
                    result,
                    simulated_recovery_pending,
                    idle_recovery_pending: idle_restore::pending(&opts.dir),
                },
            );
            continue;
        }
        if matches!(command.op, Operation::Profile) {
            let result = match &mut engine {
                Err(error) => Err(error.clone()),
                Ok(engine) if engine.has_pending_recovery() => {
                    Err("存在未完成的模拟熄屏恢复记录，暂不切换应用亮度规则".into())
                }
                Ok(engine) => (|| {
                    engine
                        .backend
                        .set_active_generation(Some(command.generation));
                    let profiles = if command.profile_executable.is_some() {
                        profile::load(&opts.dir)?
                    } else {
                        Vec::new()
                    };
                    let selected = command
                        .profile_executable
                        .as_deref()
                        .and_then(|path| profile::select(&profiles, path));
                    profile::apply(
                        &mut engine.backend,
                        &profile_recovery,
                        &profile_sdr,
                        selected,
                        &command.cfg,
                        &|| generation.load(Ordering::Acquire) == command.generation,
                    )
                })(),
            };
            if opts.isolated {
                let trace = serde_json::json!({
                    "generation": command.generation,
                    "operation": "profile",
                    "executable": command.profile_executable,
                    "outcome": result.as_ref().ok(),
                    "error": result.as_ref().err(),
                    "requested_to_complete_ms": command.requested_at.elapsed().as_secs_f64() * 1000.0
                });
                let _ = storage::atomic_json(&opts.dir.join("profile-operation.json"), &trace);
            }
            wake(
                &sender,
                owner,
                Report::Profile {
                    generation: command.generation,
                    result,
                    recovery_pending: profile_recovery_pending(&opts.dir),
                },
            );
            continue;
        }
        if !matches!(command.op, Operation::Quit)
            && generation.load(Ordering::Acquire) != command.generation
        {
            continue;
        }
        let alive = || generation.load(Ordering::Acquire) == command.generation;
        if matches!(command.op, Operation::Dark) && !opts.test {
            unsafe {
                let _ = SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
            }
        }
        if let Operation::Brightness {
            cycle_by_trigger,
            transition_ms,
        } = command.op
        {
            let result = match &mut engine {
                Err(error) => Err(error.clone()),
                Ok(engine) => {
                    engine.backend.command_generation = command.generation;
                    engine
                        .backend
                        .set_active_generation(Some(command.generation));
                    engine.backend.op = command.op.clone();
                    engine.backend.reveal_on_write = false;
                    engine.backend.reveal_delay = 0;
                    match command.brightness.as_ref() {
                        None => Err("亮度命令缺少目标值".into()),
                        Some(brightness) if engine.has_pending_recovery() => {
                            let _ = brightness;
                            Err("存在未完成的熄屏恢复记录，请先完成恢复后再调光".into())
                        }
                        Some(brightness) if cycle_by_trigger => apply_trigger_cycle(
                            &mut engine.backend,
                            &command.cfg,
                            brightness,
                            &mut trigger_cycle,
                            &opts.dir,
                            &alive,
                        ),
                        Some(brightness) => apply_brightness(
                            &mut engine.backend,
                            &command.cfg,
                            brightness,
                            transition_ms,
                            Some(&opts.dir),
                            &alive,
                        ),
                    }
                }
            };
            if opts.isolated {
                let trace = serde_json::json!({
                    "generation": command.generation,
                    "operation": "brightness",
                    "outcome": result.as_ref().ok(),
                    "error": result.as_ref().err(),
                    "requested_to_complete_ms": command.requested_at.elapsed().as_secs_f64() * 1000.0
                });
                let _ = storage::atomic_json(&opts.dir.join("brightness-operation.json"), &trace);
            }
            wake(
                &sender,
                owner,
                Report::Brightness {
                    generation: command.generation,
                    result,
                },
            );
            continue;
        }
        let result = match &mut engine {
            Err(e) => Err(e.clone()),
            Ok(engine) => {
                engine.backend.command_generation = command.generation;
                engine.backend.op = command.op.clone();
                engine.backend.reveal_on_write = matches!(command.op, Operation::Light)
                    && command.cfg.restore_mode == RestoreMode::Ready;
                engine.backend.reveal_delay = if matches!(command.op, Operation::Light)
                    && command.cfg.restore_mode == RestoreMode::Delay
                {
                    command.cfg.delay_ms
                } else {
                    0
                };
                match command.op {
                    Operation::Dark => {
                        engine
                            .backend
                            .set_active_generation(Some(command.generation));
                        engine.dark(&command.cfg, alive)
                    }
                    Operation::Light => {
                        engine
                            .backend
                            .set_active_generation(Some(command.generation));
                        engine.light(alive)
                    }
                    Operation::Quit => {
                        engine.backend.set_active_generation(None);
                        recover_display_baselines(
                            engine,
                            &profile_recovery,
                            &profile_sdr,
                            &opts.dir,
                        )
                    }
                    Operation::Measure => {
                        let cfg = measurement_config(&command.cfg);
                        engine
                            .backend
                            .set_active_generation(Some(command.generation));
                        let dark = engine.dark(&cfg, alive);
                        // Even a superseded or failed measurement must restore its baseline.
                        engine.backend.set_active_generation(None);
                        let light = engine.light_after_measure(|| true);
                        if opts.isolated {
                            let trace = serde_json::json!({
                                "generation": command.generation,
                                "dark": dark.as_ref().ok(), "dark_error": dark.as_ref().err(),
                                "light": light.as_ref().ok(), "light_error": light.as_ref().err()
                            });
                            let _ = storage::atomic_json(
                                &opts.dir.join("hardware-measurement.json"),
                                &trace,
                            );
                        }
                        match (dark, light) {
                            (Ok(mut a), Ok(b)) => {
                                a.elapsed_ms = a.elapsed_ms.max(b.elapsed_ms);
                                a.write_ms = a.write_ms.max(b.write_ms);
                                a.prepare_ms = a.prepare_ms.saturating_add(b.prepare_ms);
                                a.total_ms = a.total_ms.saturating_add(b.total_ms);
                                a.changes.extend(b.changes);
                                a.warnings.extend(b.warnings);
                                Ok(a)
                            }
                            (Err(a), Err(b)) => Err(format!("{a}；恢复失败：{b}")),
                            (Err(e), _) | (_, Err(e)) => Err(e),
                        }
                    }
                    Operation::Brightness { .. } => unreachable!("brightness is handled above"),
                    Operation::BrightnessSnapshot(_) | Operation::LocalInventory(_) => {
                        unreachable!("snapshot is handled above")
                    }
                    Operation::Physical(_) => unreachable!("physical power is handled above"),
                    Operation::Profile => unreachable!("profile is handled above"),
                    Operation::Idle(_) => unreachable!("idle brightness is handled above"),
                    Operation::Property => unreachable!("display properties are handled above"),
                    Operation::ToggleHdr { .. } => unreachable!("HDR toggle is handled above"),
                    Operation::VcpPrefetch { .. } => unreachable!("VCP prefetch is handled above"),
                }
            }
        };
        let pending = engine.as_ref().is_ok_and(|e| e.has_pending_recovery())
            || (matches!(command.op, Operation::Quit)
                && (idle_restore::pending(&opts.dir) || profile_recovery_pending(&opts.dir)));
        if !pending && !opts.test {
            unsafe {
                let _ = SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
        if opts.isolated && matches!(command.op, Operation::Dark | Operation::Light) {
            // Observation runs after the operation; never delay presentation.
            let trace = serde_json::json!({
                "generation": command.generation,
                "operation": if matches!(command.op, Operation::Dark) { "dark" } else { "light" },
                "outcome": result.as_ref().ok(), "error": result.as_ref().err(),
                "pending": pending,
                "requested_to_complete_ms": command.requested_at.elapsed().as_secs_f64() * 1000.0
            });
            let _ = storage::atomic_json(&opts.dir.join("hardware-operation.json"), &trace);
        }
        wake(
            &sender,
            owner,
            Report::Hardware {
                op: command.op,
                generation: command.generation,
                result,
                pending,
            },
        );
        // Keep the worker available if exit is postponed by a configuration save failure.
    }
}

unsafe fn register_hotkey(owner: HWND, id: i32, key: Hotkey) -> Result<(), String> {
    if key.is_mouse() {
        return Ok(());
    }
    RegisterHotKey(
        owner,
        id,
        HOT_KEY_MODIFIERS(key.modifiers | MOD_NOREPEAT.0),
        key.key,
    )
    .map_err(|_| format!("{} 已被占用；请使用其它组合键", key.label()))
}

fn display_action_hotkey_keys(cfg: &Config, presets: &[BrightnessPreset]) -> Vec<Hotkey> {
    cfg.vcp_hotkeys
        .iter()
        .map(|binding| binding.key)
        .chain(
            cfg.preset_hotkeys
                .iter()
                .filter_map(|binding| binding.available_preset(presets).map(|_| binding.key)),
        )
        .collect()
}

unsafe fn register_available_display_action_hotkeys(
    owner: HWND,
    keys: Vec<Hotkey>,
    registrations: &mut Vec<(Hotkey, i32)>,
) -> Option<String> {
    let free_ids: Vec<_> = DISPLAY_ACTION_HOTKEY_IDS
        .filter(|id| !registrations.iter().any(|(_, active)| active == id))
        .collect();
    let mut free_ids = free_ids.into_iter();
    let mut warning = None;
    for key in keys {
        if registrations.iter().any(|(active, _)| *active == key) {
            continue;
        }
        let Some(id) = free_ids.next() else {
            return Some("显示快捷键注册空间已用完".into());
        };
        match register_hotkey(owner, id, key) {
            Ok(()) => registrations.push((key, id)),
            Err(error) => warning = Some(format!("显示快捷键不可用：{error}")),
        }
    }
    warning
}

unsafe fn sync_display_action_hotkeys() {
    let Some((owner, keys, mut registrations)) = state(|s| {
        if s.exiting || s.display_action_hotkey_save.is_some() {
            return None;
        }
        Some((
            s.owner,
            display_action_hotkey_keys(&s.saved, &s.brightness_presets),
            s.display_action_hotkey_registrations.clone(),
        ))
    })
    .flatten() else {
        return;
    };
    registrations.retain(|(key, id)| {
        if keys.contains(key) {
            return true;
        }
        let _ = UnregisterHotKey(owner, *id);
        false
    });
    let warning = register_available_display_action_hotkeys(owner, keys, &mut registrations);
    state(|s| s.display_action_hotkey_registrations = registrations);
    if let Some(warning) = warning {
        feedback(warning);
    }
}

fn brightness_key_slot(control: i32) -> Option<usize> {
    p::BRIGHTNESS_KEYS.iter().position(|id| *id == control)
}

fn brightness_registration(slot: usize, current: Option<i32>) -> i32 {
    let first = 5 + slot as i32 * 2;
    first + i32::from(current == Some(first))
}

fn brightness_sequence_registration(index: usize) -> i32 {
    100 + index as i32
}
fn feedback(message: impl Into<String>) {
    let message = message.into();
    let hwnd = state(|s| {
        s.message = message.clone();
        s.settings
    })
    .unwrap_or_default();
    unsafe {
        p::status(hwnd, &message);
    }
    publish();
}

unsafe fn show_brightness_osd_content(content: osd::OsdContent) {
    let Some((owner, existing, theme, test, dir)) = state(|s| {
        (!s.opts.simulate_cli_server).then(|| {
            (
                s.owner,
                s.osd,
                s.saved.theme,
                s.opts.test,
                s.opts.dir.clone(),
            )
        })
    })
    .flatten() else {
        return;
    };
    let colors = theme::palette_for(
        theme.is_dark(theme::system_dark(test.then_some(&dir))),
        InterfaceStyle::Fluent,
        test,
    );
    if let Ok(hwnd) = osd::show_or_update(existing, owner, content, colors, test) {
        state(|s| s.osd = hwnd);
    }
}

unsafe fn show_brightness_osd(message: &str) {
    show_brightness_osd_content(osd::OsdContent::message(message, ""));
}

fn estimate_live_wheel_osd(s: &mut App, delta: i32, now: u64) -> Option<osd::OsdContent> {
    if !s.saved.brightness_osd {
        return None;
    }
    let locale = i18n::current();
    let title = i18n::tr(locale, "屏幕亮度", "Brightness");
    // Use the recently accumulated wheel target when scrolling rapidly so every
    // notch updates smoothly (e.g. 50% -> 55% -> 60%) before DDC/WMI completes.
    let base = s
        .live_wheel_percent
        .filter(|_| now.saturating_sub(s.live_wheel_updated_ms) < 2_000)
        .or_else(|| {
            let mut sum = 0u32;
            let mut count = 0u32;
            if let Some(contents) = s.tray_contents.as_ref() {
                for display in &contents.displays {
                    sum += display.percent.min(100);
                    count += 1;
                }
            }
            if count == 0 {
                for &percent in s.brightness_state.confirmed_percent.values() {
                    sum += percent.min(100);
                    count += 1;
                }
            }
            (count > 0).then(|| (sum + count / 2) / count)
        });
    if let Some(base) = base {
        let next = (base as i32 + delta).clamp(0, 100) as u32;
        s.live_wheel_percent = Some(next);
        s.live_wheel_updated_ms = now;
        let detail = if s.phase == "brightness" {
            i18n::tr(locale, "同步中…", "Syncing…")
        } else {
            ""
        };
        Some(osd::OsdContent::brightness(title, next, detail))
    } else {
        let sign = if delta >= 0 { "+" } else { "" };
        Some(osd::OsdContent::message(
            format!("{title} {sign}{delta}%"),
            i18n::tr(locale, "正在调整…", "Adjusting…"),
        ))
    }
}

fn confirmed_brightness_osd(writes: &[BrightnessWrite]) -> Option<osd::OsdContent> {
    let locale = i18n::current();
    let title = i18n::tr(locale, "屏幕亮度", "Brightness");
    let percents: Vec<u32> = writes
        .iter()
        .filter_map(|write| write.confirmed_percent)
        .collect();
    if percents.is_empty() {
        return None;
    }
    let first = percents[0];
    let all_same = percents.iter().all(|&p| p == first);
    if all_same {
        let hdr_detail = writes
            .iter()
            .find_map(|write| {
                write
                    .device_id
                    .to_ascii_lowercase()
                    .starts_with("hdr:")
                    .then(|| {
                        let raw = sog::sdr_white::MIN_RAW
                            + (sog::sdr_white::MAX_RAW - sog::sdr_white::MIN_RAW) * first.min(100)
                                / 100;
                        let nits = sog::sdr_white::raw_to_nits(raw);
                        format!("HDR · {nits} nit")
                    })
            })
            .unwrap_or_default();
        Some(osd::OsdContent::brightness(title, first, hdr_detail))
    } else {
        let avg = (percents.iter().copied().sum::<u32>() + percents.len() as u32 / 2)
            / percents.len() as u32;
        let detail = percents
            .iter()
            .map(|p| format!("{p}%"))
            .collect::<Vec<_>>()
            .join(" / ");
        Some(osd::OsdContent::brightness(title, avg, detail))
    }
}

pub(crate) fn brightness_osd_closed(hwnd: HWND) {
    state(|s| {
        if s.osd == hwnd {
            s.osd = HWND::default();
        }
    });
}
fn publish() {
    let snapshot=state(|s|if s.opts.test{Some((s.opts.dir.clone(),serde_json::json!({
        "pid":std::process::id(),"ready":s.ready,"desired_dark":s.desired,"phase":s.phase,"generation":s.generation.load(Ordering::Acquire),"message":s.message,
        "capture":s.capture,"saving":s.saving,"saved":s.saved,"draft":s.draft,"exiting":s.exiting
    })))}else{None}).flatten();
    if let Some((dir, mut value)) = snapshot {
        let panel = state(|s| s.settings).unwrap_or_default();
        value["effective_theme"] = unsafe { p::effective_dark(panel) }
            .map(|dark| if dark { "dark" } else { "light" })
            .into();
        value["effective_style"] = serde_json::json!(unsafe { p::effective_style(panel) });
        value["page"] = unsafe { p::page_title(panel) }.into();
        value["panel_loaded"] = unsafe { IsWindow(panel).as_bool() }.into();
        value["panel_visible"] = unsafe { IsWindowVisible(panel).as_bool() }.into();
        value["displays"] = state(|s| serde_json::json!(s.displays)).unwrap_or_default();
        value["brightness_state"] =
            state(|s| serde_json::json!(s.brightness_state)).unwrap_or_default();
        value["brightness_pending"] =
            state(|s| serde_json::json!(s.pending_brightness.is_some())).unwrap_or_default();
        value["brightness_snapshot_count"] =
            state(|s| serde_json::json!(s.brightness_targets.len())).unwrap_or_default();
        value["brightness_hotkey_ids"] =
            state(|s| serde_json::json!(s.brightness_hotkey_ids)).unwrap_or_default();
        value["automation_rule_count"] =
            state(|s| serde_json::json!(s.automation_rules.len())).unwrap_or_default();
        let _ = storage::atomic_json(&dir.join("status.json"), &value);
    }
}
unsafe fn sync_brightness_state(panel: HWND) {
    let values = state(|s| s.brightness_state.confirmed_percent.clone()).unwrap_or_default();
    for (device_id, value) in values {
        p::set_brightness_value(panel, &device_id, value);
    }
}
fn display_readings(snapshot: &BrightnessSnapshot, cfg: &Config) -> Vec<p::DisplayReading> {
    let locale = i18n::resolve(cfg.language);
    snapshot
        .inventory
        .devices
        .iter()
        .map(|device| {
            let value = BrightnessValue::from(device);
            let channel = if snapshot.sdr.contains_key(&device.id) {
                format!(
                    "HDR · {} · {} nit",
                    tr(locale, "SDR 白级", "SDR White"),
                    sdr_white::raw_to_nits(device.value)
                )
            } else {
                let kind_label = if device.kind == Kind::Internal {
                    "WMI".to_string()
                } else if let Some(code) = device.access.vcp_code() {
                    format!("DDC/CI 0x{code:02X}")
                } else {
                    "DDC/CI".to_string()
                };
                format!("{kind_label} · {}–{}", device.min, device.max)
            };
            p::DisplayReading {
                name: device.name.clone(),
                detail: format!(
                    "{channel}{}",
                    if cfg.show_in_tray(&device.id) {
                        ""
                    } else {
                        tr(locale, " · 托盘已隐藏", " · Hidden from tray")
                    }
                ),
                device_id: Some(device.id.clone()),
                percent: Some(value.percent_with(snapshot.calibration(cfg, &device.id))),
            }
        })
        .collect()
}

fn tray_contents(
    snapshot: &BrightnessSnapshot,
    cfg: &Config,
    hdr_states: &[sog::native::HdrDisplayState],
    test_mode: bool,
) -> tray_popup::Contents {
    let locale = i18n::resolve(cfg.language);
    let displays: Vec<_> = snapshot
        .inventory
        .devices
        .iter()
        .filter(|device| cfg.show_in_tray(&device.id))
        .map(|device| {
            let hdr = hdr_states
                .iter()
                .find(|state| sog::native::same_hdr_display(&device.id, &state.display_id));
            let hdr_supported = hdr.is_some_and(|state| state.supported);
            let hdr_enabled = hdr.is_some_and(|state| state.supported && state.enabled);
            let can_vcp =
                device.kind == Kind::External && is_vcp_candidate_id(&device.id, test_mode);
            tray_popup::Display {
                id: device.id.clone(),
                name: device.name.clone(),
                channel: if snapshot.sdr.contains_key(&device.id) {
                    tr(locale, "HDR · SDR 白级", "HDR · SDR White").into()
                } else if device.kind == Kind::Internal {
                    "WMI".into()
                } else {
                    "DDC/CI".into()
                },
                percent: BrightnessValue::from(device)
                    .percent_with(snapshot.calibration(cfg, &device.id)),
                can_vcp,
                hdr_supported,
                hdr_enabled,
            }
        })
        .collect();
    let message = if displays.is_empty() && !snapshot.inventory.devices.is_empty() {
        "所有可调光显示器均已在托盘隐藏".into()
    } else if let Some(warning) = snapshot.inventory.warnings.first() {
        warning.clone()
    } else if displays.is_empty() {
        "没有检测到可调光的显示器".into()
    } else {
        String::new()
    };
    tray_popup::Contents { displays, message }
}

fn preserve_tray_contents(
    previous: &tray_popup::Contents,
    current: tray_popup::Contents,
) -> tray_popup::Contents {
    let previous_ids = previous
        .displays
        .iter()
        .map(|display| display.id.as_str())
        .collect::<BTreeSet<_>>();
    let mut displays = previous.displays.clone();
    for display in &mut displays {
        if let Some(updated) = current
            .displays
            .iter()
            .find(|candidate| candidate.id == display.id)
        {
            *display = updated.clone();
        }
    }
    displays.extend(
        current
            .displays
            .into_iter()
            .filter(|display| !previous_ids.contains(display.id.as_str())),
    );
    tray_popup::Contents {
        displays,
        message: current.message,
    }
}
unsafe fn refresh(force: bool) {
    if let Some((h, popup, cfg, dark, busy, can_use_physical, theme_busy, automation_enabled)) =
        state(|s| {
            (
                s.settings,
                s.tray_popup,
                s.draft.clone(),
                toggle_should_restore(s.desired, s.phase),
                s.phase != "light",
                physical_request_available(s),
                s.system_theme_pending.is_some(),
                s.draft.automation_rules_enabled,
            )
        })
    {
        let prev_locale = i18n::current();
        let next_locale = i18n::set_language(cfg.language);
        p::sync(h, &cfg, force);
        p::set_system_theme_pending(h, theme_busy);
        p::set_dark(h, dark);
        p::set_busy(h, busy, can_use_physical);
        tray_popup::set_linked(popup, cfg.brightness_linked);
        tray_popup::set_automation_enabled(popup, automation_enabled);
        tray_popup::set_gamma_dim_enabled(popup, cfg.gamma_dim.enabled);
        tray_popup::set_simulated_dark(popup, dark);
        tray_popup::set_theme(popup, cfg.theme, None);
        if prev_locale != next_locale {
            tray_popup::refresh_locale(popup);
        }
    }
}
fn sync_desktop_mouse() {
    let update = state(|s| {
        let bindings = crate::desktop_mouse::Bindings {
            global_mouse: s
                .saved
                .hotkey
                .is_mouse()
                .then_some((s.saved.hotkey, s.saved.hotkey_double_click)),
            desktop: s
                .saved
                .desktop_trigger_enabled
                .then_some((s.saved.desktop_hotkey, s.saved.desktop_double_click)),
        };
        let enabled = (bindings.global_mouse.is_some() || bindings.desktop.is_some())
            && !s.opts.test
            && !s.exiting
            && !s.capture
            && s.display_picker.0.is_null()
            && s.captured_down == 0
            && s.captured_mouse_down == 0;
        if (enabled
            && s.desktop_mouse
                .as_ref()
                .is_some_and(|(current, _)| *current == bindings))
            || (!enabled && s.desktop_mouse.is_none())
        {
            return None;
        }
        s.mouse_token = s.mouse_token.wrapping_add(1);
        Some((
            s.desktop_mouse.take(),
            enabled,
            bindings,
            s.owner,
            s.mouse_token,
        ))
    })
    .flatten();
    let Some((old, enabled, bindings, owner, token)) = update else {
        return;
    };
    drop(old);
    if enabled {
        use crate::desktop_mouse::DesktopMouse;
        match DesktopMouse::start(owner, WM_DESKTOP_TOGGLE, bindings, token) {
            Ok(listener) => {
                listener.set_dark(state(|s| !s.overlays.is_empty()).unwrap_or(false));
                state(|s| s.desktop_mouse = Some((bindings, listener)));
            }
            Err(error) => feedback(error),
        }
    }
}

unsafe fn sync_tray_wheel() {
    let Some((owner, enabled, running)) = state(|s| {
        (
            s.owner,
            s.saved.tray_wheel_enabled && !s.opts.test && !s.exiting,
            s.tray_wheel.is_some(),
        )
    }) else {
        return;
    };
    if enabled && !running {
        match tray_wheel::Listener::start(owner) {
            Ok(listener) => state(|s| s.tray_wheel = Some(listener)),
            Err(error) => {
                feedback(format!("托盘滚轮调光无法启动：{error}"));
                None
            }
        };
    } else if !enabled && running {
        let listener = state(|s| {
            s.tray_wheel_steps = tray_wheel::Steps::default();
            s.wheel_brightness_delta = 0;
            s.tray_wheel.take()
        });
        drop(listener);
    }
}

fn apply_display_preferences(inventory: &mut Inventory, cfg: &Config) {
    inventory.devices.sort_by(|left, right| {
        let left_order = cfg
            .display_preference_for(&left.id)
            .and_then(|preference| preference.order)
            .unwrap_or(u16::MAX);
        let right_order = cfg
            .display_preference_for(&right.id)
            .and_then(|preference| preference.order)
            .unwrap_or(u16::MAX);
        left_order.cmp(&right_order).then_with(|| {
            left.id
                .to_ascii_lowercase()
                .cmp(&right.id.to_ascii_lowercase())
        })
    });
    for device in &mut inventory.devices {
        if let Some(preference) = cfg.display_preference_for(&device.id) {
            if !preference.name.is_empty() {
                device.name.clone_from(&preference.name);
            }
        }
    }
}

fn save_draft() {
    let work = state(|s| {
        if s.saving || s.draft == s.saved {
            return None;
        }
        s.saving = true;
        Some((s.saves.clone(), s.draft.clone()))
    })
    .flatten();
    if let Some((tx, cfg)) = work {
        if tx.send(SaveRequest::Settings(Box::new(cfg))).is_err() {
            let remove = state(|s| {
                s.saving = false;
                s.draft.hotkey = s.saved.hotkey;
                s.draft.desktop_hotkey = s.saved.desktop_hotkey;
                s.draft.physical_hotkey = s.saved.physical_hotkey;
                s.draft.brightness_hotkeys.keys = s.saved.brightness_hotkeys.keys;
                s.reserved.take().map(|id| (s.owner, id))
            })
            .flatten();
            if let Some((h, id)) = remove {
                unsafe {
                    let _ = UnregisterHotKey(h, id);
                }
            }
            feedback("保存线程已停止，请重启程序");
        } else {
            feedback("正在保存…");
        }
    }
}
fn binding(cfg: &Config, control: i32) -> Option<Hotkey> {
    match control {
        p::PHYSICAL_HOTKEY => cfg.physical_hotkey,
        p::DESKTOP_HOTKEY => Some(cfg.desktop_hotkey),
        p::HOTKEY => Some(cfg.hotkey),
        _ => brightness_key_slot(control).and_then(|slot| cfg.brightness_hotkeys.keys[slot]),
    }
}
unsafe fn cancel_capture() {
    let changed = state(|s| {
        let was = s.capture;
        s.capture = false;
        was
    })
    .unwrap_or(false);
    stop_hook();
    if changed {
        if let Some((h, target, key)) = state(|s| {
            (
                s.settings,
                s.capture_target,
                binding(&s.draft, s.capture_target),
            )
        }) {
            p::set_capture(
                h,
                target,
                false,
                &key.map_or_else(|| "未设置".into(), Hotkey::label),
            );
            feedback("已取消快捷键录入");
        }
    }
    sync_desktop_mouse();
}
unsafe fn stop_hook() {
    let hooks = state(|s| {
        s.captured_down = 0;
        s.captured_mouse_down = 0;
        (
            std::mem::take(&mut s.hook),
            std::mem::take(&mut s.mouse_capture_hook),
        )
    })
    .unwrap_or_default();
    for hook in [hooks.0, hooks.1] {
        if !hook.0.is_null() {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}
unsafe extern "system" fn capture_mouse(code: i32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, l);
    }
    let event = &*(l.0 as *const MSLLHOOKSTRUCT);
    let button = match wparam.0 as u32 {
        WM_LBUTTONDOWN | WM_LBUTTONUP => Some((1, wparam.0 as u32 == WM_LBUTTONDOWN)),
        WM_RBUTTONDOWN | WM_RBUTTONUP => Some((2, wparam.0 as u32 == WM_RBUTTONDOWN)),
        WM_MBUTTONDOWN | WM_MBUTTONUP => Some((4, wparam.0 as u32 == WM_MBUTTONDOWN)),
        WM_XBUTTONDOWN | WM_XBUTTONUP => match event.mouseData >> 16 {
            1 => Some((5, wparam.0 as u32 == WM_XBUTTONDOWN)),
            2 => Some((6, wparam.0 as u32 == WM_XBUTTONDOWN)),
            _ => None,
        },
        _ => None,
    };
    if let Some((key, down)) = button {
        if down && key == 1 && capture_modifiers(true) == 0 {
            let target = state(|s| (s.capture, s.settings, s.owner)).unwrap_or_default();
            if target.0
                && !target.1 .0.is_null()
                && IsWindowVisible(target.1).as_bool()
                && GetAncestor(WindowFromPoint(event.pt), GA_ROOT) == target.1
            {
                let _ = PostMessageW(target.2, WM_CANCEL_CAPTURE, WPARAM(0), LPARAM(0));
                return CallNextHookEx(None, code, wparam, l);
            }
        }
        let action = state(|s| {
            let interested = s.capture || s.captured_mouse_down == key;
            let post = interested && down && s.capture && s.captured_mouse_down == 0;
            if interested {
                s.captured_mouse_down = if down { key } else { 0 };
            }
            (interested, post, !down && !s.capture, s.owner)
        })
        .unwrap_or_default();
        if action.0 {
            if action.1 {
                let mods = capture_modifiers(true);
                let _ = PostMessageW(
                    action.3,
                    WM_CAPTURE_KEY,
                    WPARAM(key as usize),
                    LPARAM(mods as isize),
                );
            }
            if action.2 {
                let _ = PostMessageW(action.3, WM_RELEASE_HOOK, WPARAM(0), LPARAM(0));
            }
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, l)
}
unsafe fn capture_modifiers(asynchronous: bool) -> u32 {
    let mut modifiers = 0;
    for (key, bit) in [
        (VK_CONTROL, 2),
        (VK_MENU, 1),
        (VK_SHIFT, 4),
        (VK_LWIN, 8),
        (VK_RWIN, 8),
    ] {
        if (if asynchronous {
            GetAsyncKeyState(key.0 as i32)
        } else {
            GetKeyState(key.0 as i32)
        }) < 0
        {
            modifiers |= bit;
        }
    }
    modifiers
}
unsafe extern "system" fn capture_hook(code: i32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(None, code, wparam, l);
    }
    let key = &*(l.0 as *const KBDLLHOOKSTRUCT);
    let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let interested = state(|s| s.capture || s.captured_down == key.vkCode).unwrap_or(false);
    if interested && !matches!(key.vkCode,0x10..=0x12|0x5b|0x5c|0xa0..=0xa5) {
        let Some((owner, post, release)) = state(|s| {
            let post = down && s.captured_down != key.vkCode && s.capture;
            s.captured_down = if down { key.vkCode } else { 0 };
            (s.owner, post, !down && !s.capture)
        }) else {
            return CallNextHookEx(None, code, wparam, l);
        };
        if post {
            let mut mods = 0;
            for (vk, bit) in [
                (VK_CONTROL, 2),
                (VK_MENU, 1),
                (VK_SHIFT, 4),
                (VK_LWIN, 8),
                (VK_RWIN, 8),
            ] {
                if GetAsyncKeyState(vk.0 as i32) < 0 {
                    mods |= bit;
                }
            }
            let _ = PostMessageW(
                owner,
                WM_CAPTURE_KEY,
                WPARAM(key.vkCode as usize),
                LPARAM(mods),
            );
        }
        if release {
            let _ = PostMessageW(owner, WM_RELEASE_HOOK, WPARAM(0), LPARAM(0));
        }
        return LRESULT(1);
    }
    CallNextHookEx(None, code, wparam, l)
}
unsafe fn capture_key(key: u32, modifiers: Option<u32>) -> bool {
    if !state(|s| s.capture && !s.saving && s.reserved.is_none()).unwrap_or(false) {
        return false;
    }
    if key == VK_ESCAPE.0 as u32 {
        cancel_capture();
        return true;
    }
    if matches!(key,0x10..=0x12|0x5b|0x5c|0xa0..=0xa5) {
        return true;
    }
    let hotkey = Hotkey {
        modifiers: modifiers.unwrap_or_else(|| capture_modifiers(false)),
        key,
    };
    let Some((
        owner,
        target,
        id,
        active,
        hotkey_registered,
        physical_registered,
        old,
        mut candidate,
    )) = state(|s| {
        let slot = brightness_key_slot(s.capture_target);
        let active = slot.and_then(|slot| s.brightness_hotkey_ids[slot]);
        let id = match s.capture_target {
            p::PHYSICAL_HOTKEY => 7 - s.physical_hotkey_id,
            _ => slot.map_or(3 - s.hotkey_id, |slot| {
                brightness_registration(slot, active)
            }),
        };
        (
            s.owner,
            s.capture_target,
            id,
            active,
            s.hotkey_registered,
            s.physical_hotkey_registered,
            binding(&s.saved, s.capture_target),
            s.draft.clone(),
        )
    })
    else {
        return false;
    };
    let slot = brightness_key_slot(target);
    let clear = slot.is_some() && key == VK_BACK.0 as u32 && hotkey.modifiers == 0;
    let new = (!clear).then_some(hotkey);
    if new == old {
        if let (Some(slot), Some(key), None) = (slot, new, active) {
            match register_hotkey(owner, id, key) {
                Ok(()) => {
                    state(|s| s.brightness_hotkey_ids[slot] = Some(id));
                    cancel_capture();
                    feedback("调光快捷键已启用");
                }
                Err(error) => feedback(error),
            }
        } else if target == p::HOTKEY && !hotkey_registered && !hotkey.is_mouse() {
            match register_hotkey(owner, id, hotkey) {
                Ok(()) => {
                    state(|s| {
                        s.hotkey_id = id;
                        s.hotkey_registered = true;
                    });
                    cancel_capture();
                    feedback("快捷键已启用");
                }
                Err(error) => feedback(error),
            }
        } else if target == p::PHYSICAL_HOTKEY && !physical_registered {
            if let Some(key) = new {
                match register_hotkey(owner, id, key) {
                    Ok(()) => {
                        state(|s| {
                            s.physical_hotkey_id = id;
                            s.physical_hotkey_registered = true;
                        });
                        cancel_capture();
                        feedback("物理熄屏热键已启用");
                    }
                    Err(error) => feedback(error),
                }
            } else {
                cancel_capture();
            }
        } else {
            cancel_capture();
        }
        return true;
    }
    match target {
        p::PHYSICAL_HOTKEY => candidate.physical_hotkey = new,
        p::DESKTOP_HOTKEY => candidate.desktop_hotkey = hotkey,
        p::HOTKEY => candidate.hotkey = hotkey,
        _ => {
            let Some(slot) = slot else { return true };
            candidate.brightness_hotkeys.keys[slot] = new;
        }
    }
    if let Err(error) = candidate.validate() {
        feedback(error);
        return true;
    }
    let reserved = new.filter(|_| target != p::DESKTOP_HOTKEY);
    if let Some(key) = reserved {
        if let Err(e) = register_hotkey(owner, id, key) {
            feedback(e);
            return true;
        }
    }
    let release_now = state(|s| {
        s.capture = false;
        s.reserved = reserved.map(|_| id);
        s.draft = candidate;
        s.first_hotkey = None;
        s.first_physical = None;
        s.captured_down == 0 && s.captured_mouse_down == 0
    })
    .unwrap_or(true);
    if release_now {
        stop_hook();
        sync_desktop_mouse();
    }
    let h = state(|s| s.settings).unwrap_or_default();
    let label = new.map_or_else(|| "未设置".into(), Hotkey::label);
    p::set_capture(h, target, false, &label);
    refresh(true);
    save_draft();
    true
}
fn panel_idle_timeout_ms(test: bool) -> u32 {
    if test {
        if let Ok(raw) = std::env::var("SOG_TEST_PANEL_IDLE_MS") {
            if let Ok(ms) = raw.trim().parse::<u32>() {
                return ms.clamp(50, 60_000);
            }
        }
    }
    PANEL_IDLE_RELEASE_MS
}

unsafe fn schedule_panel_idle_release() {
    let Some((owner, settings, enabled, test)) = state(|s| {
        if IsWindow(s.settings).as_bool() {
            if let Some(page) = p::current_page(s.settings) {
                s.last_panel_page = page;
            }
        }
        (s.owner, s.settings, s.draft.panel_idle_release, s.opts.test)
    }) else {
        return;
    };
    let _ = KillTimer(owner, TIMER_PANEL_IDLE);
    if enabled && IsWindow(settings).as_bool() && !IsWindowVisible(settings).as_bool() {
        let _ = SetTimer(owner, TIMER_PANEL_IDLE, panel_idle_timeout_ms(test), None);
    }
}

unsafe fn release_idle_settings_panel() {
    let decision = state(|s| {
        if !s.draft.panel_idle_release || s.exiting || s.ending_session {
            return (HWND::default(), false, false, s.owner, s.opts.test);
        }
        if !IsWindow(s.settings).as_bool() || IsWindowVisible(s.settings).as_bool() {
            return (HWND::default(), false, false, s.owner, s.opts.test);
        }
        let dialogs_open = [
            s.about,
            s.display_picker,
            s.import_editor,
            s.diagnostics_editor,
            s.profile_editor,
            s.automation_editor,
            s.preset_editor,
            s.display_editor,
            s.vcp_editor,
            s.sdr_editor,
            s.vcp_hotkey_editor,
        ]
        .into_iter()
        .any(|dlg| IsWindow(dlg).as_bool());
        if dialogs_open || s.capture || s.pending_edit != 0 || s.saving || s.draft != s.saved {
            // Defer unloading while a child editor or unsaved edit is active.
            return (HWND::default(), true, false, s.owner, s.opts.test);
        }
        if let Some(page) = p::current_page(s.settings) {
            s.last_panel_page = page;
        }
        let shutdown_gdiplus = !IsWindow(s.tray_popup).as_bool() && !IsWindow(s.osd).as_bool();
        let panel = s.settings;
        s.settings = HWND::default();
        (panel, false, shutdown_gdiplus, s.owner, s.opts.test)
    });
    let Some((panel, rearm, shutdown_gdiplus, owner, test)) = decision else {
        return;
    };
    if rearm {
        let _ = SetTimer(owner, TIMER_PANEL_IDLE, panel_idle_timeout_ms(test), None);
        return;
    }
    if IsWindow(panel).as_bool() {
        let _ = DestroyWindow(panel);
        #[cfg(feature = "direct2d")]
        crate::d2d::shutdown();
        if shutdown_gdiplus {
            crate::antialias::shutdown();
        }
        publish();
    }
}

unsafe fn show_settings() {
    if state(|s| s.opts.simulate_cli_server || s.exiting || s.ending_session).unwrap_or(true) {
        return;
    }
    if let Some((import, test)) = state(|s| (s.import_editor, s.opts.test)) {
        if IsWindow(import).as_bool() {
            if !test {
                let _ = SetForegroundWindow(import);
            }
            return;
        }
    }
    let Some((owner, h, last_page, cfg, test, dir, message, unsaved, dark_phase, update_checking)) =
        state(|s| {
            (
                s.owner,
                s.settings,
                s.last_panel_page,
                s.draft.clone(),
                s.opts.test,
                s.opts.dir.clone(),
                s.message.clone(),
                s.draft != s.saved && !s.saving,
                toggle_should_restore(s.desired, s.phase),
                s.update_checking || s.update_installing,
            )
        })
    else {
        return;
    };
    let _ = KillTimer(owner, TIMER_PANEL_IDLE);
    let system_dark = theme::system_dark(test.then_some(dir.as_path()));
    let background_test = test && std::env::var_os("SOG_TEST_WORKAREA").is_some();
    if h.0.is_null() {
        match p::create(owner, &cfg, test, system_dark) {
            Ok(h) => {
                state(|s| s.settings = h);
                if p::current_page(h) != Some(last_page) {
                    p::set_page(h, last_page);
                }
                p::status(h, &message);
                p::set_retry(h, unsaved);
                p::set_dark(h, dark_phase);
                p::set_update_checking(h, update_checking);
                refresh(true);
                sync_brightness_state(h);
                if !background_test {
                    let _ = SetForegroundWindow(h);
                }
            }
            Err(e) => {
                MessageBoxW(
                    owner,
                    PCWSTR(wide(&e).as_ptr()),
                    w!("设置页创建失败"),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    } else {
        p::system_theme_changed(h, system_dark);
        p::set_retry(h, unsaved);
        sync_brightness_state(h);
        let _ = ShowWindow(
            h,
            if background_test {
                SW_SHOWNOACTIVATE
            } else {
                SW_RESTORE
            },
        );
        if !background_test {
            let _ = SetForegroundWindow(h);
        }
    }
    request_display_snapshot();
    publish();
}

fn tray_contents_when_busy(
    phase: &str,
    cached: Option<&tray_popup::Contents>,
) -> tray_popup::Contents {
    let message = match phase {
        "recovery_failed" => t(
            "上次恢复未完成，点击「模拟熄屏」重试恢复",
            "Recovery incomplete. Click \"Dim\" to retry.",
        ),
        "brightness" | "brightness_transition" => "正在同步亮度…",
        "dark" => "模拟熄屏中，恢复后可调节亮度",
        _ => "屏幕正在切换，恢复后可重新打开亮度面板",
    };
    let displays = if phase == "dark" {
        Vec::new()
    } else {
        cached
            .map(|contents| contents.displays.clone())
            .unwrap_or_default()
    };
    tray_popup::Contents {
        displays,
        message: message.into(),
    }
}

unsafe fn show_tray_popup(toggle: bool) {
    let Some((exiting, importing)) = state(|s| (s.exiting, !s.import_editor.0.is_null())) else {
        return;
    };
    if exiting {
        return;
    }
    if importing {
        show_settings();
        return;
    }
    let existing = state(|s| s.tray_popup).unwrap_or_default();
    if IsWindow(existing).as_bool() {
        if toggle {
            tray_popup::close(existing);
        }
        return;
    }
    let cancelled = state(|s| {
        if s.tray_open_pending {
            s.tray_open_pending = !toggle;
            true
        } else {
            false
        }
    })
    .unwrap_or(true);
    if cancelled {
        return;
    }

    let open = state(|s| {
        if !s.ready {
            s.tray_open_pending = true;
            return None;
        }
        if !s.can_read_brightness_snapshot() {
            return Some(tray_contents_when_busy(s.phase, s.tray_contents.as_ref()));
        }
        let mut contents = s.tray_contents.clone();
        if let Err(error) = s.queue_brightness_snapshot() {
            contents.get_or_insert_with(Default::default).message = error.into();
        }
        s.tray_open_pending = contents.is_none();
        contents
    })
    .flatten();
    if let Some(contents) = open {
        open_tray_popup(&contents);
    }
}

unsafe fn open_tray_popup(contents: &tray_popup::Contents) {
    let Some((
        owner,
        cfg,
        test,
        test_dir,
        presets,
        theme_pending,
        hdr_supported,
        hdr_enabled,
        hdr_pending,
        simulated_dark,
    )) = state(|s| {
        (!s.exiting && s.import_editor.0.is_null()).then(|| {
            let (hdr_supported, hdr_enabled) = hdr_summary(&s.hdr_states);
            (
                s.owner,
                s.draft.clone(),
                s.opts.test,
                s.opts.test.then(|| s.opts.dir.clone()),
                s.brightness_presets.clone(),
                s.system_theme_pending.is_some(),
                hdr_supported,
                hdr_enabled,
                s.hdr_pending,
                toggle_should_restore(s.desired, s.phase),
            )
        })
    })
    .flatten()
    else {
        return;
    };
    let system_dark = theme::system_dark(test_dir.as_deref());
    match tray_popup::show(
        owner,
        tray_guid(),
        &cfg,
        test,
        tray_popup::Opening {
            contents,
            presets: &presets,
            automation_enabled: cfg.automation_rules_enabled,
            inline_controls: cfg.tray_inline_controls,
            gamma_dim_enabled: cfg.gamma_dim.enabled,
            hdr_supported,
            hdr_enabled,
            hdr_pending,
            simulated_dark,
            windows_dark: system_dark,
            theme_pending,
            wheel_step: cfg.tray_wheel_step,
            wheel_reverse: cfg.tray_wheel_reverse,
        },
    ) {
        Ok(hwnd) => {
            if IsWindow(hwnd).as_bool() {
                state(|s| s.tray_popup = hwnd);
            }
        }
        Err(error) => feedback(format!("托盘亮度面板打开失败：{error}")),
    }
}

unsafe fn refresh_open_tray_detail(
    popup: HWND,
    cached_override: Option<&vcp_editor::Update>,
    status_override: Option<&str>,
) {
    if !IsWindow(popup).as_bool() {
        return;
    }
    let Some(active_id) = tray_popup::active_detail_device(popup) else {
        return;
    };
    let detail = state(|s| {
        if s.tray_popup != popup {
            return None;
        }
        let key = vcp_cache_key(&active_id);
        let busy = s
            .property_activity
            .as_ref()
            .is_some_and(|act| vcp_cache_key(&act.device_id) == key);
        let prefetching = s
            .vcp_prefetch_active
            .as_ref()
            .is_some_and(|(_, id, _, _)| vcp_cache_key(id) == key);
        let loading =
            cached_override.is_none() && !s.vcp_cache.contains_key(&key) && (busy || prefetching);
        Some(monitor_detail_from_app(
            s,
            &active_id,
            cached_override,
            loading,
            busy,
            status_override,
        ))
    })
    .flatten();
    if let Some(detail) = detail {
        tray_popup::update_detail(popup, detail);
    }
}

unsafe fn request_hdr_toggle(target_ids: Option<Vec<String>>, enable: bool) {
    let now = GetTickCount64();
    let dispatch = state(|s| {
        if !s.ready
            || s.exiting
            || s.hdr_pending
            || s.phase != "light"
            || !s.overlays.is_empty()
            || s.physical_request.is_some()
        {
            return None;
        }
        let (supported, enabled) = hdr_summary(&s.hdr_states);
        s.hdr_pending = true;
        s.hdr_toggle_until_tick = s
            .hdr_toggle_until_tick
            .max(now.saturating_add(HDR_TOGGLE_SETTLE_MS));
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::ToggleHdr { target_ids, enable },
                cfg: s.saved.clone(),
                generation: s.generation.load(Ordering::Acquire),
                brightness: None,
                profile_executable: None,
                property: None,
            },
            s.tray_popup,
            supported,
            enabled,
        ))
    })
    .flatten();
    let Some((tx, command, popup, supported, enabled)) = dispatch else {
        return;
    };
    let pending_msg = if enable {
        t("正在开启 HDR…", "Enabling HDR…")
    } else {
        t("正在关闭 HDR…", "Disabling HDR…")
    };
    if IsWindow(popup).as_bool() {
        tray_popup::set_hdr_state(popup, supported, enabled, true, Some(pending_msg));
        refresh_open_tray_detail(popup, None, Some(pending_msg));
    }
    if tx.send(command).is_err() {
        state(|s| s.hdr_pending = false);
        let err = "调光线程已停止，请重启程序";
        if IsWindow(popup).as_bool() {
            tray_popup::set_hdr_state(popup, supported, enabled, false, Some(err));
            refresh_open_tray_detail(popup, None, Some(err));
        }
        feedback(err);
    }
}

pub(crate) unsafe fn tray_open_monitor_detail(popup: HWND, device_id: &str) {
    let plan = state(|s| {
        if s.tray_popup != popup || s.exiting {
            return None;
        }
        let key = vcp_cache_key(device_id);
        let has_cache = s.vcp_cache.contains_key(&key);
        let can_vcp = s
            .tray_contents
            .as_ref()
            .and_then(|contents| {
                contents
                    .displays
                    .iter()
                    .find(|d| vcp_cache_key(&d.id) == key || d.id.eq_ignore_ascii_case(device_id))
                    .map(|d| d.can_vcp)
            })
            .unwrap_or_else(|| is_vcp_candidate_id(device_id, s.opts.test));
        let prefetching_this = s
            .vcp_prefetch_active
            .as_ref()
            .is_some_and(|(_, id, _, _)| vcp_cache_key(id) == key);
        let need_fetch = can_vcp && !has_cache;
        let detail = monitor_detail_from_app(
            s,
            device_id,
            None,
            need_fetch,
            need_fetch && !prefetching_this,
            None,
        );
        Some((detail, need_fetch && !prefetching_this))
    })
    .flatten();
    let Some((detail, submit_refresh)) = plan else {
        return;
    };
    tray_popup::show_detail(popup, detail);
    if submit_refresh {
        let ticket = NEXT_TRAY_PROPERTY_TICKET.fetch_add(1, Ordering::Relaxed);
        if let Err(error) = submit_property(
            PropertyOrigin::TrayPopup(popup),
            ticket,
            device_id.to_owned(),
            PropertyAction::Vcp(vcp_worker::Action::Editor(vcp_editor::Request::Refresh)),
        ) {
            refresh_open_tray_detail(popup, None, Some(&error));
        }
    }
}

pub(crate) unsafe fn tray_detail_apply_vcp(
    popup: HWND,
    device_id: String,
    code: u8,
    value: u32,
    expected_current: Option<u32>,
) {
    if !state(|s| s.tray_popup == popup && !s.exiting).unwrap_or(false) {
        return;
    }
    let ticket = NEXT_TRAY_PROPERTY_TICKET.fetch_add(1, Ordering::Relaxed);
    if let Err(error) = submit_property(
        PropertyOrigin::TrayPopup(popup),
        ticket,
        device_id,
        PropertyAction::Vcp(vcp_worker::Action::Editor(vcp_editor::Request::Apply {
            code,
            value,
            expected_current,
            expected_maximum: None,
        })),
    ) {
        refresh_open_tray_detail(popup, None, Some(&error));
    }
}

pub(crate) unsafe fn tray_detail_refresh_vcp(popup: HWND, device_id: String) {
    if !state(|s| s.tray_popup == popup && !s.exiting).unwrap_or(false) {
        return;
    }
    let ticket = NEXT_TRAY_PROPERTY_TICKET.fetch_add(1, Ordering::Relaxed);
    match submit_property(
        PropertyOrigin::TrayPopup(popup),
        ticket,
        device_id,
        PropertyAction::Vcp(vcp_worker::Action::Editor(vcp_editor::Request::Refresh)),
    ) {
        Ok(()) => refresh_open_tray_detail(popup, None, Some(t("正在刷新读数…", "Refreshing…"))),
        Err(error) => refresh_open_tray_detail(popup, None, Some(&error)),
    }
}

pub(crate) unsafe fn tray_detail_recover_vcp(popup: HWND, device_id: String) {
    if !state(|s| s.tray_popup == popup && !s.exiting).unwrap_or(false) {
        return;
    }
    let ticket = NEXT_TRAY_PROPERTY_TICKET.fetch_add(1, Ordering::Relaxed);
    match submit_property(
        PropertyOrigin::TrayPopup(popup),
        ticket,
        device_id,
        PropertyAction::Vcp(vcp_worker::Action::Editor(vcp_editor::Request::Recover)),
    ) {
        Ok(()) => refresh_open_tray_detail(popup, None, Some(t("正在恢复原值…", "Recovering…"))),
        Err(error) => refresh_open_tray_detail(popup, None, Some(&error)),
    }
}

pub(crate) unsafe fn tray_detail_toggle_hdr(popup: HWND, device_id: &str) {
    let next_enable = state(|s| {
        if s.tray_popup != popup || s.exiting {
            return None;
        }
        let current = s
            .hdr_states
            .iter()
            .find(|h| sog::native::same_hdr_display(device_id, &h.display_id))
            .is_some_and(|h| h.supported && h.enabled);
        Some(!current)
    })
    .flatten();
    if let Some(enable) = next_enable {
        request_hdr_toggle(Some(vec![device_id.to_owned()]), enable);
    }
}

pub(crate) unsafe fn tray_detail_open_full_vcp(popup: HWND, device_id: String) {
    let status = state(|s| {
        if s.tray_popup != popup {
            return None;
        }
        if s.exiting || s.saving || s.phase != "light" {
            return Some(Err(t(
                "当前有其他操作进行中，请稍后再打开完整属性",
                "Busy with another operation; try again shortly",
            )));
        }
        Some(Ok(()))
    })
    .flatten();
    match status {
        Some(Ok(())) => {
            tray_popup::close(popup);
            show_settings();
            show_vcp_editor_for(Some(&device_id));
        }
        Some(Err(msg)) => refresh_open_tray_detail(popup, None, Some(msg)),
        None => {}
    }
}

pub(crate) unsafe fn tray_detail_open_sdr(popup: HWND, device_id: String) {
    let status = state(|s| {
        if s.tray_popup != popup {
            return None;
        }
        if s.exiting || s.saving || s.phase != "light" {
            return Some(Err(t(
                "当前有其他操作进行中，请稍后再打开 SDR 白级",
                "Busy with another operation; try again shortly",
            )));
        }
        Some(Ok(()))
    })
    .flatten();
    match status {
        Some(Ok(())) => {
            tray_popup::close(popup);
            show_settings();
            show_sdr_editor_for(Some(&device_id));
        }
        Some(Err(msg)) => refresh_open_tray_detail(popup, None, Some(msg)),
        None => {}
    }
}
pub(crate) fn tray_popup_closed(hwnd: HWND) {
    state(|s| {
        if s.tray_popup == hwnd {
            s.tray_popup = HWND::default();
        }
    });
}

pub(crate) unsafe fn set_tray_linked(hwnd: HWND, linked: bool) {
    if let Some(owner) = state(|s| {
        if s.tray_popup != hwnd || s.exiting || s.draft.brightness_linked == linked {
            return None;
        }
        s.draft.brightness_linked = linked;
        Some(s.owner)
    })
    .flatten()
    {
        let _ = PostMessageW(owner, WM_TRAY_LINK, WPARAM(0), LPARAM(0));
    }
}

unsafe fn toggle_automation_enabled() {
    let next = state(|s| (!s.exiting).then_some(!s.draft.automation_rules_enabled));
    let Some(next) = next.flatten() else {
        return;
    };
    state(|s| s.draft.automation_rules_enabled = next);
    let popup = state(|s| s.tray_popup).unwrap_or_default();
    if IsWindow(popup).as_bool() {
        tray_popup::set_automation_enabled(popup, next);
    }
    refresh(false);
    save_draft();
    let message = if next {
        "自动化已启用"
    } else {
        "自动化已停用"
    };
    feedback(message);
}

fn queue_slider_brightness(s: &mut App, command: BrightnessCommand) -> Option<HWND> {
    if !s.ready
        || s.exiting
        || s.capture
        || s.desired
        || s.physical_request.is_some()
        || command.device_ids.is_empty()
        || !matches!(
            s.phase,
            "light" | "brightness" | "brightness_transition" | "idle"
        )
    {
        return None;
    }
    s.ambient_controller
        .notify_manual(unsafe { GetTickCount64() });
    s.schedule.manual(unsafe { GetTickCount64() });
    s.idle.require_restore();
    let now = unsafe { GetTickCount64() };
    let not_before_ms = s
        .tray_brightness_last_submit_ms
        .saturating_add(TRAY_BRIGHTNESS_INTERVAL_MS);
    if let BrightnessAction::SetPercent(target) = command.action {
        if let Some(new_id) = command.device_ids.first() {
            if let Some(pending) = s
                .pending_brightness
                .as_mut()
                .filter(|pending| pending.slider)
            {
                match &mut pending.command.action {
                    BrightnessAction::SetPercent(previous)
                        if pending.command.device_ids != command.device_ids =>
                    {
                        if let Some(earlier_id) = pending.command.device_ids.first().cloned() {
                            let new_id = new_id.clone();
                            pending.command.device_ids.push(new_id.clone());
                            pending.command.action =
                                BrightnessAction::SetPercentPerDevice(BTreeMap::from([
                                    (earlier_id, *previous),
                                    (new_id, target),
                                ]));
                            pending.not_before_ms = pending.not_before_ms.max(not_before_ms);
                            return Some(s.owner);
                        }
                    }
                    BrightnessAction::SetPercentPerDevice(targets) => {
                        let id = new_id.clone();
                        if targets.insert(id.clone(), target).is_none() {
                            pending.command.device_ids.push(id);
                        }
                        pending.not_before_ms = pending.not_before_ms.max(not_before_ms);
                        return Some(s.owner);
                    }
                    _ => {}
                }
            }
        }
    }
    let pending_not_before = if s.tray_brightness_last_submit_ms == 0 {
        now
    } else {
        not_before_ms
    };
    s.pending_brightness = Some(PendingBrightness {
        command,
        scope: s.saved.selected_displays.clone(),
        announce: false,
        slider: true,
        not_before_ms: pending_not_before,
    });
    Some(s.owner)
}

pub(crate) unsafe fn queue_tray_brightness(
    hwnd: HWND,
    command: BrightnessCommand,
    flush_now: bool,
) {
    let result = state(|s| {
        if s.tray_popup != hwnd {
            return None;
        }
        if command.device_ids.is_empty()
            || !command
                .device_ids
                .iter()
                .all(|id| s.brightness_targets.contains(id) && s.saved.show_in_tray(id))
        {
            return Some(Err("显示器列表正在刷新，请稍后再调节"));
        }
        match queue_slider_brightness(s, command) {
            Some(owner) => Some(Ok(owner)),
            None => Some(Err("当前正在处理其他操作，请稍后再调节")),
        }
    })
    .flatten();
    match result {
        Some(Ok(owner)) => {
            let _ = PostMessageW(
                owner,
                WM_TRAY_BRIGHTNESS,
                WPARAM(usize::from(flush_now)),
                LPARAM(0),
            );
        }
        Some(Err(message)) => {
            tray_popup::revert_sliders(hwnd, message);
        }
        None => {}
    }
}

fn should_refresh_on_display_power_status(previous: Option<u32>, current: u32) -> bool {
    current == 1 && previous.is_some_and(|prev| prev != 1)
}

unsafe fn schedule_wake_snapshot_refresh() {
    let displays = sog::native::displays().ok();
    state(|s| {
        if let Some(displays) = displays {
            s.displays = displays;
        }
        // Invalidate any in-flight pre-sleep snapshot without clearing cached
        // tray display rows so the popup remains populated during refresh.
        s.display_revision = s.display_revision.wrapping_add(1);
        s.brightness_snapshot_pending = None;
        s.snapshot_refresh_pending = true;
    });
    request_display_snapshot();
}

unsafe fn flush_pending_snapshot_refresh() {
    if state(|s| {
        s.can_read_brightness_snapshot()
            && (s.snapshot_refresh_pending
                || (IsWindow(s.tray_popup).as_bool() && s.tray_contents.is_none()))
    })
    .unwrap_or(false)
    {
        request_display_snapshot();
    }
}

unsafe fn request_display_snapshot() {
    let error = state(|s| {
        if !s.can_read_brightness_snapshot() {
            return None;
        }
        let err = s.queue_brightness_snapshot().err();
        if err.is_some() {
            s.snapshot_refresh_pending = false;
        }
        err
    })
    .flatten();
    if let Some(error) = error {
        finish_tray_snapshot(tray_popup::Contents {
            message: error.into(),
            ..tray_popup::Contents::default()
        });
        feedback(error);
    }
}

unsafe fn finish_tray_snapshot(contents: tray_popup::Contents) {
    let (popup, open_pending, queued_references) = state(|s| {
        (
            s.tray_popup,
            std::mem::take(&mut s.tray_open_pending),
            s.pending_brightness
                .as_ref()
                .map(|pending| pending.slider_references().to_vec())
                .unwrap_or_default(),
        )
    })
    .unwrap_or_default();
    if IsWindow(popup).as_bool() {
        if let Err(error) = tray_popup::set_contents(popup, &contents, &queued_references) {
            tray_popup::status(popup, &error);
        }
    } else if open_pending {
        open_tray_popup(&contents);
    }
}
unsafe fn about() {
    cancel_capture();
    let Some((existing, owner, theme_pref, style, test, dir)) = state(|s| {
        (!s.exiting).then(|| {
            (
                s.about,
                if s.settings.0.is_null() {
                    s.owner
                } else {
                    s.settings
                },
                s.draft.theme,
                s.draft.interface_style,
                s.opts.test,
                s.opts.dir.clone(),
            )
        })
    })
    .flatten() else {
        return;
    };
    let background_test = test && std::env::var_os("SOG_TEST_WORKAREA").is_some();
    // In isolated background runs on an inactive desktop we still allow dialog
    // activation inside that desktop, while avoiding foreground stealing on active runs.
    let activate = !background_test || test;
    let colors = theme::palette_for(
        theme_pref.is_dark(theme::system_dark(test.then_some(dir.as_path()))),
        style,
        test,
    );
    if IsWindow(existing).as_bool() {
        if !background_test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    match about_window::show(owner, colors, test, activate) {
        Ok(h) => {
            state(|s| s.about = h);
        }
        Err(error) => feedback(error),
    }
}
pub(crate) fn about_closed(hwnd: HWND) {
    state(|s| {
        if s.about == hwnd {
            s.about = HWND::default();
        }
    });
}
unsafe fn show_display_picker(scope: DisplayScope) {
    cancel_capture();
    let existing = state(|s| s.display_picker).unwrap_or_default();
    if IsWindow(existing).as_bool() {
        return;
    }
    let displays = match sog::native::displays() {
        Ok(displays) => displays,
        Err(error) => {
            feedback(error);
            return;
        }
    };
    state(|s| s.displays = displays.clone());
    let Some((parent, callback, cfg, test, dir)) = state(|s| {
        (!s.exiting).then(|| {
            (
                if s.settings.0.is_null() {
                    s.owner
                } else {
                    s.settings
                },
                s.owner,
                s.draft.clone(),
                s.opts.test,
                s.opts.dir.clone(),
            )
        })
    })
    .flatten() else {
        return;
    };
    let dark = cfg
        .theme
        .is_dark(theme::system_dark(test.then_some(dir.as_path())));
    match crate::display_picker::show(
        parent,
        callback,
        WM_DISPLAY_SELECTION,
        displays,
        match scope {
            DisplayScope::Simulated => cfg.selected_displays,
            DisplayScope::Physical => cfg.physical_selected_displays,
            DisplayScope::BrightnessKeys => cfg.brightness_hotkeys.selected_displays,
        },
        scope,
        theme::palette_for(dark, cfg.interface_style, test),
        !test,
    ) {
        Ok(picker) => {
            state(|s| {
                s.display_picker = picker;
                s.display_scope = scope;
            });
            sync_desktop_mouse();
        }
        Err(error) => feedback(error),
    }
}
unsafe fn panel_command(wparam: WPARAM, source: HWND) {
    let id = (wparam.0 & 0xffff) as i32;
    let event = (wparam.0 >> 16) as u32;
    if state(|s| s.exiting).unwrap_or(true) {
        return;
    }
    match id {
        p::REFRESH_DISPLAYS => {
            request_display_snapshot();
            return;
        }
        p::IDENTIFY_DISPLAYS if event == BN_CLICKED => {
            show_display_ids();
            return;
        }
        p::TWINKLE_IMPORT if event == BN_CLICKED => {
            show_twinkle_import();
            return;
        }
        p::DISPLAY_DIAGNOSTICS if event == BN_CLICKED => {
            show_diagnostics();
            return;
        }
        p::CHECK_UPDATES if event == BN_CLICKED => {
            start_update_check(true);
            return;
        }
        p::DISPLAY_SETTINGS if event == BN_CLICKED => {
            show_display_settings();
            return;
        }
        p::DISPLAY_VCP if event == BN_CLICKED => {
            show_vcp_editor();
            return;
        }
        p::DISPLAY_SDR if event == BN_CLICKED => {
            show_sdr_editor();
            return;
        }
        p::VCP_HOTKEYS if event == BN_CLICKED => {
            show_vcp_hotkeys();
            return;
        }
        p::SCREENS => {
            show_display_picker(DisplayScope::Simulated);
            return;
        }
        p::PHYSICAL_SCREENS => {
            show_display_picker(DisplayScope::Physical);
            return;
        }
        p::BRIGHTNESS_KEY_SCOPE if event == BN_CLICKED => {
            show_display_picker(DisplayScope::BrightnessKeys);
            return;
        }
        p::MAXIMIZE => {
            let Some(h) = state(|s| s.settings) else {
                return;
            };
            let _ = ShowWindow(
                h,
                if IsZoomed(h).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                },
            );
            return;
        }
        p::RETRY => {
            save_draft();
            return;
        }
        p::ABOUT => {
            about();
            return;
        }
        p::TOGGLE => {
            toggle();
            return;
        }
        p::PHYSICAL_POWER => {
            request_physical(None);
            return;
        }
        p::PHYSICAL_CLEAR => {
            if state(|s| s.saving).unwrap_or(true) {
                feedback("请等待当前设置保存完成");
            } else {
                cancel_capture();
                state(|s| s.draft.physical_hotkey = None);
                refresh(false);
                save_draft();
            }
            return;
        }
        p::PHYSICAL_SIMULATE => {
            let Some(opts) = state(|s| s.opts.clone()) else {
                return;
            };
            if !opts.test {
                feedback("物理链路模拟只在隔离测试模式运行");
            } else {
                match run_physical_simulation(&opts) {
                    Ok(()) => feedback("物理链路模拟完成，结果已写入 physical-simulation.json"),
                    Err(error) => feedback(format!("物理链路模拟失败：{error}")),
                }
            }
            return;
        }
        p::CLOSE | p::MINIMIZE => {
            cancel_capture();
            let Some((h, exit)) = state(|s| {
                (
                    s.settings,
                    id == p::CLOSE && s.draft.close_action == CloseAction::Exit,
                )
            }) else {
                return;
            };
            if exit {
                begin_exit();
            } else {
                let _ = ShowWindow(h, SW_HIDE);
                schedule_panel_idle_release();
                publish();
            }
            return;
        }
        id if p::is_hotkey_id(id) && event == BN_CLICKED => {
            if state(|s| s.saving || s.reserved.is_some()).unwrap_or(true) {
                feedback("请等待当前设置保存完成");
                return;
            }
            cancel_capture();
            if let Some(owner) = state(|s| {
                s.pending_edit = 0;
                s.capture = true;
                s.capture_target = id;
                s.first_hotkey = None;
                s.first_physical = None;
                s.owner
            }) {
                let _ = KillTimer(owner, TIMER_EDIT);
            }
            sync_desktop_mouse();
            let brightness = brightness_key_slot(id).is_some();
            let keyboard_only = brightness || id == p::PHYSICAL_HOTKEY;
            let label = if brightness {
                "键盘录入 · 退格清除 · Esc 取消"
            } else if keyboard_only {
                "请按键盘组合键… · Esc 取消"
            } else {
                "请按键盘或鼠标键… · Esc 取消"
            };
            if state(|s| s.opts.test).unwrap_or(false) {
                // Isolated message tests exercise capture without installing global work-session hooks.
                let h = state(|s| s.settings).unwrap_or_default();
                p::set_capture(h, id, true, label);
                feedback("正在录入快捷键，原快捷键暂不执行");
                return;
            }
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(capture_hook), instance(), 0) {
                Ok(hook) => {
                    let mouse = if keyboard_only {
                        HHOOK::default()
                    } else {
                        match SetWindowsHookExW(WH_MOUSE_LL, Some(capture_mouse), instance(), 0) {
                            Ok(mouse) => mouse,
                            Err(error) => {
                                let _ = UnhookWindowsHookEx(hook);
                                state(|s| s.capture = false);
                                sync_desktop_mouse();
                                feedback(format!("无法开始鼠标按键录入：{error}"));
                                return;
                            }
                        }
                    };
                    let h = state(|s| {
                        s.capture = true;
                        s.hook = hook;
                        s.mouse_capture_hook = mouse;
                        s.settings
                    })
                    .unwrap_or_default();
                    p::set_capture(h, id, true, label);
                    feedback("正在录入快捷键，原快捷键暂不执行");
                }
                Err(e) => {
                    state(|s| s.capture = false);
                    sync_desktop_mouse();
                    feedback(format!("无法开始快捷键录入：{e}"));
                }
            }
            return;
        }
        p::MEASURE => {
            request(Operation::Measure, true);
            return;
        }
        p::HEADER_THEME_TOGGLE if event == BN_CLICKED => {
            let currently_dark = state(|s| {
                let test_dir = s.opts.test.then(|| s.opts.dir.clone());
                p::effective_dark(s.settings)
                    .unwrap_or_else(|| theme::system_dark(test_dir.as_deref()))
            })
            .unwrap_or(false);
            let target = if currently_dark {
                SystemTheme::Light
            } else {
                SystemTheme::Dark
            };
            request_system_theme(target, SystemThemeSource::Header);
            return;
        }
        p::SYSTEM_THEME_LIGHT | p::SYSTEM_THEME_DARK if event == BN_CLICKED => {
            let target = if id == p::SYSTEM_THEME_DARK {
                SystemTheme::Dark
            } else {
                SystemTheme::Light
            };
            request_system_theme(target, SystemThemeSource::Settings);
            return;
        }
        p::PRESETS if event == BN_CLICKED => {
            show_presets();
            return;
        }
        p::PRESET_EDITOR if event == BN_CLICKED => {
            show_preset_editor();
            return;
        }
        p::APP_PROFILES if event == BN_CLICKED => {
            show_app_profiles();
            return;
        }
        p::BRIGHTNESS_SEQUENCES if event == BN_CLICKED => {
            show_brightness_sequences();
            return;
        }
        p::AUTOMATION_VIEW if event == BN_CLICKED => {
            show_automation_rules();
            return;
        }
        _ => {}
    }
    if event != BN_CLICKED && event != EN_CHANGE && event != EN_KILLFOCUS {
        return;
    }
    if matches!(
        id,
        p::NAV_OVERVIEW
            | p::NAV_DISPLAYS
            | p::NAV_SCREEN_OFF
            | p::NAV_TRIGGERS
            | p::NAV_AUTOMATION
            | p::NAV_APPEARANCE
            | p::NAV_SETTINGS
    ) {
        let page = match id {
            p::NAV_OVERVIEW => p::Page::Overview,
            p::NAV_DISPLAYS => p::Page::Displays,
            p::NAV_SCREEN_OFF => p::Page::ScreenOff,
            p::NAV_TRIGGERS => p::Page::Triggers,
            p::NAV_AUTOMATION => p::Page::Automation,
            p::NAV_APPEARANCE => p::Page::Appearance,
            _ => p::Page::Settings,
        };
        let settings = state(|s| {
            s.last_panel_page = page;
            s.settings
        })
        .unwrap_or_default();
        p::set_page(settings, page);
        publish();
        return;
    }
    if [
        p::DELAY,
        p::DARK_TIME,
        p::LIGHT_TIME,
        p::AUTOMATION_TRANSITION,
        p::IDLE_SECONDS,
        p::TRAY_WHEEL_STEP,
        p::BRIGHTNESS_SET_PERCENT,
        p::BRIGHTNESS_STEP_PERCENT,
        p::BRIGHTNESS_CYCLE_PERCENTAGES,
        p::GAMMA_DIM_PERCENT,
        p::ALS_POLL_SECS,
        p::ALS_YOCTO_URL,
        p::UDP_PORT,
        p::UDP_KEY,
    ]
    .contains(&id)
    {
        let Some(owner) = state(|s| {
            s.pending_edit = if event == EN_CHANGE { id } else { 0 };
            s.owner
        }) else {
            return;
        };
        let _ = KillTimer(owner, TIMER_EDIT);
        if event == EN_CHANGE {
            SetTimer(owner, TIMER_EDIT, 350, None);
            return;
        }
    }
    if event == EN_KILLFOCUS && p::display_index(id).is_some() {
        request_brightness(source, None);
        return;
    }
    let Some((h, mut cfg)) = state(|s| (s.settings, s.draft.clone())) else {
        return;
    };
    let checked = |id| SendMessageW(p::control(h, id), BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
    let parsed: Result<(), String> = (|| {
        match id {
            p::EXT => cfg.dim_external = checked(id),
            p::INT => cfg.dim_internal = checked(id),
            p::HDR => cfg.hdr_off = checked(id),
            p::HDR_AUTO_SDR => cfg.hdr_auto_sdr = checked(id),
            p::AUTOSTART => cfg.autostart = checked(id),
            p::PANEL_IDLE_RELEASE => {
                cfg.panel_idle_release = checked(id);
                if !cfg.panel_idle_release {
                    if let Some(owner) = state(|s| s.owner) {
                        let _ = KillTimer(owner, TIMER_PANEL_IDLE);
                    }
                }
            }
            p::SCHEDULE => cfg.schedule_enabled = checked(id),
            p::AUTOMATION_RULES => cfg.automation_rules_enabled = checked(id),
            p::AUTOMATION_INTERPOLATION => cfg.automation_interpolation_enabled = checked(id),
            p::IDLE_DIM => cfg.idle.enabled = checked(id),
            p::IDLE_FULLSCREEN => cfg.idle.pause_fullscreen = checked(id),
            p::IDLE_MEDIA => cfg.idle.pause_media = checked(id),
            p::RESTORE_AT_STARTUP => cfg.restore_brightness_at_startup = checked(id),
            p::RESTORE_ON_RESUME => cfg.restore_brightness_on_resume = checked(id),
            p::RESTORE_ON_RECONNECT => cfg.restore_brightness_on_reconnect = checked(id),
            p::TRAY_WHEEL => cfg.tray_wheel_enabled = checked(id),
            p::TRAY_WHEEL_REVERSE => cfg.tray_wheel_reverse = checked(id),
            p::BRIGHTNESS_OSD => cfg.brightness_osd = checked(id),
            p::HOTKEY_DOUBLE => cfg.hotkey_double_click = checked(id),
            p::PHYSICAL_DOUBLE => cfg.physical_double_click = checked(id),
            p::PHYSICAL_DDC_POWER_OFF => cfg.physical_ddc_off_mode = DdcOffMode::PowerOff,
            p::PHYSICAL_DDC_DPMS_OFF => cfg.physical_ddc_off_mode = DdcOffMode::DpmsOff,
            p::DESKTOP_ENABLED => cfg.desktop_trigger_enabled = checked(id),
            p::DESKTOP_DOUBLE => cfg.desktop_double_click = checked(id),
            p::BRIGHTNESS_LINK => cfg.brightness_linked = checked(id),
            p::BRIGHTNESS_CYCLE_MODE => cfg.brightness_hotkeys.cycle_by_trigger = checked(id),
            p::BLACK => cfg.dim_order = DimOrder::BlackFirst,
            p::DIM => cfg.dim_order = DimOrder::DimFirst,
            p::FADE => cfg.dim_order = DimOrder::Fade,
            p::READY => cfg.restore_mode = RestoreMode::Ready,
            p::DELAY_MODE => cfg.restore_mode = RestoreMode::Delay,
            p::CUR_AUTO => cfg.cursor_mode = CursorMode::Auto,
            p::CUR_HIDE => cfg.cursor_mode = CursorMode::Hide,
            p::CUR_KEEP => cfg.cursor_mode = CursorMode::Keep,
            p::CLOSE_HIDE => cfg.close_action = CloseAction::Hide,
            p::CLOSE_EXIT => cfg.close_action = CloseAction::Exit,
            p::THEME_LIGHT => cfg.theme = Theme::Light,
            p::THEME_DARK => cfg.theme = Theme::Dark,
            p::THEME_SYSTEM => cfg.theme = Theme::System,
            p::LANGUAGE_SYSTEM => cfg.language = Language::System,
            p::LANGUAGE_ZH => cfg.language = Language::ZhCn,
            p::LANGUAGE_EN => cfg.language = Language::EnUs,
            p::AUTO_CHECK_UPDATES => cfg.auto_check_updates = checked(id),
            p::AUTO_INSTALL_UPDATES => cfg.auto_install_updates = checked(id),
            p::UPDATE_CHANNEL_STABLE => cfg.update_channel = UpdateChannel::Stable,
            p::UPDATE_CHANNEL_PREVIEW => cfg.update_channel = UpdateChannel::Preview,
            p::PANEL_MATERIAL_SOLID => cfg.panel_material = PanelMaterial::Solid,
            p::PANEL_MATERIAL_ACRYLIC => cfg.panel_material = PanelMaterial::Acrylic,
            p::PANEL_MATERIAL_MICA => cfg.panel_material = PanelMaterial::Mica,
            p::PANEL_MATERIAL_MICA_ALT => cfg.panel_material = PanelMaterial::MicaAlt,
            p::INTERFACE_MOTION => cfg.interface_motion = checked(id),
            p::MATERIAL_SYSTEM => cfg.tray_material = TrayMaterial::System,
            p::MATERIAL_SOLID => cfg.tray_material = TrayMaterial::Solid,
            p::TRAY_ICON_BRAND => cfg.tray_icon = TrayIconStyle::Brand,
            p::TRAY_ICON_BRIGHTNESS => cfg.tray_icon = TrayIconStyle::Brightness,
            p::TRAY_INLINE_CONTROLS => cfg.tray_inline_controls = checked(id),
            p::GAMMA_DIM_ENABLED => {
                cfg.gamma_dim.enabled = checked(id);
                if cfg.gamma_dim.enabled && cfg.gamma_dim.dim_percent == 0 {
                    cfg.gamma_dim.dim_percent = 25;
                }
            }
            p::GAMMA_DIM_PERCENT => {
                cfg.gamma_dim.dim_percent = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 0–85 之间的软件压暗百分比")?;
            }
            p::ALS_ENABLED => cfg.ambient_light.enabled = checked(id),
            p::ALS_SOURCE_WINDOWS => cfg.ambient_light.source = AmbientSource::WindowsAls,
            p::ALS_SOURCE_YOCTO => cfg.ambient_light.source = AmbientSource::YoctoHttp,
            p::ALS_POLL_SECS => {
                cfg.ambient_light.poll_interval_secs = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 1–60 秒")?;
            }
            p::ALS_YOCTO_URL => {
                cfg.ambient_light.yocto_url = p::value(h, id).trim().to_owned();
            }
            p::UDP_ENABLED => cfg.udp_server.enabled = checked(id),
            p::UDP_PORT => {
                cfg.udp_server.port = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 1024–65535 的端口号")?;
            }
            p::UDP_ALLOW_LAN => cfg.udp_server.allow_lan = checked(id),
            p::UDP_KEY => {
                cfg.udp_server.key = p::value(h, id).trim().to_owned();
            }
            p::DELAY => {
                cfg.delay_ms = p::value(h, id)
                    .parse::<u32>()
                    .map_err(|_| "请输入 0–500 ms，当前输入尚未保存")?
            }
            p::DARK_TIME => cfg.dark_at = Time::parse(&p::value(h, id))?,
            p::LIGHT_TIME => cfg.light_at = Time::parse(&p::value(h, id))?,
            p::AUTOMATION_TRANSITION => {
                cfg.automation_transition_ms = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 0–30000 ms")?;
            }
            p::IDLE_SECONDS => {
                cfg.idle.after_seconds = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 1–86400 秒")?;
            }
            p::TRAY_WHEEL_STEP => {
                cfg.tray_wheel_step = p::value(h, id)
                    .trim()
                    .parse()
                    .map_err(|_| "请输入 1–100 个百分比点")?;
            }
            p::BRIGHTNESS_SET_PERCENT | p::BRIGHTNESS_STEP_PERCENT => {
                let value = p::value(h, id)
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "请输入整数百分比")?;
                if id == p::BRIGHTNESS_SET_PERCENT {
                    cfg.brightness_hotkeys.set_percent = value;
                } else {
                    cfg.brightness_hotkeys.step_percent = value;
                }
            }
            p::BRIGHTNESS_CYCLE_PERCENTAGES => {
                cfg.brightness_hotkeys.cycle_percentages =
                    BrightnessHotkeys::parse_cycle(&p::value(h, id))?;
            }
            _ => return Ok(()),
        }
        cfg.validate()
    })();
    match parsed {
        Err(e) => feedback(format!("尚未保存：{e}")),
        Ok(()) => {
            state(|s| s.draft = cfg);
            refresh(false);
            save_draft();
        }
    }
}

fn overlay_rectangles(
    displays: &[sog::native::DisplayInfo],
    selected: Option<&[String]>,
    restriction: Option<&str>,
) -> Result<Vec<[i32; 4]>, String> {
    let included = |display: &sog::native::DisplayInfo| {
        display_is_selected(&display.id, selected)
            && restriction
                .is_none_or(|id| display_is_selected(id, Some(std::slice::from_ref(&display.id))))
    };
    let chosen: Vec<_> = displays.iter().filter(|d| included(d)).collect();
    if chosen.is_empty() {
        return Err("所选屏幕当前未连接，请在“切换屏幕”中重新选择".into());
    }
    if chosen.iter().any(|display| {
        displays
            .iter()
            .any(|other| display.source == other.source && !included(other))
    }) {
        return Err("镜像显示器共用同一桌面，请一起选择或先改为扩展显示".into());
    }
    Ok(chosen.into_iter().map(|display| display.rect).collect())
}
fn current_overlay_rectangles() -> Result<Vec<[i32; 4]>, String> {
    state(|s| {
        overlay_rectangles(
            &s.displays,
            s.dark_selection.as_deref(),
            s.opts.restrict_id.as_deref(),
        )
    })
    .unwrap_or_else(|| Err("屏幕状态不可用".into()))
}
fn has_uncovered_display(displays: &[sog::native::DisplayInfo], rectangles: &[[i32; 4]]) -> bool {
    displays
        .iter()
        .any(|display| !rectangles.contains(&display.rect))
}
fn set_desktop_dark(dark: bool) {
    state(|s| {
        if let Some((_, listener)) = &s.desktop_mouse {
            listener.set_dark(dark);
        }
    });
}
unsafe fn destroy_overlays(handles: &[HWND]) {
    for &hwnd in handles {
        if !hwnd.0.is_null() && IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Create one per-monitor rectangular overlay window without a cross-monitor
/// `SetWindowRgn` surface. Sets `SetLayeredWindowAttributes` before
/// `SetWindowDisplayAffinity` to avoid Win10 19045 `ERROR_NOT_ENOUGH_MEMORY`
/// (`0x80070008`) on uninitialized layered windows, and falls back gracefully
/// on pure local desktops while remaining fail-closed during remote sessions.
unsafe fn create_overlay_window(
    area: [i32; 4],
    alpha: u8,
    test: bool,
    remote: bool,
) -> Result<(HWND, bool), String> {
    let width = (area[2] - area[0]).max(1);
    let height = (area[3] - area[1]).max(1);
    let h = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        w!("SOGRustOverlay"),
        w!("ShyDisplay 覆盖窗"),
        WS_POPUP,
        area[0],
        area[1],
        width,
        height,
        None,
        None,
        instance(),
        None,
    )
    .map_err(|e| e.to_string())?;
    if let Err(e) = SetLayeredWindowAttributes(h, COLORREF(0), alpha, LWA_ALPHA) {
        let _ = DestroyWindow(h);
        return Err(format!("黑窗分层属性初始化失败：{e}"));
    }
    let mut capture_excluded = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).is_ok();
    if !capture_excluded && !test {
        // Some Windows 10 DWM/driver combinations only accept
        // WDA_EXCLUDEFROMCAPTURE after the layered sprite has been realized.
        // Cloak first so no black frame can ever leak to remote capture.
        let cloak = BOOL(1);
        let cloaked = DwmSetWindowAttribute(
            h,
            DWMWA_CLOAK,
            (&cloak as *const BOOL).cast(),
            size_of::<BOOL>() as u32,
        )
        .is_ok();
        if cloaked {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            capture_excluded = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE).is_ok();
            if !capture_excluded {
                let _ = ShowWindow(h, SW_HIDE);
                let uncloak = BOOL(0);
                let _ = DwmSetWindowAttribute(
                    h,
                    DWMWA_CLOAK,
                    (&uncloak as *const BOOL).cast(),
                    size_of::<BOOL>() as u32,
                );
            }
        }
    }
    if !capture_excluded && remote {
        let _ = DestroyWindow(h);
        return Err("远程桌面活动时黑窗无法从远程捕获中排除".into());
    }
    Ok((h, capture_excluded))
}

unsafe fn reveal_overlays(handles: &[HWND], test: bool) {
    if test {
        return;
    }
    let uncloak = BOOL(0);
    for &hwnd in handles {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&uncloak as *const BOOL).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

unsafe fn create_overlay_set(
    rectangles: &[[i32; 4]],
    alpha: u8,
    test: bool,
) -> Result<(Vec<HWND>, bool), String> {
    if rectangles.is_empty() {
        return Err("没有可覆盖的屏幕".into());
    }
    register(
        "SOGRustOverlay",
        Some(overlay_proc),
        HBRUSH(GetStockObject(BLACK_BRUSH).0),
    )?;
    let remote = !test && sog::native::remote_active();
    let mut created = Vec::with_capacity(rectangles.len());
    let mut all_excluded = true;
    for &area in rectangles {
        match create_overlay_window(area, alpha, test, remote) {
            Ok((hwnd, excluded)) => {
                created.push(hwnd);
                all_excluded &= excluded;
            }
            Err(error) => {
                destroy_overlays(&created);
                return Err(error);
            }
        }
    }
    Ok((created, all_excluded))
}

unsafe extern "system" fn overlay_proc(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // The controller owns topology and reapplies the selected region.
        WM_DISPLAYCHANGE => LRESULT(0),
        _ => DefWindowProcW(h, m, wparam, l),
    }
}
unsafe fn overlay(show: bool, hidden: bool) -> Result<(), String> {
    let start = Instant::now();
    let Some((existing, owner, test)) = state(|s| (s.overlays.clone(), s.owner, s.opts.test))
    else {
        return Ok(());
    };
    if show {
        osd::close(state(|s| s.osd).unwrap_or_default());
    }
    if !show {
        let _ = KillTimer(owner, TIMER_FADE);
        let restore_cursor = state(|s| s.cursor_hidden).unwrap_or(false) || hidden;
        let mut cursor_err = None;
        if restore_cursor {
            if !test {
                match sog::native::set_cursor_hidden(false) {
                    Ok(()) => {
                        state(|s| s.cursor_hidden = false);
                    }
                    Err(error) => {
                        cursor_err = Some(error);
                    }
                }
            } else {
                state(|s| s.cursor_hidden = false);
            }
        }
        let cursor_ms = start.elapsed().as_secs_f64() * 1000.0;
        // Reload the cursor while the overlay still covers the panels. Always
        // remove the overlay even if cursor reload failed so the user is never
        // trapped behind an opaque black window.
        if !existing.is_empty() {
            destroy_overlays(&existing);
            state(|s| {
                s.overlays.clear();
                s.overlay_capture_excluded = true;
            });
        }
        set_desktop_dark(false);
        let window_ms = start.elapsed().as_secs_f64() * 1000.0;
        if !existing.is_empty() || restore_cursor {
            record_presentation(
                serde_json::json!({"dark":false,"hidden":false,"window_ms":window_ms,"cursor_ms":cursor_ms,"simulated":test}),
            );
        }
        return match cursor_err {
            Some(error) => Err(error),
            None => Ok(()),
        };
    }
    if !existing.is_empty() {
        return Ok(());
    }
    let rectangles = current_overlay_rectangles()?;
    // System cursors are global. Preserve the pointer on screens that remain
    // usable when only part of the desktop is covered.
    let all_covered = state(|s| !has_uncovered_display(&s.displays, &rectangles)).unwrap_or(false);
    let hidden = hidden && all_covered;
    let fade = state(|s| s.saved.dim_order == DimOrder::Fade).unwrap_or(false) && animates();
    let alpha = if fade { 26 } else { 255 };
    let (created, all_excluded) = create_overlay_set(&rectangles, alpha, test)?;
    let created_ms = start.elapsed().as_secs_f64() * 1000.0;
    state(|s| {
        s.overlays = created.clone();
        s.overlay_capture_excluded = all_excluded;
        s.fade = alpha;
    });
    // The cursor and visible overlay are changed in this one UI dispatch,
    // after the recovery journal commits and before any hardware wait.
    if hidden {
        if !test {
            if let Err(error) = sog::native::set_cursor_hidden(true) {
                destroy_overlays(&created);
                state(|s| {
                    s.overlays.clear();
                    s.overlay_capture_excluded = true;
                });
                return Err(error);
            }
        }
        state(|s| s.cursor_hidden = true);
    }
    let cursor_ms = start.elapsed().as_secs_f64() * 1000.0;
    reveal_overlays(&created, test);
    set_desktop_dark(true);
    if !all_excluded && !test {
        feedback("黑窗已启用（当前系统或驱动不支持对截屏隐藏黑窗）");
    }
    if fade && SetTimer(owner, TIMER_FADE, 20, None) == 0 {
        state(|s| s.fade = 255);
        for &hwnd in &created {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
    }
    record_presentation(
        serde_json::json!({"dark":true,"hidden":hidden,"capture_excluded":all_excluded,"windows":created.len(),"created_ms":created_ms,"cursor_ms":cursor_ms,"window_ms":start.elapsed().as_secs_f64()*1000.0,"simulated":test}),
    );
    Ok(())
}
unsafe fn animates() -> bool {
    let mut enabled = BOOL(1);
    let _ = SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        Some((&mut enabled as *mut BOOL).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    );
    enabled.as_bool()
}
fn record_presentation(mut event: serde_json::Value) {
    let trace = state(|s| {
        if !s.opts.isolated {
            return None;
        }
        event["generation"] = s.generation.load(Ordering::Acquire).into();
        s.presentation_trace.push(event);
        Some((
            s.opts.dir.join("presentation-trace.json"),
            s.presentation_trace.clone(),
        ))
    })
    .flatten();
    if let Some((path, trace)) = trace {
        let _ = storage::atomic_json(&path, &trace);
    }
}
unsafe fn show_screen_off_guide(
    kind: guide_dialog::GuideKind,
    physical_key: Option<Hotkey>,
    preview_only: bool,
) {
    let Some((existing, panel, cfg, test, dir)) = state(|s| {
        (
            s.guide_dialog,
            s.settings,
            s.saved.clone(),
            s.opts.test,
            s.opts.dir.clone(),
        )
    }) else {
        return;
    };
    if !existing.0.is_null() && IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    let dark = cfg.theme.is_dark(theme::system_dark(test.then_some(&dir)));
    let colors = theme::palette_for(dark, InterfaceStyle::Fluent, test);
    match guide_dialog::show(panel, kind, physical_key, &cfg, colors, test, preview_only) {
        Ok(hwnd) => {
            state(|s| s.guide_dialog = hwnd);
        }
        Err(_) if !preview_only => match kind {
            guide_dialog::GuideKind::Simulated => request(Operation::Dark, true),
            guide_dialog::GuideKind::Physical => execute_physical_request(physical_key),
        },
        Err(_) => {}
    }
}

fn guide_needed(draft: &Config, saved: &Config, kind: guide_dialog::GuideKind) -> bool {
    match kind {
        guide_dialog::GuideKind::Simulated => {
            !draft.simulated_off_guide_seen && !saved.simulated_off_guide_seen
        }
        guide_dialog::GuideKind::Physical => {
            !draft.physical_off_guide_seen && !saved.physical_off_guide_seen
        }
    }
}

fn mark_guide_seen(draft: &mut Config, saved: &Config, kind: guide_dialog::GuideKind) -> bool {
    match kind {
        guide_dialog::GuideKind::Simulated => draft.simulated_off_guide_seen = true,
        guide_dialog::GuideKind::Physical => draft.physical_off_guide_seen = true,
    }
    draft != saved
}

pub(crate) unsafe fn guide_dialog_finished(
    hwnd: HWND,
    kind: guide_dialog::GuideKind,
    confirmed: bool,
    physical_key: Option<Hotkey>,
) {
    state(|s| {
        if s.guide_dialog == hwnd {
            s.guide_dialog = HWND::default();
        }
    });
    if !confirmed {
        return;
    }
    let changed = state(|s| mark_guide_seen(&mut s.draft, &s.saved, kind)).unwrap_or(false);
    if changed {
        save_draft();
    }
    match kind {
        guide_dialog::GuideKind::Simulated => request(Operation::Dark, true),
        guide_dialog::GuideKind::Physical => execute_physical_request(physical_key),
    }
}

fn toggle_should_restore(desired: bool, phase: &str) -> bool {
    desired || phase == "recovery_failed"
}

unsafe fn toggle() {
    if state(|s| !s.display_picker.0.is_null() || !s.guide_dialog.0.is_null()).unwrap_or(false) {
        return;
    }
    let (should_light, need_guide) = state(|s| {
        let should_light = toggle_should_restore(s.desired, s.phase);
        (
            should_light,
            !should_light
                && !s.opts.test
                && guide_needed(&s.draft, &s.saved, guide_dialog::GuideKind::Simulated),
        )
    })
    .unwrap_or((false, false));
    if need_guide {
        show_screen_off_guide(guide_dialog::GuideKind::Simulated, None, false);
        return;
    }
    request(
        if should_light {
            Operation::Light
        } else {
            Operation::Dark
        },
        true,
    );
}
fn physical_request_available(s: &App) -> bool {
    s.ready
        && !s.exiting
        && !s.capture
        && !s.saving
        && s.saved.physical_selected_displays == s.draft.physical_selected_displays
        && s.saved.physical_ddc_off_mode == s.draft.physical_ddc_off_mode
        && matches!(
            s.phase,
            "light" | "recovery_failed" | "brightness_transition" | "idle"
        )
        && s.display_picker.0.is_null()
        && s.guide_dialog.0.is_null()
        && (s.phase == "recovery_failed" || s.overlays.is_empty())
        && s.physical_request.is_none()
}

unsafe fn request_physical(key: Option<Hotkey>) {
    let Some((blocked, disabled, need_guide)) = state(|s| {
        (
            !physical_request_available(s),
            !s.opts.test && (s.opts.isolated || s.opts.restrict_id.is_some()),
            !s.opts.test && guide_needed(&s.draft, &s.saved, guide_dialog::GuideKind::Physical),
        )
    }) else {
        return;
    };
    if blocked {
        feedback("请先完成当前屏幕操作、保存设置或关闭选屏窗口");
        return;
    }
    if disabled {
        feedback("当前隔离会话不可执行真实物理熄屏");
        return;
    }
    if need_guide {
        show_screen_off_guide(guide_dialog::GuideKind::Physical, key, false);
        return;
    }
    execute_physical_request(key);
}

unsafe fn execute_physical_request(key: Option<Hotkey>) {
    let Some(owner) = state(|s| s.owner) else {
        return;
    };
    close_display_ids();
    if SetTimer(owner, TIMER_PHYSICAL, 300, None) == 0 {
        feedback("无法安排物理熄屏，请重试");
        return;
    }
    state(|s| {
        s.physical_request = Some((GetTickCount64(), key));
        s.schedule.manual(GetTickCount64());
        s.idle.require_restore();
    });
    feedback("即将执行物理电源操作…");
}

unsafe fn physical_timer(owner: HWND) {
    let request = state(|s| s.physical_request).flatten();
    let Some((started, key)) = request else {
        let _ = KillTimer(owner, TIMER_PHYSICAL);
        return;
    };
    if let Some(key) = key {
        let down = GetAsyncKeyState(key.key as i32) < 0
            || [
                (2, VK_CONTROL),
                (1, VK_MENU),
                (4, VK_SHIFT),
                (8, VK_LWIN),
                (8, VK_RWIN),
            ]
            .into_iter()
            .any(|(bit, modifier)| {
                key.modifiers & bit != 0 && GetAsyncKeyState(modifier.0 as i32) < 0
            });
        if down && GetTickCount64().saturating_sub(started) < 2_000 {
            return;
        }
        if down {
            cancel_physical(owner);
            feedback("物理熄屏已取消，请松开快捷键后重试");
            return;
        }
    }
    if state(|s| s.saving).unwrap_or(false) {
        return;
    }
    cancel_physical(owner);
    let work = state(|s| {
        if !physical_request_available(s)
            || key.is_some_and(|key| s.saved.physical_hotkey != Some(key))
        {
            return None;
        }
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let previous_phase = if matches!(s.phase, "brightness_transition" | "idle") {
            "light"
        } else {
            s.phase
        };
        s.phase = "physical";
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Physical(None),
                cfg: s.saved.clone(),
                generation,
                brightness: None,
                profile_executable: None,
                property: None,
            },
            previous_phase,
        ))
    })
    .flatten();
    let Some((tx, command, previous_phase)) = work else {
        feedback("当前有其他显示操作，物理熄屏已取消");
        return;
    };
    if tx.send(command).is_err() {
        state(|s| s.phase = previous_phase);
        feedback("物理电源线程已停止，请重启程序");
    }
}

unsafe fn request_windows_sleep(owner: HWND) {
    if state(|s| s.opts.test).unwrap_or(true) {
        feedback("已记录物理熄屏请求（测试）");
        return;
    }
    // SC_MONITORPOWER is handled by the window's default system procedure.
    // Windows owns the display power state and wakes it on user input.
    let _ = DefWindowProcW(
        owner,
        WM_SYSCOMMAND,
        WPARAM(SC_MONITORPOWER as usize),
        LPARAM(2),
    );
    feedback("已请求 Windows 休眠显示器；移动鼠标或按键唤醒");
}

unsafe fn cancel_physical(owner: HWND) {
    if state(|s| s.physical_request.take().is_some()).unwrap_or(false) {
        let _ = KillTimer(owner, TIMER_PHYSICAL);
    }
}

unsafe fn request(op: Operation, manual: bool) {
    if matches!(op, Operation::Dark | Operation::Measure) {
        let valid = state(|s| {
            overlay_rectangles(
                &s.displays,
                s.saved.selected_displays.as_deref(),
                s.opts.restrict_id.as_deref(),
            )
        })
        .unwrap_or_else(|| Err("屏幕状态不可用".into()));
        if let Err(error) = valid {
            feedback(error);
            return;
        }
        close_display_ids();
    }
    let now = GetTickCount64();
    let work = state(|s| {
        if !s.ready
            || s.exiting
            || s.physical_request.is_some()
            || matches!(s.phase, "physical" | "property")
            || (matches!(op, Operation::Measure)
                && (s.phase != "light" || s.idle.blocks_brightness()))
        {
            return None;
        }
        if manual {
            s.schedule.manual(now);
            s.idle.require_restore();
        }
        let previous_phase = s.phase;
        let previous_desired = s.desired;
        let previous_dark_selection = s.dark_selection.clone();
        if s.phase == "profile" {
            s.profile_reconcile = true;
        }
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        s.hardware_done = false;
        s.desired = matches!(op, Operation::Dark);
        if matches!(op, Operation::Dark) {
            s.dark_selection = s.saved.selected_displays.clone();
            s.dark_hdr_off = s.saved.hdr_off;
        }
        if matches!(op, Operation::Dark | Operation::Measure) && s.saved.hdr_off
            || matches!(op, Operation::Light) && (s.saved.hdr_off || s.dark_hdr_off)
        {
            s.hdr_toggle_until_tick = s
                .hdr_toggle_until_tick
                .max(now.saturating_add(HDR_TOGGLE_SETTLE_MS));
        }
        s.phase = match op {
            Operation::Dark => "darkening",
            Operation::Light => "restoring",
            Operation::Measure => "measuring",
            Operation::Brightness { .. } => "brightness",
            Operation::BrightnessSnapshot(_) | Operation::LocalInventory(_) => {
                unreachable!("snapshots have their own request")
            }
            Operation::Physical(_) => unreachable!("physical power has its own request"),
            Operation::Profile => unreachable!("profile has its own request"),
            Operation::Idle(_) => unreachable!("idle brightness has its own request"),
            Operation::Property => unreachable!("display properties have their own request"),
            Operation::ToggleHdr { .. } => unreachable!("HDR toggle has its own request"),
            Operation::VcpPrefetch { .. } => unreachable!("VCP prefetch has its own request"),
            Operation::Quit => "exiting",
        };
        let mut runtime_cfg = s.saved.clone();
        if matches!(op, Operation::Dark) {
            let covered = overlay_rectangles(
                &s.displays,
                s.dark_selection.as_deref(),
                s.opts.restrict_id.as_deref(),
            )
            .unwrap_or_default();
            if has_uncovered_display(&s.displays, &covered) {
                runtime_cfg.cursor_mode = CursorMode::Keep;
            }
        }
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: op.clone(),
                cfg: runtime_cfg,
                generation,
                brightness: None,
                profile_executable: None,
                property: None,
            },
            previous_phase,
            previous_desired,
            previous_dark_selection,
        ))
    })
    .flatten();
    let Some((tx, command, previous_phase, previous_desired, previous_dark_selection)) = work
    else {
        return;
    };
    if let Some(owner) = state(|s| s.owner) {
        cancel_physical(owner);
    }
    feedback(match op {
        Operation::Dark => "正在模拟熄屏…",
        Operation::Light => "正在恢复屏幕…",
        Operation::Measure => "正在检测：压暗后自动恢复，请稍候…",
        Operation::Brightness { .. } => "正在更新显示器亮度…",
        Operation::BrightnessSnapshot(_) | Operation::LocalInventory(_) => {
            unreachable!("snapshots have their own request")
        }
        Operation::Physical(_) => unreachable!("physical power has its own request"),
        Operation::Profile => unreachable!("profile has its own request"),
        Operation::Idle(_) => unreachable!("idle brightness has its own request"),
        Operation::Property => unreachable!("display properties have their own request"),
        Operation::ToggleHdr { .. } => unreachable!("HDR toggle has its own request"),
        Operation::VcpPrefetch { .. } => unreachable!("VCP prefetch has its own request"),
        Operation::Quit => "正在恢复并退出…",
    });
    if tx.send(command).is_err() {
        let _ = overlay(false, false);
        state(|s| {
            s.phase = previous_phase;
            s.desired = previous_desired;
            s.dark_selection = previous_dark_selection;
        });
        feedback("调光线程已停止，请重启程序");
    }
    refresh(false);
}

fn settings_brightness_command(
    targets: &[String],
    linked: bool,
    device_id: String,
    percent: u32,
) -> Option<BrightnessCommand> {
    if !targets.contains(&device_id) {
        return None;
    }
    let (device_ids, action) = if linked {
        (
            targets.to_vec(),
            BrightnessAction::LinkedPercent {
                reference: device_id,
                target: percent,
            },
        )
    } else {
        (vec![device_id], BrightnessAction::SetPercent(percent))
    };
    Some(BrightnessCommand {
        device_ids,
        property: "brightness".into(),
        action,
    })
}

unsafe fn request_brightness(source: HWND, committed_slider_percent: Option<u32>) {
    let panel = state(|s| s.settings).unwrap_or_default();
    let Some((device_id, percent)) =
        p::display_brightness_intent(panel, source, committed_slider_percent)
    else {
        return;
    };
    if let Some(command) = state(|s| {
        settings_brightness_command(
            &s.brightness_targets,
            s.draft.brightness_linked,
            device_id,
            percent,
        )
    })
    .flatten()
    {
        state(|s| queue_slider_brightness(s, command));
        flush_pending_brightness();
    }
}

unsafe fn show_presets() {
    let Some((dir, panel)) = state(|s| (s.opts.dir.clone(), s.settings)) else {
        return;
    };
    let presets = match sog::preset::load(&dir) {
        Ok(presets) => presets,
        Err(error) => {
            feedback(error);
            return;
        }
    };
    let available: Vec<_> = presets
        .into_iter()
        .filter(BrightnessPreset::is_available)
        .collect();
    let mut anchor = RECT::default();
    if GetWindowRect(p::control(panel, p::PRESETS), &mut anchor).is_err() {
        return;
    }
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    for (index, preset) in available.iter().enumerate() {
        let label = preset.name.replace('&', "&&");
        let _ = AppendMenuW(menu, MF_STRING, index + 1, PCWSTR(wide(&label).as_ptr()));
    }
    let manage = available.len() + 1;
    if !available.is_empty() {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    }
    let _ = AppendMenuW(menu, MF_STRING, manage, w!("管理亮度预设…"));
    let selected = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTALIGN,
        anchor.right,
        anchor.bottom,
        0,
        panel,
        None,
    )
    .0 as usize;
    let _ = DestroyMenu(menu);
    if selected == manage {
        let _ = RedrawWindow(
            panel,
            None,
            None,
            RDW_INVALIDATE | RDW_NOCHILDREN | RDW_UPDATENOW,
        );
        show_preset_editor();
        return;
    }
    if let Some(preset) = selected
        .checked_sub(1)
        .and_then(|index| available.get(index))
    {
        request_manual_preset(preset);
    }
}

pub(crate) fn display_brightness_id(display: &sog::native::DisplayInfo) -> Option<String> {
    if display.internal {
        Some(format!("wmi:{}", display_wmi_instance(&display.id)?))
    } else {
        valid_display_id(&display.id).then(|| format!("ddc:{}", display.id.to_ascii_lowercase()))
    }
}

fn editor_devices(s: &App) -> Vec<(String, String, Option<u32>)> {
    let locale = i18n::resolve(s.saved.language);
    s.displays
        .iter()
        .filter_map(|display| {
            let id = display_brightness_id(display)?;
            let custom = s
                .saved
                .display_preference_for(&display.id)
                .or_else(|| s.saved.display_preference_for(&id))
                .map(|preference| preference.name.as_str())
                .filter(|name| !name.trim().is_empty());
            let label = editor_ui::display_friendly_name(
                &display.name,
                &display.source,
                display.internal,
                custom,
                locale,
            );
            let percent = s
                .tray_contents
                .as_ref()
                .and_then(|contents| {
                    contents
                        .displays
                        .iter()
                        .find(|entry| entry.id.eq_ignore_ascii_case(&id))
                        .map(|entry| entry.percent)
                })
                .or_else(|| {
                    s.brightness_state
                        .confirmed_percent
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(&id))
                        .map(|(_, value)| *value)
                });
            Some((id, label, percent))
        })
        .collect()
}

unsafe fn show_preset_editor() {
    cancel_capture();
    let Some((panel, existing, dir, devices, cfg, test)) = state(|s| {
        (!s.exiting).then(|| {
            (
                s.settings,
                s.preset_editor,
                s.opts.dir.clone(),
                editor_devices(s),
                s.saved.clone(),
                s.opts.test,
            )
        })
    })
    .flatten() else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if !IsWindow(panel).as_bool() || !IsWindowEnabled(panel).as_bool() {
        return;
    }
    let colors = theme::palette_for(
        p::effective_dark(panel).unwrap_or(false),
        cfg.interface_style,
        test,
    );
    match preset_editor::show(panel, dir, devices, colors, test) {
        Ok(hwnd) => {
            state(|s| s.preset_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

pub(crate) fn brightness_presets_saved(hwnd: HWND, presets: Vec<BrightnessPreset>) {
    let changed = state(|s| {
        if s.preset_editor == hwnd {
            let mut changed_ids = BTreeSet::new();
            for previous in &s.brightness_presets {
                match presets
                    .iter()
                    .find(|candidate| candidate.id.eq_ignore_ascii_case(&previous.id))
                {
                    Some(current) if current == previous => {}
                    _ => {
                        changed_ids.insert(previous.id.clone());
                    }
                }
            }
            for current in &presets {
                if !s
                    .brightness_presets
                    .iter()
                    .any(|previous| previous.id.eq_ignore_ascii_case(&current.id))
                {
                    changed_ids.insert(current.id.clone());
                }
            }
            s.brightness_presets = presets;
            refresh_runtime_rules(s);
            if !changed_ids.is_empty() {
                let ids: Vec<String> = changed_ids.into_iter().collect();
                s.schedule.presets_changed(&s.runtime_rules.displays, &ids);
            }
            return Some((s.tray_popup, s.brightness_presets.clone()));
        }
        None
    })
    .flatten();
    if let Some((popup, presets)) = changed {
        unsafe {
            tray_popup::set_presets(popup, &presets);
            sync_display_action_hotkeys();
        }
        feedback(i18n::t("已更新亮度预设", "Brightness presets updated"));
    }
}

pub(crate) fn preset_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.preset_editor == hwnd {
            s.preset_editor = HWND::default();
        }
    });
}

unsafe fn show_app_profiles() {
    cancel_capture();
    let Some((dir, panel, existing, devices, style, desired, test)) = state(|s| {
        (!s.exiting).then(|| {
            (
                s.opts.dir.clone(),
                s.settings,
                s.profile_editor,
                editor_devices(s),
                s.saved.interface_style,
                s.desired,
                s.opts.test,
            )
        })
    })
    .flatten() else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if !IsWindow(panel).as_bool() || !IsWindowEnabled(panel).as_bool() {
        return;
    }
    let colors = theme::palette_for(p::effective_dark(panel).unwrap_or(desired), style, test);
    match profile_editor::show(panel, dir, devices, colors, !test) {
        Ok(hwnd) => {
            state(|s| s.profile_editor = hwnd);
        }
        Err(error) => {
            feedback(error);
        }
    }
}

pub(crate) fn profile_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.profile_editor == hwnd {
            s.profile_editor = HWND::default();
        }
    });
}

pub(crate) fn app_profiles_saved(hwnd: HWND, profiles: Vec<profile::AppProfile>) {
    let saved = state(|s| {
        if s.profile_editor == hwnd {
            s.app_profiles = profiles;
            s.profile_reconcile = true;
            return true;
        }
        false
    })
    .unwrap_or(false);
    if saved {
        feedback(i18n::t(
            "已更新应用亮度规则",
            "App brightness profiles updated",
        ));
    }
}

unsafe fn show_brightness_sequences() {
    let Some((owner, sequences)) =
        state(|s| (s.settings, s.saved.brightness_hotkeys.sequences.clone()))
    else {
        return;
    };
    if sequences.is_empty() {
        feedback("暂无已导入的组合调光热键");
        return;
    }
    let lines = sequences
        .iter()
        .enumerate()
        .map(|(index, sequence)| {
            let actions = sequence
                .actions
                .iter()
                .map(|action| match action {
                    BrightnessAction::SetPercent(value) => format!("设为 {value}%"),
                    BrightnessAction::OffsetPercent(value) => format!("偏移 {value:+}%"),
                    BrightnessAction::CyclePercent(levels) => format!(
                        "循环 {}",
                        levels
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join("/")
                    ),
                    _ => "不支持动作".into(),
                })
                .collect::<Vec<_>>()
                .join(" → ");
            format!("{}. {}：{}", index + 1, sequence.key.label(), actions)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = format!("已导入的组合调光热键\n\n{lines}");
    let _ = MessageBoxW(
        owner,
        PCWSTR(wide(&text).as_ptr()),
        w!("组合调光热键"),
        MB_OK,
    );
}

unsafe fn show_display_settings() {
    let Some((panel, existing, displays, cfg, test, busy)) = state(|s| {
        (
            s.settings,
            s.display_editor,
            s.displays.clone(),
            s.saved.clone(),
            s.opts.test,
            s.exiting || s.saving,
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if busy || !IsWindow(panel).as_bool() {
        return;
    }
    cancel_capture();
    let colors = theme::palette_for(
        p::effective_dark(panel).unwrap_or(false),
        cfg.interface_style,
        test,
    );
    match display_editor::show(panel, &displays, &cfg, colors, test) {
        Ok(hwnd) => {
            state(|s| s.display_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

fn close_display_ids() {
    if let Some(windows) = state(|s| std::mem::take(&mut s.display_ids)) {
        display_identify::close(windows);
    }
}

pub(crate) unsafe fn show_display_ids() {
    let Some((owner, panel, displays, restriction, style, test)) = state(|s| {
        (!s.exiting && s.phase == "light" && s.physical_request.is_none()).then(|| {
            (
                s.owner,
                s.settings,
                s.displays.clone(),
                s.opts.restrict_id.clone(),
                s.saved.interface_style,
                s.opts.test,
            )
        })
    })
    .flatten() else {
        return;
    };
    close_display_ids();
    let colors = theme::palette_for(p::effective_dark(panel).unwrap_or(false), style, test);
    match display_identify::plan(&displays, restriction.as_deref())
        .and_then(|markers| display_identify::show(owner, &markers, colors))
    {
        Ok(windows) => {
            state(|s| s.display_ids = windows);
        }
        Err(error) => feedback(error),
    }
}

unsafe fn show_twinkle_import() {
    let Some((panel, existing, displays, revision, style, test, blocked)) = state(|s| {
        let displays = s.displays.iter().filter(|display| {
            s.opts
                .restrict_id
                .as_deref()
                .is_none_or(|id| display_is_selected(id, Some(std::slice::from_ref(&display.id))))
        });
        (
            s.settings,
            s.import_editor,
            displays.cloned().collect::<Vec<_>>(),
            s.display_revision,
            s.saved.interface_style,
            s.opts.test,
            s.exiting || s.saving,
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if blocked || !IsWindow(panel).as_bool() || !IsWindowEnabled(panel).as_bool() {
        return;
    }
    cancel_capture();
    let popup = state(|s| std::mem::take(&mut s.tray_popup)).unwrap_or_default();
    tray_popup::close(popup);
    let colors = theme::palette_for(p::effective_dark(panel).unwrap_or(false), style, test);
    match import_editor::show(panel, &displays, revision, colors, test) {
        Ok(hwnd) => {
            state(|s| s.import_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

pub(crate) fn twinkle_import_closed(hwnd: HWND) {
    state(|s| {
        if s.import_editor == hwnd {
            s.import_editor = HWND::default();
        }
    });
    close_display_ids();
}

unsafe fn show_diagnostics() {
    let Some((panel, existing, dir, cfg, style, test, blocked)) = state(|s| {
        (
            s.settings,
            s.diagnostics_editor,
            s.opts.dir.clone(),
            s.draft.clone(),
            s.saved.interface_style,
            s.opts.test,
            s.exiting,
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if blocked {
        return;
    }
    if !IsWindow(panel).as_bool() {
        show_settings();
    }
    let Some(panel) = state(|s| s.settings) else {
        return;
    };
    if !IsWindow(panel).as_bool() || !IsWindowEnabled(panel).as_bool() {
        return;
    }
    cancel_capture();
    let popup = state(|s| std::mem::take(&mut s.tray_popup)).unwrap_or_default();
    tray_popup::close(popup);
    let colors = theme::palette_for(p::effective_dark(panel).unwrap_or(false), style, test);
    match diagnostics_editor::show(panel, dir, cfg, colors, test) {
        Ok(hwnd) => {
            state(|s| s.diagnostics_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

pub(crate) fn diagnostics_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.diagnostics_editor == hwnd {
            s.diagnostics_editor = HWND::default();
        }
    });
}

unsafe fn start_silent_update(
    manual: bool,
    latest: String,
    asset_name: String,
    asset_url: String,
    checksum_url: String,
) {
    let Some((owner, settings, offline, reports_tx, already)) = state(|s| {
        if s.exiting || s.ending_session {
            return None;
        }
        let already = s.update_installing;
        if !already {
            s.update_installing = true;
        }
        Some((
            s.owner,
            s.settings,
            s.opts.test || s.opts.isolated,
            s.reports_tx.clone(),
            already,
        ))
    })
    .flatten() else {
        return;
    };
    if already {
        return;
    }
    let Ok(target_exe) = std::env::current_exe() else {
        state(|s| s.update_installing = false);
        return;
    };
    let locale = i18n::current();
    if IsWindow(settings).as_bool() {
        p::set_update_checking(settings, true);
    }
    feedback(match locale {
        Locale::Zh => format!("发现官方新版 {latest}，正在后台下载并校验 SHA-256…"),
        Locale::En => format!("Downloading and verifying official release {latest}…"),
    });
    let owner_addr = owner.0 as usize;
    let spawn = thread::Builder::new()
        .name("silent-update".into())
        .spawn(move || {
            let result = updater::download_and_stage_update(
                &latest,
                &asset_name,
                &asset_url,
                &checksum_url,
                &target_exe,
                offline,
            );
            let _ = reports_tx.send(Report::UpdateStaged { manual, result });
            let _ = PostMessageW(HWND(owner_addr as *mut _), WM_REPORT, WPARAM(0), LPARAM(0));
        });
    if let Err(error) = spawn {
        state(|s| s.update_installing = false);
        if IsWindow(settings).as_bool() {
            p::set_update_checking(settings, false);
        }
        feedback(format!(
            "{}{error}",
            tr(
                locale,
                "无法启动静默更新下载：",
                "Failed to start silent update download: "
            )
        ));
    }
}

unsafe fn try_apply_pending_update() {
    let ready_to_apply = state(|s| {
        if s.pending_staged_update.is_none()
            || s.exiting
            || s.ending_session
            || s.saving
            || s.phase != "light"
            || s.draft != s.saved
            || s.pending_edit != 0
            || s.physical_request.is_some()
            || s.opts.test
            || s.opts.isolated
        {
            return None;
        }
        let dir = &s.opts.dir;
        let has_recovery = sog::diagnostics::inspect_pending_journals(dir)
            .iter()
            .any(|journal| journal.present);
        if has_recovery {
            return None;
        }
        let silent = !IsWindowVisible(s.settings).as_bool();
        let staged = s.pending_staged_update.take()?;
        Some((staged, silent, s.opts.isolated.then(|| dir.clone())))
    })
    .flatten();
    let Some((staged, silent, custom_dir)) = ready_to_apply else {
        return;
    };
    let locale = i18n::current();
    let current_exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            feedback(format!(
                "{}{error}",
                tr(
                    locale,
                    "无法定位当前程序路径，已保留现版本：",
                    "Failed to locate current executable: "
                )
            ));
            return;
        }
    };
    match updater::apply_staged_update(&staged, &current_exe) {
        Ok(backup) => {
            let mut cmd = std::process::Command::new(&current_exe);
            if silent {
                cmd.arg("--silent");
            }
            if let Some(dir) = custom_dir {
                cmd.arg("--data-dir").arg(dir);
            }
            cmd.arg("--cleanup-old-exe").arg(&backup);
            match cmd.spawn() {
                Ok(_) => {
                    feedback(match locale {
                        Locale::Zh => format!("已静默更新至 {}，正在重启…", staged.version),
                        Locale::En => {
                            format!("Updated silently to {}, restarting…", staged.version)
                        }
                    });
                    begin_exit();
                }
                Err(error) => {
                    let _ = fs::remove_file(&current_exe);
                    let _ = fs::rename(&backup, &current_exe);
                    feedback(format!(
                        "{}{error}",
                        tr(
                            locale,
                            "新版本启动失败，已回滚原程序：",
                            "Failed to launch updated binary; rolled back: "
                        )
                    ));
                }
            }
        }
        Err(error) => {
            feedback(format!(
                "{}{error}",
                tr(
                    locale,
                    "静默更新替换失败，已保留当前版本：",
                    "Silent update swap failed: "
                )
            ));
        }
    }
}

unsafe fn start_update_check(manual: bool) {
    let Some((owner, settings, channel, offline, reports_tx, already)) = state(|s| {
        if s.exiting {
            return None;
        }
        let already = s.update_checking;
        if !already {
            s.update_checking = true;
        }
        Some((
            s.owner,
            s.settings,
            s.draft.update_channel,
            s.opts.test || s.opts.isolated,
            s.reports_tx.clone(),
            already,
        ))
    })
    .flatten() else {
        return;
    };
    if already {
        if manual {
            feedback(t("正在检查更新，请稍候…", "Already checking for updates…"));
        }
        return;
    }
    let locale = i18n::current();
    if IsWindow(settings).as_bool() {
        p::set_update_checking(settings, true);
    }
    if manual {
        feedback(tr(locale, "正在检查更新…", "Checking for updates…"));
    }
    let owner_addr = owner.0 as usize;
    let spawn = thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            let result = updater::check_for_updates(channel, offline, locale);
            let _ = reports_tx.send(Report::UpdateChecked { manual, result });
            let _ = PostMessageW(HWND(owner_addr as *mut _), WM_REPORT, WPARAM(0), LPARAM(0));
        });
    if let Err(error) = spawn {
        state(|s| s.update_checking = false);
        if IsWindow(settings).as_bool() {
            p::set_update_checking(settings, false);
        }
        if manual {
            feedback(format!(
                "{}{error}",
                tr(
                    locale,
                    "无法启动更新检查：",
                    "Failed to start update check: "
                )
            ));
        }
    }
}

fn run_diagnostics_simulation(opts: &Options) -> Result<(), String> {
    let (cfg, _) = load(opts);
    let report = diagnostics::simulated_sample(&cfg, &opts.dir);
    let path = opts.dir.join("diagnostics-simulation.json");
    storage::atomic_json(&path, &report)?;
    Ok(())
}

pub(crate) fn load_twinkle_import(editor: HWND, path: PathBuf) -> Result<(), String> {
    let saver = state(|s| (s.import_editor == editor && !s.exiting).then(|| s.saves.clone()))
        .flatten()
        .ok_or("导入窗口不可用")?;
    saver
        .send(SaveRequest::LoadImport {
            editor: editor.0 as usize,
            path,
        })
        .map_err(|_| "保存线程已停止，请重启程序".into())
}

pub(crate) unsafe fn submit_twinkle_import(
    editor: HWND,
    revision: u64,
    preview: twinkle_import::ImportPreview,
) -> Result<(), String> {
    state(|s| -> Result<(), String> {
        if s.import_editor != editor || s.display_revision != revision {
            return Err("显示器连接已变化，请重新打开导入".into());
        }
        if !s.ready
            || s.exiting
            || s.saving
            || s.draft != s.saved
            || s.pending_edit != 0
            || s.phase != "light"
            || s.physical_request.is_some()
            || s.idle.blocks_brightness()
        {
            return Err("请先完成设置保存或恢复屏幕，再确认导入".into());
        }
        s.pending_import = Some((revision, preview));
        Ok(())
    })
    .ok_or("程序尚未初始化")??;
    begin_exit();
    Ok(())
}

unsafe fn abort_twinkle_import(error: String, phase: &'static str) {
    let editor = state(|s| {
        s.pending_import = None;
        s.saving = false;
        s.exiting = false;
        s.hardware_done = false;
        s.phase = phase;
        s.import_editor
    })
    .unwrap_or_default();
    import_editor::failed(editor, error.clone());
    feedback(error);
    refresh(false);
}

unsafe fn show_vcp_editor() {
    show_vcp_editor_for(None);
}

unsafe fn show_vcp_editor_for(initial_device_id: Option<&str>) {
    let Some((panel, existing, displays, cfg, test, busy)) = state(|s| {
        (
            s.settings,
            s.vcp_editor,
            s.displays.clone(),
            s.saved.clone(),
            s.opts.test,
            s.exiting || s.saving || s.phase != "light",
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if let Some(target) = initial_device_id {
            if !vcp_editor::select_display(existing, target) {
                feedback("当前高级显示属性窗口正忙或尚未包含该显示器，请先关闭后再打开");
                return;
            }
        }
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if busy || !IsWindow(panel).as_bool() {
        return;
    }
    cancel_capture();
    let colors = theme::palette_for(
        p::effective_dark(panel).unwrap_or(false),
        cfg.interface_style,
        test,
    );
    match vcp_editor::show_for_display(panel, &displays, &cfg, colors, test, initial_device_id) {
        Ok(hwnd) => {
            state(|s| s.vcp_editor = hwnd);
            vcp_editor::load_or_refresh(hwnd);
        }
        Err(error) => feedback(error),
    }
}

unsafe fn show_sdr_editor() {
    show_sdr_editor_for(None);
}

unsafe fn show_sdr_editor_for(initial_device_id: Option<&str>) {
    let Some((panel, existing, displays, cfg, test, busy)) = state(|s| {
        (
            s.settings,
            s.sdr_editor,
            s.displays.clone(),
            s.saved.clone(),
            s.opts.test,
            s.exiting || s.saving || s.phase != "light",
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if let Some(target) = initial_device_id {
            if !sdr_editor::select_display(existing, target) {
                feedback("当前 SDR 白级窗口正忙或尚未包含该显示器，请先关闭后再打开");
                return;
            }
        }
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if busy || !IsWindow(panel).as_bool() {
        return;
    }
    cancel_capture();
    let colors = theme::palette_for(
        p::effective_dark(panel).unwrap_or(false),
        cfg.interface_style,
        test,
    );
    match sdr_editor::show_for_display(panel, &displays, &cfg, colors, test, initial_device_id) {
        Ok(hwnd) => {
            state(|s| s.sdr_editor = hwnd);
            sdr_editor::refresh(hwnd);
        }
        Err(error) => feedback(error),
    }
}

unsafe fn show_vcp_hotkeys() {
    let Some((panel, existing, displays, cfg, presets, test, busy)) = state(|s| {
        (
            s.settings,
            s.vcp_hotkey_editor,
            s.displays.clone(),
            s.saved.clone(),
            s.brightness_presets.clone(),
            s.opts.test,
            s.exiting || s.saving || s.phase != "light",
        )
    }) else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if busy || !IsWindow(panel).as_bool() {
        return;
    }
    cancel_capture();
    let colors = theme::palette_for(
        p::effective_dark(panel).unwrap_or(false),
        cfg.interface_style,
        test,
    );
    match vcp_hotkey_editor::show(panel, &displays, &cfg, &presets, colors, test) {
        Ok(hwnd) => {
            state(|s| s.vcp_hotkey_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

pub(crate) unsafe fn submit_vcp_hotkeys(
    hwnd: HWND,
    hotkeys: Vec<VcpHotkey>,
    preset_hotkeys: Vec<PresetHotkey>,
) -> Result<(), String> {
    let (owner, mut cfg, presets, old) = state(|s| {
        if s.vcp_hotkey_editor != hwnd
            || s.saving
            || s.exiting
            || s.capture
            || s.reserved.is_some()
            || s.phase != "light"
            || s.physical_request.is_some()
        {
            return Err::<_, String>("当前设置正在保存，请稍后重试".into());
        }
        Ok((
            s.owner,
            s.draft.clone(),
            s.brightness_presets.clone(),
            s.display_action_hotkey_registrations.clone(),
        ))
    })
    .ok_or("程序尚未初始化")??;
    cfg.vcp_hotkeys = hotkeys;
    cfg.preset_hotkeys = preset_hotkeys;
    cfg.validate()?;
    let keys = display_action_hotkey_keys(&cfg, &presets);
    let mut new_regs = Vec::with_capacity(keys.len());
    let mut reserved = Vec::new();
    let mut free_ids =
        DISPLAY_ACTION_HOTKEY_IDS.filter(|id| !old.iter().any(|(_, active)| active == id));
    for key in keys {
        if let Some(registration) = old.iter().find(|(active, _)| *active == key) {
            new_regs.push(*registration);
            continue;
        }
        let result = free_ids
            .next()
            .ok_or_else(|| "显示快捷键注册空间已用完".into())
            .and_then(|id| register_hotkey(owner, id, key).map(|()| id));
        match result {
            Ok(id) => {
                reserved.push(id);
                new_regs.push((key, id));
            }
            Err(error) => {
                for id in reserved {
                    let _ = UnregisterHotKey(owner, id);
                }
                return Err(error);
            }
        }
    }
    let tx = state(|s| {
        s.display_action_hotkey_save = Some(DisplayActionHotkeySave {
            editor: hwnd,
            registrations: new_regs,
            reserved,
        });
        s.draft = cfg.clone();
        s.saving = true;
        s.saves.clone()
    })
    .ok_or("程序尚未初始化")?;
    if tx.send(SaveRequest::Settings(Box::new(cfg))).is_err() {
        finish_display_action_hotkey_save(Err("保存线程已停止，请重启程序"));
        return Err("保存线程已停止，请重启程序".into());
    }
    feedback("正在保存显示快捷键…");
    Ok(())
}

unsafe fn finish_display_action_hotkey_save(result: Result<(), &str>) -> bool {
    let pending = state(|s| {
        let pending = s.display_action_hotkey_save.take()?;
        let release = if result.is_ok() {
            let old = std::mem::replace(
                &mut s.display_action_hotkey_registrations,
                pending.registrations,
            );
            old.into_iter()
                .filter_map(|(key, id)| {
                    (!s.display_action_hotkey_registrations.contains(&(key, id))).then_some(id)
                })
                .collect()
        } else {
            s.draft.vcp_hotkeys.clone_from(&s.saved.vcp_hotkeys);
            s.draft.preset_hotkeys.clone_from(&s.saved.preset_hotkeys);
            pending.reserved
        };
        s.saving = false;
        Some((s.owner, pending.editor, release))
    })
    .flatten();
    let Some((owner, editor, release)) = pending else {
        return false;
    };
    for id in release {
        let _ = UnregisterHotKey(owner, id);
    }
    // Preset edits may complete while the settings transaction holds replacement keys.
    sync_display_action_hotkeys();
    if IsWindow(editor).as_bool() {
        vcp_hotkey_editor::saved(editor, result);
    }
    true
}

pub(crate) fn submit_display_settings(
    hwnd: HWND,
    edits: std::collections::BTreeMap<String, display_editor::DisplayEdit>,
) -> Result<bool, String> {
    let changed = state(|s| {
        if s.display_editor != hwnd || s.saving || s.exiting {
            return Err("当前设置忙，请稍后重试".into());
        }
        let mut cfg = s.draft.clone();
        for (id, edit) in edits {
            if edit.preference.brightness_access == BrightnessAccess::Vcp10
                && s.saved.brightness_access_for(&id) != BrightnessAccess::Vcp10
                && !s
                    .displays
                    .iter()
                    .any(|display| display.id.eq_ignore_ascii_case(&id) && !display.internal)
            {
                return Err("仅可对当前连接的外接显示器启用 VCP 亮度".into());
            }
            set_display_setting(&mut cfg.brightness_calibration, &id, edit.calibration);
            let preference =
                (edit.preference != DisplayPreference::default()).then_some(edit.preference);
            set_display_setting(&mut cfg.display_preferences, &id, preference);
        }
        cfg.validate()?;
        if cfg.brightness_calibration == s.saved.brightness_calibration
            && cfg.display_preferences == s.saved.display_preferences
        {
            return Ok(false);
        }
        s.draft = cfg;
        Ok::<_, String>(true)
    })
    .ok_or("设置状态不可用")??;
    if changed {
        save_draft();
        if !state(|s| s.saving).unwrap_or(false) {
            state(|s| {
                s.draft
                    .brightness_calibration
                    .clone_from(&s.saved.brightness_calibration);
                s.draft
                    .display_preferences
                    .clone_from(&s.saved.display_preferences);
            });
            return Err("无法启动保存，请重启程序后重试".into());
        }
    }
    Ok(changed)
}

pub(crate) fn display_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.display_editor == hwnd {
            s.display_editor = HWND::default();
        }
    });
}

fn set_display_setting<T>(
    settings: &mut std::collections::BTreeMap<String, T>,
    id: &str,
    value: Option<T>,
) {
    let key = settings
        .keys()
        .find(|key| key.eq_ignore_ascii_case(id))
        .cloned();
    if let Some(value) = value {
        settings.insert(key.unwrap_or_else(|| id.to_owned()), value);
    } else if let Some(key) = key {
        settings.remove(&key);
    }
}

unsafe fn show_automation_rules() {
    cancel_capture();
    let Some((dir, panel, existing, devices, style, test)) = state(|s| {
        (!s.exiting).then(|| {
            (
                s.opts.dir.clone(),
                s.settings,
                s.automation_editor,
                editor_devices(s),
                s.saved.interface_style,
                s.opts.test,
            )
        })
    })
    .flatten() else {
        return;
    };
    if IsWindow(existing).as_bool() {
        if !test {
            let _ = SetForegroundWindow(existing);
        }
        return;
    }
    if !IsWindow(panel).as_bool() || !IsWindowEnabled(panel).as_bool() {
        return;
    }
    let rules = match load_automation_if_present(&dir) {
        Ok(loaded) => loaded.map_or_else(Vec::new, |loaded| loaded.rules),
        Err(error) => {
            feedback(error);
            return;
        }
    };
    let presets = match preset::load(&dir) {
        Ok(presets) => presets,
        Err(error) => {
            feedback(error);
            return;
        }
    };
    let colors = theme::palette_for(p::effective_dark(panel).unwrap_or(false), style, test);
    match automation_editor::show(panel, dir, rules, &presets, devices, colors, !test) {
        Ok(hwnd) => {
            state(|s| s.automation_editor = hwnd);
        }
        Err(error) => feedback(error),
    }
}

pub(crate) fn automation_rules_saved(hwnd: HWND, rules: Vec<AutomationRule>) {
    let saved = state(|s| {
        if s.automation_editor == hwnd {
            s.automation_rules = rules;
            refresh_runtime_rules(s);
            return true;
        }
        false
    })
    .unwrap_or(false);
    if saved {
        feedback(i18n::t("已更新自动化规则", "Automation rules updated"));
    }
}

pub(crate) fn automation_editor_closed(hwnd: HWND) {
    state(|s| {
        if s.automation_editor == hwnd {
            s.automation_editor = HWND::default();
        }
    });
}

fn refresh_runtime_rules(app: &mut App) {
    let next = runtime_rules(&app.automation_rules, &app.brightness_presets);
    app.schedule
        .automation_rules_changed(&app.runtime_rules.displays, &next.displays);
    app.theme_schedule
        .automation_rules_changed(&app.runtime_rules.system_theme, &next.system_theme);
    app.runtime_rules = next;
}

fn find_available_preset<'a>(
    presets: &'a [BrightnessPreset],
    id: &str,
) -> Result<&'a BrightnessPreset, String> {
    presets
        .iter()
        .find(|preset| preset.id.eq_ignore_ascii_case(id))
        .filter(|preset| preset.is_available())
        .ok_or_else(|| format!("预设不可用：{id}"))
}

fn preset_command(presets: &[BrightnessPreset], id: &str) -> Result<BrightnessCommand, String> {
    find_available_preset(presets, id)?
        .command()
        .ok_or_else(|| format!("预设没有保存亮度：{id}"))
}

unsafe fn request_automation_preset(id: &str) {
    match state(|s| preset_command(&s.brightness_presets, id)) {
        Some(Ok(command)) => {
            submit_scheduled_brightness(command, false, false);
        }
        Some(Err(error)) => feedback(error),
        None => {}
    }
}

unsafe fn request_manual_preset(preset: &BrightnessPreset) {
    let can_set_theme = preset.system_theme.is_none()
        || state(|s| !s.exiting && s.system_theme_pending.is_none()).unwrap_or(false);
    // A preset's device list is independent of the simulated-off selection.
    if !can_set_theme
        || preset
            .command()
            .is_some_and(|command| !submit_brightness_sequence(command, true, None))
    {
        let message = "当前正在处理其他操作，请稍后再应用预设";
        let popup = state(|s| s.tray_popup).unwrap_or_default();
        tray_popup::status(popup, message);
        feedback(message);
        return;
    }
    if let Some(target) = preset.system_theme {
        request_system_theme(target, SystemThemeSource::Preset);
    }
    state(|s| s.ambient_controller.notify_manual(GetTickCount64()));
}

unsafe fn show_tray_presets(owner: HWND) {
    let Some(dir) = state(|s| s.opts.dir.clone()) else {
        return;
    };
    let presets = match preset::load(&dir) {
        Ok(presets) => presets,
        Err(error) => {
            feedback(error);
            return;
        }
    };
    let available: Vec<_> = presets
        .into_iter()
        .filter(BrightnessPreset::is_available)
        .collect();
    if available.is_empty() {
        feedback("暂无可用的亮度预设");
        return;
    }
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    for (index, preset) in available.iter().enumerate() {
        let label = preset.name.replace('&', "&&");
        let _ = AppendMenuW(menu, MF_STRING, index + 1, PCWSTR(wide(&label).as_ptr()));
    }
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(owner);
    let selected = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        owner,
        None,
    )
    .0 as usize;
    let _ = DestroyMenu(menu);
    let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
    if let Some(preset) = selected
        .checked_sub(1)
        .and_then(|index| available.get(index))
    {
        request_manual_preset(preset);
    }
}

unsafe fn refresh_system_theme() {
    let Some((
        owner,
        panel,
        popup,
        preference,
        desired,
        tray_registered,
        last_shell_dark,
        test_dir,
    )) = state(|s| {
        (
            s.owner,
            s.settings,
            s.tray_popup,
            s.draft.theme,
            s.desired,
            s.tray_registered,
            s.last_shell_dark,
            s.opts.test.then(|| s.opts.dir.clone()),
        )
    })
    else {
        return;
    };
    let dark = theme::system_dark(test_dir.as_deref());
    p::system_theme_changed(panel, dark);
    tray_popup::set_theme(popup, preference, Some(dark));
    let shell_dark = theme::shell_dark(test_dir.as_deref());
    if tray_registered && !owner.0.is_null() && last_shell_dark != Some(shell_dark) {
        tray(NIM_MODIFY, owner, desired);
    }
}

unsafe fn toggle_system_theme() {
    let test_dir = state(|s| s.opts.test.then(|| s.opts.dir.clone())).flatten();
    let target = if theme::system_dark(test_dir.as_deref()) {
        SystemTheme::Light
    } else {
        SystemTheme::Dark
    };
    request_system_theme(target, SystemThemeSource::Tray);
}

unsafe fn request_system_theme(target: SystemTheme, source: SystemThemeSource) {
    let Some((saver, panel, popup)) = state(|s| {
        if s.exiting || s.system_theme_pending.is_some() {
            return None;
        }
        s.system_theme_pending = Some(source);
        if source != SystemThemeSource::Schedule {
            s.theme_schedule.manual(GetTickCount64());
        }
        Some((s.saves.clone(), s.settings, s.tray_popup))
    })
    .flatten() else {
        return;
    };
    p::set_system_theme_pending(panel, true);
    tray_popup::theme_status(popup, true, "");
    if saver.send(SaveRequest::SystemTheme(target)).is_err() {
        finish_system_theme(target, Err("保存线程已停止，请重启程序".into()));
    }
}

unsafe fn finish_system_theme(target: SystemTheme, result: Result<(), String>) {
    let Some((panel, popup, source)) = state(|s| {
        let source = s.system_theme_pending.take()?;
        if result.is_ok() && matches!(source, SystemThemeSource::Tray | SystemThemeSource::Header) {
            s.draft.theme = Theme::System;
        }
        Some((s.settings, s.tray_popup, source))
    })
    .flatten() else {
        return;
    };
    p::set_system_theme_pending(panel, false);
    refresh_system_theme();
    match result {
        Ok(()) => {
            tray_popup::theme_status(popup, false, "");
            if matches!(source, SystemThemeSource::Tray | SystemThemeSource::Header) {
                refresh(false);
                save_draft();
            }
            if matches!(
                source,
                SystemThemeSource::Header
                    | SystemThemeSource::Settings
                    | SystemThemeSource::Schedule
            ) {
                feedback(format!("Windows 已切换为{}", target.label()));
            } else {
                publish();
            }
        }
        Err(error) => {
            let message = format!("Windows 主题切换失败：{error}");
            tray_popup::theme_status(popup, false, &message);
            feedback(message);
        }
    }
    finish_exit();
}

unsafe fn request_scheduled_system_theme(clock: LocalMinute, now: u64) {
    let decision = state(|s| {
        if !s.ready
            || s.exiting
            || s.saving
            || s.capture
            || s.system_theme_pending.is_some()
            || !s.saved.automation_rules_enabled
            || s.runtime_rules.system_theme.is_empty()
            || !automation_session_ready(s, now)
        {
            return None;
        }
        s.theme_schedule.automation_tick_system_when(
            clock.date,
            clock.minute,
            clock.weekday,
            now,
            &s.runtime_rules.system_theme,
            |_| true,
        )
    })
    .flatten();
    if let Some(AutomationDecision::Apply {
        action: AutomationAction::SetSystemTheme(target),
        ..
    }) = decision
    {
        request_system_theme(target, SystemThemeSource::Schedule);
    }
}

fn brightness_map_command(values: BTreeMap<String, u32>) -> BrightnessCommand {
    BrightnessCommand {
        device_ids: values.keys().cloned().collect(),
        property: "brightness".into(),
        action: BrightnessAction::SetPercentPerDevice(values),
    }
}

fn scheduled_transition(cfg: &Config, interpolated: bool) -> u32 {
    if interpolated {
        0
    } else {
        cfg.automation_transition_ms
    }
}

fn scheduled_monitor_path(id: &str) -> Option<String> {
    brightness_monitor_path(id).or_else(|| {
        let (provider, path) = id.split_once(':')?;
        (provider.eq_ignore_ascii_case("hdr") && valid_display_id(path)).then(|| path.to_owned())
    })
}

fn simulated_brightness_scope(ids: &[String]) -> Vec<String> {
    ids.iter()
        .map(|id| scheduled_monitor_path(id).unwrap_or_else(|| id.clone()))
        .collect()
}

fn scheduled_brightness_scope(device_ids: &[String], test: bool) -> Option<Option<Vec<String>>> {
    if device_ids.iter().any(|id| id == "@all") {
        return Some(None);
    }
    let ids: Vec<_> = if test {
        simulated_brightness_scope(device_ids)
    } else {
        device_ids
            .iter()
            .filter_map(|id| scheduled_monitor_path(id))
            .collect()
    };
    (!ids.is_empty()).then_some(Some(ids))
}

unsafe fn submit_scheduled_brightness(
    command: BrightnessCommand,
    interpolated: bool,
    announce: bool,
) -> bool {
    let transition_ms = state(|s| scheduled_transition(&s.saved, interpolated)).unwrap_or(0);
    // Scheduled targets carry their own display identities, independent of the simulated-off selection.
    let test = state(|s| s.opts.test).unwrap_or(false);
    let Some(scope) = scheduled_brightness_scope(&command.device_ids, test) else {
        return false;
    };
    submit_brightness_inner(command, false, None, Some(scope), transition_ms, announce)
}

unsafe fn request_scheduled_brightness_map(values: BTreeMap<String, u32>) {
    if values.is_empty() {
        return;
    }
    let interpolated = state(|s| s.schedule.has_interpolated_target()).unwrap_or(false);
    let accepted = submit_scheduled_brightness(brightness_map_command(values), interpolated, false);
    if interpolated {
        state(|s| {
            if accepted {
                s.interpolated_brightness_generation = Some(s.generation.load(Ordering::Acquire));
            } else {
                s.schedule
                    .retry_interpolated_target_at(GetTickCount64() + INTERPOLATION_RETRY_MS);
            }
        });
    }
}

unsafe fn request_brightness_command(command: BrightnessCommand, manual: bool) -> bool {
    submit_brightness(command, manual, None)
}

unsafe fn submit_brightness(
    command: BrightnessCommand,
    manual: bool,
    shortcut: Option<BrightnessShortcut>,
) -> bool {
    submit_brightness_inner(command, manual, shortcut, None, 0, shortcut.is_some())
}

unsafe fn submit_brightness_sequence(
    command: BrightnessCommand,
    manual: bool,
    scope: Option<Vec<String>>,
) -> bool {
    submit_brightness_inner(command, manual, None, Some(scope), 0, true)
}

unsafe fn submit_brightness_inner(
    command: BrightnessCommand,
    manual: bool,
    shortcut: Option<BrightnessShortcut>,
    scope_override: Option<Option<Vec<String>>>,
    transition_ms: u32,
    announce: bool,
) -> bool {
    let Some(work) = state(|s| {
        let raw_restore = matches!(&command.action, BrightnessAction::RestoreConfirmed { .. });
        if !s.ready || s.exiting || s.saving {
            return None;
        }
        let interrupt_transition = manual && s.phase == "brightness_transition";
        let waiting_idle = s.idle.blocks_brightness();
        // A hotkey pressed during a screen switch must not become a delayed
        // brightness write after the screen has been restored.
        if (shortcut.is_some() || scope_override.is_some())
            && (s.capture
                || s.desired
                || (s.phase != "light" && !(interrupt_transition || s.phase == "idle"))
                || s.physical_request.is_some())
        {
            return None;
        }
        if manual {
            s.schedule.manual(GetTickCount64());
            if waiting_idle {
                s.idle.require_restore();
            }
        }
        let mut cfg = s.saved.clone();
        if let Some(scope) = scope_override {
            cfg.selected_displays = scope;
        } else if shortcut.is_some() {
            cfg.selected_displays = cfg.brightness_hotkeys.selected_displays.clone();
        }
        if waiting_idle || (s.phase != "light" && !interrupt_transition) {
            s.pending_brightness = Some(PendingBrightness {
                command,
                scope: cfg.selected_displays,
                announce,
                slider: false,
                not_before_ms: 0,
            });
            return Some(None);
        }
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        s.phase = if transition_ms > 500 || raw_restore {
            "brightness_transition"
        } else {
            "brightness"
        };
        s.announce_brightness = announce;
        Some(Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Brightness {
                    cycle_by_trigger: shortcut == Some(BrightnessShortcut::Cycle)
                        && cfg.brightness_hotkeys.cycle_by_trigger,
                    transition_ms,
                },
                cfg,
                generation,
                brightness: Some(command),
                profile_executable: None,
                property: None,
            },
        )))
    })
    .flatten() else {
        return false;
    };
    let Some((tx, command)) = work else {
        feedback("亮度目标已排队，屏幕恢复后应用");
        return true;
    };
    if tx.send(command).is_err() {
        state(|s| s.phase = "light");
        feedback("调光线程已停止，请重启程序");
        return false;
    }
    feedback("正在更新显示器亮度…");
    refresh(false);
    true
}

unsafe fn dispatch_brightness_hotkey(id: i32, event: u32) -> bool {
    let intent = state(|s| {
        let slot = s
            .brightness_hotkey_ids
            .iter()
            .position(|active| *active == Some(id))?;
        let preferences = &s.saved.brightness_hotkeys;
        let key = preferences.keys[slot]?;
        let modifiers = event & 0xffff & !MOD_NOREPEAT.0;
        if s.capture || key.modifiers != modifiers || key.key != event >> 16 {
            return None;
        }
        let shortcut = BrightnessShortcut::ALL[slot];
        Some((shortcut.command(preferences), shortcut))
    })
    .flatten();
    if let Some((command, shortcut)) = intent {
        submit_brightness(command, true, Some(shortcut));
        true
    } else if let Some((command, shortcut)) = state(|s| {
        let sequence = s
            .brightness_sequence_ids
            .iter()
            .position(|active| *active == Some(id))
            .and_then(|index| s.saved.brightness_hotkeys.sequences.get(index))?;
        let key = sequence.key;
        let modifiers = event & 0xffff & !MOD_NOREPEAT.0;
        if s.capture || key.modifiers != modifiers || key.key != event >> 16 {
            return None;
        }
        let command = BrightnessCommand {
            device_ids: vec!["@external".into(), "@internal".into()],
            property: "brightness".into(),
            action: BrightnessAction::Sequence(sequence.actions.clone()),
        };
        Some((command, sequence.selected_displays.clone()))
    })
    .flatten()
    {
        submit_brightness_sequence(command, true, shortcut);
        true
    } else {
        false
    }
}

enum DisplayHotkeyAction {
    Vcp(VcpHotkey),
    Preset(BrightnessPreset),
}

fn display_hotkey_for_event(
    registrations: &[(Hotkey, i32)],
    cfg: &Config,
    presets: &[BrightnessPreset],
    id: i32,
    event: u32,
) -> Option<DisplayHotkeyAction> {
    let key = hotkey_from_event(event);
    if !registrations.contains(&(key, id)) {
        return None;
    }
    if let Some(binding) = cfg.vcp_hotkeys.iter().find(|binding| binding.key == key) {
        return Some(DisplayHotkeyAction::Vcp(binding.clone()));
    }
    cfg.preset_hotkeys
        .iter()
        .find(|binding| binding.key == key)
        .and_then(|binding| binding.available_preset(presets))
        .cloned()
        .map(DisplayHotkeyAction::Preset)
}

fn hotkey_from_event(event: u32) -> Hotkey {
    Hotkey {
        modifiers: event & 0xffff & !MOD_NOREPEAT.0,
        key: event >> 16,
    }
}

unsafe fn dispatch_display_hotkey(id: i32, event: u32) {
    let action = state(|s| {
        (!s.capture)
            .then(|| {
                display_hotkey_for_event(
                    &s.display_action_hotkey_registrations,
                    &s.saved,
                    &s.brightness_presets,
                    id,
                    event,
                )
            })
            .flatten()
    })
    .flatten();
    match action {
        Some(DisplayHotkeyAction::Vcp(binding)) => {
            let result = if binding.property == VcpProperty::SdrWhiteLevel {
                submit_property(
                    PropertyOrigin::Background,
                    next_background_property_ticket(),
                    binding.device_id,
                    PropertyAction::Sdr(match binding.adjustment {
                        VcpAdjustment::SetRaw(raw) => sdr_white::Action::SetNits(raw),
                        VcpAdjustment::OffsetRaw(delta) => sdr_white::Action::OffsetNits(delta),
                    }),
                )
            } else {
                submit_property(
                    PropertyOrigin::Background,
                    next_background_property_ticket(),
                    binding.device_id,
                    PropertyAction::Vcp(vcp_worker::Action::Adjust {
                        property: binding.property,
                        adjustment: binding.adjustment,
                    }),
                )
            };
            match result {
                Ok(()) => feedback(format!("正在调整{}…", binding.property.label())),
                Err(error) => feedback(error),
            }
        }
        Some(DisplayHotkeyAction::Preset(preset)) => request_manual_preset(&preset),
        None => {}
    }
}

unsafe fn forward_brightness(opts: &Options, raw: &str) -> Result<(), String> {
    let device = opts.brightness_device.as_deref();
    if raw != CLI_USE_TIME {
        cli_brightness_command(raw, device)?;
    }
    let payload = format!("{raw}\n{}", device.unwrap_or_default());
    if payload.len() > CLI_BRIGHTNESS_LIMIT {
        return Err("亮度命令过长".into());
    }
    let name = wide(&format!("SOGController{}", opts.key));
    let target = FindWindowW(PCWSTR(name.as_ptr()), PCWSTR::null())
        .map_err(|_| "该数据目录没有运行中的 ShyDisplay 实例")?;
    let data = COPYDATASTRUCT {
        dwData: if opts.test {
            CLI_BRIGHTNESS_TEST
        } else {
            CLI_BRIGHTNESS
        },
        cbData: payload.len() as u32,
        lpData: payload.as_ptr().cast_mut().cast(),
    };
    let mut accepted = 0;
    if SendMessageTimeoutW(
        target,
        WM_COPYDATA,
        WPARAM(0),
        LPARAM((&data as *const COPYDATASTRUCT) as isize),
        SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
        1000,
        Some(&mut accepted),
    )
    .0 == 0
    {
        return Err("未收到亮度命令回执，请先检查当前亮度".into());
    }
    if accepted != 1 {
        return Err("运行中的实例未接受亮度命令，请检查版本、运行模式及屏幕状态".into());
    }
    Ok(())
}

unsafe fn receive_brightness(data: LPARAM) -> bool {
    let Some(data) = (data.0 as *const COPYDATASTRUCT).as_ref() else {
        return false;
    };
    if data.lpData.is_null()
        || !(1..=CLI_BRIGHTNESS_LIMIT).contains(&(data.cbData as usize))
        || !state(|s| {
            let expected = if s.opts.test {
                CLI_BRIGHTNESS_TEST
            } else {
                CLI_BRIGHTNESS
            };
            data.dwData == expected
                && s.ready
                && !s.exiting
                && !s.saving
                && s.phase == "light"
                && s.physical_request.is_none()
        })
        .unwrap_or(false)
    {
        return false;
    }
    // Win32 owns this read-only buffer for the duration of WM_COPYDATA.
    // The parser allocates the command before it is queued to the worker.
    let bytes = std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize);
    let Some((raw, id)) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|payload| payload.split_once('\n'))
    else {
        return false;
    };
    if raw == CLI_USE_TIME {
        return id.is_empty() && request_time_brightness(false).is_ok();
    }
    match cli_brightness_command(raw, (!id.is_empty()).then_some(id)) {
        Ok(command) => request_brightness_command(command, true),
        Err(_) => false,
    }
}

fn time_brightness_command(
    rules: &[AutomationRule],
    presets: &[preset::BrightnessPreset],
    interpolate: bool,
) -> Result<(BrightnessCommand, bool), String> {
    // An explicit request must leave the running schedule's deduplication and power rules alone.
    let nodes: Vec<_> = rules
        .iter()
        .filter(|rule| {
            rule.timing != AutomationTiming::Window
                && match &rule.action {
                    AutomationAction::SetBrightness(_) => true,
                    AutomationAction::ApplyPreset(id) => find_available_preset(presets, id)
                        .is_ok_and(|preset| !preset.values.is_empty()),
                    _ => false,
                }
        })
        .cloned()
        .collect();
    let mut schedule = Schedule::default();
    let decision = schedule.automation_tick_system_with_interpolation_when(
        local_minute(),
        unsafe { GetTickCount64() },
        &nodes,
        interpolate.then_some(presets),
        |_| true,
    );
    let command = match decision {
        Some(AutomationDecision::Apply {
            action: AutomationAction::SetBrightness(values),
            ..
        }) if !values.is_empty() => brightness_map_command(values),
        Some(AutomationDecision::Apply {
            action: AutomationAction::ApplyPreset(id),
            ..
        }) => preset_command(presets, &id)?,
        _ => return Err("当前没有可应用的固定时点或日照调光规则".into()),
    };
    Ok((command, schedule.has_interpolated_target()))
}

unsafe fn request_time_brightness(announce: bool) -> Result<(), String> {
    let input = state(|s| {
        if !automation_session_ready(s, GetTickCount64())
            || s.desired
            || s.active_profile.is_some()
            || s.idle.blocks_brightness()
        {
            return Err::<_, String>("当前屏幕状态或前台规则暂不允许执行时点调光".into());
        }
        Ok((
            s.runtime_rules.displays.clone(),
            s.brightness_presets.clone(),
            s.saved.automation_interpolation_enabled,
        ))
    })
    .ok_or("程序尚未初始化")??;
    let (command, interpolated) = time_brightness_command(&input.0, &input.1, input.2)?;
    if submit_scheduled_brightness(command, interpolated, announce) {
        Ok(())
    } else {
        Err("当前无法提交时点亮度命令".into())
    }
}

fn local_command_ready(s: &App) -> bool {
    s.ready
        && !s.exiting
        && !s.saving
        && !s.capture
        && s.phase == "light"
        && !s.desired
        && !s.idle.blocks_brightness()
        && s.physical_request.is_none()
        && automation_session_ready(s, unsafe { GetTickCount64() })
}

unsafe fn queue_local_command(owner: HWND, sender: WPARAM, data: LPARAM) -> bool {
    let Some(test) = state(|s| s.opts.test && s.opts.isolated) else {
        return false;
    };
    let Some((reply, command)) = local_transport::receive(sender, data, test) else {
        return false;
    };
    let accepted = state(|s| {
        if s.local_command.is_some() || s.exiting {
            return false;
        }
        s.local_command = Some(LocalCommand::Received(reply, command));
        true
    })
    .unwrap_or(false);
    if !accepted {
        return false;
    }
    if PostMessageW(owner, WM_LOCAL_CLI, WPARAM(0), LPARAM(0)).is_err() {
        state(|s| s.local_command = None);
        return false;
    }
    true
}

unsafe fn present_local_command(presentation: LocalPresentation) {
    if presentation.panel {
        show_tray_popup(false);
    } else if presentation.overlay {
        let label = state(|s| {
            s.brightness_state
                .confirmed_percent
                .values()
                .map(|percent| format!("{percent}%"))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();
        if label.is_empty() {
            show_tray_popup(false);
        } else {
            show_brightness_osd(&format!("亮度 {label}"));
        }
    }
}

unsafe fn run_queued_local_command(owner: HWND) {
    let Some(LocalCommand::Received(reply, request)) = state(|s| s.local_command.take()).flatten()
    else {
        return;
    };
    if !reply.connected() {
        return;
    }
    let result = (|| {
        let request = request?;
        if (request.presentation.panel || request.presentation.overlay)
            && state(|s| s.opts.simulate_cli_server).unwrap_or(false)
        {
            return Err("无窗口模拟不支持 --Panel 或 --Overlay".into());
        }
        if request.operation == LocalOperation::Present {
            present_local_command(request.presentation);
            return Ok(Some(serde_json::json!({ "presentation_requested": true })));
        }
        if !state(|s| local_command_ready(s)).unwrap_or(false) {
            return Err("当前屏幕正在切换、恢复或保存，请稍后重试".into());
        }
        if request.operation == LocalOperation::UseTime {
            request_time_brightness(request.presentation.overlay)?;
            if request.presentation.panel {
                show_tray_popup(false);
            }
            return Ok(Some(serde_json::json!({ "queued": true })));
        }
        let (tx, work) = state(|s| {
            s.local_request = s.local_request.wrapping_add(1);
            let request_id = s.local_request;
            s.local_command = Some(LocalCommand::Reading {
                reply,
                request,
                id: request_id,
                display_revision: s.display_revision,
            });
            (
                s.work.clone(),
                Work {
                    requested_at: Instant::now(),
                    op: Operation::LocalInventory(request_id),
                    cfg: s.saved.clone(),
                    generation: s.generation.load(Ordering::Acquire),
                    brightness: None,
                    profile_executable: None,
                    property: None,
                },
            )
        })
        .ok_or("程序尚未初始化")?;
        if tx.send(work).is_err() {
            state(|s| s.local_command = None);
            return Err("调光线程已停止，请重启程序".into());
        }
        Ok(None)
    })();
    match result {
        Ok(Some(result)) => reply.send(owner, Ok(result)),
        Err(error) => reply.send(owner, Err(error)),
        Ok(None) => {}
    }
}

unsafe fn complete_local_inventory(
    request_id: u64,
    generation: u64,
    result: Result<Inventory, String>,
) {
    let pending = state(|s| {
        if !matches!(s.local_command, Some(LocalCommand::Reading { id, .. }) if id == request_id) {
            return None;
        }
        let Some(LocalCommand::Reading {
            reply,
            request,
            display_revision,
            ..
        }) = s.local_command.take()
        else {
            return None;
        };
        let current = local_command_ready(s)
            && generation == s.generation.load(Ordering::Acquire)
            && display_revision == s.display_revision;
        Some((s.owner, reply, request, current.then(|| s.saved.clone())))
    })
    .flatten();
    let Some((owner, reply, request, cfg)) = pending else {
        return;
    };
    if !reply.connected() {
        return;
    }
    let result = (|| {
        let cfg = cfg.ok_or("屏幕状态已变化，请重新运行命令")?;
        let mut inventory = result?;
        apply_display_preferences(&mut inventory, &cfg);
        match request.resolve(&inventory.devices)? {
            LocalIntent::List(displays) => Ok(serde_json::json!({
                "displays": displays,
                "warnings": inventory.warnings,
            })),
            LocalIntent::Brightness(command) => {
                if !submit_brightness_inner(
                    command,
                    true,
                    None,
                    None,
                    0,
                    request.presentation.overlay,
                ) {
                    return Err("当前无法提交调光命令".into());
                }
                if request.presentation.panel {
                    show_tray_popup(false);
                }
                Ok(serde_json::json!({ "queued": true }))
            }
            LocalIntent::Vcp(command) => {
                submit_property(
                    PropertyOrigin::Background,
                    next_background_property_ticket(),
                    command.device_id,
                    PropertyAction::Vcp(vcp_worker::Action::Adjust {
                        property: command.property,
                        adjustment: command.adjustment,
                    }),
                )?;
                present_local_command(request.presentation);
                Ok(serde_json::json!({ "queued": true }))
            }
            LocalIntent::UseTime | LocalIntent::Present => Err("命令无需读取显示器".into()),
        }
    })();
    reply.send(owner, result);
}

unsafe fn process_image_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buffer = [0u16; 32768];
    let mut length = buffer.len() as u32;
    let result = QueryFullProcessImageNameW(
        process,
        PROCESS_NAME_WIN32,
        PWSTR(buffer.as_mut_ptr()),
        &mut length,
    );
    let _ = CloseHandle(process);
    result.ok()?;
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

unsafe fn foreground_executable() -> Option<String> {
    let window = GetForegroundWindow();
    if window.0.is_null() {
        return None;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(window, Some(&mut pid));
    if pid == 0 {
        return None;
    }
    let path = process_image_path(pid)?;
    let is_uwp_host = path
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"));
    if is_uwp_host {
        struct Search {
            host_pid: u32,
            child_pid: u32,
        }
        unsafe extern "system" fn find_uwp_child(child: HWND, lparam: LPARAM) -> BOOL {
            let search = &mut *(lparam.0 as *mut Search);
            let mut child_pid = 0;
            GetWindowThreadProcessId(child, Some(&mut child_pid));
            if child_pid != 0 && child_pid != search.host_pid {
                search.child_pid = child_pid;
                return BOOL(0);
            }
            BOOL(1)
        }
        let mut search = Search {
            host_pid: pid,
            child_pid: 0,
        };
        let _ = EnumChildWindows(
            window,
            Some(find_uwp_child),
            LPARAM((&mut search as *mut Search) as isize),
        );
        if search.child_pid != 0 {
            if let Some(child_path) = process_image_path(search.child_pid) {
                return Some(child_path);
            }
        }
    }
    Some(path)
}

fn local_minute() -> LocalMinute {
    let now = unsafe { GetLocalTime() };
    LocalMinute {
        date: u32::from(now.wYear) * 10000 + u32::from(now.wMonth) * 100 + u32::from(now.wDay),
        minute: now.wHour * 60 + now.wMinute,
        weekday: ((now.wDayOfWeek + 6) % 7) as u8,
    }
}

fn automation_session_ready(s: &App, now: u64) -> bool {
    !s.system_suspended && s.session_locked != Some(true) && now >= s.automation_resume_at
}

unsafe fn restore_known_brightness(now: u64) {
    let command = state(|s| {
        let source = s.brightness_reapply?;
        if !s.ready
            || s.exiting
            || s.saving
            || s.capture
            || s.phase != "light"
            || s.idle.blocks_brightness()
            || s.active_profile.is_some()
            || s.physical_request.is_some()
            || !automation_session_ready(s, now)
        {
            return None;
        }
        s.brightness_reapply = None;
        if s.schedule.manual_override_active(now) {
            return None;
        }
        source.command(
            &s.saved,
            &s.brightness_state.remembered,
            &s.brightness_state.remembered_sdr,
        )
    })
    .flatten();
    if let Some(command) = command {
        request_brightness_command(command, false);
    }
}

unsafe fn sync_idle_brightness() {
    if state(|s| !s.opts.test && s.session_locked.is_none()).unwrap_or(false) {
        let locked = idle_environment::session_locked();
        state(|s| s.session_locked = locked);
    }
    let now_check = GetTickCount64();
    let Some((settings, should_sample, check_media)) = state(|s| {
        let should_sample = s.saved.idle.enabled
            && !s.opts.test
            && !s.exiting
            && automation_session_ready(s, now_check)
            && s.session_locked == Some(false);
        (s.saved.idle, should_sample, s.saved.idle.pause_media)
    }) else {
        return;
    };
    let last_input_tick = should_sample
        .then(idle_environment::last_input_tick)
        .flatten();
    let now = GetTickCount64();
    let dim_after_ms = should_sample.then_some(u64::from(settings.after_seconds) * 1000);
    let threshold_reached = last_input_tick
        .zip(dim_after_ms)
        .and_then(|(input, limit)| {
            sog::idle_dimming::elapsed_since_input(now, input).map(|elapsed| elapsed >= limit)
        })
        .unwrap_or(false);
    let fullscreen =
        threshold_reached && settings.pause_fullscreen && idle_environment::foreground_fullscreen();
    let media_playing =
        state(|s| s.media_probe.playing(threshold_reached && check_media, now)).unwrap_or(false);

    let work = state(|s| {
        let paused = !automation_session_ready(s, now) || s.session_locked == Some(true);
        let observation = IdleObservation {
            last_input_tick,
            dim_after_ms,
            ready: s.ready
                && !s.exiting
                && !s.capture
                && !s.saving
                && s.physical_request.is_none()
                && s.phase == "light",
            fullscreen,
            media_playing,
            session_locked: paused,
            foreground_rule: s.active_profile.is_some() || s.profile_recovery_pending,
        };
        let request = s.idle.tick(now, observation)?;
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        s.phase = "idle";
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Idle(request),
                cfg: s.saved.clone(),
                generation,
                brightness: None,
                profile_executable: None,
                property: None,
            },
            request,
        ))
    })
    .flatten();
    if let Some((tx, command, request)) = work {
        if tx.send(command).is_err() {
            state(|s| {
                s.phase = "light";
                s.idle.complete(
                    request,
                    now,
                    IdleCompletion {
                        succeeded: false,
                        recovery_pending: s.idle.recovery_pending(),
                    },
                );
            });
            feedback("空闲亮度线程已停止，请重启程序");
        }
    } else {
        flush_pending_brightness();
    }
}

unsafe fn sync_foreground_profile() {
    let now = GetTickCount64();
    let Some(lookup) = state(|s| {
        (s.ready
            && !s.exiting
            && s.phase == "light"
            && !s.idle.blocks_brightness()
            && automation_session_ready(s, now)
            && !s.saving
            && !s.capture
            && s.physical_request.is_none()
            && now >= s.profile_retry_after_ms)
            .then_some(s.saved.automation_rules_enabled && !s.app_profiles.is_empty())
    })
    .flatten() else {
        return;
    };
    let executable = lookup.then(|| foreground_executable()).flatten();
    let selected = state(|s| {
        executable.as_deref().and_then(|path| {
            profile::select(&s.app_profiles, path).map(|profile| profile.id.clone())
        })
    })
    .flatten();
    let data = state(|s| {
        let reconcile = std::mem::take(&mut s.profile_reconcile)
            || (s.profile_recovery_pending && selected.is_none());
        if !reconcile && s.active_profile == selected {
            return None;
        }
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        s.phase = "profile";
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Profile,
                cfg: s.saved.clone(),
                generation,
                brightness: None,
                profile_executable: selected.as_ref().and_then(|_| executable.clone()),
                property: None,
            },
        ))
    })
    .flatten();
    let Some((tx, command)) = data else {
        return;
    };
    feedback(if selected.is_some() {
        "正在应用前台程序亮度规则…"
    } else {
        "正在恢复应用亮度规则退出前的显示器值…"
    });
    if tx.send(command).is_err() {
        state(|s| s.phase = "light");
        feedback("应用亮度线程已停止，请重启程序");
    }
}
unsafe fn request_tray_brightness_step(delta: i32) {
    request_tray_brightness(BrightnessAction::OffsetPercent(delta));
}
unsafe fn request_tray_brightness_cycle() {
    request_tray_brightness(BrightnessAction::CyclePercent(vec![25, 50, 75, 100]));
}
unsafe fn request_tray_brightness(action: BrightnessAction) {
    if !state(|s| {
        s.ready
            && !s.exiting
            && !s.saving
            && !s.capture
            && matches!(
                s.phase,
                "light" | "brightness_transition" | "brightness" | "idle"
            )
    })
    .unwrap_or(false)
    {
        return;
    }
    submit_brightness_inner(
        BrightnessCommand {
            device_ids: vec!["@tray".into()],
            property: "brightness".into(),
            action,
        },
        true,
        None,
        None,
        0,
        true,
    );
}

unsafe fn request_scheduled_power(power: PhysicalPower) {
    let allowed = state(|s| {
        physical_request_available(s)
            && (power == PhysicalPower::On || s.phase == "light")
            && (s.opts.test || (!s.opts.isolated && s.opts.restrict_id.is_none()))
    })
    .unwrap_or(false);
    if !allowed {
        return;
    }
    close_display_ids();
    let Some((tx, work, previous_phase)) = state(|s| {
        let previous_phase = s.phase;
        s.phase = "physical";
        s.idle.require_restore();
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        (
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Physical(Some(power)),
                cfg: s.saved.clone(),
                generation,
                brightness: None,
                profile_executable: None,
                property: None,
            },
            previous_phase,
        )
    }) else {
        return;
    };
    if tx.send(work).is_err() {
        state(|s| s.phase = previous_phase);
        feedback("物理电源线程已停止，请重启程序");
    }
}
enum UdpRequestKind {
    List,
    Execute(UdpDispatch),
}

struct UdpPendingRequest {
    kind: UdpRequestKind,
    reply: mpsc::SyncSender<Result<serde_json::Value, String>>,
}

struct AppUdpBridge {
    owner: usize,
}

impl AppUdpBridge {
    fn roundtrip(&self, kind: UdpRequestKind) -> Result<serde_json::Value, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let boxed = Box::into_raw(Box::new(UdpPendingRequest { kind, reply: tx }));
        let posted = unsafe {
            PostMessageW(
                HWND(self.owner as *mut _),
                WM_UDP_REQUEST,
                WPARAM(0),
                LPARAM(boxed as isize),
            )
        };
        if posted.is_err() {
            unsafe {
                drop(Box::from_raw(boxed));
            }
            return Err("主线程不可用".into());
        }
        rx.recv_timeout(Duration::from_millis(1500))
            .unwrap_or_else(|_| Err("主线程处理 UDP 请求超时".into()))
    }
}

impl UdpHandler for AppUdpBridge {
    fn list_monitors(&mut self) -> Vec<UdpMonitorView> {
        match self.roundtrip(UdpRequestKind::List) {
            Ok(val) => serde_json::from_value(val).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn execute(&mut self, command: UdpDispatch) -> Result<serde_json::Value, String> {
        self.roundtrip(UdpRequestKind::Execute(command))
    }
}

unsafe fn handle_udp_request(lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    let req = Box::from_raw(lparam.0 as *mut UdpPendingRequest);
    let outcome = match req.kind {
        UdpRequestKind::List => {
            let monitors: Vec<UdpMonitorView> = state(|s| {
                if let Some(contents) = &s.tray_contents {
                    contents
                        .displays
                        .iter()
                        .map(|d| UdpMonitorView {
                            id: d.id.clone(),
                            name: d.name.clone(),
                            kind: if d.channel == "WMI" {
                                "wmi".into()
                            } else if d.channel.starts_with("HDR") {
                                "hdr".into()
                            } else {
                                "ddcci".into()
                            },
                            brightness: d.percent,
                            raw_brightness: d.percent,
                            min: 0,
                            max: 100,
                            access: s.saved.brightness_access_for(&d.id).label(),
                        })
                        .collect()
                } else {
                    s.displays
                        .iter()
                        .filter_map(|info| {
                            let id = display_brightness_id(info)?;
                            let percent = s
                                .brightness_state
                                .confirmed_percent
                                .get(&id)
                                .copied()
                                .unwrap_or(50);
                            Some(UdpMonitorView {
                                id: id.clone(),
                                name: info.name.clone(),
                                kind: if info.internal { "wmi" } else { "ddcci" }.into(),
                                brightness: percent,
                                raw_brightness: percent,
                                min: 0,
                                max: 100,
                                access: s.saved.brightness_access_for(&id).label(),
                            })
                        })
                        .collect()
                }
            })
            .unwrap_or_default();
            serde_json::to_value(monitors).map_err(|e| e.to_string())
        }
        UdpRequestKind::Execute(dispatch) => match dispatch {
            UdpDispatch::Brightness(cmd) => {
                if submit_brightness_sequence(cmd, false, None) {
                    state(|s| s.ambient_controller.notify_manual(GetTickCount64()));
                    Ok(serde_json::json!({ "queued": true }))
                } else {
                    Err("当前正在处理其他亮度或熄屏操作".into())
                }
            }
            UdpDispatch::Vcp {
                device_id,
                property,
                adjustment,
            } => submit_property(
                PropertyOrigin::Background,
                next_background_property_ticket(),
                device_id.clone(),
                PropertyAction::Vcp(vcp_worker::Action::Adjust {
                    property,
                    adjustment,
                }),
            )
            .map(|()| {
                serde_json::json!({
                    "queued": true,
                    "device_id": device_id,
                    "property": property.label()
                })
            }),
            UdpDispatch::CheckTime => {
                let clock = local_minute();
                let tick = GetTickCount64();
                request_scheduled_system_theme(clock, tick);
                Ok(serde_json::json!({ "checked": true }))
            }
            UdpDispatch::Refresh => {
                request_display_snapshot();
                Ok(serde_json::json!({ "refreshed": true }))
            }
        },
    };
    let _ = req.reply.send(outcome);
}

unsafe fn sync_udp_server() {
    let plan = state(|s| {
        if s.exiting || s.opts.simulate_cli_server {
            return (s.udp_server.take(), None, s.owner);
        }
        let target = s.saved.udp_server.clone();
        let unchanged = s
            .udp_server
            .as_ref()
            .is_some_and(|(running, _)| running == &target);
        if unchanged {
            return (None, None, s.owner);
        }
        let old = s.udp_server.take();
        let start = target.enabled.then_some(target);
        (old, start, s.owner)
    });
    let Some((old, to_start, owner)) = plan else {
        return;
    };
    if let Some((_, handle)) = old {
        handle.stop();
    }
    if let Some(cfg) = to_start {
        let bridge = AppUdpBridge {
            owner: owner.0 as usize,
        };
        match UdpServerHandle::start(cfg.clone(), bridge) {
            Ok(handle) => {
                let addr = handle.local_addr();
                state(|s| s.udp_server = Some((cfg, handle)));
                feedback(format!("UDP 远程服务已监听 {addr}"));
            }
            Err(error) => {
                feedback(error);
            }
        }
    }
}

unsafe fn sync_gamma_dim() {
    let Some((dir, target, applied, test)) = state(|s| {
        (
            s.opts.dir.clone(),
            s.saved.gamma_dim,
            s.gamma_dim_applied,
            s.opts.test,
        )
    }) else {
        return;
    };
    if target == applied
        && (target.enabled || !dir.join(gamma_dim::GAMMA_RECOVERY_FILE_NAME).exists())
    {
        return;
    }
    let result = if test {
        let mut backend =
            gamma_dim::SimGammaBackend::with_displays(&[r"\\.\DISPLAY1", r"\\.\DISPLAY2"]);
        gamma_dim::apply_gamma_dim(&dir, target, &mut backend)
    } else {
        let mut backend = gamma_dim::NativeGammaBackend;
        gamma_dim::apply_gamma_dim(&dir, target, &mut backend)
    };
    match result {
        Ok(summary) => {
            state(|s| s.gamma_dim_applied = target);
            if !summary.warnings.is_empty() {
                feedback(summary.warnings.join("；"));
            }
        }
        Err(error) => feedback(format!("Gamma 软件压暗失败：{error}")),
    }
}

unsafe fn restore_gamma_on_exit() {
    let Some((dir, test)) = state(|s| (s.opts.dir.clone(), s.opts.test)) else {
        return;
    };
    if !dir.join(gamma_dim::GAMMA_RECOVERY_FILE_NAME).exists() {
        return;
    }
    let _ = if test {
        let mut backend =
            gamma_dim::SimGammaBackend::with_displays(&[r"\\.\DISPLAY1", r"\\.\DISPLAY2"]);
        gamma_dim::restore_gamma_dim(&dir, &mut backend)
    } else {
        let mut backend = gamma_dim::NativeGammaBackend;
        gamma_dim::restore_gamma_dim(&dir, &mut backend)
    };
    state(|s| s.gamma_dim_applied = GammaDimConfig::default());
}

unsafe fn poll_ambient_light(tick: u64) {
    let job = state(|s| {
        if !s.ready
            || s.exiting
            || s.ambient_pending
            || !s.saved.ambient_light.enabled
            || s.phase != "light"
            || s.physical_request.is_some()
        {
            return None;
        }
        let interval = u64::from(s.saved.ambient_light.poll_interval_secs.max(1)) * 1000;
        if s.ambient_last_poll_ms != 0 && tick.saturating_sub(s.ambient_last_poll_ms) < interval {
            return None;
        }
        s.ambient_last_poll_ms = tick;
        s.ambient_pending = true;
        Some((
            s.saved.ambient_light.clone(),
            s.opts.test,
            s.reports_tx.clone(),
            s.owner.0 as usize,
        ))
    })
    .flatten();
    let Some((cfg, test, tx, owner_addr)) = job else {
        return;
    };
    let _ = thread::Builder::new()
        .name("sog-ambient-light".into())
        .spawn(move || {
            let sample = ambient_light::sample_lux(&cfg, test);
            wake(&tx, owner_addr, Report::AmbientSample(sample));
        });
}

unsafe fn handle_ambient_sample(sample: Result<f32, String>) {
    let tick = GetTickCount64();
    let decision = state(|s| {
        s.ambient_pending = false;
        if !s.saved.ambient_light.enabled || s.exiting || s.phase != "light" {
            return None;
        }
        match sample {
            Ok(lux) => {
                let d = s.ambient_controller.evaluate(
                    lux,
                    tick,
                    s.saved.ambient_light.hysteresis_percent,
                );
                Some(Ok((lux, d)))
            }
            Err(err) => Some(Err(err)),
        }
    })
    .flatten();
    match decision {
        Some(Ok((lux, AmbientDecision::Apply(percent)))) => {
            let cmd = BrightnessCommand {
                device_ids: vec!["@all".into()],
                property: "brightness".into(),
                action: BrightnessAction::SetPercent(percent),
            };
            submit_scheduled_brightness(cmd, false, false);
            feedback(format!("环境光 {lux:.0} lux → 自动调光 {percent}%"));
        }
        Some(Err(err)) if state(|s| s.message != err).unwrap_or(false) => {
            // Avoid spamming footer on repeated unavailable hardware ticks; surface once via feedback.
            feedback(err);
        }
        _ => {}
    }
}

unsafe fn begin_exit() {
    if let Some((_, handle)) = state(|s| s.udp_server.take()).flatten() {
        handle.stop();
    }
    restore_gamma_on_exit();
    close_display_ids();
    if let Some(owner) = state(|s| s.owner) {
        cancel_physical(owner);
    }
    cancel_capture();
    let ending_session = state(|s| s.ending_session).unwrap_or(false);
    if !ending_session {
        let pending = state(|s| s.pending_edit).unwrap_or(0);
        if pending != 0 {
            panel_command(
                WPARAM(pending as usize | ((EN_KILLFOCUS as usize) << 16)),
                HWND::default(),
            );
        }
        save_draft();
        if state(|s| s.draft != s.saved && !s.saving).unwrap_or(false) {
            return;
        }
    }
    let command = state(|s| {
        if s.exiting {
            return None;
        }
        s.exiting = true;
        s.hardware_done = false;
        s.phase = "exiting";
        s.desired = false;
        if let Some(active) = &s.property_activity {
            active.binding.store(false, Ordering::Release);
        }
        if let Some((_, _, _, binding)) = &s.vcp_prefetch_active {
            binding.store(false, Ordering::Release);
        }
        s.vcp_prefetch_queue.clear();
        let generation = s.generation.fetch_add(1, Ordering::AcqRel) + 1;
        Some((
            s.work.clone(),
            Work {
                requested_at: Instant::now(),
                op: Operation::Quit,
                cfg: s.saved.clone(),
                generation,
                brightness: None,
                profile_executable: None,
                property: None,
            },
        ))
    })
    .flatten();
    if let Some((tx, command)) = command {
        feedback("正在恢复屏幕并退出…");
        if tx.send(command).is_err() {
            if state(|s| s.pending_import.is_some()).unwrap_or(false) {
                abort_twinkle_import("恢复线程不可用，导入未写入".into(), "light");
                return;
            }
            state(|s| {
                s.exiting = false;
                s.phase = "light";
            });
            feedback("恢复线程不可用，恢复记录已保留");
        }
    }
}
pub(crate) unsafe fn finish_exit() {
    let windows = state(|s| {
        (s.exiting
            && s.hardware_done
            && (s.ending_session
                || (!s.saving && s.system_theme_pending.is_none() && s.draft == s.saved)))
            .then_some((
                s.automation_editor,
                s.preset_editor,
                s.profile_editor,
                s.ending_session,
            ))
    })
    .flatten();
    if let Some((automation, presets, profiles, ending_session)) = windows {
        if !ending_session
            && (automation_editor::saving(automation)
                || preset_editor::saving(presets)
                || profile_editor::saving(profiles))
        {
            return;
        }
        let pending = state(|s| {
            let (revision, preview) = s.pending_import.take()?;
            Some((
                revision == s.display_revision && !s.import_editor.0.is_null(),
                preview,
                s.saved.clone(),
                s.saves.clone(),
            ))
        })
        .flatten();
        if let Some((valid, preview, config, saver)) = pending {
            if !valid {
                abort_twinkle_import("显示器连接已变化，请重新打开导入".into(), "light");
                return;
            }
            state(|s| s.saving = true);
            if saver
                .send(SaveRequest::ApplyImport {
                    preview: Box::new(preview),
                    current: Box::new(config),
                })
                .is_err()
            {
                abort_twinkle_import("保存线程不可用，导入未写入".into(), "light");
            }
            return;
        }
        PostQuitMessage(0);
    }
}

unsafe fn schedule_tray_brightness_flush(delay_ms: u64) {
    let owner = state(|s| s.owner).unwrap_or_default();
    if owner.0.is_null() {
        return;
    }
    let delay = delay_ms.clamp(1, u64::from(u32::MAX)) as u32;
    let _ = SetTimer(owner, TIMER_TRAY_BRIGHTNESS, delay, None);
}

unsafe fn flush_pending_brightness() {
    flush_pending_brightness_with(false);
}

unsafe fn flush_pending_brightness_now() {
    flush_pending_brightness_with(true);
}

unsafe fn flush_pending_brightness_with(force: bool) {
    let work = state(|s| {
        let slider_waiting = s
            .pending_brightness
            .as_ref()
            .is_some_and(|pending| pending.slider);
        let interrupt_transition = slider_waiting && s.phase == "brightness_transition";
        if s.exiting
            || s.saving
            || s.capture
            || (s.phase != "light" && !interrupt_transition)
            || s.idle.blocks_brightness()
            || s.desired
            || s.physical_request.is_some()
        {
            return None;
        }
        if slider_waiting && !force {
            let now = GetTickCount64();
            if let Some(pending) = s.pending_brightness.as_ref() {
                if now < pending.not_before_ms {
                    return Some((None, 0, pending.not_before_ms.saturating_sub(now)));
                }
            }
        }
        Some((
            s.pending_brightness.take(),
            if interrupt_transition {
                0
            } else {
                std::mem::take(&mut s.wheel_brightness_delta)
            },
            0,
        ))
    })
    .flatten();
    if let Some((command, wheel, delay_ms)) = work {
        if delay_ms != 0 {
            schedule_tray_brightness_flush(delay_ms);
            return;
        }
        if let Some(pending) = command {
            let PendingBrightness {
                command,
                scope,
                announce,
                slider,
                not_before_ms,
            } = pending;
            let submitted = submit_brightness_inner(
                command.clone(),
                slider,
                None,
                Some(scope.clone()),
                0,
                announce,
            );
            if slider && submitted {
                state(|s| s.tray_brightness_last_submit_ms = GetTickCount64());
            } else if slider && !submitted {
                state(|s| {
                    if s.pending_brightness.is_none() {
                        s.pending_brightness = Some(PendingBrightness {
                            command,
                            scope,
                            announce,
                            slider,
                            not_before_ms,
                        });
                    }
                });
            }
        }
        if wheel != 0 {
            on_wheel_step(wheel, false);
        }
    }
}

unsafe fn on_wheel_step(delta: i32, from_user: bool) {
    let now = GetTickCount64();
    let (send, live_osd) = state(|s| {
        if !s.saved.tray_wheel_enabled
            || !s.ready
            || s.exiting
            || s.saving
            || s.capture
            || s.desired
            || s.physical_request.is_some()
        {
            return (false, None);
        }
        let live_osd = from_user
            .then(|| estimate_live_wheel_osd(s, delta, now))
            .flatten();
        if s.phase == "brightness" {
            s.wheel_brightness_delta = (s.wheel_brightness_delta + delta).clamp(-100, 100);
            return (false, live_osd);
        }
        let allowed = matches!(s.phase, "light" | "brightness_transition" | "idle");
        (allowed, allowed.then_some(live_osd).flatten())
    })
    .unwrap_or((false, None));
    if let Some(content) = live_osd {
        show_brightness_osd_content(content);
    }
    if send {
        request_tray_brightness_step(delta);
    }
}

fn pause_automation(s: &mut App) {
    s.schedule.invalidate_interpolated_target();
    s.idle.require_restore();
    if matches!(s.phase, "brightness_transition" | "idle" | "profile") {
        s.generation.fetch_add(1, Ordering::AcqRel);
        s.phase = "light";
        s.profile_reconcile = true;
    }
}

fn clear_pending_slider_brightness(s: &mut App) {
    if s.pending_brightness
        .as_ref()
        .is_some_and(|pending| pending.slider)
    {
        s.pending_brightness = None;
    }
}

unsafe fn receive_reports() {
    while let Some(report) = state(|s| s.reports.try_recv().ok()).flatten() {
        match report {
            Report::Property { ticket, update } => {
                let finished = state(|s| {
                    if !s
                        .property_activity
                        .as_ref()
                        .is_some_and(|active| active.ticket == ticket)
                    {
                        return None;
                    }
                    let active = s.property_activity.take()?;
                    if s.exiting {
                        return None;
                    }
                    if s.phase == "property" {
                        s.phase = "light";
                    }
                    Some((
                        active.origin,
                        active.device_id,
                        !active.binding.load(Ordering::Acquire),
                        active.is_write,
                        active.is_vcp_recover,
                    ))
                })
                .flatten();
                if let Some((origin, device_id, invalidated, is_write, is_vcp_recover)) = finished {
                    let write_succeeded = is_write && update.succeeded();
                    if invalidated {
                        match origin {
                            PropertyOrigin::TrayPopup(popup) => {
                                let msg = update.message();
                                if state(|s| s.tray_popup == popup).unwrap_or(false)
                                    && IsWindow(popup).as_bool()
                                    && tray_popup::active_detail_device(popup).is_some_and(
                                        |active| {
                                            vcp_cache_key(&active) == vcp_cache_key(&device_id)
                                        },
                                    )
                                {
                                    refresh_open_tray_detail(popup, None, Some(&msg));
                                }
                                feedback(msg);
                            }
                            PropertyOrigin::Background => feedback(update.message()),
                            PropertyOrigin::Editor(_) if update.pending() => {
                                feedback(update.message());
                            }
                            PropertyOrigin::Editor(_) => {}
                        }
                        request_display_snapshot();
                    } else {
                        match update {
                            PropertyUpdate::Vcp(update) => {
                                state(|s| {
                                    apply_vcp_cache_update(
                                        &mut s.vcp_cache,
                                        &device_id,
                                        &update,
                                        is_vcp_recover,
                                    );
                                });
                                match origin {
                                    PropertyOrigin::Editor(editor)
                                        if state(|s| s.vcp_editor == editor).unwrap_or(false)
                                            && IsWindow(editor).as_bool() =>
                                    {
                                        vcp_editor::complete(editor, ticket, update);
                                    }
                                    PropertyOrigin::TrayPopup(popup)
                                        if state(|s| s.tray_popup == popup).unwrap_or(false)
                                            && IsWindow(popup).as_bool() =>
                                    {
                                        if tray_popup::active_detail_device(popup).is_some_and(
                                            |active| {
                                                vcp_cache_key(&active) == vcp_cache_key(&device_id)
                                            },
                                        ) {
                                            refresh_open_tray_detail(
                                                popup,
                                                Some(&update),
                                                Some(&update.message),
                                            );
                                        }
                                    }
                                    _ => {
                                        feedback(update.message);
                                    }
                                }
                            }
                            PropertyUpdate::Sdr(update) => match origin {
                                PropertyOrigin::Editor(editor)
                                    if state(|s| s.sdr_editor == editor).unwrap_or(false)
                                        && IsWindow(editor).as_bool() =>
                                {
                                    sdr_editor::complete(editor, ticket, update);
                                }
                                _ => feedback(update.message),
                            },
                        }
                        if write_succeeded {
                            request_display_snapshot();
                        }
                    }
                    refresh(false);
                    flush_pending_brightness();
                    flush_pending_snapshot_refresh();
                    pump_vcp_prefetch();
                }
            }
            Report::Presentation {
                generation,
                dark,
                hidden,
                reply,
            } => {
                let result = if state(|s| s.generation.load(Ordering::Acquire) == generation)
                    .unwrap_or(false)
                {
                    overlay(dark, hidden)
                } else {
                    Err("显示切换已被新指令替代".into())
                };
                let _ = reply.send(PresentationAck {
                    result,
                    at: Instant::now(),
                });
            }
            Report::AutostartError(error) => {
                feedback(format!("开机自启未能同步：{error}；可重新切换自启重试"));
            }
            Report::SystemTheme(target, result) => finish_system_theme(target, result),
            Report::AmbientSample(sample) => handle_ambient_sample(sample),
            Report::Ready {
                result,
                dark_pending: pending,
                idle_pending,
                profile_pending,
            } => {
                state(|s| {
                    s.ready = true;
                    s.profile_recovery_pending = profile_pending;
                    s.profile_reconcile = pending || idle_pending || profile_pending;
                    s.idle = IdleDimming::with_recovery(idle_pending);
                    if s.saved.restore_brightness_at_startup {
                        s.brightness_reapply
                            .get_or_insert(BrightnessReapply::Startup);
                    }
                    s.phase = if pending { "recovery_failed" } else { "light" };
                });
                match result {
                    Err(e) => feedback(e),
                    Ok(out) => {
                        let existing = state(|s| s.message.clone()).unwrap();
                        if existing == "正在启动…" {
                            feedback(if pending {
                                "上次状态未完全恢复，记录已保留".into()
                            } else if out.warnings.is_empty() {
                                "就绪".into()
                            } else {
                                out.warnings.join("；")
                            });
                        }
                    }
                }
                refresh(false);
                sync_desktop_mouse();
                if !pending {
                    request_display_snapshot();
                }
            }
            Report::Idle {
                generation,
                request,
                result,
                recovery_pending,
            } => {
                let succeeded = result
                    .as_ref()
                    .is_ok_and(idle_restore::IdleOutcome::succeeded);
                let accepted = state(|s| {
                    let completed = s.idle.complete(
                        request,
                        GetTickCount64(),
                        IdleCompletion {
                            succeeded,
                            recovery_pending,
                        },
                    );
                    if !completed || s.generation.load(Ordering::Acquire) != generation {
                        return false;
                    }
                    s.phase = "light";
                    if request.action == IdleAction::Restore && !recovery_pending {
                        s.schedule.invalidate_interpolated_target();
                        s.profile_reconcile = true;
                    }
                    true
                })
                .unwrap_or(false);
                if accepted {
                    let message = match result {
                        Err(error) => format!("空闲亮度操作失败：{error}"),
                        Ok(out) if !out.warnings.is_empty() => out.warnings.join("；"),
                        Ok(_) if !succeeded => "空闲亮度操作已取消".into(),
                        Ok(_) if request.action == IdleAction::Enter => "空闲压暗已应用".into(),
                        Ok(_) => "已恢复空闲前亮度".into(),
                    };
                    feedback(message);
                    refresh(false);
                    flush_pending_brightness();
                    if state(|s| {
                        s.snapshot_refresh_pending
                            || IsWindow(s.tray_popup).as_bool()
                            || IsWindowVisible(s.settings).as_bool()
                    })
                    .unwrap_or(false)
                    {
                        request_display_snapshot();
                    }
                }
            }
            Report::Saved { cfg, result } => {
                state(|s| s.saving = false);
                match result {
                    Ok(()) => {
                        let h = state(|s| s.settings).unwrap_or_default();
                        p::set_retry(h, false);
                        let (remove, snapshot_invalidated, editor, tray_update, close_popup) =
                            state(|s| {
                                let remove = if s.saved.hotkey != cfg.hotkey {
                                    s.hotkey_registered = !cfg.hotkey.is_mouse();
                                    s.reserved
                                        .take()
                                        .map(|id| std::mem::replace(&mut s.hotkey_id, id))
                                } else if s.saved.physical_hotkey != cfg.physical_hotkey {
                                    let old = s.physical_hotkey_id;
                                    s.physical_hotkey_registered = cfg.physical_hotkey.is_some();
                                    if let Some(id) = s.reserved.take() {
                                        s.physical_hotkey_id = id;
                                    }
                                    Some(old)
                                } else if let Some(slot) =
                                    (0..p::BRIGHTNESS_KEYS.len()).find(|slot| {
                                        s.saved.brightness_hotkeys.keys[*slot]
                                            != cfg.brightness_hotkeys.keys[*slot]
                                    })
                                {
                                    let next = s.reserved.take();
                                    std::mem::replace(&mut s.brightness_hotkey_ids[slot], next)
                                } else {
                                    None
                                };
                                let scope_changed =
                                    s.saved.selected_displays != cfg.selected_displays;
                                let calibration_changed =
                                    s.saved.brightness_calibration != cfg.brightness_calibration;
                                let snapshot_invalidated = scope_changed
                                    || calibration_changed
                                    || s.saved.display_preferences != cfg.display_preferences
                                    || s.saved.hdr_auto_sdr != cfg.hdr_auto_sdr;
                                if snapshot_invalidated {
                                    s.invalidate_display_snapshot();
                                }
                                if snapshot_invalidated
                                    || s.saved.automation_rules_enabled
                                        != cfg.automation_rules_enabled
                                    || s.saved.automation_interpolation_enabled
                                        != cfg.automation_interpolation_enabled
                                {
                                    s.schedule.invalidate_interpolated_target();
                                }
                                let tray_update = (s.saved.tray_icon != cfg.tray_icon)
                                    .then_some((s.owner, s.desired));
                                let close_popup = snapshot_invalidated
                                    || s.saved.tray_material != cfg.tray_material
                                    || s.saved.tray_inline_controls != cfg.tray_inline_controls
                                    || s.saved.interface_style != cfg.interface_style
                                    || s.saved.interface_motion != cfg.interface_motion;
                                s.saved = *cfg;
                                s.first_hotkey = None;
                                s.first_physical = None;
                                (
                                    remove.map(|id| (s.owner, id)),
                                    snapshot_invalidated,
                                    s.display_editor,
                                    tray_update,
                                    close_popup,
                                )
                            })
                            .unwrap_or_default();
                        if let Some((h, id)) = remove {
                            let _ = UnregisterHotKey(h, id);
                        }
                        feedback("已保存");
                        finish_display_action_hotkey_save(Ok(()));
                        display_editor::saved(editor, Ok(()));
                        sync_desktop_mouse();
                        sync_tray_wheel();
                        sync_udp_server();
                        sync_gamma_dim();
                        if let Some((owner, dark)) = tray_update {
                            tray(NIM_MODIFY, owner, dark);
                        }
                        refresh(false);
                        if close_popup {
                            let popup =
                                state(|s| std::mem::take(&mut s.tray_popup)).unwrap_or_default();
                            tray_popup::close(popup);
                        }
                        if snapshot_invalidated {
                            p::set_display_readings(h, vec![], "显示器设置已更新", false);
                            request_display_snapshot();
                        }
                        save_draft();
                        finish_exit();
                    }
                    Err(e) => {
                        let (requested_exit, ending_session) =
                            state(|s| (s.exiting, s.ending_session)).unwrap_or_default();
                        let action_hotkey_save = finish_display_action_hotkey_save(Err(&e));
                        let editor = state(|s| s.display_editor).unwrap_or_default();
                        let display_settings_save = display_editor::awaiting_save(editor);
                        if display_settings_save {
                            state(|s| {
                                s.draft
                                    .brightness_calibration
                                    .clone_from(&s.saved.brightness_calibration);
                                s.draft
                                    .display_preferences
                                    .clone_from(&s.saved.display_preferences);
                            });
                            display_editor::saved(editor, Err(&e));
                        }
                        let remove = state(|s| {
                            if !s.ending_session {
                                s.exiting = false;
                                if s.phase == "exiting" && s.hardware_done {
                                    s.phase = "light";
                                }
                            }
                            s.draft.hotkey = s.saved.hotkey;
                            s.draft.desktop_hotkey = s.saved.desktop_hotkey;
                            s.draft.physical_hotkey = s.saved.physical_hotkey;
                            s.draft.brightness_hotkeys.keys = s.saved.brightness_hotkeys.keys;
                            s.reserved.take().map(|id| (s.owner, id))
                        })
                        .flatten();
                        if let Some((h, id)) = remove {
                            let _ = UnregisterHotKey(h, id);
                        }
                        if let Some((h, label)) = state(|s| (s.settings, s.saved.hotkey.label())) {
                            set_text(p::control(h, p::HOTKEY), &label);
                            let other_draft = state(|s| s.draft != s.saved).unwrap_or(false);
                            p::set_retry(
                                h,
                                (!display_settings_save && !action_hotkey_save) || other_draft,
                            );
                        }
                        sync_desktop_mouse();
                        refresh(false);
                        if action_hotkey_save {
                            feedback("显示快捷键未保存，请在热键编辑窗口重试");
                        } else if display_settings_save {
                            feedback("显示器设置未保存，请在编辑窗口重试");
                        } else {
                            feedback(format!("保存失败：{e}；输入已保留，可点击重试"));
                        }
                        if requested_exit && !ending_session {
                            show_settings();
                            let h = state(|s| s.settings).unwrap_or_default();
                            if MessageBoxW(h,w!("设置未能保存。是否放弃本次未保存的修改，恢复屏幕后退出？\n\n选择“否”可保留输入并重试保存。"),w!("退出 ShyDisplay"),MB_YESNO|MB_ICONWARNING|MB_DEFBUTTON2)==IDYES{
                                if let Some((panel,cfg))=state(|s|{s.draft=s.saved.clone();s.pending_edit=0;(s.settings,s.saved.clone())}){
                                    p::sync(panel,&cfg,true);begin_exit();
                                }
                            }
                        } else if ending_session {
                            finish_exit();
                        }
                    }
                }
                if let Some(owner) = state(|s| {
                    (!s.exiting && !s.saving && s.physical_request.is_some()).then_some(s.owner)
                })
                .flatten()
                {
                    physical_timer(owner);
                }
                flush_pending_brightness();
            }
            Report::ImportLoaded { editor, result } => {
                let hwnd = HWND(editor as *mut _);
                if state(|s| s.import_editor == hwnd && !s.exiting).unwrap_or(false) {
                    import_editor::loaded(hwnd, result.map(|loaded| *loaded));
                }
            }
            Report::ImportApplied(result) => match result {
                Ok(_) => {
                    state(|s| s.saving = false);
                    feedback("已导入 Twinkle Tray 配置，重新打开后加载");
                    finish_exit();
                }
                Err(error) => abort_twinkle_import(error, "light"),
            },
            Report::UpdateChecked { manual, result } => {
                let (settings, test, isolated, ending, auto_install) = state(|s| {
                    s.update_checking = false;
                    (
                        s.settings,
                        s.opts.test,
                        s.opts.isolated,
                        s.exiting || s.ending_session,
                        s.draft.auto_install_updates,
                    )
                })
                .unwrap_or((HWND::default(), true, true, true, false));
                if IsWindow(settings).as_bool() {
                    p::set_update_checking(settings, false);
                }
                let locale = i18n::current();
                match result {
                    Ok(outcome) => {
                        let summary = outcome.format_status(locale);
                        let is_available =
                            matches!(outcome, updater::UpdateCheckOutcome::UpdateAvailable { .. });
                        if manual || is_available {
                            feedback(&summary);
                        }
                        if !test && !ending {
                            if let updater::UpdateCheckOutcome::UpdateAvailable {
                                latest,
                                url,
                                asset_name,
                                asset_url,
                                checksum_url,
                                ..
                            } = outcome
                            {
                                if let (true, Some(name), Some(dl_url), Some(sum_url)) = (
                                    auto_install && !isolated,
                                    asset_name,
                                    asset_url,
                                    checksum_url,
                                ) {
                                    start_silent_update(manual, latest, name, dl_url, sum_url);
                                } else if manual && updater::is_allowed_release_url(&url) {
                                    let prompt = match locale {
                                        Locale::Zh => format!(
                                            "{summary}\n\n是否打开 GitHub 官方发布页查看 {latest}？"
                                        ),
                                        Locale::En => format!(
                                            "{summary}\n\nOpen the official GitHub Releases page for {latest}?"
                                        ),
                                    };
                                    let title = tr(locale, "发现新版本", "Update Available");
                                    let owner = if IsWindow(settings).as_bool() {
                                        settings
                                    } else {
                                        HWND::default()
                                    };
                                    if MessageBoxW(
                                        owner,
                                        PCWSTR(wide(&prompt).as_ptr()),
                                        PCWSTR(wide(title).as_ptr()),
                                        MB_YESNO | MB_ICONINFORMATION,
                                    ) == IDYES
                                    {
                                        ShellExecuteW(
                                            owner,
                                            w!("open"),
                                            PCWSTR(wide(&url).as_ptr()),
                                            PCWSTR::null(),
                                            PCWSTR::null(),
                                            SW_SHOWNORMAL,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if manual {
                            feedback(format!(
                                "{}{error}",
                                tr(locale, "检查更新失败：", "Update check failed: ")
                            ));
                        }
                    }
                }
            }
            Report::UpdateStaged { manual, result } => {
                let settings = state(|s| {
                    s.update_installing = false;
                    s.settings
                })
                .unwrap_or_default();
                if IsWindow(settings).as_bool() {
                    p::set_update_checking(settings, false);
                }
                let locale = i18n::current();
                match result {
                    Ok(staged) => {
                        let version = staged.version.clone();
                        state(|s| s.pending_staged_update = Some(staged));
                        feedback(match locale {
                            Locale::Zh => {
                                format!("新版本 {version} 校验通过，待屏幕就绪后自动替换…")
                            }
                            Locale::En => {
                                format!("Verified {version}; preparing silent restart…")
                            }
                        });
                        try_apply_pending_update();
                    }
                    Err(error) => {
                        if manual || !error.is_empty() {
                            feedback(format!(
                                "{}{error}",
                                tr(
                                    locale,
                                    "静默更新失败，已保留当前版本：",
                                    "Silent update failed: "
                                )
                            ));
                        }
                    }
                }
            }
            Report::BrightnessSnapshot {
                display_revision,
                generation,
                result,
                hdr_states,
            } => {
                let current = state(|s| {
                    let ticket = (display_revision, generation);
                    if s.brightness_snapshot_pending != Some(ticket) {
                        return false;
                    }
                    s.brightness_snapshot_pending = None;
                    let valid = display_revision == s.display_revision
                        && generation == s.generation.load(Ordering::Acquire)
                        && s.can_read_brightness_snapshot();
                    if valid {
                        s.snapshot_refresh_pending = false;
                    }
                    valid
                })
                .unwrap_or(false);
                if !current {
                    if state(|s| s.tray_open_pending || s.snapshot_refresh_pending).unwrap_or(false)
                    {
                        request_display_snapshot();
                    }
                    continue;
                }
                let (panel, cfg, popup, hdr_pending, test_mode) = state(|s| {
                    s.hdr_states = hdr_states.clone();
                    (
                        s.settings,
                        s.saved.clone(),
                        s.tray_popup,
                        s.hdr_pending,
                        s.opts.test,
                    )
                })
                .unwrap_or_default();
                let (hdr_supported, hdr_enabled) = hdr_summary(&hdr_states);
                if IsWindow(popup).as_bool() {
                    tray_popup::set_hdr_state(popup, hdr_supported, hdr_enabled, hdr_pending, None);
                }
                match result {
                    Ok(mut snapshot) => {
                        apply_display_preferences(&mut snapshot.inventory, &cfg);
                        let mut contents = tray_contents(&snapshot, &cfg, &hdr_states, test_mode);
                        let preserve_previous = if snapshot.inventory.warnings.is_empty() {
                            false
                        } else {
                            state(|s| {
                                s.tray_contents.as_ref().is_some_and(|previous| {
                                    contents.displays.len() < previous.displays.len()
                                })
                            })
                            .unwrap_or(false)
                        };
                        if preserve_previous {
                            if let Some(previous) = state(|s| s.tray_contents.clone()).flatten() {
                                contents = preserve_tray_contents(&previous, contents);
                            }
                        }
                        state(|s| {
                            let targets = snapshot
                                .inventory
                                .devices
                                .iter()
                                .map(|device| device.id.clone())
                                .collect::<Vec<_>>();
                            if !preserve_previous || s.brightness_targets.is_empty() {
                                s.brightness_targets = targets;
                            }
                            s.tray_contents = Some(contents.clone());
                            enqueue_vcp_prefetch(s, &snapshot);
                        });
                        let readings = display_readings(&snapshot, &cfg);
                        let message = snapshot
                            .inventory
                            .warnings
                            .first()
                            .map_or("已读取当前亮度", String::as_str);
                        p::set_display_readings(panel, readings, message, true);
                        finish_tray_snapshot(contents);
                        if IsWindow(popup).as_bool() {
                            refresh_open_tray_detail(popup, None, None);
                        }
                        pump_vcp_prefetch();
                    }
                    Err(error) => {
                        let (popup, cached) = state(|s| (s.tray_popup, s.tray_contents.is_some()))
                            .unwrap_or_default();
                        let cached_readings = state(|s| {
                            s.tray_contents.as_ref().map(|contents| {
                                contents
                                    .displays
                                    .iter()
                                    .map(|display| p::DisplayReading {
                                        name: display.name.clone(),
                                        detail: display.channel.clone(),
                                        device_id: Some(display.id.clone()),
                                        percent: Some(display.percent),
                                    })
                                    .collect::<Vec<_>>()
                            })
                        })
                        .flatten()
                        .unwrap_or_default();
                        p::set_display_readings(panel, cached_readings, &error, false);
                        if cached && IsWindow(popup).as_bool() {
                            tray_popup::brightness_status(popup, &error);
                            feedback(error);
                        } else {
                            finish_tray_snapshot(tray_popup::Contents {
                                message: error,
                                ..tray_popup::Contents::default()
                            });
                        }
                    }
                }
            }
            Report::HdrToggled {
                target_ids: _,
                enable,
                result,
            } => {
                let popup = state(|s| {
                    s.hdr_pending = false;
                    s.tray_popup
                })
                .unwrap_or_default();
                match result {
                    Ok(report) => {
                        let (supported, enabled) = hdr_summary(&report.states);
                        let now = GetTickCount64();
                        state(|s| {
                            if report.changed > 0 {
                                s.hdr_toggle_until_tick = s
                                    .hdr_toggle_until_tick
                                    .max(now.saturating_add(HDR_TOGGLE_SETTLE_MS));
                            }
                            s.hdr_states = report.states.clone();
                            if let Some(contents) = &mut s.tray_contents {
                                for display in &mut contents.displays {
                                    if let Some(h) = s.hdr_states.iter().find(|h| {
                                        sog::native::same_hdr_display(&display.id, &h.display_id)
                                    }) {
                                        display.hdr_supported = h.supported;
                                        display.hdr_enabled = h.supported && h.enabled;
                                    }
                                }
                            }
                        });
                        let message = if let Some((_, err)) = report.failed.first() {
                            if report.changed > 0 {
                                format!("HDR 切换部分失败：{err}")
                            } else {
                                format!("HDR 切换失败：{err}")
                            }
                        } else if report.matched == 0 {
                            t(
                                "未找到可切换 HDR 的显示器",
                                "No matching display found for HDR toggle",
                            )
                            .into()
                        } else if report.changed > 0 {
                            if enable {
                                t("已开启 HDR", "HDR enabled").into()
                            } else {
                                t("已关闭 HDR", "HDR disabled").into()
                            }
                        } else if report.already_matched > 0 {
                            if enable {
                                t("HDR 已处于开启状态", "HDR is already enabled").into()
                            } else {
                                t("HDR 已处于关闭状态", "HDR is already disabled").into()
                            }
                        } else if report.skipped_unsupported > 0 {
                            t(
                                "当前显示器不支持 HDR",
                                "HDR is not supported on this display",
                            )
                            .into()
                        } else {
                            t("未执行 HDR 切换", "No HDR change applied").into()
                        };
                        if IsWindow(popup).as_bool() {
                            tray_popup::set_hdr_state(
                                popup,
                                supported,
                                enabled,
                                false,
                                Some(&message),
                            );
                            refresh_open_tray_detail(popup, None, Some(&message));
                        }
                        feedback(message);
                        request_display_snapshot();
                    }
                    Err(error) => {
                        let (supported, enabled) =
                            state(|s| hdr_summary(&s.hdr_states)).unwrap_or((false, false));
                        if IsWindow(popup).as_bool() {
                            tray_popup::set_hdr_state(
                                popup,
                                supported,
                                enabled,
                                false,
                                Some(&error),
                            );
                            refresh_open_tray_detail(popup, None, Some(&error));
                        }
                        feedback(error);
                    }
                }
                pump_vcp_prefetch();
            }
            Report::VcpPrefetched {
                ticket,
                display_revision,
                device_id,
                binding,
                update,
            } => {
                let (popup, accepted, is_ok) = state(|s| {
                    let matches_active = matches!(
                        s.vcp_prefetch_active,
                        Some((active_ticket, ..)) if active_ticket == ticket
                    );
                    if matches_active {
                        s.vcp_prefetch_active = None;
                    }
                    let accepted = matches_active
                        && !s.exiting
                        && s.display_revision == display_revision
                        && binding.load(Ordering::Acquire);
                    let is_ok = update.report.is_ok();
                    if accepted {
                        apply_vcp_cache_update(&mut s.vcp_cache, &device_id, &update, false);
                    }
                    (s.tray_popup, accepted, is_ok)
                })
                .unwrap_or_default();
                if accepted
                    && IsWindow(popup).as_bool()
                    && tray_popup::active_detail_device(popup)
                        .is_some_and(|active| vcp_cache_key(&active) == vcp_cache_key(&device_id))
                {
                    let status_override =
                        (!is_ok && !update.message.is_empty()).then_some(update.message.as_str());
                    refresh_open_tray_detail(popup, Some(&update), status_override);
                }
                pump_vcp_prefetch();
            }
            Report::LocalInventory {
                request,
                generation,
                result,
            } => {
                complete_local_inventory(request, generation, result);
            }
            Report::Physical {
                generation,
                result,
                simulated_recovery_pending,
                idle_recovery_pending,
            } => {
                state(|s| s.idle.sync_external_restore(idle_recovery_pending));
                if !state(|s| s.generation.load(Ordering::Acquire) == generation).unwrap_or(false) {
                    continue;
                }
                let mut retry_simulated_recovery = false;
                let windows_sleep = matches!(result, Ok(Some(PhysicalDispatch::Windows)));
                match result {
                    Err(error) => {
                        feedback(format!("物理电源操作未完成：{error}"));
                    }
                    Ok(None) => feedback("物理电源状态无需调整"),
                    Ok(Some(PhysicalDispatch::Windows)) => {
                        if let Some(owner) = state(|s| s.owner) {
                            request_windows_sleep(owner);
                        }
                    }
                    Ok(Some(PhysicalDispatch::Ddc {
                        power,
                        outcome,
                        recovery_remaining,
                        journal_error,
                    })) => {
                        retry_simulated_recovery = simulated_recovery_pending
                            && power == PhysicalPower::On
                            && outcome.requests.iter().any(|request| request.confirmed);
                        let confirmed = outcome
                            .requests
                            .iter()
                            .filter(|request| request.confirmed)
                            .count();
                        let awaiting = outcome
                            .requests
                            .iter()
                            .filter(|request| request.sent && !request.confirmed)
                            .count();
                        let failed = outcome.requests.len().saturating_sub(confirmed + awaiting);
                        let label = if power == PhysicalPower::On {
                            "亮屏"
                        } else {
                            "熄屏"
                        };
                        let mut message = format!(
                            "DDC/CI 物理{label}：确认 {confirmed} 屏，已发出待确认 {awaiting} 屏，失败 {failed} 屏"
                        );
                        if let Some(error) = journal_error {
                            message.push_str(&format!("；恢复记录更新失败：{error}"));
                        } else if !recovery_remaining.is_empty() {
                            message.push_str(&format!(
                                "；原目标中 {} 屏仍有恢复记录",
                                recovery_remaining.len()
                            ));
                        }
                        if let Some(error) = outcome
                            .requests
                            .iter()
                            .find_map(|request| request.error.as_deref())
                        {
                            message.push_str(&format!("；{error}"));
                        }
                        feedback(message);
                    }
                }
                state(|s| {
                    if s.phase == "physical" {
                        s.phase = if simulated_recovery_pending {
                            "recovery_failed"
                        } else {
                            "light"
                        };
                    }
                });
                if retry_simulated_recovery {
                    request(Operation::Light, false);
                } else {
                    refresh(false);
                    flush_pending_brightness();
                    if !windows_sleep {
                        request_display_snapshot();
                    }
                }
            }
            Report::Profile {
                generation,
                result,
                recovery_pending,
            } => {
                if !state(|s| s.generation.load(Ordering::Acquire) == generation).unwrap_or(false) {
                    state(|s| {
                        s.profile_recovery_pending = recovery_pending;
                        s.profile_reconcile = true;
                    });
                    continue;
                }
                state(|s| {
                    s.phase = "light";
                    s.profile_recovery_pending = recovery_pending;
                });
                match result {
                    Err(error) => {
                        state(|s| {
                            s.active_profile = None;
                            s.profile_reconcile = recovery_pending || s.profile_reconcile;
                            s.profile_retry_after_ms = GetTickCount64() + 5_000;
                        });
                        feedback(format!("应用亮度规则失败：{error}；恢复记录已保留"));
                    }
                    Ok(outcome) => {
                        let needs_retry = !outcome.unrestored.is_empty() || recovery_pending;
                        state(|s| {
                            if s.active_profile.is_some() && outcome.active.is_none() {
                                s.schedule.invalidate_interpolated_target();
                            }
                            s.active_profile = outcome.active.clone();
                            if needs_retry {
                                s.profile_reconcile = true;
                                s.profile_retry_after_ms = GetTickCount64() + 5_000;
                            } else {
                                s.profile_retry_after_ms = 0;
                            }
                        });
                        let confirmed = outcome
                            .changes
                            .iter()
                            .filter(|change| matches!(change.result, Ok(true)))
                            .count()
                            + outcome
                                .sdr_changes
                                .iter()
                                .filter(|change| change.confirmed)
                                .count();
                        let changed = outcome.changes.len() + outcome.sdr_changes.len();
                        if !outcome.unrestored.is_empty() {
                            feedback(format!(
                                "{} 台显示器的应用亮度原值尚未恢复，记录已保留",
                                outcome.unrestored.len()
                            ));
                        } else if confirmed != changed || !outcome.skipped.is_empty() {
                            let error = outcome
                                .changes
                                .iter()
                                .find_map(|change| change.result.as_ref().err().map(String::as_str))
                                .or_else(|| {
                                    outcome
                                        .sdr_changes
                                        .iter()
                                        .find_map(|change| change.error.as_deref())
                                });
                            feedback(error.map_or_else(
                                || "应用亮度规则仅部分确认，请检查显示器连接和亮度接口".into(),
                                |error| format!("应用亮度规则未全部确认：{error}"),
                            ));
                        } else if let Some(active) = outcome.active {
                            feedback(format!("已应用应用亮度规则：{active}"));
                        } else if changed == 0 {
                            feedback("应用亮度规则已恢复，无需调整");
                        } else {
                            feedback(format!("应用亮度规则已退出，恢复 {} 个显示器", changed));
                        }
                    }
                }
                refresh(false);
                flush_pending_brightness();
                flush_pending_snapshot_refresh();
            }
            Report::Brightness { generation, result } => {
                if !state(|s| s.generation.load(Ordering::Acquire) == generation).unwrap_or(false) {
                    continue;
                }
                let (announce, popup, queued_references) = state(|s| {
                    if s.interpolated_brightness_generation.take() == Some(generation)
                        && result.as_ref().map_or(true, |out| out.failed_count() != 0)
                    {
                        s.schedule.retry_interpolated_target_at(
                            GetTickCount64() + INTERPOLATION_RETRY_MS,
                        );
                    }
                    let requested = std::mem::take(&mut s.announce_brightness);
                    let queued_references = s
                        .pending_brightness
                        .as_ref()
                        .map(|pending| pending.slider_references().to_vec())
                        .unwrap_or_default();
                    (
                        requested && s.saved.brightness_osd && s.tray_popup.0.is_null(),
                        s.tray_popup,
                        queued_references,
                    )
                })
                .unwrap_or_default();
                match result {
                    Err(error) => {
                        state(|s| s.phase = "light");
                        let panel = state(|s| s.settings).unwrap_or_default();
                        p::confirm_display_brightness(panel, &[], &queued_references);
                        tray_popup::confirm(
                            popup,
                            &[],
                            "更新失败，已恢复上次确认的读数",
                            &queued_references,
                        );
                        feedback(format!("亮度更新失败：{error}"));
                    }
                    Ok(mut result) => {
                        state(|s| s.phase = "light");
                        let state_snapshot = state(|s| {
                            if let Some(contents) = &mut s.tray_contents {
                                contents.confirm(&result.writes);
                            }
                            for write in &result.writes {
                                s.brightness_state.record(write);
                            }
                            for (id, value) in std::mem::take(&mut result.remembered) {
                                let remembered = &mut s.brightness_state.remembered;
                                remembered.retain(|old, _| !same_brightness_display(old, &id));
                                remembered.insert(id, value);
                            }
                            for (id, raw) in std::mem::take(&mut result.remembered_sdr) {
                                let remembered = &mut s.brightness_state.remembered_sdr;
                                remembered.retain(|old, _| !same_brightness_display(old, &id));
                                remembered.insert(id, raw);
                            }
                            s.brightness_state.clone()
                        });
                        let state_error = if let Some(snapshot) = state_snapshot {
                            state(|s| s.opts.dir.clone()).and_then(|dir| {
                                storage::atomic_json(&dir.join("brightness-state.json"), &snapshot)
                                    .err()
                            })
                        } else {
                            None
                        };
                        let panel = state(|s| s.settings).unwrap_or_default();
                        p::confirm_display_brightness(panel, &result.writes, &queued_references);
                        let failed = result.failed_count();
                        let message = if result.writes.is_empty() {
                            "没有可执行的亮度调整".into()
                        } else if failed == 0 {
                            format!(
                                "亮度已更新：确认 {} 个显示器，耗时 {} ms",
                                result.confirmed_count(),
                                result.elapsed_ms
                            )
                        } else {
                            format!(
                                "亮度部分完成：确认 {} 个，失败 {} 个，耗时 {} ms",
                                result.confirmed_count(),
                                failed,
                                result.elapsed_ms
                            )
                        };
                        let mut message = if result.warnings.is_empty() {
                            message
                        } else {
                            format!("{message}；{}", result.warnings.join("；"))
                        };
                        if let Some(error) = state_error {
                            message.push_str(&format!("；亮度已确认，但目标保存失败：{error}"));
                        }
                        tray_popup::confirm(popup, &result.writes, &message, &queued_references);
                        let more_wheel_queued =
                            state(|s| s.wheel_brightness_delta != 0).unwrap_or(false);
                        if !more_wheel_queued {
                            if let Some(content) = confirmed_brightness_osd(&result.writes) {
                                state(|s| {
                                    s.live_wheel_percent = content.percent;
                                    s.live_wheel_updated_ms = GetTickCount64();
                                });
                                if announce {
                                    show_brightness_osd_content(content);
                                }
                            }
                        }
                        feedback(message);
                    }
                }
                refresh(false);
                flush_pending_brightness();
                flush_pending_snapshot_refresh();
                pump_vcp_prefetch();
            }
            Report::Hardware {
                op,
                generation,
                result,
                pending,
            } => {
                if !state(|s| s.generation.load(Ordering::Acquire) == generation).unwrap_or(false) {
                    continue;
                }
                if matches!(op, Operation::Quit)
                    && (pending || result.is_err())
                    && state(|s| s.pending_import.is_some()).unwrap_or(false)
                {
                    let reason = result.err().unwrap_or_else(|| "屏幕恢复尚未完成".into());
                    let phase = if pending { "recovery_failed" } else { "light" };
                    abort_twinkle_import(format!("导入未写入：{reason}"), phase);
                    continue;
                }
                if matches!(op, Operation::Quit) && !pending {
                    let _ = overlay(false, false);
                    let exiting = state(|s| {
                        s.hardware_done = true;
                        if !s.exiting {
                            s.phase = "light";
                        }
                        s.exiting
                    })
                    .unwrap_or(false);
                    let mut message = match result {
                        Ok(outcome) => {
                            let mut message = if exiting {
                                "模拟熄屏状态已恢复，正在退出".to_owned()
                            } else {
                                "模拟熄屏状态已恢复，可继续保存设置".to_owned()
                            };
                            if !outcome.warnings.is_empty() {
                                message.push_str(&format!("；{}", outcome.warnings.join("；")));
                            }
                            message
                        }
                        Err(e) => format!("无法读取恢复记录：{e}；原件保留；本次未执行新调光"),
                    };
                    if let Some(dir) = state(|s| s.opts.dir.clone()) {
                        match pending_ddc_recovery(&dir) {
                            Ok(true) => message.push_str("；逐屏物理电源恢复记录已保留"),
                            Ok(false) => {}
                            Err(error) => message.push_str(&format!("；{error}")),
                        }
                    }
                    feedback(message);
                    refresh(false);
                    finish_exit();
                    continue;
                }
                if matches!(op, Operation::Quit) {
                    let ending_session = state(|s| {
                        if s.ending_session {
                            s.hardware_done = true;
                        } else {
                            s.exiting = false;
                        }
                        s.ending_session
                    })
                    .unwrap_or(false);
                    if ending_session {
                        let _ = overlay(false, false);
                        finish_exit();
                        continue;
                    }
                    show_settings();
                }
                if matches!(op, Operation::Dark | Operation::Light | Operation::Measure) {
                    let hdr_changed = result
                        .as_ref()
                        .is_ok_and(|out| out.changes.iter().any(|c| c.kind == Kind::Hdr));
                    let until = GetTickCount64().saturating_add(HDR_TOGGLE_SETTLE_MS);
                    state(|s| {
                        if s.saved.hdr_off || s.dark_hdr_off || hdr_changed {
                            s.hdr_toggle_until_tick = s.hdr_toggle_until_tick.max(until);
                        }
                        if matches!(op, Operation::Light) && !pending {
                            s.dark_hdr_off = false;
                        }
                    });
                }
                match result {
                    Err(e) => {
                        let _ = overlay(false, false);
                        state(|s| {
                            s.desired = false;
                            s.phase = if pending { "recovery_failed" } else { "light" };
                        });
                        feedback(e);
                    }
                    Ok(out) => {
                        if out.superseded {
                            continue;
                        }
                        if matches!(op, Operation::Dark) {
                            state(|s| s.phase = "dark");
                        } else {
                            state(|s| {
                                s.phase = if pending { "recovery_failed" } else { "light" };
                                s.desired = false;
                            });
                        }
                        let message = if matches!(op, Operation::Measure) {
                            if out.channels > 0
                                && !pending
                                && out
                                    .changes
                                    .iter()
                                    .all(|change| matches!(change.result, Ok(true)))
                            {
                                // Preserve the full readiness contract. Write latency is
                                // reported separately and never substitutes for read-back.
                                let measured = out.elapsed_ms.min(500);
                                state(|s| s.draft.delay_ms = measured);
                                save_draft();
                                let simulated = state(|s| s.opts.test).unwrap_or(false);
                                format!(
                                    "检测完成：调光 {} ms（写入 {} ms），已恢复{}",
                                    out.elapsed_ms,
                                    out.write_ms,
                                    if simulated {
                                        "；模拟结果仅用于交互验证"
                                    } else {
                                        ""
                                    }
                                )
                            } else {
                                "检测未全部完成或没有可用调光通道；未修改延迟".into()
                            }
                        } else if matches!(op, Operation::Dark) {
                            format!("模拟熄屏中 · {} 个硬件通道", out.channels)
                        } else if pending {
                            "部分设备尚未恢复；恢复记录已保留，可再次亮屏或退出重试".into()
                        } else {
                            "屏幕已恢复".into()
                        };
                        feedback(if out.warnings.is_empty() {
                            message
                        } else {
                            format!("{message}；{}", out.warnings.join("；"))
                        });
                    }
                }
                let (owner, dark) = state(|s| (s.owner, s.desired)).unwrap();
                tray(NIM_MODIFY, owner, dark);
                refresh(false);
                if matches!(op, Operation::Light) && !pending {
                    flush_pending_brightness();
                    request_display_snapshot();
                    pump_vcp_prefetch();
                } else {
                    flush_pending_snapshot_refresh();
                }
            }
        }
    }
    publish();
}
pub(crate) fn tray_guid() -> windows::core::GUID {
    let mut hash = DefaultHasher::new();
    std::env::current_exe().ok().hash(&mut hash);
    let key = state(|s| s.opts.key.clone()).unwrap_or_default();
    key.hash(&mut hash);
    windows::core::GUID::from_u128(0x8c67d319_53d8_4b41_0000_000000000000 | hash.finish() as u128)
}
unsafe fn tray(operation: NOTIFY_ICON_MESSAGE, owner: HWND, dark: bool) -> bool {
    if state(|s| s.opts.simulate_cli_server).unwrap_or(false) {
        return true;
    }
    let test_dir = state(|s| s.opts.test.then(|| s.opts.dir.clone())).flatten();
    let taskbar_dark = theme::shell_dark(test_dir.as_deref());
    let skip_shell_registration =
        state(|s| s.opts.test && std::env::var_os(TEST_NO_SHELL_TRAY).is_some()).unwrap_or(false);
    if skip_shell_registration {
        state(|s| match operation {
            NIM_ADD | NIM_MODIFY => {
                s.tray_registered = true;
                s.last_shell_dark = Some(taskbar_dark);
            }
            NIM_DELETE => {
                s.tray_registered = false;
            }
            _ => {}
        });
        if let Some(dir) = test_dir {
            let _ = storage::atomic_json(
                &dir.join("tray.json"),
                &serde_json::json!({
                    "success": false,
                    "skipped": true,
                    "operation": operation.0,
                    "owner": owner.0 as usize,
                    "id": TRAY_ICON_ID
                }),
            );
        }
        return true;
    }
    let guid = tray_guid();
    let style = state(|s| s.saved.tray_icon).unwrap_or_default();
    let dpi = if owner.0.is_null() {
        96
    } else {
        GetDpiForWindow(owner).max(96)
    };
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: owner,
        uID: TRAY_ICON_ID,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_GUID,
        guidItem: guid,
        uCallbackMessage: WM_TRAY,
        hIcon: tray_popup::notification_icon(style, taskbar_dark, dpi),
        ..Default::default()
    };
    let status = if dark { "模拟熄屏中" } else { "就绪" };
    let label = wide(&if state(|s| s.opts.test).unwrap_or(false) {
        format!("ShyDisplay · 测试 PID {} · {status}", std::process::id())
    } else {
        format!("ShyDisplay · {status}")
    });
    let n = label.len().min(data.szTip.len() - 1);
    data.szTip[..n].copy_from_slice(&label[..n]);
    SetLastError(WIN32_ERROR(0));
    let mut success = Shell_NotifyIconW(operation, &data).as_bool();
    if !success && operation == NIM_ADD {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        SetLastError(WIN32_ERROR(0));
        success = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
    }
    if operation == NIM_ADD {
        let version4 = if success {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
        } else {
            false
        };
        state(|s| {
            s.tray_registered = success;
            if success {
                s.last_shell_dark = Some(taskbar_dark);
            }
            s.tray_v4 = version4;
            s.tray_click = TrayClick::default();
        });
    } else if operation == NIM_MODIFY && success {
        state(|s| s.last_shell_dark = Some(taskbar_dark));
    } else if operation == NIM_DELETE {
        state(|s| s.tray_registered = false);
    }
    if let Some(dir) = test_dir {
        let _ = storage::atomic_json(
            &dir.join("tray.json"),
            &serde_json::json!({"success":success,"operation":operation.0,"guid":format!("{guid:?}"),"owner":owner.0 as usize,"id":1}),
        );
    }
    // Explorer can legitimately reject a cleanup delete after the icon has
    // already disappeared. Keep that teardown result out of the startup
    // diagnostic file so the UI replay only reports registration/update
    // failures.
    if !success && matches!(operation, NIM_ADD | NIM_MODIFY) {
        if let Some(dir) = state(|s| s.opts.dir.clone()) {
            let _ = storage::atomic_json(
                &dir.join("tray-error.json"),
                &serde_json::json!({"operation":operation.0,"last_error":GetLastError().0,"owner":owner.0 as usize,"icon":data.hIcon.0 as usize}),
            );
        }
    }
    success
}
unsafe fn menu(owner: HWND) {
    if state(|s| s.exiting || !s.import_editor.0.is_null()).unwrap_or(true) {
        show_settings();
        return;
    }
    cancel_capture();
    let (cfg, dark) =
        state(|s| (s.saved.clone(), toggle_should_restore(s.desired, s.phase))).unwrap();
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let append = |menu: HMENU, id, text: &str, flags| {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wide(text).as_ptr()));
    };
    append(
        menu,
        CMD_TOGGLE,
        if dark {
            t("恢复模拟熄屏", "Restore screens")
        } else {
            t("模拟熄屏", "Dim screens")
        },
        MF_STRING,
    );
    append(
        menu,
        CMD_PHYSICAL,
        t("物理熄屏（全部屏幕）", "Physical power off (all)"),
        MF_STRING,
    );
    append(
        menu,
        CMD_BRIGHTNESS_UP,
        t("亮度提高 5%", "Brightness +5%"),
        MF_STRING,
    );
    append(
        menu,
        CMD_BRIGHTNESS_DOWN,
        t("亮度降低 5%", "Brightness -5%"),
        MF_STRING,
    );
    append(
        menu,
        CMD_BRIGHTNESS_CYCLE,
        t("亮度循环档位", "Cycle brightness"),
        MF_STRING,
    );
    append(
        menu,
        CMD_PRESETS,
        t("选择亮度预设", "Brightness presets"),
        MF_STRING,
    );
    append(menu, CMD_SETTINGS, t("设置面板", "Settings"), MF_STRING);
    let mut children = Vec::new();
    for (title, base, labels, selected) in [
        (
            t("光标策略", "Cursor while dim"),
            CMD_CURSOR,
            vec![
                t("远控保留，其余隐藏", "Keep in remote"),
                t("始终隐藏", "Always hide"),
                t("始终保留", "Always keep"),
            ],
            match cfg.cursor_mode {
                CursorMode::Auto => 0,
                CursorMode::Hide => 1,
                CursorMode::Keep => 2,
            },
        ),
        (
            t("模拟熄屏顺序", "Dim sequence"),
            CMD_ORDER,
            vec![
                t("先黑后熄", "Black first"),
                t("先熄后黑", "Dim first"),
                t("淡入并行", "Fade parallel"),
            ],
            match cfg.dim_order {
                DimOrder::BlackFirst => 0,
                DimOrder::DimFirst => 1,
                DimOrder::Fade => 2,
            },
        ),
    ] {
        if let Ok(sub) = CreatePopupMenu() {
            for (i, label) in labels.into_iter().enumerate() {
                append(
                    sub,
                    base + i,
                    label,
                    MF_STRING
                        | if i == selected {
                            MF_CHECKED
                        } else {
                            MF_UNCHECKED
                        },
                );
            }
            if AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(wide(title).as_ptr())).is_ok() {
                children.push(sub);
            } else {
                let _ = DestroyMenu(sub);
            }
        }
    }
    append(
        menu,
        CMD_DIAGNOSTICS,
        t("逐屏能力诊断", "Display diagnostics"),
        MF_STRING,
    );
    append(
        menu,
        CMD_CHECK_UPDATES,
        t("检查更新", "Check for updates"),
        MF_STRING,
    );
    append(menu, CMD_ABOUT, t("关于", "About"), MF_STRING);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    append(menu, CMD_EXIT, t("恢复并退出", "Restore & exit"), MF_STRING);
    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(owner);
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        owner,
        None,
    )
    .0 as usize;
    let _ = DestroyMenu(menu);
    let _ = PostMessageW(owner, WM_NULL, WPARAM(0), LPARAM(0));
    execute(command);
}
unsafe fn execute(command: usize) {
    if state(|s| s.exiting || !s.import_editor.0.is_null()).unwrap_or(true) {
        return;
    }
    match command {
        CMD_TOGGLE => toggle(),
        CMD_PHYSICAL => request_physical(None),
        CMD_BRIGHTNESS_UP => request_tray_brightness_step(5),
        CMD_BRIGHTNESS_DOWN => request_tray_brightness_step(-5),
        CMD_BRIGHTNESS_CYCLE => request_tray_brightness_cycle(),
        CMD_PRESETS => show_tray_presets(state(|s| s.owner).unwrap_or_default()),
        CMD_SETTINGS => show_settings(),
        CMD_DIAGNOSTICS => show_diagnostics(),
        CMD_CHECK_UPDATES => start_update_check(true),
        CMD_ABOUT => about(),
        CMD_EXIT => begin_exit(),
        CMD_CURSOR..=1102 => {
            state(|s| {
                s.draft.cursor_mode = match command - CMD_CURSOR {
                    0 => CursorMode::Auto,
                    1 => CursorMode::Hide,
                    _ => CursorMode::Keep,
                }
            });
            refresh(false);
            save_draft();
        }
        CMD_ORDER..=1202 => {
            state(|s| {
                s.draft.dim_order = match command - CMD_ORDER {
                    0 => DimOrder::BlackFirst,
                    1 => DimOrder::DimFirst,
                    _ => DimOrder::Fade,
                }
            });
            refresh(false);
            save_draft();
        }
        _ => {}
    }
}
unsafe fn monitor_interface_changed(event: WPARAM, data: LPARAM) -> bool {
    if !matches!(event.0 as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) || data.0 == 0 {
        return false;
    }
    let header = &*(data.0 as *const DEV_BROADCAST_HDR);
    if header.dbch_devicetype != DBT_DEVTYP_DEVICEINTERFACE
        || (header.dbch_size as usize) < size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>()
    {
        return false;
    }
    let interface = &*(data.0 as *const DEV_BROADCAST_DEVICEINTERFACE_W);
    interface.dbcc_classguid == GUID_DEVINTERFACE_MONITOR
}

unsafe extern "system" fn simulated_cli_controller(
    h: HWND,
    m: u32,
    wparam: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match m {
        WM_COPYDATA | WM_LOCAL_CLI | WM_REPORT | WM_CLOSE => controller(h, m, wparam, l),
        _ => DefWindowProcW(h, m, wparam, l),
    }
}

unsafe fn execute_automation_action(action: AutomationAction) {
    match action {
        AutomationAction::SimulatedDark
            if state(|s| !s.desired && s.phase == "light").unwrap_or(false) =>
        {
            request(Operation::Dark, false);
        }
        AutomationAction::SimulatedLight
            if state(|s| toggle_should_restore(s.desired, s.phase)).unwrap_or(false) =>
        {
            request(Operation::Light, false);
        }
        AutomationAction::SetBrightness(values) => request_scheduled_brightness_map(values),
        AutomationAction::ApplyPreset(id) => request_automation_preset(&id),
        AutomationAction::SetSystemTheme(target) => {
            request_system_theme(target, SystemThemeSource::Schedule)
        }
        AutomationAction::PhysicalOff => request_scheduled_power(PhysicalPower::Off),
        AutomationAction::PhysicalOn => request_scheduled_power(PhysicalPower::On),
        AutomationAction::Sequence(steps) => {
            for step in steps {
                execute_automation_action(step);
            }
        }
        AutomationAction::SimulatedDark | AutomationAction::SimulatedLight => {}
    }
}

fn automation_action_allowed(s: &App, action: &AutomationAction) -> bool {
    let can_adjust = s.phase == "light"
        && s.active_profile.is_none()
        && !s.profile_recovery_pending
        && !s.idle.blocks_brightness();
    let can_physical_base = physical_request_available(s)
        && (s.opts.test || (!s.opts.isolated && s.opts.restrict_id.is_none()));
    match action {
        AutomationAction::SetBrightness(_) | AutomationAction::ApplyPreset(_) => can_adjust,
        AutomationAction::PhysicalOff => can_adjust && can_physical_base,
        AutomationAction::PhysicalOn => {
            matches!(s.phase, "light" | "recovery_failed") && can_physical_base
        }
        AutomationAction::SetSystemTheme(_) => s.system_theme_pending.is_none(),
        AutomationAction::SimulatedDark | AutomationAction::SimulatedLight => true,
        AutomationAction::Sequence(steps) => {
            steps.iter().all(|step| automation_action_allowed(s, step))
        }
    }
}

unsafe extern "system" fn controller(h: HWND, m: u32, wparam: WPARAM, l: LPARAM) -> LRESULT {
    if state(|s| s.taskbar != 0 && s.taskbar == m).unwrap_or(false) {
        let dark = state(|s| s.desired).unwrap_or(false);
        tray(NIM_ADD, h, dark);
        return LRESULT(0);
    }
    match m {
        tray_wheel::MESSAGE => {
            let over = tray_wheel::over_icon(h, l);
            let delta = state(|s| {
                let units = s
                    .tray_wheel_steps
                    .accept(over, wparam.0 as i16, GetTickCount64());
                let direction = if s.saved.tray_wheel_reverse { -1 } else { 1 };
                (units * s.saved.tray_wheel_step as i32 * direction).clamp(-100, 100)
            })
            .unwrap_or(0);
            if delta != 0 {
                on_wheel_step(delta, true);
            }
            LRESULT(0)
        }
        WM_COPYDATA => LRESULT(isize::from(if local_transport::is_command(l) {
            queue_local_command(h, wparam, l)
        } else {
            receive_brightness(l)
        })),
        WM_LOCAL_CLI => {
            run_queued_local_command(h);
            LRESULT(0)
        }
        value if value == WM_APP + 33 && state(|s| s.opts.test).unwrap_or(false) => {
            match wparam.0 {
                1 => show_brightness_osd_content(osd::OsdContent::brightness(
                    "屏幕亮度",
                    72,
                    "HDR · 260 nit",
                )),
                2 => show_screen_off_guide(guide_dialog::GuideKind::Simulated, None, true),
                3 => show_screen_off_guide(guide_dialog::GuideKind::Physical, None, true),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
            refresh_system_theme();
            publish();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if let Some((owner, desired)) = state(|s| {
                (s.tray_registered && !s.exiting && !s.owner.0.is_null())
                    .then_some((s.owner, s.desired))
            })
            .flatten()
            {
                tray(NIM_MODIFY, owner, desired);
            }
            LRESULT(0)
        }
        WM_SHOW => {
            show_settings();
            LRESULT(0)
        }
        WM_DISPLAY_SELECTION => {
            let picker = HWND(l.0 as *mut _);
            if state(|s| s.display_picker == picker).unwrap_or(false) {
                if wparam.0 == 0 {
                    if let Some(selection) = crate::display_picker::selection(picker) {
                        if let Some((mut cfg, scope)) =
                            state(|s| (s.draft.clone(), s.display_scope))
                        {
                            match scope {
                                DisplayScope::Simulated => cfg.selected_displays = selection,
                                DisplayScope::Physical => {
                                    cfg.physical_selected_displays = selection
                                }
                                DisplayScope::BrightnessKeys => {
                                    cfg.brightness_hotkeys.selected_displays = selection;
                                }
                            }
                            match cfg.validate() {
                                Ok(()) => {
                                    state(|s| s.draft = cfg);
                                    refresh(false);
                                    save_draft();
                                }
                                Err(error) => feedback(error),
                            }
                        }
                    }
                    crate::display_picker::close(picker);
                }
                state(|s| s.display_picker = HWND::default());
                sync_desktop_mouse();
            }
            LRESULT(0)
        }
        WM_TRAY_BRIGHTNESS => {
            if wparam.0 != 0 {
                flush_pending_brightness_now();
            } else {
                flush_pending_brightness();
            }
            LRESULT(0)
        }
        WM_TRAY_LINK => {
            refresh(false);
            save_draft();
            LRESULT(0)
        }
        WM_UDP_REQUEST => {
            handle_udp_request(l);
            LRESULT(0)
        }
        WM_TRAY_ACTION => {
            let popup = HWND(l.0 as *mut _);
            if state(|s| s.tray_popup != popup || s.exiting).unwrap_or(true) {
                return LRESULT(0);
            }
            match wparam.0 as i32 {
                tray_popup::AUTOMATION => {
                    toggle_automation_enabled();
                }
                tray_popup::TOGGLE => {
                    tray_popup::close(popup);
                    toggle();
                }
                tray_popup::PHYSICAL => {
                    tray_popup::close(popup);
                    request_physical(None);
                }
                tray_popup::SETTINGS => {
                    tray_popup::close(popup);
                    show_settings();
                }
                tray_popup::SYSTEM_THEME => toggle_system_theme(),
                tray_popup::VCP_PANEL => {
                    tray_popup::close(popup);
                    show_settings();
                    show_vcp_editor();
                }
                tray_popup::SDR_PANEL => {
                    tray_popup::close(popup);
                    show_settings();
                    show_sdr_editor();
                }
                tray_popup::HDR_TOGGLE => {
                    let enable = !state(|s| hdr_summary(&s.hdr_states).1).unwrap_or(false);
                    request_hdr_toggle(None, enable);
                }
                tray_popup::GAMMA_TOGGLE => {
                    let toggled = state(|s| {
                        s.draft.gamma_dim.enabled = !s.draft.gamma_dim.enabled;
                        if s.draft.gamma_dim.enabled && s.draft.gamma_dim.dim_percent == 0 {
                            s.draft.gamma_dim.dim_percent = 25;
                        }
                        s.draft.gamma_dim.enabled
                    });
                    if let Some(enabled) = toggled {
                        tray_popup::set_gamma_dim_enabled(popup, enabled);
                        refresh(false);
                        save_draft();
                    }
                }
                action => {
                    if let Some(id) = tray_popup::preset_id(popup, action) {
                        match state(|s| find_available_preset(&s.brightness_presets, &id).cloned())
                        {
                            Some(Ok(preset)) => request_manual_preset(&preset),
                            Some(Err(error)) => {
                                tray_popup::status(popup, &error);
                                feedback(error);
                            }
                            None => {}
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE if monitor_interface_changed(wparam, l) => {
            state(|s| {
                if let Some(active) = &s.property_activity {
                    active.binding.store(false, Ordering::Release);
                }
                if let Some((_, _, _, binding)) = &s.vcp_prefetch_active {
                    binding.store(false, Ordering::Release);
                }
            });
            let _ = PostMessageW(h, WM_MONITOR_TOPOLOGY, WPARAM(0), LPARAM(0));
            LRESULT(1)
        }
        WM_DISPLAYCHANGE | WM_MONITOR_TOPOLOGY => {
            close_display_ids();
            let now = GetTickCount64();
            let (panel, vcp_editor, sdr_editor, import_editor, own_hdr_toggle) = state(|s| {
                let own_hdr_toggle = s.in_own_hdr_toggle(now);
                pause_automation(s);
                s.automation_resume_at = s.automation_resume_at.max(now + 1200);
                if s.saved.restore_brightness_on_reconnect && !own_hdr_toggle {
                    s.brightness_reapply = Some(BrightnessReapply::DisplayEvent);
                }
                if let Some(active) = &s.property_activity {
                    active.binding.store(false, Ordering::Release);
                }
                s.invalidate_display_snapshot();
                (
                    s.settings,
                    s.vcp_editor,
                    s.sdr_editor,
                    s.import_editor,
                    own_hdr_toggle,
                )
            })
            .unwrap_or_default();
            if IsWindow(vcp_editor).as_bool() {
                vcp_editor::invalidate(vcp_editor);
            }
            import_editor::invalidate(import_editor);
            p::set_display_readings(panel, vec![], "显示器连接已变化，请刷新亮度", false);
            match sog::native::displays() {
                Ok(displays) => {
                    state(|s| s.displays = displays);
                    request_display_snapshot();
                }
                Err(error) => {
                    if !own_hdr_toggle {
                        state(|s| s.displays.clear());
                        feedback(error);
                    }
                }
            }
            if IsWindow(sdr_editor).as_bool() {
                let connected = state(|s| sdr_editor::still_connected(sdr_editor, &s.displays))
                    .unwrap_or(false);
                if connected {
                    sdr_editor::refresh(sdr_editor);
                } else {
                    sdr_editor::invalidate(sdr_editor);
                }
            }
            let overlay_handles = state(|s| s.overlays.clone()).unwrap_or_default();
            if !overlay_handles.is_empty() {
                let (alpha, test) =
                    state(|s| (s.fade.max(26), s.opts.test)).unwrap_or((255, false));
                match current_overlay_rectangles().and_then(|rects| {
                    let (new_overlays, all_excluded) = create_overlay_set(&rects, alpha, test)?;
                    reveal_overlays(&new_overlays, test);
                    destroy_overlays(&overlay_handles);
                    state(|s| {
                        s.overlays = new_overlays;
                        s.overlay_capture_excluded = all_excluded;
                    });
                    if state(|s| s.cursor_hidden && has_uncovered_display(&s.displays, &rects))
                        .unwrap_or(false)
                    {
                        if !test {
                            sog::native::set_cursor_hidden(false)?;
                        }
                        state(|s| s.cursor_hidden = false);
                    }
                    Ok(())
                }) {
                    Ok(()) => {}
                    Err(error) => {
                        if !own_hdr_toggle {
                            feedback(error);
                            request(Operation::Light, false);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            let event = wparam.0 as u32;
            if matches!(
                event,
                WTS_SESSION_LOCK
                    | WTS_SESSION_LOGOFF
                    | WTS_CONSOLE_DISCONNECT
                    | WTS_REMOTE_DISCONNECT
            ) {
                close_display_ids();
                state(|s| {
                    s.session_locked = Some(true);
                    pause_automation(s);
                });
            } else if matches!(
                event,
                WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT
            ) {
                let locked = if event == WTS_SESSION_UNLOCK {
                    Some(false)
                } else {
                    idle_environment::session_locked()
                };
                state(|s| {
                    s.session_locked = locked;
                    s.profile_reconcile = true;
                    s.automation_resume_at = s.automation_resume_at.max(GetTickCount64() + 1200);
                });
                if event == WTS_REMOTE_CONNECT
                    && state(|s| !s.overlays.is_empty() && !s.overlay_capture_excluded)
                        .unwrap_or(false)
                {
                    feedback("检测到远程桌面连接，已自动亮屏以避免黑窗遮挡远控画面");
                    request(Operation::Light, false);
                }
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMSUSPEND {
                close_display_ids();
            }
            match wparam.0 as u32 {
                PBT_APMSUSPEND => {
                    state(|s| {
                        s.system_suspended = true;
                        pause_automation(s);
                    });
                }
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                    state(|s| {
                        s.system_suspended = false;
                        s.automation_resume_at =
                            s.automation_resume_at.max(GetTickCount64() + 1500);
                        s.profile_reconcile = true;
                        if s.saved.restore_brightness_on_resume {
                            s.brightness_reapply = Some(BrightnessReapply::DisplayEvent);
                        }
                    });
                    schedule_wake_snapshot_refresh();
                }
                PBT_POWERSETTINGCHANGE if l.0 != 0 => {
                    let setting = &*(l.0 as *const POWERBROADCAST_SETTING);
                    if setting.PowerSetting == GUID_SESSION_DISPLAY_STATUS
                        && setting.DataLength >= size_of::<u32>() as u32
                    {
                        let status = u32::from_ne_bytes(std::ptr::read_unaligned(
                            setting.Data.as_ptr() as *const [u8; 4],
                        ));
                        let should_refresh = state(|s| {
                            let prev = s.display_power_status.replace(status);
                            should_refresh_on_display_power_status(prev, status)
                        })
                        .unwrap_or(false);
                        if should_refresh {
                            schedule_wake_snapshot_refresh();
                        }
                    }
                }
                _ => {}
            }
            LRESULT(1)
        }
        WM_PANEL => {
            panel_command(wparam, HWND(l.0 as *mut _));
            LRESULT(0)
        }
        WM_PANEL_BRIGHTNESS => {
            if wparam.0 <= 100 {
                request_brightness(HWND(l.0 as *mut _), Some(wparam.0 as u32));
            }
            LRESULT(0)
        }
        WM_CAPTURE_KEY => {
            capture_key(wparam.0 as u32, Some(l.0 as u32));
            LRESULT(0)
        }
        WM_CAPTURE_FOCUS => {
            let target = wparam.0 as i32;
            let should_focus =
                state(|s| s.capture && s.capture_target == target && !s.exiting).unwrap_or(false);
            if should_focus {
                let settings = state(|s| s.settings).unwrap_or_default();
                let control = p::control(settings, target);
                if IsWindow(control).as_bool() {
                    let _ = SetFocus(control);
                }
            }
            LRESULT(0)
        }
        WM_RELEASE_HOOK => {
            if !state(|s| s.capture).unwrap_or(false) {
                stop_hook();
                sync_desktop_mouse();
            }
            LRESULT(0)
        }
        WM_CANCEL_CAPTURE => {
            if wparam.0 == 0 || state(|s| s.capture_target as usize == wparam.0).unwrap_or(false) {
                cancel_capture();
            }
            LRESULT(0)
        }
        WM_REPORT => {
            receive_reports();
            LRESULT(0)
        }
        WM_DESKTOP_TOGGLE => {
            let editor = state(|s| s.vcp_hotkey_editor).unwrap_or_default();
            if IsWindow(editor).as_bool() && GetForegroundWindow() == editor {
                return LRESULT(0);
            }
            if state(|s| {
                (s.saved.hotkey.is_mouse() || s.saved.desktop_trigger_enabled)
                    && s.mouse_token == wparam.0
                    && s.ready
                    && !s.exiting
                    && !s.capture
                    && s.phase != "measuring"
                    && (GetTickCount64() as u32).wrapping_sub(l.0 as u32) <= 500
            })
            .unwrap_or(false)
            {
                toggle();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            execute(wparam.0 & 0xffff);
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            let event = l.0 as u32;
            let editor = state(|s| s.vcp_hotkey_editor).unwrap_or_default();
            if IsWindow(editor).as_bool() && GetForegroundWindow() == editor {
                vcp_hotkey_editor::capture_registered(editor, hotkey_from_event(event));
                return LRESULT(0);
            }
            if DISPLAY_ACTION_HOTKEY_IDS.contains(&id) {
                dispatch_display_hotkey(id, event);
                return LRESULT(0);
            }
            if dispatch_brightness_hotkey(id, event) {
                return LRESULT(0);
            }
            let physical = state(|s| {
                let key = s.saved.physical_hotkey?;
                if s.capture || s.physical_hotkey_id != wparam.0 as i32 {
                    return None;
                }
                trigger_press(
                    &mut s.first_physical,
                    s.saved.physical_double_click,
                    GetTickCount64() as u32,
                    GetDoubleClickTime(),
                )
                .then_some(key)
            })
            .flatten();
            if let Some(key) = physical {
                request_physical(Some(key));
            }
            if state(|s| !s.capture && s.hotkey_id == wparam.0 as i32).unwrap_or(false) {
                let now = GetTickCount64() as u32;
                let fire = state(|s| {
                    if s.saved.hotkey.is_mouse() {
                        return false;
                    }
                    trigger_press(
                        &mut s.first_hotkey,
                        s.saved.hotkey_double_click,
                        now,
                        GetDoubleClickTime(),
                    )
                })
                .unwrap_or(false);
                if fire {
                    toggle();
                }
            }
            LRESULT(0)
        }
        WM_TRAY => {
            if let Some(dir) = state(|s| {
                if s.opts.test {
                    Some(s.opts.dir.clone())
                } else {
                    None
                }
            })
            .flatten()
            {
                let _ = storage::atomic_json(
                    &dir.join("last-tray-event.json"),
                    &serde_json::json!({"event":l.0 as u32&0xffff,"wparam":wparam.0,"lparam":l.0}),
                );
                if l.0 as u32 & 0xffff != WM_MOUSEMOVE {
                    use std::io::Write;
                    if let Ok(mut file) = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(dir.join("tray-events.log"))
                    {
                        let _ = writeln!(
                            file,
                            "{} {} {}",
                            GetTickCount64(),
                            l.0 as u32 & 0xffff,
                            wparam.0
                        );
                    }
                }
            }
            let data = l.0 as u32;
            let event = data & 0xffff;
            let (version4, replay) = state(|s| {
                (
                    s.tray_v4,
                    s.opts.test && std::env::var_os(TEST_NO_SHELL_TRAY).is_some(),
                )
            })
            .unwrap_or_default();
            let version4 = version4 || (replay && data >> 16 != 0);
            let icon = if version4 {
                (data >> 16) as usize
            } else {
                wparam.0
            };
            // This controller registers a single icon by GUID. The numeric
            // ID can be zero when the shell identifies it by GUID.
            if icon != 0 && icon != TRAY_ICON_ID as usize {
                return LRESULT(0);
            }
            if event == WM_CONTEXTMENU || (!version4 && event == WM_RBUTTONUP) {
                tray_popup::close(state(|s| s.tray_popup).unwrap_or_default());
                menu(h);
            } else {
                let activate = if version4 {
                    state(|s| {
                        s.tray_click.activate(
                            event,
                            if InSendMessage().as_bool() {
                                GetTickCount64() as u32
                            } else {
                                GetMessageTime() as u32
                            },
                            GetDoubleClickTime(),
                        )
                    })
                    .unwrap_or(false)
                } else {
                    event == WM_LBUTTONUP
                };
                if activate {
                    show_tray_popup(true);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            begin_exit();
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                state(|s| s.ending_session = true);
                begin_exit();
                let start = GetTickCount64();
                while GetTickCount64() - start < 4000 && !state(|s| s.hardware_done).unwrap_or(true)
                {
                    receive_reports();
                    thread::sleep(Duration::from_millis(10));
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_PHYSICAL => physical_timer(h),
                TIMER_TRAY_BRIGHTNESS => {
                    let _ = KillTimer(h, TIMER_TRAY_BRIGHTNESS);
                    flush_pending_brightness();
                }
                TIMER_PANEL_IDLE => {
                    let _ = KillTimer(h, TIMER_PANEL_IDLE);
                    release_idle_settings_panel();
                }
                TIMER_CLOCK => {
                    if state(|s| {
                        !s.opts.test
                            && !s.overlays.is_empty()
                            && !s.overlay_capture_excluded
                            && s.desired
                    })
                    .unwrap_or(false)
                        && sog::native::remote_active()
                    {
                        feedback("检测到远程桌面连接，已自动亮屏以避免黑窗遮挡远控画面");
                        request(Operation::Light, false);
                    }
                    try_apply_pending_update();
                    sync_foreground_profile();
                    let clock = local_minute();
                    sync_idle_brightness();
                    let tick = GetTickCount64();
                    restore_known_brightness(tick);
                    request_scheduled_system_theme(clock, tick);
                    poll_ambient_light(tick);
                    let action = state(|s| {
                        if !s.ready
                            || s.exiting
                            || s.capture
                            || s.saving
                            || !automation_session_ready(s, tick)
                            || s.physical_request.is_some()
                            || !matches!(s.phase, "light" | "dark" | "recovery_failed")
                        {
                            return None;
                        }
                        if s.saved.automation_rules_enabled {
                            let presets = s
                                .saved
                                .automation_interpolation_enabled
                                .then_some(s.brightness_presets.as_slice());
                            let rules = s.runtime_rules.displays.clone();
                            let decision = {
                                let mut sched = std::mem::take(&mut s.schedule);
                                let decision = sched
                                    .automation_tick_system_with_interpolation_when(
                                        clock,
                                        tick,
                                        &rules,
                                        presets,
                                        |action| automation_action_allowed(s, action),
                                    );
                                s.schedule = sched;
                                decision
                            };
                            match decision {
                                Some(AutomationDecision::Apply { action, .. }) => {
                                    if !s.schedule.has_interpolated_target() {
                                        return Some(action);
                                    }
                                    if let Some(dark) =
                                        s.schedule.tick(clock.date, clock.minute, tick, &s.saved)
                                    {
                                        // Continuous dimming must leave the existing on/off timer usable.
                                        s.schedule.invalidate_interpolated_target();
                                        return Some(if dark {
                                            AutomationAction::SimulatedDark
                                        } else {
                                            AutomationAction::SimulatedLight
                                        });
                                    }
                                    return Some(action);
                                }
                                Some(AutomationDecision::SkippedManualOverride { .. }) => {
                                    return None
                                }
                                _ => {}
                            }
                        }
                        s.schedule
                            .tick(clock.date, clock.minute, tick, &s.saved)
                            .map(|dark| {
                                if dark {
                                    AutomationAction::SimulatedDark
                                } else {
                                    AutomationAction::SimulatedLight
                                }
                            })
                    })
                    .flatten();
                    if let Some(action) = action {
                        execute_automation_action(action);
                    }
                }
                TIMER_FADE => {
                    if let Some((overlays, alpha)) = state(|s| {
                        s.fade = s.fade.saturating_add(26);
                        (s.overlays.clone(), s.fade)
                    }) {
                        for hwnd in overlays {
                            if !hwnd.0.is_null() {
                                let _ =
                                    SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                            }
                        }
                        if alpha == 255 {
                            let _ = KillTimer(h, TIMER_FADE);
                        }
                    }
                }
                TIMER_EDIT => {
                    let _ = KillTimer(h, TIMER_EDIT);
                    let id = state(|s| s.pending_edit).unwrap_or(0);
                    if id != 0 {
                        panel_command(
                            WPARAM(id as usize | ((EN_KILLFOCUS as usize) << 16)),
                            HWND::default(),
                        );
                    }
                }
                TIMER_SELFTEST
                    if state(|s| s.ready && !s.settings.0.is_null()).unwrap_or(false) =>
                {
                    let _ = KillTimer(h, TIMER_SELFTEST);
                    begin_exit();
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wparam, l),
    }
}
struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct MonitorNotification(HDEVNOTIFY);
impl Drop for MonitorNotification {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterDeviceNotification(self.0);
        }
    }
}

pub fn run() -> Result<(), String> {
    unsafe {
        let opts = Options::parse()?;
        if opts.simulate_local_cli {
            SetLastError(WIN32_ERROR(0));
            let mutex = CreateMutexW(
                None,
                false,
                PCWSTR(wide(&format!("Local\\ShyDisplay-{}", opts.key)).as_ptr()),
            )
            .map_err(|error| error.to_string())?;
            let busy = GetLastError() == ERROR_ALREADY_EXISTS;
            let _instance = Instance(mutex);
            if busy {
                return Err("该目录已有运行中的实例或模拟命令".into());
            }
            return run_local_command_simulation(&opts);
        }
        if !opts.local_flags.is_empty() {
            let class = wide(&format!("SOGController{}", opts.key));
            let target = FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null())
                .map_err(|_| "该数据目录没有运行中的 ShyDisplay 实例")?;
            let reply = local_transport::forward(target, &opts.local_flags, opts.test)?;
            return local_transport::print_reply(&reply);
        }
        if let Some(raw) = &opts.brightness_command {
            return forward_brightness(&opts, raw);
        }
        if let Some(command) = &opts.simulate_cli {
            SetLastError(WIN32_ERROR(0));
            let guard = CreateMutexW(
                None,
                false,
                PCWSTR(wide(&format!("Local\\ShyDisplay-{}", opts.key)).as_ptr()),
            )
            .map_err(|e| e.to_string())?;
            let busy = GetLastError() == ERROR_ALREADY_EXISTS;
            let _instance = Instance(guard);
            if busy {
                return Err("该目录已有运行中的实例或模拟命令".into());
            }
            return run_cli_simulation(&opts, command);
        }
        if opts.simulate_import {
            SetLastError(WIN32_ERROR(0));
            let handle = CreateMutexW(
                None,
                false,
                PCWSTR(wide(&format!("Local\\ShyDisplay-{}", opts.key)).as_ptr()),
            )
            .map_err(|error| error.to_string())?;
            let busy = GetLastError() == ERROR_ALREADY_EXISTS;
            let _instance = Instance(handle);
            if busy {
                return Err("该目录已有运行中的实例或模拟命令，请关闭后再导入".into());
            }
            return run_import_simulation(&opts);
        }
        if opts.simulate_sdr_white {
            return sdr_simulation::run(&opts.dir);
        }
        write_brightness_simulation(&opts);
        if opts.simulate_brightness {
            return run_brightness_simulation(&opts);
        }
        if opts.simulate_session {
            return run_simulated_session(&opts);
        }
        if opts.simulate_automation {
            return run_automation_simulation(&opts);
        }
        if opts.simulate_physical {
            return run_physical_simulation(&opts);
        }
        if opts.simulate_vcp {
            return run_vcp_simulation(&opts);
        }
        if opts.simulate_presets {
            return run_preset_simulation(&opts);
        }
        if opts.simulate_diagnostics {
            return run_diagnostics_simulation(&opts);
        }
        if opts.simulate_udp {
            let report = udp_server::run_loopback_simulation()?;
            return storage::atomic_json(&opts.dir.join("udp-simulation.json"), &report);
        }
        if opts.simulate_gamma {
            let report = gamma_dim::run_simulation(&opts.dir)?;
            return storage::atomic_json(&opts.dir.join("gamma-simulation.json"), &report);
        }
        if opts.simulate_ambient_light {
            let report = ambient_light::run_simulation()?;
            return storage::atomic_json(&opts.dir.join("ambient-light-simulation.json"), &report);
        }
        if opts.simulate_updater {
            let report = updater::simulate_updater_cycle(&opts.dir)?;
            return storage::atomic_json(&opts.dir.join("updater-simulation.json"), &report);
        }
        if let Some(old_exe) = opts.cleanup_old_exe.clone() {
            thread::spawn(move || updater::cleanup_old_exe(&old_exe));
        } else if !opts.test && !opts.isolated {
            if let Ok(exe) = std::env::current_exe() {
                let sibling_old = PathBuf::from(format!("{}.old", exe.display()));
                if sibling_old.exists() {
                    thread::spawn(move || updater::cleanup_old_exe(&sibling_old));
                }
            }
        }
        if let Some(executable) = &opts.simulate_profile {
            SetLastError(WIN32_ERROR(0));
            let mutex = CreateMutexW(
                None,
                false,
                PCWSTR(
                    wide(&format!(
                        "Local\\ScreenToggleProfileSimulation-{}",
                        opts.key
                    ))
                    .as_ptr(),
                ),
            )
            .map_err(|e| e.to_string())?;
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            let _instance = Instance(mutex);
            if existed {
                return Err("该目录已有应用亮度模拟在运行".into());
            }
            return run_profile_simulation(&opts, executable);
        }
        if let Some(path) = &opts.probe {
            let remote = sog::remote::detect();
            let os_build = sog::native::os_build_number();
            let pending_journals = diagnostics::inspect_pending_journals(&opts.dir);
            let mut native = match &opts.restrict_id {
                Some(id) => Native::restricted_to(vec![id.clone()])?,
                None => Native::new(false),
            };
            let (cfg, _) = load(&opts);
            native.configure_brightness(&cfg);
            let displays = sog::native::displays().unwrap_or_default();
            let result = native.probe();
            return storage::atomic_json(
                path,
                &match result {
                    Ok((inventory, reports)) => {
                        let diag = diagnostics::build_from_probe(
                            &displays, &inventory, &reports, &cfg, &opts.dir, os_build,
                        );
                        let mut capabilities = serde_json::Map::new();
                        for (id, report) in reports {
                            let report = match report {
                                Ok(report) => {
                                    let properties: Vec<_> = report
                                        .advertised
                                        .iter()
                                        .map(|feature| VcpProperty::from_code(feature.code))
                                        .collect();
                                    serde_json::json!({
                                        "ok": true,
                                        "properties": properties,
                                        "advertised": report.advertised,
                                        "readbacks": report.readbacks,
                                        "error": null,
                                    })
                                }
                                Err(error) => serde_json::json!({
                                    "ok": false,
                                    "properties": null,
                                    "advertised": null,
                                    "readbacks": null,
                                    "error": error,
                                }),
                            };
                            capabilities.insert(id, report);
                        }
                        serde_json::json!({
                            "read_only":true,
                            "app_version":updater::CURRENT_VERSION,
                            "os_build":os_build,
                            "remote":remote,
                            "pending_journals":pending_journals,
                            "inventory":inventory,
                            "vcp_capabilities":capabilities,
                            "diagnostics":diag,
                        })
                    }
                    Err(e) => serde_json::json!({
                        "read_only":true,
                        "app_version":updater::CURRENT_VERSION,
                        "os_build":os_build,
                        "remote":remote,
                        "pending_journals":pending_journals,
                        "error":e
                    }),
                },
            );
        }
        let class = format!("SOGController{}", opts.key);
        SetLastError(WIN32_ERROR(0));
        let handle = CreateMutexW(
            None,
            false,
            PCWSTR(wide(&format!("Local\\ShyDisplay-{}", opts.key)).as_ptr()),
        )
        .map_err(|e| e.to_string())?;
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        let _instance = Instance(handle);
        if existed {
            if opts.simulate_cli_server {
                return Err("该数据目录已有运行中的实例".into());
            }
            for _ in 0..40 {
                if let Ok(first) = FindWindowW(PCWSTR(wide(&class).as_ptr()), PCWSTR::null()) {
                    if !opts.silent {
                        let _ = PostMessageW(first, WM_SHOW, WPARAM(0), LPARAM(0));
                    }
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(50));
            }
            return Err("首个实例仍在初始化，请稍后重试".into());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if !InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        })
        .as_bool()
        {
            return Err("无法初始化 Windows 控件".into());
        }
        let controller_proc = if opts.simulate_cli_server {
            simulated_cli_controller
        } else {
            controller
        };
        register(&class, Some(controller_proc), HBRUSH::default())?;
        let owner = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(wide(&class).as_ptr()),
            w!("ShyDisplay 控制器"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            instance(),
            None,
        )
        .map_err(|e| e.to_string())?;
        let notification = if opts.test {
            None
        } else {
            let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                dbcc_classguid: GUID_DEVINTERFACE_MONITOR,
                ..Default::default()
            };
            RegisterDeviceNotificationW(
                HANDLE(owner.0),
                std::ptr::from_ref(&filter).cast(),
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
            .ok()
            .map(MonitorNotification)
        };
        let (mut cfg, warning) = load(&opts);
        if let Some(port_override) = opts.udp_override {
            cfg.udp_server.enabled = true;
            if let Some(port) = port_override {
                cfg.udp_server.port = port;
            }
        }
        let brightness_state = load_brightness_state(&opts);
        let (automation_rules, automation_warning) = match load_or_recover(&opts.dir) {
            Ok(loaded) => (
                loaded.rules,
                loaded.recovered_from.map(|path| {
                    format!(
                        "自动化规则已从损坏文件恢复，原文件已备份到 {}",
                        path.display()
                    )
                }),
            ),
            Err(error) => (Vec::new(), Some(format!("自动化规则未加载：{error}"))),
        };
        let (brightness_presets, preset_warning) = match load_presets(&opts.dir) {
            Ok(loaded) => (
                loaded.presets,
                loaded.recovered_from.map(|path| {
                    format!(
                        "亮度预设已从损坏文件恢复，原文件已备份到 {}",
                        path.display()
                    )
                }),
            ),
            Err(error) => (Vec::new(), Some(error)),
        };
        let runtime_rules = runtime_rules(&automation_rules, &brightness_presets);
        let (app_profiles, profile_warning) = match profile::load(&opts.dir) {
            Ok(profiles) => (profiles, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut message = warning
            .or(automation_warning)
            .or(preset_warning)
            .or(profile_warning)
            .unwrap_or_else(|| "正在启动…".into());
        if message == "正在启动…" {
            match pending_ddc_recovery(&opts.dir) {
                Ok(true) => message = "检测到待恢复的 DDC/CI 物理熄屏记录，可触发物理亮屏".into(),
                Ok(false) => {}
                Err(error) => message = error,
            }
        }
        let mut hotkey_registered = false;
        let mut physical_hotkey_registered = false;
        let mut brightness_hotkey_ids = [None; 4];
        let mut brightness_sequence_ids = Vec::new();
        let mut display_action_hotkey_registrations = Vec::new();
        if !opts.simulate_cli_server {
            match register_hotkey(owner, 1, cfg.hotkey) {
                Ok(()) => hotkey_registered = !cfg.hotkey.is_mouse(),
                Err(e) => message = e,
            }
            if let Some(key) = cfg.physical_hotkey {
                match register_hotkey(owner, 3, key) {
                    Ok(()) => physical_hotkey_registered = true,
                    Err(e) => message = format!("物理熄屏热键不可用：{e}"),
                }
            }
            for (slot, key) in cfg.brightness_hotkeys.keys.into_iter().enumerate() {
                if let Some(key) = key {
                    let id = brightness_registration(slot, None);
                    match register_hotkey(owner, id, key) {
                        Ok(()) => brightness_hotkey_ids[slot] = Some(id),
                        Err(error) => message = format!("调光快捷键不可用：{error}"),
                    }
                }
            }
            for (index, sequence) in cfg.brightness_hotkeys.sequences.iter().enumerate() {
                let id = brightness_sequence_registration(index);
                match register_hotkey(owner, id, sequence.key) {
                    Ok(()) => brightness_sequence_ids.push(Some(id)),
                    Err(error) => {
                        brightness_sequence_ids.push(None);
                        message = format!("组合调光快捷键不可用：{error}");
                    }
                }
            }
            if let Some(warning) = register_available_display_action_hotkeys(
                owner,
                display_action_hotkey_keys(&cfg, &brightness_presets),
                &mut display_action_hotkey_registrations,
            ) {
                message = warning;
            }
        }
        let (work_tx, work_rx) = mpsc::channel();
        let (save_tx, save_rx) = mpsc::channel();
        let (reports_tx, reports_rx) = mpsc::channel();
        let address = owner.0 as usize;
        let generation = Arc::new(AtomicU64::new(0));
        let worker_gen = generation.clone();
        let worker_opts = opts.clone();
        let saver_opts = opts.clone();
        let worker_reports = reports_tx.clone();
        let app_reports_tx = reports_tx.clone();
        let auto = cfg.autostart;
        let _ = i18n::set_language(cfg.language);
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        UI.with(|cell| {
            *cell.borrow_mut() = Some(App {
                owner,
                settings: HWND::default(),
                last_panel_page: if opts.test {
                    p::Page::Settings
                } else {
                    p::Page::Overview
                },
                tray_popup: HWND::default(),
                automation_editor: HWND::default(),
                preset_editor: HWND::default(),
                osd: HWND::default(),
                guide_dialog: HWND::default(),
                tray_open_pending: false,
                tray_contents: None,
                system_theme_pending: None,
                brightness_snapshot_pending: None,
                snapshot_refresh_pending: false,
                display_power_status: None,
                brightness_targets: Vec::new(),
                local_command: None,
                local_request: 0,
                display_revision: 0,
                about: HWND::default(),
                profile_editor: HWND::default(),
                display_editor: HWND::default(),
                display_ids: display_identify::Windows::default(),
                import_editor: HWND::default(),
                diagnostics_editor: HWND::default(),
                update_checking: false,
                update_installing: false,
                pending_staged_update: None,
                pending_import: None,
                vcp_editor: HWND::default(),
                vcp_cache: BTreeMap::new(),
                vcp_prefetch_queue: VecDeque::new(),
                vcp_prefetch_active: None,
                sdr_editor: HWND::default(),
                property_activity: None,
                hdr_states: Vec::new(),
                hdr_pending: false,
                vcp_hotkey_editor: HWND::default(),
                display_action_hotkey_registrations,
                display_action_hotkey_save: None,
                display_picker: HWND::default(),
                display_scope: DisplayScope::default(),
                overlays: Vec::new(),
                overlay_capture_excluded: true,
                displays: sog::native::displays().unwrap_or_default(),
                brightness_state,
                pending_brightness: None,
                automation_rules,
                runtime_rules,
                brightness_presets,
                app_profiles,
                active_profile: None,
                profile_reconcile: false,
                profile_recovery_pending: false,
                profile_retry_after_ms: 0,
                dark_selection: None,
                dark_hdr_off: false,
                hdr_toggle_until_tick: 0,
                cursor_hidden: false,
                presentation_trace: vec![],
                opts: opts.clone(),
                saved: cfg.clone(),
                draft: cfg.clone(),
                saving: false,
                reserved: None,
                hotkey_id: 1,
                hotkey_registered,
                physical_hotkey_id: 3,
                physical_hotkey_registered,
                brightness_hotkey_ids,
                brightness_sequence_ids,
                capture: false,
                capture_target: p::HOTKEY,
                hook: HHOOK::default(),
                mouse_capture_hook: HHOOK::default(),
                captured_down: 0,
                captured_mouse_down: 0,
                first_hotkey: None,
                first_physical: None,
                physical_request: None,
                desired: false,
                phase: "starting",
                ready: false,
                exiting: false,
                ending_session: false,
                hardware_done: false,
                pending_edit: 0,
                fade: 0,
                reports: reports_rx,
                reports_tx: app_reports_tx,
                work: work_tx,
                saves: save_tx,
                generation,
                schedule: Schedule::default(),
                theme_schedule: Schedule::default(),
                idle: IdleDimming::default(),
                media_probe: idle_environment::MediaProbe::default(),
                session_locked: if opts.test {
                    Some(false)
                } else {
                    idle_environment::session_locked()
                },
                system_suspended: false,
                automation_resume_at: 0,
                interpolated_brightness_generation: None,
                brightness_reapply: None,
                message,
                taskbar,
                tray_registered: false,
                last_shell_dark: None,
                tray_v4: false,
                tray_click: TrayClick::default(),
                tray_wheel: None,
                tray_wheel_steps: tray_wheel::Steps::default(),
                wheel_brightness_delta: 0,
                live_wheel_percent: None,
                live_wheel_updated_ms: 0,
                tray_brightness_last_submit_ms: 0,
                announce_brightness: false,
                desktop_mouse: None,
                mouse_token: 0,
                udp_server: None,
                gamma_dim_applied: GammaDimConfig::default(),
                ambient_controller: AmbientController::default(),
                ambient_last_poll_ms: 0,
                ambient_pending: false,
            })
        });
        let saver =
            thread::spawn(move || save_loop(save_rx, reports_tx, address, saver_opts, auto));
        if !tray(NIM_ADD, owner, false) {
            feedback("托盘图标创建失败，设置窗口保持可见");
            show_settings();
        }
        if !opts.simulate_cli_server {
            sync_tray_wheel();
            sync_udp_server();
            sync_gamma_dim();
            SetTimer(owner, TIMER_CLOCK, 1000, None);
        }
        let session_notifications =
            !opts.test && WTSRegisterSessionNotification(owner, NOTIFY_FOR_THIS_SESSION).is_ok();
        let display_power_notify = (!opts.test)
            .then(|| {
                RegisterPowerSettingNotification(
                    HANDLE(owner.0),
                    &GUID_SESSION_DISPLAY_STATUS,
                    REGISTER_NOTIFICATION_FLAGS(DEVICE_NOTIFY_WINDOW_HANDLE.0),
                )
                .ok()
            })
            .flatten();
        if opts.selftest {
            SetTimer(owner, TIMER_SELFTEST, 300, None);
        }
        if opts.selftest || !opts.silent {
            show_settings();
        }
        if (cfg.auto_check_updates || cfg.auto_install_updates) && !opts.isolated && !opts.test {
            start_update_check(false);
        }
        // Spawn the hardware worker right before entering GetMessageW so any
        // startup recovery `Report::Presentation` is pumped immediately instead
        // of timing out behind slow Shell/UI initialization.
        let hardware = thread::spawn(move || {
            if worker_opts.test {
                let backend = Sim::new(&worker_opts.dir);
                worker(
                    backend,
                    work_rx,
                    worker_reports,
                    address,
                    worker_opts,
                    worker_gen,
                );
            } else {
                let native = worker_opts
                    .restrict_id
                    .as_ref()
                    .map(|id| {
                        Native::restricted_to(vec![id.clone()])
                            .expect("validated device restriction")
                    })
                    .unwrap_or_else(|| Native::new(false))
                    .with_generation(Arc::clone(&worker_gen));
                worker(
                    native,
                    work_rx,
                    worker_reports,
                    address,
                    worker_opts,
                    worker_gen,
                );
            }
        });
        publish();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let import = state(|s| s.import_editor).unwrap_or_default();
            if IsWindow(import).as_bool() && IsDialogMessageW(import, &msg).as_bool() {
                continue;
            }
            let diagnostics_dlg = state(|s| s.diagnostics_editor).unwrap_or_default();
            if IsWindow(diagnostics_dlg).as_bool()
                && IsDialogMessageW(diagnostics_dlg, &msg).as_bool()
            {
                continue;
            }
            let picker = state(|s| s.display_picker).unwrap_or_default();
            if IsWindow(picker).as_bool() && IsDialogMessageW(picker, &msg).as_bool() {
                continue;
            }
            let about = state(|s| s.about).unwrap_or_default();
            if IsWindow(about).as_bool() && IsDialogMessageW(about, &msg).as_bool() {
                continue;
            }
            let profile_editor = state(|s| s.profile_editor).unwrap_or_default();
            if IsWindow(profile_editor).as_bool()
                && IsDialogMessageW(profile_editor, &msg).as_bool()
            {
                continue;
            }
            let automation_editor = state(|s| s.automation_editor).unwrap_or_default();
            let presets = state(|s| s.preset_editor).unwrap_or_default();
            if IsWindow(presets).as_bool() && IsDialogMessageW(presets, &msg).as_bool() {
                continue;
            }
            let calibration = state(|s| s.display_editor).unwrap_or_default();
            if IsWindow(calibration).as_bool() && IsDialogMessageW(calibration, &msg).as_bool() {
                continue;
            }
            let vcp = state(|s| s.vcp_editor).unwrap_or_default();
            if IsWindow(vcp).as_bool() && IsDialogMessageW(vcp, &msg).as_bool() {
                continue;
            }
            let sdr = state(|s| s.sdr_editor).unwrap_or_default();
            if IsWindow(sdr).as_bool() && IsDialogMessageW(sdr, &msg).as_bool() {
                continue;
            }
            let vcp_hotkeys = state(|s| s.vcp_hotkey_editor).unwrap_or_default();
            if IsWindow(vcp_hotkeys).as_bool()
                && (vcp_hotkey_editor::handle_key_message(vcp_hotkeys, &msg)
                    || IsDialogMessageW(vcp_hotkeys, &msg).as_bool())
            {
                continue;
            }
            if IsWindow(automation_editor).as_bool()
                && IsDialogMessageW(automation_editor, &msg).as_bool()
            {
                continue;
            }
            let settings = state(|s| s.settings).unwrap_or_default();
            let belongs = !settings.0.is_null()
                && (msg.hwnd == settings || IsChild(settings, msg.hwnd).as_bool());
            if belongs && matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                if capture_key(msg.wParam.0 as u32, None) {
                    continue;
                }
                if msg.wParam.0 == VK_ESCAPE.0 as usize {
                    cancel_capture();
                    continue;
                }
                if msg.wParam.0 == 0x41
                    && GetKeyState(VK_CONTROL.0 as i32) < 0
                    && p::is_edit(settings, msg.hwnd)
                {
                    SendMessageW(msg.hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
                    continue;
                }
                if msg.wParam.0 == VK_RETURN.0 as usize && p::is_edit(settings, msg.hwnd) {
                    let id = GetDlgCtrlID(msg.hwnd);
                    panel_command(
                        WPARAM(id as usize | ((EN_KILLFOCUS as usize) << 16)),
                        msg.hwnd,
                    );
                    continue;
                }
            }
            let before_focus = if belongs { GetFocus() } else { HWND::default() };
            if belongs && IsDialogMessageW(settings, &msg).as_bool() {
                // Only auto-scroll a focused control into view when keyboard
                // navigation (Tab/Arrows) actually moved focus. IsDialogMessageW
                // also dispatches and returns true for WM_MOUSEWHEEL, WM_MOUSEMOVE,
                // clicks, and PageUp/PageDown; calling ensure_focus there snapped
                // the scroll position back to any clicked toggle on every tick.
                if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    let after_focus = GetFocus();
                    if after_focus != before_focus && !after_focus.0.is_null() {
                        p::ensure_focus(settings);
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        close_display_ids();
        let import = state(|s| s.import_editor).unwrap_or_default();
        if IsWindow(import).as_bool() {
            let _ = DestroyWindow(import);
        }
        let diagnostics_dlg = state(|s| s.diagnostics_editor).unwrap_or_default();
        if IsWindow(diagnostics_dlg).as_bool() {
            let _ = DestroyWindow(diagnostics_dlg);
        }
        stop_hook();
        let _ = overlay(false, false);
        let popup = state(|s| s.tray_popup).unwrap_or_default();
        tray_popup::close(popup);
        let osd_hwnd = state(|s| s.osd).unwrap_or_default();
        osd::close(osd_hwnd);
        let profile_editor = state(|s| s.profile_editor).unwrap_or_default();
        if IsWindow(profile_editor).as_bool() {
            let _ = DestroyWindow(profile_editor);
        }
        let automation_editor = state(|s| s.automation_editor).unwrap_or_default();
        if IsWindow(automation_editor).as_bool() {
            let _ = DestroyWindow(automation_editor);
        }
        let presets = state(|s| s.preset_editor).unwrap_or_default();
        if IsWindow(presets).as_bool() {
            let _ = DestroyWindow(presets);
        }
        let calibration = state(|s| s.display_editor).unwrap_or_default();
        if IsWindow(calibration).as_bool() {
            let _ = DestroyWindow(calibration);
        }
        let vcp = state(|s| s.vcp_editor).unwrap_or_default();
        if IsWindow(vcp).as_bool() {
            vcp_editor::invalidate(vcp);
        }
        let sdr = state(|s| s.sdr_editor).unwrap_or_default();
        if IsWindow(sdr).as_bool() {
            sdr_editor::invalidate(sdr);
        }
        let vcp_hotkeys = state(|s| s.vcp_hotkey_editor).unwrap_or_default();
        if IsWindow(vcp_hotkeys).as_bool() {
            let _ = DestroyWindow(vcp_hotkeys);
        }
        let picker = state(|s| s.display_picker).unwrap_or_default();
        if IsWindow(picker).as_bool() {
            crate::display_picker::close(picker);
        }
        let about_hwnd = state(|s| s.about).unwrap_or_default();
        if IsWindow(about_hwnd).as_bool() {
            let _ = DestroyWindow(about_hwnd);
        }
        tray(NIM_DELETE, owner, false);
        if !opts.simulate_cli_server {
            for id in 1..=(4 + p::BRIGHTNESS_KEYS.len() as i32 * 2) {
                let _ = UnregisterHotKey(owner, id);
            }
            let sequence_ids = state(|s| s.brightness_sequence_ids.clone()).unwrap_or_default();
            for id in sequence_ids.into_iter().flatten() {
                let _ = UnregisterHotKey(owner, id);
            }
            let action_ids = state(|s| std::mem::take(&mut s.display_action_hotkey_registrations))
                .unwrap_or_default();
            for (_, id) in action_ids {
                let _ = UnregisterHotKey(owner, id);
            }
        }
        let _ = KillTimer(owner, TIMER_PANEL_IDLE);
        let h = state(|s| s.settings).unwrap_or_default();
        if !h.0.is_null() {
            let _ = DestroyWindow(h);
        }
        #[cfg(feature = "direct2d")]
        crate::d2d::shutdown();
        crate::antialias::shutdown();
        drop(notification);
        if let Some(handle) = display_power_notify {
            let _ = UnregisterPowerSettingNotification(handle);
        }
        if session_notifications {
            let _ = WTSUnRegisterSessionNotification(owner);
        }
        let _ = DestroyWindow(owner);
        UI.with(|cell| *cell.borrow_mut() = None);
        let _ = hardware.join();
        let _ = saver.join();
        Ok(())
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use sog::physical::PhysicalPath;

    #[test]
    fn physical_worker_route_uses_selected_ddc_backend_without_brightness_path() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("test-data-physical-worker-{}", std::process::id()));
        let mut backend = Sim::new(&dir);
        let id = backend.physical_devices[0].id.clone();
        let result = backend
            .apply_physical(
                &PhysicalCommand {
                    device_ids: vec![id],
                    path: PhysicalPath::DdcCiVcpD6,
                    power: PhysicalPower::Off,
                    off_mode: DdcOffMode::DpmsOff,
                },
                &|| true,
            )
            .unwrap();
        assert_eq!(result.requests.len(), 1);
        assert_eq!(result.requests[0].path, PhysicalPath::DdcCiVcpD6);
        assert!(result.requests[0].confirmed);
        assert!(result.requests[0].sent);
        assert!(!result.requests[0].reconnect_required);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn physical_recovery_file_switches_next_request_to_on() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "test-data-physical-recovery-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let id = simulation_devices()[0].id.clone();
        fs::write(
            dir.join("physical-recovery.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "path": "ddc_ci_vcp_d6",
                "power": "off",
                "device_ids": [id]
            }))
            .unwrap(),
        )
        .unwrap();
        let mut backend = Sim::new(&dir);
        let restored =
            dispatch_physical(&mut backend, &dir, None, DdcOffMode::PowerOff, &|| true).unwrap();
        assert!(matches!(restored, PhysicalDispatch::Ddc {
            power: PhysicalPower::On,
            recovery_remaining,
            journal_error: None,
            ..
        } if recovery_remaining.is_empty()));
        assert!(!pending_ddc_recovery(&dir).unwrap());
        fs::write(dir.join("physical-recovery.json"), "{\"version\":1}").unwrap();
        assert!(
            dispatch_physical(&mut backend, &dir, None, DdcOffMode::PowerOff, &|| true).is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tray_snapshot_and_percent_writes_keep_same_name_displays_independent() {
        struct DisplayFixture(Vec<Device>);
        impl Backend for DisplayFixture {
            fn scan(&mut self) -> Result<Inventory, String> {
                Ok(Inventory {
                    devices: self.0.clone(),
                    warnings: vec![],
                })
            }
            fn write(&mut self, id: &str, _: Kind, value: u32) -> Result<(), String> {
                if id == "other-ddc" {
                    return Err("模拟 DDC 写入失败".into());
                }
                self.0
                    .iter_mut()
                    .find(|device| device.id == id)
                    .unwrap()
                    .value = value;
                Ok(())
            }
            fn read(&mut self, id: &str, _: Kind) -> Result<u32, String> {
                Ok(self.0.iter().find(|device| device.id == id).unwrap().value)
            }
            fn cursor(&mut self, _: bool) -> Result<(), String> {
                panic!("tray brightness must not change the cursor");
            }
            fn remote_active(&self) -> bool {
                false
            }
        }
        let primary = Device {
            id: "target-ddc".into(),
            name: "同型号".into(),
            kind: Kind::External,
            access: BrightnessAccess::Dxva2,
            min: 20,
            value: 92,
            max: 200,
        };
        let other = Device {
            id: "other-ddc".into(),
            ..primary.clone()
        };
        let internal = Device {
            id: "internal-wmi".into(),
            kind: Kind::Internal,
            access: BrightnessAccess::Dxva2,
            min: 0,
            value: 48,
            max: 100,
            ..primary.clone()
        };
        let mut backend = DisplayFixture(vec![primary, other, internal]);
        let cfg = Config::default();
        let snapshot = brightness_inventory(&mut backend, &cfg).unwrap().inventory;
        assert_eq!(snapshot.devices.len(), 3);
        assert_eq!(
            BrightnessValue {
                min: snapshot.devices[0].min,
                max: snapshot.devices[0].max,
                value: snapshot.devices[0].value,
            }
            .percent(),
            40
        );

        let mut command = BrightnessCommand {
            device_ids: vec![snapshot.devices[0].id.clone()],
            property: "brightness".into(),
            action: BrightnessAction::SetPercent(25),
        };
        let result = apply_brightness_command(&mut backend, &cfg, &command, &|| true).unwrap();
        assert_eq!(result.confirmed_count(), 1);
        assert_eq!(result.writes[0].after, Some(65));
        assert_eq!(backend.0[1].value, 92);
        assert_eq!(backend.0[2].value, 48);

        command.device_ids = snapshot
            .devices
            .iter()
            .map(|device| device.id.clone())
            .collect();
        let linked = apply_brightness_command(&mut backend, &cfg, &command, &|| true).unwrap();
        assert_eq!(linked.confirmed_count(), 2);
        assert_eq!(linked.failed_count(), 1);
        assert_eq!(backend.0[1].value, 92);
        assert_eq!(backend.0[2].value, 25);
    }

    fn display_fixture(id: &str, source: &str, rect: [i32; 4]) -> sog::native::DisplayInfo {
        sog::native::DisplayInfo {
            id: format!(r"\\?\DISPLAY#{id}#instance#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}"),
            name: id.into(),
            source: source.into(),
            internal: false,
            rect,
        }
    }

    #[test]
    fn mixed_three_screen_brightness_routes_sdr_without_duplicate_ddc_write() {
        const DDC_PATH: &str =
            r"\\?\DISPLAY#SIM7000#5&test&0&uid7100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const SDR_PATH: &str =
            r"\\?\DISPLAY#SIM5000#5&test&0&UID5100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        struct DisplayFixture {
            devices: Vec<Device>,
            sdr: BTreeMap<String, u32>,
            writes: Vec<String>,
        }
        impl Backend for DisplayFixture {
            fn scan(&mut self) -> Result<Inventory, String> {
                Ok(Inventory {
                    devices: self.devices.clone(),
                    warnings: Vec::new(),
                })
            }
            fn write(&mut self, id: &str, _: Kind, value: u32) -> Result<(), String> {
                self.devices
                    .iter_mut()
                    .find(|device| device.id == id)
                    .ok_or("模拟显示器不存在")?
                    .value = value;
                self.writes.push(id.into());
                Ok(())
            }
            fn read(&mut self, id: &str, _: Kind) -> Result<u32, String> {
                self.devices
                    .iter()
                    .find(|device| device.id == id)
                    .map(|device| device.value)
                    .ok_or("模拟显示器不存在".into())
            }
            fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
                Ok(self.sdr.get(id).copied())
            }
            fn read_sdr(&mut self, id: &str) -> Result<u32, String> {
                self.sdr.get(id).copied().ok_or("模拟 SDR 不存在".into())
            }
            fn write_sdr(
                &mut self,
                id: &str,
                raw: u32,
                _: &(dyn Fn() -> bool + Sync),
            ) -> Result<(), String> {
                let value = self.sdr.get_mut(id).ok_or("模拟 SDR 不存在")?;
                *value = raw;
                self.writes.push(id.into());
                Ok(())
            }
            fn cursor(&mut self, _: bool) -> Result<(), String> {
                panic!("brightness routing must not change the cursor");
            }
            fn remote_active(&self) -> bool {
                false
            }
        }

        let sdr_id = brightness_route::sdr_id_for(&format!("ddc:{SDR_PATH}")).unwrap();
        let ddc_id = format!("ddc:{DDC_PATH}");
        let wmi_id = r"wmi:display\sim6000\5&test&0&uid6100_0";
        let mut cfg = Config::default();
        cfg.display_preferences.insert(
            SDR_PATH.into(),
            DisplayPreference {
                sdr_as_main_slider: true,
                ..DisplayPreference::default()
            },
        );
        let mut backend = DisplayFixture {
            devices: vec![
                Device {
                    id: format!("ddc:{SDR_PATH}"),
                    name: "HDR 外接屏".into(),
                    kind: Kind::External,
                    access: BrightnessAccess::Dxva2,
                    min: 0,
                    value: 72,
                    max: 100,
                },
                Device {
                    id: wmi_id.into(),
                    name: "内接屏".into(),
                    kind: Kind::Internal,
                    access: BrightnessAccess::Dxva2,
                    min: 0,
                    value: 38,
                    max: 100,
                },
                Device {
                    id: ddc_id.clone(),
                    name: "标准 DDC 外接屏".into(),
                    kind: Kind::External,
                    access: BrightnessAccess::Vcp10,
                    min: 20,
                    value: 55,
                    max: 100,
                },
            ],
            sdr: BTreeMap::from([(sdr_id.clone(), 1763)]),
            writes: Vec::new(),
        };
        let result = apply_brightness_command(
            &mut backend,
            &cfg,
            &BrightnessCommand {
                device_ids: vec!["@external".into(), "@internal".into()],
                property: "brightness".into(),
                action: BrightnessAction::SetPercent(25),
            },
            &|| true,
        )
        .unwrap();

        assert_eq!(result.confirmed_count(), 3);
        assert_eq!(
            result
                .writes
                .iter()
                .find(|write| write.device_id == format!("ddc:{SDR_PATH}"))
                .and_then(|write| write.confirmed_percent),
            Some(25)
        );
        assert_eq!(
            result
                .writes
                .iter()
                .find(|write| write.device_id == wmi_id)
                .and_then(|write| write.confirmed_percent),
            Some(25)
        );
        assert_eq!(
            result
                .writes
                .iter()
                .find(|write| write.device_id == format!("ddc:{SDR_PATH}"))
                .map(|write| write.before),
            Some(Some(1763))
        );
        assert_eq!(backend.sdr[&sdr_id], 2250);
        assert_eq!(backend.devices[0].value, 72);
        assert_eq!(backend.devices[1].value, 25);
        assert_eq!(backend.devices[2].value, 40);
        backend.writes.sort();
        let mut expected = vec![ddc_id.clone(), sdr_id.clone(), wmi_id.to_owned()];
        expected.sort();
        assert_eq!(backend.writes, expected);

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("test-data-sdr-reapply-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let profile = FileSdrRecovery(dir.join(profile::PROFILE_SDR_RECOVERY_FILE_NAME));
        profile
            .save(&BTreeMap::from([(sdr_id.clone(), 1763)]))
            .unwrap();
        let reapply = BrightnessCommand {
            device_ids: vec![ddc_id.clone(), sdr_id.clone()],
            property: "brightness".into(),
            action: BrightnessAction::RestoreConfirmed {
                standard: BTreeMap::from([(
                    ddc_id.clone(),
                    RememberedBrightness {
                        value: 60,
                        min: 20,
                        max: 100,
                        access: BrightnessAccess::Vcp10,
                    },
                )]),
                sdr: BTreeMap::from([(sdr_id.clone(), sdr_white::MIN_RAW)]),
            },
        };
        let result =
            apply_brightness(&mut backend, &cfg, &reapply, 0, Some(&dir), &|| true).unwrap();
        assert_eq!(result.confirmed_count(), 1);
        assert_eq!(backend.devices[2].value, 60);
        assert_eq!(backend.sdr[&sdr_id], 2250);
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("原始亮度尚未恢复")));
        assert_eq!(profile.load().unwrap()[&sdr_id], 1763);

        profile.save(&BTreeMap::new()).unwrap();
        let result =
            apply_brightness(&mut backend, &cfg, &reapply, 0, Some(&dir), &|| true).unwrap();
        assert_eq!(result.confirmed_count(), 2);
        assert_eq!(backend.sdr[&sdr_id], sdr_white::MIN_RAW);
        assert_eq!(result.remembered_sdr[&sdr_id], sdr_white::MIN_RAW);
        fs::remove_dir_all(dir).unwrap();

        let targets = vec![ddc_id, wmi_id.into(), format!("ddc:{SDR_PATH}")];
        let independent = settings_brightness_command(&targets, false, wmi_id.into(), 25).unwrap();
        assert_eq!(independent.device_ids, [wmi_id]);
        assert_eq!(independent.action, BrightnessAction::SetPercent(25));
        for linked in [false, true] {
            assert!(settings_brightness_command(&targets, linked, "offline".into(), 0).is_none());
        }
        backend.sdr.insert(sdr_id.clone(), 1500);
        for (target, ddc_raw, sdr_raw) in [(0, 40, sdr_white::MIN_RAW), (35, 68, 2750)] {
            let command =
                settings_brightness_command(&targets, true, wmi_id.into(), target).unwrap();
            let result = apply_brightness_command(&mut backend, &cfg, &command, &|| true).unwrap();
            assert_eq!(result.confirmed_count(), 3);
            assert_eq!(backend.devices[0].value, 72);
            assert_eq!(backend.devices[1].value, target);
            assert_eq!(backend.devices[2].value, ddc_raw);
            assert_eq!(backend.sdr[&sdr_id], sdr_raw);
        }

        let queued = settings_brightness_command(&targets, true, wmi_id.into(), 0).unwrap();
        backend.devices.retain(|device| device.id != wmi_id);
        let writes = backend.writes.len();
        assert!(
            apply_brightness_command(&mut backend, &cfg, &queued, &|| true)
                .unwrap_err()
                .contains("联动的基准屏已离线")
        );
        assert_eq!(backend.writes.len(), writes);
    }
    #[test]
    fn selected_overlay_keeps_unselected_screens_and_gaps_uncovered() {
        let displays = [
            display_fixture("typec", "DISPLAY3", [-2000, 0, 0, 3200]),
            display_fixture("hdmi", "DISPLAY2", [0, 100, 2560, 1540]),
        ];
        let selected = vec![displays[0].id.clone()];
        assert_eq!(
            overlay_rectangles(&displays, Some(&selected), None).unwrap(),
            vec![displays[0].rect]
        );
        let ddc = format!("ddc:{}", displays[0].id);
        assert_eq!(
            overlay_rectangles(&displays, None, Some(&ddc)).unwrap(),
            vec![displays[0].rect]
        );
        assert!(overlay_rectangles(&displays, Some(&[]), None).is_err());
        let disconnected = vec![display_fixture("gone", "DISPLAY4", [0, 0, 100, 100]).id];
        assert!(overlay_rectangles(&displays, Some(&disconnected), None).is_err());
        assert_eq!(overlay_rectangles(&displays, None, None).unwrap().len(), 2);
        assert!(has_uncovered_display(&displays, &[displays[0].rect]));
        assert!(!has_uncovered_display(&displays[..1], &[displays[0].rect]));
        let mut mirrored = displays.to_vec();
        mirrored[1].source = mirrored[0].source.clone();
        assert!(overlay_rectangles(&mirrored, Some(&selected), None).is_err());
    }
    #[test]
    fn presentation_adapter_forwards_selection_before_native_scan() {
        struct SelectionOnly(bool);
        impl Backend for SelectionOnly {
            fn scan(&mut self) -> Result<Inventory, String> {
                panic!("unfiltered scan")
            }
            fn scan_selected(
                &mut self,
                _: ScanRequest,
                selected: Option<&[String]>,
            ) -> Result<Inventory, String> {
                assert_eq!(selected.unwrap(), &["selected"]);
                self.0 = true;
                Ok(Inventory::default())
            }
            fn write(&mut self, _: &str, _: Kind, _: u32) -> Result<(), String> {
                unreachable!()
            }
            fn read(&mut self, _: &str, _: Kind) -> Result<u32, String> {
                unreachable!()
            }
            fn cursor(&mut self, _: bool) -> Result<(), String> {
                unreachable!()
            }
            fn remote_active(&self) -> bool {
                false
            }
        }
        let (sender, _) = mpsc::channel();
        let mut backend = Presented {
            inner: SelectionOnly(false),
            sender,
            owner: 0,
            generation: Arc::new(AtomicU64::new(0)),
            command_generation: 0,
            op: Operation::Dark,
            reveal_delay: 0,
            reveal_on_write: false,
            test: true,
        };
        backend
            .scan_selected(ScanRequest::all(), Some(&["selected".into()]))
            .unwrap();
        assert!(backend.inner.0);
    }
    #[test]
    fn keyboard_single_double_triple_and_tick_wrap_follow_separate_preferences() {
        let mut first = None;
        assert!(trigger_press(&mut first, false, 100, 500));
        assert!(!trigger_press(&mut first, true, 200, 500));
        assert!(trigger_press(&mut first, true, 300, 500));
        assert!(!trigger_press(&mut first, true, 400, 500));
        assert!(!trigger_press(&mut first, true, 1000, 500));
        assert!(trigger_press(&mut first, true, 1100, 500));
        assert!(!trigger_press(&mut first, true, u32::MAX - 30, 500));
        assert!(trigger_press(&mut first, true, 40, 500));
    }

    #[test]
    fn aliases_share_one_profile_identity_and_normal_path_keeps_legacy_spelling() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("test-data-profile-{}", std::process::id()));
        fs::create_dir_all(base.join("child")).unwrap();
        let normal = canonical_profile(base.clone()).unwrap();
        let alias = canonical_profile(base.join("child").join("..")).unwrap();
        assert_eq!(normal, alias);
        assert!(!normal.to_string_lossy().starts_with(r"\\?\"));
        fs::remove_dir(base.join("child")).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[test]
    fn scheduled_brightness_scope_accepts_all_and_hdr_device_paths() {
        const PATH: &str =
            r"\\?\DISPLAY#OLED01#5&hdr&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert_eq!(
            scheduled_brightness_scope(&["@all".into()], false),
            Some(None)
        );
        assert_eq!(
            scheduled_brightness_scope(&["@all".into(), format!("ddc:{PATH}")], false),
            Some(None)
        );
        assert_eq!(
            scheduled_brightness_scope(&[format!("hdr:{PATH}")], false),
            Some(Some(vec![PATH.to_owned()]))
        );
        assert_eq!(
            scheduled_brightness_scope(&[format!("HDR:{PATH}")], false),
            Some(Some(vec![PATH.to_owned()]))
        );
        assert_eq!(
            scheduled_brightness_scope(&["hdr:INVALID".into()], false),
            None
        );
        assert_eq!(scheduled_brightness_scope(&[], false), None);
    }

    #[test]
    fn hdr_readings_and_tray_contents_render_localized_channel_and_nit_indicators() {
        const PATH: &str =
            r"\\?\DISPLAY#OLED01#5&hdr&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let id = format!("ddc:{PATH}");
        let snapshot = BrightnessSnapshot {
            inventory: Inventory {
                devices: vec![Device {
                    id: id.clone(),
                    name: "LG OLED".into(),
                    kind: Kind::External,
                    access: BrightnessAccess::Dxva2,
                    min: sdr_white::MIN_RAW,
                    value: 3000,
                    max: sdr_white::MAX_RAW,
                }],
                warnings: Vec::new(),
            },
            sdr: BTreeMap::from([(id, format!("hdr:{}", PATH.to_ascii_lowercase()))]),
            unavailable: BTreeSet::new(),
        };

        let hdr_states = vec![sog::native::HdrDisplayState {
            display_id: PATH.into(),
            name: "LG OLED".into(),
            supported: true,
            enabled: true,
        }];
        let zh_cfg = Config {
            language: Language::ZhCn,
            ..Config::default()
        };
        let zh_readings = display_readings(&snapshot, &zh_cfg);
        assert_eq!(zh_readings[0].detail, "HDR · SDR 白级 · 240 nit");
        let zh_tray = tray_contents(&snapshot, &zh_cfg, &hdr_states, false);
        assert_eq!(zh_tray.displays[0].channel, "HDR · SDR 白级");
        assert!(zh_tray.displays[0].can_vcp);
        assert!(zh_tray.displays[0].hdr_supported);
        assert!(zh_tray.displays[0].hdr_enabled);

        let en_cfg = Config {
            language: Language::EnUs,
            ..Config::default()
        };
        let en_readings = display_readings(&snapshot, &en_cfg);
        assert_eq!(en_readings[0].detail, "HDR · SDR White · 240 nit");
        let en_tray = tray_contents(&snapshot, &en_cfg, &hdr_states, false);
        assert_eq!(en_tray.displays[0].channel, "HDR · SDR White");
        assert!(en_tray.displays[0].can_vcp);
        assert!(en_tray.displays[0].hdr_supported);
        assert!(en_tray.displays[0].hdr_enabled);
    }

    #[test]
    fn vcp_cache_key_normalizes_ddc_hdr_and_raw_device_ids_consistently() {
        const RAW: &str =
            r"\\?\DISPLAY#DELA001#5&1234ABCD&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let expected = RAW.to_ascii_lowercase();
        assert_eq!(vcp_cache_key(RAW), expected);
        assert_eq!(vcp_cache_key(&format!("ddc:{RAW}")), expected);
        assert_eq!(vcp_cache_key(&format!("DDC:{RAW}")), expected);
        assert_eq!(vcp_cache_key(&format!("hdr:{RAW}")), expected);
        assert_eq!(vcp_cache_key("ddc:sim-external"), "sim-external");
        assert_eq!(vcp_cache_key("SIM-EXTERNAL"), "sim-external");
    }

    #[test]
    fn build_monitor_detail_state_maps_vcp_report_and_hdr_state() {
        use sog::vcp::{VcpReadback, VcpReport};

        let advertised = parse_capabilities("(vcp(12 60(11 12 0F) 62))").unwrap();
        let report = VcpReport {
            advertised,
            readbacks: vec![
                VcpReadback {
                    code: 0x12,
                    value: Ok(VcpReading {
                        current: 58,
                        maximum: Some(100),
                    }),
                },
                VcpReadback {
                    code: 0x62,
                    value: Ok(VcpReading {
                        current: 35,
                        maximum: Some(100),
                    }),
                },
                VcpReadback {
                    code: 0x60,
                    value: Ok(VcpReading {
                        current: 0x11,
                        maximum: None,
                    }),
                },
            ],
        };
        let update = vcp_editor::Update {
            report: Ok(report),
            writable: vec![0x12, 0x60, 0x62],
            pending: vec![],
            message: "能力与当前值已刷新".into(),
        };
        let hdr = sog::native::HdrDisplayState {
            display_id: "sim-external".into(),
            name: "Simulated External".into(),
            supported: true,
            enabled: true,
        };
        let detail = build_monitor_detail_state(
            "ddc:sim-external",
            "Simulated External".into(),
            "DDC/CI".into(),
            true,
            Some(&hdr),
            false,
            Some(&update),
            false,
            false,
            None,
        );
        assert_eq!(detail.device_id, "ddc:sim-external");
        assert!(detail.can_vcp);
        assert!(detail.hdr_supported);
        assert!(detail.hdr_enabled);
        assert!(!detail.pending_recovery);
        assert_eq!(
            detail.contrast,
            Some(tray_popup::VcpSliderState {
                code: 0x12,
                current: 58,
                maximum: 100,
                writable: true,
            })
        );
        assert_eq!(
            detail.volume,
            Some(tray_popup::VcpSliderState {
                code: 0x62,
                current: 35,
                maximum: 100,
                writable: true,
            })
        );
        assert_eq!(
            detail.input_source,
            Some(tray_popup::InputSourceState {
                current: Some(0x11),
                options: vec![
                    (0x11, "HDMI 1".into()),
                    (0x12, "HDMI 2".into()),
                    (0x0F, "DP 1".into()),
                ],
                writable: true,
            })
        );
        assert_eq!(detail.status, "能力与当前值已刷新");
    }

    #[test]
    fn own_hdr_toggle_window_shields_active_transitions_pending_and_settle_period() {
        assert!(is_own_hdr_toggle("darkening", true, false, 0, 5000));
        assert!(is_own_hdr_toggle("restoring", true, false, 0, 5000));
        assert!(is_own_hdr_toggle("light", false, true, 0, 5000));
        assert!(is_own_hdr_toggle("dark", true, false, 9000, 5000));
        assert!(!is_own_hdr_toggle("dark", true, false, 4000, 5000));
        assert!(!is_own_hdr_toggle("darkening", false, false, 0, 5000));
    }

    #[test]
    fn vcp_candidate_accepts_sim_external_only_in_test_mode() {
        assert!(is_vcp_candidate_id("sim-external", true));
        assert!(is_vcp_candidate_id("ddc:sim-external", true));
        assert!(!is_vcp_candidate_id("sim-external", false));
        assert!(!is_vcp_candidate_id("ddc:sim-external", false));
        const PATH: &str =
            r"\\?\DISPLAY#OLED01#5&hdr&0&UID100#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert!(is_vcp_candidate_id(&format!("ddc:{PATH}"), false));
        assert!(!is_vcp_candidate_id(PATH, false));
    }

    #[test]
    fn apply_vcp_cache_update_evicts_errors_and_synchronizes_pending_recovery() {
        use sog::vcp::VcpReport;

        let ok_update = |writable: Vec<u8>, pending: Vec<u8>| vcp_editor::Update {
            report: Ok(VcpReport {
                advertised: parse_capabilities("(vcp(12 62))").unwrap(),
                readbacks: Vec::new(),
            }),
            writable,
            pending,
            message: String::new(),
        };
        let err_update = |pending: Vec<u8>| vcp_editor::Update {
            report: Err("read failed".into()),
            writable: Vec::new(),
            pending,
            message: "read failed".into(),
        };

        let mut cache = BTreeMap::new();
        apply_vcp_cache_update(
            &mut cache,
            "ddc:sim-a",
            &ok_update(vec![0x12], vec![]),
            false,
        );
        apply_vcp_cache_update(
            &mut cache,
            "ddc:sim-b",
            &ok_update(vec![0x12], vec![]),
            false,
        );
        assert_eq!(cache.len(), 2);

        // Error without pending removes only the failed display's stale cache.
        apply_vcp_cache_update(&mut cache, "ddc:sim-a", &err_update(vec![]), false);
        assert!(!cache.contains_key("sim-a"));
        assert!(cache.contains_key("sim-b"));

        // Pending recovery clears all other cached writable entries and stores the pending entry.
        apply_vcp_cache_update(&mut cache, "ddc:sim-a", &err_update(vec![0x60]), false);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get("sim-a").unwrap().pending, vec![0x60]);
        assert!(!cache.contains_key("sim-b"));

        // Completing recovery clears stale pending/non-writable entries and caches the fresh ok state.
        cache.insert("sim-other".into(), ok_update(vec![], vec![]));
        apply_vcp_cache_update(
            &mut cache,
            "ddc:sim-a",
            &ok_update(vec![0x12], vec![]),
            true,
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get("sim-a").unwrap().writable, vec![0x12]);
        assert!(!cache.contains_key("sim-other"));
    }

    #[test]
    fn screen_off_guides_persist_independently_and_keep_draft_dirty_for_save() {
        let mut saved = Config::default();
        let mut draft = saved.clone();

        assert!(saved.hotkey_double_click);
        assert!(saved.physical_double_click);
        assert!(guide_needed(
            &draft,
            &saved,
            guide_dialog::GuideKind::Simulated
        ));
        assert!(guide_needed(
            &draft,
            &saved,
            guide_dialog::GuideKind::Physical
        ));

        assert!(mark_guide_seen(
            &mut draft,
            &saved,
            guide_dialog::GuideKind::Simulated
        ));
        assert_ne!(draft, saved);
        assert!(!saved.simulated_off_guide_seen);
        assert!(draft.simulated_off_guide_seen);
        assert!(!draft.physical_off_guide_seen);
        assert!(!guide_needed(
            &draft,
            &saved,
            guide_dialog::GuideKind::Simulated
        ));
        assert!(guide_needed(
            &draft,
            &saved,
            guide_dialog::GuideKind::Physical
        ));

        let restored = Config::decode(&serde_json::to_string(&draft).unwrap()).unwrap();
        assert!(restored.simulated_off_guide_seen);
        assert!(!restored.physical_off_guide_seen);
        saved = restored;
        assert!(!mark_guide_seen(
            &mut draft,
            &saved,
            guide_dialog::GuideKind::Simulated
        ));

        assert!(mark_guide_seen(
            &mut draft,
            &saved,
            guide_dialog::GuideKind::Physical
        ));
        assert_ne!(draft, saved);
        assert!(!saved.physical_off_guide_seen);
        assert!(!guide_needed(
            &draft,
            &saved,
            guide_dialog::GuideKind::Physical
        ));

        let restored_both = Config::decode(&serde_json::to_string(&draft).unwrap()).unwrap();
        assert!(restored_both.simulated_off_guide_seen);
        assert!(restored_both.physical_off_guide_seen);
        assert!(!guide_needed(
            &restored_both,
            &restored_both,
            guide_dialog::GuideKind::Simulated
        ));
        assert!(!guide_needed(
            &restored_both,
            &restored_both,
            guide_dialog::GuideKind::Physical
        ));
    }

    #[test]
    fn tray_contents_when_busy_preserves_cached_displays_outside_dark_phase() {
        let cached = tray_popup::Contents {
            displays: vec![
                tray_popup::Display {
                    id: r"wmi:DISPLAY\LEN40A9\4&1234&0&UID256_0".into(),
                    name: "内置屏".into(),
                    channel: "WMI".into(),
                    percent: 65,
                    can_vcp: false,
                    hdr_supported: false,
                    hdr_enabled: false,
                },
                tray_popup::Display {
                    id: r"ddc:DISPLAY\DELA001\5&1234&0&UID4352".into(),
                    name: "Dell U2723QE".into(),
                    channel: "DDC/CI".into(),
                    percent: 80,
                    can_vcp: true,
                    hdr_supported: true,
                    hdr_enabled: false,
                },
            ],
            message: "已读取当前亮度".into(),
        };

        let brightness = tray_contents_when_busy("brightness", Some(&cached));
        assert_eq!(brightness.displays.len(), 2);
        assert_eq!(brightness.displays[0].id, cached.displays[0].id);
        assert_eq!(brightness.displays[1].percent, 80);
        assert_eq!(brightness.message, "正在同步亮度…");

        let transition = tray_contents_when_busy("brightness_transition", Some(&cached));
        assert_eq!(transition.displays.len(), 2);
        assert_eq!(transition.message, "正在同步亮度…");

        let recovery = tray_contents_when_busy("recovery_failed", Some(&cached));
        assert_eq!(recovery.displays.len(), 2);
        assert_eq!(recovery.message, "上次恢复未完成，点击「模拟熄屏」重试恢复");

        let restoring = tray_contents_when_busy("restoring", Some(&cached));
        assert_eq!(restoring.displays.len(), 2);
        assert_eq!(restoring.message, "屏幕正在切换，恢复后可重新打开亮度面板");

        let dark = tray_contents_when_busy("dark", Some(&cached));
        assert!(dark.displays.is_empty());
        assert_eq!(dark.message, "模拟熄屏中，恢复后可调节亮度");

        let empty_restoring = tray_contents_when_busy("restoring", None);
        assert!(empty_restoring.displays.is_empty());
        assert_eq!(
            empty_restoring.message,
            "屏幕正在切换，恢复后可重新打开亮度面板"
        );
    }

    #[test]
    fn display_power_status_refreshes_only_when_waking_to_on() {
        assert!(!should_refresh_on_display_power_status(None, 1));
        assert!(!should_refresh_on_display_power_status(None, 0));
        assert!(!should_refresh_on_display_power_status(Some(1), 1));
        assert!(!should_refresh_on_display_power_status(Some(1), 0));
        assert!(!should_refresh_on_display_power_status(Some(0), 2));
        assert!(should_refresh_on_display_power_status(Some(0), 1));
        assert!(should_refresh_on_display_power_status(Some(2), 1));
    }

    #[test]
    fn toggle_in_recovery_failed_dispatches_restore_instead_of_dark() {
        assert!(!toggle_should_restore(false, "light"));
        assert!(toggle_should_restore(true, "dark"));
        assert!(toggle_should_restore(false, "recovery_failed"));
        assert!(toggle_should_restore(true, "recovery_failed"));
    }
}
