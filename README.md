# cali: read `.ics` files

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

`cali` reads iCalendar files (`.ics`, [RFC 5545](https://www.rfc-editor.org/rfc/rfc5545)),
such as the export of a calendar, into
[JSCalendar](https://www.rfc-editor.org/rfc/rfc8984) events, and says what did
not come over. It only reads: no file and no server is written.

## Install

```
cargo install --locked --git https://git.corbet.ch/corbet-cal/cali.git
```

## Use

```
cali report holiday.ics          # what is in it and what is not carried over
cali report --json holiday.ics   # the same for a program
cali events holiday.ics          # the events, one JSON object to a line
```

The report shows kinds, counts and line numbers, never the content of the file.
To ask questions about such a file (free times, hours), use `calc`, which takes
`.ics` files as sources.

As a library: `cali::read(reader, cali::Limits::default())`.

## The report

| Class | Meaning |
|---|---|
| `not_carried` | something of the file is not in the events (alarms, tasks, attachments, extensions, components that say nothing of busy time, overlong lines that say nothing of time) |
| `changed` | carried, but not as the file states it (a made-up `UID`, replaced bytes, an occurrence without its series, a `RECURRENCE-ID` outside its series, a Windows zone name, an all-day `DTEND` equal to `DTSTART`, a `;` at the end of a rule, an empty line between components) |
| `unreadable` | damaged or not understood, or an entry that only states busy times (`VFREEBUSY`, `VAVAILABILITY`): a time may be wrong or missing |
| `no_place` | in the events, but the family's `CalendarEvent` cannot hold it |

An event with a time, end or length that cannot be read is marked, so that it is
never taken for an event of no length. When the file itself is not whole (cut
off, a component not closed, a broken line or an empty one within an event, line ends of different
kinds) events may be missing altogether.

## What to expect

- A time zone is mapped only when the file names it in a way that is certain.
  Other names are reported, and the event is carried but not placed in time.
- Windows zone names, as Outlook writes them (`W. Europe Standard Time`), are
  read as IANA zones by the table of the Unicode CLDR (territory `001`; see
  [calz](https://git.corbet.ch/corbet-cal/calz)). When the file's own
  `VTIMEZONE` of that name gives other offsets in the span asked, or states
  them in a way that is not understood, the event is not placed.
- Alarms, tasks, journal entries, attachments and unknown properties are not
  carried over; each is counted.
- A file is not trusted: line length, nesting and counts are bounded.

## Licence

LGPL-3.0-only WITH LGPL-3.0-linking-exception; see [LICENSE.md](LICENSE.md).
