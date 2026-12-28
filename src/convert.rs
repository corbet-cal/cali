//! The events of a whole file to JSCalendar: zones mapped, ends to durations, and the changed, added and
//! excluded occurrences of a series joined to it.

use crate::event::Event;
use crate::report::Report;
use crate::time::{Check, Kind, Time, Zones};
use calz::jiff::Unit;
use calz::jiff::civil::DateTime;
use calz::{UNREADABLE, ZONE_CHECK};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const LOST_CHANGE: &str = "a changed occurrence could not be joined to the series";
const ZONE_DIFFERS: &str =
    "time zone definition that differs from the zone of its name (the zone is used)";
const ZONE_UNCHECKED: &str =
    "time zone definition not compared for the whole series (the zone is used)";

/// Members of the noun's recurrence rule.
const NOUN_RULE: [&str; 7] = [
    "frequency",
    "interval",
    "byDay",
    "byMonthDay",
    "byMonth",
    "count",
    "until",
];

/// The length from `start` to `end`, exact for timed events and in days for whole days.
fn length(start: &Time, end: &Time, zones: &Zones) -> Option<String> {
    if start.kind == Kind::Date {
        let days = start.at.date().until(end.at.date()).ok()?.get_days();
        return (end.kind == Kind::Date && days > 0).then(|| format!("P{days}D"));
    }
    let seconds = match (zones.of(&start.kind), zones.of(&end.kind)) {
        (Some(a), Some(b)) => {
            let a = start.at.to_zoned_datetime(a).ok()?.timestamp();
            let b = end.at.to_zoned_datetime(b).ok()?.timestamp();
            b.as_second() - a.as_second()
        }
        // the same unknown zone, or both floating: the clock difference
        _ if start.kind == end.kind => start.at.until((Unit::Second, end.at)).ok()?.get_seconds(),
        _ => return None,
    };
    if seconds < 0 {
        return None;
    }
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut out = String::from("PT");
    for (n, unit) in [(h, 'H'), (m, 'M'), (s, 'S')] {
        if n != 0 {
            out += &format!("{n}{unit}");
        }
    }
    Some(if seconds == 0 { "PT0S".into() } else { out })
}

/// The members every event has: its start, zone and duration. Returns whether a zone contradiction was reported.
fn timed(event: &mut Event, start: &Time, zones: &Zones, report: &mut Report) -> bool {
    let members = &mut event.members;
    members.insert("@type".into(), json!("Event"));
    members.insert("start".into(), json!(Time::text(start.at)));
    match &start.kind {
        Kind::Date => drop(members.insert("showWithoutTime".into(), json!(true))),
        Kind::Floating => report.gap("floating time", start.line),
        Kind::Utc => drop(members.insert("timeZone".into(), json!("Etc/UTC"))),
        Kind::Named(tzid) => {
            if zones.windows_name(tzid) {
                report.changed("Windows time zone name (read as an IANA zone)", start.line);
            }
            let name = zones.iana(tzid).unwrap_or_else(|| {
                report.unreadable(
                    "unknown time zone (the event is carried, not placed)",
                    start.line,
                );
                tzid.to_string()
            });
            members.insert("timeZone".into(), json!(name));
        }
    }
    // each time can name a zone of its own
    let mut differs = false;
    let mut checks: Vec<Value> = Vec::new();
    let mut last = None;
    for time in [start]
        .into_iter()
        .chain(&event.end)
        .chain(event.recurrence_id.iter().map(|(at, _)| at))
        .chain(
            event
                .rules
                .iter()
                .filter_map(|(_, until, _)| until.as_ref()),
        )
        .chain(&event.excluded)
        .chain(
            event
                .added
                .iter()
                .flat_map(|(at, end, _)| [at].into_iter().chain(end)),
        )
    {
        if let Kind::Named(tzid) = &time.kind
            && !differs
            && zones.contradicts(tzid, time.at.year())
        {
            differs = true;
            report.changed(ZONE_DIFFERS, time.line);
        }
        // most name the same zone as the one before
        if last.replace(&time.kind) == Some(&time.kind) {
            continue;
        }
        if let Kind::Named(tzid) = &time.kind
            && let Some(check) = zones.check(tzid)
            && !checks.contains(&check)
        {
            checks.push(check);
        }
    }
    if !checks.is_empty() {
        members.insert(ZONE_CHECK.into(), json!(checks));
    }
    let stated = event.duration.take();
    if event.end.is_some() && stated.is_some() {
        report.lost("DURATION beside DTEND (DTEND is used)", start.line);
    }
    let duration = match (&event.end, stated) {
        // programs write an all-day event of one day so
        (Some(end), _)
            if start.kind == Kind::Date && end.kind == Kind::Date && end.at == start.at =>
        {
            report.changed(
                "DTEND equal to DTSTART on an all-day event (read as one day)",
                end.line,
            );
            "P1D".into()
        }
        (Some(end), _) => length(start, end, zones).unwrap_or_else(|| {
            report.unreadable("DTEND that does not follow the start", end.line);
            event.unreadable = Some("the end of the event was not read");
            "PT0S".into()
        }),
        (None, Some(d)) => d,
        (None, None) if start.kind == Kind::Date => "P1D".into(),
        (None, None) => "PT0S".into(),
    };
    if duration == "PT0S" {
        report.gap("event of no length", start.line);
    }
    members.insert("duration".into(), json!(duration));
    differs
}

fn series(event: &mut Event, start: &Time, zones: &Zones, report: &mut Report, differs: bool) {
    let mut rules = Vec::new();
    let mut rule_meta = Vec::new();
    for (mut rule, until, whole) in std::mem::take(&mut event.rules) {
        let local_until = until.map(|until| {
            let local = match (&until.kind, &start.kind) {
                // a date as the end of a timed series includes that day
                (Kind::Date, k) if *k != Kind::Date => Some(until.at.date().at(23, 59, 59, 0)),
                (Kind::Utc | Kind::Floating, Kind::Date) => Some(until.at.date().at(0, 0, 0, 0)),
                (Kind::Floating, _) => Some(until.at),
                _ => zones.local(&until, &start.kind),
            };
            // with an unknown zone the event is not placed anyway
            let local = local.unwrap_or(until.at);
            rule.insert("until".into(), json!(Time::text(local)));
            local
        });
        rule_meta.push((local_until, whole));
        for part in rule.keys() {
            if !NOUN_RULE.contains(&part.as_str()) {
                let part = if part.len() <= 20 { part } else { "other" };
                report.gap(&format!("recurrence rule part {part}"), event.line);
            }
        }
        rules.push(Value::Object(rule));
    }
    // one rule as `calz` expands it; several are given in a form it refuses
    match rules.len() {
        0 => {}
        1 => drop(
            event
                .members
                .insert("recurrenceRule".into(), rules.remove(0)),
        ),
        _ => {
            report.gap("several recurrence rules", event.line);
            event.members.insert("recurrenceRules".into(), json!(rules));
        }
    }
    if event.excluded_rules > 0 {
        report.unreadable("EXRULE (the series is carried, not placed)", event.line);
        event
            .members
            .insert("excludedRecurrenceRule".into(), json!({}));
    }
    let mut override_years = Vec::new();
    let mut overrides = Map::new();
    for (at, end, own) in std::mem::take(&mut event.added) {
        let Some(key) = zones.local(&at, &start.kind) else {
            report.unreadable("RDATE that cannot be given in the series' zone", at.line);
            event.unreadable = Some("an added date was not read");
            continue;
        };
        override_years.push(key.year());
        if let Some(end) = &end
            && let Some(end_local) = zones.local(end, &start.kind)
        {
            override_years.push(end_local.year());
        }
        let mut patch = Map::new();
        if let Some(d) = own.or_else(|| end.and_then(|end| length(&at, &end, zones))) {
            patch.insert("duration".into(), json!(d));
        }
        report.gap("added date (RDATE)", at.line);
        overrides.insert(Time::text(key), Value::Object(patch));
    }
    // the added dates are occurrences too, so they are in place before exclusions are looked up
    if !overrides.is_empty() {
        event
            .members
            .insert("recurrenceOverrides".into(), Value::Object(overrides));
    }
    let mut excluded = Vec::new();
    for at in std::mem::take(&mut event.excluded) {
        let Some(key) = zones.local(&at, &start.kind) else {
            report.unreadable("EXDATE that cannot be given in the series' zone", at.line);
            event.unreadable = Some("an excluded date was not read");
            continue;
        };
        report.gap("excluded date (EXDATE)", at.line);
        excluded.push((key, zones.skipped(&at, &start.kind)));
    }
    for key in keys(&event.members, &excluded) {
        override_years.push(key.year());
        event
            .members
            .entry("recurrenceOverrides")
            .or_insert_with(|| json!({}))[&Time::text(key)] = json!({"excluded": true});
    }
    if !differs && let Kind::Named(tzid) = &start.kind {
        match zones.check_series(
            tzid,
            start.at,
            &event.members,
            &rule_meta,
            &override_years,
            event.lost_rules,
        ) {
            Check::Same => {}
            Check::Differs => report.changed(ZONE_DIFFERS, start.line),
            Check::Unchecked => report.changed(ZONE_UNCHECKED, start.line),
        }
    }
}

/// For each excluded time its key in the series: the one in the skipped hour where only that is an
/// occurrence.
fn keys(series: &Map<String, Value>, asked: &[(DateTime, Option<DateTime>)]) -> Vec<DateTime> {
    let both: Vec<DateTime> = asked
        .iter()
        .filter_map(|(key, wall)| wall.map(|wall| [*key, wall]))
        .flatten()
        .collect();
    let is = calz::has_instances(series, &both);
    let found: HashSet<DateTime> = both
        .into_iter()
        .zip(is)
        .filter_map(|(at, is)| is.then_some(at))
        .collect();
    asked
        .iter()
        .map(|&(key, wall)| match wall {
            Some(wall) if !found.contains(&key) && found.contains(&wall) => wall,
            _ => key,
        })
        .collect()
}

/// What the changed occurrence states differently from its series.
fn patch(series: &Map<String, Value>, change: &Map<String, Value>, key: &str) -> Value {
    let skip = |k: &str| {
        k == "uid" || k == "start" || k.starts_with("recurrence") || k.starts_with("excluded")
    };
    let mut out = Map::new();
    for (k, v) in change {
        if !skip(k) && series.get(k) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    for k in series.keys() {
        if !skip(k) && k != UNREADABLE && !change.contains_key(k) {
            out.insert(k.clone(), Value::Null);
        }
    }
    if let Some(start) = change.get("start").filter(|s| s.as_str() != Some(key)) {
        out.insert("start".into(), start.clone());
    }
    Value::Object(out)
}

/// Which changed times are times of their series.
fn instances(
    out: &[Map<String, Value>],
    masters: &HashMap<String, (usize, Kind)>,
    changes: &[(Event, Time)],
    zones: &Zones,
) -> HashSet<(String, DateTime)> {
    let mut asked: HashMap<&str, Vec<DateTime>> = HashMap::new();
    for (event, _) in changes {
        let uid = event.members["uid"].as_str().unwrap_or("");
        let at = event.recurrence_id.as_ref().zip(masters.get(uid));
        if let Some(((id, _), (_, kind))) = at {
            let both = [zones.local(id, kind), zones.skipped(id, kind)];
            asked
                .entry(uid)
                .or_default()
                .extend(both.into_iter().flatten());
        }
    }
    let mut found = HashSet::new();
    for (uid, at) in asked {
        let is = calz::has_instances(&out[masters[uid].0], &at);
        let held = at.into_iter().zip(is).filter(|(_, is)| *is);
        found.extend(held.map(|(at, _)| (uid.to_owned(), at)));
    }
    found
}

pub(crate) fn convert(
    events: Vec<Event>,
    zones: &Zones,
    report: &mut Report,
) -> Vec<Map<String, Value>> {
    let mut out: Vec<Map<String, Value>> = Vec::new();
    // uid to the series that changes are joined to, and how its start is written
    let mut masters: HashMap<String, (usize, Kind)> = HashMap::new();
    let mut changes = Vec::new();
    // series with a change that cannot be joined to them
    let mut lost = HashSet::new();
    for mut event in events {
        // which occurrence it changes is not known: it must not pass for a series of its own
        let is_change = event.lost_id || event.recurrence_id.is_some();
        let lost_id = event.lost_id && event.recurrence_id.is_none();
        let lost_uid = is_change && event.lost_uid && !event.members.contains_key("uid");
        let start = match event.start.take() {
            Some(start) if !lost_id && !lost_uid => start,
            start => {
                let uid = event.members.get("uid").and_then(Value::as_str);
                if is_change {
                    lost.extend(uid.map(str::to_owned));
                }
                let kind = match start {
                    None => "event without a start",
                    Some(_) if lost_id => "changed occurrence without a readable RECURRENCE-ID",
                    Some(_) => "changed occurrence without a readable UID",
                };
                report.missing(kind, event.line);
                continue;
            }
        };
        if !event.members.contains_key("uid") {
            report.changed("event without UID (one is made up)", event.line);
            let title = event.members.get("title").and_then(Value::as_str);
            let uid = format!("no-uid:{}:{}", Time::text(start.at), title.unwrap_or(""));
            event.members.insert("uid".into(), json!(uid));
        }
        let differs = timed(&mut event, &start, zones, report);
        if event.recurrence_id.is_some() {
            changes.push((event, start));
            continue;
        }
        series(&mut event, &start, zones, report, differs);
        if let Some(why) = event.unreadable {
            event.members.insert(UNREADABLE.into(), json!(why));
        }
        let uid = event.members["uid"].as_str().unwrap_or("").to_owned();
        match masters.get(&uid) {
            Some((at, _)) if out[*at] == event.members => {
                report.lost("event given twice", event.line);
                continue;
            }
            Some((at, _)) => {
                report.gap("several events with one UID", event.line);
                let newer = |m: &Map<String, Value>| m.get("sequence").and_then(Value::as_u64);
                if newer(&event.members) > newer(&out[*at]) {
                    masters.insert(uid, (out.len(), start.kind.clone()));
                }
            }
            None => drop(masters.insert(uid, (out.len(), start.kind.clone()))),
        }
        out.push(event.members);
    }
    let found = instances(&out, &masters, &changes, zones);
    for (mut event, start) in changes {
        let Some((id, following)) = event.recurrence_id.take() else {
            continue;
        };
        let uid = event.members["uid"].as_str().unwrap_or("").to_owned();
        let Some((at, kind)) = masters.get(&uid) else {
            // only this occurrence is in the file: an event of its own
            report.changed("occurrence without its series", event.line);
            let key = Time::text(id.at);
            event.members.insert("recurrenceId".into(), json!(key));
            let zone = match &id.kind {
                Kind::Utc => Some("Etc/UTC".to_owned()),
                Kind::Named(tzid) => Some(zones.iana(tzid).unwrap_or_else(|| tzid.to_string())),
                Kind::Date | Kind::Floating => None,
            };
            if let Some(zone) = zone {
                event
                    .members
                    .insert("recurrenceIdTimeZone".into(), json!(zone));
            }
            if let Some(why) = event.unreadable {
                event.members.insert(UNREADABLE.into(), json!(why));
            }
            out.push(event.members);
            continue;
        };
        let series = &mut out[*at];
        let lose = |why: &str, series: &mut Map<String, Value>, report: &mut Report| {
            report.unreadable(why, event.line);
            series.insert(UNREADABLE.into(), json!(LOST_CHANGE));
        };
        // a change that was not read whole leaves the series not whole
        if let Some(why) = event.unreadable {
            series.insert(UNREADABLE.into(), json!(why));
        }
        if following {
            lose("change of this and all later occurrences", series, report);
            continue;
        }
        let Some(mut key) = zones.local(&id, kind) else {
            lose(
                "RECURRENCE-ID that cannot be given in the series' zone",
                series,
                report,
            );
            continue;
        };
        let known = |key: DateTime| {
            found.contains(&(uid.clone(), key))
                || series
                    .get("recurrenceOverrides")
                    .is_some_and(|o| o.get(Time::text(key)).is_some())
        };
        if !known(key)
            && let Some(wall) = zones.skipped(&id, kind)
            && known(wall)
        {
            key = wall;
        }
        if !known(key) {
            report.changed(
                "RECURRENCE-ID outside the series (kept as an added occurrence)",
                event.line,
            );
        }
        let key = Time::text(key);
        // the start is compared with the key in the change's own zone
        let same = start.kind == *kind && Time::text(start.at) == key;
        let mut value = patch(series, &event.members, &key);
        if let (false, false, Some(map)) = (same, start.kind == *kind, value.as_object_mut()) {
            map.insert("start".into(), event.members["start"].clone());
        }
        let before = &series
            .get("recurrenceOverrides")
            .and_then(|o| o.get(&key))
            .cloned();
        if let Some(before) = before {
            if before["excluded"] == json!(true) {
                lose("change of an excluded occurrence", series, report);
                continue;
            }
            // an added date has at most a length of its own; a second change is one too many
            let added = before
                .as_object()
                .is_some_and(|b| b.keys().all(|k| k == "duration"));
            if !added && *before != value {
                lose("occurrence changed twice", series, report);
            }
        }
        series
            .entry("recurrenceOverrides")
            .or_insert_with(|| json!({}))[&key] = value;
        report.gap("changed occurrence (RECURRENCE-ID)", event.line);
    }
    for uid in lost {
        if let Some((at, _)) = masters.get(&uid) {
            out[*at].insert(UNREADABLE.into(), json!(LOST_CHANGE));
        }
    }
    out
}
