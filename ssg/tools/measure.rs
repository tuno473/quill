// Tiny measurement wrapper (Rust): runs a command and reports wall time,
// user/sys CPU time and peak RSS from getrusage(RUSAGE_CHILDREN).
// Build: rustc -O ssg/tools/measure.rs -o measure
use std::env;
use std::process::Command;
use std::time::Instant;

#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct Rusage {
    ru_utime: Timeval,
    ru_stime: Timeval,
    ru_maxrss: i64,
    ru_ixrss: i64,
    ru_idrss: i64,
    ru_isrss: i64,
    ru_minflt: i64,
    ru_majflt: i64,
    ru_nswap: i64,
    ru_inblock: i64,
    ru_oublock: i64,
    ru_msgsnd: i64,
    ru_msgrcv: i64,
    ru_nsignals: i64,
    ru_nvcsw: i64,
    ru_nivcsw: i64,
}

extern "C" {
    fn getrusage(who: i32, usage: *mut Rusage) -> i32;
}

const RUSAGE_CHILDREN: i32 = -1;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: measure <program> [args...]");
        std::process::exit(2);
    }
    let start = Instant::now();
    let status = match Command::new(&args[0]).args(&args[1..]).status() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("measure: cannot run '{}': {}", args[0], e);
            std::process::exit(127);
        }
    };
    let wall_ms = start.elapsed().as_millis();
    let mut ru = Rusage {
        ru_utime: Timeval { tv_sec: 0, tv_usec: 0 },
        ru_stime: Timeval { tv_sec: 0, tv_usec: 0 },
        ru_maxrss: 0,
        ru_ixrss: 0,
        ru_idrss: 0,
        ru_isrss: 0,
        ru_minflt: 0,
        ru_majflt: 0,
        ru_nswap: 0,
        ru_inblock: 0,
        ru_oublock: 0,
        ru_msgsnd: 0,
        ru_msgrcv: 0,
        ru_nsignals: 0,
        ru_nvcsw: 0,
        ru_nivcsw: 0,
    };
    let ok = unsafe { getrusage(RUSAGE_CHILDREN, &mut ru) } == 0;
    let user_ms = if ok { ru.ru_utime.tv_sec * 1000 + ru.ru_utime.tv_usec / 1000 } else { -1 };
    let sys_ms = if ok { ru.ru_stime.tv_sec * 1000 + ru.ru_stime.tv_usec / 1000 } else { -1 };
    let rss_kb = if ok { ru.ru_maxrss } else { -1 };
    let code = status.code().unwrap_or(-1);
    eprintln!("MEASURE wall_ms={} user_ms={} sys_ms={} maxrss_kb={} exit={}", wall_ms, user_ms, sys_ms, rss_kb, code);
    std::process::exit(code);
}
