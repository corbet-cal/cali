//! The observances of a `VTIMEZONE`, in the form of `calz::ZONE_CHECK`. Only what calendar programs write
//! is understood: one onset, or one yearly on a numbered weekday of a month.

use serde_json::{Map, Value, json};

/// Observances of one zone that are read.
const ALL: usize = 64;

#[derive(Default)]
struct One {
    start: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    yearly: Option<(i64, String, i64)>,
    bad: bool,
}

#[derive(Default)]
pub(crate) struct Stated {
    all: Vec<Value>,
    one: Option<One>,
    bad: bool,
}

/// `+HHMM` or `+HHMMSS` in seconds.
fn offset(value: &str) -> Option<i64> {
    let (sign, digits) = match value.split_at_checked(1)? {
        ("+", digits) => (1, digits),
        ("-", digits) => (-1, digits),
        _ => return None,
    };
    if !matches!(digits.len(), 4 | 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |at: usize| digits.get(at..at + 2).map_or(Some(0), |p| p.parse().ok());
    Some(sign * (part(0)? * 3600 + part(2)? * 60 + part(4)?))
}

/// `FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU`: month, weekday and which of them.
fn yearly(value: &str) -> Option<(i64, String, i64)> {
    let (mut frequency, mut month, mut day) = (false, None, None);
    for part in value.strip_suffix(';').unwrap_or(value).split(';') {
        let (key, value) = part.split_once('=')?;
        match key.to_ascii_uppercase().as_str() {
            "FREQ" => frequency = value.eq_ignore_ascii_case("YEARLY"),
            "BYMONTH" => month = value.parse().ok(),
            "BYDAY" => {
                let (nth, weekday) = value.split_at_checked(value.len().checked_sub(2)?)?;
                day = Some((weekday.to_ascii_lowercase(), nth.parse::<i64>().ok()?));
            }
            "INTERVAL" if value == "1" => {}
            "WKST" => {}
            _ => return None,
        }
    }
    let (weekday, nth) = day?;
    frequency.then_some((month?, weekday, nth))
}

impl Stated {
    pub fn open(&mut self) {
        self.one = Some(One::default());
    }

    pub fn property(&mut self, name: &str, value: &str) {
        let Some(one) = &mut self.one else { return };
        match name {
            "DTSTART" => {
                one.start =
                    crate::time::Time::parse(value, None, 0).map(|t| crate::time::Time::text(t.at));
            }
            "TZOFFSETFROM" => one.from = offset(value),
            "TZOFFSETTO" => one.to = offset(value),
            "RRULE" => {
                one.bad |= one.yearly.is_some();
                one.yearly = yearly(value);
                one.bad |= one.yearly.is_none();
            }
            "RDATE" | "EXDATE" | "EXRULE" => one.bad = true,
            _ => {}
        }
    }

    pub fn close(&mut self, whole: bool) {
        let Some(one) = self.one.take() else { return };
        match (one.start, one.from, one.to) {
            (Some(start), Some(from), Some(to)) if whole && !one.bad && self.all.len() < ALL => {
                let mut out = Map::from_iter([
                    ("start".to_owned(), json!(start)),
                    ("from".to_owned(), json!(from)),
                    ("to".to_owned(), json!(to)),
                ]);
                if let Some((month, weekday, nth)) = one.yearly {
                    out.insert("month".into(), json!(month));
                    out.insert("weekday".into(), json!(weekday));
                    out.insert("nth".into(), json!(nth));
                }
                self.all.push(Value::Object(out));
            }
            _ => self.bad = true,
        }
    }

    /// The observances; null when they are not understood, none when the zone states none.
    pub fn value(self) -> Option<Value> {
        // calendar programs state two; more than a few are not worth a copy in every event
        if self.bad || self.one.is_some() || self.all.len() > 16 {
            return Some(Value::Null);
        }
        (!self.all.is_empty()).then_some(Value::Array(self.all))
    }
}
