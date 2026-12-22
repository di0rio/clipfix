//! Command line interface: clipfix scan | fix | watch.
use clap::{Parser, Subcommand};
use clipfix::error::Result;
use clipfix::fix::{self, Options};
use clipfix::refill::{self, refill};
use clipfix::scan::{find_clips, scan_file, Report};
use clipfix::watch::watch;
use std::path::PathBuf;
use std::process::ExitCode;
use std::{thread, time::Duration};

/// Find corrupted video samples in MP4 clips and cut or pad them out.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Report corrupted video samples
    Scan {
        /// Files or folders (folders are searched recursively)
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Machine-readable output
        #[arg(long)]
        json: bool,
    },
    /// Repair corrupted clips (inputs are never modified)
    Fix {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        opts: Options,
    },
    /// Fill the corrupted part from another recording of the same moment (e.g. the game's replay)
    Refill {
        clip: PathBuf,
        #[command(flatten)]
        opts: refill::Options,
    },
    /// Fix new clips as they appear in a folder
    Watch {
        dir: PathBuf,
        /// Seconds between polls
        #[arg(long, default_value_t = 10.0)]
        interval: f64,
        #[command(flatten)]
        opts: Options,
    },
}

fn fmt(t: Option<f64>) -> String {
    t.map_or("end".to_string(), |t| format!("{t:.2}s"))
}

fn print_report(r: &Report) {
    let path = r.path.display();
    if r.unsupported {
        println!("{path}: unsupported codec {:?}, skipped", r.codec);
        return;
    }
    println!(
        "{path}: {}, {} packets, {} corrupted",
        r.codec,
        r.samples.len(),
        r.bad_count()
    );
    for (a, b) in r.bad_ranges() {
        println!("  corrupted {} .. {}", fmt(Some(a)), fmt(Some(b)));
    }
    if r.bad_count() > 0 {
        for (a, b) in r.segments() {
            println!("  clean segment {} .. {}", fmt(Some(a)), fmt(b));
        }
    }
}

/// Exit code: 0 all clean, 1 corruption found, 2 error.
fn scan(paths: &[PathBuf], json: bool) -> Result<u8> {
    let (mut status, mut reports) = (0, Vec::new());
    for path in find_clips(paths)? {
        match scan_file(&path) {
            Ok(r) => {
                if !json {
                    print_report(&r);
                }
                if r.bad_count() > 0 && status == 0 {
                    status = 1;
                }
                reports.push(r);
            }
            Err(e) => {
                eprintln!("{}: error: {e}", path.display());
                status = 2;
            }
        }
    }
    if json {
        let items: Vec<String> = reports.iter().map(Report::to_json).collect();
        println!("[\n{}\n]", items.join(",\n"));
    }
    Ok(status)
}

fn main() -> ExitCode {
    let result = match Cli::parse().cmd {
        Cmd::Scan { paths, json } => scan(&paths, json),
        Cmd::Fix { paths, opts } => find_clips(&paths).map(|clips| {
            let results: Vec<bool> = clips.iter().map(|p| fix::run(p, &opts)).collect();
            if results.contains(&false) {
                2
            } else {
                0
            }
        }),
        Cmd::Refill { clip, opts } => refill(&clip, &opts).map(|line| {
            println!("{line}");
            0
        }),
        Cmd::Watch {
            dir,
            interval,
            opts,
        } => {
            println!(
                "watching {} every {interval}s (Ctrl+C to stop)",
                dir.display()
            );
            watch(&dir, &opts, || {
                thread::sleep(Duration::from_secs_f64(interval));
                true
            })
            .map(|_| 0)
        }
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
