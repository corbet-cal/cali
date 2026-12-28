//! Dates, times and zones as iCalendar writes them.

use crate::observance::Stated;
use calz::jiff::civil::{Date, DateTime};
use calz::jiff::tz::TimeZone;
use calz::jiff::{Span, Timestamp, ToSpan};
use calz::{Reason, ZONE_CHECK, expand};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Bytes of a `TZID`; real names stay well below, and a time with a longer one is not read. Every time of
/// an event and every unknown zone given out carries the name.
const ZONE_NAME: usize = 255;

/// Years from a series' start over which its zone definition is compared directly.
const MAX_SPAN: i16 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    Same,
    Differs,
    Unchecked,
}

#[derive(Clone, Copy, Debug)]
enum SeriesEnd {
    At(i16),
    Beyond(Option<i16>),
    Unknown,
}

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
    /// The same for `TZID`s that resolve to an IANA zone, kept with their onset years where understood.
    defined: HashMap<String, (String, Vec<i16>)>,
    /// Whether such a definition differs from its zone, by name and inclusive year span.
    judged: RefCell<HashMap<(String, i16, i16), bool>>,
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
                let mut onsets: Vec<i16> = items
                    .iter()
                    .filter_map(|o| o.get("start")?.as_str()?.get(..4)?.parse().ok())
                    .collect();
                onsets.sort_unstable();
                onsets.dedup();
                self.defined
                    .insert(tzid, (Value::Array(items).to_string(), onsets));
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
        let Some((observances, _)) = self.defined.get(tzid) else {
            return false;
        };
        let Some(zone) = self.iana(tzid) else {
            return false;
        };
        let key = (tzid.to_owned(), from_year, to_year);
        if let Some(&cached) = self.judged.borrow().get(&key) {
            return cached;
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
        let mut judged = self.judged.borrow_mut();
        if judged.len() < 10_000 {
            judged.insert(key, differs);
        }
        differs
    }

    /// Compares a series' zone definition across the years the series can reach.
    pub fn check_series(
        &self,
        tzid: &str,
        start: DateTime,
        series: &Map<String, Value>,
        rule_meta: &[(Option<DateTime>, bool)],
        override_years: &[i16],
        lost_rules: bool,
    ) -> Check {
        let Some((_, onsets)) = self.defined.get(tzid) else {
            return Check::Same;
        };
        let Some(zone) = self.iana(tzid) else {
            return Check::Same;
        };
        let start_year = start.year();
        for &year in override_years {
            if year != start_year && self.contradicts_span(tzid, year, year) {
                return Check::Differs;
            }
        }
        let rules: Vec<&Map<String, Value>> =
            if let Some(rule) = series.get("recurrenceRule").and_then(Value::as_object) {
                vec![rule]
            } else if let Some(list) = series.get("recurrenceRules").and_then(Value::as_array) {
                list.iter().filter_map(Value::as_object).collect()
            } else {
                Vec::new()
            };
        if rules.is_empty() && !lost_rules {
            return Check::Same;
        }
        let max_year = start_year.saturating_add(MAX_SPAN).min(9999);
        let max_days = i64::from(MAX_SPAN + 1) * 366;
        let end_of = |rule: &Map<String, Value>,
                      until: Option<DateTime>,
                      whole: bool|
         -> SeriesEnd {
            if !whole {
                return SeriesEnd::Unknown;
            }
            if let Some(u) = until {
                let uy = u.year().max(start_year);
                return if uy <= max_year {
                    SeriesEnd::At(uy)
                } else {
                    SeriesEnd::Beyond(Some(uy))
                };
            }
            let Some(count_val) = rule.get("count") else {
                return SeriesEnd::Beyond(None);
            };
            let Some(count) = count_val.as_i64() else {
                return SeriesEnd::Unknown;
            };
            if count <= 1 {
                return SeriesEnd::At(start_year);
            }
            let interval = match rule.get("interval") {
                None => 1i64,
                Some(v) => match v.as_i64() {
                    Some(n) if n > 0 => n,
                    _ => return SeriesEnd::Unknown,
                },
            };
            let Some(freq) = rule.get("frequency").and_then(Value::as_str) else {
                return SeriesEnd::Unknown;
            };
            let simple = rule.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "frequency" | "interval" | "count" | "firstDayOfWeek"
                )
            });
            if simple {
                let Some(steps) = (count - 1).checked_mul(interval) else {
                    return SeriesEnd::Beyond(None);
                };
                let by_days = |total_days: i64| -> SeriesEnd {
                    if total_days > max_days {
                        return SeriesEnd::Beyond(None);
                    }
                    let Ok(day) = start.date().checked_add(Span::new().days(total_days)) else {
                        return SeriesEnd::Beyond(None);
                    };
                    let y = day.year();
                    if y <= max_year {
                        SeriesEnd::At(y.max(start_year))
                    } else {
                        SeriesEnd::Beyond(Some(y))
                    }
                };
                match freq {
                    "secondly" | "minutely" | "hourly" => {
                        let per_step = match freq {
                            "secondly" => 1i64,
                            "minutely" => 60,
                            _ => 3600,
                        };
                        let Some(total_secs) = steps.checked_mul(per_step) else {
                            return SeriesEnd::Beyond(None);
                        };
                        let sod = i64::from(start.hour()) * 3600
                            + i64::from(start.minute()) * 60
                            + i64::from(start.second());
                        let Some(total_days) = sod.checked_add(total_secs).map(|s| s / 86_400)
                        else {
                            return SeriesEnd::Beyond(None);
                        };
                        by_days(total_days)
                    }
                    "daily" | "weekly" => {
                        let mult = if freq == "daily" { 1i64 } else { 7 };
                        let Some(total_days) = steps.checked_mul(mult) else {
                            return SeriesEnd::Beyond(None);
                        };
                        by_days(total_days)
                    }
                    "monthly" => {
                        if start.day() <= 28 {
                            let total =
                                i64::from(start_year) * 12 + i64::from(start.month() - 1) + steps;
                            let y = total.div_euclid(12);
                            if y <= i64::from(max_year) {
                                SeriesEnd::At((y as i16).max(start_year))
                            } else {
                                SeriesEnd::Beyond(i16::try_from(y).ok())
                            }
                        } else {
                            let (mut y, mut m) = (i64::from(start_year), i64::from(start.month()));
                            let mut remaining = count - 1;
                            loop {
                                let Some(total) = y
                                    .checked_mul(12)
                                    .and_then(|t| t.checked_add(m - 1))
                                    .and_then(|t| t.checked_add(interval))
                                else {
                                    break SeriesEnd::Beyond(None);
                                };
                                y = total.div_euclid(12);
                                m = total.rem_euclid(12) + 1;
                                if y > i64::from(max_year) {
                                    break SeriesEnd::Beyond(None);
                                }
                                if let Ok(yi) = i16::try_from(y)
                                    && Date::new(yi, m as i8, start.day()).is_ok()
                                {
                                    remaining -= 1;
                                    if remaining == 0 {
                                        break SeriesEnd::At(yi);
                                    }
                                }
                            }
                        }
                    }
                    "yearly" => {
                        if start.month() != 2 || start.day() != 29 {
                            let Some(y) = i64::from(start_year).checked_add(steps) else {
                                return SeriesEnd::Beyond(None);
                            };
                            if y <= i64::from(max_year) {
                                SeriesEnd::At(y as i16)
                            } else {
                                SeriesEnd::Beyond(i16::try_from(y).ok())
                            }
                        } else {
                            let mut y = i64::from(start_year);
                            let mut remaining = count - 1;
                            loop {
                                let Some(next) = y.checked_add(interval) else {
                                    break SeriesEnd::Beyond(None);
                                };
                                y = next;
                                if y > i64::from(max_year) {
                                    break SeriesEnd::Beyond(None);
                                }
                                if let Ok(yi) = i16::try_from(y)
                                    && Date::new(yi, 2, 29).is_ok()
                                {
                                    remaining -= 1;
                                    if remaining == 0 {
                                        break SeriesEnd::At(yi);
                                    }
                                }
                            }
                        }
                    }
                    _ => SeriesEnd::Unknown,
                }
            } else {
                let from = format!("{start_year:04}-01-01T00:00:00Z").parse::<Timestamp>();
                let to = if max_year < 9999 {
                    format!("{:04}-01-01T00:00:00Z", max_year + 1).parse::<Timestamp>()
                } else {
                    format!("{max_year:04}-12-31T23:59:59Z").parse::<Timestamp>()
                };
                let (Ok(from), Ok(to), Some(tz)) = (from, to, calz::zone(&zone)) else {
                    return SeriesEnd::Unknown;
                };
                let probe = json!({
                    "start": Time::text(start),
                    "timeZone": zone,
                    "recurrenceRule": rule,
                });
                let Some(got) = probe
                    .as_object()
                    .map(|p| expand(p, (from, to), &TimeZone::UTC))
                else {
                    return SeriesEnd::Unknown;
                };
                if got.unplaced.is_some() {
                    return SeriesEnd::Unknown;
                }
                if got.occurrences.len() as i64 >= count {
                    let last = got
                        .occurrences
                        .last()
                        .map(|o| tz.to_datetime(o.start).year());
                    match last {
                        Some(y) => SeriesEnd::At(y.max(start_year).min(max_year)),
                        None => SeriesEnd::Unknown,
                    }
                } else {
                    SeriesEnd::Beyond(None)
                }
            }
        };

        let mut max_at = start_year;
        let mut any_beyond = false;
        let mut beyond_cap: Option<i16> = Some(start_year);
        let mut any_unknown = lost_rules;
        for (rule, &(until, whole)) in rules.iter().zip(rule_meta) {
            match end_of(rule, until, whole) {
                SeriesEnd::At(y) => max_at = max_at.max(y),
                SeriesEnd::Beyond(cap) => {
                    any_beyond = true;
                    beyond_cap = match (beyond_cap, cap) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        _ => None,
                    };
                }
                SeriesEnd::Unknown => any_unknown = true,
            }
        }
        if any_beyond {
            if self.contradicts_span(tzid, start_year, max_year) {
                return Check::Differs;
            }
            for &onset in onsets {
                if onset > max_year && beyond_cap.is_none_or(|b| onset <= b) {
                    let end = onset
                        .saturating_add(1)
                        .min(beyond_cap.unwrap_or(9999))
                        .min(9999);
                    if self.contradicts_span(tzid, onset, end) {
                        return Check::Differs;
                    }
                }
            }
            Check::Unchecked
        } else if any_unknown {
            if max_at > start_year && self.contradicts_span(tzid, start_year, max_at) {
                Check::Differs
            } else {
                Check::Unchecked
            }
        } else if max_at > start_year && self.contradicts_span(tzid, start_year, max_at) {
            Check::Differs
        } else {
            Check::Same
        }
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
