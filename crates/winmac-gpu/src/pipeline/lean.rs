//! Translated programs that wait on disk (`WINMAC_LEAN_SHADERS=1`, or `programs` for this half alone; the other half is
//! the bridge's, `tools/metal/bridge/ir-library.h`).
//!
//! A translated program is needed to make a pipeline and never again, except for the rare variant of a pipeline made
//! later. Yet every one stayed in memory for the whole run: some 6,000 of them, 33 KiB each. The shader cache has the
//! same bytes in a file. So once a pipeline is made, its programs' bytes are let go ([`Program::release`]), and whoever
//! wants them after all gets them out of that file ([`Program::bytes`]).
//!
//! Nothing is let go on trust: the file is read and compared first, and a program it does not hold byte for byte (a
//! replacement, a linked pair, a cache that could not be written) stays in memory. What is read back is checked again.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Whether programs wait on disk. Only with the Metal backend: the D3D12 path hands out pointers into them.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| wanted(std::env::var("WINMAC_LEAN_SHADERS").ok().as_deref()) && crate::metal::on())
}

fn wanted(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "programs"))
}

static RELEASED: AtomicU64 = AtomicU64::new(0);
static RELEASED_BYTES: AtomicU64 = AtomicU64::new(0);
static READ_BACK: AtomicU64 = AtomicU64::new(0);
static KEPT: AtomicU64 = AtomicU64::new(0);

/// Programs let go, their bytes, how often one was read back, and programs kept because their file does not hold them.
pub(crate) fn counts() -> [u64; 4] {
    [&RELEASED, &RELEASED_BYTES, &READ_BACK, &KEPT].map(|n| n.load(Ordering::Relaxed))
}

/// The bytes of one translated program, in memory or in its cache entry.
pub(crate) struct Program {
    held: Mutex<Option<Arc<Vec<u8>>>>,
    /// The cache entry the translation came from or went to.
    entry: Option<PathBuf>,
    /// Set once the entry was seen to hold the program: its length and BLAKE3. `None`: it does not.
    checked: OnceLock<Option<(usize, blake3::Hash)>>,
}

impl Program {
    pub(crate) fn new(bytes: Vec<u8>, entry: Option<PathBuf>) -> Self {
        Self { held: Mutex::new(Some(Arc::new(bytes))), entry, checked: OnceLock::new() }
    }

    /// The program. Empty, and said in the log, when its file is gone since: the pipeline is then refused like one
    /// whose container is broken.
    pub(crate) fn bytes(&self) -> Arc<Vec<u8>> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(bytes) = &*held {
            return bytes.clone();
        }
        READ_BACK.fetch_add(1, Ordering::Relaxed);
        let known = self.checked.get().copied().flatten();
        let read = known.zip(self.entry.as_deref()).and_then(|((len, hash), path)| {
            read_program(path).filter(|b| b.len() == len && blake3::hash(b) == hash)
        });
        let Some(read) = read else {
            tracing::warn!(entry = ?self.entry, "WINMAC_LEAN_SHADERS: a program's cache entry is gone or changed; its pipeline is not made");
            return Arc::default();
        };
        held.insert(Arc::new(read)).clone()
    }

    /// Lets go of the bytes if the cache entry holds them too.
    pub(crate) fn release(&self) {
        let Some(path) = self.entry.as_deref() else { return };
        let bytes = self.held.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(bytes) = bytes else { return };
        let mut first = false;
        // Without the lock: another pipeline may want the bytes while the file is read.
        let there = self.checked.get_or_init(|| {
            first = true;
            read_program(path).is_some_and(|b| b == *bytes).then(|| (bytes.len(), blake3::hash(&bytes)))
        });
        if there.is_none() {
            KEPT.fetch_add(u64::from(first), Ordering::Relaxed);
            return;
        }
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if first {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            RELEASED_BYTES.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    fn in_memory(&self) -> bool {
        self.held.lock().unwrap().is_some()
    }
}

/// The program in a cache entry (`crate::shader_cache`: "VSH2", the stage, the program's length, the program).
fn read_program(path: &Path) -> Option<Vec<u8>> {
    let mut entry = crate::read_file(path).ok()?;
    let len = u32::from_le_bytes(entry.get(8..12)?.try_into().ok()?) as usize;
    if &entry[..4] != b"VSH2" || entry.len() < 12 + len {
        return None;
    }
    entry.truncate(12 + len);
    entry.drain(..12);
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(program: &[u8]) -> Vec<u8> {
        [b"VSH2".as_slice(), &7u32.to_le_bytes(), &(program.len() as u32).to_le_bytes(), program, b"the interface"].concat()
    }

    #[test]
    fn a_program_goes_and_comes_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry");
        let program: Vec<u8> = (0..70_000u32).map(|n| (n * 31 % 251) as u8).collect();
        std::fs::write(&path, entry(&program)).unwrap();
        let p = Program::new(program.clone(), Some(path.clone()));
        // Someone who still builds with it keeps his copy.
        let building = p.bytes();
        p.release();
        assert!(!p.in_memory());
        assert_eq!(*building, program);
        assert_eq!(*p.bytes(), program);
        // It is in memory again after a read, and goes again.
        assert!(p.in_memory());
        p.release();
        assert!(!p.in_memory());
        // A file that is gone or changed gives nothing, never something else.
        std::fs::write(&path, entry(&program[1..])).unwrap();
        assert!(p.bytes().is_empty());
        std::fs::remove_file(&path).unwrap();
        assert!(p.bytes().is_empty());
    }

    #[test]
    fn what_the_cache_does_not_hold_stays_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry");
        for file in [entry(b"another program"), b"VSHE refused".to_vec(), entry(b"it")[..13].to_vec(), Vec::new()] {
            std::fs::write(&path, file).unwrap();
            let p = Program::new(b"it".to_vec(), Some(path.clone()));
            p.release();
            p.release();
            assert!(p.in_memory());
            assert_eq!(*p.bytes(), b"it");
        }
        for entry in [None, Some(dir.path().join("missing"))] {
            let p = Program::new(b"it".to_vec(), entry);
            p.release();
            assert_eq!(*p.bytes(), b"it");
        }
    }

    #[test]
    fn many_builders_and_releases_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry");
        let program = vec![9u8; 40_000];
        std::fs::write(&path, entry(&program)).unwrap();
        let p = Program::new(program.clone(), Some(path));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..200 {
                        assert_eq!(*p.bytes(), program);
                        p.release();
                    }
                });
            }
        });
    }

    #[test]
    fn the_switch() {
        for (value, on) in [(None, false), (Some("0"), false), (Some(""), false), (Some("1"), true), (Some("programs"), true), (Some("libraries"), false)] {
            assert_eq!(wanted(value), on, "{value:?}");
        }
    }
}
