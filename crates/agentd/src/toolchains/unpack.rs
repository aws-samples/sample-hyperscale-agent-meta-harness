//! The confined reader of a toolchain archive (issue 1188), modelled on the research module's extractor (`direct::research::extract`).
//!
//! - The archive is zstd frames read to the decoder's end with a window of at most 2^27 bytes; bytes after the last frame are an error of
//!   the decoder. Inside is one tar stream; after its end block only zero bytes may follow. Every decoded byte is counted (`tarBytes`).
//! - The tar crate decodes one header at a time ([`tar::Header`]); it never unpacks. The blocks, the extension headers (PAX local and
//!   global, GNU long name and long link, each payload at most 64 KiB) and the member data are read here, so nothing is held whole.
//! - Member kinds: regular file, hard link (made as a copy of an earlier regular file), symlink, directory. Any other kind ends the read.
//! - The root entry `./` is one member and no file: only once, only first, only a directory; it makes nothing. A PAX global header may
//!   hold the key `comment` alone. Every name is read as the header (or its PAX record) carries it, before any slash is stripped.
//! - A path is ASCII and relative (the fill refuses the same names), one leading "./" is dropped, a directory may end in "/" (no other entry may); no empty, "." or ".." segment, no backslash,
//!   no control character, a segment at most 255 bytes, the path at most 4,096 bytes and 128 segments. The seen set holds every member and
//!   every implied parent directory: a path seen before, a path below a symlink or below a file is refused.
//! - Every file system call is relative to a directory handle opened from the staging root with no link followed at any segment.
//!   Files are made new (`O_EXCL | O_NOFOLLOW`); a file is 0755 when the archive gives it any execute bit, else 0644; directories end 0755;
//!   no set-id or sticky bit; the owner is never taken from the archive. A file's time is set after its last byte.
//! - A member or a file past the record's count ends the read when it is met. After the last member: the counts must equal the record's, and every symlink must resolve, one segment at a time from its directory
//!   with at most 40 links followed, to a member inside the root. Only then are the symlinks made, and then every directory gets its mode
//!   and its time in a last pass, deepest first.
//! - A stop flag ends the read at its next block of input or of a hard link's copy, the symlink resolution at its next step, the symlink
//!   creation at its next symlink, the directory pass at its next directory and the owner walk at its next path; every decoded byte, every
//!   byte a hard link copies, every resolve step, every symlink made, every directory finished and every path the walk changes is progress
//!   for the caller's watch. The caller removes the staging folder on an error once the job has ended, and leaves it in place for the next
//!   setup when the job did not end within the bounded wait after the flag.
//! - Descriptors: the unpack holds the root's handle and at most [`DIR_HANDLES`] other directory handles (any other directory is opened
//!   again from its parent's handle with no link followed), and the owner walk holds the handles of the directories on its current path
//!   only, so a tree of many directories fits agentd's open-files limit.

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Timespec, Timestamps};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The most bytes a path may have.
pub const MAX_PATH_BYTES: usize = 4096;
/// The most bytes a path segment may have.
pub const MAX_SEGMENT_BYTES: usize = 255;
/// The most segments a path may have.
pub const MAX_SEGMENTS: usize = 128;
/// The most members of one archive, whatever its record says.
pub const MAX_MEMBERS: u64 = 2_000_000;
/// The most decoded bytes of one archive (128 GiB), whatever its record says.
pub const MAX_DECODED: u64 = 128 << 30;
/// The largest file of one archive (16 GiB), whatever its record says.
pub const MAX_FILE: u64 = 16 << 30;
/// The largest payload of one extension header (64 KiB).
pub const MAX_EXTENSION: u64 = 64 << 10;
/// The most links one symlink's resolution may follow (the kernel's own limit).
pub const MAX_LINKS: usize = 40;
/// The window the decoder accepts: 2^27 bytes (128 MiB).
pub const WINDOW_LOG_MAX: u32 = 27;

const BLOCK: usize = 512;

/// What an archive holds, as its record states it and as the reader measures it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Counts {
    /// Every byte of the decoded stream: headers, padding and end blocks included.
    pub tar_bytes: u64,
    /// The sizes of all regular files, a hard link counted at full size.
    pub unpacked_bytes: u64,
    /// Every entry of the four kinds as it appears in the stream.
    pub members: u64,
    /// Regular files plus hard links.
    pub files: u64,
}

/// What a path of the seen set is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    /// A directory, explicit (with its time) or implied (`None`).
    Dir(Option<u64>),
    /// A regular file of the archive.
    File,
    /// The copy a hard link made.
    Copy,
    /// A symlink and its target text.
    Link(String),
}

fn io(what: &str, e: impl std::fmt::Display) -> String {
    format!("the unpack could not {what}: {e}")
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// Opens the directory `path` without following a link at its last segment.
pub fn open_dir(path: &Path) -> std::io::Result<OwnedFd> {
    rustix::fs::open(path, dir_flags(), Mode::empty()).map_err(Into::into)
}

/// Opens the directory `name` below `dir` without following a link.
pub fn open_dir_at(dir: impl AsFd, name: &str) -> std::io::Result<OwnedFd> {
    rustix::fs::openat(dir, name, dir_flags(), Mode::empty()).map_err(Into::into)
}

fn timespec(secs: u64, nanos: u32) -> Timespec {
    Timespec {
        tv_sec: i64::try_from(secs).unwrap_or(i64::MAX),
        tv_nsec: i64::from(nanos),
    }
}

fn set_time(fd: impl AsFd, secs: u64, nanos: u32) -> std::io::Result<()> {
    let t = timespec(secs, nanos);
    rustix::fs::futimens(
        fd,
        &Timestamps {
            last_access: t,
            last_modification: t,
        },
    )
    .map_err(Into::into)
}

/// The stop flag and the progress counter of the caller's watch. `stop_at` is the test seam of [`unpack_file_stop_at`]: once the counter
/// reaches it, the flag is set, so a test stops a pass at an exact step without a thread or a clock.
struct Watch<'a> {
    stop: &'a AtomicBool,
    progress: &'a AtomicU64,
    stop_at: u64,
}

impl Watch<'_> {
    /// `Err` once the flag is set: every pass looks here before its next block, step, symlink or directory.
    fn check(&self) -> Result<(), String> {
        if self.stop.load(Ordering::SeqCst) {
            Err(STOPPED.into())
        } else {
            Ok(())
        }
    }

    /// Adds `n` to the counter.
    fn add(&self, n: u64) {
        let now = self
            .progress
            .fetch_add(n, Ordering::Relaxed)
            .saturating_add(n);
        if now >= self.stop_at {
            self.stop.store(true, Ordering::SeqCst);
        }
    }
}

/// The words of an unpack the flag ended.
const STOPPED: &str = "the unpack was stopped";

/// The decoded stream: every byte counted, the record's `tarBytes` and [`MAX_DECODED`] as its ceiling, the stop flag looked at before
/// each read and every byte read added to the counter of the watch of progress.
struct Counted<'a, R> {
    inner: R,
    read: u64,
    ceiling: u64,
    watch: &'a Watch<'a>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.watch.check().map_err(std::io::Error::other)?;
        let n = self.inner.read(buf)?;
        self.read = self.read.saturating_add(n as u64);
        self.watch.add(n as u64);
        if self.read > self.ceiling {
            return Err(std::io::Error::other(format!(
                "the archive decodes to more than {} bytes",
                self.ceiling
            )));
        }
        Ok(n)
    }
}

impl<R: Read> Counted<'_, R> {
    /// One block, or `None` at the end of the stream before its first byte. A block cut short is an error.
    fn block(&mut self) -> Result<Option<[u8; BLOCK]>, String> {
        let mut b = [0u8; BLOCK];
        let mut got = 0;
        while got < BLOCK {
            match self.read(&mut b[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err("the tar stream ends inside a header".into()),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(stream_error(&e)),
            }
        }
        Ok(Some(b))
    }

    /// Exactly `n` bytes to `out` (a sink when `None`), then the padding to the next block.
    fn data(&mut self, n: u64, mut out: Option<&mut File>, buf: &mut [u8]) -> Result<(), String> {
        let mut left = n;
        while left > 0 {
            let want = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
            let got = match self.read(&mut buf[..want]) {
                Ok(0) => return Err("the tar stream ends inside a member".into()),
                Ok(g) => g,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(stream_error(&e)),
            };
            if let Some(f) = out.as_deref_mut() {
                f.write_all(&buf[..got])
                    .map_err(|e| io("write a file", e))?;
            }
            left -= got as u64;
        }
        self.skip_padding(n)
    }

    /// A payload of at most [`MAX_EXTENSION`] bytes, whole, with its padding read.
    fn payload(&mut self, n: u64) -> Result<Vec<u8>, String> {
        if n > MAX_EXTENSION {
            return Err(format!(
                "an extension header holds more than {MAX_EXTENSION} bytes"
            ));
        }
        let mut all = vec![0u8; n as usize];
        let mut got = 0usize;
        while got < all.len() {
            match self.read(&mut all[got..]) {
                Ok(0) => return Err("the tar stream ends inside an extension header".into()),
                Ok(g) => got += g,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(stream_error(&e)),
            }
        }
        self.skip_padding(n)?;
        Ok(all)
    }

    /// The padding after `n` bytes of data, to the next block.
    fn skip_padding(&mut self, n: u64) -> Result<(), String> {
        let pad = ((BLOCK as u64 - n % BLOCK as u64) % BLOCK as u64) as usize;
        let mut skip = [0u8; BLOCK];
        let mut done = 0usize;
        while done < pad {
            match self.read(&mut skip[done..pad]) {
                Ok(0) => return Err("the tar stream ends inside a member's padding".into()),
                Ok(g) => done += g,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(stream_error(&e)),
            }
        }
        Ok(())
    }
}

/// The words of a read that failed: the decoder's (a window past 2^27, bytes after the last frame, a frame cut short) or the stop's.
fn stream_error(e: &std::io::Error) -> String {
    let text = e.to_string();
    if text.contains("stopped") || text.contains("decodes to more than") {
        text
    } else {
        format!("the archive is not a zstd stream of the store's dialect ({text})")
    }
}

/// Whether a raw name is the root entry `./`, as the header carries it. Any other spelling (`.`, `.//`, `/`) is no root entry, and the path
/// rules refuse it.
fn is_root_name(raw: &[u8]) -> bool {
    raw == b"./"
}

/// The segments of a plain relative path of the archive, else why not.
pub fn plain_path(raw: &[u8], directory: bool) -> Result<Vec<String>, String> {
    let bad = |why: &str| format!("a path of the archive {why}");
    let text = std::str::from_utf8(raw).map_err(|_| bad("is not UTF-8"))?;
    if text.len() > MAX_PATH_BYTES {
        return Err(bad(&format!("is longer than {MAX_PATH_BYTES} bytes")));
    }
    if text.starts_with('/') {
        return Err(bad("is absolute"));
    }
    // The name as the header carries it: a trailing slash belongs to a directory entry alone (an old-style regular entry, type NUL, whose
    // name ends in a slash is a regular entry with a bad name, never a directory).
    if text.ends_with('/') && !directory {
        return Err(bad("ends in / and is not a directory"));
    }
    let text = text.strip_prefix("./").unwrap_or(text);
    let text = if directory {
        text.strip_suffix('/').unwrap_or(text)
    } else {
        text
    };
    let segments: Vec<&str> = text.split('/').collect();
    if segments.len() > MAX_SEGMENTS {
        return Err(bad(&format!("has more than {MAX_SEGMENTS} segments")));
    }
    for s in &segments {
        if s.is_empty() || *s == "." || *s == ".." {
            return Err(bad("has an empty, \".\" or \"..\" segment"));
        }
        if s.len() > MAX_SEGMENT_BYTES {
            return Err(bad(&format!(
                "has a segment longer than {MAX_SEGMENT_BYTES} bytes"
            )));
        }
        if s.contains('\\') || s.chars().any(char::is_control) {
            return Err(bad("holds a backslash or a control character"));
        }
        if !s.is_ascii() {
            return Err(bad("is not ASCII"));
        }
    }
    Ok(segments.into_iter().map(str::to_string).collect())
}

/// The most directory handles the unpack holds at once besides the root's ([`Tree::remember`]). An archive may hold up to [`MAX_MEMBERS`]
/// directories and agentd's soft open-files limit is 65,536 by default: one handle per directory would end such an unpack with EMFILE.
pub const DIR_HANDLES: usize = 64;

/// The staging tree: the root's handle, at most [`DIR_HANDLES`] handles of directories made below it (by their path; any other one is
/// opened again from its parent's handle with no link followed), and the seen set.
struct Tree {
    root: OwnedFd,
    dirs: HashMap<String, OwnedFd>,
    seen: HashMap<String, Kind>,
    /// Symlinks, in archive order: their path and target.
    links: Vec<(String, String)>,
}

impl Tree {
    /// Keeps `fd` as the handle of `path`; when [`DIR_HANDLES`] are held, every held one is closed first (each can be opened again).
    fn remember(&mut self, path: String, fd: OwnedFd) {
        if self.dirs.len() >= DIR_HANDLES {
            self.dirs.clear();
        }
        self.dirs.insert(path, fd);
    }

    /// A handle of the directory `segments` (the root for none), made with every missing parent; a path below a non-directory is refused.
    /// A directory whose handle is not held is opened again from its parent's handle, one segment at a time, with no link followed.
    fn dir(&mut self, segments: &[String]) -> Result<OwnedFd, String> {
        let mut prefixes: Vec<String> = Vec::with_capacity(segments.len());
        let mut path = String::new();
        for s in segments {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(s);
            prefixes.push(path.clone());
        }
        // The kinds along the path: every implied parent is in the seen set, so the first prefix that is not there ends the check.
        for p in &prefixes {
            match self.seen.get(p) {
                Some(Kind::Dir(_)) => {}
                None => break,
                Some(Kind::Link(_)) => {
                    return Err(format!(
                        "a member of the archive lies below the symlink {p:?}"
                    ));
                }
                Some(_) => {
                    return Err(format!("a member of the archive lies below the file {p:?}"));
                }
            }
        }
        // From the deepest held handle down.
        let start = prefixes
            .iter()
            .rposition(|p| self.dirs.contains_key(p))
            .map_or(0, |i| i + 1);
        for i in start..prefixes.len() {
            let s = segments[i].as_str();
            let made = !matches!(self.seen.get(&prefixes[i]), Some(Kind::Dir(_)));
            let fd = {
                let at = if i == 0 {
                    self.root.as_fd()
                } else {
                    self.dirs
                        .get(&prefixes[i - 1])
                        .map(AsFd::as_fd)
                        .ok_or_else(|| io("find a directory", &prefixes[i - 1]))?
                };
                if made {
                    rustix::fs::mkdirat(at, s, Mode::from_raw_mode(0o700))
                        .map_err(|e| io("make a directory", e))?;
                }
                open_dir_at(at, s).map_err(|e| io("open a directory", e))?
            };
            if made {
                self.seen.insert(prefixes[i].clone(), Kind::Dir(None));
            }
            // The parent's handle was used above; a clear of the held handles here never takes the one the next segment needs.
            self.remember(prefixes[i].clone(), fd);
        }
        let fd = match prefixes.last() {
            None => self.root.as_fd(),
            Some(p) => self
                .dirs
                .get(p)
                .map(AsFd::as_fd)
                .ok_or_else(|| io("find a directory", p))?,
        };
        fd.try_clone_to_owned()
            .map_err(|e| io("hold a directory", e))
    }

    /// Marks `path` as a member of kind `kind`; a path seen before is refused, except an implied directory that is now named.
    fn claim(&mut self, path: &str, kind: Kind) -> Result<(), String> {
        match (self.seen.get(path), &kind) {
            (None, _) => {}
            (Some(Kind::Dir(None)), Kind::Dir(_)) => {}
            _ => return Err(format!("the archive holds {path:?} more than once")),
        }
        // A symlink at a path that is the parent of an earlier member finds that path in the seen set (every implied parent is in it)
        // and is refused above; a later member below a symlink is refused by [`Tree::dir`].
        self.seen.insert(path.to_string(), kind);
        Ok(())
    }
}

/// One header of the stream with what its extension headers said: the path, the link target and the size.
struct Member {
    kind: tar::EntryType,
    path: Vec<u8>,
    link: Vec<u8>,
    size: u64,
    mode: u32,
    mtime: (u64, u32),
}

/// Every key of a PAX payload, in order; a payload that is no list of records is an error.
fn pax_keys(payload: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut rest = payload;
    let mut keys = Vec::new();
    while !rest.is_empty() {
        let space = rest
            .iter()
            .position(|b| *b == b' ')
            .ok_or("a PAX record has no length")?;
        let len: usize = std::str::from_utf8(&rest[..space])
            .ok()
            .and_then(|t| t.parse().ok())
            .ok_or("a PAX record has no length")?;
        if len <= space + 1 || len > rest.len() || rest[len - 1] != b'\n' {
            return Err("a PAX record is cut short".into());
        }
        let record = &rest[space + 1..len - 1];
        let eq = record
            .iter()
            .position(|b| *b == b'=')
            .ok_or("a PAX record has no '='")?;
        keys.push(record[..eq].to_vec());
        rest = &rest[len..];
    }
    Ok(keys)
}

/// The value of `key` in a PAX payload (`<len> <key>=<value>\n` records).
fn pax_value(payload: &[u8], key: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut rest = payload;
    let mut found = None;
    while !rest.is_empty() {
        let space = rest
            .iter()
            .position(|b| *b == b' ')
            .ok_or("a PAX record has no length")?;
        let len: usize = std::str::from_utf8(&rest[..space])
            .ok()
            .and_then(|t| t.parse().ok())
            .ok_or("a PAX record has no length")?;
        if len <= space + 1 || len > rest.len() || rest[len - 1] != b'\n' {
            return Err("a PAX record is cut short".into());
        }
        let record = &rest[space + 1..len - 1];
        let eq = record
            .iter()
            .position(|b| *b == b'=')
            .ok_or("a PAX record has no '='")?;
        if &record[..eq] == key {
            found = Some(record[eq + 1..].to_vec());
        }
        rest = &rest[len..];
    }
    Ok(found)
}

/// A PAX time (`seconds[.fraction]`), as seconds and nanoseconds; a negative time is the epoch.
fn pax_time(v: &[u8]) -> Option<(u64, u32)> {
    let t = std::str::from_utf8(v).ok()?;
    if t.starts_with('-') {
        return Some((0, 0));
    }
    let (s, f) = t.split_once('.').unwrap_or((t, ""));
    let secs = s.parse().ok()?;
    let digits: String = f.chars().take(9).collect();
    let nanos = if digits.is_empty() {
        0
    } else {
        format!("{digits:0<9}").parse().ok()?
    };
    Some((secs, nanos))
}

/// The C string at the start of `b` (to its first NUL).
fn c_str(b: &[u8]) -> Vec<u8> {
    b.iter().take_while(|c| **c != 0).copied().collect()
}

/// The next member of the stream with its extension headers applied; `None` at the end block.
fn next_member<R: Read>(s: &mut Counted<'_, R>) -> Result<Option<Member>, String> {
    let mut long_name: Option<Vec<u8>> = None;
    let mut long_link: Option<Vec<u8>> = None;
    let mut pax: Option<Vec<u8>> = None;
    loop {
        let Some(block) = s.block()? else {
            return Err("the tar stream ends without its end block".into());
        };
        if block.iter().all(|b| *b == 0) {
            if long_name.is_some() || long_link.is_some() || pax.is_some() {
                return Err("an extension header describes no member".into());
            }
            return Ok(None);
        }
        let h = tar::Header::from_byte_slice(&block);
        let sum: u32 = block[..148]
            .iter()
            .chain(&block[156..])
            .map(|b| u32::from(*b))
            .sum::<u32>()
            + 8 * 32;
        if h.cksum().ok() != Some(sum) {
            return Err("a tar header's checksum does not match".into());
        }
        let kind = h.entry_type();
        let size = h
            .entry_size()
            .map_err(|_| "a tar header's size is not a number".to_string())?;
        let slot = |slot: &mut Option<Vec<u8>>, v: Vec<u8>| {
            if slot.replace(v).is_some() {
                Err("two extension headers of one kind describe one member".to_string())
            } else {
                Ok(())
            }
        };
        match kind {
            tar::EntryType::GNULongName => slot(&mut long_name, c_str(&s.payload(size)?))?,
            tar::EntryType::GNULongLink => slot(&mut long_link, c_str(&s.payload(size)?))?,
            tar::EntryType::XHeader => slot(&mut pax, s.payload(size)?)?,
            tar::EntryType::XGlobalHeader => {
                // Only `comment` (what `git archive` writes): a global size, path or linkpath would change later members.
                let p = s.payload(size)?;
                if pax_keys(&p)?.iter().any(|k| k.as_slice() != b"comment") {
                    return Err("a PAX global header holds a key other than comment".into());
                }
            }
            _ => {
                let mut m = Member {
                    kind,
                    path: long_name
                        .take()
                        .unwrap_or_else(|| h.path_bytes().into_owned()),
                    link: long_link
                        .take()
                        .or_else(|| h.link_name_bytes().map(|c| c.into_owned()))
                        .unwrap_or_default(),
                    size,
                    mode: h.mode().unwrap_or(0),
                    mtime: (h.mtime().unwrap_or(0), 0),
                };
                if let Some(p) = pax.take() {
                    if let Some(v) = pax_value(&p, b"path")? {
                        m.path = v;
                    }
                    if let Some(v) = pax_value(&p, b"linkpath")? {
                        m.link = v;
                    }
                    if let Some(v) = pax_value(&p, b"size")? {
                        m.size = std::str::from_utf8(&v)
                            .ok()
                            .and_then(|t| t.parse().ok())
                            .ok_or("a PAX size is not a number")?;
                    }
                    if let Some(v) = pax_value(&p, b"mtime")? {
                        m.mtime = pax_time(&v).ok_or("a PAX time is not a number")?;
                    }
                }
                return Ok(Some(m));
            }
        }
    }
}

/// Where a symlink at `link` (its path) with the target `target` ends, resolved one segment at a time from the link's directory with at most
/// [`MAX_LINKS`] links followed. It must end inside the root at a member.
fn resolve(
    seen: &HashMap<String, Kind>,
    link: &str,
    target: &str,
    watch: &Watch<'_>,
) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("the symlink {link:?} {why}"));
    if target.is_empty() || target.starts_with('/') {
        return refuse("has an empty or absolute target");
    }
    let mut cur: Vec<&str> = link.split('/').collect();
    cur.pop();
    let mut queue: VecDeque<&str> = target.split('/').collect();
    let mut followed = 0usize;
    let mut at_end = false;
    while let Some(c) = queue.pop_front() {
        // One step of the watch: up to 40 links of up to 4 KiB each per symlink take long enough to count.
        watch.check()?;
        watch.add(1);
        if at_end {
            return refuse("passes through a file");
        }
        match c {
            "" | "." => continue,
            ".." => {
                if cur.pop().is_none() {
                    return refuse("leaves the root");
                }
                continue;
            }
            _ => {}
        }
        let mut next = cur.clone();
        next.push(c);
        match seen.get(&next.join("/")) {
            Some(Kind::Dir(_)) => cur = next,
            Some(Kind::File | Kind::Copy) => {
                cur = next;
                at_end = true;
            }
            Some(Kind::Link(t)) => {
                followed += 1;
                if followed > MAX_LINKS {
                    return refuse(&format!("follows more than {MAX_LINKS} links"));
                }
                if t.is_empty() || t.starts_with('/') {
                    return refuse("leads through a link with an absolute target");
                }
                for part in t.split('/').rev() {
                    queue.push_front(part);
                }
            }
            None => return refuse("dangles: its target is no member of the archive"),
        }
    }
    if cur.is_empty() {
        return refuse("ends at the root, which is no member");
    }
    Ok(())
}

/// How many unpacks this process began ([`unpack_file`]): a test proves with it that a refused archive never reached the extractor.
pub static STARTED: AtomicU64 = AtomicU64::new(0);

/// A regular file of the archive, for the hard links that name it: its size, mode and time.
#[derive(Clone, Copy)]
struct Made {
    size: u64,
    mode: u32,
    mtime: (u64, u32),
}

fn file_mode(archive_mode: u32) -> u32 {
    if archive_mode & 0o111 != 0 {
        0o755
    } else {
        0o644
    }
}

fn split(segments: &[String]) -> (&[String], &str) {
    let (name, parents) = segments
        .split_last()
        .map_or(("", &segments[..0]), |(n, p)| (n.as_str(), p));
    (parents, name)
}

fn new_file(dir: impl AsFd, name: &str) -> Result<File, String> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(|e| io("make a file", e))?;
    Ok(File::from(fd))
}

fn finish_file(f: &File, mode: u32, mtime: (u64, u32)) -> Result<(), String> {
    rustix::fs::fchmod(f, Mode::from_raw_mode(mode)).map_err(|e| io("set a file's mode", e))?;
    set_time(f, mtime.0, mtime.1).map_err(|e| io("set a file's time", e))
}

fn over(what: &str, got: u64, want: u64) -> String {
    format!("the archive holds {got} {what} and its record says {want}")
}

/// A count past the record's, found while the stream is read.
fn more_than(what: &str, want: u64) -> String {
    format!("the archive holds more {what} than the {want} its record says")
}

/// Copies `size` bytes of `from` to `to` (the copy a hard link makes): every block is added to `progress`, so a long copy is progress for
/// the watch, and `stop` ends the copy at its next block.
fn copy_counted(
    from: &mut File,
    to: &mut File,
    size: u64,
    buf: &mut [u8],
    watch: &Watch<'_>,
) -> Result<(), String> {
    let mut left = size;
    while left > 0 {
        watch.check()?;
        let want = usize::try_from(left).map_or(buf.len(), |l| l.min(buf.len()));
        let got = match from.read(&mut buf[..want]) {
            Ok(0) => return Err(io("copy a file", "the copy is short")),
            Ok(g) => g,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io("copy a file", e)),
        };
        to.write_all(&buf[..got])
            .map_err(|e| io("copy a file", e))?;
        left -= got as u64;
        watch.add(got as u64);
    }
    watch.check()
}

/// Unpacks the archive file `archive` into the empty directory `stage` and returns what it measured, which equals `want` (the record's
/// counts) or the read ends. `stop` ends the read at its next block of input or of a hard link's copy, the symlink resolution at its next
/// step, the symlink creation at its next symlink and the directory pass at its next directory; `progress` grows by every decoded byte,
/// every byte a hard link copies, every resolve step, every symlink made and every directory finished. On an error `stage` may hold a
/// part of the tree: the caller removes it.
pub fn unpack_file(
    archive: &Path,
    stage: &Path,
    want: &Counts,
    stop: &AtomicBool,
    progress: &AtomicU64,
) -> Result<Counts, String> {
    unpack_file_stop_at(archive, stage, want, stop, progress, u64::MAX)
}

/// [`unpack_file`] with the test seam of the watch: `stop` is set once `progress` reaches `stop_at` (`u64::MAX`: never), so a test stops
/// a pass at an exact step, without a thread or a clock.
pub fn unpack_file_stop_at(
    archive: &Path,
    stage: &Path,
    want: &Counts,
    stop: &AtomicBool,
    progress: &AtomicU64,
    stop_at: u64,
) -> Result<Counts, String> {
    STARTED.fetch_add(1, Ordering::SeqCst);
    let watch = Watch {
        stop,
        progress,
        stop_at,
    };
    let fd = rustix::fs::open(
        archive,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io("open the archive", e))?;
    let mut decoder = zstd::stream::read::Decoder::new(File::from(fd))
        .map_err(|e| io("start the zstd decoder", e))?;
    decoder
        .window_log_max(WINDOW_LOG_MAX)
        .map_err(|e| io("bound the zstd window", e))?;
    let mut s = Counted {
        inner: decoder,
        read: 0,
        ceiling: want.tar_bytes.min(MAX_DECODED),
        watch: &watch,
    };
    let mut tree = Tree {
        root: open_dir(stage).map_err(|e| io("open the staging folder", e))?,
        dirs: HashMap::new(),
        seen: HashMap::new(),
        links: Vec::new(),
    };
    let mut made: HashMap<String, Made> = HashMap::new();
    let mut got = Counts::default();
    let mut buf = vec![0u8; 1 << 20];
    // The record's unpacked bytes, members and files bound what is read while the stream is read (the room was measured for them): a member or a
    // file past the record's count ends the read at once, and every count is compared with the record again after the last member.
    let max_unpacked = want.unpacked_bytes;
    if want.members > MAX_MEMBERS {
        return Err(format!("the record names more than {MAX_MEMBERS} members"));
    }
    while let Some(m) = next_member(&mut s)? {
        got.members += 1;
        if got.members > MAX_MEMBERS {
            return Err(format!("the archive holds more than {MAX_MEMBERS} members"));
        }
        if got.members > want.members {
            return Err(more_than("members", want.members));
        }
        // The root entry `./` (`tar --format=posix -C <dir> -cf - .` writes it first): one member, no file, only once, only first and only
        // as a directory; it makes nothing, because the staging folder is the root.
        if is_root_name(&m.path) {
            if got.members != 1 || m.kind != tar::EntryType::Directory {
                return Err(
                    "the root entry ./ may only be the first member, once, as a directory".into(),
                );
            }
            s.data(m.size, None, &mut buf)?;
            continue;
        }
        match m.kind {
            tar::EntryType::Directory => {
                let segs = plain_path(&m.path, true)?;
                let path = segs.join("/");
                let was_implied = tree.seen.get(&path) == Some(&Kind::Dir(None));
                if !was_implied {
                    let (parents, name) = split(&segs);
                    let at = tree.dir(parents)?;
                    tree.claim(&path, Kind::Dir(Some(m.mtime.0)))?;
                    rustix::fs::mkdirat(&at, name, Mode::from_raw_mode(0o700))
                        .map_err(|e| io("make a directory", e))?;
                    let fd = open_dir_at(&at, name).map_err(|e| io("open a directory", e))?;
                    tree.remember(path.clone(), fd);
                } else {
                    tree.claim(&path, Kind::Dir(Some(m.mtime.0)))?;
                }
                s.data(m.size, None, &mut buf)?;
            }
            tar::EntryType::Regular => {
                let segs = plain_path(&m.path, false)?;
                let path = segs.join("/");
                let (parents, name) = split(&segs);
                let at = tree.dir(parents)?;
                tree.claim(&path, Kind::File)?;
                if m.size > MAX_FILE {
                    return Err(format!(
                        "the file {path:?} holds more than {MAX_FILE} bytes"
                    ));
                }
                got.files += 1;
                if got.files > want.files {
                    return Err(more_than("files", want.files));
                }
                got.unpacked_bytes = got.unpacked_bytes.saturating_add(m.size);
                if got.unpacked_bytes > max_unpacked {
                    return Err(over(
                        "more unpacked bytes",
                        got.unpacked_bytes,
                        want.unpacked_bytes,
                    ));
                }
                let mut f = new_file(&at, name)?;
                s.data(m.size, Some(&mut f), &mut buf)?;
                let mode = file_mode(m.mode);
                finish_file(&f, mode, m.mtime)?;
                made.insert(
                    path,
                    Made {
                        size: m.size,
                        mode,
                        mtime: m.mtime,
                    },
                );
            }
            tar::EntryType::Link => {
                let segs = plain_path(&m.path, false)?;
                let path = segs.join("/");
                let target = plain_path(&m.link, false)?.join("/");
                let Some(src) = made.get(&target).copied() else {
                    return Err(format!(
                        "the hard link {path:?} names no earlier regular file of the archive"
                    ));
                };
                got.files += 1;
                if got.files > want.files {
                    return Err(more_than("files", want.files));
                }
                got.unpacked_bytes = got.unpacked_bytes.saturating_add(src.size);
                if got.unpacked_bytes > max_unpacked {
                    return Err(over(
                        "more unpacked bytes",
                        got.unpacked_bytes,
                        want.unpacked_bytes,
                    ));
                }
                s.data(m.size, None, &mut buf)?;
                let tsegs: Vec<String> = target.split('/').map(str::to_string).collect();
                let (tparents, tname) = split(&tsegs);
                let from_dir = tree.dir(tparents)?;
                let (parents, name) = split(&segs);
                let at = tree.dir(parents)?;
                tree.claim(&path, Kind::Copy)?;
                let from = rustix::fs::openat(
                    &from_dir,
                    tname,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|e| io("open a file to copy", e))?;
                let mut from = File::from(from);
                let mut to = new_file(&at, name)?;
                copy_counted(&mut from, &mut to, src.size, &mut buf, &watch)?;
                finish_file(&to, src.mode, src.mtime)?;
            }
            tar::EntryType::Symlink => {
                let segs = plain_path(&m.path, false)?;
                let path = segs.join("/");
                let target = String::from_utf8(m.link.clone())
                    .map_err(|_| format!("the symlink {path:?} has a target that is not UTF-8"))?;
                if target.len() > MAX_PATH_BYTES || target.chars().any(char::is_control) {
                    return Err(format!(
                        "the symlink {path:?} has a target that is not plain"
                    ));
                }
                let (parents, _) = split(&segs);
                tree.dir(parents)?;
                tree.claim(&path, Kind::Link(target.clone()))?;
                tree.links.push((path, target));
                s.data(m.size, None, &mut buf)?;
            }
            other => {
                return Err(format!(
                    "the archive holds a member of a kind that is refused ({other:?}): only files, hard links, symlinks and directories"
                ));
            }
        }
    }
    // After the end block: only zero bytes, read to the decoder's end.
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(stream_error(&e)),
        };
        if buf[..n].iter().any(|b| *b != 0) {
            return Err(
                "the archive holds bytes other than zero after the end of its tar stream".into(),
            );
        }
    }
    for (path, target) in &tree.links {
        resolve(&tree.seen, path, target, &watch)?;
    }
    got.tar_bytes = s.read;
    for (what, g, w) in [
        ("members", got.members, want.members),
        ("files", got.files, want.files),
        ("unpacked bytes", got.unpacked_bytes, want.unpacked_bytes),
        ("decoded bytes", got.tar_bytes, want.tar_bytes),
    ] {
        if g != w {
            return Err(over(what, g, w));
        }
    }
    let links = std::mem::take(&mut tree.links);
    for (path, target) in &links {
        watch.check()?;
        let segs: Vec<String> = path.split('/').map(str::to_string).collect();
        let (parents, name) = split(&segs);
        let at = tree.dir(parents)?;
        rustix::fs::symlinkat(target.as_str(), &at, name).map_err(|e| io("make a symlink", e))?;
        watch.add(1);
    }
    // The last pass: every directory gets 0755 and its time, deepest first, after its symlinks exist. Each directory is one step of the
    // watch, the root the last.
    let mut dirs: Vec<(String, Option<u64>)> = tree
        .seen
        .iter()
        .filter_map(|(p, k)| match k {
            Kind::Dir(t) => Some((p.clone(), *t)),
            _ => None,
        })
        .collect();
    // Deepest first, and by path within one depth, so siblings follow one another and their parent's handle is still held.
    dirs.sort_by(|(a, _), (b, _)| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| a.cmp(b))
    });
    for (p, t) in dirs {
        watch.check()?;
        let segs: Vec<String> = p.split('/').map(str::to_string).collect();
        let fd = tree.dir(&segs)?;
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o755))
            .map_err(|e| io("set a directory's mode", e))?;
        if let Some(t) = t {
            set_time(&fd, t, 0).map_err(|e| io("set a directory's time", e))?;
        }
        watch.add(1);
    }
    watch.check()?;
    rustix::fs::fchmod(&tree.root, Mode::from_raw_mode(0o755))
        .map_err(|e| io("set the root's mode", e))?;
    watch.add(1);
    Ok(got)
}

/// Gives every path of the tree at `root` (the root included) to `owner` without following a link: each entry is changed relative to its
/// directory's handle with `AT_SYMLINK_NOFOLLOW`, and only directories opened with `O_NOFOLLOW` are entered. Returns the paths changed.
pub fn give_tree(root: &Path, owner: (u32, u32)) -> Result<u64, String> {
    give_tree_counted(root, owner, &AtomicBool::new(false), &AtomicU64::new(0))
}

/// [`give_tree`] for the watch of progress: every path changed adds one to `progress`, and `stop` ends the walk at its next path.
pub fn give_tree_counted(
    root: &Path,
    owner: (u32, u32),
    stop: &AtomicBool,
    progress: &AtomicU64,
) -> Result<u64, String> {
    let (uid, gid) = (
        rustix::fs::Uid::from_raw(owner.0),
        rustix::fs::Gid::from_raw(owner.1),
    );
    walk_tree(root, stop, progress, &mut |dir, name| match name {
        None => rustix::fs::fchown(dir, Some(uid), Some(gid))
            .map_err(|e| io("give a directory to the engine", e)),
        Some(n) => rustix::fs::chownat(dir, n, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| io("give a path to the engine", e)),
    })
}

/// The names of one directory read, `.` and `..` left out. An entry the read could not give is an error, never a path passed over.
pub fn names_of(
    entries: impl Iterator<Item = Result<(std::ffi::CString, FileType), rustix::io::Errno>>,
) -> Result<Vec<(std::ffi::CString, FileType)>, String> {
    let mut names = Vec::new();
    for e in entries {
        let (name, kind) = e.map_err(|e| io("list a directory", e))?;
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            names.push((name, kind));
        }
    }
    Ok(names)
}

/// Visits the directory `root` (`visit(root, None)`) and then every path below it (`visit(its directory, Some(name))`) without following a
/// link: only directories opened with `O_NOFOLLOW` from their parent's handle are entered. A directory's names are read whole before any
/// of them is visited, and the walk holds the handles of the directories on its current path only, so a tree of many directories needs
/// no more descriptors than it is deep. Every visit adds one to `progress`; `stop` ends the walk before its next path. Returns the visits.
pub fn walk_tree<F>(
    root: &Path,
    stop: &AtomicBool,
    progress: &AtomicU64,
    visit: &mut F,
) -> Result<u64, String>
where
    F: FnMut(std::os::fd::BorrowedFd<'_>, Option<&std::ffi::CStr>) -> Result<(), String>,
{
    let stopped = || -> Result<(), String> {
        if stop.load(Ordering::SeqCst) {
            Err("the owner change was stopped".into())
        } else {
            Ok(())
        }
    };
    let read = |dir: &OwnedFd| -> Result<VecDeque<std::ffi::CString>, String> {
        let entries = rustix::fs::Dir::read_from(dir)
            .map_err(|e| io("list a directory", e))?
            .map(|r| r.map(|e| (e.file_name().to_owned(), e.file_type())));
        Ok(names_of(entries)?.into_iter().map(|(n, _)| n).collect())
    };
    stopped()?;
    let top = open_dir(root).map_err(|e| io("open a toolchain to give it to the engine", e))?;
    visit(top.as_fd(), None)?;
    let mut visits = 1u64;
    progress.fetch_add(1, Ordering::Relaxed);
    let names = read(&top)?;
    // One frame per directory on the current path: its handle and the names not visited yet.
    let mut path: Vec<(OwnedFd, VecDeque<std::ffi::CString>)> = vec![(top, names)];
    while let Some((dir, names)) = path.last_mut() {
        let Some(name) = names.pop_front() else {
            path.pop();
            continue;
        };
        stopped()?;
        visit(dir.as_fd(), Some(name.as_c_str()))?;
        visits += 1;
        progress.fetch_add(1, Ordering::Relaxed);
        let st = rustix::fs::statat(&*dir, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| io("look at a path", e))?;
        if FileType::from_raw_mode(st.st_mode) == FileType::Directory {
            let fd = rustix::fs::openat(&*dir, name.as_c_str(), dir_flags(), Mode::empty())
                .map_err(|e| io("open a directory", e))?;
            let below = read(&fd)?;
            path.push((fd, below));
        }
    }
    Ok(visits)
}

/// Removes `path` and everything below it when it is there (the staging folder of a failed unpack, a downloaded file). The standard
/// library's removal does not follow a link inside the tree.
pub fn remove(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}
