//! What did not come over: kinds, counts and a few line numbers, never any content of the file.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Line numbers kept per kind.
const EXAMPLES: usize = 5;
/// Kinds told apart; the file chooses property names, so they are not unbounded.
const KINDS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// `not_carried`: not in the events given out.
    NotCarried,
    /// `changed`: carried, but not as the file states it.
    Changed,
    /// `unreadable`: damaged or not understood; a time may be wrong or missing.
    Unreadable,
    /// `no_place`: in the events given out, but `cal::noun::CalendarEvent` cannot hold it.
    NoPlace,
}

impl Class {
    pub fn name(self) -> &'static str {
        match self {
            Class::NotCarried => "not_carried",
            Class::Changed => "changed",
            Class::Unreadable => "unreadable",
            Class::NoPlace => "no_place",
        }
    }
}

#[derive(Debug, Default)]
pub struct Entry {
    pub count: u64,
    pub lines: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub entries: BTreeMap<(Class, String), Entry>,
    missing: bool,
}

impl Report {
    pub(crate) fn add(&mut self, class: Class, kind: &str, line: u64) {
        let mut key = (class, kind.to_owned());
        if self.entries.len() >= KINDS && !self.entries.contains_key(&key) {
            key.1 = "other kinds".into();
        }
        let entry = self.entries.entry(key).or_default();
        entry.count += 1;
        if entry.lines.len() < EXAMPLES {
            entry.lines.push(line);
        }
    }

    pub(crate) fn lost(&mut self, kind: &str, line: u64) {
        self.add(Class::NotCarried, kind, line);
    }

    pub(crate) fn changed(&mut self, kind: &str, line: u64) {
        self.add(Class::Changed, kind, line);
    }

    pub(crate) fn unreadable(&mut self, kind: &str, line: u64) {
        self.add(Class::Unreadable, kind, line);
    }

    pub(crate) fn gap(&mut self, kind: &str, line: u64) {
        self.add(Class::NoPlace, kind, line);
    }

    /// Something that can stand for a whole event: the file cannot be said to have been read whole.
    pub(crate) fn missing(&mut self, kind: &str, line: u64) {
        self.missing = true;
        self.unreadable(kind, line);
    }

    /// How often a kind was met.
    pub fn count(&self, kind: &str) -> u64 {
        self.entries
            .iter()
            .filter(|((_, k), _)| k == kind)
            .map(|(_, e)| e.count)
            .sum()
    }

    /// Whether events of the file may be absent altogether (not merely lack something).
    pub fn events_missing(&self) -> bool {
        self.missing
    }

    pub fn json(&self) -> Value {
        self.entries
            .iter()
            .map(|((class, kind), e)| {
                let class = class.name();
                json!({"class": class, "kind": kind, "count": e.count, "lines": e.lines})
            })
            .collect()
    }
}
