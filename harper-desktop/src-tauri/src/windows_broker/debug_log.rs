//! Diagnostic log for the highlighter, for machines we cannot see.
//!
//! "It doesn't work in Word on my other PC" is undiagnosable from here; this log records every
//! decision the UIA pipeline makes (which app is focused, whether it is an enabled integration,
//! whether its focused element carries text, how much was read, how many lints came out, which
//! path applied a suggestion) so the user can open the file from the tray and paste it. Callers
//! log *transitions* rather than every 100ms poll, which keeps the file small enough to read.

use std::fs::File;
use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

use crate::config::Config;

static LOG: Mutex<Option<(File, Instant)>> = Mutex::new(None);

/// Creates (truncating) the log file. Called once when the UIA reader starts.
pub fn init() {
    let Some(path) = Config::debug_log_path() else {
        return;
    };

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    match File::create(&path) {
        Ok(file) => {
            if let Ok(mut slot) = LOG.lock() {
                *slot = Some((file, Instant::now()));
            }
            log(&format!(
                "harper highlighter {} started; log at {}",
                env!("CARGO_PKG_VERSION"),
                path.display()
            ));
        }
        Err(error) => tracing::error!("unable to create the debug log: {error}"),
    }
}

/// Appends one timestamped line (seconds since the highlighter started) and flushes immediately,
/// so the log is complete even if the process dies right after.
pub fn log(line: &str) {
    let Ok(mut slot) = LOG.lock() else {
        return;
    };
    let Some((file, started)) = slot.as_mut() else {
        return;
    };

    let elapsed = started.elapsed();
    let _ = writeln!(file, "[{:>8.1}s] {line}", elapsed.as_secs_f64());
    let _ = file.flush();
}
