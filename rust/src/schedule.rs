use crate::{
    automation::{
        brightness_targets, interpolate_targets, select_rule, AutomationAction, AutomationDecision,
        AutomationRule, AutomationTiming, SolarTiming,
    },
    config::Config,
    preset::BrightnessPreset,
    solar_time::event_utc,
    time_events::EventDay,
};
use std::{cmp::Reverse, collections::BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalMinute {
    pub date: u32,
    pub minute: u16,
    /// Monday is 0 and Sunday is 6.
    pub weekday: u8,
}

pub trait SolarTimeZone {
    /// Resolve a local wall time to UTC seconds. Ambiguous exact minutes prefer
    /// the first occurrence. A daylight-saving gap can return `None`.
    fn utc_at(&self, date: u32, minute: u16) -> Option<i64>;
    fn local_at(&self, utc_seconds: i64) -> Option<LocalMinute>;
}

#[derive(Clone, Copy)]
struct DatedOccurrence {
    index: usize,
    anchor: LocalMinute,
    at: LocalMinute,
    utc_minute: i64,
}

type FixedTiming = (usize, u16, u8);

#[cfg(windows)]
struct TimeCache {
    date: u32,
    zone: SystemSolarTimeZone,
    solar_timings: Vec<(usize, SolarTiming)>,
    solar_occurrences: Vec<DatedOccurrence>,
    fixed: Option<FixedCache>,
}

#[cfg(windows)]
struct FixedCache {
    timings: Vec<FixedTiming>,
    occurrences: Vec<DatedOccurrence>,
}

#[derive(Default)]
pub struct Schedule {
    date: u32,
    handled: BTreeSet<u16>,
    manual_ms: Option<u64>,
    automation_date: u32,
    automation_handled: BTreeSet<(u32, String)>,
    interpolation_active: bool,
    last_interpolated: Option<AutomationAction>,
    interpolation_retry_at: u64,
    #[cfg(windows)]
    time_cache: Option<TimeCache>,
}

fn month_days(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap =
                year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
            28 + u32::from(leap)
        }
        _ => 31,
    }
}

fn previous_date(date: u32) -> u32 {
    let day = date % 100;
    let month = date / 100 % 100;
    let year = date / 10000;
    if day > 1 {
        return date - 1;
    }
    if month <= 1 {
        return year.saturating_sub(1) * 10000 + 1231;
    }
    year * 10000 + (month - 1) * 100 + month_days(year, month - 1)
}

fn next_date(date: u32) -> u32 {
    let month = date / 100 % 100;
    let year = date / 10000;
    if date % 100 < month_days(year, month) {
        date + 1
    } else if month < 12 {
        year * 10000 + (month + 1) * 100 + 1
    } else {
        (year + 1) * 10000 + 101
    }
}

fn valid_clock(clock: LocalMinute) -> bool {
    let year = clock.date / 10000;
    let month = clock.date / 100 % 100;
    let day = clock.date % 100;
    (1..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=month_days(year, month)).contains(&day)
        && clock.minute < 1440
        && clock.weekday < 7
}

fn solar_timings(rules: &[AutomationRule]) -> impl Iterator<Item = (usize, SolarTiming)> + '_ {
    rules
        .iter()
        .enumerate()
        .filter_map(|(index, rule)| rule.solar_timing().map(|timing| (index, timing)))
}

fn solar_occurrences(
    date: u32,
    zone: &impl SolarTimeZone,
    timings: &[(usize, SolarTiming)],
) -> Vec<DatedOccurrence> {
    if timings.is_empty() {
        return Vec::new();
    }
    let yesterday = previous_date(date);
    let start = previous_date(previous_date(yesterday));
    let tomorrow = next_date(date);
    let end = next_date(next_date(tomorrow));
    let reference_days =
        std::iter::successors(Some(start), |day| (*day < end).then(|| next_date(*day)));
    let mut occurrences = Vec::new();
    // Include the dates on both sides of the action window. An event
    // may cross the local date by longitude, a time-zone change, or its offset.
    for reference in reference_days.filter_map(|day| zone.utc_at(day, 12 * 60)) {
        for &(index, timing) in timings {
            let Some(base) = event_utc(
                reference,
                timing.latitude,
                timing.longitude,
                timing.event,
                0,
            ) else {
                continue;
            };
            let at_utc = base + i64::from(timing.offset_minutes) * 60;
            if let (Some(anchor), Some(at)) = (zone.local_at(base), zone.local_at(at_utc)) {
                if (yesterday..=tomorrow).contains(&at.date) {
                    occurrences.push(DatedOccurrence {
                        index,
                        anchor,
                        at,
                        utc_minute: at_utc.div_euclid(60),
                    });
                }
            }
        }
    }
    occurrences
}

fn fixed_timings(rules: &[AutomationRule]) -> impl Iterator<Item = FixedTiming> + '_ {
    rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.enabled && rule.weekday_mask & !0x7f == 0)
        .filter_map(|(index, rule)| {
            let minute = rule.fixed_minute()?;
            (minute < 1440).then_some((index, minute, rule.weekday_mask))
        })
}

fn fixed_occurrences(
    clock: LocalMinute,
    zone: &impl SolarTimeZone,
    timings: &[FixedTiming],
) -> Vec<DatedOccurrence> {
    let dates = [
        (previous_date(clock.date), (clock.weekday + 6) % 7),
        (clock.date, clock.weekday),
        (next_date(clock.date), (clock.weekday + 1) % 7),
    ];
    dates
        .into_iter()
        .flat_map(|(date, weekday)| {
            timings.iter().filter_map(move |&(index, minute, mask)| {
                if !weekday_matches(mask, weekday) {
                    return None;
                }
                let utc_seconds = zone.utc_at(date, minute)?;
                let at = LocalMinute {
                    date,
                    minute,
                    weekday,
                };
                Some(DatedOccurrence {
                    index,
                    anchor: at,
                    at,
                    utc_minute: utc_seconds.div_euclid(60),
                })
            })
        })
        .collect()
}

fn weekday_matches(mask: u8, weekday: u8) -> bool {
    weekday < 7 && mask & !0x7f == 0 && (mask == 0 || mask & (1 << weekday) != 0)
}

#[derive(Clone, Copy)]
struct SelectedRule<'a> {
    anchor: u32,
    rule: &'a AutomationRule,
}

fn fixed_selection(rules: &[AutomationRule], clock: LocalMinute) -> Option<SelectedRule<'_>> {
    select_rule(rules, clock.minute, clock.weekday).map(|selected| SelectedRule {
        anchor: match selected.day {
            EventDay::Today => clock.date,
            EventDay::Previous => previous_date(clock.date),
        },
        rule: selected.value,
    })
}

fn select_with_solar<'a>(
    rules: &'a [AutomationRule],
    zone: &impl SolarTimeZone,
    clock: LocalMinute,
    utc_minute: i64,
    occurrences: &[DatedOccurrence],
) -> Option<SelectedRule<'a>> {
    let fixed = fixed_selection(rules, clock);
    if fixed.is_some_and(|selected| selected.rule.timing == AutomationTiming::Window) {
        return fixed;
    }
    let solar = occurrences
        .iter()
        .filter(|event| {
            event.utc_minute <= utc_minute
                && weekday_matches(rules[event.index].weekday_mask, event.anchor.weekday)
        })
        .max_by_key(|event| (event.utc_minute, event.index));
    let Some(solar) = solar else {
        return fixed;
    };
    if let Some(fixed) = fixed {
        let fixed_index = rules
            .iter()
            .position(|rule| std::ptr::eq(rule, fixed.rule))?;
        let fixed_minute = fixed.rule.start_minute;
        // Preserve fixed wall-clock ordering during a DST gap. When both
        // times exist, compare their UTC minutes to distinguish a fold.
        let solar_is_earlier = match zone
            .utc_at(fixed.anchor, fixed_minute)
            .map(|seconds| seconds.div_euclid(60))
            .filter(|minute| *minute <= utc_minute)
        {
            Some(fixed_utc) => (solar.utc_minute, solar.index) < (fixed_utc, fixed_index),
            None => {
                (solar.at.date, solar.at.minute, solar.index)
                    < (fixed.anchor, fixed_minute, fixed_index)
            }
        };
        if solar_is_earlier {
            return Some(fixed);
        }
    }
    Some(SelectedRule {
        anchor: solar.anchor.date,
        rule: &rules[solar.index],
    })
}

enum Interpolation<'a> {
    Window(SelectedRule<'a>),
    Target {
        rule_id: &'a str,
        action: AutomationAction,
    },
}

fn select_interpolation<'a>(
    rules: &'a [AutomationRule],
    presets: &[BrightnessPreset],
    clock: LocalMinute,
    utc_minute: i64,
    fixed: &[DatedOccurrence],
    solar: &[DatedOccurrence],
) -> Option<Interpolation<'a>> {
    if let Some(window) = fixed_selection(rules, clock)
        .filter(|selected| selected.rule.timing == AutomationTiming::Window)
    {
        return Some(Interpolation::Window(window));
    }
    let candidates = fixed
        .iter()
        .chain(solar)
        .filter(|event| weekday_matches(rules[event.index].weekday_mask, event.anchor.weekday))
        // A multi-action rule must run as one ordered unit. Treating its
        // first brightness step as an interpolated target would silently
        // drop the remaining actions.
        .filter(|event| rules[event.index].action.steps().len() == 1)
        .filter(|event| {
            brightness_targets(&rules[event.index], presets)
                .is_some_and(|values| !values.is_empty())
        });
    let current = candidates
        .clone()
        .filter(|event| event.utc_minute <= utc_minute)
        .max_by_key(|event| (event.utc_minute, event.index))?;
    let current_rule = &rules[current.index];
    let values = brightness_targets(current_rule, presets)?;
    if values.is_empty() {
        return None;
    }
    let next = candidates
        .filter(|event| event.utc_minute > utc_minute)
        .min_by_key(|event| (event.utc_minute, Reverse(event.index)));
    let target = if let Some((next, next_values)) = next.and_then(|next| {
        brightness_targets(&rules[next.index], presets).map(|values| (next, values))
    }) {
        interpolate_targets(
            values,
            next_values,
            (utc_minute - current.utc_minute) as u64,
            (next.utc_minute - current.utc_minute) as u64,
        )
    } else {
        values.clone()
    };
    Some(Interpolation::Target {
        rule_id: &current_rule.id,
        action: AutomationAction::SetBrightness(target),
    })
}

impl Schedule {
    pub fn manual(&mut self, monotonic_ms: u64) {
        self.manual_ms = Some(monotonic_ms);
        self.invalidate_interpolated_target();
    }
    pub fn manual_override_active(&self, monotonic_ms: u64) -> bool {
        self.manual_ms
            .is_some_and(|time| monotonic_ms.saturating_sub(time) < 600_000)
    }
    pub fn tick(
        &mut self,
        date: u32,
        minute: u16,
        monotonic_ms: u64,
        cfg: &Config,
    ) -> Option<bool> {
        if date != self.date {
            self.date = date;
            self.handled.clear();
        }
        if !cfg.schedule_enabled
            || (minute != cfg.dark_at.minutes() && minute != cfg.light_at.minutes())
            || !self.handled.insert(minute)
        {
            return None;
        }
        if self.manual_override_active(monotonic_ms) {
            return None;
        }
        Some(minute == cfg.dark_at.minutes())
    }

    pub fn automation_tick(
        &mut self,
        date: u32,
        minute: u16,
        weekday: u8,
        monotonic_ms: u64,
        rules: &[AutomationRule],
    ) -> Option<AutomationDecision> {
        self.automation_tick_when(date, minute, weekday, monotonic_ms, rules, |_| true)
    }

    /// Defer the winning rule before recording it as handled if its action cannot run.
    pub fn automation_tick_when(
        &mut self,
        date: u32,
        minute: u16,
        weekday: u8,
        monotonic_ms: u64,
        rules: &[AutomationRule],
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        self.set_interpolation_enabled(rules, false);
        let clock = LocalMinute {
            date,
            minute,
            weekday,
        };
        self.handle_selection(date, monotonic_ms, fixed_selection(rules, clock), allowed)
    }

    /// Replay recurring rules at a UTC instant in the supplied local time zone.
    pub fn automation_tick_with_solar_when(
        &mut self,
        utc_seconds: i64,
        monotonic_ms: u64,
        rules: &[AutomationRule],
        zone: &impl SolarTimeZone,
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        let clock = zone
            .local_at(utc_seconds)
            .filter(|time| valid_clock(*time))?;
        self.set_interpolation_enabled(rules, false);
        let timings: Vec<_> = solar_timings(rules).collect();
        let occurrences = solar_occurrences(clock.date, zone, &timings);
        let selected =
            select_with_solar(rules, zone, clock, utc_seconds.div_euclid(60), &occurrences);
        self.handle_selection(clock.date, monotonic_ms, selected, allowed)
    }

    /// Replay the timeline in a supplied time zone without reading the system clock.
    pub fn automation_tick_with_interpolation_when(
        &mut self,
        utc_seconds: i64,
        monotonic_ms: u64,
        rules: &[AutomationRule],
        presets: &[BrightnessPreset],
        zone: &impl SolarTimeZone,
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        let clock = zone
            .local_at(utc_seconds)
            .filter(|time| valid_clock(*time))?;
        self.set_interpolation_enabled(rules, true);
        let solar = solar_occurrences(clock.date, zone, &solar_timings(rules).collect::<Vec<_>>());
        let fixed = fixed_occurrences(clock, zone, &fixed_timings(rules).collect::<Vec<_>>());
        let selected = select_with_solar(rules, zone, clock, utc_seconds.div_euclid(60), &solar);
        if selected
            .as_ref()
            .is_some_and(|selected| selected.rule.action.steps().len() > 1)
        {
            self.invalidate_interpolated_target();
            return self.handle_selection(clock.date, monotonic_ms, selected, allowed);
        }
        let target = select_interpolation(
            rules,
            presets,
            clock,
            utc_seconds.div_euclid(60),
            &fixed,
            &solar,
        );
        self.handle_interpolation(clock.date, monotonic_ms, target, allowed)
    }

    /// Resolve solar rules in the Windows system time zone. Existing time rules
    /// can still run if the system zone is temporarily unavailable.
    #[cfg(windows)]
    pub fn automation_tick_system_when(
        &mut self,
        date: u32,
        minute: u16,
        weekday: u8,
        monotonic_ms: u64,
        rules: &[AutomationRule],
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        self.automation_tick_system_with_interpolation_when(
            LocalMinute {
                date,
                minute,
                weekday,
            },
            monotonic_ms,
            rules,
            None,
            allowed,
        )
    }

    /// Apply the active window, a timed brightness node, or its interpolated
    /// target. Pass `Some(presets)` to enable interpolation.
    #[cfg(windows)]
    pub fn automation_tick_system_with_interpolation_when(
        &mut self,
        wall_clock: LocalMinute,
        monotonic_ms: u64,
        rules: &[AutomationRule],
        presets: Option<&[BrightnessPreset]>,
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
        self.set_interpolation_enabled(rules, presets.is_some());
        let has_solar = solar_timings(rules).next().is_some();
        let has_timeline =
            presets.is_some() && (has_solar || fixed_timings(rules).next().is_some());
        if !has_solar && !has_timeline {
            self.time_cache = None;
            return self.handle_selection(
                wall_clock.date,
                monotonic_ms,
                fixed_selection(rules, wall_clock),
                allowed,
            );
        }
        let now = unsafe { GetSystemTimeAsFileTime() };
        let seconds = unix_seconds(now);
        let Some((zone, clock)) = SystemSolarTimeZone::current().and_then(|zone| {
            zone.local_at(seconds)
                .filter(|time| valid_clock(*time))
                .map(|clock| (zone, clock))
        }) else {
            self.invalidate_interpolated_target();
            return self.handle_selection(
                wall_clock.date,
                monotonic_ms,
                fixed_selection(rules, wall_clock),
                allowed,
            );
        };
        if self.time_cache.as_ref().is_none_or(|cache| {
            cache.date != clock.date
                || cache.zone != zone
                || !solar_timings(rules).eq(cache.solar_timings.iter().copied())
        }) {
            let timings: Vec<_> = solar_timings(rules).collect();
            let occurrences = solar_occurrences(clock.date, &zone, &timings);
            self.time_cache = Some(TimeCache {
                date: clock.date,
                zone,
                solar_timings: timings,
                solar_occurrences: occurrences,
                fixed: None,
            });
        }
        let utc_minute = seconds.div_euclid(60);
        let cache = self.time_cache.as_mut()?;
        if let Some(presets) = presets {
            if cache
                .fixed
                .as_ref()
                .is_none_or(|fixed| !fixed_timings(rules).eq(fixed.timings.iter().copied()))
            {
                let timings: Vec<_> = fixed_timings(rules).collect();
                let occurrences = fixed_occurrences(clock, &zone, &timings);
                cache.fixed = Some(FixedCache {
                    timings,
                    occurrences,
                });
            }
            let selected =
                select_with_solar(rules, &zone, clock, utc_minute, &cache.solar_occurrences);
            if selected
                .as_ref()
                .is_some_and(|selected| selected.rule.action.steps().len() > 1)
            {
                self.invalidate_interpolated_target();
                return self.handle_selection(clock.date, monotonic_ms, selected, allowed);
            }
            let target = select_interpolation(
                rules,
                presets,
                clock,
                utc_minute,
                &cache.fixed.as_ref()?.occurrences,
                &cache.solar_occurrences,
            );
            return self.handle_interpolation(clock.date, monotonic_ms, target, allowed);
        }
        cache.fixed = None;
        let selected = select_with_solar(rules, &zone, clock, utc_minute, &cache.solar_occurrences);
        self.handle_selection(clock.date, monotonic_ms, selected, allowed)
    }

    /// Let the current curve be applied after a display reconnects or another
    /// brightness owner releases control, even if its rounded value is unchanged.
    pub fn invalidate_interpolated_target(&mut self) {
        self.last_interpolated = None;
        self.interpolation_retry_at = 0;
    }

    pub fn has_interpolated_target(&self) -> bool {
        self.last_interpolated.is_some()
    }

    pub fn retry_interpolated_target_at(&mut self, monotonic_ms: u64) {
        self.last_interpolated = None;
        self.interpolation_retry_at = monotonic_ms;
    }

    fn set_interpolation_enabled(&mut self, rules: &[AutomationRule], enabled: bool) {
        if self.interpolation_active != enabled {
            self.interpolation_active = enabled;
            self.invalidate_interpolated_target();
            if !enabled {
                // Switching to discrete mode should apply the current node.
                // Preserve completed window actions, including power events.
                self.automation_handled.retain(|(_, id)| {
                    !rules.iter().any(|rule| {
                        rule.timing != AutomationTiming::Window && rule.id.eq_ignore_ascii_case(id)
                    })
                });
            }
        }
    }

    /// Let modified rules take effect immediately while preserving the most
    /// recent execution record for rules whose complete definition stayed the same.
    pub fn automation_rules_changed(
        &mut self,
        previous: &[AutomationRule],
        next: &[AutomationRule],
    ) {
        if previous != next {
            self.invalidate_interpolated_target();
        }
        self.automation_handled.retain(|(_, id)| {
            previous
                .iter()
                .find(|rule| rule.id.eq_ignore_ascii_case(id))
                .is_some_and(|old| next.iter().any(|rule| rule == old))
        });
    }

    /// Re-arm automation rules that reference any modified brightness preset so
    /// updated preset values take effect immediately without waiting a day.
    pub fn presets_changed(&mut self, rules: &[AutomationRule], changed_preset_ids: &[String]) {
        if changed_preset_ids.is_empty() {
            return;
        }
        self.invalidate_interpolated_target();
        self.automation_handled.retain(|(_, rule_id)| {
            !rules.iter().any(|rule| {
                rule.id.eq_ignore_ascii_case(rule_id)
                    && rule.action.steps().iter().any(|step| {
                        matches!(step, AutomationAction::ApplyPreset(id)
                            if changed_preset_ids.iter().any(|changed| changed.eq_ignore_ascii_case(id)))
                    })
            })
        });
    }

    fn handle_interpolation(
        &mut self,
        date: u32,
        monotonic_ms: u64,
        target: Option<Interpolation<'_>>,
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        match target {
            Some(Interpolation::Window(selected)) => {
                self.invalidate_interpolated_target();
                self.handle_selection(date, monotonic_ms, Some(selected), allowed)
            }
            Some(Interpolation::Target { rule_id, action })
                if monotonic_ms >= self.interpolation_retry_at
                    && !self.manual_override_active(monotonic_ms)
                    && allowed(&action) =>
            {
                if self.last_interpolated.as_ref() == Some(&action) {
                    return None;
                }
                self.last_interpolated = Some(action.clone());
                Some(AutomationDecision::Apply {
                    rule_id: rule_id.into(),
                    action,
                })
            }
            _ => {
                self.last_interpolated = None;
                None
            }
        }
    }

    fn handle_selection(
        &mut self,
        date: u32,
        monotonic_ms: u64,
        selected: Option<SelectedRule<'_>>,
        allowed: impl FnOnce(&AutomationAction) -> bool,
    ) -> Option<AutomationDecision> {
        if date != self.automation_date {
            self.automation_date = date;
            // A shifted event can be anchored before or after its firing date.
            // Retain neighboring anchors when a local clock rolls back.
            let earliest = previous_date(previous_date(previous_date(date)));
            let latest = next_date(next_date(date));
            self.automation_handled
                .retain(|(day, _)| (earliest..=latest).contains(day));
        }
        let selected = selected?;
        if !allowed(&selected.rule.action)
            || !self
                .automation_handled
                .insert((selected.anchor, selected.rule.id.to_ascii_lowercase()))
        {
            return None;
        }
        Some(selected.rule.decision(monotonic_ms, self.manual_ms))
    }
}

#[cfg(windows)]
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{
        FileTimeToSystemTime, GetDynamicTimeZoneInformation, SystemTimeToFileTime,
        SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTimeEx,
        DYNAMIC_TIME_ZONE_INFORMATION, TIME_ZONE_ID_INVALID,
    },
};

#[cfg(windows)]
const UNIX_EPOCH_FROM_FILETIME: i64 = 11_644_473_600;
#[cfg(windows)]
const FILETIME_TICKS_PER_SECOND: u64 = 10_000_000;

#[cfg(windows)]
fn unix_seconds(value: FILETIME) -> i64 {
    let ticks = (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime);
    (ticks / FILETIME_TICKS_PER_SECOND) as i64 - UNIX_EPOCH_FROM_FILETIME
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct SystemSolarTimeZone(DYNAMIC_TIME_ZONE_INFORMATION);

#[cfg(windows)]
impl SystemSolarTimeZone {
    fn current() -> Option<Self> {
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        let status = unsafe { GetDynamicTimeZoneInformation(&mut zone) };
        (status != TIME_ZONE_ID_INVALID).then_some(Self(zone))
    }
}

#[cfg(windows)]
impl SolarTimeZone for SystemSolarTimeZone {
    fn utc_at(&self, date: u32, minute: u16) -> Option<i64> {
        let local = SYSTEMTIME {
            wYear: u16::try_from(date / 10000).ok()?,
            wMonth: (date / 100 % 100) as u16,
            wDay: (date % 100) as u16,
            wHour: minute / 60,
            wMinute: minute % 60,
            ..SYSTEMTIME::default()
        };
        let mut utc = SYSTEMTIME::default();
        let mut filetime = FILETIME::default();
        unsafe {
            TzSpecificLocalTimeToSystemTimeEx(Some(&self.0), &local, &mut utc).ok()?;
            SystemTimeToFileTime(&utc, &mut filetime).ok()?;
        }
        let seconds = unix_seconds(filetime);
        let bias_change = i64::from(self.0.DaylightBias).abs_diff(i64::from(self.0.StandardBias));
        let early = seconds - (bias_change as i64 * 60);
        // Win32 can pick the standard-time mapping in the repeated hour.
        // Round-trip the earlier mapping before choosing a date for a fixed event.
        [early, seconds].into_iter().find(|&candidate| {
            self.local_at(candidate)
                .is_some_and(|time| time.date == date && time.minute == minute)
        })
    }

    fn local_at(&self, utc_seconds: i64) -> Option<LocalMinute> {
        let ticks = u64::try_from(utc_seconds.checked_add(UNIX_EPOCH_FROM_FILETIME)?)
            .ok()?
            .checked_mul(FILETIME_TICKS_PER_SECOND)?;
        let filetime = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        unsafe {
            FileTimeToSystemTime(&filetime, &mut utc).ok()?;
            SystemTimeToTzSpecificLocalTimeEx(Some(&self.0), &utc, &mut local).ok()?;
        }
        Some(LocalMinute {
            date: u32::from(local.wYear) * 10000
                + u32::from(local.wMonth) * 100
                + u32::from(local.wDay),
            minute: local.wHour * 60 + local.wMinute,
            weekday: ((local.wDayOfWeek + 6) % 7) as u8,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{automation::runtime_rules, config::SystemTheme, solar_time::SolarEvent};

    struct TestZone {
        reference_date: u32,
        reference_midnight: i64,
        weekday: i64,
        transition_utc: i64,
        offsets: [i64; 2],
    }

    impl TestZone {
        fn date_at(&self, day: i64) -> u32 {
            let step = if day < 0 { previous_date } else { next_date };
            (0..day.abs()).fold(self.reference_date, |date, _| step(date))
        }
    }

    impl SolarTimeZone for TestZone {
        fn utc_at(&self, date: u32, minute: u16) -> Option<i64> {
            let day = (-6..=6).find(|&day| self.date_at(day) == date)?;
            let local = self.reference_midnight + day * 86_400 + i64::from(minute) * 60;
            self.offsets
                .map(|offset| local - offset)
                .into_iter()
                .filter(|&utc| {
                    self.local_at(utc)
                        .is_some_and(|time| time.date == date && time.minute == minute)
                })
                .min()
        }

        fn local_at(&self, utc_seconds: i64) -> Option<LocalMinute> {
            let offset = self.offsets[usize::from(utc_seconds >= self.transition_utc)];
            let local = utc_seconds + offset - self.reference_midnight;
            let day = local.div_euclid(86_400);
            (-6..=6).contains(&day).then(|| LocalMinute {
                date: self.date_at(day),
                minute: (local.rem_euclid(86_400) / 60) as u16,
                weekday: (self.weekday + day).rem_euclid(7) as u8,
            })
        }
    }

    const SHANGHAI: TestZone = TestZone {
        reference_date: 20261129,
        reference_midnight: 1_795_910_400,
        weekday: 6,
        transition_utc: 0,
        offsets: [28_800, 28_800],
    };
    const SHANGHAI_SUNRISE: i64 = 1_795_905_262;
    const SHANGHAI_SUNSET: i64 = 1_795_942_383;

    fn sun_rule(
        id: &str,
        event: SolarEvent,
        coordinates: (f64, f64),
        offset: i16,
    ) -> AutomationRule {
        AutomationRule {
            timing: AutomationTiming::Solar(SolarTiming {
                event,
                latitude: coordinates.0,
                longitude: coordinates.1,
                offset_minutes: offset,
            }),
            ..preset_time(id, 0, 1 << 6)
        }
    }

    fn replay(
        schedule: &mut Schedule,
        rules: &[AutomationRule],
        zone: &TestZone,
        utc: i64,
        expected: Option<&str>,
    ) {
        let result = schedule.automation_tick_with_solar_when(utc, 700_000, rules, zone, |_| true);
        match (expected, result) {
            (Some(expected), Some(AutomationDecision::Apply { rule_id, .. })) => {
                assert_eq!(rule_id, expected)
            }
            (None, None) => {}
            (expected, actual) => panic!("expected {expected:?}, got {actual:?} at {utc}"),
        }
    }

    #[test]
    fn dates_dst_and_manual_override() {
        let c = Config {
            schedule_enabled: true,
            ..Config::default()
        };
        let mut s = Schedule::default();
        assert_eq!(s.tick(20261101, 1380, 0, &c), Some(true));
        assert_eq!(s.tick(20261101, 1380, 1000, &c), None);
        assert_eq!(s.tick(20261101, 1300, 2000, &c), None);
        assert_eq!(s.tick(20261101, 1380, 3000, &c), None);
        assert_eq!(s.tick(20261102, 1380, 86_400_000, &c), Some(true));
        s.manual(86_400_000);
        assert_eq!(s.tick(20261103, 420, 86_400_010, &c), None);
        assert_eq!(s.tick(20261103, 420, 87_100_000, &c), None);
        assert_eq!(s.tick(20261104, 420, 172_800_000, &c), Some(false));
    }

    #[test]
    fn overnight_automation_runs_once_and_does_not_retry_after_manual_override() {
        let rule = AutomationRule {
            id: "night".into(),
            enabled: true,
            priority: 1,
            timing: AutomationTiming::Window,
            start_minute: 22 * 60,
            end_minute: 60,
            weekday_mask: 1 << 5,
            action: AutomationAction::SimulatedDark,
        };
        let mut schedule = Schedule::default();
        assert!(matches!(
            schedule.automation_tick(20261031, 22 * 60, 5, 1000, std::slice::from_ref(&rule)),
            Some(AutomationDecision::Apply { .. })
        ));
        assert_eq!(
            schedule.automation_tick(20261101, 30, 6, 2000, std::slice::from_ref(&rule)),
            None
        );
        schedule.manual(3000);
        assert!(matches!(
            schedule.automation_tick(20261107, 22 * 60, 5, 4000, std::slice::from_ref(&rule)),
            Some(AutomationDecision::SkippedManualOverride { .. })
        ));
        assert_eq!(
            schedule.automation_tick(20261108, 30, 6, 900_000, &[rule]),
            None
        );
    }

    fn preset_time(id: &str, minute: u16, weekday_mask: u8) -> AutomationRule {
        AutomationRule {
            id: id.into(),
            enabled: true,
            priority: 0,
            timing: AutomationTiming::FixedTime,
            start_minute: minute,
            end_minute: minute,
            weekday_mask,
            action: AutomationAction::ApplyPreset(id.into()),
        }
    }

    #[test]
    fn fixed_time_uses_occurrence_day_and_deduplicates_clock_rollback() {
        let rules = [
            preset_time("late", 1430, 1 << 5),
            preset_time("early", 0, 1 << 6),
        ];
        let mut schedule = Schedule::default();
        for (date, minute, weekday, expected) in [
            (20261031, 1430, 5, Some("late")),
            (20261031, 1431, 5, None),
            (20261101, 0, 6, Some("early")),
            (20261031, 1439, 5, None),
            (20261101, 0, 6, None),
        ] {
            let result = schedule.automation_tick(date, minute, weekday, 0, &rules);
            match (expected, result) {
                (Some(expected), Some(AutomationDecision::Apply { rule_id, .. })) => {
                    assert_eq!(rule_id, expected)
                }
                (None, None) => {}
                (expected, actual) => panic!("expected {expected:?}, got {actual:?}"),
            }
        }
        let mut started_after_midnight = Schedule::default();
        assert!(matches!(
            started_after_midnight.automation_tick(20261101, 120, 6, 0, &rules[..1]),
            Some(AutomationDecision::Apply { rule_id, .. }) if rule_id == "late"
        ));
        assert!(started_after_midnight
            .automation_tick(20261031, 1439, 5, 1, &rules[..1])
            .is_none());
        assert!(started_after_midnight
            .automation_tick(20261101, 119, 6, 2, &rules[..1])
            .is_none());
    }

    #[test]
    fn a_deferred_winner_is_not_consumed_and_blocks_lower_priority_actions() {
        let lower = AutomationRule {
            timing: AutomationTiming::Window,
            action: AutomationAction::SimulatedLight,
            end_minute: 120,
            ..preset_time("lower", 30, 0)
        };
        let winner = AutomationRule {
            timing: AutomationTiming::Window,
            priority: 1,
            end_minute: 120,
            ..preset_time("winner", 30, 0)
        };
        let rules = [lower, winner];
        let mut schedule = Schedule::default();
        assert!(schedule
            .automation_tick_when(20261101, 60, 6, 1, &rules, |action| {
                matches!(action, AutomationAction::SimulatedLight)
            })
            .is_none());
        assert!(matches!(
            schedule.automation_tick_when(20261101, 61, 6, 2, &rules, |_| true),
            Some(AutomationDecision::Apply { rule_id, .. }) if rule_id == "winner"
        ));
        assert!(schedule
            .automation_tick(20261101, 62, 6, 3, &rules)
            .is_none());
    }

    #[test]
    fn manual_skip_applies_once_per_fixed_occurrence() {
        let rules = [preset_time("night", 1430, 0)];
        let mut schedule = Schedule::default();
        schedule.manual(1);
        assert!(matches!(
            schedule.automation_tick(20261101, 1435, 6, 1_000, &rules),
            Some(AutomationDecision::SkippedManualOverride { rule_id }) if rule_id == "night"
        ));
        assert!(schedule
            .automation_tick(20261102, 120, 0, 700_000, &rules)
            .is_none());
        assert!(matches!(
            schedule.automation_tick(20261102, 1430, 0, 80_000_000, &rules),
            Some(AutomationDecision::Apply { rule_id, .. }) if rule_id == "night"
        ));
    }

    #[test]
    fn shifted_solar_events_use_the_unshifted_weekday_and_remain_deduplicated() {
        for (event, offset, base, execution_date) in [
            (SolarEvent::Sunrise, -480, SHANGHAI_SUNRISE, 20261128),
            (SolarEvent::Sunset, 480, SHANGHAI_SUNSET, 20261130),
        ] {
            let rules = [sun_rule("sunday", event, (31.2304, 121.4737), offset)];
            let mut schedule = Schedule::default();
            let minute = base.div_euclid(60) * 60 + i64::from(offset) * 60;
            assert_eq!(SHANGHAI.local_at(minute).unwrap().date, execution_date);
            replay(&mut schedule, &rules, &SHANGHAI, minute - 1, None);
            replay(&mut schedule, &rules, &SHANGHAI, minute, Some("sunday"));
            replay(&mut schedule, &rules, &SHANGHAI, minute + 86_400, None);
            replay(&mut schedule, &rules, &SHANGHAI, minute, None);
        }
    }

    #[test]
    fn fixed_and_solar_same_minute_use_last_definition_after_window_priority() {
        let at = SHANGHAI_SUNRISE.div_euclid(60) * 60;
        let fixed = preset_time("clock", SHANGHAI.local_at(at).unwrap().minute, 0);
        let solar = sun_rule("sun", SolarEvent::Sunrise, (31.2304, 121.4737), 0);
        let window = AutomationRule {
            timing: AutomationTiming::Window,
            start_minute: 360,
            end_minute: 480,
            ..preset_time("window", 0, 0)
        };
        replay(
            &mut Schedule::default(),
            &[fixed.clone(), solar.clone()],
            &SHANGHAI,
            at,
            Some("sun"),
        );
        replay(
            &mut Schedule::default(),
            &[solar.clone(), fixed.clone()],
            &SHANGHAI,
            at,
            Some("clock"),
        );
        replay(
            &mut Schedule::default(),
            &[window, solar, fixed],
            &SHANGHAI,
            at,
            Some("window"),
        );
    }

    #[test]
    fn solar_event_in_repeated_hour_uses_the_second_real_minute_when_required() {
        let fall = TestZone {
            reference_date: 20261101,
            reference_midnight: 1_793_491_200,
            weekday: 6,
            transition_utc: 1_793_512_800,
            offsets: [-14_400, -18_000],
        };
        let rules = [sun_rule(
            "sun",
            SolarEvent::Sunrise,
            (40.7128, -74.006),
            -300,
        )];
        let minute = 1_793_532_445_i64.div_euclid(60) * 60 - 18_000;
        let mut schedule = Schedule::default();
        assert_eq!(fall.local_at(minute - 3_600), fall.local_at(minute));
        replay(&mut schedule, &rules, &fall, minute - 3_600, None);
        replay(&mut schedule, &rules, &fall, minute, Some("sun"));
        replay(&mut schedule, &rules, &fall, minute - 3_600, None);
        replay(&mut schedule, &rules, &fall, minute, None);
    }

    #[test]
    fn a_solar_offset_crossing_the_spring_gap_uses_elapsed_minutes() {
        let spring = TestZone {
            reference_date: 20260308,
            reference_midnight: 1_772_928_000,
            weekday: 6,
            transition_utc: 1_772_953_200,
            offsets: [-18_000, -14_400],
        };
        let rules = [sun_rule(
            "sun",
            SolarEvent::Sunrise,
            (40.7128, -74.006),
            -300,
        )];
        let minute = 1_772_968_838_i64.div_euclid(60) * 60 - 18_000;
        let mut schedule = Schedule::default();
        assert_eq!(spring.local_at(minute).unwrap().minute, 80);
        assert_eq!(spring.utc_at(20260308, 140), None);
        replay(&mut schedule, &rules, &spring, minute - 1, None);
        replay(&mut schedule, &rules, &spring, minute, Some("sun"));
    }

    #[test]
    #[cfg(windows)]
    fn windows_dynamic_zone_distinguishes_dst_gaps_and_folds() {
        use windows::Win32::System::Time::EnumDynamicTimeZoneInformation;

        let key: Vec<_> = "Eastern Standard Time".encode_utf16().collect();
        let zone = (0..)
            .map_while(|index| {
                let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
                let status = unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) };
                (status == 0).then_some(zone)
            })
            .find(|zone| {
                zone.TimeZoneKeyName.starts_with(&key)
                    && zone.TimeZoneKeyName.get(key.len()) == Some(&0)
            })
            .map(SystemSolarTimeZone)
            .expect("Windows Eastern Standard Time");
        assert_eq!(zone.utc_at(20260308, 140), None);
        let first = zone.utc_at(20261101, 87).unwrap();
        assert_eq!(first, 1_793_510_820);
        assert_eq!(zone.local_at(first), zone.local_at(first + 3600));
        assert_eq!(
            zone.local_at(first),
            Some(LocalMinute {
                date: 20261101,
                minute: 87,
                weekday: 6,
            })
        );
    }

    #[test]
    fn changing_one_rule_rearms_that_selection_only() {
        let at = SHANGHAI_SUNRISE.div_euclid(60) * 60;
        let mut schedule = Schedule::default();
        let unchanged = preset_time("earlier", 300, 0);
        let solar = sun_rule("sun", SolarEvent::Sunrise, (31.2304, 121.4737), 0);
        let rules = [unchanged.clone(), solar.clone()];
        replay(&mut schedule, &rules, &SHANGHAI, at - 60, Some("earlier"));
        replay(&mut schedule, &rules, &SHANGHAI, at, Some("sun"));
        let updated = [
            unchanged,
            AutomationRule {
                action: AutomationAction::ApplyPreset("changed".into()),
                ..solar
            },
        ];
        schedule.automation_rules_changed(&rules, &updated);
        replay(&mut schedule, &updated, &SHANGHAI, at - 60, None);
        let decision =
            schedule.automation_tick_with_solar_when(at, 700_000, &updated, &SHANGHAI, |_| true);
        assert!(matches!(
            decision,
            Some(AutomationDecision::Apply { rule_id, action: AutomationAction::ApplyPreset(id) })
                if rule_id == "sun" && id == "changed"
        ));
    }

    fn brightness_point(id: &str, minute: u16, levels: &[(&str, u32)]) -> AutomationRule {
        AutomationRule {
            action: AutomationAction::SetBrightness(
                levels
                    .iter()
                    .map(|(id, level)| (id.to_string(), *level))
                    .collect(),
            ),
            ..preset_time(id, minute, 0)
        }
    }

    fn expect_targets(
        decision: Option<AutomationDecision>,
        expected_rule: &str,
        levels: &[(&str, u32)],
    ) {
        let Some(AutomationDecision::Apply {
            rule_id,
            action: AutomationAction::SetBrightness(values),
        }) = decision
        else {
            panic!("expected {expected_rule}, got {decision:?}");
        };
        assert_eq!(rule_id, expected_rule);
        assert_eq!(
            values
                .iter()
                .map(|(id, level)| (id.as_str(), *level))
                .collect::<Vec<_>>(),
            levels
        );
    }

    #[test]
    fn timeline_crosses_midnight_and_only_interpolates_shared_devices() {
        let rules = [
            brightness_point("night", 22 * 60, &[("first", 20), ("night-only", 42)]),
            preset_time("morning", 6 * 60, 0),
        ];
        let presets = [BrightnessPreset {
            id: "MORNING".into(),
            name: "Morning".into(),
            enabled: true,
            values: [("FIRST".into(), 100), ("morning-only".into(), 90)].into(),
            uniform_level: None,
            system_theme: None,
        }];
        let mut schedule = Schedule::default();
        let midnight = SHANGHAI.utc_at(20261129, 0).unwrap();
        let mut at = |seconds| {
            schedule.automation_tick_with_interpolation_when(
                midnight + seconds,
                700_000,
                &rules,
                &presets,
                &SHANGHAI,
                |_| true,
            )
        };
        expect_targets(at(0), "night", &[("first", 40), ("night-only", 42)]);
        assert!(at(30).is_none());
        expect_targets(at(4 * 3600), "night", &[("first", 80), ("night-only", 42)]);
        expect_targets(
            at(6 * 3600),
            "morning",
            &[("FIRST", 100), ("morning-only", 90)],
        );
    }

    #[test]
    fn system_theme_and_brightness_run_together_with_interpolation() {
        let theme_rule = |id: &str, minute, theme| AutomationRule {
            action: AutomationAction::SetSystemTheme(theme),
            ..preset_time(id, minute, 0)
        };
        let rules = [
            brightness_point("morning", 6 * 60, &[("display", 60)]),
            theme_rule("morning-theme", 6 * 60, SystemTheme::Light),
            theme_rule("midday-theme", 12 * 60, SystemTheme::Dark),
            preset_time("night", 18 * 60, 0),
        ];
        let presets = [BrightnessPreset {
            id: "night".into(),
            name: "Night".into(),
            enabled: true,
            values: [("display".into(), 20)].into(),
            uniform_level: None,
            system_theme: Some(SystemTheme::Light),
        }];
        let runtime = runtime_rules(&rules, &presets);
        let mut display_schedule = Schedule::default();
        let mut theme_schedule = Schedule::default();
        let mut at = |minute| {
            let utc = SHANGHAI.utc_at(20261129, minute).unwrap();
            let display = display_schedule.automation_tick_with_interpolation_when(
                utc,
                700_000,
                &runtime.displays,
                &presets,
                &SHANGHAI,
                |_| true,
            );
            let theme =
                theme_schedule.automation_tick(20261129, minute, 6, 700_000, &runtime.system_theme);
            (display, theme)
        };
        for (minute, display_rule, level, theme_rule, theme) in [
            (6 * 60, "morning", 60, "morning-theme", SystemTheme::Light),
            (12 * 60, "morning", 40, "midday-theme", SystemTheme::Dark),
            (18 * 60, "night", 20, "night", SystemTheme::Light),
        ] {
            let (brightness, system_theme) = at(minute);
            expect_targets(brightness, display_rule, &[("display", level)]);
            assert_eq!(
                system_theme,
                Some(AutomationDecision::Apply {
                    rule_id: theme_rule.into(),
                    action: AutomationAction::SetSystemTheme(theme),
                }),
            );
            assert!(at(minute + 1).1.is_none());
        }
        assert!(at(17 * 60).1.is_none());
        assert!(at(18 * 60).1.is_none());
    }

    #[test]
    fn same_minute_uses_the_same_solar_winner_before_and_at_the_node() {
        let start = brightness_point("before", 360, &[("display", 20)]);
        let minute = SHANGHAI.local_at(SHANGHAI_SUNRISE).unwrap().minute;
        let duplicate = brightness_point("duplicate", minute, &[("display", 40)]);
        let solar = AutomationRule {
            weekday_mask: 0,
            priority: -1,
            action: AutomationAction::SetBrightness([("display".into(), 100)].into()),
            ..sun_rule("sun", SolarEvent::Sunrise, (31.2304, 121.4737), 0)
        };
        let rules = [start, duplicate.clone(), solar];
        let mut schedule = Schedule::default();
        let half = SHANGHAI.utc_at(20261129, (360 + minute) / 2).unwrap();
        assert_eq!(minute, 394);
        expect_targets(
            schedule.automation_tick_with_interpolation_when(
                half,
                700_000,
                &rules,
                &[],
                &SHANGHAI,
                |_| true,
            ),
            "before",
            &[("display", 60)],
        );
        let node = SHANGHAI_SUNRISE.div_euclid(60) * 60;
        expect_targets(
            schedule.automation_tick_with_interpolation_when(
                node,
                700_000,
                &rules,
                &[],
                &SHANGHAI,
                |_| true,
            ),
            "sun",
            &[("display", 100)],
        );

        let mut changed = rules;
        changed.swap(1, 2);
        expect_targets(
            schedule.automation_tick_with_interpolation_when(
                node,
                700_000,
                &changed,
                &[],
                &SHANGHAI,
                |_| true,
            ),
            "duplicate",
            &[("display", 40)],
        );
    }

    #[test]
    fn interpolation_uses_elapsed_time_across_spring_forward() {
        let spring = TestZone {
            reference_date: 20260308,
            reference_midnight: 1_772_928_000,
            weekday: 6,
            transition_utc: 1_772_953_200,
            offsets: [-18_000, -14_400],
        };
        let rules = [
            brightness_point("before", 60, &[("display", 0)]),
            brightness_point("after", 240, &[("display", 100)]),
        ];
        expect_targets(
            Schedule::default().automation_tick_with_interpolation_when(
                spring.utc_at(20260308, 180).unwrap(),
                700_000,
                &rules,
                &[],
                &spring,
                |_| true,
            ),
            "before",
            &[("display", 50)],
        );
    }

    #[test]
    fn failed_interpolation_retries_the_same_target_after_the_deadline() {
        let rules = [brightness_point("morning", 420, &[("display", 20)])];
        let mut schedule = Schedule::default();
        let now = SHANGHAI.utc_at(20261129, 620).unwrap();
        let at = |schedule: &mut Schedule, tick| {
            schedule.automation_tick_with_interpolation_when(
                now,
                tick,
                &rules,
                &[],
                &SHANGHAI,
                |_| true,
            )
        };
        expect_targets(at(&mut schedule, 700_000), "morning", &[("display", 20)]);
        assert!(at(&mut schedule, 700_010).is_none());
        schedule.retry_interpolated_target_at(705_000);
        assert!(at(&mut schedule, 700_020).is_none());
        assert!(at(&mut schedule, 704_999).is_none());
        expect_targets(at(&mut schedule, 705_000), "morning", &[("display", 20)]);
        assert!(at(&mut schedule, 705_001).is_none());
        schedule.invalidate_interpolated_target();
        expect_targets(at(&mut schedule, 705_002), "morning", &[("display", 20)]);
    }

    #[test]
    fn interpolation_resumes_after_manual_or_profile_pause_and_yields_to_windows() {
        let morning = brightness_point("morning", 420, &[("display", 20)]);
        let evening = brightness_point("evening", 1140, &[("display", 80)]);
        let window = AutomationRule {
            timing: AutomationTiming::Window,
            start_minute: 775,
            end_minute: 775,
            action: AutomationAction::SimulatedDark,
            ..preset_time("window", 0, 0)
        };
        let rules = [morning, evening, window];
        let mut schedule = Schedule::default();
        let at = |schedule: &mut Schedule, minute, tick, allowed| {
            schedule.automation_tick_with_interpolation_when(
                SHANGHAI.utc_at(20261129, minute).unwrap(),
                tick,
                &rules,
                &[],
                &SHANGHAI,
                |_| allowed,
            )
        };
        assert!(at(&mut schedule, 774, 700_000, false).is_none());
        expect_targets(
            at(&mut schedule, 774, 700_001, true),
            "morning",
            &[("display", 50)],
        );
        schedule.manual(700_002);
        assert!(at(&mut schedule, 774, 700_003, true).is_none());
        expect_targets(
            at(&mut schedule, 774, 1_300_002, true),
            "morning",
            &[("display", 50)],
        );
        assert!(matches!(
            at(&mut schedule, 775, 1_300_003, true),
            Some(AutomationDecision::Apply {
                action: AutomationAction::SimulatedDark,
                ..
            })
        ));
        expect_targets(
            at(&mut schedule, 776, 1_300_004, true),
            "morning",
            &[("display", 50)],
        );
        expect_targets(
            schedule.automation_tick(20261129, 776, 6, 1_300_005, &rules),
            "morning",
            &[("display", 20)],
        );
    }
}
