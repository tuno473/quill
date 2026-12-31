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
use std::time::{Duration, SystemTime};

const MAX_ENTRIES: usize = 512;
const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const TMP_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const ENTRY_MAGIC: &[u8; 8] = b"QLCACH01";
const ENTRY_HEADER: usize = ENTRY_MAGIC.len() + 32;

#[derive(Clone, Copy)]
struct Limits {
    max_entries: usize,
    max_total_bytes: u64,
    max_entry_bytes: u64,
    tmp_max_age: Duration,
}

impl Limits {
    const DEFAULT: Limits = Limits {
        max_entries: MAX_ENTRIES,
        max_total_bytes: MAX_TOTAL_BYTES,
        max_entry_bytes: MAX_ENTRY_BYTES,
        tmp_max_age: TMP_MAX_AGE,
    };
}

pub struct UserCache {
    dir: PathBuf,
    limits: Limits,
}

impl UserCache {
    /// Open (creating if needed) the private per-user cache directory.
    pub fn open() -> Option<UserCache> {
        UserCache::open_at_with_limits(&cache_base_dir()?, Limits::DEFAULT)
    }

    #[cfg(test)]
    fn open_at(base: &Path) -> Option<UserCache> {
        UserCache::open_at_with_limits(base, Limits::DEFAULT)
    }

    fn open_at_with_limits(base: &Path, limits: Limits) -> Option<UserCache> {
        if fs::create_dir_all(base).is_err() {
            return None;
        }
        let real = fs::canonicalize(base).ok()?;
        validate_ancestors(&real)?;
        let quill = create_private_dir(&real, "quill")?;
        let dir = create_private_dir(&quill, "cc-v1")?;
        let _lock = acquire_cache_lock(&dir)?;
        prune_cache_locked(&dir, &limits, None);
        Some(UserCache { dir, limits })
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
        let max_stored = self
            .limits
            .max_entry_bytes
            .saturating_add(ENTRY_HEADER as u64);
        if !meta.is_file()
            || !owned_private(&meta)
            || !single_link(&meta)
            || meta.len() > max_stored
        {
            return false;
        }
        let mut bytes = Vec::new();
        if (&mut file)
            .take(max_stored.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            return false;
        }
        if bytes.is_empty()
            || bytes.len() as u64 > max_stored
            || bytes.len() as u64 != meta.len()
        {
            return false;
        }
        let Some(payload) = unseal_entry(&bytes) else {
            return false;
        };
        write_private(dst, payload).is_ok()
    }

    /// Store the compiled object under `key`, atomically via a private temp.
    pub fn put(&self, key: &str, src: &Path) {
        let bytes = match read_limited_source(src, self.limits.max_entry_bytes) {
            Some(b) => b,
            None => return,
        };
        // Seal every entry with its digest so truncated or corrupted objects
        // are rejected as cache misses instead of reaching the linker.
        let stored = seal_entry(&bytes);
        let dst = self.entry_path(key);
        // Serialize quota accounting, pruning and insertion across threads
        // and processes sharing this cache directory.
        let Some(_lock) = acquire_cache_lock(&self.dir) else {
            return;
        };
        match fs::symlink_metadata(&dst) {
            Ok(m) if m.file_type().is_symlink() => return,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return,
        }
        let entries = scan_cache_entries(&self.dir, &self.limits);
        let existing_size = entries
            .iter()
            .find(|(_, p, _)| p == &dst)
            .map(|(_, _, s)| *s);
        let old_present = existing_size.is_some();
        let mut count = entries.len();
        let mut total: u64 = entries.iter().map(|(_, _, s)| *s).sum();
        let mut new_total = total
            .saturating_sub(existing_size.unwrap_or(0))
            .saturating_add(stored.len() as u64);
        let mut new_count = count - usize::from(old_present) + 1;
        if new_count > self.limits.max_entries || new_total > self.limits.max_total_bytes {
            if self.limits.max_entries == 0 || stored.len() as u64 > self.limits.max_total_bytes {
                return;
            }
            let mut idx = 0;
            while (new_count > self.limits.max_entries || new_total > self.limits.max_total_bytes)
                && idx < entries.len()
            {
                let (_, path, size) = &entries[idx];
                idx += 1;
                if path == &dst {
                    continue;
                }
                if fs::remove_file(path).is_ok() {
                    count -= 1;
                    total = total.saturating_sub(*size);
                    new_count = count - usize::from(old_present) + 1;
                    new_total = total
                        .saturating_sub(existing_size.unwrap_or(0))
                        .saturating_add(stored.len() as u64);
                }
            }
            if new_count > self.limits.max_entries || new_total > self.limits.max_total_bytes {
                return;
            }
        }
        for _ in 0..16 {
            let tmp = self.dir.join(format!(
                ".tmp.{}.{}.{}",
                key,
                std::process::id(),
                temp_suffix()
            ));
            match write_private(&tmp, &stored) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return,
            }
            if fs::rename(&tmp, &dst).is_ok() {
                // Re-check after insertion; never evict the key just written.
                let entries = scan_cache_entries(&self.dir, &self.limits);
                let mut count = entries.len();
                let mut total: u64 = entries.iter().map(|(_, _, s)| *s).sum();
                for (_, path, size) in &entries {
                    if count <= self.limits.max_entries && total <= self.limits.max_total_bytes {
                        break;
                    }
                    if path == &dst {
                        continue;
                    }
                    if fs::remove_file(path).is_ok() {
                        count -= 1;
                        total = total.saturating_sub(*size);
                    }
                }
                if count > self.limits.max_entries || total > self.limits.max_total_bytes {
                    let _ = fs::remove_file(&dst);
                }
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

fn seal_entry(payload: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(payload);
    let digest = h.bytes();
    let mut out = Vec::with_capacity(ENTRY_HEADER + payload.len());
    out.extend_from_slice(ENTRY_MAGIC);
    out.extend_from_slice(&digest);
    out.extend_from_slice(payload);
    out
}

fn unseal_entry(stored: &[u8]) -> Option<&[u8]> {
    if stored.len() <= ENTRY_HEADER || !stored.starts_with(ENTRY_MAGIC) {
        return None;
    }
    let payload = &stored[ENTRY_HEADER..];
    let mut h = Sha256::new();
    h.update(payload);
    if &h.bytes()[..] != &stored[ENTRY_MAGIC.len()..ENTRY_HEADER] {
        return None;
    }
    Some(payload)
}

fn read_limited_source(src: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let md = fs::symlink_metadata(src).ok()?;
    if md.file_type().is_symlink() || !md.is_file() || md.len() > max_bytes {
        return None;
    }
    let file = open_entry_nofollow(src).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    (&file).take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() as u64 > max_bytes || bytes.len() as u64 != meta.len() {
        return None;
    }
    Some(bytes)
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
#[cfg(all(unix, target_os = "linux"))]
pub(crate) const O_DIRECTORY: i32 = 0o200000;
#[cfg(all(unix, any(target_os = "macos", target_os = "ios")))]
pub(crate) const O_DIRECTORY: i32 = 0x00100000;
#[cfg(all(unix, any(target_os = "freebsd", target_os = "openbsd")))]
pub(crate) const O_DIRECTORY: i32 = 0x00020000;
#[cfg(all(unix, target_os = "netbsd"))]
pub(crate) const O_DIRECTORY: i32 = 0x00200000;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))))]
pub(crate) const O_DIRECTORY: i32 = 0;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))))]
pub(crate) const O_CLOEXEC: i32 = 0;
#[cfg(not(unix))]
pub(crate) const O_CLOEXEC: i32 = 0;

fn acquire_cache_lock(dir: &Path) -> Option<fs::File> {
    let path = dir.join(".lock");
    if fs::symlink_metadata(&path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return None;
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    }
    let file = opts.open(&path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !owned_private(&meta) || !single_link(&meta) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let pmeta = fs::symlink_metadata(&path).ok()?;
        if pmeta.file_type().is_symlink()
            || !pmeta.is_file()
            || pmeta.dev() != meta.dev()
            || pmeta.ino() != meta.ino()
        {
            return None;
        }
    }
    file.lock().ok()?;
    Some(file)
}

fn scan_cache_entries(
    dir: &Path,
    limits: &Limits,
) -> Vec<(SystemTime, PathBuf, u64)> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let mut objects: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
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
                if now
                    .duration_since(mtime)
                    .map(|d| d > limits.tmp_max_age)
                    .unwrap_or(false)
                {
                    let _ = fs::remove_file(&path);
                }
            }
            continue;
        }
        if !name_s.ends_with(".o") || !owned_by_me(&meta) {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        objects.push((mtime, path, meta.len()));
    }
    objects.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    objects
}

fn prune_cache_locked(dir: &Path, limits: &Limits, keep: Option<&Path>) -> bool {
    let entries = scan_cache_entries(dir, limits);
    let mut total_bytes: u64 = entries.iter().map(|(_, _, s)| *s).sum();
    let mut count = entries.len();
    let mut idx = 0;
    while (count > limits.max_entries || total_bytes > limits.max_total_bytes)
        && idx < entries.len()
    {
        let (_, path, size) = &entries[idx];
        idx += 1;
        if keep == Some(path.as_path()) {
            continue;
        }
        // On Windows an in-use entry cannot be unlinked; leave it and keep
        // trying older entries instead of forcing deletion.
        if fs::remove_file(path).is_ok() {
            count -= 1;
            total_bytes = total_bytes.saturating_sub(*size);
        }
    }
    count <= limits.max_entries && total_bytes <= limits.max_total_bytes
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
    // shortcut: non-Unix cache ancestor ownership/ACL validation is absent;
    // relies on per-user profile ACLs. Update when verified Windows
    // ACL/security-descriptor FFI is available.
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
    #[cfg(not(unix))]
    {
        // shortcut: non-Unix private directory checks skip owner/ACL
        // validation and inherited-mode tightening. Update when verified
        // Windows ACL FFI is available.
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
    // shortcut: non-Unix cache entries are not checked for owner-only ACLs.
    // Update when verified Windows ACL FFI is available.
    true
}

#[cfg(unix)]
fn single_link(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1
}

#[cfg(not(unix))]
fn single_link(_meta: &fs::Metadata) -> bool {
    // shortcut: non-Unix cache entries are not checked for hard links
    // (nlink is not exposed by std::fs::Metadata there). Update when the
    // platform exposes a tested link-count API.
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

    fn bytes(mut self) -> [u8; 32] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.len != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn hex(self) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(64);
        for b in self.bytes() {
            let _ = write!(out, "{:02x}", b);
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

        // A flipped byte or a partial truncation is rejected as a miss.
        let sealed = fs::read(&entry).unwrap();
        let mut flipped = sealed.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xff;
        fs::write(&entry, &flipped).unwrap();
        assert!(!cache.get("abc123", &base.join("dst-flipped.o")));
        fs::write(&entry, &sealed[..sealed.len() - 1]).unwrap();
        assert!(!cache.get("abc123", &base.join("dst-short.o")));
        fs::write(&entry, &sealed).unwrap();
        assert!(cache.get("abc123", &base.join("dst-restored.o")));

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
        let c = UserCache { dir: cache.dir.clone(), limits: cache.limits };
        std::thread::spawn(move || {
            let ok = c.get("fifo", &dst);
            let _ = tx.send(ok);
        });
        assert!(!rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("cache.get blocked on FIFO"));

        fs::remove_dir_all(&base).unwrap();
    }

    fn quota_of(dir: &Path) -> (usize, u64) {
        let mut count = 0usize;
        let mut total = 0u64;
        for ent in fs::read_dir(dir).unwrap().flatten() {
            let name = ent.file_name();
            let name = name.to_string_lossy();
            if !name.ends_with(".o") {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(ent.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            count += 1;
            total += meta.len();
        }
        (count, total)
    }

    #[test]
    #[cfg(unix)]
    fn cache_put_enforces_strict_quota_and_size_limits() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("quota");
        let h = ENTRY_HEADER as u64;
        let limits = Limits {
            max_entries: 3,
            max_total_bytes: 2 * (5 + h),
            max_entry_bytes: 6,
            tmp_max_age: TMP_MAX_AGE,
        };
        let cache = UserCache::open_at_with_limits(&base, limits).unwrap();
        let src = base.join("src.o");
        let now = SystemTime::now();
        let put = |key: &str, bytes: &[u8]| {
            fs::write(&src, bytes).unwrap();
            cache.put(key, &src);
        };

        put("a", b"aaaaa");
        let a = cache.entry_path("a");
        set_mtime(&a, now - Duration::from_secs(100));
        put("b", b"bbbbb");
        let b = cache.entry_path("b");
        set_mtime(&b, now - Duration::from_secs(50));
        assert_eq!(quota_of(&cache.dir), (2, 2 * (5 + h)));

        // Oversized source is rejected before caching and prunes nothing.
        put("big", b"1234567");
        assert!(!cache.entry_path("big").exists());
        assert!(a.exists() && b.exists());

        put("c", b"ccccc");
        let c = cache.entry_path("c");
        assert!(!a.exists(), "oldest entry must be pruned");
        assert!(b.exists() && c.exists());
        assert_eq!(quota_of(&cache.dir), (2, 2 * (5 + h)));

        set_mtime(&b, now - Duration::from_secs(45));
        set_mtime(&c, now - Duration::from_secs(40));
        put("d", b"ddddd");
        let d = cache.entry_path("d");
        assert!(!b.exists(), "oldest remaining entry must be pruned");
        assert!(c.exists() && d.exists());
        assert_eq!(quota_of(&cache.dir), (2, 2 * (5 + h)));

        put("e", b"eeeeee");
        let e = cache.entry_path("e");
        assert!(e.exists() && !c.exists() && !d.exists());
        let (count, total) = quota_of(&cache.dir);
        assert!(count <= limits.max_entries, "count {}", count);
        assert!(total <= limits.max_total_bytes, "total {}", total);

        // An entry larger than max_entry_bytes is rejected without evicting
        // existing entries; corrupt/truncated/oversize entries are not loaded.
        let base2 = temp_base("quota2");
        let limits2 = Limits {
            max_entries: 3,
            max_total_bytes: 2 * (2 + h),
            max_entry_bytes: 4,
            tmp_max_age: TMP_MAX_AGE,
        };
        let cache2 = UserCache::open_at_with_limits(&base2, limits2).unwrap();
        let src2 = base2.join("src2.o");
        fs::write(&src2, b"xx").unwrap();
        cache2.put("x", &src2);
        let x = cache2.entry_path("x");
        set_mtime(&x, now - Duration::from_secs(10));
        fs::write(&src2, b"yy").unwrap();
        cache2.put("y", &src2);
        let y = cache2.entry_path("y");
        assert!(x.exists() && y.exists());
        fs::write(&src2, b"zzzzz").unwrap();
        cache2.put("z", &src2);
        assert!(!cache2.entry_path("z").exists());
        assert!(x.exists() && y.exists(), "failed insert must not prune");

        fs::write(&y, b"").unwrap();
        assert!(!cache2.get("y", &base2.join("out-truncated.o")));
        let bad = cache2.entry_path("oversize-entry");
        let f = fs::File::create(&bad).unwrap();
        f.set_len(limits2.max_entry_bytes + ENTRY_HEADER as u64 + 1)
            .unwrap();
        drop(f);
        fs::set_permissions(&bad, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!cache2.get("oversize-entry", &base2.join("out-oversize.o")));
        fs::write(&src2, b"kk").unwrap();
        cache2.put("y", &src2);
        assert!(cache2.get("y", &base2.join("out-ok.o")));
        let (count, total) = quota_of(&cache2.dir);
        assert!(count <= limits2.max_entries, "count {}", count);
        assert!(total <= limits2.max_total_bytes, "total {}", total);

        fs::remove_dir_all(&base).unwrap();
        fs::remove_dir_all(&base2).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn cache_put_quota_strict_under_threads() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("threads");
        let h = ENTRY_HEADER as u64;
        let limits = Limits {
            max_entries: 4,
            max_total_bytes: 4 * (7 + h),
            max_entry_bytes: 10,
            tmp_max_age: TMP_MAX_AGE,
        };
        let cache =
            std::sync::Arc::new(UserCache::open_at_with_limits(&base, limits).unwrap());
        let mut handles = Vec::new();
        for t in 0..6u64 {
            let c = cache.clone();
            let src = base.join(format!("src-{}.o", t));
            fs::write(&src, b"xxxxxxx").unwrap();
            handles.push(std::thread::spawn(move || {
                for i in 0..20 {
                    c.put(&format!("t{}-{}", t, i), &src);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let (count, total) = quota_of(&cache.dir);
        assert!(count <= limits.max_entries, "count {}", count);
        assert!(total <= limits.max_total_bytes, "total {}", total);
        assert!(count > 0);
        for ent in fs::read_dir(&cache.dir).unwrap().flatten() {
            let name = ent.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".tmp.") {
                panic!("temporary cache file left behind: {}", name);
            }
            if name.ends_with(".o") {
                let mode = ent.metadata().unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "entry {} mode {:o}", name, mode);
            }
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[ignore]
    fn helper_process_put() {
        let Ok(base) = env::var("QUILL_CACHE_HELPER_BASE") else {
            return;
        };
        let limits = Limits {
            max_entries: env::var("QUILL_CACHE_HELPER_MAX_ENTRIES")
                .unwrap()
                .parse()
                .unwrap(),
            max_total_bytes: env::var("QUILL_CACHE_HELPER_MAX_TOTAL")
                .unwrap()
                .parse()
                .unwrap(),
            max_entry_bytes: env::var("QUILL_CACHE_HELPER_MAX_ENTRY")
                .unwrap()
                .parse()
                .unwrap(),
            tmp_max_age: TMP_MAX_AGE,
        };
        let base = PathBuf::from(base);
        let cache = UserCache::open_at_with_limits(&base, limits).unwrap();
        let pid = std::process::id();
        let src = base.join(format!("src-helper-{}.o", pid));
        fs::write(&src, b"yyyyyyy").unwrap();
        for i in 0..25 {
            cache.put(&format!("p{}-{}", pid, i), &src);
        }
        let _ = fs::remove_file(&src);
    }

    #[test]
    #[cfg(unix)]
    fn cache_put_quota_strict_across_processes() {
        let base = temp_base("procs");
        let max_total = 5 * (7 + ENTRY_HEADER as u64);
        let limits = Limits {
            max_entries: 5,
            max_total_bytes: max_total,
            max_entry_bytes: 10,
            tmp_max_age: TMP_MAX_AGE,
        };
        let cache = UserCache::open_at_with_limits(&base, limits).unwrap();
        let dir = cache.dir.clone();
        drop(cache);
        let exe = env::current_exe().unwrap();
        let mut children = Vec::new();
        for _ in 0..4 {
            let child = Command::new(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "cache::tests::helper_process_put",
                    "--nocapture",
                ])
                .env("QUILL_CACHE_HELPER_BASE", &base)
                .env("QUILL_CACHE_HELPER_MAX_ENTRIES", "5")
                .env("QUILL_CACHE_HELPER_MAX_TOTAL", max_total.to_string())
                .env("QUILL_CACHE_HELPER_MAX_ENTRY", "10")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            children.push(child);
        }
        for child in children {
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "child failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let (count, total) = quota_of(&dir);
        assert!(count <= limits.max_entries, "count {}", count);
        assert!(total <= limits.max_total_bytes, "total {}", total);
        assert!(count > 0);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn cache_lock_rejects_symlink_hardlink_and_weak_perms() {
        use std::os::unix::fs::PermissionsExt;
        let base = temp_base("lock");
        let quill = base.join("quill");
        let dir = quill.join("cc-v1");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&quill, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let victim = base.join("victim");
        fs::write(&victim, b"keep").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();

        let lock = dir.join(".lock");
        std::os::unix::fs::symlink(&victim, &lock).unwrap();
        assert!(UserCache::open_at_with_limits(&base, Limits::DEFAULT).is_none());
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        fs::remove_file(&lock).unwrap();

        fs::write(&lock, b"").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(UserCache::open_at_with_limits(&base, Limits::DEFAULT).is_none());
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();

        let extra = base.join("extra-lock");
        fs::hard_link(&lock, &extra).unwrap();
        assert!(UserCache::open_at_with_limits(&base, Limits::DEFAULT).is_none());
        fs::remove_file(&extra).unwrap();

        let cache = UserCache::open_at_with_limits(&base, Limits::DEFAULT).unwrap();
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(cache);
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
