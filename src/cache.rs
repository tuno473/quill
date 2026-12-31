//! Private user-level object cache for incremental builds.
//!
//! Entries are keyed by a SHA-256 of everything that determines the object
//! bytes: compiler identity/version, flags, embedded runtime header, and the
//! generated translation unit. The cache lives outside project directories and
//! is only used when its directory is owned by the current user and not
//! accessible by group/other. Any validation failure simply disables the cache
//! (the build recompiles normally); it never changes diagnostics or output.

use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_ENTRIES: usize = 512;
const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const TMP_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

pub struct UserCache {
    dir: PathBuf,
}

impl UserCache {
    /// Open (creating if needed) the private per-user cache directory.
    pub fn open() -> Option<UserCache> {
        UserCache::open_at(&cache_base_dir()?)
    }

    fn open_at(base: &Path) -> Option<UserCache> {
        if fs::create_dir_all(base).is_err() {
            return None;
        }
        let real = fs::canonicalize(base).ok()?;
        validate_ancestors(&real)?;
        let quill = create_private_dir(&real, "quill")?;
        let dir = create_private_dir(&quill, "cc-v1")?;
        prune_cache(&dir);
        Some(UserCache { dir })
    }

    /// Copy a cached object into `dst` (a fresh file in the private build dir).
    pub fn get(&self, key: &str, dst: &Path) -> bool {
        let path = self.entry_path(key);
        let mut file = match open_entry_nofollow(&path) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(_) => return false,
        };
        if !meta.is_file() || !owned_private(&meta) || !single_link(&meta) || meta.len() > MAX_ENTRY_BYTES {
            return false;
        }
        let mut bytes = Vec::new();
        if (&mut file).take(MAX_ENTRY_BYTES + 1).read_to_end(&mut bytes).is_err() {
            return false;
        }
        if bytes.len() as u64 > MAX_ENTRY_BYTES {
            return false;
        }
        write_private(dst, &bytes).is_ok()
    }

    /// Store the compiled object under `key`, atomically via a private temp.
    pub fn put(&self, key: &str, src: &Path) {
        let Ok(bytes) = fs::read(src) else {
            return;
        };
        let dst = self.entry_path(key);
        if fs::symlink_metadata(&dst).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return;
        }
        for _ in 0..16 {
            let tmp = self.dir.join(format!(
                ".tmp.{}.{}.{}",
                key,
                std::process::id(),
                temp_suffix()
            ));
            match write_private(&tmp, &bytes) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return,
            }
            if fs::rename(&tmp, &dst).is_ok() {
                return;
            }
            let _ = fs::remove_file(&tmp);
            return;
        }
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}.o", key))
    }
}

fn temp_suffix() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = fs::File::open("/dev/urandom") {
        if f.read_exact(&mut b).is_ok() {
            use std::fmt::Write as _;
            let mut s = String::with_capacity(32);
            for x in b {
                let _ = write!(&mut s, "{:02x}", x);
            }
            return s;
        }
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    let mut h = Sha256::new();
    h.update(&now.to_le_bytes());
    h.update(&pid.to_le_bytes());
    h.update(&c.to_le_bytes());
    h.hex()
}

fn open_entry_nofollow(path: &Path) -> std::io::Result<fs::File> {
    // Defense in depth for Unix targets where O_NOFOLLOW has no known value.
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "refusing symlink cache entry",
        ));
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
    }
    opts.open(path)
}

#[cfg(all(unix, target_os = "linux"))]
pub(crate) const O_NOFOLLOW: i32 = 0o400000;
#[cfg(all(unix, target_os = "linux"))]
pub(crate) const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(unix, target_os = "linux"))]
pub(crate) const O_CLOEXEC: i32 = 0o2000000;
#[cfg(all(unix, any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")))]
pub(crate) const O_NOFOLLOW: i32 = 0x0100;
#[cfg(all(unix, any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")))]
pub(crate) const O_NONBLOCK: i32 = 0x0004;
#[cfg(all(unix, any(target_os = "macos", target_os = "ios")))]
pub(crate) const O_CLOEXEC: i32 = 0x1000000;
#[cfg(all(unix, target_os = "freebsd"))]
pub(crate) const O_CLOEXEC: i32 = 0x100000;
#[cfg(all(unix, target_os = "openbsd"))]
pub(crate) const O_CLOEXEC: i32 = 0x10000;
#[cfg(all(unix, target_os = "netbsd"))]
pub(crate) const O_CLOEXEC: i32 = 0x400000;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))))]
pub(crate) const O_NOFOLLOW: i32 = 0;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))))]
pub(crate) const O_NONBLOCK: i32 = 0;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))))]
pub(crate) const O_CLOEXEC: i32 = 0;

fn prune_cache(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut objects: Vec<(std::time::SystemTime, PathBuf, u64)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(name_s) = name.to_str() else {
            continue;
        };
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if name_s.starts_with(".tmp.") {
            if let Ok(mtime) = meta.modified() {
                if now.duration_since(mtime).map(|d| d > TMP_MAX_AGE).unwrap_or(false) {
                    let _ = fs::remove_file(&path);
                }
            }
            continue;
        }
        if !name_s.ends_with(".o") || !owned_by_me(&meta) {
            continue;
        }
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        objects.push((mtime, path, meta.len()));
    }
    objects.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut total_bytes: u64 = objects.iter().map(|(_, _, s)| *s).sum();
    let mut count = objects.len();
    let mut idx = 0;
    while (count > MAX_ENTRIES || total_bytes > MAX_TOTAL_BYTES) && idx < objects.len() {
        let (_, path, size) = &objects[idx];
        if fs::remove_file(path).is_ok() {
            count -= 1;
            total_bytes = total_bytes.saturating_sub(*size);
        }
        idx += 1;
    }
}

fn cache_base_dir() -> Option<PathBuf> {
    if let Some(x) = env::var_os("XDG_CACHE_HOME") {
        let p = PathBuf::from(x);
        return if p.is_absolute() { Some(p) } else { None };
    }
    #[cfg(windows)]
    {
        return env::var_os("LOCALAPPDATA").map(PathBuf::from);
    }
    #[cfg(not(windows))]
    {
        env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache"))
    }
}

#[cfg(unix)]
fn validate_ancestors(real: &Path) -> Option<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let me = unsafe { geteuid() };
    let mut cur: Option<&Path> = Some(real);
    while let Some(p) = cur {
        let meta = fs::metadata(p).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let mode = meta.permissions().mode();
        if mode & 0o022 != 0 && mode & 0o1000 == 0 {
            return None;
        }
        let uid = meta.uid();
        if uid != 0 && uid != me {
            return None;
        }
        cur = p.parent();
    }
    Some(())
}

#[cfg(not(unix))]
fn validate_ancestors(_real: &Path) -> Option<()> {
    Some(())
}

fn create_private_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    let path = parent.join(name);
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    match b.create(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return None,
    }
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let me = unsafe { geteuid() };
        if meta.uid() != me {
            return None;
        }
        if meta.permissions().mode() & 0o077 != 0 {
            // We own it and it is not a symlink; tighten it before using it.
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).ok()?;
            let meta2 = fs::symlink_metadata(&path).ok()?;
            if meta2.file_type().is_symlink()
                || !meta2.is_dir()
                || meta2.uid() != me
                || meta2.permissions().mode() & 0o077 != 0
            {
                return None;
            }
        }
    }
    Some(path)
}

#[cfg(unix)]
fn owned_private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    meta.uid() == unsafe { geteuid() } && meta.permissions().mode() & 0o777 == 0o600
}

#[cfg(not(unix))]
fn owned_private(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn single_link(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1
}

#[cfg(not(unix))]
fn single_link(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn owned_by_me(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == unsafe { geteuid() }
}

#[cfg(not(unix))]
fn owned_by_me(_meta: &fs::Metadata) -> bool {
    true
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    }
    f.write_all(bytes)
}

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
}

/// Identify the compiler for cache keys. Includes the version banner so a
/// compiler upgrade invalidates cached objects even behind a wrapper path.
pub fn compiler_identity(cc: &str) -> String {
    let version = Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            s
        })
        .unwrap_or_default();
    format!("{}\n{}", cc, version)
}

pub fn hash_parts(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update(&[0]);
    }
    h.hex()
}

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    len: usize,
    total: u64,
}

impl Sha256 {
    fn new() -> Self {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            len: 0,
            total: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.len > 0 {
            let take = (64 - self.len).min(data.len());
            self.buf[self.len..self.len + take].copy_from_slice(&data[..take]);
            self.len += take;
            data = &data[take..];
            if self.len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        let add = |x: u32, y: u32| x.wrapping_add(y);
        self.state[0] = add(self.state[0], a);
        self.state[1] = add(self.state[1], b);
        self.state[2] = add(self.state[2], c);
        self.state[3] = add(self.state[3], d);
        self.state[4] = add(self.state[4], e);
        self.state[5] = add(self.state[5], f);
        self.state[6] = add(self.state[6], g);
        self.state[7] = add(self.state[7], h);
    }

    fn hex(mut self) -> String {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.len != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(out, "{:08x}", word);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    fn temp_base(tag: &str) -> PathBuf {
        let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!(
            "quill-cache-test-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir(&p).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        p
    }

    #[test]
    #[cfg(unix)]
    fn cache_roundtrip_private_and_rejects_tampering() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("roundtrip");
        let cache = UserCache::open_at(&base).expect("private base accepted");
        let dir_mode = fs::metadata(&cache.dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let src = base.join("src.o");
        fs::write(&src, b"object-bytes").unwrap();
        cache.put("abc123", &src);
        let entry = cache.entry_path("abc123");
        assert_eq!(fs::metadata(&entry).unwrap().permissions().mode() & 0o777, 0o600);

        let dst = base.join("dst.o");
        assert!(cache.get("abc123", &dst));
        assert_eq!(fs::read(&dst).unwrap(), b"object-bytes");
        assert_eq!(fs::metadata(&dst).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!cache.get("missing", &base.join("missing.o")));

        // A hard-linked entry is rejected even though it is private and regular.
        let extra = base.join("extra-link");
        fs::hard_link(&entry, &extra).unwrap();
        assert!(!cache.get("abc123", &base.join("dst-nlink.o")));
        fs::remove_file(&extra).unwrap();
        assert!(cache.get("abc123", &base.join("dst-ok.o")));

        // Loose permissions on an entry are rejected instead of loaded.
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!cache.get("abc123", &base.join("dst2.o")));

        // A symlink planted at the entry or destination is never followed.
        let victim = base.join("victim");
        fs::write(&victim, b"keep").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
        let link_entry = cache.entry_path("linked");
        std::os::unix::fs::symlink(&victim, &link_entry).unwrap();
        cache.put("linked", &src);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(!cache.get("linked", &base.join("dst3.o")));
        let link_dst = base.join("link-dst");
        std::os::unix::fs::symlink(&victim, &link_dst).unwrap();
        assert!(!cache.get("abc123", &link_dst));
        assert_eq!(fs::read(&victim).unwrap(), b"keep");

        // A planted FIFO must not block the build's cache lookup.
        let fifo = cache.entry_path("fifo");
        assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let dst = base.join("dst-fifo.o");
        let (tx, rx) = std::sync::mpsc::channel();
        let c = UserCache { dir: cache.dir.clone() };
        std::thread::spawn(move || {
            let ok = c.get("fifo", &dst);
            let _ = tx.send(ok);
        });
        assert!(!rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("cache.get blocked on FIFO"));

        fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    fn set_mtime(path: &Path, time: std::time::SystemTime) {
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(time).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn cache_prunes_stale_temps_and_excess_entries() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("prune");
        let cache = UserCache::open_at(&base).expect("private base accepted");
        let dir = cache.dir.clone();
        let now = std::time::SystemTime::now();
        let old = now - std::time::Duration::from_secs(26 * 3600);

        let stale_tmp = dir.join(".tmp.stale");
        fs::write(&stale_tmp, b"x").unwrap();
        fs::set_permissions(&stale_tmp, fs::Permissions::from_mode(0o600)).unwrap();
        set_mtime(&stale_tmp, old);
        let recent_tmp = dir.join(".tmp.recent");
        fs::write(&recent_tmp, b"x").unwrap();
        fs::set_permissions(&recent_tmp, fs::Permissions::from_mode(0o600)).unwrap();

        for i in 0..520u64 {
            let p = dir.join(format!("entry-{}.o", i));
            fs::write(&p, b"x").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
            set_mtime(&p, old - std::time::Duration::from_secs(i));
        }
        let recent = dir.join("entry-recent.o");
        fs::write(&recent, b"y").unwrap();
        fs::set_permissions(&recent, fs::Permissions::from_mode(0o600)).unwrap();

        let active = UserCache::open_at(&base).expect("reopen");
        assert!(!stale_tmp.exists());
        assert!(recent_tmp.exists());
        assert!(recent.exists());
        let count = fs::read_dir(&active.dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".o"))
            .count();
        assert!(count <= MAX_ENTRIES, "pruned entry count {}", count);

        // Total size cap: three old sparse 100 MiB objects exceed 256 MiB.
        for i in 0..3u64 {
            let p = dir.join(format!("big-{}.o", i));
            let f = fs::File::create(&p).unwrap();
            f.set_len(100 * 1024 * 1024).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
            drop(f);
            set_mtime(&p, now - std::time::Duration::from_secs(3600 + i));
        }
        let active = UserCache::open_at(&base).expect("reopen after big entries");
        let mut total = 0u64;
        let mut count = 0usize;
        for ent in fs::read_dir(&active.dir).unwrap().flatten() {
            let name = ent.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".o") {
                count += 1;
                total += ent.metadata().unwrap().len();
            }
        }
        assert!(count <= MAX_ENTRIES, "entry count {}", count);
        assert!(total <= MAX_TOTAL_BYTES, "total bytes {}", total);

        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn cache_rejects_writable_ancestor_and_symlinked_subdir() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("writable");
        let inner = base.join("inner");
        fs::create_dir(&inner).unwrap();
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(UserCache::open_at(&inner).is_none());
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o700)).unwrap();

        let target = base.join("target");
        fs::create_dir(&target).unwrap();
        let linked = base.join("linked");
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        assert!(UserCache::open_at(&linked).is_some());
        // A symlink named `quill` inside the base is refused.
        std::os::unix::fs::symlink(&target, base.join("quill")).unwrap();
        assert!(UserCache::open_at(&base).is_none());

        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            hash_parts(&[b"abc"]),
            "dc1114cd074914bd872cc1f9a23ec910ea2203bc79779ab2e17da25782a624fc"
        );
        assert_eq!(
            hash_parts(&[b""]),
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"
        );
        // 100-byte input exercises multiple blocks and the padding boundary.
        let long = "a".repeat(100);
        assert_eq!(
            hash_parts(&[long.as_bytes()]),
            "120202ee6e6693c99359a0d1a4b9fe1c3d8c0c7303b2152e1cdd4f6e1d68bf6b"
        );
        assert_eq!(
            hash_parts(&[b"ab", b"c"]),
            hash_parts(&[b"ab\0c"])
        );
    }
}
