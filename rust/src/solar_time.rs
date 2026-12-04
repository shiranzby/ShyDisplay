//! Solar event times for the Twinkle Tray 1.17.2 scheduling model.
//!
//! The solar transit and hour angle calculations are adapted from SunCalc 1.9.0.

/*
Copyright (c) 2014, Vladimir Agafonkin
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are
permitted provided that the following conditions are met:

   1. Redistributions of source code must retain the above copyright notice, this list of
      conditions and the following disclaimer.

   2. Redistributions in binary form must reproduce the above copyright notice, this list
      of conditions and the following disclaimer in the documentation and/or other materials
      provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY
EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR
TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
*/

use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

const JULIAN_UNIX_EPOCH: f64 = 2_440_587.5;
const JULIAN_J2000: f64 = 2_451_545.0;
const TRANSIT_OFFSET: f64 = 0.0009;
const SECONDS_PER_DAY: f64 = 86_400.0;
const MILLIS_PER_DAY: f64 = 86_400_000.0;
const MAX_DATE_SECONDS: i64 = 8_640_000_000_000;
const RADIANS_PER_DEGREE: f64 = PI / 180.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SolarEvent {
    Dawn,
    Sunrise,
    SolarNoon,
    GoldenHour,
    SunsetStart,
    Sunset,
    Dusk,
    Night,
}

/// Returns the event as Unix seconds, with `offset_minutes` applied on the UTC timeline.
/// `reference_utc_seconds` should represent local noon on the date being scheduled.
/// Latitude and longitude are in degrees, with north and east positive.
/// Returns `None` for invalid inputs or when the sun does not cross the event's altitude.
pub fn event_utc(
    reference_utc_seconds: i64,
    latitude: f64,
    longitude: f64,
    event: SolarEvent,
    offset_minutes: i32,
) -> Option<i64> {
    if !(-MAX_DATE_SECONDS..=MAX_DATE_SECONDS).contains(&reference_utc_seconds)
        || !(-90.0..=90.0).contains(&latitude)
        || !(-180.0..=180.0).contains(&longitude)
    {
        return None;
    }

    let west_longitude = -longitude * RADIANS_PER_DEGREE;
    let latitude = latitude * RADIANS_PER_DEGREE;
    let days = reference_utc_seconds as f64 / SECONDS_PER_DAY + JULIAN_UNIX_EPOCH - JULIAN_J2000;
    // SunCalc rounds halfway dates toward positive infinity when selecting a transit.
    let cycle = (days - TRANSIT_OFFSET - west_longitude / TAU + 0.5).floor();
    let approximate_transit =
        |hour_angle| TRANSIT_OFFSET + (hour_angle + west_longitude) / TAU + cycle;
    let approximate_noon = approximate_transit(0.0);
    let anomaly = (357.5291 + 0.98560028 * approximate_noon) * RADIANS_PER_DEGREE;
    let equation_of_center =
        (1.9148 * anomaly.sin() + 0.02 * (2.0 * anomaly).sin() + 0.0003 * (3.0 * anomaly).sin())
            * RADIANS_PER_DEGREE;
    let ecliptic_longitude = anomaly + equation_of_center + 102.9372 * RADIANS_PER_DEGREE + PI;
    let anomaly_correction = 0.0053 * anomaly.sin();
    let longitude_correction = 0.0069 * (2.0 * ecliptic_longitude).sin();
    let transit =
        |approximation| JULIAN_J2000 + approximation + anomaly_correction - longitude_correction;
    let noon = transit(approximate_noon);

    let crossing = match event {
        SolarEvent::Dawn => Some((-6.0, true)),
        SolarEvent::Sunrise => Some((-0.833, true)),
        SolarEvent::SolarNoon => None,
        SolarEvent::GoldenHour => Some((6.0, false)),
        SolarEvent::SunsetStart => Some((-0.3, false)),
        SolarEvent::Sunset => Some((-0.833, false)),
        SolarEvent::Dusk => Some((-6.0, false)),
        SolarEvent::Night => Some((-18.0, false)),
    };
    let julian_event = if let Some((altitude_degrees, rising)) = crossing {
        let declination = ((23.4397 * RADIANS_PER_DEGREE).sin() * ecliptic_longitude.sin()).asin();
        let altitude = altitude_degrees * RADIANS_PER_DEGREE;
        let cos_hour_angle = (altitude.sin() - latitude.sin() * declination.sin())
            / (latitude.cos() * declination.cos());
        if !(-1.0..=1.0).contains(&cos_hour_angle) {
            return None;
        }
        let setting = transit(approximate_transit(cos_hour_angle.acos()));
        if rising {
            noon - (setting - noon)
        } else {
            setting
        }
    } else {
        noon
    };

    let millis = (julian_event - JULIAN_UNIX_EPOCH) * MILLIS_PER_DAY;
    if millis.abs() > MAX_DATE_SECONDS as f64 * 1_000.0 {
        return None;
    }
    // JavaScript Date truncates milliseconds. Use Euclidean division to keep the
    // event's whole second on the correct side of a minute before the Unix epoch.
    let seconds = (millis as i64).div_euclid(1_000) + i64::from(offset_minutes) * 60;
    (-MAX_DATE_SECONDS..=MAX_DATE_SECONDS)
        .contains(&seconds)
        .then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use SolarEvent::*;

    // UTC fixtures recorded from the lockfile's SunCalc 1.9.0 package.
    const SHANGHAI_NOON: i64 = 1_795_924_800; // 2026-11-29 at 12:00 UTC+08:00

    #[test]
    fn matches_all_eight_twinkle_tray_events() {
        let expected = [
            (Dawn, 1_795_903_686),
            (Sunrise, 1_795_905_262),
            (SolarNoon, 1_795_923_822),
            (GoldenHour, 1_795_940_228),
            (SunsetStart, 1_795_942_218),
            (Sunset, 1_795_942_383),
            (Dusk, 1_795_943_959),
            (Night, 1_795_947_501),
        ];
        for (event, seconds) in expected {
            assert_eq!(
                event_utc(SHANGHAI_NOON, 31.2304, 121.4737, event, 0),
                Some(seconds),
                "{event:?}"
            );
        }
    }

    #[test]
    fn uses_the_reference_day_across_time_zones_and_the_unix_epoch() {
        let cases = [
            // New York local noon on the spring and autumn DST change dates.
            (1_772_985_600, 40.7128, -74.006, 1_772_968_838),
            (1_793_552_400, 40.7128, -74.006, 1_793_532_445),
            // Kathmandu (UTC+05:45) and Kiritimati (UTC+14:00).
            (1_795_932_900, 27.7172, 85.324, 1_795_913_506),
            (1_795_903_200, 1.8721, -157.4278, 1_795_882_715),
            // Equator and prime meridian, then London in December 1969.
            (1_774_008_000, 0.0, 0.0, 1_773_986_730),
            (-129_600, 51.5074, -0.1278, -143_549),
        ];
        for (reference, latitude, longitude, expected) in cases {
            assert_eq!(
                event_utc(reference, latitude, longitude, Sunrise, 0),
                Some(expected),
                "{reference} at ({latitude}, {longitude})"
            );
        }
    }

    #[test]
    fn preserves_available_events_during_polar_day_and_night() {
        let cases = [
            (1_782_036_000, Sunrise, None),
            (1_782_036_000, Dusk, None),
            (1_782_036_000, GoldenHour, Some(1_782_074_175)),
            (1_797_850_800, Sunrise, None),
            (1_797_850_800, Sunset, None),
            (1_797_850_800, Dawn, Some(1_797_841_946)),
            (1_797_850_800, SolarNoon, Some(1_797_849_804)),
        ];
        for (reference, event, expected) in cases {
            assert_eq!(
                event_utc(reference, 69.6492, 18.9553, event, 0),
                expected,
                "{event:?} on {reference} in Tromso"
            );
        }
    }

    #[test]
    fn signed_offsets_carry_across_midnight_in_either_direction() {
        let local_day = |utc: i64| (utc + 8 * 3_600).div_euclid(86_400);
        let day = local_day(SHANGHAI_NOON);
        let sunrise = event_utc(SHANGHAI_NOON, 31.2304, 121.4737, Sunrise, -480).unwrap();
        let sunset = event_utc(SHANGHAI_NOON, 31.2304, 121.4737, Sunset, 480).unwrap();
        assert_eq!(sunrise, 1_795_905_262 - 8 * 3_600);
        assert_eq!(sunset, 1_795_942_383 + 8 * 3_600);
        assert_eq!(local_day(sunrise), day - 1);
        assert_eq!(local_day(sunset), day + 1);
    }

    #[test]
    fn rejects_invalid_coordinates_and_dates() {
        for (latitude, longitude) in [(90.01, 0.0), (0.0, -180.01), (f64::NAN, f64::INFINITY)] {
            assert_eq!(
                event_utc(SHANGHAI_NOON, latitude, longitude, SolarNoon, 0),
                None
            );
        }
        assert_eq!(event_utc(i64::MIN, 0.0, 0.0, SolarNoon, 0), None);
        assert_eq!(event_utc(i64::MAX, 0.0, 0.0, SolarNoon, 0), None);
    }
}
