//! Read-only evaluation of the Windows video-to-HID association.
//!
//! DISPLAYCONFIG_TARGET_DEVICE_NAME::monitorDevicePath can be passed to SetupAPI.
//! DEVPKEY_Device_ContainerId describes a physical device from both devnodes.
//! A match still has to be demonstrated on the actual Studio Display before
//! publishing it as a writable provider.

use crate::{
    config::valid_display_id,
    native::wide,
    studio_display::{
        associate_monitor, ActiveMonitor, Collection, EndpointIdentity, FeatureField,
        APPLE_VENDOR_ID, BRIGHTNESS_FIELD, BRIGHTNESS_INTERFACE, STUDIO_DISPLAY_PRODUCT_ID,
        TRANSITION_FIELD,
    },
};
use std::{mem::size_of, ptr::from_mut};
use windows::{
    core::{GUID, HRESULT, PCWSTR},
    Win32::{
        Devices::{
            DeviceAndDriverInstallation as pnp, HumanInterfaceDevice as hid, Properties as prop,
        },
        Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HWND},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    },
};

const USB_BRIGHTNESS_HARDWARE_ID: &str = r"USB\VID_05AC&PID_1114&MI_07";

struct DeviceInfoSet(pnp::HDEVINFO);
impl Drop for DeviceInfoSet {
    fn drop(&mut self) {
        let _ = unsafe { pnp::SetupDiDestroyDeviceInfoList(self.0) };
    }
}

struct QueryHandle(HANDLE);
impl Drop for QueryHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Preparsed(hid::PHIDP_PREPARSED_DATA);
impl Drop for Preparsed {
    fn drop(&mut self) {
        let _ = unsafe { hid::HidD_FreePreparsedData(self.0) };
    }
}

fn interface_node(path: &[u16]) -> Result<u32, String> {
    let set = DeviceInfoSet(
        unsafe { pnp::SetupDiCreateDeviceInfoList(None, HWND::default()) }
            .map_err(|error| error.to_string())?,
    );
    let mut interface = pnp::SP_DEVICE_INTERFACE_DATA {
        cbSize: size_of::<pnp::SP_DEVICE_INTERFACE_DATA>() as u32,
        ..Default::default()
    };
    let mut device = pnp::SP_DEVINFO_DATA {
        cbSize: size_of::<pnp::SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };
    let mut required = 0;
    unsafe {
        pnp::SetupDiOpenDeviceInterfaceW(set.0, PCWSTR(path.as_ptr()), 0, Some(&mut interface))
            .map_err(|error| error.to_string())?;
        if interface.Flags & pnp::SPINT_ACTIVE == 0 {
            return Err("设备接口已离线".into());
        }
        // SetupAPI documents this call filling SP_DEVINFO_DATA even though
        // the intentionally omitted variable-size path returns error 122.
        let result = pnp::SetupDiGetDeviceInterfaceDetailW(
            set.0,
            &interface,
            None,
            0,
            Some(&mut required),
            Some(&mut device),
        );
        if !matches!(result, Err(error) if error.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0))
            || required == 0
            || device.DevInst == 0
        {
            return Err("无法确认活动设备接口的 PnP 节点".into());
        }
    }
    Ok(device.DevInst)
}

fn container_id(node: u32) -> Option<u128> {
    let mut guid = GUID::zeroed();
    let mut kind = prop::DEVPROPTYPE::default();
    let mut len = size_of::<GUID>() as u32;
    let status = unsafe {
        pnp::CM_Get_DevNode_PropertyW(
            node,
            &prop::DEVPKEY_Device_ContainerId,
            &mut kind,
            Some(from_mut(&mut guid).cast()),
            &mut len,
            0,
        )
    };
    (status == pnp::CR_SUCCESS
        && kind == prop::DEVPROP_TYPE_GUID
        && len as usize == size_of::<GUID>())
    .then_some(guid.to_u128())
}

fn is_brightness_usb_node(node: u32) -> bool {
    let mut kind = prop::DEVPROPTYPE::default();
    let mut len = 0_u32;
    let status = unsafe {
        pnp::CM_Get_DevNode_PropertyW(
            node,
            &prop::DEVPKEY_Device_HardwareIds,
            &mut kind,
            None,
            &mut len,
            0,
        )
    };
    if status != pnp::CR_BUFFER_SMALL
        || kind != prop::DEVPROP_TYPE_STRING_LIST
        || len == 0
        || !len.is_multiple_of(2)
        || len > 65_536
    {
        return false;
    }
    let mut buffer = vec![0_u16; len as usize / 2];
    let status = unsafe {
        pnp::CM_Get_DevNode_PropertyW(
            node,
            &prop::DEVPKEY_Device_HardwareIds,
            &mut kind,
            Some(buffer.as_mut_ptr().cast()),
            &mut len,
            0,
        )
    };
    if status != pnp::CR_SUCCESS || kind != prop::DEVPROP_TYPE_STRING_LIST || !len.is_multiple_of(2)
    {
        return false;
    }
    buffer
        .get(..len as usize / 2)
        .into_iter()
        .flat_map(|ids| ids.split(|&unit| unit == 0))
        .take_while(|id| !id.is_empty())
        .any(|id| {
            String::from_utf16(id)
                .is_ok_and(|id| id.eq_ignore_ascii_case(USB_BRIGHTNESS_HARDWARE_ID))
        })
}

fn same_container_usb_parent(mut node: u32, container: u128) -> bool {
    for _ in 0..4 {
        if container_id(node) != Some(container) {
            return false;
        }
        if is_brightness_usb_node(node) {
            return true;
        }
        let mut parent = 0;
        if unsafe { pnp::CM_Get_Parent(&mut parent, node, 0) } != pnp::CR_SUCCESS {
            return false;
        }
        node = parent;
    }
    false
}

fn feature(
    data: hid::PHIDP_PREPARSED_DATA,
    expected: FeatureField,
) -> Result<FeatureField, String> {
    let mut cap = hid::HIDP_VALUE_CAPS::default();
    let mut count = 1;
    let status = unsafe {
        hid::HidP_GetSpecificValueCaps(
            hid::HidP_Feature,
            expected.usage_page,
            0,
            expected.usage,
            &mut cap,
            &mut count,
            data,
        )
    };
    if status != hid::HIDP_STATUS_SUCCESS
        || count != 1
        || cap.IsRange.as_bool()
        || cap.IsAlias.as_bool()
        || !cap.IsAbsolute.as_bool()
        || cap.ReportCount != 1
    {
        return Err("Studio Display HID 功能字段无法确认".into());
    }
    Ok(FeatureField {
        usage_page: cap.UsagePage,
        usage: unsafe { cap.Anonymous.NotRange.Usage },
        report_id: cap.ReportID,
        bit_size: cap.BitSize,
        logical_min: u32::try_from(cap.LogicalMin).map_err(|error| error.to_string())?,
        logical_max: u32::try_from(cap.LogicalMax).map_err(|error| error.to_string())?,
    })
}

fn query_collection(path: &[u16], container_id: u128) -> Result<Option<Collection>, String> {
    let handle = QueryHandle(
        unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|error| error.to_string())?,
    );
    let mut attributes = hid::HIDD_ATTRIBUTES {
        Size: size_of::<hid::HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    if !unsafe { hid::HidD_GetAttributes(handle.0, &mut attributes) }.as_bool() {
        return Err("Studio Display HID 设备属性不可读".into());
    }
    if (attributes.VendorID, attributes.ProductID) != (APPLE_VENDOR_ID, STUDIO_DISPLAY_PRODUCT_ID) {
        return Err("Studio Display HID 设备在查询期间已变化".into());
    }
    let mut data = hid::PHIDP_PREPARSED_DATA::default();
    if !unsafe { hid::HidD_GetPreparsedData(handle.0, &mut data) }.as_bool() || data.0 == 0 {
        return Err("Studio Display HID 描述符不可读".into());
    }
    let data = Preparsed(data);
    let mut caps = hid::HIDP_CAPS::default();
    if unsafe { hid::HidP_GetCaps(data.0, &mut caps) } != hid::HIDP_STATUS_SUCCESS {
        return Err("Studio Display HID 能力不可读".into());
    }
    if (caps.UsagePage, caps.Usage) != (0x0080, 0x0001) {
        return Ok(None);
    }
    if caps.NumberFeatureButtonCaps != 0 || caps.NumberFeatureValueCaps != 2 {
        return Err("Studio Display HID 功能报告结构无法确认".into());
    }
    let mut serial = [0_u16; 127];
    if !unsafe {
        hid::HidD_GetSerialNumberString(
            handle.0,
            serial.as_mut_ptr().cast(),
            size_of::<[u16; 127]>() as u32,
        )
    }
    .as_bool()
    {
        return Err("Studio Display 缺少可读取的 USB 序列号".into());
    }
    let end = serial
        .iter()
        .position(|&unit| unit == 0)
        .ok_or("Studio Display USB 序列号长度异常")?;
    let usb_serial = String::from_utf16(&serial[..end]).map_err(|error| error.to_string())?;
    Ok(Some(Collection {
        endpoint: EndpointIdentity {
            container_id,
            usb_serial,
        },
        vendor_id: attributes.VendorID,
        product_id: attributes.ProductID,
        interface_number: BRIGHTNESS_INTERFACE,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        feature_report_len: usize::from(caps.FeatureReportByteLength),
        brightness: feature(data.0, BRIGHTNESS_FIELD)?,
        transition: feature(data.0, TRANSITION_FIELD)?,
    }))
}

fn hid_collections() -> Result<Vec<Collection>, String> {
    let guid = unsafe { hid::HidD_GetHidGuid() };
    for _ in 0..3 {
        let mut size = 0;
        let flags = pnp::CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
        let status = unsafe {
            pnp::CM_Get_Device_Interface_List_SizeW(&mut size, &guid, PCWSTR::null(), flags)
        };
        if status != pnp::CR_SUCCESS || !(1..=65_536).contains(&size) {
            return Err("无法读取活动 HID 接口列表".into());
        }
        let mut paths = vec![0; size as usize];
        match unsafe {
            pnp::CM_Get_Device_Interface_ListW(&guid, PCWSTR::null(), &mut paths, flags)
        } {
            pnp::CR_BUFFER_SMALL => continue,
            pnp::CR_SUCCESS => {}
            _ => return Err("无法枚举活动 HID 接口".into()),
        }
        let mut collections = Vec::new();
        let mut first_error = None;
        for path in paths.split_inclusive(|&unit| unit == 0) {
            if path == [0] {
                break;
            }
            if path.last() != Some(&0) {
                return Err("HID 接口路径缺少结束符".into());
            }
            let Ok(node) = interface_node(path) else {
                continue;
            };
            let Some(container) = container_id(node) else {
                continue;
            };
            if same_container_usb_parent(node, container) {
                match query_collection(path, container) {
                    Ok(Some(collection)) => collections.push(collection),
                    Ok(None) => {}
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(error);
                        }
                    }
                }
            }
        }
        if collections.is_empty() {
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        return Ok(collections);
    }
    Err("HID 设备正在变化，请刷新显示器清单".into())
}

pub(crate) fn is_studio_path(path: &str) -> bool {
    valid_display_id(path)
        && path
            .split('#')
            .nth(1)
            .is_some_and(|id| id.eq_ignore_ascii_case("APPAE3A"))
}

pub(crate) fn audit<'a>(paths: impl Iterator<Item = &'a str>, selected: &[&str]) -> Vec<String> {
    if selected.is_empty() {
        return Vec::new();
    }
    let monitors: Vec<_> = paths
        .map(|path| ActiveMonitor {
            container_id: interface_node(&wide(path)).ok().and_then(container_id),
            path: path.into(),
        })
        .collect();
    let hid = hid_collections();
    selected
        .iter()
        .map(|path| {
            let result = hid
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|collections| associate_monitor(path, &monitors, collections, None));
            match result {
                Ok(_) => format!("{path}：已关联视频路径与 USB HID，亮度写入待设备验收"),
                Err(error) => format!("{path}：Studio Display HID 调光不可用。{error}"),
            }
        })
        .collect()
}
