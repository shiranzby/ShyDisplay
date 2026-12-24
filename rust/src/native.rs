//! Windows resources stay on their owning worker thread. No raw handle enters a journal.
use crate::config::{
    display_is_selected, display_setting_for, display_wmi_instance, valid_display_id, Config,
};
use crate::engine::{
    confirm_change_after_snapshot, confirm_change_after_snapshot_with_ack,
    confirm_sdr_change_after_snapshot, Backend, BrightnessAccess, Change, ChangeResult, Device,
    Inventory, Kind, ScanRequest, SdrChange, SdrChangeResult, WriteAcknowledgements,
};
use crate::physical::{
    DdcOffMode, PhysicalOperationResult, PhysicalPath, PhysicalPower, PhysicalRequestResult,
};
use crate::sdr_white;
use crate::studio_display_windows;
use crate::vcp::{
    is_custom_vcp_code, parse_capabilities, read_advertised_values, AdvertisedVcp, VcpBackend,
    VcpReadback, VcpReading, VcpReport,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    mem::size_of,
    ptr::{from_mut, from_ref},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{w, BSTR, PCWSTR, VARIANT},
    Win32::{
        Devices::Display as display,
        Foundation::{
            BOOL, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, HANDLE, HINSTANCE, LPARAM, LUID,
            RECT,
        },
        Graphics::Gdi::{self as gdi, HDC, HMONITOR, MONITORINFOEXW},
        System::{Com as com, SystemInformation as system_info, Wmi as wmi},
        UI::WindowsAndMessaging as wm,
    },
};

pub fn os_build_number() -> u32 {
    let mut version = system_info::OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<system_info::OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    if unsafe { system_info::GetVersionExW(&mut version) }.is_ok() {
        version.dwBuildNumber
    } else {
        0
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn from_wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&v| v == 0).unwrap_or(s.len())])
}
fn os_error(context: &str) -> String {
    format!("{context}：{}", windows::core::Error::from_win32())
}

// Physical monitor handles have no COM/thread affinity. Integer ownership lets
// discovery return them from its joined worker; every acquired handle still has
// exactly one RAII owner, including unsuccessful/ambiguous discovery results.
#[derive(Debug)]
struct Physical(usize);
impl Physical {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }
}
impl Drop for Physical {
    fn drop(&mut self) {
        unsafe {
            let _ = display::DestroyPhysicalMonitor(self.handle());
        }
    }
}
struct Apartment {
    // COM apartment initialization is thread-affine; prevent moving across threads.
    _not_send: PhantomData<*mut ()>,
}
impl Apartment {
    fn enter() -> Result<Self, String> {
        unsafe {
            com::CoInitializeEx(None, com::COINIT_MULTITHREADED)
                .ok()
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            _not_send: PhantomData,
        })
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            com::CoUninitialize();
        }
    }
}
const WMI_QUERY_STEP_MS: i32 = 250;
const WMI_QUERY_BUDGET: Duration = Duration::from_millis(4000);
const WMI_FIRST_ATTEMPT_BUDGET: Duration = Duration::from_millis(2000);
const WBEM_S_TIMEDOUT: i32 = 0x40004;
const WMI_RECONNECT_DELAY: Duration = Duration::from_millis(150);
const WMI_CANCELLED: &str = "WMI 扫描已取消";

enum WmiStep<T> {
    Item(T),
    TimedOut,
    Done,
}

fn sleep_until_or_cancelled(delay: Duration, is_cancelled: &dyn Fn() -> bool) -> bool {
    let deadline = Instant::now() + delay;
    while !is_cancelled() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    false
}

fn collect_wmi_objects<T, F, C>(
    deadline: Instant,
    is_cancelled: C,
    mut next_step: F,
) -> Result<Vec<T>, String>
where
    F: FnMut(i32) -> Result<WmiStep<T>, String>,
    C: Fn() -> bool,
{
    let mut result = Vec::new();
    loop {
        if is_cancelled() {
            return Err(WMI_CANCELLED.into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("WMI 枚举超时".into());
        }
        let wait_ms = remaining.as_millis().min(WMI_QUERY_STEP_MS as u128).max(1) as i32;
        match next_step(wait_ms)? {
            WmiStep::Item(item) => {
                if result.len() >= 64 {
                    return Err("WMI 返回了过多屏幕实例".into());
                }
                result.push(item);
            }
            WmiStep::TimedOut => {}
            WmiStep::Done => return Ok(result),
        }
    }
}

fn is_retryable_wmi_error(error: &str) -> bool {
    if error.contains(WMI_CANCELLED) {
        return false;
    }
    if error.contains("WMI 枚举超时") {
        return true;
    }
    let upper = error.to_ascii_uppercase();
    [
        "0X800706BA",
        "0X800706BE",
        "0X80010108",
        "0X80041033",
        "0X80041015",
    ]
    .iter()
    .any(|code| upper.contains(code))
}

struct Wmi {
    svc: wmi::IWbemServices,
    paths: BTreeMap<String, WmiPaths>,
    input: Option<wmi::IWbemClassObject>,
    preparation_error: Option<String>,
    _apartment: Apartment,
}
struct WmiPaths {
    brightness: String,
    methods: String,
}
impl Wmi {
    fn connect() -> Result<Self, String> {
        unsafe {
            let apartment = Apartment::enter()?;
            let locator: wmi::IWbemLocator =
                com::CoCreateInstance(&wmi::WbemLocator, None, com::CLSCTX_INPROC_SERVER)
                    .map_err(|e| e.to_string())?;
            let svc = locator
                .ConnectServer(
                    &BSTR::from("ROOT\\WMI"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .map_err(|e| e.to_string())?;
            // NTLM / no authorization service; let COM own its BSTR/VARIANT memory.
            com::CoSetProxyBlanket(
                &svc,
                10,
                0,
                PCWSTR::null(),
                com::RPC_C_AUTHN_LEVEL_CALL,
                com::RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                com::EOAC_NONE,
            )
            .map_err(|e| e.to_string())?;
            Ok(Self {
                svc,
                paths: BTreeMap::new(),
                input: None,
                preparation_error: None,
                _apartment: apartment,
            })
        }
    }
    #[cfg(test)]
    fn query(&self, query: &str) -> Result<Vec<wmi::IWbemClassObject>, String> {
        self.query_until(query, Instant::now() + WMI_QUERY_BUDGET, &|| false)
    }
    fn query_until(
        &self,
        query: &str,
        deadline: Instant,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<wmi::IWbemClassObject>, String> {
        if is_cancelled() {
            return Err(WMI_CANCELLED.into());
        }
        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            return Err("WMI 枚举超时".into());
        }
        unsafe {
            let en = self
                .svc
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from(query),
                    // Projection queries still need a usable instance path for
                    // the later fresh GetObject confirmation read.
                    wmi::WBEM_FLAG_FORWARD_ONLY
                        | wmi::WBEM_FLAG_RETURN_IMMEDIATELY
                        | wmi::WBEM_FLAG_ENSURE_LOCATABLE,
                    None,
                )
                .map_err(|e| e.to_string())?;
            collect_wmi_objects(deadline, is_cancelled, |wait_ms| {
                let mut objects = [None];
                let mut count = 0;
                let status = en.Next(wait_ms, &mut objects, &mut count);
                status.ok().map_err(|e| e.to_string())?;
                if count == 0 {
                    if status.0 == WBEM_S_TIMEDOUT {
                        return Ok(WmiStep::TimedOut);
                    }
                    return Ok(WmiStep::Done);
                }
                Ok(match objects[0].take() {
                    Some(object) => WmiStep::Item(object),
                    None => WmiStep::Done,
                })
            })
        }
    }
    fn property(object: &wmi::IWbemClassObject, name: &str) -> Result<VARIANT, String> {
        unsafe {
            let mut v = VARIANT::default();
            object
                .Get(PCWSTR(wide(name).as_ptr()), 0, &mut v, None, None)
                .map_err(|e| format!("WMI 属性 {name}：{e}"))?;
            Ok(v)
        }
    }
    fn text(object: &wmi::IWbemClassObject, name: &str) -> Result<String, String> {
        // TryFrom clones the string. from_raw would steal the VARIANT's BSTR and double free.
        BSTR::try_from(&Self::property(object, name)?)
            .map(|s| s.to_string())
            .map_err(|e| e.to_string())
    }
    fn instance_path(object: &wmi::IWbemClassObject) -> Result<String, String> {
        let path = Self::text(object, "__PATH")?;
        if path.trim().is_empty() {
            return Err("WMI 实例路径为空".into());
        }
        Ok(path)
    }
    fn get_object(&self, path: &str) -> Result<wmi::IWbemClassObject, String> {
        unsafe {
            let mut object = None;
            self.svc
                .GetObject(
                    &BSTR::from(path),
                    wmi::WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&mut object),
                    None,
                )
                .map_err(|e| format!("WMI GetObject：{e}"))?;
            object.ok_or_else(|| "WMI 实例已不可用".into())
        }
    }
    fn brightness(object: &wmi::IWbemClassObject) -> Result<u32, String> {
        let value = u32::try_from(&Self::property(object, "CurrentBrightness")?)
            .map_err(|e| e.to_string())?;
        if value > 100 {
            return Err("WMI 亮度不在 0–100 范围".into());
        }
        Ok(value)
    }
    fn invalidate(&mut self) {
        self.paths.clear();
        self.input = None;
        self.preparation_error = None;
    }
    #[cfg(test)]
    fn discover_paths(
        &mut self,
        access: &DeviceAccess,
        read_brightness: bool,
    ) -> Result<Vec<wmi::IWbemClassObject>, String> {
        self.discover_paths_until(
            access,
            read_brightness,
            Instant::now() + WMI_QUERY_BUDGET,
            &|| false,
        )
    }
    fn discover_paths_until(
        &mut self,
        access: &DeviceAccess,
        read_brightness: bool,
        deadline: Instant,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<wmi::IWbemClassObject>, String> {
        self.paths.clear();
        self.preparation_error = None;
        let result = (|| {
            // Recovery needs fresh active identities and method paths, not a
            // second sample of the brightness that is about to be overwritten.
            let Some(query) = access.wmi_query(read_brightness) else {
                return Ok(Vec::new());
            };
            let mut objects = Vec::new();
            for object in self.query_until(&query, deadline, is_cancelled)? {
                let instance = Self::text(&object, "InstanceName")?;
                if !access.allows(&format!("wmi:{instance}"), Kind::Internal) {
                    continue;
                }
                let key = normalized(&instance);
                let paths = WmiPaths {
                    brightness: Self::instance_path(&object)?,
                    methods: String::new(),
                };
                if self.paths.insert(key, paths).is_some() {
                    return Err("内置屏实例身份不唯一".into());
                }
                objects.push(object);
            }
            if !objects.is_empty() {
                let prepared = (|| -> Result<(), String> {
                    // Resolve paths/signature once while external discovery runs.
                    // Each write still receives a fresh parameter instance.
                    for object in self.query_until(
                        "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
                        deadline,
                        is_cancelled,
                    )? {
                        let instance = Self::text(&object, "InstanceName")?;
                        if let Some(paths) = self.paths.get_mut(&normalized(&instance)) {
                            if !paths.methods.is_empty() {
                                return Err("内置屏方法实例身份不唯一".into());
                            }
                            paths.methods = Self::instance_path(&object)?;
                        }
                    }
                    if self.paths.values().any(|p| p.methods.is_empty()) {
                        return Err("未找到原内置屏方法实例".into());
                    }
                    if self.input.is_none() {
                        if is_cancelled() {
                            return Err(WMI_CANCELLED.into());
                        }
                        let class = self.get_object("WmiMonitorBrightnessMethods")?;
                        unsafe {
                            let mut input = None;
                            class
                                .GetMethod(
                                    w!("WmiSetBrightness"),
                                    0,
                                    &mut input,
                                    std::ptr::null_mut(),
                                )
                                .map_err(|e| e.to_string())?;
                            self.input = Some(input.ok_or("WMI 方法没有输入参数")?);
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = prepared {
                    if error.contains(WMI_CANCELLED) {
                        return Err(error);
                    }
                    // Brightness discovery succeeded. Keep this device in the
                    // journal/changes so metadata failure is reported as a
                    // failed write, never a silently missing test channel.
                    self.input = None;
                    self.preparation_error = Some(error);
                }
            }
            Ok(objects)
        })();
        if result.is_err() {
            self.invalidate();
        }
        result
    }
    fn values_until(
        &mut self,
        access: &DeviceAccess,
        deadline: Instant,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<(String, u32)>, String> {
        let result: Result<Vec<_>, String> = self
            .discover_paths_until(access, true, deadline, is_cancelled)?
            .iter()
            .map(|object| {
                Ok((
                    Self::text(object, "InstanceName")?,
                    Self::brightness(object)?,
                ))
            })
            .collect();
        if result.is_err() {
            self.invalidate();
        }
        result
    }
    fn read(&mut self, instance: &str) -> Result<u32, String> {
        let result = (|| {
            let path = &self
                .paths
                .get(&normalized(instance))
                .ok_or("原内置屏身份未确认")?
                .brightness;
            // GetObject fetches fresh values; only the object path is cached.
            let object = self.get_object(path)?;
            if !Self::text(&object, "InstanceName")?.eq_ignore_ascii_case(instance)
                || !bool::try_from(&Self::property(&object, "Active")?)
                    .map_err(|e| e.to_string())?
            {
                return Err("原内置屏已断开或实例身份变化".into());
            }
            Self::brightness(&object)
        })();
        if result.is_err() {
            // Isolate per-panel failures so sibling WMI panels in the same batch remain usable.
            self.paths.remove(&normalized(instance));
        }
        result
    }
    fn set(
        &mut self,
        instance: &str,
        value: u32,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        let result = (|| unsafe {
            if let Some(error) = &self.preparation_error {
                return Err(format!("WMI 方法预备失败：{error}"));
            }
            if value > 100 {
                return Err("WMI 目标亮度无效".into());
            }
            let path = &self
                .paths
                .get(&normalized(instance))
                .ok_or("原内置屏方法身份未确认")?
                .methods;
            let params = self
                .input
                .as_ref()
                .ok_or("WMI 方法签名未确认")?
                .SpawnInstance(0)
                .map_err(|e| e.to_string())?;
            params
                // WMI represents CIM uint32 with VT_I4 (not VT_UI4).
                .Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)
                .map_err(|e| format!("WMI Timeout 参数：{e}"))?;
            params
                .Put(w!("Brightness"), 0, &VARIANT::from(value as u8), 0)
                .map_err(|e| format!("WMI Brightness 参数：{e}"))?;
            if !current() {
                return Ok(());
            }
            let mut returned = None;
            self.svc
                .ExecMethod(
                    &BSTR::from(path),
                    &BSTR::from("WmiSetBrightness"),
                    wmi::WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &params,
                    Some(&mut returned),
                    None,
                )
                .map_err(|e| format!("WmiSetBrightness 调用：{e}"))?;
            // Some providers expose no output parameters, even when ExecMethod
            // returns an object. A missing ReturnValue is not a failed write;
            // the Engine still requires its independent exact brightness read.
            let status = returned
                .as_ref()
                .map(|output| {
                    let mut value = VARIANT::default();
                    output
                        .Get(w!("ReturnValue"), 0, &mut value, None, None)
                        .map(|_| value)
                })
                .transpose();
            validate_wmi_method_return(status)
        })();
        if result.is_err() {
            self.paths.remove(&normalized(instance));
        }
        result
    }
}

fn validate_wmi_method_return(
    status: windows::core::Result<Option<VARIANT>>,
) -> Result<(), String> {
    let value = match status {
        Ok(None) => return Ok(()),
        // WBEM_E_NOT_FOUND is accepted only for this optional output property,
        // never for ExecMethod, device discovery, or the confirmation read.
        Err(error) if error.code().0 as u32 == 0x8004_1002 => return Ok(()),
        Err(error) => return Err(format!("WmiSetBrightness 状态读取：{error}")),
        Ok(Some(value)) => value,
    };
    if unsafe { value.as_raw().Anonymous.Anonymous.vt } <= 1 {
        return Err("WmiSetBrightness 状态字段为空".into());
    }
    let code =
        u32::try_from(&value).map_err(|error| format!("WmiSetBrightness 状态字段无效：{error}"))?;
    if code != 0 {
        return Err(format!("WmiSetBrightness 返回错误 {code}"));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct Target {
    id: String,
    source: String,
    name: String,
    adapter: LUID,
    target: u32,
    internal: bool,
}

impl Target {
    fn same_path(&self, current: &Self) -> bool {
        self.id.eq_ignore_ascii_case(&current.id)
            && self.source.eq_ignore_ascii_case(&current.source)
            && self.adapter == current.adapter
            && self.target == current.target
            && self.internal == current.internal
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub source: String,
    pub internal: bool,
    pub rect: [i32; 4],
}

/// Read-only logical topology for the settings page and overlay regions. This
/// never enumerates physical monitor handles or reads DDC/WMI brightness.
pub fn displays() -> Result<Vec<DisplayInfo>, String> {
    let topology = targets()?;
    validate_target_identities(&topology)?;
    let mut logical = Vec::<HMONITOR>::new();
    unsafe {
        gdi::EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM((&mut logical as *mut Vec<HMONITOR>) as isize),
        )
        .ok()
        .map_err(|e| e.to_string())?;
    }
    let mut rectangles = BTreeMap::new();
    for monitor in logical {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { gdi::GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            return Err(os_error("逻辑屏位置读取失败"));
        }
        let area = info.monitorInfo.rcMonitor;
        rectangles.insert(
            normalized(&from_wide(&info.szDevice)),
            [area.left, area.top, area.right, area.bottom],
        );
    }
    topology
        .into_iter()
        .map(|target| {
            let rect = rectangles
                .get(&normalized(&target.source))
                .copied()
                .ok_or_else(|| format!("{}：缺少当前桌面位置", target.source))?;
            if rect[0] >= rect[2] || rect[1] >= rect[3] {
                return Err("显示器桌面范围无效".into());
            }
            Ok(DisplayInfo {
                id: target.id,
                name: target.name,
                source: target.source,
                internal: target.internal,
                rect,
            })
        })
        .collect()
}
fn header(
    kind: display::DISPLAYCONFIG_DEVICE_INFO_TYPE,
    size: usize,
    adapter: LUID,
    id: u32,
) -> display::DISPLAYCONFIG_DEVICE_INFO_HEADER {
    display::DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size as u32,
        adapterId: adapter,
        id,
    }
}
fn targets() -> Result<Vec<Target>, String> {
    unsafe {
        for _ in 0..3 {
            let (mut count, mut modes) = (0, 0);
            let status = display::GetDisplayConfigBufferSizes(
                display::QDC_ONLY_ACTIVE_PATHS,
                &mut count,
                &mut modes,
            );
            if status.0 != 0 {
                return Err(format!("显示拓扑不可用（{}）", status.0));
            }
            if count > 256 || modes > 4096 {
                return Err("显示拓扑大小异常".into());
            }
            let mut paths = vec![display::DISPLAYCONFIG_PATH_INFO::default(); count as usize];
            let mut mode = vec![display::DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            let status = display::QueryDisplayConfig(
                display::QDC_ONLY_ACTIVE_PATHS,
                &mut count,
                paths.as_mut_ptr(),
                &mut modes,
                mode.as_mut_ptr(),
                None,
            );
            if status.0 == 122 {
                continue;
            }
            if status.0 != 0 {
                return Err(format!("查询显示拓扑失败（{}）", status.0));
            }
            paths.truncate(count as usize);
            let mut result = Vec::new();
            for path in paths {
                let mut source = display::DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: header(
                        display::DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size_of::<display::DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
                        path.sourceInfo.adapterId,
                        path.sourceInfo.id,
                    ),
                    ..Default::default()
                };
                let mut target = display::DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: header(
                        display::DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size_of::<display::DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
                        path.targetInfo.adapterId,
                        path.targetInfo.id,
                    ),
                    ..Default::default()
                };
                if display::DisplayConfigGetDeviceInfo(&mut source.header) != 0
                    || display::DisplayConfigGetDeviceInfo(&mut target.header) != 0
                {
                    continue;
                }
                let id = from_wide(&target.monitorDevicePath).to_lowercase();
                if id.is_empty() {
                    continue;
                }
                let technology = path.targetInfo.outputTechnology;
                let internal = technology == display::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                    || technology == display::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                    || technology == display::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                    || technology == display::DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED;
                result.push(Target {
                    id,
                    source: from_wide(&source.viewGdiDeviceName),
                    name: from_wide(&target.monitorFriendlyDeviceName),
                    adapter: path.targetInfo.adapterId,
                    target: path.targetInfo.id,
                    internal,
                });
            }
            return Ok(result);
        }
        Err("显示拓扑连续变化，请稍后重试".into())
    }
}
fn legacy_hdr_state(target: &Target) -> Result<Option<bool>, String> {
    unsafe {
        let mut info = display::DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
            header: header(
                display::DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                size_of::<display::DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
                target.adapter,
                target.target,
            ),
            ..Default::default()
        };
        let code = display::DisplayConfigGetDeviceInfo(&mut info.header);
        if code != 0 {
            return Err(format!("HDR 状态不可读（{code}）"));
        }
        let bits = info.Anonymous.value;
        // wideColorEnforced means WCG is mandatory: do not treat it as a user HDR toggle.
        // wingdi.h: bit 0 supported, bit 1 enabled, bit 2 WCG, bit 3 policy disabled.
        if bits & 1 == 0 || bits & (4 | 8) != 0 {
            return Ok(None);
        }
        Ok(Some(bits & 2 != 0))
    }
}

const GET_ADVANCED_COLOR_INFO_2: display::DISPLAYCONFIG_DEVICE_INFO_TYPE =
    display::DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
const SET_HDR_STATE: display::DISPLAYCONFIG_DEVICE_INFO_TYPE =
    display::DISPLAYCONFIG_DEVICE_INFO_TYPE(16);
const ADVANCED_COLOR_SUPPORTED: u32 = 1 << 0;
const ADVANCED_COLOR_ACTIVE: u32 = 1 << 1;
const ADVANCED_COLOR_LIMITED_BY_POLICY: u32 = 1 << 3;
const HIGH_DYNAMIC_RANGE_SUPPORTED: u32 = 1 << 4;
const WIDE_COLOR_SUPPORTED: u32 = 1 << 6;
const ADVANCED_COLOR_MODE_SDR: u32 = 0;
const ADVANCED_COLOR_MODE_WCG: u32 = 1;
const ADVANCED_COLOR_MODE_HDR: u32 = 2;
const SDR_HDR_INACTIVE: &str = "显示器当前未启用 HDR";

#[repr(C)]
struct AdvancedColorInfo2 {
    header: display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    flags: u32,
    color_encoding: u32,
    bits_per_color_channel: u32,
    active_color_mode: u32,
}

#[repr(C)]
struct SetHdrState {
    header: display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    enable_hdr: u32,
}

// Twinkle Tray v1.17.2's windows-hdr module uses this private device packet.
// Windows can reject the setter even when the public getter succeeds.
const SET_SDR_WHITE_LEVEL: display::DISPLAYCONFIG_DEVICE_INFO_TYPE =
    display::DISPLAYCONFIG_DEVICE_INFO_TYPE(0xFFFF_FFEE_u32 as i32);

#[repr(C)]
struct SetSdrWhiteLevel {
    header: display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    raw: u32,
    final_value: u8,
    padding: [u8; 3],
}

// The Windows packets contain no pointers and have the same ABI on x86,
// x64 and ARM64. Check actual layout before using their header as an FFI pointer.
const _: () = {
    use std::mem::{align_of, offset_of};
    assert!(size_of::<display::DISPLAYCONFIG_DEVICE_INFO_HEADER>() == 20);
    assert!(size_of::<display::DISPLAYCONFIG_SDR_WHITE_LEVEL>() == 24);
    assert!(offset_of!(display::DISPLAYCONFIG_SDR_WHITE_LEVEL, SDRWhiteLevel) == 20);
    assert!(size_of::<AdvancedColorInfo2>() == 36);
    assert!(offset_of!(AdvancedColorInfo2, header) == 0);
    assert!(offset_of!(AdvancedColorInfo2, active_color_mode) == 32);
    assert!(size_of::<SetHdrState>() == 24);
    assert!(align_of::<SetHdrState>() == 4);
    assert!(offset_of!(SetHdrState, header) == 0);
    assert!(offset_of!(SetHdrState, enable_hdr) == 20);
    assert!(size_of::<SetSdrWhiteLevel>() == 28);
    assert!(align_of::<SetSdrWhiteLevel>() == 4);
    assert!(offset_of!(SetSdrWhiteLevel, header) == 0);
    assert!(offset_of!(SetSdrWhiteLevel, raw) == 20);
    assert!(offset_of!(SetSdrWhiteLevel, final_value) == 24);
};

fn sdr_windows_error(operation: &str, code: i32) -> String {
    let error = windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(code as u32));
    format!("SDR 白级{operation}失败（Windows {code}）：{error}")
}

fn classify_advanced_color_info_2(
    flags: u32,
    active_color_mode: u32,
) -> Result<Option<bool>, String> {
    match active_color_mode {
        ADVANCED_COLOR_MODE_HDR => {
            if flags & ADVANCED_COLOR_ACTIVE != 0 {
                Ok(Some(true))
            } else {
                Err("无法确认显示器当前的 HDR 状态".into())
            }
        }
        ADVANCED_COLOR_MODE_SDR | ADVANCED_COLOR_MODE_WCG => {
            // WCG/ACM is never reported as active HDR. Report HDR as supported
            // and off only when not policy-disabled and either HDR support is
            // explicitly advertised or advanced color is supported without being
            // WCG-only.
            let policy_limited = flags & ADVANCED_COLOR_LIMITED_BY_POLICY != 0;
            let hdr_supported = (flags & HIGH_DYNAMIC_RANGE_SUPPORTED != 0)
                || (flags & ADVANCED_COLOR_SUPPORTED != 0 && flags & WIDE_COLOR_SUPPORTED == 0);
            if !policy_limited && hdr_supported {
                Ok(Some(false))
            } else {
                Ok(None)
            }
        }
        _ => Err("无法确认显示器当前的 HDR 状态".into()),
    }
}

fn query_hdr_state(target: &Target) -> Result<Option<bool>, String> {
    let mut info = AdvancedColorInfo2 {
        header: header(
            GET_ADVANCED_COLOR_INFO_2,
            size_of::<AdvancedColorInfo2>(),
            target.adapter,
            target.target,
        ),
        flags: 0,
        color_encoding: 0,
        bits_per_color_channel: 0,
        active_color_mode: 0,
    };
    let code = unsafe { display::DisplayConfigGetDeviceInfo(from_mut(&mut info).cast()) };
    if code == 0 {
        return classify_advanced_color_info_2(info.flags, info.active_color_mode);
    }
    // GET_ADVANCED_COLOR_INFO_2 (15) was added in Windows 11 24H2, and some
    // virtual/DisplayLink drivers still reject it even on 24H2. Fall back to
    // legacy GET_ADVANCED_COLOR_INFO (9) on any OS build.
    if code == ERROR_INVALID_PARAMETER.0 as i32 || code == ERROR_NOT_SUPPORTED.0 as i32 {
        return legacy_hdr_state(target);
    }
    Err(sdr_windows_error("读取 HDR 状态", code))
}

fn hdr_value(target: &Target) -> Result<Option<u32>, String> {
    query_hdr_state(target).map(|state| state.map(u32::from))
}

fn sdr_hdr_enabled(target: &Target) -> Result<bool, String> {
    query_hdr_state(target).map(|state| state == Some(true))
}

fn write_target_hdr(
    target: &Target,
    enable: bool,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    if !current() {
        return Err("HDR 切换已取消".into());
    }
    let enable = u32::from(enable);
    let state2 = SetHdrState {
        header: header(
            SET_HDR_STATE,
            size_of::<SetHdrState>(),
            target.adapter,
            target.target,
        ),
        enable_hdr: enable,
    };
    let mut code = unsafe { display::DisplayConfigSetDeviceInfo(from_ref(&state2).cast()) };
    if code == ERROR_INVALID_PARAMETER.0 as i32 || code == ERROR_NOT_SUPPORTED.0 as i32 {
        if !current() {
            return Err("HDR 切换已取消".into());
        }
        let legacy = display::DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
            header: header(
                display::DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
                size_of::<display::DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(),
                target.adapter,
                target.target,
            ),
            Anonymous: display::DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE_0 { value: enable },
        };
        code = unsafe { display::DisplayConfigSetDeviceInfo(&legacy.header) };
    }
    if code != 0 {
        return Err(format!("HDR 写入失败（{code}）"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct HdrDisplayState {
    pub display_id: String,
    pub name: String,
    pub supported: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HdrToggleReport {
    pub states: Vec<HdrDisplayState>,
    pub matched: usize,
    pub changed: usize,
    pub already_matched: usize,
    pub skipped_unsupported: usize,
    pub failed: Vec<(String, String)>,
}

fn hdr_access(restrict_id: Option<&str>) -> Result<DeviceAccess, String> {
    match restrict_id {
        Some(id) => DeviceAccess::restricted(vec![id.to_string()]),
        None => Ok(DeviceAccess::default()),
    }
}

fn hdr_allowed(access: &DeviceAccess, display_id: &str) -> bool {
    access.allows(&format!("hdr:{display_id}"), Kind::Hdr)
}

pub fn same_hdr_display(candidate: &str, display_id: &str) -> bool {
    if candidate.is_empty() || display_id.is_empty() {
        return false;
    }
    if let Some((prefix, rest)) = candidate.split_once(':') {
        if prefix.eq_ignore_ascii_case("ddc") || prefix.eq_ignore_ascii_case("hdr") {
            return !rest.is_empty() && rest.eq_ignore_ascii_case(display_id);
        }
        if prefix.eq_ignore_ascii_case("wmi") {
            return display_wmi_instance(display_id)
                .is_some_and(|instance| rest.eq_ignore_ascii_case(&instance));
        }
    }
    candidate.eq_ignore_ascii_case(display_id)
}

fn default_test_hdr_states() -> Vec<HdrDisplayState> {
    vec![
        HdrDisplayState {
            display_id: "sim-external".into(),
            name: "模拟 DDC".into(),
            supported: true,
            enabled: false,
        },
        HdrDisplayState {
            display_id: "sim-internal".into(),
            name: "模拟 WMI".into(),
            supported: false,
            enabled: false,
        },
    ]
}

fn test_hdr_store() -> &'static Mutex<Vec<HdrDisplayState>> {
    static STORE: OnceLock<Mutex<Vec<HdrDisplayState>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(default_test_hdr_states()))
}

pub fn hdr_states(
    restrict_id: Option<&str>,
    test_mode: bool,
) -> Result<Vec<HdrDisplayState>, String> {
    let access = hdr_access(restrict_id)?;
    if !access.includes(Kind::Hdr) {
        return Err("设备不在允许的身份列表中，已拒绝硬件请求".into());
    }
    if test_mode {
        let states = test_hdr_store().lock().unwrap_or_else(|e| e.into_inner());
        return Ok(states
            .iter()
            .filter(|state| hdr_allowed(&access, &state.display_id))
            .cloned()
            .collect());
    }
    let topology = targets()?;
    validate_target_identities(&topology)?;
    Ok(topology
        .into_iter()
        .filter(|target| hdr_allowed(&access, &target.id))
        .map(|target| {
            let (supported, enabled) = match query_hdr_state(&target) {
                Ok(Some(true)) => (true, true),
                Ok(Some(false)) => (true, false),
                Ok(None) | Err(_) => (false, false),
            };
            HdrDisplayState {
                display_id: target.id,
                name: target.name,
                supported,
                enabled,
            }
        })
        .collect())
}

pub fn set_hdr_state(
    target_ids: Option<&[String]>,
    enable: bool,
    restrict_id: Option<&str>,
    test_mode: bool,
    current: &(dyn Fn() -> bool + Sync),
) -> Result<HdrToggleReport, String> {
    let access = hdr_access(restrict_id)?;
    if !access.includes(Kind::Hdr) {
        return Err("设备不在允许的身份列表中，已拒绝硬件请求".into());
    }
    if !current() {
        return Err("HDR 切换已取消".into());
    }
    let mut matched = 0;
    let mut changed = 0;
    let mut already_matched = 0;
    let mut skipped_unsupported = 0;
    let mut failed = Vec::new();
    if test_mode {
        let mut store = test_hdr_store().lock().unwrap_or_else(|e| e.into_inner());
        let mut denied = false;
        for state in store.iter_mut() {
            if !current() {
                return Err("HDR 切换已取消".into());
            }
            let wanted = match target_ids {
                Some(ids) => ids
                    .iter()
                    .any(|candidate| same_hdr_display(candidate, &state.display_id)),
                None => true,
            };
            if !wanted {
                continue;
            }
            if !hdr_allowed(&access, &state.display_id) {
                if target_ids.is_some() {
                    denied = true;
                }
                continue;
            }
            matched += 1;
            if !state.supported {
                skipped_unsupported += 1;
            } else if state.enabled == enable {
                already_matched += 1;
            } else {
                state.enabled = enable;
                changed += 1;
            }
        }
        if matched == 0 && denied {
            return Err("设备不在允许的身份列表中，已拒绝硬件请求".into());
        }
        let states = store
            .iter()
            .filter(|state| hdr_allowed(&access, &state.display_id))
            .cloned()
            .collect();
        return Ok(HdrToggleReport {
            states,
            matched,
            changed,
            already_matched,
            skipped_unsupported,
            failed,
        });
    }
    let topology = targets()?;
    validate_target_identities(&topology)?;
    let mut planned = Vec::new();
    let mut denied = false;
    for target in &topology {
        let wanted = match target_ids {
            Some(ids) => ids
                .iter()
                .any(|candidate| same_hdr_display(candidate, &target.id)),
            None => true,
        };
        if !wanted {
            continue;
        }
        if !hdr_allowed(&access, &target.id) {
            if target_ids.is_some() {
                denied = true;
            }
            continue;
        }
        planned.push((target.id.clone(), target.name.clone()));
    }
    if planned.is_empty() && denied {
        return Err("设备不在允许的身份列表中，已拒绝硬件请求".into());
    }
    for (display_id, initial_name) in planned {
        if !current() {
            return Err("HDR 切换已取消".into());
        }
        let fresh = match targets().and_then(|topology| {
            validate_target_identities(&topology)?;
            Ok(topology)
        }) {
            Ok(topology) => topology,
            Err(_) => {
                matched += 1;
                failed.push((initial_name, "显示器拓扑已变化，已停止 HDR 切换".into()));
                break;
            }
        };
        let Some(fresh_target) = fresh
            .iter()
            .find(|target| target.id.eq_ignore_ascii_case(&display_id))
        else {
            matched += 1;
            failed.push((initial_name, "显示器拓扑已变化，已停止 HDR 切换".into()));
            break;
        };
        matched += 1;
        match query_hdr_state(fresh_target) {
            Ok(Some(currently_enabled)) if currently_enabled == enable => {
                already_matched += 1;
                continue;
            }
            Ok(Some(_)) => {}
            Ok(None) => {
                skipped_unsupported += 1;
                continue;
            }
            Err(err) => {
                failed.push((fresh_target.name.clone(), err));
                continue;
            }
        }
        if !current() {
            return Err("HDR 切换已取消".into());
        }
        if let Err(err) = write_target_hdr(fresh_target, enable, current) {
            if !current() {
                return Err("HDR 切换已取消".into());
            }
            failed.push((fresh_target.name.clone(), err));
            continue;
        }
        let mut confirmed = false;
        for attempt in 0..4 {
            if attempt > 0 {
                if !current() {
                    return Err("HDR 切换已取消".into());
                }
                thread::sleep(Duration::from_millis(40));
            }
            if !current() {
                return Err("HDR 切换已取消".into());
            }
            if matches!(query_hdr_state(fresh_target), Ok(Some(state)) if state == enable) {
                confirmed = true;
                break;
            }
        }
        if confirmed {
            changed += 1;
        } else {
            failed.push((fresh_target.name.clone(), "HDR 状态回读未确认".into()));
        }
    }
    let states = if failed.is_empty() {
        hdr_states(restrict_id, false)?
    } else {
        hdr_states(restrict_id, false).unwrap_or_default()
    };
    Ok(HdrToggleReport {
        states,
        matched,
        changed,
        already_matched,
        skipped_unsupported,
        failed,
    })
}

/// A DisplayConfig target whose full identity and active path are checked again
/// before and after the public getter, and before the private setter.
#[derive(Debug)]
pub struct BoundSdr {
    target: Target,
}

fn read_bound_sdr(
    verify: impl Fn() -> Result<(), String>,
    get: impl FnOnce() -> Result<u32, String>,
) -> Result<u32, String> {
    verify()?;
    let raw = get()?;
    verify()?;
    Ok(raw)
}

fn dispatch_sdr_write(
    verify: impl FnOnce() -> Result<(), String>,
    current: &dyn Fn() -> bool,
    set: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    verify()?;
    sdr_white::ensure_current(current)?;
    set()
}

impl BoundSdr {
    fn find(display_id: &str) -> Result<Option<Self>, String> {
        let topology = targets()?;
        validate_target_identities(&topology)?;
        Ok(topology
            .into_iter()
            .find(|target| target.id.eq_ignore_ascii_case(display_id))
            .map(|target| Self { target }))
    }

    pub(crate) fn bind(display_id: &str) -> Result<Self, String> {
        Self::find(display_id)?.ok_or_else(|| "SDR 白级设备已断开或无法唯一绑定".into())
    }

    fn verify_target(&self) -> Result<(), String> {
        let topology = targets()?;
        validate_target_identities(&topology)?;
        if topology
            .iter()
            .any(|current| self.target.same_path(current))
        {
            Ok(())
        } else {
            Err("SDR 白级显示器的连接已变化，请重新选择".into())
        }
    }

    fn read_raw(&self) -> Result<u32, String> {
        let mut info = display::DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: header(
                display::DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size_of::<display::DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
                self.target.adapter,
                self.target.target,
            ),
            SDRWhiteLevel: 0,
        };
        let code = unsafe { display::DisplayConfigGetDeviceInfo(from_mut(&mut info).cast()) };
        if code != 0 {
            return Err(sdr_windows_error("读取", code));
        }
        Ok(info.SDRWhiteLevel)
    }

    pub fn read(&mut self) -> Result<u32, String> {
        read_bound_sdr(|| self.verify_target(), || self.read_raw())
    }

    // Call immediately after binding or checking this path. An HDR switch
    // during the read can leave Windows reporting a remembered SDR white level.
    pub(crate) fn read_active_level(&self) -> Result<Option<u32>, String> {
        let enabled = sdr_hdr_enabled(&self.target)?;
        let raw = enabled.then(|| self.read_raw()).transpose()?;
        if enabled != sdr_hdr_enabled(&self.target)? {
            return Err("读取 SDR 白级时 HDR 状态已变化，请重试".into());
        }
        self.verify_target()?;
        if let Some(raw) = raw.filter(|raw| !sdr_white::valid_raw(*raw)) {
            return Err(format!("当前 SDR 白级原始值 {raw} 超出可恢复量程"));
        }
        Ok(raw)
    }

    pub fn write(&mut self, raw: u32, current: &dyn Fn() -> bool) -> Result<(), String> {
        if !sdr_white::valid_raw(raw) {
            return Err("目标 SDR 白级超出可恢复量程".into());
        }
        self.verify_target()?;
        if !sdr_hdr_enabled(&self.target)? {
            return Err("请先在 Windows 设置中启用该显示器的 HDR，再调整 SDR 白级".into());
        }
        let info = SetSdrWhiteLevel {
            header: header(
                SET_SDR_WHITE_LEVEL,
                size_of::<SetSdrWhiteLevel>(),
                self.target.adapter,
                self.target.target,
            ),
            raw,
            final_value: 1,
            padding: [0; 3],
        };
        dispatch_sdr_write(
            || self.verify_target(),
            current,
            || {
                let code = unsafe { display::DisplayConfigSetDeviceInfo(from_ref(&info).cast()) };
                if code != 0 {
                    return Err(sdr_windows_error("写入", code));
                }
                Ok(())
            },
        )
    }
}

impl sdr_white::Display for BoundSdr {
    fn hdr_enabled(&self) -> Result<bool, String> {
        self.verify_target()?;
        sdr_hdr_enabled(&self.target)
    }

    fn read(&mut self) -> Result<u32, String> {
        BoundSdr::read(self)
    }

    fn write(&mut self, raw: u32, current: &dyn Fn() -> bool) -> Result<(), String> {
        BoundSdr::write(self, raw, current)
    }

    fn read_after_write(
        &mut self,
        expected: u32,
        current: &dyn Fn() -> bool,
    ) -> Result<u32, String> {
        let started = Instant::now();
        loop {
            match BoundSdr::read(self) {
                Ok(actual) if actual == expected || !current() => return Ok(actual),
                Ok(actual) if started.elapsed() >= Duration::from_millis(600) => return Ok(actual),
                Err(error) if !current() || started.elapsed() >= Duration::from_millis(600) => {
                    return Err(error);
                }
                _ => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // EnumDisplayMonitors is synchronous and this vector lives throughout the call.
    unsafe {
        (*(data.0 as *mut Vec<HMONITOR>)).push(monitor);
    }
    BOOL(1)
}

fn normalized(id: &str) -> String {
    id.to_ascii_lowercase()
}
fn id_prefix(kind: Kind) -> &'static str {
    match kind {
        Kind::External => "ddc:",
        Kind::Internal => "wmi:",
        Kind::Hdr => "hdr:",
    }
}
#[derive(Clone, Default)]
struct DeviceAccess(Option<BTreeSet<String>>, Option<Vec<String>>);
impl DeviceAccess {
    fn restricted(ids: Vec<String>) -> Result<Self, String> {
        if ids.is_empty()
            || ids.iter().any(|id| {
                id.trim() != id
                    || ![Kind::External, Kind::Internal, Kind::Hdr]
                        .iter()
                        .any(|kind| {
                            id.starts_with(id_prefix(*kind)) && id.len() > id_prefix(*kind).len()
                        })
            })
        {
            return Err("限定设备需要非空的完整 ddc:/wmi:/hdr: 身份列表".into());
        }
        Ok(Self(
            Some(ids.iter().map(|id| normalized(id)).collect()),
            None,
        ))
    }
    fn allows(&self, id: &str, kind: Kind) -> bool {
        id.starts_with(id_prefix(kind))
            && id.len() > id_prefix(kind).len()
            && self
                .0
                .as_ref()
                .is_none_or(|ids| ids.contains(&normalized(id)))
            && display_is_selected(id, self.1.as_deref())
    }
    fn includes(&self, kind: Kind) -> bool {
        self.1.as_ref().is_none_or(|ids| !ids.is_empty())
            && self
                .0
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|id| id.starts_with(id_prefix(kind))))
    }
    fn selected(&self, selected: Option<&[String]>) -> Self {
        Self(self.0.clone(), selected.map(<[String]>::to_vec))
    }
    fn wmi_query(&self, brightness: bool) -> Option<String> {
        let instances: Option<BTreeSet<String>> = match (&self.0, &self.1) {
            (None, None) => None,
            (Some(ids), _) => Some(
                ids.iter()
                    .filter(|id| self.allows(id, Kind::Internal))
                    .filter_map(|id| id.strip_prefix("wmi:").map(str::to_owned))
                    .collect(),
            ),
            (None, Some(displays)) => Some(
                displays
                    .iter()
                    .filter_map(|id| display_wmi_instance(id))
                    .collect(),
            ),
        };
        let fields = if brightness { "*" } else { "InstanceName" };
        let mut query = format!("SELECT {fields} FROM WmiMonitorBrightness WHERE Active = TRUE");
        if let Some(instances) = instances {
            if instances.is_empty() {
                return None;
            }
            let clauses: Vec<_> = instances
                .into_iter()
                .map(|instance| {
                    let escaped = instance.replace('\\', "\\\\").replace('\'', "\\'");
                    format!("InstanceName = '{escaped}'")
                })
                .collect();
            query.push_str(" AND (");
            query.push_str(&clauses.join(" OR "));
            query.push(')');
        }
        Some(query)
    }
    fn intersect(&self, entries: &[Device]) -> Self {
        Self(
            Some(
                entries
                    .iter()
                    .filter(|d| self.allows(&d.id, d.kind))
                    .map(|d| normalized(&d.id))
                    .collect(),
            ),
            None,
        )
    }
}
type TopologyKey = Vec<(String, String, u32, i32, u32, bool)>;
fn topology_key(topology: &[Target]) -> TopologyKey {
    let mut key: Vec<_> = topology
        .iter()
        .map(|t| {
            (
                t.id.clone(),
                t.source.clone(),
                t.adapter.LowPart,
                t.adapter.HighPart,
                t.target,
                t.internal,
            )
        })
        .collect();
    key.sort();
    key
}
fn reusable_snapshot(
    previous: Option<&TopologyKey>,
    current: &TopologyKey,
    entries: &[Device],
    has_resource: impl Fn(&Device) -> bool,
) -> bool {
    previous == Some(current)
        && entries
            .iter()
            .all(|d| d.kind != Kind::Hdr && d.access == BrightnessAccess::Dxva2 && has_resource(d))
}
fn validate_recovery_entries(access: &DeviceAccess, entries: &[Device]) -> Result<(), String> {
    let mut identities = BTreeSet::new();
    for d in entries {
        if !access.allows(&d.id, d.kind) {
            return Err("设备不在允许的身份列表中，已拒绝硬件请求".into());
        }
        if !identities.insert((d.kind, normalized(&d.id))) {
            return Err("恢复记录存在重复设备身份，已拒绝硬件请求".into());
        }
        if d.min > d.value
            || d.value > d.max
            || (d.access.is_vcp()
                && (d.kind != Kind::External
                    || d.min != 0
                    || !(1..=u32::from(u16::MAX)).contains(&d.max)
                    || !d
                        .access
                        .vcp_code()
                        .is_some_and(BrightnessAccess::is_safe_custom_vcp)
                    || d.id
                        .strip_prefix("ddc:")
                        .is_none_or(|id| !valid_display_id(id))))
            || match d.kind {
                Kind::External => false,
                Kind::Internal => d.min != 0 || d.max != 100,
                Kind::Hdr => d.min != 0 || d.max != 1,
            }
        {
            return Err("恢复记录的亮度范围无效，已拒绝硬件请求".into());
        }
    }
    Ok(())
}
fn validate_target_identities(topology: &[Target]) -> Result<(), String> {
    let mut identities = BTreeSet::new();
    if topology
        .iter()
        .any(|target| !identities.insert(normalized(&target.id)))
    {
        return Err("显示拓扑存在重复设备身份，已拒绝绑定物理屏".into());
    }
    Ok(())
}
const DDC_BRIGHTNESS_CODE: u8 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExternalBrightnessRange {
    access: BrightnessAccess,
    min: u32,
    max: u32,
}

impl ExternalBrightnessRange {
    fn from_device(device: &Device) -> Self {
        Self {
            access: device.access,
            min: device.min,
            max: device.max,
        }
    }

    fn matches_device(self, device: &Device) -> bool {
        self.access == device.access
            && (self.min..=self.max).contains(&device.value)
            && (!self.access.is_vcp() || self == Self::from_device(device))
    }

    fn sample(handle: HANDLE, access: BrightnessAccess) -> Result<(Self, u32), String> {
        let (min, value, max) = match access.vcp_code() {
            None => Native::ddc_read(handle)?,
            Some(code) => {
                // The continuous VCP reply supplies a current value and a
                // maximum. Only explicit VCP routes use a zero-based range.
                let reading = read_vcp(handle, code)?;
                let maximum = reading
                    .maximum
                    .ok_or_else(|| format!("DDC/CI VCP 0x{code:02X} 亮度量程无效"))?;
                (0, reading.current, maximum)
            }
        };
        Ok((Self { access, min, max }, value))
    }

    fn verify_live_range(self, live: Self) -> Result<(), String> {
        if let Some(code) = self.access.vcp_code() {
            if self != live {
                return Err(format!(
                    "DDC/CI VCP 0x{code:02X} 亮度量程已从 {}–{} 变为 {}–{}，保留恢复记录",
                    self.min, self.max, live.min, live.max
                ));
            }
        }
        Ok(())
    }

    fn read(self, handle: HANDLE) -> Result<u32, String> {
        let (live, value) = Self::sample(handle, self.access)?;
        self.verify_live_range(live)?;
        Ok(value)
    }

    fn write(self, handle: HANDLE, value: u32) -> Result<(), String> {
        if !(self.min..=self.max).contains(&value) {
            return Err("原亮度超出现设备范围，保留恢复记录".into());
        }
        match self.access.vcp_code() {
            None => {
                if unsafe { display::SetMonitorBrightness(handle, value) } == 0 {
                    return Err(os_error("DDC 调光失败"));
                }
            }
            Some(code) => {
                if unsafe { display::SetVCPFeature(handle, code, value) } == 0 {
                    return Err(os_error(&format!("DDC/CI VCP 0x{code:02X} 调光失败")));
                }
            }
        }
        Ok(())
    }
}

struct ExternalBrightnessBinding<P> {
    physical: P,
    range: ExternalBrightnessRange,
}

type BoundExternal<P> = BTreeMap<String, ExternalBrightnessBinding<P>>;

fn bind_external_baselines<P>(
    entries: &[Device],
    mut candidates: BTreeMap<String, P>,
) -> BoundExternal<P> {
    entries
        .iter()
        .filter(|d| d.kind == Kind::External)
        .filter_map(|device| {
            let physical = candidates.remove(&normalized(&device.id))?;
            Some((
                device.id.clone(),
                ExternalBrightnessBinding {
                    physical,
                    range: ExternalBrightnessRange::from_device(device),
                },
            ))
        })
        .collect()
}
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct NativeStats {
    pub full_scans: u32,
    pub reused_restores: u32,
    pub restore_rebinds: u32,
}

pub type VcpReports = BTreeMap<String, Result<VcpReport, String>>;

#[derive(Default)]
struct ExternalScan {
    inventory: Inventory,
    brightness: BoundExternal<Physical>,
    targets: BTreeMap<String, Target>,
    vcp_reports: VcpReports,
}

/// A physical binding for one request, with a fresh read before each write.
#[derive(Debug)]
pub struct BoundVcp {
    id: String,
    target: Target,
    physical: Physical,
    writable: BTreeMap<u8, AdvertisedVcp>,
    last_read: Option<(u8, VcpReading)>,
}

impl BoundVcp {
    pub fn report(&mut self) -> Result<VcpReport, String> {
        self.report_with_custom(None)
    }

    pub fn report_with_custom(&mut self, custom: Option<u8>) -> Result<VcpReport, String> {
        self.writable.clear();
        self.last_read = None;
        let handle = self.physical.handle();
        let mut report = Native::read_vcp_capabilities(handle)?;
        if let Some(code) = custom {
            if !report
                .advertised
                .iter()
                .any(|feature| feature.code == code && feature.is_custom_candidate())
            {
                return Err(format!("未声明可读取的自定义 VCP 0x{code:02X}"));
            }
            report.readbacks.push(VcpReadback {
                code,
                value: read_vcp(handle, code).and_then(|reading| {
                    reading
                        .maximum
                        .map(|_| reading)
                        .ok_or_else(|| format!("VCP 0x{code:02X} 缺少连续读数与量程"))
                }),
            });
        }
        self.writable.extend(
            report
                .advertised
                .iter()
                .filter(|feature| {
                    matches!(feature.code, 0x12 | 0x60 | 0x62)
                        || custom == Some(feature.code) && feature.is_custom_candidate()
                })
                .map(|feature| (feature.code, feature.clone())),
        );
        Ok(report)
    }

    fn validate(&self, device_id: &str, code: u8) -> Result<&AdvertisedVcp, String> {
        if !self.id.eq_ignore_ascii_case(device_id) {
            return Err("VCP 设备身份与当前绑定不一致".into());
        }
        self.writable
            .get(&code)
            .ok_or_else(|| format!("VCP 0x{code:02X} 未声明为可用的显示属性"))
    }

    fn verify_target(&self) -> Result<(), String> {
        let topology = targets()?;
        validate_target_identities(&topology)?;
        if topology.iter().any(|target| {
            self.target.id.eq_ignore_ascii_case(&target.id)
                && self.target.source.eq_ignore_ascii_case(&target.source)
                && self.target.adapter == target.adapter
                && self.target.target == target.target
                && !target.internal
        }) {
            Ok(())
        } else {
            Err("VCP 显示器连接已变化，未写入设备".into())
        }
    }
}

impl VcpBackend for BoundVcp {
    fn read(&mut self, device_id: &str, code: u8) -> Result<VcpReading, String> {
        self.last_read = None;
        self.validate(device_id, code)?;
        let reading = read_vcp(self.physical.handle(), code)?;
        self.last_read = Some((code, reading.clone()));
        Ok(reading)
    }

    fn write(&mut self, device_id: &str, code: u8, value: u32) -> Result<(), String> {
        let (_, reading) = self
            .last_read
            .take()
            .filter(|(read_code, _)| *read_code == code)
            .ok_or("VCP 缺少同一属性的实时读数")?;
        let feature = self.validate(device_id, code)?;
        feature.validate_write(&reading, reading.current)?;
        feature.validate_write(&reading, value)?;
        self.verify_target()?;
        if unsafe { display::SetVCPFeature(self.physical.handle(), code, value) } == 0 {
            return Err(os_error(&format!("DDC/CI VCP 0x{code:02X} 写入失败")));
        }
        Ok(())
    }

    fn write_recovery(&mut self, device_id: &str, code: u8, value: u32) -> Result<(), String> {
        let (_, reading) = self
            .last_read
            .take()
            .filter(|(read_code, _)| *read_code == code)
            .ok_or("VCP 缺少同一属性的实时读数")?;
        let feature = self.validate(device_id, code)?;
        // Recovery may restore from an out-of-range/unadvertised post-failure state;
        // validate the target original value rather than blocking on broken `reading.current`.
        feature.validate_write(&reading, value)?;
        self.verify_target()?;
        if unsafe { display::SetVCPFeature(self.physical.handle(), code, value) } == 0 {
            return Err(os_error(&format!("DDC/CI VCP 0x{code:02X} 写入失败")));
        }
        Ok(())
    }

    fn read_after_write(
        &mut self,
        device_id: &str,
        code: u8,
        expected: u32,
        is_current: &dyn Fn() -> bool,
    ) -> Result<VcpReading, String> {
        // MCCS 2.2a §6.3 recommends >= 50 ms settle time after SetVCPFeature.
        let started = Instant::now();
        loop {
            match self.read(device_id, code) {
                Ok(reading) if reading.current == expected || !is_current() => return Ok(reading),
                Ok(reading) if started.elapsed() >= Duration::from_millis(500) => {
                    return Ok(reading);
                }
                Err(error) if !is_current() || started.elapsed() >= Duration::from_millis(500) => {
                    return Err(error);
                }
                _ => thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

fn read_vcp(handle: HANDLE, code: u8) -> Result<VcpReading, String> {
    let mut current = 0;
    let mut maximum = 0;
    let mut code_type = display::MC_MOMENTARY;
    let success = unsafe {
        display::GetVCPFeatureAndVCPFeatureReply(
            handle,
            code,
            Some(&mut code_type),
            &mut current,
            Some(&mut maximum),
        )
    };
    if success == 0 {
        return Err(os_error(&format!("DDC/CI VCP 0x{code:02X} 读取失败")));
    }
    // Discrete controls ignore the optional maximum even if the driver sets it.
    let maximum = ((matches!(code, DDC_BRIGHTNESS_CODE | 0x12 | 0x62) || is_custom_vcp_code(code))
        && code_type == display::MC_SET_PARAMETER
        && (1..=u32::from(u16::MAX)).contains(&maximum)
        && current <= maximum)
        .then_some(maximum);
    Ok(VcpReading { current, maximum })
}

const DDC_POWER_CODE: u8 = 0xD6;
const DDC_WAKE: u32 = 0x01;
const DDC_DPMS_OFF: u32 = 0x04;
const DDC_POWER_OFF: u32 = 0x05;
const DDC_POWER_CANCELLED: &str = "物理电源请求已取消";

fn execute_ddc_power(
    request: &mut PhysicalRequestResult,
    advertised: &[AdvertisedVcp],
    off_mode: DdcOffMode,
    current: &(dyn Fn() -> bool + Sync),
    mut read: impl FnMut() -> Result<VcpReading, String>,
    verify_target: impl FnOnce() -> Result<(), String>,
    write: impl FnOnce(u32) -> Result<(), String>,
) -> Result<(), String> {
    let feature = advertised
        .iter()
        .find(|feature| feature.code == DDC_POWER_CODE)
        .ok_or("目标显示器未声明 DDC/CI 电源属性 0xD6")?;
    let before = read()?;
    if !current() {
        return Err(DDC_POWER_CANCELLED.into());
    }
    if !(DDC_WAKE..=DDC_POWER_OFF).contains(&before.current) {
        return Err(format!("DDC/CI 电源原始读数无效：0x{:02X}", before.current));
    }
    let expected = match (request.requested, off_mode) {
        (PhysicalPower::On, _) => DDC_WAKE,
        (PhysicalPower::Off, DdcOffMode::PowerOff) => DDC_POWER_OFF,
        (PhysicalPower::Off, DdcOffMode::DpmsOff) => DDC_DPMS_OFF,
    };
    feature.validate_write(&before, expected)?;
    if request.requested == PhysicalPower::Off {
        // The journal restores this device with the canonical wake command.
        feature.validate_write(&before, DDC_WAKE)?;
    }
    verify_target()?;
    if !current() {
        return Err(DDC_POWER_CANCELLED.into());
    }
    if expected != DDC_POWER_OFF && before.current == expected {
        request.confirmed = true;
        return Ok(());
    }
    if let Err(error) = write(expected) {
        request.reconnect_required = request.requested == PhysicalPower::Off;
        return Err(error);
    }
    request.sent = true;
    if expected == DDC_POWER_OFF {
        // MCCS 2.2a §8.3 treats 0x05 like the monitor's power button.
        // Communication may stop and the display may need a manual wake.
        request.reconnect_required = true;
        return Ok(());
    }
    let verify_started = Instant::now();
    loop {
        match read() {
            Ok(after) if after.current == expected => {
                request.confirmed = true;
                return Ok(());
            }
            Ok(after) => {
                if !current() || verify_started.elapsed() >= Duration::from_millis(800) {
                    return Err(format!(
                        "DDC/CI 0xD6 请求 0x{expected:02X}，回读 0x{:02X}",
                        after.current
                    ));
                }
            }
            Err(error) => {
                if !current() || verify_started.elapsed() >= Duration::from_millis(800) {
                    request.reconnect_required = true;
                    return Err(format!("DDC/CI 0xD6 已发送，无法确认电源状态：{error}"));
                }
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
}

pub struct Native {
    brightness: BoundExternal<Physical>,
    brightness_preferences: BTreeMap<String, BrightnessAccess>,
    targets: BTreeMap<String, Target>,
    wmi: Option<Wmi>,
    access: DeviceAccess,
    snapshot: Option<TopologyKey>,
    stats: NativeStats,
    cancel_state: Option<(Arc<AtomicU64>, Option<u64>)>,
    pub test_mode: bool,
}
impl Native {
    pub fn new(test_mode: bool) -> Self {
        Self {
            brightness: BTreeMap::new(),
            brightness_preferences: BTreeMap::new(),
            targets: BTreeMap::new(),
            wmi: None,
            access: DeviceAccess::default(),
            snapshot: None,
            stats: NativeStats::default(),
            cancel_state: None,
            test_mode,
        }
    }
    pub fn with_generation(mut self, generation: Arc<AtomicU64>) -> Self {
        self.cancel_state = Some((generation, None));
        self
    }
    /// A fail-closed hardware test backend. Restrictions apply before physical
    /// enumeration as well as to every direct read/write/apply entry point.
    pub fn restricted_to(ids: Vec<String>) -> Result<Self, String> {
        Ok(Self {
            access: DeviceAccess::restricted(ids)?,
            ..Self::new(false)
        })
    }
    pub fn stats(&self) -> NativeStats {
        self.stats
    }

    fn read_vcp_advertisement(handle: HANDLE) -> Result<Vec<AdvertisedVcp>, String> {
        let mut length = 0;
        if unsafe { display::GetCapabilitiesStringLength(handle, &mut length) } == 0 {
            return Err(os_error("DDC/CI VCP 能力长度读取失败"));
        }
        if !(2..=65_536).contains(&length) {
            return Err(format!("DDC/CI 能力字符串长度异常：{length}"));
        }
        let mut buffer = vec![0_u8; length as usize];
        if unsafe { display::CapabilitiesRequestAndCapabilitiesReply(handle, &mut buffer) } == 0 {
            return Err(os_error("DDC/CI VCP 能力读取失败"));
        }
        let length = buffer
            .iter()
            .position(|byte| *byte == 0)
            .ok_or("DDC/CI 能力字符串缺少结束符")?;
        // Non-UTF-8 OEM/Latin-1 bytes inside model(...) metadata must not abort ASCII vcp(...) parsing.
        let text = String::from_utf8_lossy(&buffer[..length]);
        parse_capabilities(&text)
    }

    /// Read the MCCS advertisement from a bound device.
    fn read_vcp_capabilities(handle: HANDLE) -> Result<VcpReport, String> {
        let advertised = Self::read_vcp_advertisement(handle)?;
        Ok(Self::read_vcp_report(handle, advertised))
    }

    fn read_vcp_report(handle: HANDLE, advertised: Vec<AdvertisedVcp>) -> VcpReport {
        let readbacks = read_advertised_values(&advertised, |code| read_vcp(handle, code));
        VcpReport {
            advertised,
            readbacks,
        }
    }

    pub fn probe(&mut self) -> Result<(Inventory, VcpReports), String> {
        self.scan_with_access(ScanRequest::all(), self.access.clone(), true)
    }

    pub fn bind_sdr(&self, device_id: &str) -> Result<BoundSdr, String> {
        BoundSdr::bind(self.sdr_identity(device_id)?)
    }

    fn sdr_identity<'a>(&self, device_id: &'a str) -> Result<&'a str, String> {
        self.ensure_allowed(device_id, Kind::Hdr)?;
        let id = device_id
            .strip_prefix("hdr:")
            .filter(|id| valid_display_id(id))
            .ok_or("SDR 白级绑定需要完整的 hdr: 显示器身份")?;
        if self.test_mode {
            return Err("测试模式禁止访问真实 SDR 白级设备".into());
        }
        Ok(id)
    }

    fn apply_with_sdr<R>(
        &mut self,
        changes: &[SdrChange],
        current: &(dyn Fn() -> bool + Sync),
        local: impl FnOnce(&mut Self) -> R,
    ) -> (R, Vec<SdrChangeResult>) {
        if changes.is_empty() {
            return (local(self), Vec::new());
        }
        let batch_start = Instant::now();
        let mut counts = BTreeMap::<_, usize>::new();
        for change in changes {
            *counts.entry(normalized(&change.device_id)).or_default() += 1;
        }
        let checked: Vec<_> = changes
            .iter()
            .map(|change| {
                let id = self.sdr_identity(&change.device_id)?;
                if counts[&normalized(&change.device_id)] > 1 {
                    return Err("同一显示器收到重复的 SDR 白级请求".into());
                }
                if !sdr_white::valid_raw(change.before) || !sdr_white::valid_raw(change.value) {
                    return Err("SDR 白级原始值或目标值超出可恢复量程".into());
                }
                Ok(id)
            })
            .collect();
        let jobs = changes
            .iter()
            .zip(&checked)
            .filter_map(|(change, check)| check.as_ref().ok().map(|&id| (change, id)))
            .collect();
        // SDR and DDC jobs overlap while WMI stays on the calling thread.
        let (results, local) = parallel_with_local(
            jobs,
            |(change, id)| {
                if !current() {
                    return SdrChangeResult {
                        logical_id: change.logical_id.clone(),
                        device_id: change.device_id.clone(),
                        requested: change.value,
                        before: change.before,
                        after: None,
                        confirmed: false,
                        verify_reads: 0,
                        elapsed_ms: batch_start.elapsed().as_secs_f64() * 1000.0,
                        error: None,
                    };
                }
                let mut bound = match BoundSdr::bind(id) {
                    Ok(bound) => bound,
                    Err(error) => {
                        return SdrChangeResult::failed(
                            change,
                            format!("{}：{error}", change.name),
                        );
                    }
                };
                confirm_sdr_change_after_snapshot(
                    &mut bound,
                    change,
                    current,
                    batch_start,
                    |bound| {
                        bound.verify_target()?;
                        bound
                            .read_active_level()?
                            .ok_or_else(|| SDR_HDR_INACTIVE.into())
                    },
                    |bound, value| bound.write(value, current),
                )
            },
            || local(self),
        );
        let mut results = results.into_iter();
        let output: Vec<_> = changes
            .iter()
            .zip(checked)
            .map(|(change, check)| match check {
                Ok(_) => match results.next() {
                    Some(Ok(result)) => result,
                    _ => SdrChangeResult::failed(
                        change,
                        "SDR 调光线程无法启动或异常结束，恢复记录已保留".into(),
                    ),
                },
                Err(error) => SdrChangeResult::failed(change, error),
            })
            .collect();
        if output.iter().any(|result| !result.confirmed) {
            self.snapshot = None;
        }
        (local, output)
    }

    /// Acquire only the requested, uniquely mapped external monitor. Discovery
    /// here never relies on the high-level brightness API or its handle cache.
    pub fn bind_vcp(&self, device_id: &str) -> Result<BoundVcp, String> {
        self.ensure_allowed(device_id, Kind::External)?;
        let id = device_id
            .strip_prefix("ddc:")
            .filter(|id| valid_display_id(id))
            .ok_or("VCP 绑定要求完整的 ddc: 显示器身份")?;
        if self.test_mode {
            return Err("测试模式禁止访问真实 VCP 设备".into());
        }
        let selected = [id.to_owned()];
        let access = self.access.selected(Some(&selected));
        let expected_id = normalized(device_id);
        let topology = targets()?;
        let (mut monitors, warnings) = discover_physical(&topology, &access)?;
        let (_, physical) = monitors.remove(&expected_id).ok_or_else(|| {
            if warnings.is_empty() {
                "VCP 显示器已断开或无法唯一绑定".into()
            } else {
                format!("VCP 显示器无法绑定：{}", warnings.join("；"))
            }
        })?;
        let target = topology
            .into_iter()
            .find(|target| target.id.eq_ignore_ascii_case(id) && !target.internal)
            .ok_or("无法核对已绑定的 VCP 显示器路径")?;
        Ok(BoundVcp {
            id: expected_id,
            target,
            physical,
            writable: BTreeMap::new(),
            last_read: None,
        })
    }

    /// Apply DDC/CI power only to the independently selected external
    /// identities. An absent or empty selection sends no requests. The caller
    /// must persist recovery state before invoking this method.
    pub fn apply_selected_ddc_power(
        &mut self,
        selected: Option<&[String]>,
        power: PhysicalPower,
        off_mode: DdcOffMode,
        current: &(dyn Fn() -> bool + Sync),
    ) -> PhysicalOperationResult {
        let mut seen = BTreeSet::new();
        let mut connected_after = Vec::new();
        let mut pending_after = Vec::new();
        let mut requests = Vec::new();
        for id in selected.unwrap_or_default() {
            let mut request = PhysicalRequestResult {
                device_id: id.clone(),
                path: PhysicalPath::DdcCiVcpD6,
                requested: power,
                sent: false,
                confirmed: false,
                reconnect_required: false,
                error: None,
            };
            let mut reachable = false;
            request.error = (|| {
                if !current() {
                    return Err(DDC_POWER_CANCELLED.into());
                }
                let stripped = id
                    .split_once(':')
                    .filter(|(prefix, _)| prefix.eq_ignore_ascii_case("ddc"))
                    .map_or(id.as_str(), |(_, rest)| rest);
                let id = format!("ddc:{stripped}");
                if !seen.insert(normalized(&id)) {
                    return Err("物理电源请求包含重复显示器身份".into());
                }
                let binding = self.bind_vcp(&id)?;
                let handle = binding.physical.handle();
                let advertised = Self::read_vcp_advertisement(handle)?;
                execute_ddc_power(
                    &mut request,
                    &advertised,
                    off_mode,
                    current,
                    || {
                        let reading = read_vcp(handle, DDC_POWER_CODE);
                        reachable = reading.is_ok();
                        reading
                    },
                    || binding.verify_target(),
                    |value| {
                        if unsafe { display::SetVCPFeature(handle, DDC_POWER_CODE, value) } == 0 {
                            return Err(os_error("DDC/CI VCP 0xD6 写入失败"));
                        }
                        Ok(())
                    },
                )
            })()
            .err();
            if request.sent || request.reconnect_required {
                self.snapshot = None;
            }
            if reachable && !request.reconnect_required {
                connected_after.push(id.clone());
            }
            if !request.confirmed
                && (request.reconnect_required || request.sent || power == PhysicalPower::On)
            {
                pending_after.push(id.clone());
            }
            requests.push(request);
        }
        PhysicalOperationResult {
            requests,
            connected_after,
            pending_after,
        }
    }
    fn ensure_allowed(&self, id: &str, kind: Kind) -> Result<(), String> {
        if self.access.allows(id, kind) {
            Ok(())
        } else {
            Err("设备不在允许的身份列表中，已拒绝硬件请求".into())
        }
    }
    fn ddc_read(handle: HANDLE) -> Result<(u32, u32, u32), String> {
        unsafe {
            let (mut min, mut value, mut max) = (0, 0, 0);
            if display::GetMonitorBrightness(handle, &mut min, &mut value, &mut max) == 0 {
                return Err(os_error("DDC 亮度读取失败"));
            }
            if min >= max || !(min..=max).contains(&value) {
                return Err(format!(
                    "DDC 亮度读数或量程无效（{value}，范围 {min}–{max}）"
                ));
            }
            Ok((min, value, max))
        }
    }
    fn cancel_guard(&self) -> Option<(Arc<AtomicU64>, u64)> {
        self.cancel_state.as_ref().and_then(|(current, expected)| {
            expected.map(|expected| (Arc::clone(current), expected))
        })
    }
    fn run_wmi_with_reconnect<T>(
        &mut self,
        op: impl Fn(&mut Wmi, Instant, &dyn Fn() -> bool) -> Result<T, String>,
    ) -> Result<T, String> {
        let cancel_guard = self.cancel_guard();
        let is_cancelled = move || {
            cancel_guard
                .as_ref()
                .is_some_and(|(current, expected)| current.load(Ordering::Acquire) != *expected)
        };
        if is_cancelled() {
            return Err(WMI_CANCELLED.into());
        }
        let total_deadline = Instant::now() + WMI_QUERY_BUDGET;
        let first_deadline = (Instant::now() + WMI_FIRST_ATTEMPT_BUDGET).min(total_deadline);
        let had_existing = self.wmi.is_some();
        let first = (|| {
            if self.wmi.is_none() {
                if is_cancelled() {
                    return Err(WMI_CANCELLED.into());
                }
                self.wmi = Some(Wmi::connect()?);
            }
            let wmi = self.wmi.as_mut().ok_or_else(|| "WMI 不可用".to_string())?;
            op(wmi, first_deadline, &is_cancelled)
        })();
        let prep_retryable = self
            .wmi
            .as_ref()
            .and_then(|wmi| wmi.preparation_error.as_deref())
            .is_some_and(is_retryable_wmi_error);
        let should_retry = match &first {
            Ok(_) => prep_retryable,
            Err(err) => {
                !err.contains(WMI_CANCELLED) && (had_existing || is_retryable_wmi_error(err))
            }
        };
        if !should_retry {
            if first.is_err() {
                self.wmi = None;
            }
            return first;
        }
        // Reconnect within the same total scan budget; a stale provider proxy or
        // transient preparation timeout must not persist across scans and COM is
        // released on this same worker thread even if retry is skipped/cancelled.
        self.wmi = None;
        if is_cancelled() {
            return Err(WMI_CANCELLED.into());
        }
        if total_deadline.saturating_duration_since(Instant::now()) <= WMI_RECONNECT_DELAY {
            return first;
        }
        if !sleep_until_or_cancelled(WMI_RECONNECT_DELAY, &is_cancelled) {
            return Err(WMI_CANCELLED.into());
        }
        if total_deadline
            .saturating_duration_since(Instant::now())
            .is_zero()
        {
            return first;
        }
        let retry = (|| {
            if is_cancelled() {
                return Err(WMI_CANCELLED.into());
            }
            self.wmi = Some(Wmi::connect()?);
            let wmi = self.wmi.as_mut().ok_or_else(|| "WMI 不可用".to_string())?;
            op(wmi, total_deadline, &is_cancelled)
        })();
        match retry {
            Ok(value) => Ok(value),
            Err(retry_err) => {
                self.wmi = None;
                if retry_err.contains(WMI_CANCELLED) {
                    return Err(retry_err);
                }
                // If the first attempt already produced a valid brightness read
                // and only method preparation hit a transient error, preserve
                // that reading while keeping `self.wmi = None` so subsequent
                // writes fail closed instead of using a broken method binding.
                match first {
                    Ok(first_value) => Ok(first_value),
                    Err(_) => Err(retry_err),
                }
            }
        }
    }
    fn scan_internal(
        &mut self,
        access: &DeviceAccess,
        requested: bool,
    ) -> Result<Vec<(String, u32)>, String> {
        if !requested {
            return Ok(Vec::new());
        }
        self.run_wmi_with_reconnect(|wmi, deadline, is_cancelled| {
            wmi.values_until(access, deadline, is_cancelled)
        })
    }
    fn rebind_internal(&mut self, access: &DeviceAccess, requested: bool) -> Result<(), String> {
        if !requested {
            return Ok(());
        }
        self.run_wmi_with_reconnect(|wmi, deadline, is_cancelled| {
            wmi.discover_paths_until(access, false, deadline, is_cancelled)
                .map(|_| ())
        })
    }
    fn rebind_resources(&mut self, entries: &[Device]) -> Result<Vec<String>, String> {
        validate_recovery_entries(&self.access, entries)?;
        self.snapshot = None;
        self.brightness.clear();
        self.targets.clear();
        if let Some(wmi) = &mut self.wmi {
            wmi.paths.clear();
        }
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        self.stats.restore_rebinds = self.stats.restore_rebinds.saturating_add(1);
        if self.test_mode {
            return Ok(vec!["测试模式：未重新绑定真实硬件".into()]);
        }
        let access = self.access.intersect(entries);
        let request = ScanRequest::from_devices(entries);
        let mut warnings = Vec::new();
        let topology = if request.external || request.hdr {
            match targets().and_then(|topology| {
                validate_target_identities(&topology)?;
                Ok(topology)
            }) {
                Ok(topology) => topology,
                Err(error) => {
                    warnings.push(error);
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let jobs = if request.external && !topology.is_empty() {
            vec![()]
        } else {
            Vec::new()
        };
        let (external, internal) = parallel_with_local(
            jobs,
            |_| rebind_external_brightness(&topology, &access, entries),
            || self.rebind_internal(&access, request.internal),
        );
        if let Some(result) = external.into_iter().next() {
            match result {
                Ok(Ok((bindings, notes))) => {
                    warnings.extend(notes);
                    self.brightness = bindings;
                }
                Ok(Err(error)) => warnings.push(format!("外屏绑定不可用：{error}")),
                Err(_) => warnings.push("外屏绑定线程异常结束".into()),
            }
        }
        if let Err(error) = internal {
            warnings.push(format!("内置屏绑定不可用：{error}"));
        }
        for entry in entries.iter().filter(|d| d.kind == Kind::Hdr) {
            if let Some(target) = topology
                .iter()
                .find(|t| normalized(&format!("hdr:{}", t.id)) == normalized(&entry.id))
            {
                self.targets.insert(normalized(&entry.id), target.clone());
            }
        }
        // Device.value and the journal retain the pre-dark baseline. VCP
        // bindings validate the current range without retaining dimmed values.
        Ok(warnings)
    }
    fn scan_with_access(
        &mut self,
        mut request: ScanRequest,
        access: DeviceAccess,
        probe_vcp: bool,
    ) -> Result<(Inventory, VcpReports), String> {
        self.stats.full_scans = self.stats.full_scans.saturating_add(1);
        self.snapshot = None;
        self.brightness.clear();
        self.targets.clear();
        if let Some(wmi) = &mut self.wmi {
            wmi.paths.clear();
        }
        let mut inventory = Inventory::default();
        let mut vcp_reports = VcpReports::new();
        if self.test_mode {
            inventory
                .warnings
                .push("测试模式：未修改亮度、HDR 或系统光标".into());
            return Ok((inventory, vcp_reports));
        }
        request.external &= access.includes(Kind::External);
        request.internal &= access.includes(Kind::Internal);
        request.hdr &= access.includes(Kind::Hdr);
        if !request.external && !request.internal && !request.hdr {
            return Ok((inventory, vcp_reports));
        }
        let (topology, verified) = match targets() {
            Ok(t) => (t, true),
            Err(error) => {
                inventory.warnings.push(error);
                (Vec::new(), false)
            }
        };
        let jobs = if request.external || request.hdr {
            vec![request]
        } else {
            Vec::new()
        };
        // Start discovery/HDR/physical enumeration before touching COM. The
        // original worker prepares WMI concurrently, without moving COM objects.
        let brightness_preferences = self.brightness_preferences.clone();
        let (external, internal) = parallel_with_local(
            jobs,
            |request| {
                discover_external(
                    &topology,
                    request,
                    &access,
                    &brightness_preferences,
                    probe_vcp,
                )
            },
            || self.scan_internal(&access, request.internal),
        );
        if let Some(external) = external.into_iter().next() {
            let external = external.map_err(|_| "外屏扫描线程异常结束")??;
            inventory.devices.extend(external.inventory.devices);
            inventory.warnings.extend(external.inventory.warnings);
            self.brightness = external.brightness;
            self.targets = external.targets;
            vcp_reports = external.vcp_reports;
        }
        match internal {
            Ok(values) => {
                inventory
                    .devices
                    .extend(values.into_iter().map(|(id, value)| Device {
                        id: format!("wmi:{id}"),
                        name: "内置屏".into(),
                        kind: Kind::Internal,
                        access: BrightnessAccess::Dxva2,
                        min: 0,
                        value,
                        max: 100,
                    }));
            }
            Err(error) => inventory
                .warnings
                .push(format!("内置屏调光不可用：{error}")),
        }
        if verified {
            self.snapshot = Some(topology_key(&topology));
        }
        Ok((inventory, vcp_reports))
    }
    fn brightness_binding(&self, id: &str) -> Option<&ExternalBrightnessBinding<Physical>> {
        self.brightness.get(id).or_else(|| {
            self.brightness
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(id))
                .map(|(_, binding)| binding)
        })
    }
    fn target_binding(&self, id: &str) -> Option<&Target> {
        self.targets.get(id).or_else(|| {
            self.targets
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(id))
                .map(|(_, target)| target)
        })
    }
    fn snapshot_covers(&self, entries: &[Device], current: &TopologyKey) -> bool {
        reusable_snapshot(self.snapshot.as_ref(), current, entries, |d| {
            self.access.allows(&d.id, d.kind)
                && match d.kind {
                    Kind::External => self
                        .brightness_binding(&d.id)
                        .is_some_and(|binding| binding.range.matches_device(d)),
                    Kind::Internal => {
                        self.wmi.as_ref().is_some_and(|wmi| {
                            wmi.preparation_error.is_none()
                                && wmi.input.is_some()
                                && d.id.strip_prefix("wmi:").is_some_and(|instance| {
                                    wmi.paths.get(&normalized(instance)).is_some_and(|p| {
                                        !p.brightness.is_empty() && !p.methods.is_empty()
                                    })
                                })
                        }) && d.value <= 100
                    }
                    // HDR may invalidate handles without changing target IDs.
                    Kind::Hdr => false,
                }
        })
    }
    fn write_current(
        &mut self,
        id: &str,
        kind: Kind,
        value: u32,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        self.ensure_allowed(id, kind)?;
        if self.test_mode {
            return Err("测试模式禁止硬件写入".into());
        }
        if !current() {
            return Ok(());
        }
        let result = (|| match kind {
            Kind::External => {
                let binding = self
                    .brightness_binding(id)
                    .ok_or("原外接屏已断开或无法唯一识别")?;
                binding.range.write(binding.physical.handle(), value)
            }
            Kind::Internal => self.wmi.as_mut().ok_or("WMI 不可用")?.set(
                id.strip_prefix("wmi:").ok_or("内置屏身份无效")?,
                value,
                current,
            ),
            Kind::Hdr => {
                let target = self.target_binding(id).ok_or("原 HDR 屏已断开")?;
                write_target_hdr(target, value != 0, current)
            }
        })();
        if result.is_err() || kind == Kind::Hdr {
            self.snapshot = None;
        }
        result
    }
}

#[cfg(test)]
mod vcp_binding_tests {
    use super::*;

    #[test]
    fn vcp_binding_rejects_non_full_monitor_identity_before_hardware_access() {
        let native = Native::new(false);
        assert!(native.bind_vcp("ddc:display3").is_err());
        assert!(native
            .bind_vcp("ddc:\\\\?\\DISPLAY#X#Y#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
            .is_err());
    }

    #[test]
    fn vcp_test_backend_never_opens_a_real_monitor() {
        let native = Native::new(true);
        assert!(native
            .bind_vcp(r"ddc:\\?\DISPLAY#X#Y#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
            .unwrap_err()
            .contains("测试模式"));
    }
}

#[cfg(test)]
mod sdr_binding_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn sdr_binding_requires_an_allowed_full_identity_before_any_windows_call() {
        const A: &str = r"hdr:\\?\DISPLAY#X#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const B: &str = r"hdr:\\?\DISPLAY#X#B#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let native = Native::new(true);
        assert!(native
            .bind_sdr("hdr:DISPLAY3")
            .unwrap_err()
            .contains("完整"));
        assert!(native.bind_sdr(A).unwrap_err().contains("测试模式"));
        let native = Native::restricted_to(vec![A.into()]).unwrap();
        assert!(native.bind_sdr(B).unwrap_err().contains("允许"));
    }

    #[test]
    fn cancellation_during_final_topology_check_prevents_sdr_dispatch() {
        let current = Cell::new(true);
        let writes = Cell::new(0);
        let result = dispatch_sdr_write(
            || {
                assert!(current.get());
                current.set(false);
                Ok(())
            },
            &|| current.get(),
            || {
                writes.set(writes.get() + 1);
                Ok(())
            },
        );
        assert!(result.unwrap_err().contains("状态已变化"));
        assert_eq!(writes.get(), 0);
    }

    #[test]
    fn sdr_getter_value_is_rejected_if_the_same_connector_changes_identity() {
        let connected = Cell::new("original");
        let verify = || {
            if connected.get() == "original" {
                Ok(())
            } else {
                Err("原设备已移除".to_owned())
            }
        };
        assert_eq!(read_bound_sdr(verify, || Ok(1763)).unwrap(), 1763);
        let during_read = read_bound_sdr(verify, || {
            connected.set("replacement");
            Ok(1763)
        });
        assert_eq!(during_read.unwrap_err(), "原设备已移除");
    }

    #[test]
    fn advanced_color_info_2_distinguishes_hdr_from_wcg_and_policy_disabled() {
        // HDR active
        assert_eq!(
            classify_advanced_color_info_2(
                ADVANCED_COLOR_SUPPORTED | ADVANCED_COLOR_ACTIVE | HIGH_DYNAMIC_RANGE_SUPPORTED,
                ADVANCED_COLOR_MODE_HDR
            ),
            Ok(Some(true))
        );
        // HDR supported and off in SDR mode
        assert_eq!(
            classify_advanced_color_info_2(
                ADVANCED_COLOR_SUPPORTED | HIGH_DYNAMIC_RANGE_SUPPORTED,
                ADVANCED_COLOR_MODE_SDR
            ),
            Ok(Some(false))
        );
        // HDR monitor currently running WCG/ACM: NEVER reported as active HDR
        assert_eq!(
            classify_advanced_color_info_2(
                ADVANCED_COLOR_SUPPORTED
                    | ADVANCED_COLOR_ACTIVE
                    | HIGH_DYNAMIC_RANGE_SUPPORTED
                    | WIDE_COLOR_SUPPORTED,
                ADVANCED_COLOR_MODE_WCG
            ),
            Ok(Some(false))
        );
        // WCG/ACM-only monitor (no HDR support): None
        assert_eq!(
            classify_advanced_color_info_2(
                ADVANCED_COLOR_SUPPORTED | ADVANCED_COLOR_ACTIVE | WIDE_COLOR_SUPPORTED,
                ADVANCED_COLOR_MODE_WCG
            ),
            Ok(None)
        );
        // Policy-limited HDR monitor: None
        assert_eq!(
            classify_advanced_color_info_2(
                ADVANCED_COLOR_SUPPORTED
                    | HIGH_DYNAMIC_RANGE_SUPPORTED
                    | ADVANCED_COLOR_LIMITED_BY_POLICY,
                ADVANCED_COLOR_MODE_SDR
            ),
            Ok(None)
        );
        // SDR-only monitor: None
        assert_eq!(
            classify_advanced_color_info_2(0, ADVANCED_COLOR_MODE_SDR),
            Ok(None)
        );
        // HDR mode without active flag or unknown mode: Err
        assert!(
            classify_advanced_color_info_2(ADVANCED_COLOR_SUPPORTED, ADVANCED_COLOR_MODE_HDR)
                .is_err()
        );
        assert!(classify_advanced_color_info_2(ADVANCED_COLOR_SUPPORTED, 99).is_err());
    }
}

#[cfg(test)]
mod ddc_power_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn request(power: PhysicalPower) -> PhysicalRequestResult {
        PhysicalRequestResult {
            device_id: "test".into(),
            path: PhysicalPath::DdcCiVcpD6,
            requested: power,
            sent: false,
            confirmed: false,
            reconnect_required: false,
            error: None,
        }
    }

    fn reading(current: u32) -> VcpReading {
        VcpReading {
            current,
            maximum: None,
        }
    }

    #[test]
    fn on_can_confirm_already_awake_without_sending_a_write() {
        let mut result = request(PhysicalPower::On);
        let capabilities = parse_capabilities("(vcp(D6(01)))").unwrap();
        execute_ddc_power(
            &mut result,
            &capabilities,
            DdcOffMode::PowerOff,
            &|| true,
            || Ok(reading(1)),
            || Ok(()),
            |_| panic!("a confirmed state does not require a write"),
        )
        .unwrap();
        assert!(result.confirmed);
        assert!(!result.sent && !result.reconnect_required);
    }

    #[test]
    fn off_requires_an_advertised_off_and_wake_value_and_a_valid_initial_read() {
        use DdcOffMode::{DpmsOff, PowerOff};
        for (mode, declaration, initial) in [
            (PowerOff, "(vcp(12))", Ok(reading(1))),
            (PowerOff, "(vcp(D6))", Ok(reading(1))),
            (PowerOff, "(vcp(D6(01 04)))", Ok(reading(1))),
            (DpmsOff, "(vcp(D6(01 05)))", Ok(reading(1))),
            (PowerOff, "(vcp(D6(05)))", Ok(reading(1))),
            (DpmsOff, "(vcp(D6(04)))", Ok(reading(4))),
            (PowerOff, "(vcp(D6(01 05)))", Ok(reading(0))),
            (PowerOff, "(vcp(D6(01 05)))", Err("disconnected".to_owned())),
        ] {
            let mut result = request(PhysicalPower::Off);
            let capabilities = parse_capabilities(declaration).unwrap();
            assert!(execute_ddc_power(
                &mut result,
                &capabilities,
                mode,
                &|| true,
                || initial.clone(),
                || Ok(()),
                |_| panic!("ineligible display must not receive a write"),
            )
            .is_err());
            assert!(!result.sent && !result.confirmed && !result.reconnect_required);
        }
    }

    #[test]
    fn physical_off_reports_dispatch_without_a_readback() {
        let capabilities = parse_capabilities("(vcp(D6(01 04 05)))").unwrap();
        for (initial, write) in [
            (0x01, Ok(())),
            (0x05, Ok(())),
            (0x01, Err("driver timed out".into())),
        ] {
            let mut result = request(PhysicalPower::Off);
            let driver_accepted_write = write.is_ok();
            let current = AtomicBool::new(true);
            let mut first_read = Some(reading(initial));
            let execution = execute_ddc_power(
                &mut result,
                &capabilities,
                DdcOffMode::PowerOff,
                &|| current.load(Ordering::Relaxed),
                || Ok(first_read.take().expect("0x05 must skip readback")),
                || Ok(()),
                |value| {
                    assert_eq!(value, 0x05);
                    current.store(false, Ordering::Relaxed);
                    write
                },
            );
            assert_eq!(execution.is_ok(), driver_accepted_write);
            assert_eq!(result.sent, driver_accepted_write);
            assert!(!result.confirmed && result.reconnect_required);
            assert!(first_read.is_none());
        }
    }

    #[test]
    fn dpms_off_and_wake_require_exact_readback_after_dispatch() {
        let capabilities = parse_capabilities("(vcp(D6(01 04 05)))").unwrap();
        for (power, before, target) in [
            (PhysicalPower::Off, 0x01, 0x04),
            (PhysicalPower::On, 0x04, 0x01),
        ] {
            for (after, confirmed, reconnect) in [
                (Ok(reading(target)), true, false),
                (Ok(reading(before)), false, false),
                (Ok(reading(0x05)), false, false),
                (Err("disconnected".into()), false, true),
            ] {
                let mut result = request(power);
                let current = AtomicBool::new(true);
                let mut reads = [Ok(reading(before)), after].into_iter();
                let execution = execute_ddc_power(
                    &mut result,
                    &capabilities,
                    DdcOffMode::DpmsOff,
                    &|| current.load(Ordering::Relaxed),
                    || reads.next().expect("only initial and confirmation reads"),
                    || Ok(()),
                    |value| {
                        assert_eq!(value, target);
                        current.store(false, Ordering::Relaxed);
                        Ok(())
                    },
                );
                assert_eq!(execution.is_ok(), confirmed);
                assert_eq!(
                    (result.sent, result.confirmed, result.reconnect_required),
                    (true, confirmed, reconnect)
                );
                assert!(reads.next().is_none());
            }
        }
    }

    #[test]
    fn physical_power_reports_every_explicit_identity_in_test_mode() {
        let mut native = Native::new(true);
        let bare = r"\\?\DISPLAY#X#Y#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let ids = [bare.to_owned(), format!("ddc:{bare}"), "DISPLAY3".into()];
        assert!(native
            .apply_selected_ddc_power(None, PhysicalPower::Off, DdcOffMode::PowerOff, &|| true)
            .requests
            .is_empty());
        let result = native.apply_selected_ddc_power(
            Some(&ids),
            PhysicalPower::Off,
            DdcOffMode::PowerOff,
            &|| true,
        );
        assert!(result.connected_after.is_empty() && result.pending_after.is_empty());
        assert_eq!(result.requests.len(), ids.len());
        for (request, id) in result.requests.iter().zip(&ids) {
            assert_eq!(&request.device_id, id);
            assert!(request.error.is_some());
            assert!(!request.sent && !request.confirmed && !request.reconnect_required);
        }
        assert!(result.requests[0]
            .error
            .as_ref()
            .unwrap()
            .contains("测试模式"));
        assert!(result.requests[1].error.as_ref().unwrap().contains("重复"));
    }

    #[test]
    fn cancelled_requests_skip_binding_and_keep_wake_targets_pending() {
        let mut native = Native::new(true);
        let ids = [
            r"\\?\DISPLAY#X#Y#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}".into(),
            r"ddc:\\?\DISPLAY#Z#A#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}".into(),
        ];
        for power in [PhysicalPower::Off, PhysicalPower::On] {
            let result =
                native.apply_selected_ddc_power(Some(&ids), power, DdcOffMode::PowerOff, &|| false);
            assert!(result.connected_after.is_empty());
            match power {
                PhysicalPower::Off => assert!(result.pending_after.is_empty()),
                PhysicalPower::On => assert_eq!(result.pending_after, ids),
            }
            assert_eq!(result.requests.len(), ids.len());
            for (request, id) in result.requests.iter().zip(&ids) {
                assert_eq!(&request.device_id, id);
                assert_eq!(request.error.as_deref(), Some(DDC_POWER_CANCELLED));
                assert!(!request.sent && !request.confirmed && !request.reconnect_required);
            }
        }
    }

    #[test]
    fn cancellation_during_read_or_topology_check_prevents_write_and_confirmation() {
        let capabilities = parse_capabilities("(vcp(D6(01 05)))").unwrap();
        for (cancel_during_read, power) in [
            (true, PhysicalPower::Off),
            (false, PhysicalPower::Off),
            (false, PhysicalPower::On),
        ] {
            let mut result = request(power);
            let current = AtomicBool::new(true);
            let mut verified = false;
            let mut writes = 0;
            let error = execute_ddc_power(
                &mut result,
                &capabilities,
                DdcOffMode::PowerOff,
                &|| current.load(Ordering::Relaxed),
                || {
                    if cancel_during_read {
                        current.store(false, Ordering::Relaxed);
                    }
                    Ok(reading(1))
                },
                || {
                    verified = true;
                    current.store(false, Ordering::Relaxed);
                    Ok(())
                },
                |_| {
                    writes += 1;
                    Ok(())
                },
            )
            .unwrap_err();
            assert_eq!(error, DDC_POWER_CANCELLED);
            assert_eq!(verified, !cancel_during_read);
            assert_eq!(writes, 0);
            assert!(!result.sent && !result.confirmed && !result.reconnect_required);
        }
    }
}

/// DDC jobs run on scoped threads; COM work stays on the calling worker.
/// Returning joins every job, including when a sibling returns an error.
fn parallel_with_local<J: Send, R: Send, L>(
    jobs: Vec<J>,
    work: impl Fn(J) -> R + Sync,
    local: impl FnOnce() -> L,
) -> (Vec<thread::Result<R>>, L) {
    thread::scope(|scope| {
        let work = &work;
        let pending: Vec<_> = jobs
            .into_iter()
            .map(|job| thread::Builder::new().spawn_scoped(scope, move || work(job)))
            .collect();
        let local = local();
        let results = pending
            .into_iter()
            .map(|job| match job {
                Ok(job) => job.join(),
                Err(error) => Err(Box::new(error) as Box<dyn std::any::Any + Send>),
            })
            .collect();
        (results, local)
    })
}
fn discover_external(
    topology: &[Target],
    request: ScanRequest,
    access: &DeviceAccess,
    brightness_preferences: &BTreeMap<String, BrightnessAccess>,
    probe_vcp: bool,
) -> Result<ExternalScan, String> {
    validate_target_identities(topology)?;
    let mut out = ExternalScan::default();
    if request.hdr {
        for target in topology {
            let id = format!("hdr:{}", target.id);
            if !access.allows(&id, Kind::Hdr) {
                continue;
            }
            match hdr_value(target) {
                Ok(Some(value)) => {
                    out.inventory.devices.push(Device {
                        id: id.clone(),
                        name: format!("{} HDR", target.name),
                        kind: Kind::Hdr,
                        access: BrightnessAccess::Dxva2,
                        min: 0,
                        value,
                        max: 1,
                    });
                    out.targets.insert(id, target.clone());
                }
                Ok(None) => {}
                Err(error) => out
                    .inventory
                    .warnings
                    .push(format!("{}：{error}", target.name)),
            }
        }
    }
    if !request.external {
        return Ok(out);
    }
    if probe_vcp {
        let studio_paths: Vec<_> = topology
            .iter()
            .filter(|target| {
                !target.internal
                    && studio_display_windows::is_studio_path(&target.id)
                    && access.allows(&format!("ddc:{}", target.id), Kind::External)
            })
            .map(|target| target.id.as_str())
            .collect();
        out.inventory.warnings.extend(studio_display_windows::audit(
            topology.iter().map(|target| target.id.as_str()),
            &studio_paths,
        ));
    }
    let (candidates, warnings) = discover_physical(topology, access)?;
    out.inventory.warnings.extend(warnings);
    // Owners remain in candidates until every read joins. Returning out then
    // transfers unique integer-backed ownership to the original worker.
    let jobs = candidates
        .iter()
        .map(|(id, (_, physical))| {
            let access = display_setting_for(brightness_preferences, id)
                .copied()
                .unwrap_or_default();
            (physical.0, access)
        })
        .collect();
    let (reads, ()) = parallel_with_local(
        jobs,
        |(raw, access)| {
            let handle = HANDLE(raw as *mut _);
            let advertisement =
                (access == BrightnessAccess::Vcp10).then(|| Native::read_vcp_advertisement(handle));
            let brightness = match &advertisement {
                Some(Ok(features))
                    if !features
                        .iter()
                        .any(|feature| feature.code == DDC_BRIGHTNESS_CODE) =>
                {
                    Err("显示器未声明 DDC/CI VCP 0x10 亮度属性".into())
                }
                Some(Err(error)) => Err(error.clone()),
                _ => ExternalBrightnessRange::sample(handle, access),
            };
            // Some displays support these controls even when the high-level
            // brightness API fails. Diagnostics use the already verified handle.
            let report = probe_vcp.then(|| match advertisement {
                Some(result) => result.map(|features| Native::read_vcp_report(handle, features)),
                None => Native::read_vcp_capabilities(handle),
            });
            (brightness, report)
        },
        || (),
    );
    for ((id, (name, physical)), read) in candidates.into_iter().zip(reads) {
        let (brightness, report) = match read {
            Ok(read) => read,
            Err(_) => {
                out.inventory
                    .warnings
                    .push(format!("{name}：DDC 扫描线程异常结束"));
                if probe_vcp {
                    out.vcp_reports
                        .insert(id, Err("DDC 扫描线程异常结束".into()));
                }
                continue;
            }
        };
        if let Some(report) = report {
            out.vcp_reports.insert(id.clone(), report);
        }
        match brightness {
            Ok((range, value)) => {
                out.inventory.devices.push(Device {
                    id: id.clone(),
                    name,
                    kind: Kind::External,
                    access: range.access,
                    min: range.min,
                    value,
                    max: range.max,
                });
                out.brightness
                    .insert(id, ExternalBrightnessBinding { physical, range });
            }
            Err(error) => out.inventory.warnings.push(format!("{name}：{error}")),
        }
    }
    Ok(out)
}

fn rebind_external_brightness(
    topology: &[Target],
    access: &DeviceAccess,
    entries: &[Device],
) -> Result<(BoundExternal<Physical>, Vec<String>), String> {
    let (candidates, mut warnings) = discover_physical(topology, access)?;
    let candidates = candidates
        .into_iter()
        .map(|(id, (_, physical))| (id, physical))
        .collect();
    let mut bindings = bind_external_baselines(entries, candidates);
    let checks: Vec<_> = bindings
        .iter()
        .filter(|(_, binding)| binding.range.access.is_vcp())
        .map(|(id, binding)| (id.clone(), (binding.physical.0, binding.range)))
        .collect();
    let (readings, ()) = parallel_with_local(
        checks.iter().map(|(_, check)| *check).collect(),
        |(raw, range)| range.read(HANDLE(raw as *mut _)),
        || (),
    );
    for ((id, _), reading) in checks.into_iter().zip(readings) {
        let result = match reading {
            Ok(result) => result,
            Err(_) => Err("VCP 亮度验证线程异常结束".into()),
        };
        if let Err(error) = result {
            warnings.push(format!("{id}：{error}"));
            bindings.remove(&id);
        }
    }
    Ok((bindings, warnings))
}

type PhysicalCandidates = BTreeMap<String, (String, Physical)>;
fn discover_physical(
    topology: &[Target],
    access: &DeviceAccess,
) -> Result<(PhysicalCandidates, Vec<String>), String> {
    validate_target_identities(topology)?;
    let mut warnings = Vec::new();
    let mut logical = Vec::<HMONITOR>::new();
    unsafe {
        gdi::EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM((&mut logical as *mut Vec<HMONITOR>) as isize),
        )
        .ok()
        .map_err(|e| e.to_string())?;
    }
    let mut candidates = BTreeMap::new();
    for monitor in logical {
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !gdi::GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
                warnings.push(os_error("逻辑屏读取失败"));
                continue;
            }
            let source = from_wide(&info.szDevice);
            let matching: Vec<_> = topology
                .iter()
                .filter(|t| t.source.eq_ignore_ascii_case(&source))
                .collect();
            if matching.len() != 1 {
                warnings.push(format!("{source}：无法唯一识别物理屏，跳过 DDC"));
                continue;
            }
            let target = matching[0];
            let id = format!("ddc:{}", target.id);
            // Exclude built-in and unauthorized screens before *any* physical
            // monitor API. Filtering the returned inventory would be too late.
            if target.internal || !access.allows(&id, Kind::External) {
                continue;
            }
            let mut count = 0;
            if display::GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count).is_err() {
                warnings.push(format!("{source}：{}", os_error("物理屏数量读取失败")));
                continue;
            }
            if count == 0 {
                warnings.push(format!("{source}：未报告物理屏句柄，跳过 DDC"));
                continue;
            }
            if count > 64 {
                warnings.push("物理屏数量异常，已跳过".into());
                continue;
            }
            if count != 1 {
                warnings.push(format!("{source}：无法唯一识别物理屏，跳过 DDC"));
                continue;
            }
            let mut monitors = vec![display::PHYSICAL_MONITOR::default(); count as usize];
            if display::GetPhysicalMonitorsFromHMONITOR(monitor, &mut monitors).is_err() {
                warnings.push(os_error("物理屏枚举失败"));
                continue;
            }
            let owned: Vec<_> = monitors
                .iter()
                .map(|m| Physical(m.hPhysicalMonitor.0 as usize))
                .collect();
            let physical = owned.into_iter().next().ok_or("缺少物理屏句柄")?;
            if candidates
                .insert(id, (target.name.clone(), physical))
                .is_some()
            {
                return Err("逻辑屏指向重复的物理设备身份，已拒绝绑定".into());
            }
        }
    }
    Ok((candidates, warnings))
}
impl Backend for Native {
    fn set_active_generation(&mut self, expected: Option<u64>) {
        if let Some((_, active)) = &mut self.cancel_state {
            *active = expected;
        }
    }
    fn configure_brightness(&mut self, cfg: &Config) {
        let preferences = cfg
            .display_preferences
            .iter()
            .filter(|(_, preference)| preference.brightness_access != BrightnessAccess::Dxva2)
            .map(|(id, preference)| (id.clone(), preference.brightness_access))
            .collect();
        if self.brightness_preferences != preferences {
            self.brightness_preferences = preferences;
            self.brightness.clear();
            self.snapshot = None;
        }
    }
    fn scan(&mut self) -> Result<Inventory, String> {
        self.scan_required(ScanRequest::all())
    }
    fn scan_required(&mut self, request: ScanRequest) -> Result<Inventory, String> {
        self.scan_with_access(request, self.access.clone(), false)
            .map(|(inventory, _)| inventory)
    }
    fn scan_selected(
        &mut self,
        request: ScanRequest,
        selected: Option<&[String]>,
    ) -> Result<Inventory, String> {
        self.scan_with_access(request, self.access.selected(selected), false)
            .map(|(inventory, _)| inventory)
    }
    fn active_hdr_display_paths(&mut self) -> Vec<String> {
        if self.test_mode {
            return Vec::new();
        }
        let Ok(topology) = targets() else {
            return Vec::new();
        };
        if validate_target_identities(&topology).is_err() {
            return Vec::new();
        }
        topology
            .into_iter()
            .filter(|target| {
                self.access.allows(&format!("hdr:{}", target.id), Kind::Hdr)
                    && sdr_hdr_enabled(target).unwrap_or(false)
            })
            .map(|target| target.id)
            .collect()
    }
    fn sdr_level(&mut self, id: &str) -> Result<Option<u32>, String> {
        let result = self
            .bind_sdr(id)
            .and_then(|bound| bound.read_active_level());
        if result.is_err() {
            self.snapshot = None;
        }
        result
    }
    fn standalone_sdr_level(
        &mut self,
        path: &str,
    ) -> Result<Option<(String, String, Kind, u32)>, String> {
        if !valid_display_id(path) {
            return Err("SDR 白级绑定需要完整的显示器身份".into());
        }
        if self.test_mode || !self.access.allows(&format!("hdr:{path}"), Kind::Hdr) {
            return Ok(None);
        }
        let Some(bound) = BoundSdr::find(path)? else {
            return Ok(None);
        };
        let level = bound.read_active_level();
        if level.is_err() {
            self.snapshot = None;
        }
        let Some(raw) = level? else {
            return Ok(None);
        };
        let Target {
            id, name, internal, ..
        } = bound.target;
        let (id, kind) = if internal {
            let instance = display_wmi_instance(&id).ok_or("内置屏身份无效")?;
            (format!("wmi:{instance}"), Kind::Internal)
        } else {
            (format!("ddc:{id}"), Kind::External)
        };
        Ok(Some((id, name, kind, raw)))
    }
    fn read_sdr(&mut self, id: &str) -> Result<u32, String> {
        self.sdr_level(id)?.ok_or_else(|| {
            self.snapshot = None;
            SDR_HDR_INACTIVE.into()
        })
    }
    fn write_sdr(
        &mut self,
        id: &str,
        raw: u32,
        current: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), String> {
        let result = self
            .bind_sdr(id)
            .and_then(|mut bound| bound.write(raw, current));
        if result.is_err() {
            self.snapshot = None;
        }
        result
    }
    fn apply_sdr(
        &mut self,
        changes: &[SdrChange],
        current: &(dyn Fn() -> bool + Sync),
    ) -> Vec<SdrChangeResult> {
        self.apply_with_sdr(changes, current, |_| ()).1
    }
    fn apply_brightness_batch(
        &mut self,
        changes: &[Change],
        sdr: &[SdrChange],
        current: &(dyn Fn() -> bool + Sync),
    ) -> (Vec<ChangeResult>, Vec<SdrChangeResult>) {
        self.apply_with_sdr(sdr, current, |backend| backend.apply(changes, current))
    }
    fn prepare_restore(
        &mut self,
        entries: &[Device],
        allow_reuse: bool,
    ) -> Result<Vec<String>, String> {
        validate_recovery_entries(&self.access, entries)?;
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        if allow_reuse
            && !self.test_mode
            && entries
                .iter()
                .all(|d| d.kind != Kind::Hdr && d.access == BrightnessAccess::Dxva2)
        {
            if let Ok(topology) = targets() {
                if self.snapshot_covers(entries, &topology_key(&topology)) {
                    self.stats.reused_restores = self.stats.reused_restores.saturating_add(1);
                    // Consume reuse permission. A later restore must refresh,
                    // including a retry after any failed/superseded operation.
                    self.snapshot = None;
                    return Ok(Vec::new());
                }
            }
        }
        self.rebind_resources(entries)
    }
    fn rebind_brightness(&mut self, entries: &[Device]) -> Result<Vec<String>, String> {
        self.rebind_resources(entries)
    }
    fn apply_internal(
        &mut self,
        changes: &[Change],
        current: &(dyn Fn() -> bool + Sync),
        all_written: Option<&(dyn Fn() + Sync)>,
    ) -> Vec<ChangeResult> {
        let batch_start = Instant::now();
        let acknowledgements = all_written
            .map(|callback| WriteAcknowledgements::new(changes.len(), current, callback));
        let mut grouped: BTreeMap<String, Vec<&Change>> = BTreeMap::new();
        let mut results = Vec::new();
        let mut authorized = Vec::new();
        for change in changes {
            match self.ensure_allowed(&change.device.id, change.device.kind) {
                Ok(()) => authorized.push(change),
                Err(error) => results.push(ChangeResult::completed(
                    change,
                    batch_start,
                    Instant::now(),
                    Err(error),
                )),
            }
        }
        for change in authorized
            .iter()
            .copied()
            .filter(|c| c.device.kind == Kind::External)
        {
            grouped
                .entry(normalized(&change.device.id))
                .or_default()
                .push(change);
        }
        let mut jobs = Vec::new();
        for (id, group) in grouped {
            match self.brightness_binding(&id) {
                Some(binding) if !self.test_mode => {
                    // A group keeps duplicate commands for one physical screen
                    // serial while independent screens can overlap.
                    jobs.push((binding.physical.0, binding.range, group));
                }
                _ => {
                    for change in group {
                        results.push(ChangeResult::completed(
                            change,
                            batch_start,
                            Instant::now(),
                            Err(format!(
                                "{}：原外接屏已断开或无法唯一识别",
                                change.device.name
                            )),
                        ));
                    }
                }
            }
        }
        let identities: Vec<_> = jobs.iter().map(|(_, _, group)| group.clone()).collect();
        // Bindings remain owned by this Native until all scoped threads join.
        // Local WMI/HDR work does not replace the external resources.
        let acknowledgements = acknowledgements.as_ref();
        let (external, local) = parallel_with_local(
            jobs,
            |(raw, range, group)| {
                let mut handle = HANDLE(raw as *mut _);
                group
                    .into_iter()
                    .map(|change| {
                        if !range.matches_device(&change.device) {
                            return ChangeResult::completed(
                                change,
                                batch_start,
                                Instant::now(),
                                Err(format!("{}：亮度接口或量程已变化", change.device.name)),
                            );
                        }
                        if let Some(ack) = acknowledgements {
                            confirm_change_after_snapshot_with_ack(
                                &mut handle,
                                change,
                                current,
                                batch_start,
                                |handle| range.read(*handle),
                                |handle, value| range.write(*handle, value),
                                &|| ack.success(),
                            )
                        } else {
                            confirm_change_after_snapshot(
                                &mut handle,
                                change,
                                current,
                                batch_start,
                                |handle| range.read(*handle),
                                |handle, value| range.write(*handle, value),
                            )
                        }
                    })
                    .collect::<Vec<_>>()
            },
            || {
                authorized
                    .iter()
                    .copied()
                    .filter(|change| change.device.kind != Kind::External)
                    .map(|change| {
                        if let Some(ack) = acknowledgements {
                            confirm_change_after_snapshot_with_ack(
                                self,
                                change,
                                current,
                                batch_start,
                                |backend| backend.read(&change.device.id, change.device.kind),
                                |backend, value| {
                                    backend.write_current(
                                        &change.device.id,
                                        change.device.kind,
                                        value,
                                        current,
                                    )
                                },
                                &|| ack.success(),
                            )
                        } else {
                            confirm_change_after_snapshot(
                                self,
                                change,
                                current,
                                batch_start,
                                |backend| backend.read(&change.device.id, change.device.kind),
                                |backend, value| {
                                    backend.write_current(
                                        &change.device.id,
                                        change.device.kind,
                                        value,
                                        current,
                                    )
                                },
                            )
                        }
                    })
                    .collect::<Vec<_>>()
            },
        );
        results.extend(local);
        for (result, group) in external.into_iter().zip(identities) {
            match result {
                Ok(completed) => results.extend(completed),
                Err(_) => {
                    for change in group {
                        results.push(ChangeResult::completed(
                            change,
                            batch_start,
                            Instant::now(),
                            Err(format!(
                                "{}：DDC 调光线程异常结束，保留恢复记录",
                                change.device.name
                            )),
                        ));
                    }
                }
            }
        }
        if results
            .iter()
            .any(|r| r.kind == Kind::Hdr || !matches!(r.result, Ok(true)))
        {
            self.snapshot = None;
        }
        results
    }
    fn apply(
        &mut self,
        changes: &[Change],
        current: &(dyn Fn() -> bool + Sync),
    ) -> Vec<ChangeResult> {
        self.apply_internal(changes, current, None)
    }
    fn apply_with_write_ack(
        &mut self,
        changes: &[Change],
        current: &(dyn Fn() -> bool + Sync),
        all_written: &(dyn Fn() + Sync),
    ) -> Vec<ChangeResult> {
        self.apply_internal(changes, current, Some(all_written))
    }
    fn write(&mut self, id: &str, kind: Kind, value: u32) -> Result<(), String> {
        let result = self.write_current(id, kind, value, &|| true);
        if result.is_err() || kind == Kind::Hdr {
            self.snapshot = None;
        }
        result
    }
    fn read(&mut self, id: &str, kind: Kind) -> Result<u32, String> {
        self.ensure_allowed(id, kind)?;
        let result = (|| match kind {
            Kind::External => {
                let binding = self.brightness_binding(id).ok_or("原外接屏已断开")?;
                binding.range.read(binding.physical.handle())
            }
            Kind::Internal => self
                .wmi
                .as_mut()
                .ok_or("WMI 不可用")?
                .read(id.strip_prefix("wmi:").ok_or("内置屏身份无效")?),
            Kind::Hdr => hdr_value(self.target_binding(id).ok_or("原 HDR 屏已断开")?)?
                .ok_or("HDR 已不可用".into()),
        })();
        if result.is_err() {
            self.snapshot = None;
        }
        result
    }
    fn cursor(&mut self, hidden: bool) -> Result<(), String> {
        if self.access.0.is_some() {
            return Err("限定设备测试不修改系统光标".into());
        }
        if self.test_mode {
            Ok(())
        } else {
            set_cursor_hidden(hidden)
        }
    }
    fn remote_active(&self) -> bool {
        remote_active()
    }
}

pub fn set_cursor_hidden(hidden: bool) -> Result<(), String> {
    unsafe {
        if !hidden {
            wm::SystemParametersInfoW(
                wm::SPI_SETCURSORS,
                0,
                None,
                wm::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .map_err(|e| e.to_string())?;
            if let Ok(cursor) = wm::LoadCursorW(None, wm::IDC_ARROW) {
                let _ = wm::SetCursor(cursor);
            }
            return Ok(());
        }
        let and_mask = [255u8; 128];
        let xor_mask = [0u8; 128];
        for id in [
            32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649,
            32650,
        ] {
            let cursor = match wm::CreateCursor(
                HINSTANCE::default(),
                0,
                0,
                32,
                32,
                and_mask.as_ptr().cast(),
                xor_mask.as_ptr().cast(),
            ) {
                Ok(cursor) => cursor,
                Err(e) => {
                    let _ = wm::SystemParametersInfoW(
                        wm::SPI_SETCURSORS,
                        0,
                        None,
                        wm::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    );
                    return Err(e.to_string());
                }
            };
            if let Err(e) = wm::SetSystemCursor(cursor, wm::SYSTEM_CURSOR_ID(id)) {
                let _ = wm::DestroyCursor(cursor);
                let _ = wm::SystemParametersInfoW(
                    wm::SPI_SETCURSORS,
                    0,
                    None,
                    wm::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
                return Err(e.to_string());
            }
        }
        Ok(())
    }
}
pub fn remote_active() -> bool {
    crate::remote::detect().active
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "read-only query of this machine's WMI provider"]
    fn native_wmi_restore_readonly_probe() -> Result<(), String> {
        let mut service = Wmi::connect()?;
        let mut expected = BTreeMap::new();
        for query in [
            "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE",
            "SELECT InstanceName FROM WmiMonitorBrightness WHERE Active = TRUE",
        ] {
            let values = service.query(query)?;
            eprintln!("QUERY={query} count={}", values.len());
            assert!(
                !values.is_empty(),
                "This local probe needs an active WMI display"
            );
            for object in values {
                let path = Wmi::text(&object, "__PATH")?;
                eprintln!("PATH={path}");
                assert!(
                    !path.trim().is_empty(),
                    "Projected WMI instance must be locatable"
                );
                let instance = normalized(&Wmi::text(&object, "InstanceName")?);
                if query.starts_with("SELECT *") {
                    expected.insert(instance, Wmi::brightness(&object)?);
                } else {
                    assert!(expected.contains_key(&instance));
                }
            }
        }
        let objects = service.discover_paths(&DeviceAccess::default(), false)?;
        eprintln!(
            "REBIND_OBJECTS={} PREPARATION_ERROR={:?} HAS_INPUT={}",
            objects.len(),
            service.preparation_error,
            service.input.is_some()
        );
        assert_eq!(objects.len(), expected.len());
        assert!(service.preparation_error.is_none());
        assert!(service.input.is_some());
        let instances: Vec<_> = service.paths.keys().cloned().collect();
        for instance in instances {
            let value = service.read(&instance)?;
            eprintln!("FRESH_READ={value}");
            assert_eq!(Some(&value), expected.get(&instance));
        }
        Ok(())
    }
    #[test]
    fn wmi_optional_return_accepts_only_absence_or_explicit_zero() {
        use windows::core::{Error, HRESULT};
        assert!(validate_wmi_method_return(Ok(None)).is_ok());
        assert!(validate_wmi_method_return(Err(Error::from_hresult(HRESULT(
            0x8004_1002u32 as i32
        ))))
        .is_ok());
        assert!(validate_wmi_method_return(Ok(Some(VARIANT::from(0i32)))).is_ok());
        assert!(validate_wmi_method_return(Ok(Some(VARIANT::from(0u32)))).is_ok());
        assert!(validate_wmi_method_return(Ok(Some(VARIANT::from(5u32)))).is_err());
        assert!(validate_wmi_method_return(Err(Error::from_hresult(HRESULT(
            0x8004_1003u32 as i32
        ))))
        .is_err());
        assert!(validate_wmi_method_return(Ok(Some(VARIANT::new()))).is_err());
        assert!(validate_wmi_method_return(Ok(Some(VARIANT::from("not a result")))).is_err());
    }
    #[test]
    fn collect_wmi_objects_tolerates_transient_timeouts_and_respects_deadline_and_cancel() {
        let mut steps = vec![
            Ok(WmiStep::TimedOut),
            Ok(WmiStep::TimedOut),
            Ok(WmiStep::Item("panel-a")),
            Ok(WmiStep::TimedOut),
            Ok(WmiStep::Item("panel-b")),
            Ok(WmiStep::Done),
        ]
        .into_iter();
        let mut observed_waits = Vec::new();
        let collected = collect_wmi_objects(
            Instant::now() + Duration::from_secs(1),
            || false,
            |wait_ms| {
                observed_waits.push(wait_ms);
                steps.next().unwrap_or(Ok(WmiStep::Done))
            },
        )
        .unwrap();
        assert_eq!(collected, vec!["panel-a", "panel-b"]);
        assert!(observed_waits
            .iter()
            .all(|&ms| (1..=WMI_QUERY_STEP_MS).contains(&ms)));

        let mut clamped_waits = Vec::new();
        let err = collect_wmi_objects::<&str, _, _>(
            Instant::now() + Duration::from_millis(25),
            || false,
            |wait_ms| {
                clamped_waits.push(wait_ms);
                thread::sleep(Duration::from_millis(12));
                Ok(WmiStep::TimedOut)
            },
        )
        .unwrap_err();
        assert_eq!(err, "WMI 枚举超时");
        assert!(clamped_waits.len() >= 2);
        assert!(clamped_waits.iter().all(|&ms| ms <= 30));

        // Even continuous Item responses must obey the unified deadline.
        let stream_err = collect_wmi_objects::<&str, _, _>(
            Instant::now() + Duration::from_millis(15),
            || false,
            |_| {
                thread::sleep(Duration::from_millis(10));
                Ok(WmiStep::Item("slow-panel"))
            },
        )
        .unwrap_err();
        assert_eq!(stream_err, "WMI 枚举超时");

        // Cancellation aborts before invoking the next WMI enumeration step.
        let cancel_steps = AtomicUsize::new(0);
        let cancel_err = collect_wmi_objects::<&str, _, _>(
            Instant::now() + Duration::from_secs(1),
            || cancel_steps.load(Ordering::Acquire) >= 1,
            |_| {
                cancel_steps.fetch_add(1, Ordering::AcqRel);
                Ok(WmiStep::TimedOut)
            },
        )
        .unwrap_err();
        assert_eq!(cancel_err, WMI_CANCELLED);
        assert_eq!(cancel_steps.load(Ordering::Acquire), 1);

        let hard_err = collect_wmi_objects::<&str, _, _>(
            Instant::now() + Duration::from_secs(1),
            || false,
            |_| Err("RPC 服务器不可用 (0x800706BA)".into()),
        )
        .unwrap_err();
        assert!(hard_err.contains("0x800706BA"));
    }
    #[test]
    fn is_retryable_wmi_error_matches_timeout_and_transient_rpc_codes() {
        assert!(is_retryable_wmi_error("WMI 枚举超时"));
        assert!(is_retryable_wmi_error("RPC 服务器不可用 (0x800706BA)"));
        assert!(is_retryable_wmi_error("0x800706ba"));
        assert!(is_retryable_wmi_error("0x800706BE"));
        assert!(is_retryable_wmi_error("对象已断开连接 (0x80010108)"));
        assert!(is_retryable_wmi_error("WBEM_E_SHUTTING_DOWN (0x80041033)"));
        assert!(is_retryable_wmi_error("0x80041015"));

        assert!(!is_retryable_wmi_error(WMI_CANCELLED));
        assert!(!is_retryable_wmi_error(""));
        assert!(!is_retryable_wmi_error("内置屏实例身份不唯一"));
        assert!(!is_retryable_wmi_error("不支持此操作 (0x8004100C)"));
        assert!(!is_retryable_wmi_error("未找到 (0x80041002)"));
        assert!(!is_retryable_wmi_error("拒绝访问 (0x80070005)"));
    }
    use crate::engine::confirm_change;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Condvar, Mutex,
    };
    use std::time::Duration;

    fn device(id: &str, kind: Kind) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            kind,
            access: BrightnessAccess::Dxva2,
            min: 0,
            value: 72,
            max: 100,
        }
    }

    #[test]
    fn recovery_binding_uses_saved_interface_range_and_identity() {
        let entries = [
            Device {
                min: 7,
                value: 59,
                max: 93,
                ..device("ddc:TYPE_C", Kind::External)
            },
            Device {
                access: BrightnessAccess::Vcp10,
                value: 73,
                max: 255,
                ..device("ddc:hdmi", Kind::External)
            },
            device("wmi:internal", Kind::Internal),
        ];
        let before = entries.iter().map(|d| d.value).collect::<Vec<_>>();
        // Reordered enumeration cannot change the journal's range or interface.
        let candidates = BTreeMap::from([
            ("ddc:hdmi".into(), 12usize),
            ("ddc:type_c".into(), 34usize),
            ("ddc:other".into(), 56usize),
        ]);
        let bindings = bind_external_baselines(&entries, candidates);
        assert_eq!(bindings.len(), 2);
        for (entry, handle) in entries[..2].iter().zip([34, 12]) {
            assert_eq!(bindings[&entry.id].physical, handle);
            assert_eq!(
                bindings[&entry.id].range,
                ExternalBrightnessRange::from_device(entry)
            );
        }
        assert_eq!(entries.iter().map(|d| d.value).collect::<Vec<_>>(), before);
        assert!(bind_external_baselines::<usize>(&entries, BTreeMap::new()).is_empty());
    }

    #[test]
    fn low_level_binding_rejects_a_different_interface_or_raw_range() {
        let vcp = Device {
            access: BrightnessAccess::Vcp10,
            max: 255,
            ..device("ddc:type_c", Kind::External)
        };
        let dxva2 = Device {
            access: BrightnessAccess::Dxva2,
            ..vcp.clone()
        };
        let changed = Device {
            max: 100,
            ..vcp.clone()
        };
        let saved = ExternalBrightnessRange::from_device(&vcp);
        assert!(saved.matches_device(&vcp));
        assert!(!saved.matches_device(&dxva2));
        assert!(!saved.matches_device(&changed));
        assert!(saved.verify_live_range(saved).is_ok());
        assert!(saved
            .verify_live_range(ExternalBrightnessRange::from_device(&changed))
            .is_err());
    }

    #[test]
    fn rebind_rejects_unauthorized_duplicate_and_invalid_baselines_before_discovery() {
        let mut native = Native::restricted_to(vec!["ddc:type_c".into()]).unwrap();
        for entries in [
            vec![device("ddc:hdmi", Kind::External)],
            vec![
                device("ddc:type_c", Kind::External),
                device("ddc:TYPE_C", Kind::External),
            ],
            vec![Device {
                value: 101,
                ..device("ddc:type_c", Kind::External)
            }],
        ] {
            assert!(native.rebind_brightness(&entries).is_err());
        }
        assert_eq!(native.stats().restore_rebinds, 0);
        assert_eq!(native.stats().full_scans, 0);
        let mut fake = Native::new(true);
        fake.snapshot = Some(Vec::new());
        fake.prepare_restore(&[device("ddc:type_c", Kind::External)], false)
            .unwrap();
        assert_eq!(fake.stats().restore_rebinds, 1);
        assert_eq!(fake.stats().full_scans, 0);
        assert!(fake.snapshot.is_none());
    }

    #[test]
    fn repeated_topology_identity_is_refused_before_physical_or_hdr_calls() {
        let target = Target {
            id: "type_c".into(),
            source: "display3".into(),
            name: "Type_C".into(),
            adapter: LUID {
                LowPart: 1,
                HighPart: 0,
            },
            target: 42,
            internal: false,
        };
        let duplicate = Target {
            id: "TYPE_C".into(),
            source: "display4".into(),
            ..target.clone()
        };
        assert!(validate_target_identities(std::slice::from_ref(&target)).is_ok());
        let topology = [target, duplicate];
        for probe_vcp in [false, true] {
            let error = discover_external(
                &topology,
                ScanRequest::all(),
                &DeviceAccess::default(),
                &BTreeMap::new(),
                probe_vcp,
            )
            .err()
            .unwrap();
            assert!(error.contains("重复设备身份"));
        }
    }

    #[test]
    fn restricted_backend_denies_other_devices_before_resource_lookup() {
        assert!(Native::restricted_to(Vec::new()).is_err());
        assert!(Native::restricted_to(vec!["ddc:".into()]).is_err());
        assert!(Native::restricted_to(vec!["display3".into()]).is_err());
        let mut native = Native::restricted_to(vec!["ddc:TYPE_C".into()]).unwrap();
        for (id, kind) in [
            ("ddc:hdmi", Kind::External),
            ("wmi:internal", Kind::Internal),
            ("hdr:type_c", Kind::Hdr),
            ("ddc:type_c", Kind::Internal),
        ] {
            assert!(native.read(id, kind).unwrap_err().contains("允许"));
            assert!(native.write(id, kind, 0).unwrap_err().contains("允许"));
            let change = Change {
                device: device(id, kind),
                value: 0,
            };
            let results = native.apply(&[change], &|| true);
            assert_eq!(results.len(), 1);
            assert!(results[0].result.as_ref().unwrap_err().contains("允许"));
            assert!(native
                .prepare_restore(&[device(id, kind)], true)
                .unwrap_err()
                .contains("允许"));
        }
        assert!(native.cursor(true).unwrap_err().contains("光标"));
        // Authorized, but absent, resources fail without discovering anything.
        assert!(native
            .read("ddc:type_c", Kind::External)
            .unwrap_err()
            .contains("断开"));
        assert_eq!(native.stats().full_scans, 0);
    }

    #[test]
    fn restore_selection_never_broadens_restricted_access_or_kind() {
        let access =
            DeviceAccess::restricted(vec!["ddc:type_c".into(), "wmi:internal".into()]).unwrap();
        assert!(access.includes(Kind::External));
        assert!(access.includes(Kind::Internal));
        assert!(!access.includes(Kind::Hdr));
        let selected = access.intersect(&[
            device("ddc:TYPE_C", Kind::External),
            device("ddc:hdmi", Kind::External),
            device("hdr:type_c", Kind::Hdr),
        ]);
        assert!(selected.allows("ddc:type_c", Kind::External));
        assert!(!selected.allows("ddc:type_c2", Kind::External));
        assert!(!selected.allows("ddc:hdmi", Kind::External));
        assert!(!selected.allows("hdr:type_c", Kind::Hdr));
        assert!(!selected.includes(Kind::Internal));
    }

    #[test]
    fn display_selection_intersects_restrictions_before_physical_or_wmi_access() {
        let a = r"\\?\DISPLAY#ACM1000#5&abc&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let b = a.replace("UID4352", "UID4353");
        let internal = r"\\?\DISPLAY#BOE1000#4&def&0&UID256#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let selected = DeviceAccess::restricted(vec![format!("ddc:{a}")])
            .unwrap()
            .selected(Some(&[a.into(), internal.into()]));
        assert!(selected.allows(&format!("ddc:{a}"), Kind::External));
        assert!(!selected.allows(&format!("ddc:{b}"), Kind::External));
        assert!(!selected.allows(&format!("hdr:{a}"), Kind::Hdr));
        assert!(!selected.allows(r"wmi:DISPLAY\BOE1000\4&def&0&UID256_0", Kind::Internal));
        assert!(selected.wmi_query(true).is_none());
        let empty = DeviceAccess::default().selected(Some(&[]));
        for kind in [Kind::External, Kind::Internal, Kind::Hdr] {
            assert!(!empty.includes(kind));
        }
        let missing = DeviceAccess::default().selected(Some(&[b]));
        assert!(!missing.allows(&format!("ddc:{a}"), Kind::External));
        assert!(!missing.allows(&format!("hdr:{a}"), Kind::Hdr));
        let query = DeviceAccess::default()
            .selected(Some(&[internal.into()]))
            .wmi_query(true)
            .unwrap();
        assert_eq!(query, "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE AND (InstanceName = 'display\\\\boe1000\\\\4&def&0&uid256_0')");
        assert!(!query.contains("ACM1000"));
        assert_eq!(
            DeviceAccess::default().wmi_query(true).unwrap(),
            "SELECT * FROM WmiMonitorBrightness WHERE Active = TRUE"
        );
    }

    #[test]
    fn measurement_snapshot_rejects_topology_resource_and_hdr_changes() {
        let target = Target {
            id: "type_c".into(),
            source: "display3".into(),
            name: "Type_C".into(),
            adapter: LUID {
                LowPart: 12,
                HighPart: 3,
            },
            target: 42,
            internal: false,
        };
        let another = Target {
            id: "hdmi".into(),
            source: "display2".into(),
            ..target.clone()
        };
        let original = topology_key(&[target.clone(), another.clone()]);
        let entries = [device("ddc:type_c", Kind::External)];
        let reordered = topology_key(&[another.clone(), target.clone()]);
        assert!(reusable_snapshot(
            Some(&original),
            &reordered,
            &entries,
            |_| true
        ));
        assert!(!reusable_snapshot(None, &original, &entries, |_| true));
        assert!(!reusable_snapshot(
            Some(&original),
            &original,
            &entries,
            |_| false
        ));
        assert!(!reusable_snapshot(
            Some(&original),
            &original,
            &[device("hdr:type_c", Kind::Hdr)],
            |_| true
        ));
        let low_level = [Device {
            access: BrightnessAccess::Vcp10,
            ..entries[0].clone()
        }];
        assert!(!reusable_snapshot(
            Some(&original),
            &original,
            &low_level,
            |_| true
        ));
        assert!(target.same_path(&target));
        for change in 0..6 {
            let mut changed = target.clone();
            match change {
                0 => changed.id = "replacement".into(),
                1 => changed.source = "display4".into(),
                2 => changed.adapter.LowPart += 1,
                3 => changed.adapter.HighPart += 1,
                4 => changed.target += 1,
                _ => changed.internal = true,
            }
            assert!(!target.same_path(&changed));
            let current = topology_key(&[another.clone(), changed]);
            assert!(
                !reusable_snapshot(Some(&original), &current, &entries, |_| true),
                "identity field {change} must invalidate reuse"
            );
        }
    }

    #[test]
    fn resource_failure_invalidates_measurement_snapshot() {
        let mut native = Native::restricted_to(vec!["ddc:type_c".into()]).unwrap();
        native.snapshot = Some(Vec::new());
        assert!(native.read("ddc:type_c", Kind::External).is_err());
        assert!(native.snapshot.is_none());
        native.snapshot = Some(Vec::new());
        assert!(native.write("ddc:type_c", Kind::External, 0).is_err());
        assert!(native.snapshot.is_none());
        native.snapshot = Some(Vec::new());
        let result = native.apply(
            &[Change {
                device: device("ddc:type_c", Kind::External),
                value: 0,
            }],
            &|| true,
        );
        assert!(result[0].result.is_err());
        assert!(native.snapshot.is_none());
    }

    #[test]
    fn mixed_brightness_keeps_com_on_caller_while_sdr_and_ddc_overlap() {
        let caller = thread::current().id();
        let (started_tx, started_rx) = mpsc::channel();
        let gate = (Mutex::new(false), Condvar::new());
        let wait_for_local = |lane| {
            let worker = thread::current().id();
            assert_ne!(worker, caller);
            started_tx.send((lane, worker)).unwrap();
            let (released, _) = gate
                .1
                .wait_timeout_while(gate.0.lock().unwrap(), Duration::from_secs(3), |ready| {
                    !*ready
                })
                .unwrap();
            assert!(*released, "{lane} did not overlap the COM lane");
        };
        let change = SdrChange {
            logical_id: "test display".into(),
            device_id:
                r"hdr:\\?\DISPLAY#TEST_ONLY#NEVER_PRESENT#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .into(),
            name: "Test display".into(),
            before: 2000,
            value: 2000,
        };
        let mut native = Native::restricted_to(vec![change.device_id.clone()]).unwrap();
        let (ddc, sdr) = native.apply_with_sdr(
            std::slice::from_ref(&change),
            &|| {
                wait_for_local("SDR");
                // Cancel before DisplayConfig discovery so no display API runs.
                false
            },
            |_| {
                parallel_with_local(vec!["DDC"], wait_for_local, || {
                    assert_eq!(thread::current().id(), caller);
                    let (first, first_worker) =
                        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let (second, second_worker) =
                        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let mut lanes = [first, second];
                    lanes.sort_unstable();
                    assert_eq!(lanes, ["DDC", "SDR"]);
                    assert_ne!(first_worker, second_worker);
                    *gate.0.lock().unwrap() = true;
                    gate.1.notify_all();
                })
                .0
            },
        );
        assert!(ddc[0].is_ok());
        assert_eq!(sdr[0].device_id, change.device_id);
        assert!(!sdr[0].confirmed);
    }

    #[test]
    fn ddc_batches_overlap_local_lane_and_join_even_on_device_failure() {
        let owner = thread::current().id();
        let batch_start = Instant::now();
        let (started_tx, started_rx) = mpsc::channel();
        let gate = (Mutex::new(false), Condvar::new());
        let finished = AtomicUsize::new(0);
        let make_change = |id: usize, kind| Change {
            device: Device {
                id: format!("fake-{id}"),
                name: format!("fake-{id}"),
                kind,
                access: BrightnessAccess::Dxva2,
                min: 0,
                value: 75,
                max: 100,
            },
            value: 0,
        };
        let (external, local) = parallel_with_local(
            vec![0, 1],
            |id| {
                assert_ne!(thread::current().id(), owner);
                let mut value = 75;
                let result = confirm_change(
                    &mut value,
                    &make_change(id, Kind::External),
                    &|| true,
                    batch_start,
                    |value| Ok(*value),
                    |value, target| {
                        started_tx.send(id).unwrap();
                        let (released, _) = gate
                            .1
                            .wait_timeout_while(
                                gate.0.lock().unwrap(),
                                Duration::from_secs(3),
                                |released| !*released,
                            )
                            .unwrap();
                        assert!(*released, "local lane did not overlap both external jobs");
                        if id == 1 {
                            return Err("simulated disconnected device".into());
                        }
                        *value = target;
                        Ok(())
                    },
                );
                finished.fetch_add(1, Ordering::AcqRel);
                result
            },
            || {
                assert_eq!(thread::current().id(), owner);
                let mut value = 75;
                confirm_change(
                    &mut value,
                    &make_change(2, Kind::Internal),
                    &|| true,
                    batch_start,
                    |value| Ok(*value),
                    |value, target| {
                        let mut ids = [
                            started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                            started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                        ];
                        ids.sort();
                        assert_eq!(ids, [0, 1]);
                        *gate.0.lock().unwrap() = true;
                        gate.1.notify_all();
                        *value = target;
                        Ok(())
                    },
                )
            },
        );
        assert_eq!(finished.load(Ordering::Acquire), 2);
        assert!(matches!(local.result, Ok(true)));
        let mut completed = external.into_iter().map(Result::unwrap);
        let a = completed.next().unwrap();
        let b = completed.next().unwrap();
        assert!(matches!(a.result, Ok(true)));
        assert!(b.result.is_err());
        assert!(a.started_ms < b.started_ms + b.elapsed_ms);
        assert!(b.started_ms < a.started_ms + a.elapsed_ms);
        assert!(local.started_ms < a.started_ms + a.elapsed_ms);
        assert!(a.started_ms < local.started_ms + local.elapsed_ms);
    }
}

#[cfg(test)]
mod hdr_toggle_tests {
    use super::*;
    use std::sync::MutexGuard;

    struct TestHdrScope {
        _guard: MutexGuard<'static, ()>,
    }

    impl TestHdrScope {
        fn lock() -> Self {
            static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
            let guard = TEST_LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *test_hdr_store().lock().unwrap_or_else(|e| e.into_inner()) = default_test_hdr_states();
            Self { _guard: guard }
        }
    }

    impl Drop for TestHdrScope {
        fn drop(&mut self) {
            *test_hdr_store().lock().unwrap_or_else(|e| e.into_inner()) = default_test_hdr_states();
        }
    }

    #[test]
    fn same_hdr_display_matches_raw_ddc_hdr_and_wmi_identities() {
        let display_id =
            r"\\?\DISPLAY#DELA001#5&1234abcd&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let other_id =
            r"\\?\DISPLAY#DELA001#5&1234abcd&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

        assert!(same_hdr_display(display_id, display_id));
        assert!(same_hdr_display(
            &display_id.to_ascii_lowercase(),
            display_id
        ));
        assert!(same_hdr_display(&format!("ddc:{display_id}"), display_id));
        assert!(same_hdr_display(
            &format!("DDC:{}", display_id.to_ascii_lowercase()),
            display_id
        ));
        assert!(same_hdr_display(&format!("hdr:{display_id}"), display_id));
        assert!(same_hdr_display(
            &format!("HDR:{}", display_id.to_ascii_lowercase()),
            display_id
        ));
        assert!(same_hdr_display(
            r"wmi:DISPLAY\DELA001\5&1234abcd&0&UID4352_0",
            display_id
        ));
        assert!(same_hdr_display(
            r"WMI:display\dela001\5&1234abcd&0&uid4352_0",
            display_id
        ));

        assert!(!same_hdr_display(&format!("ddc:{other_id}"), display_id));
        assert!(!same_hdr_display(&format!("hdr:{other_id}"), display_id));
        assert!(!same_hdr_display(
            r"wmi:DISPLAY\DELA001\5&1234abcd&0&UID4353_0",
            display_id
        ));
        assert!(!same_hdr_display("ddc:", display_id));
        assert!(!same_hdr_display("", display_id));
        assert!(!same_hdr_display(display_id, ""));
    }

    #[test]
    fn test_mode_global_hdr_toggle_updates_supported_and_skips_unsupported() {
        let _scope = TestHdrScope::lock();

        let initial = hdr_states(None, true).unwrap();
        assert_eq!(initial.len(), 2);
        assert!(initial.iter().any(|s| s.supported && !s.enabled));
        assert!(initial.iter().any(|s| !s.supported && !s.enabled));

        let on = set_hdr_state(None, true, None, true, &|| true).unwrap();
        assert_eq!(on.matched, 2);
        assert_eq!(on.changed, 1);
        assert_eq!(on.already_matched, 0);
        assert_eq!(on.skipped_unsupported, 1);
        assert!(on.failed.is_empty());
        assert!(on
            .states
            .iter()
            .any(|s| s.display_id == "sim-external" && s.supported && s.enabled));
        assert!(on
            .states
            .iter()
            .any(|s| s.display_id == "sim-internal" && !s.supported && !s.enabled));

        let on_again = set_hdr_state(None, true, None, true, &|| true).unwrap();
        assert_eq!(on_again.matched, 2);
        assert_eq!(on_again.changed, 0);
        assert_eq!(on_again.already_matched, 1);
        assert_eq!(on_again.skipped_unsupported, 1);
        assert!(on_again.failed.is_empty());

        let readback = hdr_states(None, true).unwrap();
        assert_eq!(readback, on.states);

        let off = set_hdr_state(None, false, None, true, &|| true).unwrap();
        assert_eq!(off.matched, 2);
        assert_eq!(off.changed, 1);
        assert_eq!(off.already_matched, 0);
        assert_eq!(off.skipped_unsupported, 1);
        assert!(off.failed.is_empty());
        assert!(off.states.iter().all(|s| !s.enabled));
    }

    #[test]
    fn test_mode_single_display_toggle_by_ddc_id_and_unsupported_skip() {
        let _scope = TestHdrScope::lock();

        let target = vec!["ddc:sim-external".to_string()];
        let report = set_hdr_state(Some(&target), true, None, true, &|| true).unwrap();
        assert_eq!(report.matched, 1);
        assert_eq!(report.changed, 1);
        assert_eq!(report.already_matched, 0);
        assert_eq!(report.skipped_unsupported, 0);
        assert!(report.failed.is_empty());
        assert!(
            report
                .states
                .iter()
                .find(|s| s.display_id == "sim-external")
                .unwrap()
                .enabled
        );

        let unsupported_target = vec!["ddc:sim-internal".to_string()];
        let skipped = set_hdr_state(Some(&unsupported_target), true, None, true, &|| true).unwrap();
        assert_eq!(skipped.matched, 1);
        assert_eq!(skipped.changed, 0);
        assert_eq!(skipped.already_matched, 0);
        assert_eq!(skipped.skipped_unsupported, 1);
        assert!(skipped.failed.is_empty());
        assert!(
            !skipped
                .states
                .iter()
                .find(|s| s.display_id == "sim-internal")
                .unwrap()
                .enabled
        );

        let restricted = hdr_states(Some("hdr:sim-external"), true).unwrap();
        assert_eq!(restricted.len(), 1);
        assert_eq!(restricted[0].display_id, "sim-external");
        assert!(restricted[0].enabled);

        let restricted_off =
            set_hdr_state(None, false, Some("hdr:sim-external"), true, &|| true).unwrap();
        assert_eq!(restricted_off.matched, 1);
        assert_eq!(restricted_off.changed, 1);
        assert_eq!(restricted_off.already_matched, 0);
        assert_eq!(restricted_off.skipped_unsupported, 0);
        assert_eq!(restricted_off.states.len(), 1);
        assert!(!restricted_off.states[0].enabled);
    }

    #[test]
    fn hdr_restrict_id_enforces_exact_hdr_channel_and_supports_cancellation() {
        let _scope = TestHdrScope::lock();

        assert!(hdr_states(Some("ddc:sim-external"), true).is_err());
        assert!(hdr_states(Some("wmi:sim-internal"), true).is_err());
        assert!(hdr_states(Some("sim-external"), true).is_err());
        assert!(set_hdr_state(None, true, Some("ddc:sim-external"), true, &|| true).is_err());
        assert!(set_hdr_state(None, true, Some("wmi:sim-internal"), true, &|| true).is_err());
        assert!(set_hdr_state(None, true, Some("sim-external"), true, &|| true).is_err());
        assert!(set_hdr_state(
            Some(&["ddc:sim-internal".to_string()]),
            true,
            Some("hdr:sim-external"),
            true,
            &|| true,
        )
        .is_err());

        let cancelled = set_hdr_state(None, true, Some("hdr:sim-external"), true, &|| false);
        assert!(cancelled.is_err());
        let after = hdr_states(Some("hdr:sim-external"), true).unwrap();
        assert_eq!(after.len(), 1);
        assert!(!after[0].enabled);
    }
}
