use std::collections::BTreeMap;

pub struct BrightnessTransition {
    targets: BTreeMap<String, (u32, u32)>,
    started_ms: u64,
    duration_ms: u64,
    step_percent: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TransitionFrame {
    pub percentages: BTreeMap<String, u32>,
    pub finished: bool,
}

impl BrightnessTransition {
    /// `targets` maps each display identity to its start and target percentages.
    /// The caller supplies a single monotonic clock and chooses the send cadence.
    pub fn new(
        targets: BTreeMap<String, (u32, u32)>,
        started_ms: u64,
        duration_ms: u64,
        step_percent: u32,
    ) -> Result<Self, &'static str> {
        if targets.is_empty() || targets.values().any(|&(from, to)| from > 100 || to > 100) {
            return Err("亮度过渡需要有效的显示器目标和 0–100% 的起止亮度");
        }
        if !(1..=100).contains(&step_percent) {
            return Err("亮度过渡步长须为 1–100 个百分比点");
        }
        Ok(Self {
            targets,
            started_ms,
            duration_ms,
            step_percent,
        })
    }

    /// A late sample still returns the exact endpoint after a slow display response.
    pub fn sample(&self, now_ms: u64) -> Option<TransitionFrame> {
        let elapsed = now_ms.checked_sub(self.started_ms)?;
        let finished = elapsed >= self.duration_ms;
        let percentages = self
            .targets
            .iter()
            .map(|(id, &(from, to))| {
                let percent = if finished {
                    to
                } else {
                    let distance = u128::from(from.abs_diff(to));
                    let traveled =
                        (distance * u128::from(elapsed) / u128::from(self.duration_ms)) as u32;
                    // Quantize distance from the starting value. The final frame can
                    // land between steps when the desired target is off the grid.
                    let step = traveled / self.step_percent * self.step_percent;
                    if to >= from {
                        from + step
                    } else {
                        from - step
                    }
                };
                (id.clone(), percent)
            })
            .collect();
        Some(TransitionFrame {
            percentages,
            finished,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_independent_displays_from_zero_and_respects_step_size() {
        let transition = BrightnessTransition::new(
            BTreeMap::from([
                ("a".into(), (0, 83)),
                ("b".into(), (100, 0)),
                ("c".into(), (7, 7)),
            ]),
            2_000,
            1_000,
            10,
        )
        .unwrap();
        for (at, expected, finished) in [
            (2_000, [0, 100, 7], false),
            (2_500, [40, 50, 7], false),
            (2_999, [80, 10, 7], false),
            (3_000, [83, 0, 7], true),
            (4_500, [83, 0, 7], true),
        ] {
            let frame = transition.sample(at).unwrap();
            assert_eq!(
                frame.percentages.into_values().collect::<Vec<_>>(),
                expected
            );
            assert_eq!(frame.finished, finished);
        }
        assert!(transition.sample(1_999).is_none());
    }

    #[test]
    fn handles_instant_and_large_intervals_without_overflow() {
        let values = BTreeMap::from([("a".into(), (100, 0))]);
        let instant = BrightnessTransition::new(values.clone(), 12, 0, 1).unwrap();
        let frame = instant.sample(12).unwrap();
        assert!(frame.finished);
        assert_eq!(frame.percentages["a"], 0);

        let long = BrightnessTransition::new(values, 0, u64::MAX, 1).unwrap();
        assert_eq!(long.sample(u64::MAX / 2 + 1).unwrap().percentages["a"], 50);
        assert_eq!(long.sample(u64::MAX).unwrap().percentages["a"], 0);
    }

    #[test]
    fn rejects_out_of_range_targets_or_zero_step() {
        assert!(BrightnessTransition::new(BTreeMap::new(), 0, 1, 1).is_err());
        assert!(
            BrightnessTransition::new(BTreeMap::from([("a".into(), (0, 101))]), 0, 1, 1).is_err()
        );
        assert!(
            BrightnessTransition::new(BTreeMap::from([("a".into(), (0, 1))]), 0, 1, 0).is_err()
        );
    }
}
