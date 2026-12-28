use cali::{Limits, Read, read};
use calz::jiff::Timestamp;
use calz::jiff::tz::TimeZone;
use calz::{UNREADABLE, expand};
use serde_json::{Value, json};

fn parse(events: &str) -> Read {
    let file = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{events}END:VCALENDAR\r\n");
    read(file.as_bytes(), Limits::default()).unwrap()
}

fn starts(read: &Read) -> Vec<String> {
    let t = |s: &str| s.parse::<Timestamp>().unwrap();
    let span = (t("2026-03-01T00:00:00Z"), t("2026-05-01T00:00:00Z"));
    let zone = TimeZone::get("Europe/Zurich").unwrap();
    let mut out = Vec::new();
    for event in &read.events {
        let got = expand(event, span, &zone);
        assert_eq!(got.unplaced, None);
        for o in got.occurrences {
            let member = o.event.get("title");
            let title = member.as_deref().and_then(Value::as_str).unwrap_or("");
            out.push(format!("{} {title}", o.start));
        }
    }
    out.sort();
    out
}

#[test]
fn a_series_with_changed_added_and_excluded_occurrences() {
    // the change comes before its series, and names the occurrence in UTC
    let got = parse(concat!(
        "BEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID:20260316T080000Z\r\n",
        "DTSTART;TZID=Europe/Zurich:20260317T110000\r\nDURATION:PT30M\r\nSUMMARY:moved\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Zurich:20260302T090000\r\n",
        "DTEND;TZID=Europe/Zurich:20260302T100000\r\nSUMMARY:weekly\r\n",
        "RRULE:FREQ=WEEKLY;UNTIL=20260330T070000Z\r\n",
        "EXDATE;TZID=Europe/Zurich:20260309T090000\r\n",
        "RDATE;TZID=Europe/Zurich:20260327T090000\r\nEND:VEVENT\r\n",
    ));
    assert_eq!(
        starts(&got),
        [
            "2026-03-02T08:00:00Z weekly",
            "2026-03-17T10:00:00Z moved",
            "2026-03-23T08:00:00Z weekly",
            "2026-03-27T08:00:00Z weekly",
            "2026-03-30T07:00:00Z weekly",
        ]
    );
    assert_eq!(got.report.count("changed occurrence (RECURRENCE-ID)"), 1);
    assert_eq!(got.report.count("excluded date (EXDATE)"), 1);
}

#[test]
fn values_folding_dates_and_people() {
    let got = parse(concat!(
        "BEGIN:VEVENT\r\nUID:b\r\nDTSTART;VALUE=DATE:20260310\r\nDTEND;VALUE=DATE:20260312\r\n",
        "SUMMARY:two\\, \r\n days\r\nLOCATION:here\r\nTRANSP:TRANSPARENT\r\n",
        "ORGANIZER:mailto:one@example.test\r\n",
        "ATTENDEE;CN=\"Two; Example\";PARTSTAT=DECLINED:MAILTO:two@example.test\r\n",
        "ATTACH:data:secret\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        "BEGIN:VTODO\r\nUID:c\r\nEND:VTODO\r\n",
    ));
    assert_eq!(
        Value::Object(got.events[0].clone()),
        json!({"@type": "Event", "uid": "b", "title": "two, days", "start": "2026-03-10T00:00:00",
            "showWithoutTime": true, "duration": "P2D", "freeBusyStatus": "free",
            "locations": {"1": {"name": "here"}},
            "organizerCalendarAddress": "mailto:one@example.test",
            "participants": {"1": {"name": "Two; Example", "participationStatus": "declined",
                "calendarAddress": "mailto:two@example.test"}}})
    );
    assert_eq!(got.report.count("property ATTACH"), 1);
    assert_eq!(got.report.count("component VALARM"), 1);
    assert_eq!(got.report.count("component VTODO"), 1);
}

#[test]
fn zone_names_are_mapped_only_when_certain() {
    let event = |uid: &str, zone: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART;TZID={zone}:20260302T090000\r\nEND:VEVENT\r\n"
        )
    };
    let zones =
        "BEGIN:VTIMEZONE\r\nTZID:Office\r\nX-LIC-LOCATION:Europe/Zurich\r\nEND:VTIMEZONE\r\n";
    let got = parse(&format!(
        "{}{}{}{zones}",
        event("a", "Office"),
        event("b", "/vendor.test/2/America/Argentina/Salta"),
        event("c", "Somewhere Standard Time"),
    ));
    let names: Vec<_> = got.events.iter().map(|e| e["timeZone"].as_str()).collect();
    assert_eq!(
        names,
        [
            Some("Europe/Zurich"),
            Some("America/Argentina/Salta"),
            Some("Somewhere Standard Time")
        ]
    );
    assert_eq!(
        got.report
            .count("unknown time zone (the event is carried, not placed)"),
        1
    );
}

#[test]
fn what_cannot_be_carried_marks_the_series() {
    let got = parse(concat!(
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID;RANGE=THISANDFUTURE:20260309T090000Z\r\n",
        "DTSTART:20260309T100000Z\r\nEND:VEVENT\r\n",
    ));
    assert!(got.events[0].contains_key(UNREADABLE));
    assert_eq!(
        got.report.count("change of this and all later occurrences"),
        1
    );
}

#[test]
fn hostile_input_is_reported_and_bounded() {
    let limits = Limits {
        line: 100,
        events: 1,
        ..Limits::default()
    };
    let long = "x".repeat(500);
    let mut file = format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nDTSTART:20260302T090000Z\nSUMMARY:{long}\n\
         broken line\nEND:VEVENT\nBEGIN:VEVENT\nUID:b\nDTSTART:20260302T090000Z\nEND:VEVENT\n\
         END:VTODO\n"
    )
    .into_bytes();
    file.extend_from_slice(b"BEGIN:VEVENT\nUID:\xff\n");
    file.extend("BEGIN:X\n".repeat(20).bytes());
    let got = read(file.as_slice(), limits).unwrap();
    assert_eq!(got.events.len(), 1);
    for kind in [
        "property SUMMARY longer than the limit",
        "line that is no property (broken folding)",
        "events over the limit",
        "END without BEGIN",
        "bytes that are not UTF-8 (replaced)",
        "event cut off",
    ] {
        assert_eq!(got.report.count(kind), 1, "{kind}");
    }
    assert!(got.report.count("components nested too deeply") > 0);
    let report = got.report.json().to_string();
    assert!(!report.contains("xxx") && !report.contains("broken line"));
    assert_eq!(read(&b"\xff\xfeB\x00"[..], limits).unwrap().events.len(), 0);
    assert_eq!(
        read(&b"\x00\x01garbage"[..], limits)
            .unwrap()
            .report
            .count("file without a calendar"),
        1
    );
}

const HOUR: &str =
    "BEGIN:VEVENT\r\nUID:h\r\nDTSTART:20260302T090000Z\r\nDTEND:20260302T100000Z\r\nEND:VEVENT\r\n";

fn unplaced(event: &serde_json::Map<String, Value>) -> bool {
    let t = |s: &str| s.parse::<Timestamp>().unwrap();
    let span = (t("2026-03-01T00:00:00Z"), t("2026-05-01T00:00:00Z"));
    expand(event, span, &TimeZone::UTC).unplaced.is_some()
}

#[test]
fn any_line_end_is_read_and_a_damaged_file_says_events_may_be_missing() {
    let file = format!("BEGIN:VCALENDAR\r\n{HOUR}END:VCALENDAR\r\n");
    for end in ["\r\n", "\n", "\r"] {
        let got = read(file.replace("\r\n", end).as_bytes(), Limits::default()).unwrap();
        assert_eq!((got.events.len(), got.report.events_missing()), (1, false));
    }
    // cut at any place but just after the last line, the file is not whole
    for at in 0..file.len() - 2 {
        let got = read(&file.as_bytes()[..at], Limits::default()).unwrap();
        assert!(got.report.events_missing(), "{:?}", &file[..at]);
    }
    let mixed = file.replace("UID:h\r\n", "UID:h\r");
    let got = read(mixed.as_bytes(), Limits::default()).unwrap();
    assert!(got.report.events_missing());
}

#[test]
fn an_end_or_length_that_cannot_be_read_is_never_no_length() {
    for wrong in [
        "DTEND:2026-03-02T10:00:00",
        "DTEND:garbage",
        "DURATION:2H",
        "DTEMD:20260302T100000Z",
        "DTEND;TZIE=Europe/Zurich:20260302T100000",
    ] {
        let got = parse(&HOUR.replace("DTEND:20260302T100000Z", wrong));
        assert!(unplaced(&got.events[0]), "{wrong}");
        // the same on a changed occurrence, with its series and alone
        let change = format!(
            "BEGIN:VEVENT\r\nUID:h\r\nRECURRENCE-ID:20260309T090000Z\r\nDTSTART:20260309T120000Z\r\n{wrong}\r\nEND:VEVENT\r\n"
        );
        let series = HOUR.replace("END:VEVENT", "RRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT");
        for file in [format!("{series}{change}"), change.clone()] {
            let got = parse(&file);
            assert_eq!(got.events.len(), 1);
            assert!(unplaced(&got.events[0]), "{file}");
        }
    }
    let both = parse(&HOUR.replace("END:VEVENT", "DURATION:PT6H\r\nEND:VEVENT"));
    assert_eq!(both.events[0]["duration"], "PT1H");
    assert_eq!(
        both.report.count("DURATION beside DTEND (DTEND is used)"),
        1
    );
}

#[test]
fn a_recurrence_id_outside_the_series_is_said() {
    let series = HOUR.replace("END:VEVENT", "RRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT");
    let change = |id: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:h\r\nRECURRENCE-ID:{id}\r\nDTSTART:20260310T120000Z\r\nEND:VEVENT\r\n"
        )
    };
    let kind = "RECURRENCE-ID outside the series (kept as an added occurrence)";
    let inside = parse(&format!("{series}{}", change("20260309T090000Z")));
    let outside = parse(&format!("{series}{}", change("20260310T090000Z")));
    assert_eq!(
        (inside.report.count(kind), outside.report.count(kind)),
        (0, 1)
    );
    let mut classes: Vec<_> = outside.report.entries.keys().map(|k| k.0.name()).collect();
    classes.dedup();
    assert_eq!(classes, ["changed", "no_place"]);
}

/// Central European time as Outlook writes it, with `summer` as the offset of the summer.
fn outlook(summer: &str) -> String {
    let part = |kind: &str, hour: u8, from: &str, to: &str, month: u8| {
        format!(
            "BEGIN:{kind}\r\nDTSTART:16010101T0{hour}0000\r\nTZOFFSETFROM:{from}\r\nTZOFFSETTO:{to}\r\n\
             RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH={month}\r\nEND:{kind}\r\n"
        )
    };
    format!(
        "BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n{}{}END:VTIMEZONE\r\n\
         BEGIN:VEVENT\r\nUID:o\r\nDTSTART;TZID=W. Europe Standard Time:20260413T090000\r\n\
         DTEND;TZID=W. Europe Standard Time:20260413T100000\r\nSUMMARY:o\r\nEND:VEVENT\r\n",
        part("STANDARD", 3, summer, "+0100", 10),
        part("DAYLIGHT", 2, "+0100", summer, 3),
    )
}

#[test]
fn a_windows_zone_name_is_mapped_unless_the_file_says_otherwise() {
    let got = parse(&outlook("+0200"));
    assert_eq!(got.events[0]["timeZone"], "Europe/Berlin");
    assert_eq!(starts(&got), ["2026-04-13T07:00:00Z o"]);
    assert!(!got.report.events_missing());
    assert!(unplaced(&parse(&outlook("+0300")).events[0]));
    let bare = parse(
        "BEGIN:VEVENT\r\nUID:r\r\nDTSTART;TZID=Romance Standard Time:20260302T090000\r\nEND:VEVENT\r\n",
    );
    assert_eq!(bare.events[0]["timeZone"], "Europe/Paris");
}

#[test]
fn what_says_nothing_of_time_leaves_no_doubt() {
    let components = [
        "PARTICIPANT",
        "VLOCATION",
        "VRESOURCE",
        "VALARM",
        "VTODO",
        "VJOURNAL",
        "X-OWN",
        "SOMETHING",
    ];
    let inside: String = components
        .iter()
        .map(|c| format!("BEGIN:{c}\r\nX-A:b\r\nEND:{c}\r\n\r\n"))
        .collect();
    let long = "x".repeat(300);
    let file = format!(
        "BEGIN:VCALENDAR\r\n\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20260302\r\n\
         DTEND;VALUE=DATE:20260302\r\nRRULE:FREQ=DAILY;COUNT=2;\r\nATTACH:{long}\r\n\
         DESCRIPTION:{long}\r\nX-LONG;A=b:{long}\r\n{inside}END:VEVENT\r\n\r\n\r\nEND:VCALENDAR\r\n"
    );
    let limits = Limits {
        line: 100,
        ..Limits::default()
    };
    let got = read(file.as_bytes(), limits).unwrap();
    let report = got.report.json();
    assert!(!report.to_string().contains("unreadable"), "{report}");
    assert!(!got.report.events_missing());
    assert!(!got.events[0].contains_key(UNREADABLE));
    assert_eq!(got.events[0]["duration"], "P1D");
    assert_eq!(starts(&got).len(), 2);
    let (known, other) = components.split_at(6);
    for c in known {
        assert_eq!(got.report.count(&format!("component {c}")), 1, "{c}");
    }
    // the other names are text of the file
    assert_eq!(got.report.count("component X- extension"), 1);
    assert_eq!(got.report.count("component other"), other.len() as u64 - 1);
    // a damaged one is still in doubt, as is an overlong line of time and an empty line in an event
    for damage in [
        "BEGIN:VALARM\r\nEND:VALARN\r\n",
        &format!("EXDATE:{long}\r\n"),
        "SUMMARY:a\r\n\r\n",
    ] {
        let file = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\n{damage}\
             X-B:c\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let got = read(file.as_bytes(), limits).unwrap();
        assert!(got.report.events_missing(), "{damage:?}");
    }
}

#[test]
fn many_changed_occurrences_are_joined_quickly() {
    let day = |n: i64| {
        let start: calz::jiff::civil::Date = "1990-01-01".parse().unwrap();
        let day = start.checked_add(calz::jiff::Span::new().days(n)).unwrap();
        day.strftime("%Y%m%d").to_string()
    };
    let mut events = format!(
        "BEGIN:VEVENT\r\nUID:m\r\nDTSTART:{}T090000Z\r\nRRULE:FREQ=DAILY;COUNT=14000\r\nEND:VEVENT\r\n",
        day(0)
    );
    for n in 0..9000 {
        events += &format!(
            "BEGIN:VEVENT\r\nUID:m\r\nRECURRENCE-ID:{0}T090000Z\r\nDTSTART:{0}T100000Z\r\nEND:VEVENT\r\n",
            day(n)
        );
    }
    let began = std::time::Instant::now();
    let got = parse(&events);
    let read = began.elapsed();
    assert_eq!(starts(&got).len(), 61);
    println!(
        "9,000 changes: read {read:?}, with expansion {:?}",
        began.elapsed()
    );
    assert_eq!(got.report.count("changed occurrence (RECURRENCE-ID)"), 9000);
}

#[test]
fn what_says_when_somebody_is_busy_and_is_not_read_leaves_doubt() {
    for (component, line) in [
        (
            "VFREEBUSY",
            "FREEBUSY;FBTYPE=BUSY:20260302T000000Z/20260303T000000Z",
        ),
        ("VAVAILABILITY", "BUSYTYPE:BUSY"),
    ] {
        let file = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:{component}\r\nUID:a\r\n{line}\r\nEND:{component}\r\nEND:VCALENDAR\r\n"
        );
        let got = read(file.as_bytes(), Limits::default()).unwrap();
        assert!(got.report.events_missing(), "{component}");
    }
}

/// Two yearly observances of central Europe; `summer` is the offset in summer.
fn europe(summer: &str) -> String {
    let part = |kind: &str, start: &str, from: &str, to: &str, month: u8| {
        format!(
            "BEGIN:{kind}\r\nDTSTART:{start}\r\nTZOFFSETFROM:{from}\r\nTZOFFSETTO:{to}\r\n\
             RRULE:FREQ=YEARLY;BYDAY=-1SU;BYMONTH={month}\r\nEND:{kind}\r\n"
        )
    };
    format!(
        "BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n{}{}END:VTIMEZONE\r\n",
        part("STANDARD", "16011028T030000", summer, "+0100", 10),
        part("DAYLIGHT", "16010325T020000", "+0100", summer, 3),
    )
}

#[test]
fn every_time_of_an_event_has_its_zone_checked() {
    let zone = "TZID=W. Europe Standard Time";
    for line in [
        format!("RRULE:FREQ=DAILY;COUNT=3\r\nEXDATE;{zone}:20260414T090000"),
        format!("RDATE;{zone}:20260415T090000"),
    ] {
        for (summer, checked) in [("+0200", true), ("+0300", false)] {
            let file = format!(
                "BEGIN:VCALENDAR\r\n{}BEGIN:VEVENT\r\nUID:a\r\n\
                 DTSTART;TZID=Europe/Berlin:20260413T090000\r\n\
                 DTEND;TZID=Europe/Berlin:20260413T100000\r\n{line}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                europe(summer)
            );
            let got = read(file.as_bytes(), Limits::default()).unwrap();
            let t = |s: &str| s.parse::<Timestamp>().unwrap();
            let span = (t("2026-04-10T00:00:00Z"), t("2026-04-20T00:00:00Z"));
            let got = expand(&got.events[0], span, &TimeZone::UTC);
            assert_eq!(got.unplaced.is_none(), checked, "{line} {summer}");
        }
    }
}

/// Many events of a zone with many observances: `cargo test --release -- --ignored a_large`.
#[test]
#[ignore = "a measurement"]
fn a_large_file_with_a_stated_zone_stays_small() {
    let part = "BEGIN:STANDARD\r\nDTSTART:20001029T030000\r\nTZOFFSETFROM:+0200\r\n\
                TZOFFSETTO:+0100\r\nEND:STANDARD\r\n";
    let mut file = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\n{}END:VTIMEZONE\r\n",
        part.repeat(16)
    );
    for i in 0..100_000 {
        file.push_str(&format!(
            "BEGIN:VEVENT\r\nUID:{i}\r\nDTSTART;TZID=W. Europe Standard Time:20260413T090000\r\n\
             DURATION:PT1H\r\nEND:VEVENT\r\n"
        ));
    }
    let got = read(file.as_bytes(), Limits::default()).unwrap();
    assert_eq!(got.events.len(), 100_000);
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    println!("{peak}");
}

#[test]
fn a_long_zone_name_is_not_read() {
    let event = |tzid: &str| {
        parse(&format!(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\n\
             EXDATE;TZID={tzid}:20260303T090000,20260304T090000,20260305T090000\r\nEND:VEVENT\r\n"
        ))
    };
    let long = event(&"z".repeat(100_000));
    assert_eq!(long.report.count("EXDATE value that is not read"), 3);
    assert!(unplaced(&long.events[0]));
    assert!(Value::Object(long.events[0].clone()).to_string().len() < 1000);
    assert_eq!(
        event(&"z".repeat(255))
            .report
            .count("EXDATE value that is not read"),
        0
    );
}

const WEEKLY: &str = "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\nRRULE:FREQ=WEEKLY;COUNT=3\r\n\
                      SUMMARY:s\r\nEND:VEVENT\r\n";

#[test]
fn a_change_without_a_readable_start_marks_its_series() {
    let change = "BEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID:20260309T090000Z\r\nDTSTART:2026-03-09\r\n\
                  STATUS:CANCELLED\r\nEND:VEVENT\r\n";
    for file in [format!("{WEEKLY}{change}"), format!("{change}{WEEKLY}")] {
        let got = parse(&file);
        assert_eq!(got.events.len(), 1);
        assert!(unplaced(&got.events[0]));
        assert!(got.report.events_missing());
    }
}

#[test]
fn a_change_without_a_readable_recurrence_id_is_no_series() {
    let long = format!("RECURRENCE-ID;X-A={}:20260309T090000Z", "x".repeat(300));
    let limits = Limits {
        line: 200,
        ..Limits::default()
    };
    for id in [
        "RECURRENCE-ID:garbage",
        "RECURRENCE-ID 20260309T090000Z",
        &long,
    ] {
        let change = format!(
            "BEGIN:VEVENT\r\nUID:a\r\n{id}\r\nSEQUENCE:9\r\nDTSTART:20260309T100000Z\r\nEND:VEVENT\r\n"
        );
        for events in [
            format!("{WEEKLY}{change}"),
            format!("{change}{WEEKLY}"),
            change.clone(),
        ] {
            let file = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
            let got = read(file.as_bytes(), limits).unwrap();
            let series = events.contains("RRULE");
            assert_eq!(got.events.len(), usize::from(series), "{id}");
            assert!(got.events.iter().all(unplaced), "{id}");
            assert!(got.report.events_missing(), "{id}");
        }
    }
}

#[test]
fn an_exception_in_utc_meets_the_skipped_hour() {
    // 02:30 does not exist in Zurich on 29 March: it is placed at 03:30, which is 01:30 UTC
    let series = "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Zurich:20260322T023000\r\n\
                  RRULE:FREQ=WEEKLY;COUNT=3\r\nSUMMARY:s\r\n";
    let out = parse(&format!(
        "{series}EXDATE:20260329T013000Z\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(
        starts(&out),
        ["2026-03-22T01:30:00Z s", "2026-04-05T00:30:00Z s"]
    );
    let moved = parse(&format!(
        "{series}END:VEVENT\r\nBEGIN:VEVENT\r\nUID:a\r\nRECURRENCE-ID:20260329T013000Z\r\n\
         DTSTART:20260330T120000Z\r\nSUMMARY:moved\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(
        starts(&moved),
        [
            "2026-03-22T01:30:00Z s",
            "2026-03-30T12:00:00Z moved",
            "2026-04-05T00:30:00Z s"
        ]
    );
    assert_eq!(
        moved
            .report
            .count("RECURRENCE-ID outside the series (kept as an added occurrence)"),
        0
    );
}

#[test]
fn a_definition_that_contradicts_a_zone_name_is_said() {
    let kind = "time zone definition that differs from the zone of its name (the zone is used)";
    let file = |summer: &str| {
        let zone = europe(summer).replace("W. Europe Standard Time", "Europe/Zurich");
        parse(&format!(
            "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Europe/Zurich:20260302T090000\r\nEND:VEVENT\r\n"
        ))
    };
    let wrong = file("+0800");
    assert_eq!(wrong.report.count(kind), 1);
    assert_eq!(wrong.events[0]["timeZone"], "Europe/Zurich");
    assert!(!unplaced(&wrong.events[0]));
    assert_eq!(file("+0200").report.count(kind), 0);
}

#[test]
fn the_report_holds_no_name_the_file_made_up() {
    let got = parse(concat!(
        "Geheimnis-a:1\r\nBEGIN:Geheimnis-b\r\nEND:Geheimnis-b\r\n",
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\nGeheimnis-c:1\r\nX-Geheimnis:1\r\n",
        "END:VEVENT\r\n",
    ));
    let report = got.report.json().to_string();
    assert!(
        !report.to_ascii_uppercase().contains("GEHEIMNIS"),
        "{report}"
    );
    let limits = Limits {
        line: 64,
        ..Limits::default()
    };
    let file = format!("BEGIN:VCALENDAR\r\nGeheimnis:{}\r\n", "x".repeat(100));
    let report = read(file.as_bytes(), limits).unwrap().report.json();
    assert!(
        !report
            .to_string()
            .to_ascii_uppercase()
            .contains("GEHEIMNIS")
    );
}

#[test]
fn a_change_whose_recurrence_id_passes_the_property_limit_is_no_series() {
    let limits = Limits {
        properties: 3,
        ..Limits::default()
    };
    let master = "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\n\
                  RRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\n";
    let change = "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260309T100000Z\r\nSEQUENCE:9\r\n\
                  RECURRENCE-ID:20260309T090000Z\r\nEND:VEVENT\r\n";
    for events in [
        format!("{master}{change}"),
        format!("{change}{master}"),
        change.to_owned(),
    ] {
        let file = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
        let got = read(file.as_bytes(), limits).unwrap();
        let series = events.contains("RRULE");
        assert_eq!(got.events.len(), usize::from(series));
        assert!(got.events.iter().all(unplaced));
        assert!(got.report.events_missing());
    }
}

#[test]
fn a_folded_overlong_recurrence_id_is_no_series() {
    let limits = Limits {
        line: 64,
        ..Limits::default()
    };
    let wrapped = format!("RECURRENCE-\r\n ID;X-A={}:20260309T090000Z", "x".repeat(36));
    let long = format!(
        "RECURRENCE-\r\n ID;X-A={}:20260309T090000Z",
        "x".repeat(100)
    );
    for id in [&wrapped, &long] {
        let change = format!(
            "BEGIN:VEVENT\r\nUID:a\r\n{id}\r\nSEQUENCE:9\r\nDTSTART:20260309T100000Z\r\nEND:VEVENT\r\n"
        );
        for events in [
            format!("{WEEKLY}{change}"),
            format!("{change}{WEEKLY}"),
            change.clone(),
        ] {
            let file = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
            let got = read(file.as_bytes(), limits).unwrap();
            let series = events.contains("RRULE");
            assert_eq!(got.events.len(), usize::from(series), "{id}");
            assert!(got.events.iter().all(unplaced), "{id}");
            assert!(got.report.events_missing(), "{id}");
        }
    }
}

#[test]
fn a_definition_with_x_lic_location_that_contradicts_its_zone_is_said() {
    let kind = "time zone definition that differs from the zone of its name (the zone is used)";
    let wrong = parse(concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Office\r\nX-LIC-LOCATION:Europe/Zurich\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0800\r\n",
        "TZOFFSETTO:+0800\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
        "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Office:20260302T090000\r\nEND:VEVENT\r\n",
    ));
    assert_eq!(wrong.report.count(kind), 1);
    assert_eq!(wrong.events[0]["timeZone"], "Europe/Zurich");
    assert!(!unplaced(&wrong.events[0]));

    let zone = europe("+0200").replace(
        "TZID:W. Europe Standard Time\r\n",
        "TZID:Office\r\nX-LIC-LOCATION:Europe/Zurich\r\n",
    );
    let right = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Office:20260302T090000\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(right.report.count(kind), 0);
    assert_eq!(right.events[0]["timeZone"], "Europe/Zurich");
    assert!(!unplaced(&right.events[0]));
}

#[test]
fn a_recurring_series_reports_a_zone_contradiction_in_a_later_year() {
    let kind = "time zone definition that differs from the zone of its name (the zone is used)";
    let zone = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20270110T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0100\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
    );
    let got = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=MONTHLY;COUNT=3\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(got.report.count(kind), 1);
    assert_eq!(got.events[0]["timeZone"], "Etc/UTC");
    assert!(!unplaced(&got.events[0]));

    let stays = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=DAILY;COUNT=2\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(stays.report.count(kind), 0);
}

#[test]
fn a_windows_zone_with_x_lic_location_still_checks_its_definition() {
    let before = outlook("+0300").replace(
        "TZID:W. Europe Standard Time\r\n",
        "X-LIC-LOCATION:Europe/Berlin\r\nTZID:W. Europe Standard Time\r\n",
    );
    let after = outlook("+0300").replace(
        "TZID:W. Europe Standard Time\r\n",
        "TZID:W. Europe Standard Time\r\nX-LIC-LOCATION:Europe/Berlin\r\n",
    );
    assert!(unplaced(&parse(&before).events[0]));
    assert!(unplaced(&parse(&after).events[0]));

    let good = outlook("+0200").replace(
        "TZID:W. Europe Standard Time\r\n",
        "X-LIC-LOCATION:Europe/Berlin\r\nTZID:W. Europe Standard Time\r\n",
    );
    assert_eq!(starts(&parse(&good)), ["2026-04-13T07:00:00Z o"]);
}

#[test]
fn a_sparse_recurring_series_reports_a_zone_contradiction_beyond_the_onset() {
    let kind = "time zone definition that differs from the zone of its name (the zone is used)";
    let zone = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20340110T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0100\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
    );
    let got = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=YEARLY;INTERVAL=6;COUNT=3\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(got.report.count(kind), 1);
    assert_eq!(got.events[0]["timeZone"], "Etc/UTC");
    assert!(!unplaced(&got.events[0]));

    let stays = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=YEARLY;INTERVAL=6;COUNT=2\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(stays.report.count(kind), 0);
}

#[test]
fn an_hourly_series_finishing_before_a_contradiction_gives_no_warning() {
    let differs = "time zone definition that differs from the zone of its name (the zone is used)";
    let unchecked = "time zone definition not compared for the whole series (the zone is used)";
    let zone = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20270110T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0100\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
    );
    let stays = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=HOURLY;COUNT=2\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(stays.report.count(differs), 0);
    assert_eq!(stays.report.count(unchecked), 0);

    let reaches = parse(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261231T233000\r\n\
         RRULE:FREQ=HOURLY;COUNT=2\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(reaches.report.count(differs), 1);
}

#[test]
fn a_change_whose_uid_passes_the_property_limit_still_marks_its_series() {
    let limits = Limits {
        properties: 3,
        ..Limits::default()
    };
    let master = "BEGIN:VEVENT\r\nUID:a\r\nDTSTART:20260302T090000Z\r\n\
                  RRULE:FREQ=WEEKLY;COUNT=3\r\nEND:VEVENT\r\n";
    let change = "BEGIN:VEVENT\r\nDTSTART:20260309T100000Z\r\nSUMMARY:moved\r\n\
                  SEQUENCE:9\r\nUID:a\r\nRECURRENCE-ID:20260309T090000Z\r\nEND:VEVENT\r\n";
    for events in [
        format!("{master}{change}"),
        format!("{change}{master}"),
        change.to_owned(),
    ] {
        let file = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
        let got = read(file.as_bytes(), limits).unwrap();
        let series = events.contains("RRULE");
        assert_eq!(got.events.len(), usize::from(series));
        assert!(got.events.iter().all(unplaced));
        assert!(got.report.events_missing());
    }

    let change_id_first = "BEGIN:VEVENT\r\nDTSTART:20260309T100000Z\r\n\
                           RECURRENCE-ID:20260309T090000Z\r\nSEQUENCE:9\r\nUID:a\r\nEND:VEVENT\r\n";
    for events in [
        format!("{master}{change_id_first}"),
        format!("{change_id_first}{master}"),
    ] {
        let file = format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n");
        let got = read(file.as_bytes(), limits).unwrap();
        assert_eq!(got.events.len(), 1);
        assert!(unplaced(&got.events[0]));
    }
}

#[test]
fn an_unbounded_series_says_when_its_zone_definition_was_not_compared() {
    let differs = "time zone definition that differs from the zone of its name (the zone is used)";
    let unchecked = "time zone definition not compared for the whole series (the zone is used)";
    let same_zone = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n",
    );
    let got = parse(&format!(
        "{same_zone}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=YEARLY\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(got.report.count(differs), 0);
    assert_eq!(got.report.count(unchecked), 1);

    let zone_2034 = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20340110T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0100\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
    );
    let got_2034 = parse(&format!(
        "{zone_2034}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=YEARLY\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(got_2034.report.count(differs), 1);
    assert_eq!(got_2034.report.count(unchecked), 0);

    let zone_2027 = concat!(
        "BEGIN:VTIMEZONE\r\nTZID:Etc/UTC\r\n",
        "BEGIN:STANDARD\r\nDTSTART:19700101T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0000\r\nEND:STANDARD\r\n",
        "BEGIN:DAYLIGHT\r\nDTSTART:20270110T000000\r\nTZOFFSETFROM:+0000\r\n",
        "TZOFFSETTO:+0100\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n",
    );
    let got_hourly = parse(&format!(
        "{zone_2027}BEGIN:VEVENT\r\nUID:a\r\nDTSTART;TZID=Etc/UTC:20261215T090000\r\n\
         RRULE:FREQ=HOURLY;BYMONTH=12;COUNT=2\r\nEND:VEVENT\r\n"
    ));
    assert_eq!(got_hourly.report.count(differs), 0);
    assert_eq!(got_hourly.report.count(unchecked), 1);
}

#[test]
fn a_change_with_an_overlong_uid_is_not_placed_as_a_standalone_occurrence() {
    let limits = Limits {
        line: 64,
        ..Limits::default()
    };
    let file = format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID;X-A={}:a\r\n\
         RECURRENCE-ID:20260309T090000Z\r\nDTSTART:20260309T100000Z\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        "x".repeat(80)
    );
    let got = read(file.as_bytes(), limits).unwrap();
    assert!(got.events.is_empty());
    assert!(got.report.events_missing());
}
