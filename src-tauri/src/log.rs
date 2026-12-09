//! Diagnostic log, off unless asked for.
//!
//! * `DISPLAYSWITCH_LOG=<file>` appends to that file. This is the way to get
//!   a log on Windows, where a release build has no console.
//! * `DISPLAYSWITCH_DEBUG=1` (or a debug build) writes to stderr.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

struct Log {
    started: Instant,
    file: Option<Mutex<File>>,
}

fn log() -> Option<&'static Log> {
    static LOG: OnceLock<Option<Log>> = OnceLock::new();
    LOG.get_or_init(|| {
        let file = std::env::var_os("DISPLAYSWITCH_LOG")
            .and_then(|path| OpenOptions::new().create(true).append(true).open(path).ok())
            .map(Mutex::new);
        let enabled = file.is_some() || cfg!(debug_assertions) || std::env::var_os("DISPLAYSWITCH_DEBUG").is_some();
        enabled.then(|| Log {
            started: Instant::now(),
            file,
        })
    })
    .as_ref()
}

pub fn enabled() -> bool {
    log().is_some()
}

pub fn write(message: Arguments) {
    let Some(log) = log() else {
        return;
    };
    // No brackets around the time: a pasted log whose lines start with "["
    // and end with "]" gets run together by Markdown renderers.
    let line = format!("{:>9.3}s  {message}", log.started.elapsed().as_secs_f64());
    match &log.file {
        Some(file) => {
            let mut file = file.lock().unwrap_or_else(|p| p.into_inner());
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
        None => eprintln!("displayswitch {line}"),
    }
}

/// Logs a line when diagnostics are on. The arguments are only formatted then.
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {
        $crate::log::write(format_args!($($arg)*))
    };
}
