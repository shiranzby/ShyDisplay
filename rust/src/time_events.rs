const MINUTES_PER_DAY: u16 = 24 * 60;
const WEEKDAY_MASK: u8 = 0x7f;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    Fixed(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeEvent<T> {
    pub source: TimeSource,
    pub enabled: bool,
    /// Monday is bit 0 and Sunday is bit 6. Zero means every day.
    pub weekday_mask: u8,
    pub value: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventDay {
    Today,
    Previous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence<T> {
    /// Use this day with the event identity when deduplicating across midnight.
    pub day: EventDay,
    pub minute: u16,
    pub value: T,
}

/// Select the latest enabled local occurrence from today or the previous day.
/// At the same minute, the last matching event in input order wins.
/// Invalid clock values return no occurrence and invalid events are ignored.
pub fn select_current<T>(
    events: impl IntoIterator<Item = TimeEvent<T>>,
    minute: u16,
    weekday: u8,
) -> Option<Occurrence<T>> {
    if minute >= MINUTES_PER_DAY || weekday > 6 {
        return None;
    }
    let today = 1 << weekday;
    let previous = 1 << ((weekday + 6) % 7);
    events
        .into_iter()
        .filter_map(|event| {
            let TimeSource::Fixed(at) = event.source;
            if !event.enabled || at >= MINUTES_PER_DAY || event.weekday_mask & !WEEKDAY_MASK != 0 {
                return None;
            }
            let includes = |day| event.weekday_mask == 0 || event.weekday_mask & day != 0;
            let day = if at <= minute && includes(today) {
                EventDay::Today
            } else if includes(previous) {
                EventDay::Previous
            } else {
                return None;
            };
            Some(Occurrence {
                day,
                minute: at,
                value: event.value,
            })
        })
        .max_by_key(|event| (event.day == EventDay::Today, event.minute))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(minute: u16, weekday_mask: u8, value: &str) -> TimeEvent<&str> {
        TimeEvent {
            source: TimeSource::Fixed(minute),
            enabled: true,
            weekday_mask,
            value,
        }
    }

    #[test]
    fn chooses_latest_due_event_and_last_definition_at_the_same_minute() {
        let events = [
            event(600, 0, "first"),
            event(700, 0, "future"),
            event(600, 0, "last"),
            event(400, 0, "earlier"),
        ];
        assert_eq!(
            select_current(events, 600, 0),
            Some(Occurrence {
                day: EventDay::Today,
                minute: 600,
                value: "last",
            })
        );
    }

    #[test]
    fn previous_occurrence_keeps_its_day_across_the_week_boundary() {
        let events = [
            event(1439, 1 << 6, "sunday"),
            event(60, 1 << 6, "earlier-sunday"),
            event(30, 1, "monday"),
        ];
        let sunday = select_current(events, 1439, 6).unwrap();
        let monday_before_first_event = select_current(events, 0, 0).unwrap();
        assert_eq!(sunday.day, EventDay::Today);
        assert_eq!(monday_before_first_event.day, EventDay::Previous);
        assert_eq!((sunday.minute, sunday.value), (1439, "sunday"));
        assert_eq!(
            (
                monday_before_first_event.minute,
                monday_before_first_event.value
            ),
            (sunday.minute, sunday.value)
        );
        assert_eq!(
            select_current(events, 30, 0),
            Some(Occurrence {
                day: EventDay::Today,
                minute: 30,
                value: "monday",
            })
        );
        assert_eq!(select_current(events, 600, 2), None);
    }

    #[test]
    fn midnight_is_inclusive_and_invalid_or_disabled_inputs_are_ignored() {
        let midnight = event(0, 0, "midnight");
        let events = [
            midnight,
            event(1440, 0, "invalid-minute"),
            event(0, 0x81, "invalid-weekdays"),
            TimeEvent {
                enabled: false,
                ..event(0, 0, "disabled")
            },
        ];
        assert_eq!(
            select_current(events, 0, 0),
            Some(Occurrence {
                day: EventDay::Today,
                minute: 0,
                value: "midnight"
            })
        );
        assert_eq!(select_current(events, 1440, 0), None);
        assert_eq!(select_current(events, 0, 7), None);
        assert_eq!(select_current([midnight; 0], 0, 0), None);
    }
}
