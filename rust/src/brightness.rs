//! Pure Rust daily-brightness intent model derived from the fixed Twinkle Tray
//! migration cases. It never touches a display provider. The native worker can
//! use its output after identity and capability checks.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum BrightnessAction {
    Set(u32),
    SetPercent(u32),
    SetPercentPerDevice(BTreeMap<String, u32>),
    SetPercentWithOverrides {
        default_percent: u32,
        overrides: BTreeMap<String, u32>,
    },
    RestoreConfirmed {
        standard: BTreeMap<String, RememberedBrightness>,
        sdr: BTreeMap<String, u32>,
    },
    LinkedPercent {
        reference: String,
        target: u32,
    },
    OffsetPercent(i32),
    CyclePercent(Vec<u32>),
    Sequence(Vec<BrightnessAction>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrightnessCommand {
    pub device_ids: Vec<String>,
    pub property: String,
    pub action: BrightnessAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RememberedBrightness {
    pub value: u32,
    pub min: u32,
    pub max: u32,
    pub access: crate::engine::BrightnessAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct CalibrationPoint {
    pub input: u32,
    pub output: u32,
}

/// Piecewise linear mapping adapted from Twinkle Tray's getCalibratedValue.
/// Copyright (c) 2019 Xander Frangos, MIT (see licenses/TwinkleTray-MIT.txt).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub struct CalibrationCurve(Vec<CalibrationPoint>);

impl CalibrationCurve {
    pub fn new(mut points: Vec<CalibrationPoint>) -> Result<Self, String> {
        points.sort_unstable_by_key(|point| point.input);
        let curve = Self(points);
        curve.validate()?;
        Ok(curve)
    }

    fn points(&self) -> impl Iterator<Item = CalibrationPoint> + '_ {
        let first = CalibrationPoint {
            input: 0,
            output: 0,
        };
        let last = CalibrationPoint {
            input: 100,
            output: 100,
        };
        (self.0.first().is_none_or(|point| point.input != 0))
            .then_some(first)
            .into_iter()
            .chain(self.0.iter().copied())
            .chain((self.0.last().is_none_or(|point| point.input != 100)).then_some(last))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.0.is_empty() || self.0.len() > 101 {
            return Err("每台显示器可保存 1–101 个校准点".into());
        }
        let mut previous = None::<CalibrationPoint>;
        for point in self.points() {
            if point.input > 100 || point.output > 100 {
                return Err("校准点的输入和输出须为 0–100 的整数".into());
            }
            if previous.is_some_and(|left| left.input >= point.input || left.output >= point.output)
            {
                return Err("校准点的输入和输出须分别递增，且输出不能相同".into());
            }
            previous = Some(point);
        }
        Ok(())
    }

    pub fn configured_points(&self) -> &[CalibrationPoint] {
        &self.0
    }

    fn map(&self, value: f64, reverse: bool) -> f64 {
        let axes = |point: CalibrationPoint| {
            let (x, y) = if reverse {
                (point.output, point.input)
            } else {
                (point.input, point.output)
            };
            (f64::from(x), f64::from(y))
        };
        let mut points = self.points().map(axes);
        let Some((mut left, mut low)) = points.next() else {
            return value;
        };
        if value <= left {
            return low;
        }
        for (right, high) in points {
            if value <= right {
                return low + (value - left) / (right - left) * (high - low);
            }
            (left, low) = (right, high);
        }
        low
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrightnessValue {
    pub value: u32,
    pub min: u32,
    pub max: u32,
}

impl From<&crate::engine::Device> for BrightnessValue {
    fn from(device: &crate::engine::Device) -> Self {
        Self {
            value: device.value,
            min: device.min,
            max: device.max,
        }
    }
}

impl BrightnessValue {
    pub fn percent(&self) -> u32 {
        self.percent_with(None)
    }

    pub fn percent_with(&self, curve: Option<&CalibrationCurve>) -> u32 {
        let range = u64::from(self.max.saturating_sub(self.min));
        if range == 0 {
            return 0;
        }
        let offset = u64::from(self.value.min(self.max).saturating_sub(self.min));
        if let Some(curve) = curve {
            return curve
                .map(offset as f64 * 100.0 / range as f64, true)
                .round() as u32;
        }
        ((offset * 100 + range / 2) / range) as u32
    }

    pub fn raw_at_percent(&self, percent: u32, curve: Option<&CalibrationCurve>) -> u32 {
        let range = u64::from(self.max.saturating_sub(self.min));
        if let Some(curve) = curve {
            let output = curve.map(f64::from(percent.min(100)), false);
            let clamped = if output.is_finite() {
                output.clamp(0.0, 100.0)
            } else {
                f64::from(percent.min(100))
            };
            return self
                .min
                .saturating_add((range as f64 * clamped / 100.0).round() as u32)
                .min(self.max);
        }
        self.min
            .saturating_add(((range * u64::from(percent.min(100)) + 50) / 100) as u32)
            .min(self.max)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BrightnessWrite {
    pub device_id: String,
    pub property: String,
    pub requested: u32,
    pub before: Option<u32>,
    pub after: Option<u32>,
    pub confirmed_percent: Option<u32>,
    pub confirmed: bool,
    pub verify_reads: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BrightnessState {
    pub targets: BTreeMap<String, u32>,
    pub confirmed: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub confirmed_percent: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remembered: BTreeMap<String, RememberedBrightness>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub remembered_sdr: BTreeMap<String, u32>,
}

impl BrightnessState {
    pub fn target(&self, device_id: &str) -> Option<u32> {
        self.targets.get(device_id).copied()
    }

    pub fn record(&mut self, write: &BrightnessWrite) {
        self.targets
            .insert(write.device_id.clone(), write.requested);
        if let Some(value) = write.after.filter(|_| write.confirmed) {
            self.confirmed.insert(write.device_id.clone(), value);
        }
        if let Some(percent) = write.confirmed_percent.filter(|_| write.confirmed) {
            self.confirmed_percent
                .insert(write.device_id.clone(), percent);
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BrightnessOperationResult {
    pub writes: Vec<BrightnessWrite>,
    pub warnings: Vec<String>,
    pub elapsed_ms: u32,
    #[serde(skip)]
    pub remembered: BTreeMap<String, RememberedBrightness>,
    #[serde(skip)]
    pub remembered_sdr: BTreeMap<String, u32>,
}

#[derive(Default, Debug)]
pub struct BrightnessQueue {
    pending: BTreeMap<(String, String), u32>,
}

impl BrightnessQueue {
    pub fn submit(
        &mut self,
        command: BrightnessCommand,
        values: &BTreeMap<String, BrightnessValue>,
    ) {
        self.submit_calibrated(command, values, |_| None);
    }

    pub fn submit_calibrated<'a>(
        &mut self,
        command: BrightnessCommand,
        values: &BTreeMap<String, BrightnessValue>,
        calibration: impl Fn(&str) -> Option<&'a CalibrationCurve>,
    ) {
        let mut cycle = BTreeMap::<String, BTreeSet<u32>>::new();
        for id in command.device_ids {
            let Some(current) = values.get(&id) else {
                continue;
            };
            if current.max < current.min {
                continue;
            }
            let curve = (command.property == "brightness")
                .then(|| calibration(&id))
                .flatten();
            let Some(next) = (match &command.action {
                BrightnessAction::SetPercentPerDevice(targets) => targets
                    .get(&id)
                    .map(|percent| current.raw_at_percent(*percent, curve)),
                BrightnessAction::SetPercentWithOverrides {
                    default_percent,
                    overrides,
                } => {
                    let percent = overrides.get(&id).copied().unwrap_or(*default_percent);
                    Some(current.raw_at_percent(percent, curve))
                }
                // The caller resolves the saved channel against the current binding.
                BrightnessAction::RestoreConfirmed { standard, sdr } => standard
                    .get(&id)
                    .map(|saved| saved.value)
                    .or_else(|| sdr.get(&id).copied())
                    .filter(|value| (current.min..=current.max).contains(value)),
                action => resolve_action(action, current, curve),
            }) else {
                continue;
            };
            let next = next.clamp(current.min, current.max);
            cycle.entry(id).or_default().insert(next);
        }
        for (id, values) in cycle {
            if let Some(value) = values.iter().next_back().copied() {
                // The key includes the property. A brightness drag cannot
                // overwrite a pending contrast or input-source command.
                self.pending.insert((id, command.property.clone()), value);
            }
        }
    }

    pub fn drain(&mut self) -> Vec<(String, String, u32)> {
        let pending = std::mem::take(&mut self.pending);
        pending
            .into_iter()
            .map(|((device, property), value)| (device, property, value))
            .collect()
    }
}

fn resolve_action(
    action: &BrightnessAction,
    current: &BrightnessValue,
    curve: Option<&CalibrationCurve>,
) -> Option<u32> {
    match action {
        BrightnessAction::Set(value) => Some(*value),
        BrightnessAction::SetPercent(percent) => Some(current.raw_at_percent(*percent, curve)),
        BrightnessAction::SetPercentPerDevice(_)
        | BrightnessAction::SetPercentWithOverrides { .. }
        | BrightnessAction::RestoreConfirmed { .. }
        | BrightnessAction::LinkedPercent { .. } => None,
        BrightnessAction::OffsetPercent(delta) => {
            if *delta == 0 {
                Some(current.value)
            } else {
                let percent = i64::from(current.percent_with(curve)) + i64::from(*delta);
                Some(current.raw_at_percent(percent.clamp(0, 100) as u32, curve))
            }
        }
        BrightnessAction::CyclePercent(levels) => {
            let mut levels = levels
                .iter()
                .copied()
                .filter(|percent| *percent <= 100)
                .map(|percent| current.raw_at_percent(percent, curve));
            let first = levels.next()?;
            Some(
                std::iter::once(first)
                    .chain(levels)
                    .skip_while(|value| *value != current.value)
                    .find(|value| *value != current.value)
                    .unwrap_or(first),
            )
        }
        BrightnessAction::Sequence(actions) => {
            let mut value = current.value;
            for action in actions {
                let intermediate = BrightnessValue {
                    value,
                    ..current.clone()
                };
                value = resolve_action(action, &intermediate, curve)?;
            }
            Some(value)
        }
    }
}

impl BrightnessOperationResult {
    pub fn confirmed_count(&self) -> usize {
        self.writes.iter().filter(|write| write.confirmed).count()
    }

    pub fn failed_count(&self) -> usize {
        self.writes.len().saturating_sub(self.confirmed_count())
    }
}

pub fn linked_values(
    ids: &[String],
    values: &BTreeMap<String, BrightnessValue>,
    source: &str,
    target: u32,
) -> Vec<(String, u32)> {
    let Some(source_value) = values.get(source) else {
        return Vec::new();
    };
    let delta = i64::from(target) - i64::from(source_value.value);
    ids.iter()
        .filter_map(|id| {
            let value = values.get(id)?;
            if value.max < value.min {
                return None;
            }
            let next = (i64::from(value.value) + delta)
                .clamp(i64::from(value.min), i64::from(value.max)) as u32;
            Some((id.clone(), next))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_values_match_the_recorded_curve_and_inverse() {
        let curve = CalibrationCurve::new(vec![
            CalibrationPoint {
                input: 100,
                output: 80,
            },
            CalibrationPoint {
                input: 50,
                output: 70,
            },
            CalibrationPoint {
                input: 0,
                output: 20,
            },
        ])
        .unwrap();
        let value = BrightnessValue {
            min: 0,
            max: 200,
            value: 90,
        };
        assert_eq!(value.raw_at_percent(25, Some(&curve)), 90);
        assert_eq!(value.percent_with(Some(&curve)), 25);
        let limited = BrightnessValue {
            value: 20,
            min: 20,
            max: 200,
        };
        assert_eq!(limited.raw_at_percent(0, Some(&curve)), 56);
        assert_eq!(limited.raw_at_percent(100, Some(&curve)), 164);
        assert_eq!(limited.percent_with(Some(&curve)), 0);
        assert_eq!(
            BrightnessValue {
                value: 200,
                ..limited
            }
            .percent_with(Some(&curve)),
            100
        );
        assert!(CalibrationCurve::new(vec![
            CalibrationPoint {
                input: 0,
                output: 10
            },
            CalibrationPoint {
                input: 25,
                output: 10
            },
        ])
        .is_err());
    }

    fn values() -> BTreeMap<String, BrightnessValue> {
        BTreeMap::from([
            (
                "a".into(),
                BrightnessValue {
                    value: 0,
                    min: 0,
                    max: 100,
                },
            ),
            (
                "b".into(),
                BrightnessValue {
                    value: 40,
                    min: 10,
                    max: 90,
                },
            ),
        ])
    }

    #[test]
    fn zero_is_a_real_linked_value() {
        let ids = vec!["a".into(), "b".into()];
        assert_eq!(
            linked_values(&ids, &values(), "a", 20),
            vec![("a".into(), 20), ("b".into(), 60)]
        );
    }

    #[test]
    fn same_device_different_properties_do_not_overwrite_each_other() {
        let mut queue = BrightnessQueue::default();
        let values = values();
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["a".into()],
                property: "brightness".into(),
                action: BrightnessAction::Set(55),
            },
            &values,
        );
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["a".into()],
                property: "contrast".into(),
                action: BrightnessAction::Set(66),
            },
            &values,
        );
        assert_eq!(
            queue.drain(),
            vec![
                ("a".into(), "brightness".into(), 55),
                ("a".into(), "contrast".into(), 66)
            ]
        );
    }

    #[test]
    fn latest_same_property_value_wins() {
        let mut queue = BrightnessQueue::default();
        let values = values();
        for value in [20, 40, 80] {
            queue.submit(
                BrightnessCommand {
                    device_ids: vec!["a".into()],
                    property: "brightness".into(),
                    action: BrightnessAction::Set(value),
                },
                &values,
            );
        }
        assert_eq!(queue.drain(), vec![("a".into(), "brightness".into(), 80)]);
    }

    #[test]
    fn cycle_uses_percentages_of_each_range_and_wraps() {
        let mut queue = BrightnessQueue::default();
        let values = values();
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["b".into()],
                property: "brightness".into(),
                action: BrightnessAction::CyclePercent(vec![25, 50, 100, 101]),
            },
            &values,
        );
        assert_eq!(queue.drain(), vec![("b".into(), "brightness".into(), 30)]);
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["b".into()],
                property: "brightness".into(),
                action: BrightnessAction::CyclePercent(vec![25, 50, 100, 101]),
            },
            &BTreeMap::from([(
                "b".into(),
                BrightnessValue {
                    value: 100,
                    min: 10,
                    max: 100,
                },
            )]),
        );
        assert_eq!(queue.drain(), vec![("b".into(), "brightness".into(), 33)]);
    }

    #[test]
    fn sequence_preserves_action_order_and_uses_final_value() {
        let mut queue = BrightnessQueue::default();
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["a".into()],
                property: "brightness".into(),
                action: BrightnessAction::Sequence(vec![
                    BrightnessAction::SetPercent(30),
                    BrightnessAction::OffsetPercent(10),
                ]),
            },
            &values(),
        );
        assert_eq!(queue.drain(), vec![("a".into(), "brightness".into(), 40)]);
    }

    #[test]
    fn percent_offset_converts_to_each_monitors_raw_step() {
        let mut queue = BrightnessQueue::default();
        let mut values = values();
        values.insert(
            "wide".into(),
            BrightnessValue {
                value: 110,
                min: 20,
                max: 200,
            },
        );
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["wide".into(), "a".into()],
                property: "brightness".into(),
                action: BrightnessAction::OffsetPercent(5),
            },
            &values,
        );
        assert_eq!(
            queue.drain(),
            vec![
                ("a".into(), "brightness".into(), 5),
                ("wide".into(), "brightness".into(), 119)
            ]
        );
    }

    #[test]
    fn per_device_percent_targets_use_each_device_range() {
        let mut queue = BrightnessQueue::default();
        let values = BTreeMap::from([
            (
                "a".into(),
                BrightnessValue {
                    value: 50,
                    min: 0,
                    max: 100,
                },
            ),
            (
                "b".into(),
                BrightnessValue {
                    value: 40,
                    min: 20,
                    max: 200,
                },
            ),
        ]);
        queue.submit(
            BrightnessCommand {
                device_ids: vec!["a".into(), "b".into()],
                property: "brightness".into(),
                action: BrightnessAction::SetPercentPerDevice(BTreeMap::from([
                    ("a".into(), 25),
                    ("b".into(), 25),
                ])),
            },
            &values,
        );
        assert_eq!(
            queue.drain(),
            vec![
                ("a".into(), "brightness".into(), 25),
                ("b".into(), "brightness".into(), 65),
            ]
        );
    }

    #[test]
    fn state_keeps_target_and_confirmed_values_separate() {
        let mut state = BrightnessState::default();
        state.record(&BrightnessWrite {
            device_id: "a".into(),
            property: "brightness".into(),
            requested: 31,
            before: Some(72),
            after: Some(31),
            confirmed_percent: Some(31),
            confirmed: true,
            verify_reads: 1,
            error: None,
        });
        state.record(&BrightnessWrite {
            device_id: "a".into(),
            property: "brightness".into(),
            requested: 44,
            before: Some(31),
            after: None,
            confirmed_percent: None,
            confirmed: false,
            verify_reads: 2,
            error: Some("offline".into()),
        });
        assert_eq!(state.target("a"), Some(44));
        assert_eq!(state.confirmed.get("a"), Some(&31));
    }
}
