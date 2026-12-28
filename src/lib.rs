//! iCalendar (RFC 5545) files read into JSCalendar events in the form `calz` expands. Nothing is written
//! anywhere. What is not carried over is counted in a [`Report`], which holds no content of the file.
//!
//! The file is read line by line; only what the events keep is held. A file is not trusted: line length,
//! nesting and counts are bounded by [`Limits`].

#![forbid(unsafe_code)]

mod convert;
mod event;
mod lines;
mod observance;
mod report;
mod time;

pub use report::{Class, Entry, Report};

use event::Event;
use lines::{Content, Lines, known, label, unescape};
use observance::Stated;
use serde_json::{Map, Value};
use std::io::{self, BufRead};
use time::Zones;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Bytes of one unfolded line; a longer property is left out.
    pub line: usize,
    /// Components inside one another.
    pub depth: usize,
    pub events: usize,
    /// Properties of one event.
    pub properties: usize,
    /// Bytes of text all events keep together.
    pub text: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            line: 1 << 20,
            depth: 8,
            events: 500_000,
            properties: 20_000,
            text: 256 << 20,
        }
    }
}

#[derive(Debug, Default)]
pub struct Read {
    /// The calendar's own name (`X-WR-CALNAME`).
    pub name: Option<String>,
    /// JSCalendar events, each a single one or a series with its changed occurrences.
    pub events: Vec<Map<String, Value>>,
    pub report: Report,
}

struct State {
    limits: Limits,
    /// Open components, by name.
    open: Vec<String>,
    /// Components opened beyond the depth bound.
    beyond: usize,
    event: Option<(Event, usize)>,
    events: Vec<Event>,
    kept: usize,
    zone: Option<String>,
    location: Option<String>,
    /// What the open `VTIMEZONE` states.
    stated: Stated,
    /// The line before began or ended a component.
    edge: bool,
    zones: Zones,
    calendars: u64,
    out: Read,
}

impl State {
    fn close(&mut self, whole: bool, line: u64) {
        let Some(name) = self.open.pop() else { return };
        if !whole {
            self.out.report.missing("component not closed", line);
        }
        match name.as_str() {
            "VEVENT" => {
                let Some((event, _)) = self.event.take() else {
                    return;
                };
                if !whole {
                    self.out.report.missing("event cut off", event.line);
                } else if self.events.len() >= self.limits.events
                    || self.kept + event.size > self.limits.text
                {
                    self.out.report.missing("events over the limit", event.line);
                } else {
                    self.kept += event.size;
                    self.events.push(event);
                }
            }
            "STANDARD" | "DAYLIGHT" => self.stated.close(whole),
            "VTIMEZONE" => {
                let stated = std::mem::take(&mut self.stated);
                let location = self.location.take();
                if let Some(zone) = self.zone.take() {
                    if let Some(location) = location
                        && self.zones.stated.len() < 1000
                    {
                        self.zones.stated.insert(zone.clone(), location);
                    }
                    self.zones.observed(zone, stated, whole);
                }
            }
            _ => {}
        }
    }

    fn begin(&mut self, name: String, line: u64) {
        if self.beyond > 0 || self.open.len() >= self.limits.depth {
            self.beyond += 1;
            return self
                .out
                .report
                .missing("components nested too deeply", line);
        }
        // an event or calendar never lies in an event: the open one lost its end
        if matches!(name.as_str(), "VEVENT" | "VCALENDAR") && self.event.is_some() {
            while self.event.is_some() {
                self.close(false, line);
            }
        }
        match name.as_str() {
            "VCALENDAR" => self.calendars += 1,
            "VEVENT" => {
                let event = Event {
                    line,
                    ..Event::default()
                };
                self.event = Some((event, 0));
            }
            "VTIMEZONE" => {
                self.zone = None;
                self.location = None;
                self.stated = Stated::default();
            }
            "STANDARD" | "DAYLIGHT" => self.stated.open(),
            // these say when somebody is busy, and are not read
            other @ ("VFREEBUSY" | "VAVAILABILITY" | "AVAILABLE") => {
                self.out
                    .report
                    .missing(&format!("component {}", known(other)), line);
            }
            // no other says when somebody is busy. A damaged one shows by its `BEGIN` and `END`
            other => self
                .out
                .report
                .lost(&format!("component {}", known(other)), line),
        }
        self.open.push(name);
    }

    fn end(&mut self, name: &str, line: u64) {
        if self.beyond > 0 {
            self.beyond -= 1;
            return;
        }
        if !self.open.iter().any(|n| n == name) {
            return self.out.report.missing("END without BEGIN", line);
        }
        while let Some(last) = self.open.last() {
            let found = last == name;
            self.close(found, line);
            if found {
                break;
            }
        }
    }

    fn property(&mut self, c: &Content, line: u64) {
        if self.beyond > 0 {
            return;
        }
        match self.open.last().map(String::as_str) {
            Some("VEVENT") => {
                if let Some((event, seen)) = &mut self.event {
                    *seen += 1;
                    if *seen > self.limits.properties {
                        event.unreadable = Some("the event has more properties than are read");
                        if c.name == "UID" && !event.members.contains_key("uid") {
                            event.uid(c.value);
                        }
                        event.lost_id |= c.name == "RECURRENCE-ID";
                        self.out
                            .report
                            .unreadable("properties over the limit", line);
                    } else {
                        event.property(c, line, &mut self.out.report);
                    }
                }
            }
            Some("VTIMEZONE") => match c.name.as_str() {
                "TZID" => self.zone = Some(unescape(c.value)),
                "X-LIC-LOCATION" => self.location = Some(c.value.to_owned()),
                _ => {}
            },
            Some("VCALENDAR") => match c.name.as_str() {
                "X-WR-CALNAME" => self.out.name = Some(unescape(c.value)),
                "VERSION" | "PRODID" | "CALSCALE" => {}
                other => {
                    let kind = format!("calendar property {}", known(other));
                    // an event's own property here has lost its event
                    if ["UID", "SUMMARY", "DTSTART", "DTEND", "DURATION", "RRULE"].contains(&other)
                    {
                        self.out.report.missing(&kind, line);
                    } else {
                        self.out.report.lost(&kind, line);
                    }
                }
            },
            Some("STANDARD" | "DAYLIGHT") => self.stated.property(&c.name, c.value),
            // inside a component that is counted as a whole
            Some(_) => {}
            None => self.out.report.missing("line outside a calendar", line),
        }
    }
}

/// Lines that cannot be left out: those of a component, its identity, and when something takes place.
const OF_TIME: [&str; 11] = [
    "BEGIN",
    "END",
    "UID",
    "DTSTART",
    "DTEND",
    "DURATION",
    "RECURRENCE-ID",
    "RRULE",
    "RDATE",
    "EXDATE",
    "EXRULE",
];

/// Reads one file.
pub fn read(input: impl BufRead, limits: Limits) -> io::Result<Read> {
    let mut lines = Lines::new(input, limits.line.max(64));
    let mut state = State {
        limits,
        open: Vec::new(),
        beyond: 0,
        event: None,
        events: Vec::new(),
        kept: 0,
        zone: None,
        location: None,
        stated: Stated::default(),
        edge: false,
        zones: Zones::default(),
        calendars: 0,
        out: Read::default(),
    };
    let mut last = 0;
    while let Some(mut line) = lines.next()? {
        let number = line.number;
        last = number;
        if number == 1 {
            if line.bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
                line.bytes.drain(..3);
            } else if line.bytes.starts_with(&[0xff, 0xfe]) || line.bytes.starts_with(&[0xfe, 0xff])
            {
                state
                    .out
                    .report
                    .missing("file in UTF-16 (nothing is read)", number);
                return Ok(state.out);
            }
        }
        let edge = std::mem::replace(&mut state.edge, false);
        if line.overlong {
            let name = label(&line.bytes);
            let kind = format!("property {} longer than the limit", known(&name));
            let named = matches!(line.bytes.get(name.len()), Some(b':' | b';'));
            if named && !OF_TIME.contains(&name.as_str()) {
                state.out.report.lost(&kind, number);
                continue;
            }
            state.out.report.missing(&kind, number);
            if let Some((event, _)) = &mut state.event {
                event.unreadable = Some("a property is longer than is read");
                event.lost_id |= name == "RECURRENCE-ID";
                event.lost_uid |= name == "UID";
            }
            continue;
        }
        if line.bytes.is_empty() {
            // no line of a calendar is empty: within a component's properties, a value may have been cut
            // short before it
            if edge || matches!(state.open.as_slice(), [only] if only == "VCALENDAR") {
                state
                    .out
                    .report
                    .changed("empty line between components", number);
            } else if !state.open.is_empty() {
                state.out.report.missing("empty line in a calendar", number);
            }
            state.edge = edge;
            continue;
        }
        let text = String::from_utf8_lossy(&line.bytes);
        if let std::borrow::Cow::Owned(_) = text {
            state
                .out
                .report
                .changed("bytes that are not UTF-8 (replaced)", number);
        }
        let Some(content) = Content::parse(&text) else {
            state
                .out
                .report
                .missing("line that is no property (broken folding)", number);
            if let Some((event, _)) = &mut state.event {
                event.unreadable = Some("a line of the event is broken");
                event.lost_id |= label(&line.bytes) == "RECURRENCE-ID";
                event.lost_uid |= label(&line.bytes) == "UID";
            }
            continue;
        };
        state.edge = matches!(content.name.as_str(), "BEGIN" | "END");
        match content.name.as_str() {
            "BEGIN" => state.begin(label(content.value.trim().as_bytes()), number),
            "END" => state.end(&label(content.value.trim().as_bytes()), number),
            _ => state.property(&content, number),
        }
    }
    while !state.open.is_empty() {
        state.close(false, last);
    }
    if state.calendars == 0 {
        state.out.report.missing("file without a calendar", last);
    }
    if let Some(line) = lines.mixed_ends() {
        state
            .out
            .report
            .missing("line ends of different kinds", line);
    }
    state.out.events = convert::convert(state.events, &state.zones, &mut state.out.report);
    Ok(state.out)
}
