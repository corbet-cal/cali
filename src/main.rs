//! `cali`: what an .ics file holds and what of it does not come over. Writes to no server and no file.

use clap::Parser;
use serde_json::{Value, json};
use std::io::{BufReader, Write};
use std::path::PathBuf;

/// Read iCalendar files into JSCalendar events.
#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Say what is in the files and what is not carried over; no content of the files is shown.
    Report {
        #[arg(long)]
        json: bool,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Write the events, one JSCalendar object to a line; the report goes to standard error.
    Events {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

fn text(report: &Value) -> String {
    let mut out = String::new();
    for e in report.as_array().into_iter().flatten() {
        let lines: Vec<String> = e["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        let (class, kind) = (e["class"].as_str(), e["kind"].as_str());
        out += &format!(
            "  {}: {}: {} (lines {})\n",
            class.unwrap_or(""),
            kind.unwrap_or(""),
            e["count"],
            lines.join(", ")
        );
    }
    out
}

fn run(cli: Cli) -> std::io::Result<()> {
    let (files, events, as_json) = match cli.command {
        Command::Report { files, json } => (files, false, json),
        Command::Events { files } => (files, true, false),
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for path in files {
        let shown = path.display();
        let named = |e: std::io::Error| std::io::Error::new(e.kind(), format!("{shown}: {e}"));
        let file = std::fs::File::open(&path).map_err(named)?;
        let read = cali::read(BufReader::new(file), cali::Limits::default()).map_err(named)?;
        let report = read.report.json();
        if events {
            for event in &read.events {
                writeln!(out, "{}", Value::Object(event.clone()))?;
            }
            eprint!("{shown}: {} events\n{}", read.events.len(), text(&report));
        } else if as_json {
            let all =
                json!({"file": shown.to_string(), "events": read.events.len(), "report": report});
            writeln!(out, "{all}")?;
        } else {
            write!(
                out,
                "{shown}: {} events\n{}",
                read.events.len(),
                text(&report)
            )?;
        }
    }
    out.flush()
}

fn main() -> std::process::ExitCode {
    match run(Cli::parse()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cali: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
