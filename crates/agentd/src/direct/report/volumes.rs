//! The volumes the clean-checkout report writes to, and their figures (issue 1346).
//!
//! [`VolumeProbe`] reads one volume: its size, the free bytes and the free inodes an unprivileged writer can use, and what kind it is. Every
//! report reads the machine ([`Statvfs`]); a test gives figures of its own, so no test fills a disk. [`DISK_RULE`] holds the probe and the
//! stage's low mark for the steps of one report.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a volume is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKind {
    /// A disk of the machine.
    Disk,
    /// The machine's memory (`tmpfs`, `ramfs`).
    Memory,
    /// Another machine's or the platform's storage (NFS, FUSE, 9p): its figures say nothing about a limit it has.
    Network,
}

/// One reading of a volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    /// The device number: two paths with the same one are on the same volume.
    pub device: u64,
    /// Bytes.
    pub size: u64,
    /// Bytes an unprivileged writer can use.
    pub free: u64,
    /// All inodes; 0 on a file system that has no fixed number.
    pub inodes: u64,
    pub free_inodes: u64,
    pub kind: VolumeKind,
}

/// Who reads the figures of the volume that holds a path.
pub trait VolumeProbe: Send + Sync + std::fmt::Debug {
    /// `None` when the path or its volume cannot be read.
    fn read(&self, path: &Path) -> Option<Volume>;
}

/// The machine's own figures: `stat`, `statvfs` and `statfs`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Statvfs;

/// The type numbers of `statfs(2)` for the file systems in memory: `tmpfs` and `ramfs`.
const MEMORY: [u64; 2] = [0x0102_1994, 0x8584_58f6];
/// The type numbers of `statfs(2)` for NFS, FUSE and 9p.
const NETWORK: [u64; 3] = [0x6969, 0x6573_5546, 0x0102_1997];

impl VolumeProbe for Statvfs {
    fn read(&self, path: &Path) -> Option<Volume> {
        let device = std::fs::metadata(path).ok()?.dev();
        let s = rustix::fs::statvfs(path).ok()?;
        // A volume that is mounted read-only takes no write, so no command can have filled it.
        if s.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY) {
            return None;
        }
        // The number is 32 bits wide whatever the field's type is on this machine.
        let kind = rustix::fs::statfs(path).ok()?.f_type as u64 & 0xffff_ffff;
        Some(Volume {
            device,
            size: s.f_blocks.saturating_mul(s.f_frsize),
            free: s.f_bavail.saturating_mul(s.f_frsize),
            inodes: s.f_files,
            free_inodes: s.f_favail,
            kind: if MEMORY.contains(&kind) {
                VolumeKind::Memory
            } else if NETWORK.contains(&kind) {
                VolumeKind::Network
            } else {
                VolumeKind::Disk
            },
        })
    }
}

/// How a report reads its volumes and when it calls one short of room.
#[derive(Clone, Debug)]
pub struct DiskRule {
    pub probe: Arc<dyn VolumeProbe>,
    /// The stage's low mark in MiB (`AGENTD_DISK_LOW_MB`).
    pub low_mb: u64,
}

impl Default for DiskRule {
    fn default() -> Self {
        Self {
            probe: Arc::new(Statvfs),
            low_mb: crate::direct::disk::DEFAULT_LOW_MB,
        }
    }
}

tokio::task_local! {
    /// The rule of the report whose task this is; unset, the machine's figures and the default mark ([`rule`]).
    pub static DISK_RULE: DiskRule;
}

/// The rule of this task's report.
pub fn rule() -> DiskRule {
    DISK_RULE.try_with(Clone::clone).unwrap_or_default()
}

/// Fewer free inodes than this is short of room, or an eighth of all inodes on a small volume.
const INODES_LOW: u64 = 1024;
/// Less than this is nothing left: bytes (or a 64th of a small volume) and inodes. A failure on such a volume is named also when the output
/// says nothing about the disk.
const BYTES_NONE: u64 = 16 << 20;
const INODES_NONE: u64 = 16;

impl Volume {
    /// Nothing is left of its bytes or its inodes.
    pub fn empty(&self) -> bool {
        self.free < BYTES_NONE.min(self.size / 64)
            || (self.inodes > 0 && self.free_inodes < INODES_NONE.min(self.inodes / 64))
    }

    /// Below its mark: `low_mb` MiB (0 switches this part off), or an eighth of a volume smaller than eight times that, or few inodes, or empty.
    pub fn below(&self, low_mb: u64) -> bool {
        self.empty()
            || self.free < low_mb.saturating_mul(1 << 20).min(self.size / 8)
            || (self.inodes > 0 && self.free_inodes < INODES_LOW.min(self.inodes / 8))
    }

    /// `<n> of <n> MiB and <n> of <n> inodes free`; without the inodes where the file system has no fixed number.
    pub fn figures(&self) -> String {
        let bytes = format!("{} of {} MiB", self.free >> 20, self.size >> 20);
        if self.inodes == 0 {
            return format!("{bytes} free");
        }
        format!(
            "{bytes} and {} of {} inodes free",
            self.free_inodes, self.inodes
        )
    }
}

/// `places` with the one that has more room first: a later place goes in front only when it is on another volume, a disk of the machine that is
/// not below its mark, with more free bytes than the first. A first place that cannot be read stays first.
pub fn roomiest<'a>(rule: &DiskRule, places: &[&'a Path]) -> Vec<&'a Path> {
    let mut out = places.to_vec();
    let Some(mut best) = out.first().and_then(|p| rule.probe.read(p)) else {
        return out;
    };
    for i in 1..out.len() {
        if let Some(v) = rule.probe.read(out[i])
            && v.device != best.device
            && v.kind == VolumeKind::Disk
            && !v.below(rule.low_mb)
            && v.free > best.free
        {
            best = v;
            out[..=i].rotate_right(1);
        }
    }
    out
}

/// How long one reading of the volumes may take; a reading that takes longer says nothing.
const READ_LIMIT: Duration = Duration::from_secs(2);
/// How often the volumes are read while a command runs.
const EVERY: Duration = Duration::from_secs(1);

/// How the disk stood for a command that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskState {
    /// The volume that was without room; `None` when only the command's words say so.
    pub low: Option<Low>,
    /// The volume in words, its figures at that time and before the command.
    pub volume: String,
    /// `None` when no volume could be read.
    pub figures: Option<Volume>,
    pub before: Option<Volume>,
    /// A volume is still without any room behind the command: what a later command prints says nothing then.
    pub still_empty: bool,
}

/// A volume that was empty of room, or below its mark, when a command failed or while it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Low {
    /// `when the command failed` or `while the command ran`.
    pub when: &'static str,
    /// Nothing was left ([`Volume::empty`]), so it was full; else it was short of room ([`Volume::below`]).
    pub empty: bool,
}

impl DiskState {
    /// `<figures> on <volume>`.
    pub fn words(&self) -> String {
        match self.figures {
            Some(v) => format!("{} on {}", v.figures(), self.volume),
            None => "no figures of a volume that could be read".to_string(),
        }
    }
}

/// One place a command writes to.
#[derive(Clone, Debug)]
pub struct Place {
    /// The volume in words.
    pub name: String,
    pub path: PathBuf,
    /// A scratch folder every process shares: whether the command writes there is not known, so its volume counts only when the output names
    /// the full disk.
    pub shared: bool,
}

/// The volumes one command writes to, read before it, while it runs, when it names the full disk, when it ends and behind it.
#[derive(Debug)]
pub struct Watched {
    rule: DiskRule,
    /// Each volume once, by its first place. The first is the report's own.
    places: Arc<Vec<Place>>,
    before: Vec<Option<Volume>>,
    /// The readings while the command ran in which a volume was below its mark, the lowest of each volume.
    during: Arc<Mutex<Vec<Option<Volume>>>>,
    ended: Vec<Option<Volume>>,
    sampler: Option<tokio::task::JoinHandle<()>>,
    /// The reading [`Watched::named`] asked for.
    at_words: Option<tokio::task::JoinHandle<()>>,
}

/// One reading of `places`; `None` when it took longer than [`READ_LIMIT`].
async fn read_all(rule: &DiskRule, places: &Arc<Vec<Place>>) -> Option<Vec<Option<Volume>>> {
    let (probe, all) = (rule.probe.clone(), places.clone());
    let read =
        tokio::task::spawn_blocking(move || all.iter().map(|p| probe.read(&p.path)).collect());
    tokio::time::timeout(READ_LIMIT, read).await.ok()?.ok()
}

/// Keeps in `lowest` the reading of each volume with the least room: an empty one before any other, else the fewest free bytes.
fn keep_lowest(lowest: &Mutex<Vec<Option<Volume>>>, read: Vec<Option<Volume>>) {
    let mut lowest = lowest
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (kept, now) in lowest.iter_mut().zip(read) {
        let Some(now) = now else { continue };
        if kept.is_none_or(|k| (!now.empty(), now.free) < (!k.empty(), k.free)) {
            *kept = Some(now);
        }
    }
}

impl Watched {
    /// Reads the volumes of `places` (the report's own first) and goes on reading them until the command has ended.
    pub async fn start(rule: DiskRule, places: Vec<Place>) -> Self {
        let all = Arc::new(places);
        let read = read_all(&rule, &all).await.unwrap_or_default();
        let mut seen: Vec<u64> = Vec::new();
        let (mut places, mut before) = (Vec::new(), Vec::new());
        for (place, volume) in all.iter().zip(read) {
            if let Some(v) = volume
                && !seen.contains(&v.device)
            {
                seen.push(v.device);
                places.push(place.clone());
                before.push(Some(v));
            }
        }
        let places = Arc::new(places);
        let during = Arc::new(Mutex::new(vec![None; places.len()]));
        let sampler = {
            let (rule, places, during) = (rule.clone(), places.clone(), during.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(EVERY).await;
                    // A volume that does not answer is not asked again: each such reading holds a thread.
                    let Some(read) = read_all(&rule, &places).await else {
                        break;
                    };
                    keep_lowest(&during, read);
                }
            })
        };
        Self {
            rule,
            ended: vec![None; places.len()],
            places,
            before,
            during,
            sampler: Some(sampler),
            at_words: None,
        }
    }

    /// Asks for a reading while the command runs, once: it has just named the full disk. The command's output is read on meanwhile.
    pub fn named(&mut self) {
        if self.at_words.is_some() {
            return;
        }
        let (rule, places, during) = (self.rule.clone(), self.places.clone(), self.during.clone());
        self.at_words = Some(tokio::spawn(async move {
            if let Some(read) = read_all(&rule, &places).await {
                keep_lowest(&during, read);
            }
        }));
    }

    /// Whether a reading while the command ran or when it ended has a volume with nothing left.
    pub fn short(&self) -> bool {
        let during = self
            .during
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let empty = |readings: &[Option<Volume>]| {
            let mut own = readings.iter().zip(self.places.iter());
            own.any(|(v, place)| !place.shared && v.is_some_and(|v| v.empty()))
        };
        empty(&self.ended) || empty(&during)
    }

    /// The reading when the command ended.
    pub async fn ended(&mut self) {
        if let Some(s) = self.sampler.take() {
            s.abort();
        }
        // The reading has a limit of its own ([`READ_LIMIT`]).
        if let Some(words) = self.at_words.as_mut() {
            let _ = words.await;
        }
        self.ended = read_all(&self.rule, &self.places).await.unwrap_or_default();
    }

    /// How the disk stood for a command that failed, with a last reading; `words`: its output named the full disk. `None` when nothing says
    /// that the disk was without room. A volume was full when nothing was left of it, and short of room when it was below its mark and the output
    /// named the full disk; a reading of a full volume goes before every reading of a short one.
    pub async fn failed(&self, words: bool) -> Option<DiskState> {
        let after = read_all(&self.rule, &self.places).await.unwrap_or_default();
        let told = |i: usize| words || !self.places[i].shared;
        let full = |(i, v): (usize, &Option<Volume>)| told(i) && v.is_some_and(|v| v.empty());
        let short = |(_, v): (usize, &Option<Volume>)| {
            words && v.is_some_and(|v| v.below(self.rule.low_mb))
        };
        let still_empty = after.iter().enumerate().any(full);
        let state = |i: usize, low, figures| DiskState {
            low,
            volume: self.places[i].name.clone(),
            figures: Some(figures),
            before: self.before[i],
            still_empty,
        };
        let during = self
            .during
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let readings = [
            (&self.ended, "when the command failed"),
            (&after, "when the command failed"),
            (&during, "while the command ran"),
        ];
        for empty in [true, false] {
            for (volumes, when) in readings {
                let mut volumes_of = volumes.iter().enumerate();
                let at = if empty {
                    volumes_of.position(full)
                } else {
                    volumes_of.position(short)
                };
                if let Some(i) = at {
                    return Some(state(i, Some(Low { when, empty }), volumes[i]?));
                }
            }
        }
        if !words {
            return None;
        }
        let own = self.ended.first().copied().flatten();
        Some(match own.or(self.before.first().copied().flatten()) {
            Some(figures) => state(0, None, figures),
            None => DiskState {
                low: None,
                volume: String::new(),
                figures: None,
                before: None,
                still_empty,
            },
        })
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        for task in [self.sampler.take(), self.at_words.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
    }
}
