//! Content lines of RFC 5545: unfolded from a stream of bytes, with a bound on their length.

use std::io::{self, BufRead};

pub(crate) struct Line {
    /// The first physical line it came from, counted from 1.
    pub number: u64,
    /// Only the start is kept when the line was longer than the bound.
    pub bytes: Vec<u8>,
    pub overlong: bool,
}

/// Which line ends were met. A file is written with one kind (CRLF, LF or CR); another among them is damage.
#[derive(Default)]
pub(crate) struct Ends {
    first: Option<&'static str>,
    /// The first line that ends in another way than the first did.
    other: Option<u64>,
}

impl Ends {
    fn met(&mut self, end: &'static str, line: u64) {
        if *self.first.get_or_insert(end) != end {
            self.other.get_or_insert(line);
        }
    }
}

pub(crate) struct Lines<R> {
    input: R,
    bound: usize,
    read: u64,
    ahead: Option<Line>,
    ends: Ends,
}

impl<R: BufRead> Lines<R> {
    pub fn new(input: R, bound: usize) -> Self {
        Lines {
            input,
            bound,
            read: 0,
            ahead: None,
            ends: Ends::default(),
        }
    }

    /// The first line that ends in another way than the lines before it.
    pub fn mixed_ends(&self) -> Option<u64> {
        self.ends.other
    }

    /// One physical line without its end (CRLF, LF or CR); never more than the bound is held.
    fn physical(&mut self) -> io::Result<Option<Line>> {
        let mut line = Line {
            number: self.read + 1,
            bytes: Vec::new(),
            overlong: false,
        };
        let mut any = false;
        loop {
            let buffer = self.input.fill_buf()?;
            if buffer.is_empty() {
                break;
            }
            any = true;
            let end = buffer.iter().position(|b| matches!(b, b'\n' | b'\r'));
            let carriage = end.is_some_and(|at| buffer[at] == b'\r');
            let part = &buffer[..end.unwrap_or(buffer.len())];
            if line.bytes.len() + part.len() > self.bound {
                line.overlong = true;
                // the name is kept, to say which property it was
                let room = 64usize.saturating_sub(line.bytes.len()).min(part.len());
                line.bytes.extend_from_slice(&part[..room]);
                line.bytes.truncate(64);
            } else if !line.overlong {
                line.bytes.extend_from_slice(part);
            }
            let used = part.len() + usize::from(end.is_some());
            self.input.consume(used);
            if carriage {
                if self.input.fill_buf()?.first() == Some(&b'\n') {
                    self.input.consume(1);
                    self.ends.met("\r\n", line.number);
                } else {
                    self.ends.met("\r", line.number);
                }
                break;
            }
            if end.is_some() {
                self.ends.met("\n", line.number);
                break;
            }
        }
        if !any {
            return Ok(None);
        }
        self.read += 1;
        Ok(Some(line))
    }

    /// The next unfolded line.
    pub fn next(&mut self) -> io::Result<Option<Line>> {
        let mut line = match self.ahead.take() {
            Some(l) => l,
            None => match self.physical()? {
                Some(l) => l,
                None => return Ok(None),
            },
        };
        while let Some(next) = self.physical()? {
            if !matches!(next.bytes.first(), Some(b' ' | b'\t')) {
                self.ahead = Some(next);
                break;
            }
            let rest = &next.bytes[1..];
            if next.overlong || line.overlong || line.bytes.len() + rest.len() > self.bound {
                line.overlong = true;
                let room = 64usize.saturating_sub(line.bytes.len()).min(rest.len());
                line.bytes.extend_from_slice(&rest[..room]);
                line.bytes.truncate(64);
            } else {
                line.bytes.extend_from_slice(rest);
            }
        }
        Ok(Some(line))
    }
}

/// `NAME;KEY=VALUE;...:VALUE`.
pub(crate) struct Content<'a> {
    pub name: String,
    params: Vec<(String, &'a str)>,
    pub value: &'a str,
}

impl<'a> Content<'a> {
    pub fn parse(text: &'a str) -> Option<Content<'a>> {
        let mut quoted = false;
        let mut cuts = Vec::new();
        let mut colon = None;
        for (at, c) in text.char_indices() {
            match c {
                '"' => quoted = !quoted,
                ';' if !quoted => cuts.push(at),
                ':' if !quoted => {
                    colon = Some(at);
                    break;
                }
                _ => {}
            }
        }
        let colon = colon?;
        let mut from = 0;
        let mut parts = cuts.into_iter().chain([colon]).map(|to| {
            let part = &text[from..to];
            from = to + 1;
            part
        });
        let name = parts.next()?;
        if name.is_empty() || !name.bytes().all(token) {
            return None;
        }
        let params = parts
            .take(32)
            .map(|p| {
                let (key, value) = p.split_once('=').unwrap_or(("", p));
                (key.to_ascii_uppercase(), value.trim_matches('"'))
            })
            .collect();
        Some(Content {
            name: name.to_ascii_uppercase(),
            params,
            value: &text[colon + 1..],
        })
    }

    /// Whether every parameter is one of `known`, or an extension (`X-`).
    pub fn only_params(&self, known: &[&str]) -> bool {
        self.params
            .iter()
            .all(|(k, _)| known.contains(&k.as_str()) || k.starts_with("X-"))
    }

    pub fn param(&self, key: &str) -> Option<&'a str> {
        self.params.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
    }
}

fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.'
}

/// The name at the start of a line: a short token, or `?`.
pub(crate) fn label(name: &[u8]) -> String {
    let name: String = name
        .iter()
        .take_while(|b| token(**b))
        .take(40)
        .map(|b| b.to_ascii_uppercase() as char)
        .collect();
    if name.is_empty() { "?".into() } else { name }
}

/// Property and component names of RFC 5545, 7953, 7986, 9073 and 9253.
const KNOWN: &str = "ACTION ACKNOWLEDGED ATTACH ATTENDEE AVAILABLE BUSYTYPE CALENDAR-ADDRESS CALSCALE \
    CATEGORIES CLASS COLOR COMMENT COMPLETED CONCEPT CONFERENCE CONTACT CREATED DAYLIGHT DESCRIPTION \
    DTEND DTSTAMP DTSTART DUE DURATION EXDATE EXRULE FREEBUSY GEO IMAGE LAST-MODIFIED LINK LOCATION \
    LOCATION-TYPE METHOD NAME ORGANIZER PARTICIPANT PARTICIPANT-TYPE PERCENT-COMPLETE PRIORITY PRODID \
    PROXIMITY RDATE RECURRENCE-ID REFID REFRESH-INTERVAL RELATED-TO REPEAT REQUEST-STATUS RESOURCE-TYPE \
    RESOURCES RRULE SEQUENCE SOURCE STANDARD STATUS STRUCTURED-DATA STYLED-DESCRIPTION SUMMARY TRANSP \
    TRIGGER TZID TZNAME TZOFFSETFROM TZOFFSETTO TZURL UID URL VALARM VAVAILABILITY VCALENDAR VERSION \
    VEVENT VFREEBUSY VJOURNAL VLOCATION VRESOURCE VTIMEZONE VTODO";

/// A name of the file as a report may say it: only a known one, as any other is text of the file.
pub(crate) fn known(name: &str) -> &str {
    if KNOWN.split_ascii_whitespace().any(|k| k == name) {
        name
    } else if name.starts_with("X-") {
        "X- extension"
    } else {
        "other"
    }
}

/// The TEXT escapes of RFC 5545 section 3.3.11.
pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}
