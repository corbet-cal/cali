//! One `VEVENT` as it is read: members that need no other part of the file are in JSCalendar form at
//! once; times wait until the zones of the file are known.

use crate::lines::{Content, known, unescape};
use crate::report::Report;
use crate::time::Time;
use calz::jiff::Span;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Entries of one event in any list: participants, excluded and added dates.
const LIST: usize = 10_000;

#[derive(Default)]
pub(crate) struct Event {
    pub line: u64,
    pub members: Map<String, Value>,
    pub start: Option<Time>,
    pub end: Option<Time>,
    pub duration: Option<String>,
    /// The occurrence this changes, and whether it changes the following ones too.
    pub recurrence_id: Option<(Time, bool)>,
    /// A `RECURRENCE-ID` line that was not read: the event changes an occurrence, but not which is known.
    pub lost_id: bool,
    /// A `UID` line that was not read.
    pub lost_uid: bool,
    /// Each rule without its `until` (which is a time), and whether the whole rule was read.
    pub rules: Vec<(Map<String, Value>, Option<Time>, bool)>,
    /// More `RRULE` properties than are read.
    pub lost_rules: bool,
    pub excluded_rules: u32,
    pub excluded: Vec<Time>,
    /// Added dates, each with its own end or duration when it is a period.
    pub added: Vec<(Time, Option<Time>, Option<String>)>,
    /// Why the series cannot be given whole.
    pub unreadable: Option<&'static str>,
    /// Bytes kept of the file's text.
    pub size: usize,
}

/// Properties of RFC 5545, 7986, 9073 and 9253 an event may have and that say nothing of its time. Any
/// other name, extensions (`X-`) aside, can be a damaged one of those that do.
const NO_TIME: [&str; 18] = [
    "ATTACH",
    "COLOR",
    "COMMENT",
    "CONCEPT",
    "CONFERENCE",
    "CONTACT",
    "CREATED",
    "GEO",
    "IMAGE",
    "LAST-MODIFIED",
    "LINK",
    "NAME",
    "REFID",
    "RELATED-TO",
    "REQUEST-STATUS",
    "RESOURCES",
    "STRUCTURED-DATA",
    "STYLED-DESCRIPTION",
];

pub(crate) fn duration(value: &str) -> Option<String> {
    let value = value.trim_start_matches('+');
    let span: Span = value.parse().ok()?;
    (value.starts_with('P') && !span.is_negative()).then(|| value.to_owned())
}

fn address(value: &str) -> Option<String> {
    let (scheme, rest) = value.split_at_checked(7)?;
    scheme
        .eq_ignore_ascii_case("mailto:")
        .then(|| format!("mailto:{rest}"))
}

/// A rule in JSCalendar members. Parts that `calz` does not expand are carried as they are, so that it
/// refuses them by name.
fn rule(value: &str, line: u64) -> (Map<String, Value>, Option<Time>, bool) {
    let mut out = Map::new();
    let (mut until, mut whole) = (None, true);
    // programs end a rule with `;`, which says nothing
    let value = value.strip_suffix(';').unwrap_or(value);
    for part in value.split(';').take(32) {
        let Some((key, value)) = part.split_once('=') else {
            whole = false;
            continue;
        };
        let number = |v: &str| v.parse::<i64>().ok();
        let numbers = || -> Value {
            value
                .split(',')
                .take(400)
                .map(|v| number(v).map_or_else(|| json!(v), |n| json!(n)))
                .collect()
        };
        let lower = value.to_ascii_lowercase();
        let (member, value) = match key.to_ascii_uppercase().as_str() {
            "FREQ" => ("frequency", json!(lower)),
            "INTERVAL" => ("interval", number(value).map_or(json!(value), |n| json!(n))),
            "COUNT" => ("count", number(value).map_or(json!(value), |n| json!(n))),
            "UNTIL" => {
                until = Time::parse(value, None, line);
                whole &= until.is_some();
                continue;
            }
            "BYDAY" => (
                "byDay",
                lower
                    .split(',')
                    .take(400)
                    .map(|d| {
                        let at = d.len().saturating_sub(2);
                        let (nth, day) = d.split_at_checked(at).unwrap_or(("", d));
                        let mut n = json!({"day": day});
                        if !nth.is_empty() {
                            match nth.parse::<i64>() {
                                Ok(nth) => n["nthOfPeriod"] = json!(nth),
                                Err(_) => n["day"] = json!(d),
                            }
                        }
                        n
                    })
                    .collect(),
            ),
            "BYMONTHDAY" => ("byMonthDay", numbers()),
            "BYMONTH" => ("byMonth", numbers()),
            "BYSETPOS" => ("bySetPosition", numbers()),
            "BYYEARDAY" => ("byYearDay", numbers()),
            "BYWEEKNO" => ("byWeekNo", numbers()),
            "BYHOUR" => ("byHour", numbers()),
            "BYMINUTE" => ("byMinute", numbers()),
            "BYSECOND" => ("bySecond", numbers()),
            "WKST" => ("firstDayOfWeek", json!(lower)),
            "RSCALE" => ("rscale", json!(lower)),
            "SKIP" => ("skip", json!(lower)),
            _ => {
                whole = false;
                continue;
            }
        };
        out.insert(member.into(), value);
    }
    (out, until, whole)
}

impl Event {
    pub fn uid(&mut self, value: &str) {
        self.text("uid", value);
    }

    fn text(&mut self, member: &str, value: &str) {
        let text = unescape(value);
        self.size += text.len();
        self.members.insert(member.into(), json!(text));
    }

    fn entry(&mut self, member: &str, key: String, value: Value) -> bool {
        let map = self
            .members
            .entry(member)
            .or_insert_with(|| Value::Object(Map::new()));
        match map.as_object_mut() {
            Some(map) if map.len() < LIST => {
                map.insert(key, value);
                true
            }
            _ => false,
        }
    }

    fn participant(&mut self, c: &Content, report: &mut Report, line: u64) {
        let Some(address) = address(c.value) else {
            return report.lost("ATTENDEE without a mail address", line);
        };
        self.size += address.len();
        let mut p = json!({"calendarAddress": address});
        for (key, _) in [
            ("CN", "name"),
            ("PARTSTAT", "participationStatus"),
            ("CUTYPE", "kind"),
        ] {
            let Some(value) = c.param(key) else { continue };
            self.size += value.len();
            match key {
                "CN" => p["name"] = json!(value),
                "PARTSTAT" => p["participationStatus"] = json!(value.to_ascii_lowercase()),
                _ => p["kind"] = json!(value.to_ascii_lowercase()),
            }
        }
        let next = self
            .members
            .get("participants")
            .and_then(Value::as_object)
            .map_or(0, Map::len);
        if !self.entry("participants", (next + 1).to_string(), p) {
            report.lost("participants over the limit", line);
        }
    }

    /// Something of the event's time was not read: the event is not to be taken as it stands.
    fn spoil(&mut self, why: &'static str, kind: &str, line: u64, report: &mut Report) {
        self.unreadable = Some(why);
        report.unreadable(kind, line);
    }

    /// Takes one property; what has no place is counted.
    pub fn property(&mut self, c: &Content, line: u64, report: &mut Report) {
        let zone: Option<Arc<str>> = c.param("TZID").map(Arc::from);
        let time = |value: &str| Time::parse(value, zone.as_ref(), line);
        let value = c.value;
        let timed = [
            "DTSTART",
            "DTEND",
            "DURATION",
            "RECURRENCE-ID",
            "RRULE",
            "RDATE",
            "EXDATE",
        ];
        if timed.contains(&c.name.as_str()) && !c.only_params(&["TZID", "VALUE", "RANGE"]) {
            let why = "a parameter of a time was not read";
            self.spoil(why, "time with a parameter that is not read", line, report);
        }
        match c.name.as_str() {
            "UID" => self.text("uid", value),
            "SUMMARY" => self.text("title", value),
            "DESCRIPTION" => self.text("description", value),
            "LOCATION" if !value.is_empty() => {
                self.size += value.len();
                self.entry("locations", "1".into(), json!({"name": unescape(value)}));
            }
            "STATUS" => {
                let status = value.to_ascii_lowercase();
                if ["confirmed", "tentative", "cancelled"].contains(&status.as_str()) {
                    self.members.insert("status".into(), json!(status));
                } else {
                    report.lost("STATUS with an unknown value", line);
                }
            }
            "TRANSP" => {
                if value.eq_ignore_ascii_case("TRANSPARENT") {
                    self.members.insert("freeBusyStatus".into(), json!("free"));
                }
            }
            "SEQUENCE" => match value.trim().parse::<u32>() {
                Ok(n) => drop(self.members.insert("sequence".into(), json!(n))),
                Err(_) => report.lost("SEQUENCE that is not a number", line),
            },
            "CLASS" => {
                let privacy = match value.to_ascii_uppercase().as_str() {
                    "PUBLIC" => "public",
                    "PRIVATE" => "private",
                    _ => "secret",
                };
                self.members.insert("privacy".into(), json!(privacy));
                report.gap("privacy (CLASS)", line);
            }
            "PRIORITY" => match value.trim().parse::<u8>() {
                Ok(0) => {}
                Ok(n) => {
                    self.members.insert("priority".into(), json!(n));
                    report.gap("priority", line);
                }
                Err(_) => report.lost("PRIORITY that is not a number", line),
            },
            "CATEGORIES" => {
                for word in value.split(',').filter(|w| !w.is_empty()).take(LIST) {
                    self.size += word.len();
                    self.entry("keywords", unescape(word), json!(true));
                }
                report.gap("categories", line);
            }
            "URL" => {
                self.size += value.len();
                self.entry("links", "1".into(), json!({"href": value}));
                report.gap("link (URL)", line);
            }
            "ORGANIZER" => match address(value) {
                Some(a) => {
                    self.size += a.len();
                    self.members
                        .insert("organizerCalendarAddress".into(), json!(a));
                }
                None => report.lost("ORGANIZER without a mail address", line),
            },
            "ATTENDEE" => self.participant(c, report, line),
            "DTSTART" => match time(value) {
                Some(t) => self.start = Some(t),
                None => self.spoil(
                    "the start of the event was not read",
                    "DTSTART that is not a time",
                    line,
                    report,
                ),
            },
            "DTEND" => match time(value) {
                Some(t) => self.end = Some(t),
                None => self.spoil(
                    "the end of the event was not read",
                    "DTEND that is not a time",
                    line,
                    report,
                ),
            },
            "DURATION" => match duration(value) {
                Some(d) => self.duration = Some(d),
                None => self.spoil(
                    "the length of the event was not read",
                    "DURATION that is not a length",
                    line,
                    report,
                ),
            },
            "RECURRENCE-ID" => {
                let following = c.param("RANGE").is_some();
                match time(value) {
                    Some(t) => self.recurrence_id = Some((t, following)),
                    None => {
                        self.lost_id = true;
                        self.spoil(
                            "a changed occurrence has no readable RECURRENCE-ID",
                            "RECURRENCE-ID that is not a time",
                            line,
                            report,
                        );
                    }
                }
            }
            "RRULE" if self.rules.len() < 8 => {
                if value.ends_with(';') {
                    report.changed("`;` at the end of RRULE", line);
                }
                let (rule, until, whole) = rule(value, line);
                if !whole {
                    let why = "a part of the recurrence rule was not read";
                    self.spoil(why, "RRULE part that is not read", line, report);
                }
                self.rules.push((rule, until, whole));
            }
            "RRULE" => {
                self.lost_rules = true;
                let why = "the event has more rules than are read";
                self.spoil(why, "rules over the limit", line, report);
            }
            "EXRULE" => self.excluded_rules += 1,
            "EXDATE" => {
                for v in value.split(',') {
                    match time(v) {
                        Some(t) if self.excluded.len() < LIST => self.excluded.push(t),
                        _ => {
                            let why = "an excluded date was not read";
                            self.spoil(why, "EXDATE value that is not read", line, report);
                        }
                    }
                }
            }
            "RDATE" => {
                for v in value.split(',') {
                    let (begin, rest) = v.split_once('/').map_or((v, None), |(a, b)| (a, Some(b)));
                    let length = rest.and_then(duration);
                    let end = rest.filter(|_| length.is_none()).and_then(time);
                    let read = rest.is_none() || length.is_some() || end.is_some();
                    match time(begin) {
                        Some(t) if read && self.added.len() < LIST => {
                            self.added.push((t, end, length));
                        }
                        _ => {
                            let why = "an added date was not read";
                            self.spoil(why, "RDATE value that is not read", line, report);
                        }
                    }
                }
            }
            // the file's own bookkeeping
            "DTSTAMP" => {}
            other => {
                let kind = format!("property {}", known(other));
                if NO_TIME.contains(&other) || other.starts_with("X-") {
                    report.lost(&kind, line);
                } else {
                    let why = "a property of the event is not known";
                    self.spoil(why, &kind, line, report);
                }
            }
        }
    }
}
