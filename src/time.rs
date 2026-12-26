//! Dates, times and zones as iCalendar writes them.

use crate::observance::Stated;
use calz::jiff::civil::{Date, DateTime};
use calz::jiff::tz::TimeZone;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Date,
    Floating,
    Utc,
    /// The `TZID` as the file names it.
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Time {
    pub at: DateTime,
    pub kind: Kind,
    pub line: u64,
}

fn digits(text: &[u8]) -> Option<i16> {
    text.iter().try_fold(0i16, |n, b| {
        b.is_ascii_digit().then(|| n * 10 + i16::from(b - b'0'))
    })
}

impl Time {
    /// `YYYYMMDD` or `YYYYMMDDTHHMMSS`, with `Z` for UTC.
    pub fn parse(value: &str, zone: Option<&str>, line: u64) -> Option<Time> {
        let b = value.as_bytes();
        if b.len() < 8 {
            return None;
        }
        let date = Date::new(
            digits(&b[..4])?,
            digits(&b[4..6])? as i8,
            digits(&b[6..8])? as i8,
        )
        .ok()?;
        let named = || zone.map_or(Kind::Floating, |z| Kind::Named(z.to_owned()));
        let (at, kind) = match &b[8..] {
            [] => (date.at(0, 0, 0, 0), Kind::Date),
            [b'T', clock @ ..] if clock.len() == 6 || (clock.len() == 7 && clock[6] == b'Z') => {
                let hour = digits(&clock[..2])? as i8;
                let minute = digits(&clock[2..4])? as i8;
                let second = digits(&clock[4..6])?.min(59) as i8;
                let time = calz::jiff::civil::Time::new(hour, minute, second, 0).ok()?;
                // the standard forbids a zone name on a time in UTC
                if clock.len() == 7 && zone.is_some() {
                    return None;
                }
                let kind = if clock.len() == 7 { Kind::Utc } else { named() };
                (date.to_datetime(time), kind)
            }
            _ => return None,
        };
        Some(Time { at, kind, line })
    }

    /// As a JSCalendar `LocalDateTime`.
    pub fn text(at: DateTime) -> String {
        at.strftime("%Y-%m-%dT%H:%M:%S").to_string()
    }
}

/// What the file's zone names stand for. A name is mapped only when that is certain.
#[derive(Default)]
pub(crate) struct Zones {
    /// `TZID` to the `X-LIC-LOCATION` its `VTIMEZONE` states.
    pub stated: HashMap<String, String>,
    /// Windows zone names to what their `VTIMEZONE` states of the offsets; null where that is not
    /// understood.
    observances: HashMap<String, String>,
}

impl Zones {
    /// The IANA name of a `TZID`: the name itself, the location its `VTIMEZONE` states, or the end of a
    /// globally unique `/.../Area/Location` name.
    pub fn iana(&self, tzid: &str) -> Option<String> {
        let known = |name: &str| calz::zone(name).map(|_| name.to_owned());
        if let Some(name) = known(tzid) {
            return Some(name);
        }
        if let Some(name) = self.stated.get(tzid).and_then(|s| known(s)) {
            return Some(name);
        }
        if !tzid.starts_with('/') {
            return calz::windows_zone(tzid).and_then(known);
        }
        let parts: Vec<&str> = tzid.split('/').collect();
        (2..=3)
            .rev()
            .filter(|n| parts.len() > *n)
            .find_map(|n| known(&parts[parts.len() - n..].join("/")))
    }

    /// Keeps what a `VTIMEZONE` of a Windows name states, for `calz` to check in the span asked.
    pub fn observed(&mut self, tzid: String, stated: Stated, whole: bool) {
        if calz::windows_zone(&tzid).is_none() || self.observances.len() >= 1000 {
            return;
        }
        let Some(mut value) = stated.value() else {
            return;
        };
        if !whole {
            value = Value::Null;
        }
        // as text: every event of the zone gets a copy
        let mut value = value.to_string();
        match self.observances.get(&tzid) {
            Some(before) if *before != value => value = Value::Null.to_string(),
            _ => {}
        }
        self.observances.insert(tzid, value);
    }

    /// Whether the name is mapped by the table of Windows names.
    pub fn windows_name(&self, tzid: &str) -> bool {
        calz::zone(tzid).is_none()
            && !self
                .stated
                .get(tzid)
                .is_some_and(|s| calz::zone(s).is_some())
            && calz::windows_zone(tzid).is_some()
    }

    /// The entry of `calz::ZONE_CHECK` for a time's zone, when there is something to check.
    pub fn check(&self, tzid: &str) -> Option<Value> {
        let observances = self
            .observances
            .get(tzid)
            .filter(|_| self.windows_name(tzid))?;
        Some(json!({"name": tzid, "zone": self.iana(tzid)?, "observances": observances}))
    }

    /// The zone of a time, when it can be told.
    pub fn of(&self, kind: &Kind) -> Option<TimeZone> {
        match kind {
            Kind::Utc => Some(TimeZone::UTC),
            Kind::Named(tzid) => calz::zone(&self.iana(tzid)?),
            Kind::Date | Kind::Floating => None,
        }
    }

    /// `time` as a local time of a series that starts as `of`; none when that cannot be said.
    pub fn local(&self, time: &Time, of: &Kind) -> Option<DateTime> {
        if time.kind == *of {
            return Some(time.at);
        }
        if *of == Kind::Date || time.kind == Kind::Date {
            return None;
        }
        let from = time.at.to_zoned_datetime(self.of(&time.kind)?).ok()?;
        Some(from.with_time_zone(self.of(of)?).datetime())
    }
}
