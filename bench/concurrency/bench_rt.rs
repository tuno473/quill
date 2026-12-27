// Concurrency benchmark for the Quill runtime (C ABI).
// Links against runtime/quill_rt.c compiled as a plain C object and measures
// the same workloads with 1, 2, 4 and 8 threads.
//
// Usage: bench_rt <mode> <threads> <iters_per_thread>
//   mode: str | map | json | alloc | mixed
// Output: one TSV row (no header):
//   mode  threads  iters_per_thread  wall_ms  user_ms  sys_ms  maxrss_kb  iter_per_s  checksum

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::Instant;

#[repr(C)]
struct QStrHdr {
    rc: i64,
    len: i64,
    cap: i64,
}
#[repr(C)]
struct QUnit {
    _0: u8,
}
#[repr(C)]
struct QMapOpaque {
    _p: [u8; 0],
}
#[repr(C)]
struct QJsonOpaque {
    _p: [u8; 0],
}
#[repr(C)]
struct QArrOpaque {
    _p: [u8; 0],
}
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
type QStr = *mut QStrHdr;
type QMap = *mut QMapOpaque;
type QJson = *mut QJsonOpaque;
type QArr = *mut QArrOpaque;

extern "C" {
    fn q_str_new(data: *const u8, len: i64) -> QStr;
    fn q_str_release(s: QStr);
    fn q_str_concat(a: QStr, b: QStr) -> QStr;
    fn q_map_new(esz: i64, kkind: i32, vkind: i32) -> QMap;
    fn q_map_set_ii(m: QMap, key: i64, val: i64);
    fn q_map_get_ii(m: QMap, key: i64, out: *mut i64) -> bool;
    fn q_map_del_ii(m: QMap, key: i64) -> bool;
    fn q_map_set_raw(m: QMap, key: *const c_void, val: *const c_void);
    fn q_map_get_raw(m: QMap, key: *const c_void, out: *mut c_void) -> bool;
    fn q_map_release(m: QMap);
    fn q_json_parse(s: QStr) -> QJson;
    fn q_json_stringify(j: QJson, pretty: bool) -> QStr;
    fn q_json_release(j: QJson);
    fn q_json_nullv() -> QJson;
    fn q_arr_new(esz: i64, kind: i32) -> QArr;
    fn q_arr_push_raw(a: QArr, elem: *const c_void);
    fn q_arr_pop_raw(a: QArr, out: *mut c_void);
    fn q_arr_release(a: QArr);
    fn q_thread_spawn(f: extern "C" fn() -> QUnit) -> i64;
    fn q_thread_join(h: i64);
    fn getrusage(who: i32, usage: *mut Rusage) -> i32;
}

const QK_PLAIN: i32 = 0;
const QK_STR: i32 = 1;

const STR_LENS: [usize; 8] = [24, 40, 80, 120, 180, 240, 350, 480];
const JSON_DOC: &[u8] = br#"{"title":"quill concurrency benchmark","version":3,"active":true,"tags":["runtime","threads","pool"],"items":[{"id":1,"name":"alpha","score":12.5,"ok":true},{"id":2,"name":"beta","score":7.25,"ok":false},{"id":3,"name":"gamma","score":99.0,"ok":true},{"id":4,"name":"delta","score":0.5,"ok":true}],"meta":{"author":"bench","nested":{"k1":"v1","k2":"v2","k3":"v3"}}}"#;

static MODE: AtomicI32 = AtomicI32::new(0);
static ITERS: AtomicU64 = AtomicU64::new(0);
static READY: AtomicI32 = AtomicI32::new(0);
static GO: AtomicBool = AtomicBool::new(false);
static CHECK: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

fn make_buf() -> [u8; 512] {
    let mut b = [0u8; 512];
    let mut i = 0;
    while i < 512 {
        b[i] = b'a' + (i % 26) as u8;
        i += 1;
    }
    b
}

#[inline(always)]
fn str_payload(s: QStr) -> (i64, u8, u8) {
    unsafe {
        let len = (*s).len;
        let base = s as *const u8;
        let first = *base.add(std::mem::size_of::<QStrHdr>());
        let last = *base.add(std::mem::size_of::<QStrHdr>() + (len as usize) - 1);
        (len, first, last)
    }
}

fn work_str(buf: &[u8; 512], iters: u64, h: &mut u64) {
    unsafe {
        for _ in 0..iters {
            let a = q_str_new(buf.as_ptr(), STR_LENS[0] as i64);
            let b = q_str_new(buf.as_ptr().add(8), STR_LENS[1] as i64);
            let c = q_str_concat(a, b);
            let (l, f, e) = str_payload(c);
            *h = h.wrapping_mul(0x100000001b3).wrapping_add((l as u64) ^ (f as u64) ^ ((e as u64) << 8));
            q_str_release(c);
            q_str_release(a);
            q_str_release(b);
            for i in 2..STR_LENS.len() {
                let s = q_str_new(buf.as_ptr(), STR_LENS[i] as i64);
                let (l, f, e) = str_payload(s);
                *h = h.wrapping_mul(0x100000001b3).wrapping_add((l as u64) ^ (f as u64) ^ ((e as u64) << 8));
                q_str_release(s);
            }
        }
    }
}

fn work_map(buf: &[u8; 512], iters: u64, h: &mut u64) {
    unsafe {
        for it in 0..iters {
            // Integer map: create/insert/query/delete/release exercises q_map_pool.
            let m = q_map_new(8, QK_PLAIN, QK_PLAIN);
            let base = (it as i64).wrapping_mul(31);
            for k in 0..12i64 {
                q_map_set_ii(m, base + k, k * 7 + 1);
            }
            let mut acc: i64 = 0;
            for k in 0..12i64 {
                let mut out: i64 = 0;
                if q_map_get_ii(m, base + k, &mut out) {
                    acc = acc.wrapping_add(out);
                }
            }
            for k in 0..6i64 {
                q_map_del_ii(m, base + k);
            }
            q_map_release(m);
            *h = h.wrapping_mul(0x100000001b3).wrapping_add(acc as u64);

            // String-keyed map: create/release QStr keys and values.
            let sm = q_map_new(8, QK_STR, QK_STR);
            for k in 0..6usize {
                let kl = 8 + k * 5;
                let key = q_str_new(buf.as_ptr().add(k), kl as i64);
                let val = q_str_new(buf.as_ptr().add(64 + k), (kl + 3) as i64);
                let vp: *const c_void = (&val) as *const QStr as *const c_void;
                let kp: *const QStr = &key;
                q_map_set_raw(sm, kp as *const c_void, vp);
                q_str_release(key);
                q_str_release(val);
            }
            for k in 0..6usize {
                let kl = 8 + k * 5;
                let key = q_str_new(buf.as_ptr().add(k), kl as i64);
                let mut out: QStr = std::ptr::null_mut();
                let kp: *const QStr = &key;
                if q_map_get_raw(sm, kp as *const c_void, (&mut out) as *mut QStr as *mut c_void) {
                    *h = h.wrapping_mul(0x100000001b3).wrapping_add((*out).len as u64);
                }
                q_str_release(key);
            }
            q_map_release(sm);
        }
    }
}

fn work_json(buf: &[u8; 512], iters: u64, h: &mut u64) {
    let _ = buf;
    unsafe {
        for _ in 0..iters {
            let doc = q_str_new(JSON_DOC.as_ptr(), JSON_DOC.len() as i64);
            let j = q_json_parse(doc);
            q_str_release(doc);
            if j.is_null() {
                *h ^= 0xdead_beef;
                continue;
            }
            let out = q_json_stringify(j, false);
            let (l, f, e) = str_payload(out);
            *h = h.wrapping_mul(0x100000001b3).wrapping_add((l as u64) ^ (f as u64) ^ ((e as u64) << 8));
            q_str_release(out);
            q_json_release(j);
        }
    }
}

fn work_alloc(buf: &[u8; 512], iters: u64, h: &mut u64) {
    unsafe {
        for it in 0..iters {
            // Allocation churn across the QStr size classes, QJson nodes and QMap headers.
            for k in 0..8usize {
                let s = q_str_new(buf.as_ptr().add(k * 3), (STR_LENS[k] - k * 11) as i64);
                let (l, f, _) = str_payload(s);
                *h = h.wrapping_mul(0x100000001b3).wrapping_add((l as u64) ^ (f as u64));
                q_str_release(s);
            }
            for _ in 0..8 {
                let j = q_json_nullv();
                q_json_release(j);
            }
            if it & 3 == 0 {
                let a = q_arr_new(8, QK_STR);
                for k in 0..4usize {
                    let s = q_str_new(buf.as_ptr().add(k), (32 + k * 40) as i64);
                    let sp: *const c_void = (&s) as *const QStr as *const c_void;
                    q_arr_push_raw(a, sp);
                }
                for _ in 0..4usize {
                    let mut out: QStr = std::ptr::null_mut();
                    q_arr_pop_raw(a, (&mut out) as *mut QStr as *mut c_void);
                    q_str_release(out);
                }
                q_arr_release(a);
            }
        }
    }
}

fn work_mixed(buf: &[u8; 512], iters: u64, h: &mut u64) {
    let mut k = 0u64;
    while k < iters {
        let chunk = std::cmp::min(8, iters - k);
        work_str(buf, chunk, h);
        work_map(buf, chunk, h);
        work_alloc(buf, chunk, h);
        work_json(buf, 1, h);
        k += chunk;
    }
}

fn worker_body(idx: usize) {
    let iters = ITERS.load(Ordering::Relaxed);
    let mode = MODE.load(Ordering::Relaxed);
    let buf = make_buf();
    let mut h: u64 = 0xcbf29ce484222325;
    match mode {
        0 => work_str(&buf, iters, &mut h),
        1 => work_map(&buf, iters, &mut h),
        2 => work_json(&buf, iters, &mut h),
        3 => work_alloc(&buf, iters, &mut h),
        _ => work_mixed(&buf, iters, &mut h),
    }
    CHECK[idx].store(h, Ordering::Relaxed);
}

fn worker_thread(idx: usize) {
    READY.fetch_add(1, Ordering::Release);
    while !GO.load(Ordering::Acquire) {
        std::hint::spin_loop();
    }
    worker_body(idx);
}

macro_rules! wrappers {
    ($($name:ident => $idx:expr),*) => {
        $(extern "C" fn $name() -> QUnit { worker_thread($idx); QUnit { _0: 0 } })*
    };
}
wrappers!(run0 => 0, run1 => 1, run2 => 2, run3 => 3, run4 => 4, run5 => 5, run6 => 6, run7 => 7);

fn usage() -> ! {
    eprintln!("usage: bench_rt <str|map|json|alloc|mixed> <threads 1..8> <iters_per_thread>");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        usage();
    }
    let mode_name = args[1].as_str();
    let mode = match mode_name {
        "str" => 0,
        "map" => 1,
        "json" => 2,
        "alloc" => 3,
        "mixed" => 4,
        _ => usage(),
    };
    let threads: usize = args[2].parse().unwrap_or_else(|_| usage());
    let iters: u64 = args[3].parse().unwrap_or_else(|_| usage());
    if !(1..=8).contains(&threads) || iters == 0 {
        usage();
    }

    MODE.store(mode, Ordering::Relaxed);
    ITERS.store(iters, Ordering::Relaxed);
    for c in CHECK.iter() {
        c.store(0, Ordering::Relaxed);
    }
    READY.store(0, Ordering::Relaxed);
    GO.store(false, Ordering::Relaxed);

    let fns: [extern "C" fn() -> QUnit; 8] = [run0, run1, run2, run3, run4, run5, run6, run7];
    let mut handles = [0i64; 8];
    for i in 1..threads {
        let h = unsafe { q_thread_spawn(fns[i]) };
        if h <= 0 {
            eprintln!("failed to spawn thread {}", i);
            std::process::exit(1);
        }
        handles[i] = h;
    }
    // Wait until every spawned worker is parked at the start gate.
    while READY.load(Ordering::Acquire) < (threads as i32 - 1) {
        std::hint::spin_loop();
    }

    let mut before = Rusage {
        ru_utime: Timeval { tv_sec: 0, tv_usec: 0 },
        ru_stime: Timeval { tv_sec: 0, tv_usec: 0 },
        ru_maxrss: 0, ru_ixrss: 0, ru_idrss: 0, ru_isrss: 0,
        ru_minflt: 0, ru_majflt: 0, ru_nswap: 0,
        ru_inblock: 0, ru_oublock: 0, ru_msgsnd: 0, ru_msgrcv: 0,
        ru_nsignals: 0, ru_nvcsw: 0, ru_nivcsw: 0,
    };
    unsafe { getrusage(0, &mut before) };

    let start = Instant::now();
    GO.store(true, Ordering::Release);
    worker_body(0);
    for i in 1..threads {
        unsafe { q_thread_join(handles[i]) };
    }
    let wall = start.elapsed();

    let mut after = before_rusage_clone(&before);
    unsafe { getrusage(0, &mut after) };

    // Every worker runs the same deterministic work, so each must produce
    // the same checksum; report the common value plus an equality flag.
    let checksum = CHECK[0].load(Ordering::Relaxed);
    let mut workers_equal = 1u8;
    for i in 1..threads {
        if CHECK[i].load(Ordering::Relaxed) != checksum {
            workers_equal = 0;
        }
    }
    let user_us = (after.ru_utime.tv_sec - before.ru_utime.tv_sec) * 1_000_000
        + (after.ru_utime.tv_usec - before.ru_utime.tv_usec);
    let sys_us = (after.ru_stime.tv_sec - before.ru_stime.tv_sec) * 1_000_000
        + (after.ru_stime.tv_usec - before.ru_stime.tv_usec);
    let wall_s = wall.as_secs_f64();
    let total_iters = iters * threads as u64;
    let rate = (total_iters as f64) / wall_s.max(1e-9);
    println!(
        "{}\t{}\t{}\t{:.2}\t{:.2}\t{:.2}\t{}\t{:.1}\t{:016x}\t{}",
        mode_name,
        threads,
        iters,
        wall_s * 1000.0,
        user_us as f64 / 1000.0,
        sys_us as f64 / 1000.0,
        after.ru_maxrss,
        rate,
        checksum,
        workers_equal
    );
}

fn before_rusage_clone(r: &Rusage) -> Rusage {
    Rusage {
        ru_utime: Timeval { tv_sec: r.ru_utime.tv_sec, tv_usec: r.ru_utime.tv_usec },
        ru_stime: Timeval { tv_sec: r.ru_stime.tv_sec, tv_usec: r.ru_stime.tv_usec },
        ru_maxrss: r.ru_maxrss, ru_ixrss: r.ru_ixrss, ru_idrss: r.ru_idrss, ru_isrss: r.ru_isrss,
        ru_minflt: r.ru_minflt, ru_majflt: r.ru_majflt, ru_nswap: r.ru_nswap,
        ru_inblock: r.ru_inblock, ru_oublock: r.ru_oublock, ru_msgsnd: r.ru_msgsnd, ru_msgrcv: r.ru_msgrcv,
        ru_nsignals: r.ru_nsignals, ru_nvcsw: r.ru_nvcsw, ru_nivcsw: r.ru_nivcsw,
    }
}
