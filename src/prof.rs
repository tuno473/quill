//! Opt-in compile-time phase profiling, enabled with `QUILL_TIME=1`.
//!
//! Output goes to stderr as `[quill-time] <phase> <milliseconds> ms` so it
//! never mixes with diagnostics or `--json` output on stdout.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

static STATE: AtomicU8 = AtomicU8::new(0);

/// True once `QUILL_TIME=1` is observed. The environment is read at most once.
pub fn enabled() -> bool {
    match STATE.load(Ordering::Relaxed) {
        0 => {
            let on = std::env::var_os("QUILL_TIME").is_some_and(|v| v == "1");
            STATE.store(if on { 1 } else { 2 }, Ordering::Relaxed);
            on
        }
        1 => true,
        _ => false,
    }
}

/// Print the elapsed time for `label` when profiling is enabled.
pub fn report(label: &str, start: Instant) {
    if enabled() {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[quill-time] {:<28} {:>9.3} ms", label, ms);
    }
}

/// Print the elapsed time for a per-file phase (`phase file`).
pub fn report_file(phase: &str, file: &str, start: Instant) {
    if enabled() {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        eprintln!("[quill-time] {:<12} {:<24} {:>9.3} ms", phase, file, ms);
    }
}

/// Print an integer counter (e.g. cache hits) when profiling is enabled.
pub fn report_count(label: &str, count: usize, total: usize) {
    if enabled() {
        eprintln!("[quill-time] {:<28} {:>9} / {} hit", label, count, total);
    }
}
