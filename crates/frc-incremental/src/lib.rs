//! The object cache of incremental compilation.
//!
//! This crate knows nothing about C or about the compiler: it hashes what
//! it is given ([`KeyBuilder`]) and stores three kinds of things under a
//! cache directory ([`Cache`]):
//!
//! * **entries**: an object file plus a few opaque strings, under a
//!   [`Key`] the caller computed from everything the object depends on;
//! * **manifests**: for a key that describes a source file and the
//!   options, the dependency sets ([`Candidate`]) seen so far: which files
//!   were read with which content, which were looked for in vain, and the
//!   key of the entry that resulted;
//! * **counters** of hits and misses.
//!
//! # Safety properties
//!
//! * **Atomic writes.** A file is written under a unique temporary name
//!   in the cache directory and then renamed to its final name, so a
//!   reader sees either no file, the old file or the complete new file,
//!   also when several processes store the same key at the same time
//!   (the last rename wins; all of them wrote the same content).
//! * **Checked reads.** Every file starts with a magic number, the format
//!   version and the SHA-256 of the rest. A file that is truncated,
//!   damaged or from another format is never returned: the lookup reports
//!   [`Lookup::Corrupt`], removes the file and the caller compiles.
//! * **No trust in names.** What a key *means* is the caller's business;
//!   the cache only promises to return exactly the bytes stored under it.

pub mod sha256;

use sha256::Sha256;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Version of the on-disk format; part of the directory name, so caches
/// of different formats never see each other's files.
pub const FORMAT_VERSION: u32 = 1;

/// Dependency sets remembered per manifest (the newest ones).
pub const MAX_CANDIDATES: usize = 8;

const ENTRY_MAGIC: &[u8; 8] = b"FRCCOBJ\0";
const MANIFEST_MAGIC: &[u8; 8] = b"FRCCMAN\0";
/// Temporary files older than this are leftovers of a killed process.
const STALE_TMP: Duration = Duration::from_secs(3600);

/// A SHA-256 digest used as a cache key or as the fingerprint of a file.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(pub [u8; 32]);

impl Key {
    /// The key as 64 lowercase hexadecimal digits.
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The key of 64 hexadecimal digits, if `s` is one.
    pub fn from_hex(s: &str) -> Option<Key> {
        if s.len() != 64 || !s.is_ascii() {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Key(out))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.hex())
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// SHA-256 of `bytes` (the fingerprint of a file's content).
pub fn hash_bytes(bytes: &[u8]) -> Key {
    let mut h = Sha256::new();
    h.update(bytes);
    Key(h.finish())
}

/// Builds a key from a sequence of fields. Every field is length-prefixed
/// and tagged with its kind, so different sequences of fields never hash
/// the same bytes (`"ab", "c"` and `"a", "bc"` give different keys).
#[derive(Debug, Clone)]
pub struct KeyBuilder(Sha256);

impl KeyBuilder {
    /// `domain` separates keys of different purposes (a manifest key can
    /// never equal an entry key).
    pub fn new(domain: &str) -> Self {
        let mut b = Self(Sha256::new());
        b.str(domain);
        b
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.update(b"b");
        self.0.update(&(bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
        self
    }

    pub fn str(&mut self, s: &str) -> &mut Self {
        self.bytes(s.as_bytes())
    }

    pub fn path(&mut self, p: &Path) -> &mut Self {
        self.bytes(&path_bytes(p))
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.update(b"u");
        self.0.update(&v.to_le_bytes());
        self
    }

    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.0.update(if v { b"T" } else { b"F" });
        self
    }

    pub fn key(&mut self, k: &Key) -> &mut Self {
        self.0.update(b"k");
        self.0.update(&k.0);
        self
    }

    pub fn finish(&self) -> Key {
        Key(self.0.clone().finish())
    }
}

#[cfg(unix)]
fn path_bytes(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(p: &Path) -> Vec<u8> {
    p.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(b))
}

#[cfg(not(unix))]
fn path_from_bytes(b: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(b).into_owned())
}

/// What is stored under an entry key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// The object file.
    pub object: Vec<u8>,
    /// Strings the caller wants back with the object (diagnostics text,
    /// statistics); opaque to the cache.
    pub fields: Vec<String>,
}

/// Result of [`Cache::get`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    Hit(Entry),
    Miss,
    /// A file was there but is not a valid entry; it has been removed.
    Corrupt,
}

/// One file a compilation read, with the fingerprint of its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub path: PathBuf,
    pub hash: Key,
}

/// A dependency set seen for a manifest key, and the entry it led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Key of the entry that was produced.
    pub result: Key,
    /// Files that were read.
    pub files: Vec<Dependency>,
    /// Paths that were looked for and did not exist.
    pub missing: Vec<PathBuf>,
}

/// Events of one process, added to the cache's counters by
/// [`Cache::record`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Hits found through a manifest, without preprocessing.
    pub direct_hits: u64,
    /// Hits found by the content of the preprocessed unit.
    pub preprocessed_hits: u64,
    pub misses: u64,
    /// Entries written.
    pub stored: u64,
    /// Units that cannot be cached (their result depends on the clock).
    pub uncacheable: u64,
    /// Damaged files found (and removed) during lookups.
    pub corrupt: u64,
}

impl Counters {
    pub fn add(&mut self, o: &Counters) {
        self.direct_hits += o.direct_hits;
        self.preprocessed_hits += o.preprocessed_hits;
        self.misses += o.misses;
        self.stored += o.stored;
        self.uncacheable += o.uncacheable;
        self.corrupt += o.corrupt;
    }

    fn is_zero(&self) -> bool {
        *self == Counters::default()
    }
}

/// What [`Cache::stats`] reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub entries: u64,
    pub entry_bytes: u64,
    pub manifests: u64,
    pub manifest_bytes: u64,
    /// Temporary files (being written, or left by a killed process).
    pub temporary_files: u64,
    pub counters: Counters,
}

/// What [`Cache::clean`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanReport {
    pub removed_files: u64,
    pub removed_bytes: u64,
    pub kept_files: u64,
    pub kept_bytes: u64,
}

/// What [`Cache::verify`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    pub entries_ok: u64,
    pub manifests_ok: u64,
    /// Damaged or foreign files; they were removed.
    pub removed: Vec<PathBuf>,
    /// Stale temporary files; they were removed.
    pub stale_temporary_files: u64,
}

/// A cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    /// The versioned directory all files live in.
    dir: PathBuf,
    root: PathBuf,
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Cache {
    /// The default cache directory: `$FRCC_CACHE_DIR`, else
    /// `$XDG_CACHE_HOME/frcc`, else `$HOME/.cache/frcc`.
    pub fn default_root() -> Option<PathBuf> {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        var("FRCC_CACHE_DIR").or_else(|| var("XDG_CACHE_HOME").map(|d| d.join("frcc"))).or_else(|| var("HOME").map(|d| d.join(".cache").join("frcc")))
    }

    /// Open (and create, if needed) the cache under `root`.
    ///
    /// # Errors
    /// The directory cannot be created.
    pub fn open(root: &Path) -> io::Result<Cache> {
        let dir = root.join(format!("v{FORMAT_VERSION}"));
        std::fs::create_dir_all(dir.join("tmp"))?;
        Ok(Cache { dir, root: root.to_path_buf() })
    }

    /// The directory given to [`open`](Self::open).
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn file_of(&self, kind: &str, key: &Key) -> PathBuf {
        let hex = key.hex();
        self.dir.join(kind).join(&hex[..2]).join(&hex[2..])
    }

    /// Write `bytes` to `path` atomically: readers see the old file or the
    /// complete new one.
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let tmp = self.dir.join("tmp").join(format!("{}-{}-{nanos}", std::process::id(), TMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
        let write = || -> io::Result<()> {
            // A cache cleaned by another process loses its directories.
            if let Some(parent) = tmp.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&tmp, bytes)?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&tmp, path)
        };
        let r = write();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    }

    /// The entry stored under `key`.
    pub fn get(&self, key: &Key) -> Lookup {
        let path = self.file_of("objects", key);
        let Ok(bytes) = std::fs::read(&path) else { return Lookup::Miss };
        match decode_entry(&bytes) {
            Some(entry) => {
                // Mark as recently used (for `clean --max-size`).
                if let Ok(f) = std::fs::File::options().write(true).open(&path) {
                    let _ = f.set_modified(SystemTime::now());
                }
                Lookup::Hit(entry)
            }
            None => {
                let _ = std::fs::remove_file(&path);
                Lookup::Corrupt
            }
        }
    }

    /// Store `entry` under `key`, replacing what was there.
    ///
    /// # Errors
    /// The file cannot be written; the cache is unchanged then.
    pub fn put(&self, key: &Key, entry: &Entry) -> io::Result<()> {
        self.write_atomic(&self.file_of("objects", key), &encode_entry(entry))
    }

    /// The dependency sets recorded under a manifest key, newest first.
    /// A damaged manifest is removed and counts as empty.
    pub fn candidates(&self, manifest: &Key) -> Vec<Candidate> {
        let path = self.file_of("manifests", manifest);
        let Ok(bytes) = std::fs::read(&path) else { return Vec::new() };
        decode_manifest(&bytes).unwrap_or_else(|| {
            let _ = std::fs::remove_file(&path);
            Vec::new()
        })
    }

    /// Remember a dependency set under a manifest key (in front of the
    /// others; a set with the same files and missing paths is replaced;
    /// only the newest [`MAX_CANDIDATES`] are kept).
    ///
    /// Two processes adding to the same manifest at the same time may
    /// lose one of the two sets; that costs a recompilation later, never
    /// a wrong result.
    ///
    /// # Errors
    /// The file cannot be written; the cache is unchanged then.
    pub fn add_candidate(&self, manifest: &Key, candidate: Candidate) -> io::Result<()> {
        let mut all = self.candidates(manifest);
        all.retain(|c| c.files != candidate.files || c.missing != candidate.missing);
        all.insert(0, candidate);
        all.truncate(MAX_CANDIDATES);
        self.write_atomic(&self.file_of("manifests", manifest), &encode_manifest(&all))
    }

    /// Add the events of this process to the cache's counters (one
    /// appended line; failures are ignored, counters are informational).
    pub fn record(&self, c: &Counters) {
        if c.is_zero() {
            return;
        }
        let line = format!("direct={} preprocessed={} miss={} stored={} uncacheable={} corrupt={}\n", c.direct_hits, c.preprocessed_hits, c.misses, c.stored, c.uncacheable, c.corrupt);
        if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(self.dir.join("stats.log")) {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn counters(&self) -> Counters {
        let mut total = Counters::default();
        let Ok(text) = std::fs::read_to_string(self.dir.join("stats.log")) else { return total };
        for line in text.lines() {
            let mut c = Counters::default();
            for field in line.split_whitespace() {
                let Some((name, value)) = field.split_once('=') else { continue };
                let Ok(value) = value.parse::<u64>() else { continue };
                match name {
                    "direct" => c.direct_hits = value,
                    "preprocessed" => c.preprocessed_hits = value,
                    "miss" => c.misses = value,
                    "stored" => c.stored = value,
                    "uncacheable" => c.uncacheable = value,
                    "corrupt" => c.corrupt = value,
                    _ => {}
                }
            }
            total.add(&c);
        }
        total
    }

    /// Files of one kind (`objects`, `manifests`): path, size, time of
    /// last use.
    fn files(&self, kind: &str) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut out = Vec::new();
        let Ok(shards) = std::fs::read_dir(self.dir.join(kind)) else { return out };
        for shard in shards.flatten() {
            let Ok(files) = std::fs::read_dir(shard.path()) else { continue };
            for f in files.flatten() {
                if let Ok(meta) = f.metadata() {
                    if meta.is_file() {
                        out.push((f.path(), meta.len(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
                    }
                }
            }
        }
        out.sort();
        out
    }

    fn temporary_files(&self) -> Vec<(PathBuf, SystemTime)> {
        let Ok(dir) = std::fs::read_dir(self.dir.join("tmp")) else { return Vec::new() };
        dir.flatten().filter_map(|f| f.metadata().ok().map(|m| (f.path(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH)))).collect()
    }

    /// Size of the cache and its counters.
    pub fn stats(&self) -> Stats {
        let entries = self.files("objects");
        let manifests = self.files("manifests");
        Stats {
            entries: entries.len() as u64,
            entry_bytes: entries.iter().map(|e| e.1).sum(),
            manifests: manifests.len() as u64,
            manifest_bytes: manifests.iter().map(|e| e.1).sum(),
            temporary_files: self.temporary_files().len() as u64,
            counters: self.counters(),
        }
    }

    /// Remove cached data. Without a limit: everything (entries,
    /// manifests, counters). With `max_entry_bytes`: the least recently
    /// used entries until the entries take at most that many bytes;
    /// manifests and counters stay (a manifest that points to a removed
    /// entry is a miss). Stale temporary files are removed in both cases.
    pub fn clean(&self, max_entry_bytes: Option<u64>) -> CleanReport {
        let mut report = CleanReport::default();
        let mut remove = |path: &Path, size: u64| {
            if std::fs::remove_file(path).is_ok() {
                report.removed_files += 1;
                report.removed_bytes += size;
            }
        };
        let mut entries = self.files("objects");
        match max_entry_bytes {
            None => {
                for (path, size, _) in entries.drain(..).chain(self.files("manifests")) {
                    remove(&path, size);
                }
                let _ = std::fs::remove_file(self.dir.join("stats.log"));
            }
            Some(limit) => {
                // Oldest first.
                entries.sort_by_key(|e| e.2);
                let mut total: u64 = entries.iter().map(|e| e.1).sum();
                let mut kept = Vec::new();
                for (path, size, time) in entries.drain(..) {
                    if total > limit {
                        remove(&path, size);
                        total -= size;
                    } else {
                        kept.push((path, size, time));
                    }
                }
                entries = kept;
            }
        }
        let now = SystemTime::now();
        for (path, time) in self.temporary_files() {
            if max_entry_bytes.is_none() || now.duration_since(time).is_ok_and(|age| age > STALE_TMP) {
                let _ = std::fs::remove_file(path);
            }
        }
        report.kept_files = entries.len() as u64;
        report.kept_bytes = entries.iter().map(|e| e.1).sum();
        report
    }

    /// Check every file of the cache: name, magic number, format version
    /// and checksum. Files that fail are removed (a later lookup would
    /// have refused them anyway).
    pub fn verify(&self) -> VerifyReport {
        let mut report = VerifyReport::default();
        for (kind, is_entry) in [("objects", true), ("manifests", false)] {
            for (path, _, _) in self.files(kind) {
                let named_by_key = path
                    .parent()
                    .and_then(Path::file_name)
                    .zip(path.file_name())
                    .is_some_and(|(shard, name)| Key::from_hex(&format!("{}{}", shard.to_string_lossy(), name.to_string_lossy())).is_some());
                let valid = named_by_key && std::fs::read(&path).is_ok_and(|bytes| if is_entry { decode_entry(&bytes).is_some() } else { decode_manifest(&bytes).is_some() });
                if valid {
                    if is_entry {
                        report.entries_ok += 1;
                    } else {
                        report.manifests_ok += 1;
                    }
                } else {
                    let _ = std::fs::remove_file(&path);
                    report.removed.push(path);
                }
            }
        }
        let now = SystemTime::now();
        for (path, time) in self.temporary_files() {
            if now.duration_since(time).is_ok_and(|age| age > STALE_TMP) && std::fs::remove_file(path).is_ok() {
                report.stale_temporary_files += 1;
            }
        }
        report
    }
}

// ---------------------------------------------------------------------------
// File formats: magic (8) | version (u32 LE) | SHA-256 of body (32) | body.

fn seal(magic: &[u8; 8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + body.len());
    out.extend_from_slice(magic);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&hash_bytes(body).0);
    out.extend_from_slice(body);
    out
}

/// The body of a sealed file, if magic, version and checksum are right.
fn unseal<'a>(magic: &[u8; 8], bytes: &'a [u8]) -> Option<&'a [u8]> {
    if bytes.len() < 44 || &bytes[..8] != magic || bytes[8..12] != FORMAT_VERSION.to_le_bytes() {
        return None;
    }
    let body = &bytes[44..];
    (hash_bytes(body).0[..] == bytes[12..44]).then_some(body)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().expect("8 bytes")))
    }

    /// A length that the rest of the input can still hold.
    fn len(&mut self) -> Option<usize> {
        let n = usize::try_from(self.u64()?).ok()?;
        (n <= self.0.len()).then_some(n)
    }

    fn chunk(&mut self) -> Option<&'a [u8]> {
        let n = self.len()?;
        self.take(n)
    }

    fn key(&mut self) -> Option<Key> {
        self.take(32).map(|b| Key(b.try_into().expect("32 bytes")))
    }
}

fn put_chunk(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn encode_entry(e: &Entry) -> Vec<u8> {
    let mut body = Vec::with_capacity(e.object.len() + e.fields.iter().map(|f| f.len() + 8).sum::<usize>() + 16);
    body.extend_from_slice(&(e.fields.len() as u64).to_le_bytes());
    for f in &e.fields {
        put_chunk(&mut body, f.as_bytes());
    }
    put_chunk(&mut body, &e.object);
    seal(ENTRY_MAGIC, &body)
}

fn decode_entry(bytes: &[u8]) -> Option<Entry> {
    let mut r = Reader(unseal(ENTRY_MAGIC, bytes)?);
    let count = r.len()?;
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        fields.push(String::from_utf8(r.chunk()?.to_vec()).ok()?);
    }
    let object = r.chunk()?.to_vec();
    r.0.is_empty().then_some(Entry { object, fields })
}

fn encode_manifest(candidates: &[Candidate]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(candidates.len() as u64).to_le_bytes());
    for c in candidates {
        body.extend_from_slice(&c.result.0);
        body.extend_from_slice(&(c.files.len() as u64).to_le_bytes());
        for d in &c.files {
            put_chunk(&mut body, &path_bytes(&d.path));
            body.extend_from_slice(&d.hash.0);
        }
        body.extend_from_slice(&(c.missing.len() as u64).to_le_bytes());
        for p in &c.missing {
            put_chunk(&mut body, &path_bytes(p));
        }
    }
    seal(MANIFEST_MAGIC, &body)
}

fn decode_manifest(bytes: &[u8]) -> Option<Vec<Candidate>> {
    let mut r = Reader(unseal(MANIFEST_MAGIC, bytes)?);
    let count = r.len()?;
    let mut out = Vec::with_capacity(count.min(MAX_CANDIDATES));
    for _ in 0..count {
        let result = r.key()?;
        let nfiles = r.len()?;
        let mut files = Vec::with_capacity(nfiles.min(1024));
        for _ in 0..nfiles {
            let path = path_from_bytes(r.chunk()?);
            files.push(Dependency { path, hash: r.key()? });
        }
        let nmissing = r.len()?;
        let mut missing = Vec::with_capacity(nmissing.min(1024));
        for _ in 0..nmissing {
            missing.push(path_from_bytes(r.chunk()?));
        }
        out.push(Candidate { result, files, missing });
    }
    r.0.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache(tag: &str) -> Cache {
        let root = std::env::temp_dir().join(format!("frc-incremental-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Cache::open(&root).unwrap()
    }

    fn key(n: u64) -> Key {
        KeyBuilder::new("test").u64(n).finish()
    }

    fn entry(n: u8, size: usize) -> Entry {
        Entry { object: vec![n; size], fields: vec![format!("diagnostics {n}"), String::new(), "żółw ünïcödé".into()] }
    }

    #[test]
    fn key_builder_separates_fields_and_domains() {
        let k = |f: &dyn Fn(&mut KeyBuilder)| {
            let mut b = KeyBuilder::new("d");
            f(&mut b);
            b.finish()
        };
        assert_ne!(k(&|b| { b.str("ab").str("c"); }), k(&|b| { b.str("a").str("bc"); }));
        assert_ne!(k(&|b| { b.str("ab"); }), k(&|b| { b.str("a").str("b"); }));
        assert_ne!(k(&|b| { b.u64(1); }), k(&|b| { b.bool(true); }));
        assert_ne!(k(&|b| { b.bool(true); }), k(&|b| { b.bool(false); }));
        assert_ne!(k(&|b| { b.str(""); }), k(&|_| {}));
        assert_ne!(KeyBuilder::new("a").str("x").finish(), KeyBuilder::new("b").str("x").finish());
        assert_eq!(k(&|b| { b.str("x").u64(7).path(Path::new("/p")); }), k(&|b| { b.str("x").u64(7).path(Path::new("/p")); }));
        let one = key(1);
        assert_eq!(Key::from_hex(&one.hex()), Some(one));
        assert_eq!(one.hex().len(), 64);
        assert_eq!(Key::from_hex("zz"), None);
        assert_eq!(hash_bytes(b"abc").hex(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn entries_round_trip_and_are_replaced() {
        let c = temp_cache("roundtrip");
        assert_eq!(c.get(&key(1)), Lookup::Miss);
        for e in [entry(1, 0), entry(2, 1), entry(3, 100_000), Entry::default()] {
            c.put(&key(1), &e).unwrap();
            assert_eq!(c.get(&key(1)), Lookup::Hit(e));
        }
        assert_eq!(c.get(&key(2)), Lookup::Miss);
        // No temporary file is left behind.
        assert_eq!(c.stats().temporary_files, 0);
        assert_eq!(c.stats().entries, 1);
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn damaged_entries_are_never_returned() {
        let c = temp_cache("damage");
        let e = entry(7, 5000);
        let path = c.file_of("objects", &key(1));
        let good = encode_entry(&e);
        // Every single-byte change in the header and samples of the body,
        // every truncation length class, and some garbage.
        let mut damaged: Vec<Vec<u8>> = Vec::new();
        for i in (0..60).chain((60..good.len()).step_by(97)) {
            let mut b = good.clone();
            b[i] ^= 0x01;
            damaged.push(b);
        }
        for len in [0, 1, 7, 8, 11, 12, 43, 44, 45, good.len() / 2, good.len() - 1] {
            damaged.push(good[..len].to_vec());
        }
        let mut longer = good.clone();
        longer.push(0);
        damaged.push(longer);
        damaged.push(b"not a cache file at all".to_vec());
        damaged.push(encode_manifest(&[]));
        for (n, bytes) in damaged.iter().enumerate() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(c.get(&key(1)), Lookup::Corrupt, "damage #{n}");
            // The damaged file is gone: the next lookup is a plain miss.
            assert_eq!(c.get(&key(1)), Lookup::Miss, "damage #{n}");
        }
        std::fs::write(&path, &good).unwrap();
        assert_eq!(c.get(&key(1)), Lookup::Hit(e));
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn concurrent_writers_and_readers_never_see_a_partial_entry() {
        let c = temp_cache("concurrent");
        let big = entry(9, 300_000);
        let other = entry(4, 300_000);
        let lookups = AtomicU64::new(0);
        std::thread::scope(|s| {
            for t in 0..4u64 {
                let (c, big, other) = (&c, &big, &other);
                s.spawn(move || {
                    for i in 0..40 {
                        // All writers of key 1 store the same content;
                        // key 2 alternates between two contents.
                        c.put(&key(1), big).unwrap();
                        c.put(&key(2), if (i + t) % 2 == 0 { big } else { other }).unwrap();
                    }
                });
            }
            for _ in 0..4 {
                let (c, big, other, lookups) = (&c, &big, &other, &lookups);
                s.spawn(move || {
                    for _ in 0..200 {
                        match c.get(&key(1)) {
                            Lookup::Hit(e) => assert!(e == *big, "a partial or foreign entry was returned"),
                            Lookup::Miss => {}
                            Lookup::Corrupt => panic!("a reader saw a partial file"),
                        }
                        match c.get(&key(2)) {
                            Lookup::Hit(e) => assert!(e == *big || e == *other),
                            Lookup::Miss => {}
                            Lookup::Corrupt => panic!("a reader saw a partial file"),
                        }
                        lookups.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(lookups.load(Ordering::Relaxed), 800);
        assert_eq!(c.get(&key(1)), Lookup::Hit(big));
        assert_eq!(c.stats().temporary_files, 0);
        assert!(c.verify().removed.is_empty());
        let _ = std::fs::remove_dir_all(c.root());
    }

    fn candidate(result: u64, files: &[(&str, u64)], missing: &[&str]) -> Candidate {
        Candidate { result: key(result), files: files.iter().map(|(p, h)| Dependency { path: PathBuf::from(p), hash: key(*h) }).collect(), missing: missing.iter().map(PathBuf::from).collect() }
    }

    #[test]
    fn manifests_keep_the_newest_dependency_sets() {
        let c = temp_cache("manifest");
        let m = key(100);
        assert!(c.candidates(&m).is_empty());
        let a = candidate(1, &[("a.c", 10), ("dir/a.h", 11)], &["inc/a.h"]);
        let b = candidate(2, &[("a.c", 10), ("dir/a.h", 12)], &["inc/a.h"]);
        c.add_candidate(&m, a.clone()).unwrap();
        c.add_candidate(&m, b.clone()).unwrap();
        assert_eq!(c.candidates(&m), vec![b.clone(), a.clone()]);
        // The same dependency set again: replaced (new result), moved to
        // the front, not duplicated.
        let a2 = Candidate { result: key(3), ..a.clone() };
        c.add_candidate(&m, a2.clone()).unwrap();
        assert_eq!(c.candidates(&m), vec![a2, b]);
        // Only the newest MAX_CANDIDATES stay.
        for i in 0..20 {
            c.add_candidate(&m, candidate(50 + i, &[("a.c", 1000 + i)], &[])).unwrap();
        }
        let all = c.candidates(&m);
        assert_eq!(all.len(), MAX_CANDIDATES);
        assert_eq!(all[0].result, key(69));
        // Another manifest key is separate; an entry key never is a
        // manifest key.
        assert!(c.candidates(&key(101)).is_empty());
        assert_eq!(c.get(&m), Lookup::Miss);
        // A damaged manifest is dropped.
        let path = c.file_of("manifests", &m);
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();
        assert!(c.candidates(&m).is_empty());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn counters_add_up_across_records() {
        let c = temp_cache("counters");
        assert_eq!(c.stats().counters, Counters::default());
        c.record(&Counters::default());
        c.record(&Counters { direct_hits: 2, misses: 1, stored: 1, ..Default::default() });
        c.record(&Counters { preprocessed_hits: 3, misses: 4, uncacheable: 5, corrupt: 6, ..Default::default() });
        assert_eq!(c.stats().counters, Counters { direct_hits: 2, preprocessed_hits: 3, misses: 5, stored: 1, uncacheable: 5, corrupt: 6 });
        // Lines that are not counters are ignored.
        std::fs::File::options().append(true).open(c.dir.join("stats.log")).unwrap().write_all(b"garbage\ndirect=x miss=2\n").unwrap();
        assert_eq!(c.stats().counters.misses, 7);
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn clean_removes_everything_or_the_least_recently_used() {
        let c = temp_cache("clean");
        for i in 0..6u64 {
            c.put(&key(i), &entry(i as u8, 1000)).unwrap();
            // Distinct, increasing times of last use.
            let f = std::fs::File::options().write(true).open(c.file_of("objects", &key(i))).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + i * 60)).unwrap();
        }
        c.add_candidate(&key(100), candidate(1, &[("a.c", 1)], &[])).unwrap();
        c.record(&Counters { misses: 6, stored: 6, ..Default::default() });
        let size = c.stats().entry_bytes / 6;
        // Entry 0 is used again: it becomes the most recent one.
        assert!(matches!(c.get(&key(0)), Lookup::Hit(_)));
        let r = c.clean(Some(3 * size));
        assert_eq!((r.removed_files, r.kept_files, r.kept_bytes), (3, 3, 3 * size));
        for (i, kept) in [(0, true), (1, false), (2, false), (3, false), (4, true), (5, true)] {
            assert_eq!(matches!(c.get(&key(i)), Lookup::Hit(_)), kept, "entry {i}");
        }
        // Manifests and counters survive a size-limited clean.
        assert_eq!(c.stats().manifests, 1);
        assert_eq!(c.stats().counters.stored, 6);
        // A limit that is already met removes nothing.
        assert_eq!(c.clean(Some(u64::MAX)).removed_files, 0);
        // No limit: everything goes, and the cache still works.
        let r = c.clean(None);
        assert_eq!((r.removed_files, r.kept_files), (4, 0));
        assert_eq!(c.stats(), Stats::default());
        c.put(&key(9), &entry(9, 10)).unwrap();
        assert!(matches!(c.get(&key(9)), Lookup::Hit(_)));
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn verify_removes_what_a_lookup_would_refuse() {
        let c = temp_cache("verify");
        for i in 0..4u64 {
            c.put(&key(i), &entry(i as u8, 500)).unwrap();
        }
        c.add_candidate(&key(100), candidate(1, &[("a.c", 1)], &["b.h"])).unwrap();
        c.add_candidate(&key(101), candidate(2, &[("b.c", 2)], &[])).unwrap();
        let clean = c.verify();
        assert_eq!((clean.entries_ok, clean.manifests_ok, clean.removed.len()), (4, 2, 0));
        // Damage one entry and one manifest, add a foreign file and a
        // stale temporary file.
        let damaged_entry = c.file_of("objects", &key(2));
        let mut bytes = std::fs::read(&damaged_entry).unwrap();
        bytes.truncate(bytes.len() - 10);
        std::fs::write(&damaged_entry, bytes).unwrap();
        let damaged_manifest = c.file_of("manifests", &key(101));
        std::fs::write(&damaged_manifest, b"FRCCMAN\0garbage").unwrap();
        let foreign = c.dir.join("objects").join("zz").join("README");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::write(&foreign, encode_entry(&entry(1, 1))).unwrap();
        let stale = c.dir.join("tmp").join("1-1-1");
        std::fs::write(&stale, b"half").unwrap();
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
        let fresh_tmp = c.dir.join("tmp").join("2-2-2");
        std::fs::write(&fresh_tmp, b"being written").unwrap();
        let report = c.verify();
        assert_eq!((report.entries_ok, report.manifests_ok, report.stale_temporary_files), (3, 1, 1));
        let mut removed = report.removed.clone();
        removed.sort();
        let mut expected = vec![damaged_entry, damaged_manifest, foreign];
        expected.sort();
        assert_eq!(removed, expected);
        assert!(fresh_tmp.exists(), "a temporary file in use is left alone");
        // Now it is clean again.
        assert!(c.verify().removed.is_empty());
        assert_eq!(c.get(&key(2)), Lookup::Miss);
        let _ = std::fs::remove_dir_all(c.root());
    }

    #[test]
    fn a_cleaned_cache_can_be_written_to_by_a_process_that_had_it_open() {
        let c = temp_cache("recreate");
        c.put(&key(1), &entry(1, 10)).unwrap();
        std::fs::remove_dir_all(c.root()).unwrap();
        assert_eq!(c.get(&key(1)), Lookup::Miss);
        c.put(&key(1), &entry(1, 10)).unwrap();
        c.add_candidate(&key(2), candidate(1, &[], &[])).unwrap();
        assert!(matches!(c.get(&key(1)), Lookup::Hit(_)));
        let _ = std::fs::remove_dir_all(c.root());
    }
}
