//! Dates, times and zones as iCalendar writes them.

use crate::observance::Stated;
use calz::jiff::civil::{Date, DateTime};
use calz::jiff::tz::TimeZone;
use calz::jiff::{Timestamp, ToSpan};
use calz::{Reason, ZONE_CHECK, expand};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

/// Bytes of a `TZID`; real names stay well below, and a time with a longer one is not read. Every time of
/// an event and every unknown zone given out carries the name.
const ZONE_NAME: usize = 255;

/// Years from a series' start over which its zone definition is compared.
const MAX_SPAN: i16 = 100;

/// Comparisons of a definition with its zone per file; ordinary files need a few per zone.
const MAX_COMPARED: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Date,
    Floating,
    Utc,
    /// The `TZID` as the file names it; shared by the times of one property.
    Named(Arc<str>),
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
    pub fn parse(value: &str, zone: Option<&Arc<str>>, line: u64) -> Option<Time> {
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
        let named = || match zone {
            None => Some(Kind::Floating),
            Some(z) => (z.len() <= ZONE_NAME).then(|| Kind::Named(z.clone())),
        };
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
                let kind = if clock.len() == 7 {
                    Kind::Utc
                } else {
                    named()?
                };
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
    /// The same for `TZID`s that resolve to an IANA zone, where understood.
    defined: HashMap<String, String>,
    /// Whether such a definition differs from its zone, by name and inclusive year span.
    judged: RefCell<HashMap<(String, i16, i16), bool>>,
    /// Set when a definition was not compared because the file asked for too many comparisons.
    pub uncompared: Cell<bool>,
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

    /// Keeps what a `VTIMEZONE` states: of a Windows name for `calz` to check in the span asked, of a zone
    /// name to report where it differs.
    pub fn observed(&mut self, tzid: String, stated: Stated, whole: bool) {
        if !self.windows_name(&tzid) && self.iana(&tzid).is_some() {
            // programs write history here that is not understood, which is no contradiction
            if whole
                && self.defined.len() < 1000
                && let Some(Value::Array(items)) = stated.value()
            {
                self.defined.insert(tzid, Value::Array(items).to_string());
            }
            return;
        }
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

    /// Whether the file's definition of a zone name gives other offsets than that zone in `year`.
    pub fn contradicts(&self, tzid: &str, year: i16) -> bool {
        self.contradicts_span(tzid, year, year)
    }

    /// Whether the file's definition of a zone name gives other offsets than that zone in `from_year..=to_year`.
    pub fn contradicts_span(&self, tzid: &str, from_year: i16, to_year: i16) -> bool {
        if from_year > to_year {
            return false;
        }
        let Some(observances) = self.defined.get(tzid) else {
            return false;
        };
        let Some(zone) = self.iana(tzid) else {
            return false;
        };
        let key = (tzid.to_owned(), from_year, to_year);
        if let Some(&cached) = self.judged.borrow().get(&key) {
            return cached;
        }
        if self.judged.borrow().len() >= MAX_COMPARED {
            self.uncompared.set(true);
            return false;
        }
        let from = format!("{from_year:04}-01-01T00:00:00Z").parse::<Timestamp>();
        let to = if to_year < 9999 {
            format!("{:04}-01-01T00:00:00Z", to_year + 1).parse::<Timestamp>()
        } else {
            format!("{to_year:04}-12-31T23:59:59Z").parse::<Timestamp>()
        };
        let (Ok(from), Ok(to)) = (from, to) else {
            return false;
        };
        // `calz` compares zone and definition only when it places an event: one is made up
        let probe = json!({"start": format!("{from_year:04}-07-01T00:00:00"), "timeZone": zone,
            ZONE_CHECK: [{"name": tzid, "zone": zone, "observances": observances}]});
        let unplaced = probe
            .as_object()
            .and_then(|p| expand(p, (from, to), &TimeZone::UTC).unplaced);
        let differs = matches!(unplaced, Some(Reason::Zone(_)));
        self.judged.borrow_mut().insert(key, differs);
        differs
    }

    /// Whether the file's definition of a zone name differs from that zone in the years a series may reach:
    /// from its start to `until`, or for `MAX_SPAN` years. Where a counted series ends is not worked out:
    /// a definition that differs only after its last occurrence is said too.
    pub fn contradicts_series(&self, tzid: &str, from_year: i16, until: Option<i16>) -> bool {
        let last = from_year.saturating_add(MAX_SPAN);
        let to_year = until.map_or(last, |u| u.clamp(from_year, last));
        self.contradicts_span(tzid, from_year, to_year.min(9999))
    }

    /// Whether the name is a Windows zone name (whose `VTIMEZONE` is checked on placement).
    pub fn windows_name(&self, tzid: &str) -> bool {
        calz::zone(tzid).is_none() && calz::windows_zone(tzid).is_some()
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

    /// The other local time `time` can name in a series that starts as `of`: one in the hour the zone
    /// skips. A series keys that occurrence by the wall time it states, while the same instant given in
    /// another zone reads as one gap later.
    pub fn skipped(&self, time: &Time, of: &Kind) -> Option<DateTime> {
        if time.kind == *of {
            return None;
        }
        let shifted = self.local(time, of)?;
        let zone = self.of(of)?;
        let at = shifted.to_zoned_datetime(zone.clone()).ok()?;
        let before = at.timestamp().checked_sub(48.hours()).ok()?;
        let gap = at.offset().seconds() - zone.to_offset(before).seconds();
        if gap <= 0 {
            return None;
        }
        let wall = shifted.checked_sub(gap.seconds()).ok()?;
        (wall.to_zoned_datetime(zone).ok()?.timestamp() == at.timestamp()).then_some(wall)
    }
}
