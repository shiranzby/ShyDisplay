//! The first-generation Apple Studio Display brightness collection.
//!
//! Twinkle Tray v1.17.2 pins studio-display-control 0.2.0
//! (jridgewell/studio-display-control, 0048e531f6aa4c7d5db6245e28f8420ac9364bcb).
//! The captured descriptor in himbeles/studi at
//! 20c3f138a2f75097aabd1ef1969220bc9af4fa87 documents the full 32-bit field.
//! This layer leaves native enumeration and handle ownership to its caller.

pub const APPLE_VENDOR_ID: u16 = 0x05ac;
pub const STUDIO_DISPLAY_PRODUCT_ID: u16 = 0x1114;
pub const BRIGHTNESS_INTERFACE: u8 = 7;
pub const MIN_RAW: u32 = 400;
pub const MAX_RAW: u32 = 60_000;
pub const REPORT_LEN: usize = 7;
const REPORT_ID: u8 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointIdentity {
    /// Device container GUID verified against the monitor selected by the caller.
    pub container_id: u128,
    pub usb_serial: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureField {
    pub usage_page: u16,
    pub usage: u16,
    pub report_id: u8,
    pub bit_size: u16,
    pub logical_min: u32,
    pub logical_max: u32,
}

pub const BRIGHTNESS_FIELD: FeatureField = FeatureField {
    usage_page: 0x0082,
    usage: 0x0010,
    report_id: REPORT_ID,
    bit_size: 32,
    logical_min: MIN_RAW,
    logical_max: MAX_RAW,
};
pub const TRANSITION_FIELD: FeatureField = FeatureField {
    usage_page: 0x000f,
    usage: 0x0050,
    report_id: REPORT_ID,
    bit_size: 16,
    logical_min: 0,
    logical_max: 20_000,
};

#[derive(Clone, Debug)]
pub struct Collection {
    pub endpoint: EndpointIdentity,
    pub vendor_id: u16,
    pub product_id: u16,
    pub interface_number: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub feature_report_len: usize,
    pub brightness: FeatureField,
    pub transition: FeatureField,
}

impl Collection {
    fn supports_brightness(&self) -> bool {
        self.vendor_id == APPLE_VENDOR_ID
            && self.product_id == STUDIO_DISPLAY_PRODUCT_ID
            && self.interface_number == BRIGHTNESS_INTERFACE
            && (self.usage_page, self.usage) == (0x0080, 0x0001)
            && self.feature_report_len == REPORT_LEN
            && self.brightness == BRIGHTNESS_FIELD
            && self.transition == TRANSITION_FIELD
    }
}

#[derive(Clone, Debug)]
pub struct ActiveMonitor {
    pub path: String,
    pub container_id: Option<u128>,
}

// Windows reserves these values for an absent container and the system,
// respectively. Neither can associate separate functions of a display.
fn is_physical_container(id: u128) -> bool {
    id != 0 && id != 0x0000_0000_0000_0000_ffff_ffff_ffff_ffff
}

/// Confirm the same container on both Windows interfaces and require a unique
/// serial among the enumerated brightness collections. Never match an ordinal
/// or a friendly name. A saved identity can be supplied after a rebind.
pub fn associate_monitor(
    monitor_path: &str,
    monitors: &[ActiveMonitor],
    candidates: &[Collection],
    previous: Option<&EndpointIdentity>,
) -> Result<usize, String> {
    let mut exact_path = monitors
        .iter()
        .filter(|monitor| monitor.path.eq_ignore_ascii_case(monitor_path));
    let container = exact_path
        .next()
        .and_then(|monitor| monitor.container_id)
        .filter(|&id| is_physical_container(id))
        .ok_or("Studio Display 视频路径未提供有效的设备容器")?;
    if monitors
        .iter()
        .any(|monitor| monitor.container_id.is_none())
    {
        return Err("部分活动视频路径的设备容器不可读，无法确认唯一关联".into());
    }
    if exact_path.next().is_some()
        || monitors
            .iter()
            .filter(|monitor| monitor.container_id == Some(container))
            .count()
            != 1
    {
        return Err("Studio Display 设备容器关联到多个活动视频路径".into());
    }
    let mut matching = candidates.iter().filter(|candidate| {
        candidate.supports_brightness() && candidate.endpoint.container_id == container
    });
    let candidate = matching
        .next()
        .ok_or("Studio Display 视频路径未关联到受支持的 USB HID 通道")?;
    let identity = &candidate.endpoint;
    if matching.next().is_some()
        || candidates
            .iter()
            .filter(|entry| {
                entry.supports_brightness()
                    && entry
                        .endpoint
                        .usb_serial
                        .eq_ignore_ascii_case(&identity.usb_serial)
            })
            .count()
            != 1
    {
        return Err("Studio Display USB HID 容器或序列号有歧义".into());
    }
    if previous.is_some_and(|saved| saved != identity) {
        return Err("Studio Display 已重新连接为不同设备，保留原恢复记录".into());
    }
    bind_collection(candidates, identity)
}

/// Select an exact endpoint from metadata before opening a write handle. The
/// caller must establish the monitor-to-container mapping from native facts.
/// Collection order and a shared model number are insufficient to select it.
pub fn bind_collection(
    candidates: &[Collection],
    expected: &EndpointIdentity,
) -> Result<usize, String> {
    if !is_physical_container(expected.container_id)
        || expected.usb_serial.trim().is_empty()
        || expected.usb_serial.trim() != expected.usb_serial
        || expected.usb_serial.chars().any(char::is_control)
    {
        return Err("Studio Display 缺少可确认的 USB 设备身份".into());
    }
    let mut matches = candidates.iter().enumerate().filter(|(_, candidate)| {
        &candidate.endpoint == expected && candidate.supports_brightness()
    });
    let Some((index, _)) = matches.next() else {
        return Err("原 Studio Display USB 亮度通道已断开或描述符不受支持".into());
    };
    if matches.next().is_some() {
        return Err("Studio Display USB 亮度通道身份有歧义".into());
    }
    Ok(index)
}

/// A handle to one previously matched HID top-level collection. On Windows
/// metadata discovery can use a query handle before opening this handle for I/O.
pub trait FeatureTransport {
    fn get_feature(&mut self, report: &mut [u8; REPORT_LEN]) -> Result<usize, String>;
    fn set_feature(&mut self, report: &[u8; REPORT_LEN]) -> Result<(), String>;
}

pub struct StudioBrightness<T>(T);

impl<T: FeatureTransport> StudioBrightness<T> {
    /// The adapter rechecks identity and descriptor after a write handle opens
    /// so a hot-plug between enumeration and open cannot replace the target.
    pub fn new(
        transport: T,
        opened: &Collection,
        expected: &EndpointIdentity,
    ) -> Result<Self, String> {
        bind_collection(std::slice::from_ref(opened), expected)?;
        Ok(Self(transport))
    }

    pub fn read_raw(&mut self) -> Result<u32, String> {
        let mut report = [0; REPORT_LEN];
        report[0] = REPORT_ID;
        if self.0.get_feature(&mut report)? != REPORT_LEN || report[0] != REPORT_ID {
            return Err("Studio Display 返回了无效的亮度报告".into());
        }
        valid_raw(u32::from_le_bytes([
            report[1], report[2], report[3], report[4],
        ]))
    }

    /// A successful report submission still requires an exact `read_raw`
    /// confirmation on the serialized display worker before recovery is cleared.
    pub fn write_raw(&mut self, raw: u32) -> Result<(), String> {
        let mut report = [0; REPORT_LEN];
        report[0] = REPORT_ID;
        report[1..5].copy_from_slice(&valid_raw(raw)?.to_le_bytes());
        self.0.set_feature(&report)
    }
}

fn valid_raw(raw: u32) -> Result<u32, String> {
    if !(MIN_RAW..=MAX_RAW).contains(&raw) {
        return Err("Studio Display 亮度超出设备量程".into());
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collection(serial: &str, container_id: u128) -> Collection {
        Collection {
            endpoint: EndpointIdentity {
                usb_serial: serial.into(),
                container_id,
            },
            vendor_id: APPLE_VENDOR_ID,
            product_id: STUDIO_DISPLAY_PRODUCT_ID,
            interface_number: BRIGHTNESS_INTERFACE,
            usage_page: 0x0080,
            usage: 0x0001,
            feature_report_len: REPORT_LEN,
            brightness: BRIGHTNESS_FIELD,
            transition: TRANSITION_FIELD,
        }
    }

    struct FakeHid {
        report: [u8; REPORT_LEN],
        bytes_read: usize,
        writes: Vec<[u8; REPORT_LEN]>,
    }

    impl FeatureTransport for FakeHid {
        fn get_feature(&mut self, report: &mut [u8; REPORT_LEN]) -> Result<usize, String> {
            assert_eq!(report[0], REPORT_ID);
            *report = self.report;
            Ok(self.bytes_read)
        }
        fn set_feature(&mut self, report: &[u8; REPORT_LEN]) -> Result<(), String> {
            self.writes.push(*report);
            self.report = *report;
            Ok(())
        }
    }

    #[test]
    fn binds_the_selected_collection_and_refuses_ambiguous_or_wrong_endpoints() {
        let selected = collection("A123", 1);
        let same_model = collection("B123", 2);
        let same_serial_other_container = collection("A123", 2);
        assert_eq!(
            bind_collection(
                &[
                    same_model,
                    same_serial_other_container.clone(),
                    selected.clone()
                ],
                &selected.endpoint,
            ),
            Ok(2)
        );
        assert!(bind_collection(&[same_serial_other_container], &selected.endpoint).is_err());
        assert!(
            bind_collection(&[selected.clone(), selected.clone()], &selected.endpoint).is_err()
        );

        let mut sensor = selected.clone();
        sensor.usage_page = 0x20;
        let mut changed_layout = selected.clone();
        changed_layout.brightness.report_id = 2;
        assert!(bind_collection(&[sensor, changed_layout], &selected.endpoint).is_err());
        let mut variant = selected.clone();
        variant.product_id = 0x1116;
        assert!(bind_collection(&[variant], &selected.endpoint).is_err());
        let missing_serial = collection("", 1);
        assert!(bind_collection(
            std::slice::from_ref(&missing_serial),
            &missing_serial.endpoint
        )
        .is_err());
    }

    #[test]
    fn reads_writes_and_restores_the_exact_feature_value() {
        let target = collection("A123", 1);
        let original = 34_567_u32;
        let mut report = [1, 0, 0, 0, 0, 11, 0];
        report[1..5].copy_from_slice(&original.to_le_bytes());
        let internal = FakeHid {
            report,
            bytes_read: REPORT_LEN,
            writes: Vec::new(),
        };
        let mut monitor = StudioBrightness::new(internal, &target, &target.endpoint).unwrap();
        let baseline = monitor.read_raw().unwrap();
        assert_eq!(baseline, original);
        monitor.write_raw(MIN_RAW).unwrap();
        assert_eq!(monitor.0.writes[0], [1, 0x90, 0x01, 0, 0, 0, 0]);
        assert_eq!(monitor.read_raw().unwrap(), MIN_RAW);
        monitor.write_raw(baseline).unwrap();
        assert_eq!(monitor.read_raw().unwrap(), original);
        assert!(monitor.write_raw(MAX_RAW + 1).is_err());
        assert_eq!(monitor.0.writes.len(), 2);
    }

    #[test]
    fn rejects_bad_replies_before_they_can_become_recovery_values() {
        let descriptor = collection("A123", 1);
        for (bytes_read, report) in [
            (3, [1, 0x90, 0x01, 0, 0, 0, 0]),
            (7, [2, 0x90, 0x01, 0, 0, 0, 0]),
            (7, [1, 0x90, 0x01, 1, 0, 0, 0]),
            (7, [1, 0, 0, 0, 0, 0, 0]),
        ] {
            let inner = FakeHid {
                report,
                bytes_read,
                writes: Vec::new(),
            };
            let mut monitor =
                StudioBrightness::new(inner, &descriptor, &descriptor.endpoint).unwrap();
            assert!(monitor.read_raw().is_err());
            assert!(monitor.0.writes.is_empty());
        }
    }

    #[test]
    fn correlates_video_and_hid_across_reordering_without_guessing_a_replacement() {
        const FIRST_PATH: &str =
            r"\\?\DISPLAY#APPAE3A#first#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        const SECOND_PATH: &str =
            r"\\?\DISPLAY#APPAE3A#second#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let first = collection("A123", 1);
        let second = collection("B123", 2);
        let mut monitors = [
            ActiveMonitor {
                path: FIRST_PATH.into(),
                container_id: Some(1),
            },
            ActiveMonitor {
                path: SECOND_PATH.into(),
                container_id: Some(2),
            },
        ];
        let mut hid = [second.clone(), first.clone()];
        assert_eq!(associate_monitor(FIRST_PATH, &monitors, &hid, None), Ok(1));
        assert_eq!(
            associate_monitor(&FIRST_PATH.to_ascii_lowercase(), &monitors, &hid, None),
            Ok(1)
        );
        monitors.swap(0, 1);
        hid.swap(0, 1);
        assert_eq!(
            associate_monitor(FIRST_PATH, &monitors, &hid, Some(&first.endpoint)),
            Ok(0)
        );

        assert!(associate_monitor(
            FIRST_PATH,
            &monitors,
            std::slice::from_ref(&second),
            Some(&first.endpoint)
        )
        .is_err());
        let replacement = collection("B123", 1);
        assert!(
            associate_monitor(FIRST_PATH, &monitors, &[replacement], Some(&first.endpoint))
                .is_err()
        );

        let duplicate_serial = collection("a123", 2);
        assert!(associate_monitor(
            FIRST_PATH,
            &monitors,
            &[first.clone(), duplicate_serial],
            None
        )
        .is_err());
        monitors[0].container_id = None;
        assert!(associate_monitor(FIRST_PATH, &monitors, &hid, None).is_err());
        monitors[0].container_id = Some(1);
        assert!(
            associate_monitor(FIRST_PATH, &monitors, std::slice::from_ref(&first), None).is_err()
        );
        monitors[1].container_id = None;
        assert!(associate_monitor(FIRST_PATH, &monitors, &[first], None).is_err());
    }
}
