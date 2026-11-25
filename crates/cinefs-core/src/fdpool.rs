//! Process-wide pool of open source files, so the number of file descriptors stays bounded no
//! matter how many clips are mounted.
//!
//! Clips keep only paths ([`ChunkFiles`]). A read borrows the file from the pool, opening it on a
//! miss and closing the least recently used one when the pool is full. The handle is an `Arc`, so
//! evicting a file another thread is still reading from only closes it once that read finishes.
//! macOS GUI apps start with a 256 descriptor limit, which used to run out at ~100 clips.

use crate::read_exact_at;
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Most files kept open at once. Well under the 256 macOS default, leaving room for sockets,
/// logs and the files Resolve-side caches open.
const MAX_OPEN: usize = 128;

struct Pool {
    files: HashMap<PathBuf, (Arc<File>, u64)>,
    tick: u64,
}

fn pool() -> &'static Mutex<Pool> {
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(Pool { files: HashMap::new(), tick: 0 }))
}

fn lock() -> std::sync::MutexGuard<'static, Pool> {
    pool().lock().unwrap_or_else(|e| e.into_inner())
}

impl Pool {
    fn insert(&mut self, path: &Path, file: Arc<File>) {
        if self.files.len() >= MAX_OPEN {
            if let Some(oldest) = self.files.iter().min_by_key(|(_, (_, t))| *t).map(|(p, _)| p.clone()) {
                self.files.remove(&oldest);
            }
        }
        self.tick += 1;
        self.files.insert(path.to_path_buf(), (file, self.tick));
    }
}

/// Returns an open handle for `path`, opening it (and possibly evicting another) on a miss.
/// The file is opened outside the lock so a slow volume does not stall reads of other clips.
fn get(path: &Path) -> io::Result<Arc<File>> {
    {
        let mut p = lock();
        p.tick += 1;
        let tick = p.tick;
        if let Some((f, t)) = p.files.get_mut(path) {
            *t = tick;
            return Ok(f.clone());
        }
    }
    let file = Arc::new(File::open(path)?);
    let mut p = lock();
    if let Some((f, _)) = p.files.get(path) {
        return Ok(f.clone()); // another thread opened it meanwhile
    }
    p.insert(path, file.clone());
    Ok(file)
}

/// The source files of one clip (`.MLV` + `.M00`.. chunks, or a single `.mcraw` / `.braw`).
pub(crate) struct ChunkFiles {
    paths: Vec<PathBuf>,
}

impl ChunkFiles {
    /// Opens every chunk once so a missing or unreadable file still fails the clip at mount time.
    pub(crate) fn open(paths: &[PathBuf]) -> io::Result<Self> {
        for p in paths {
            get(p)?;
        }
        Ok(Self { paths: paths.to_vec() })
    }

    /// Wraps a file the caller already opened while parsing, handing it to the pool.
    pub(crate) fn adopt(path: &Path, file: File) -> Self {
        let mut p = lock();
        if !p.files.contains_key(path) {
            p.insert(path, Arc::new(file));
        }
        Self { paths: vec![path.to_path_buf()] }
    }

    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    pub(crate) fn file_len(&self, idx: usize) -> io::Result<u64> {
        Ok(get(self.path(idx)?)?.metadata()?.len())
    }

    pub(crate) fn read_exact_at(&self, idx: usize, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let file = get(self.path(idx)?)?;
        read_exact_at(&file, buf, offset)
    }

    fn path(&self, idx: usize) -> io::Result<&Path> {
        self.paths.get(idx).map(PathBuf::as_path).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("chunk {idx} out of range"))
        })
    }
}

impl Drop for ChunkFiles {
    /// Closes this clip's files on unmount, so the source drive can be ejected.
    fn drop(&mut self) {
        let mut p = lock();
        for path in &self.paths {
            p.files.remove(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cinefs-fdpool-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        File::create(&path).unwrap().write_all(bytes).unwrap();
        path
    }

    #[test]
    fn many_clips_stay_within_the_open_limit() {
        let paths: Vec<PathBuf> =
            (0..MAX_OPEN * 3).map(|i| temp_file(&format!("c{i}.bin"), &[i as u8; 8])).collect();
        let clips: Vec<ChunkFiles> =
            paths.iter().map(|p| ChunkFiles::open(std::slice::from_ref(p)).unwrap()).collect();
        assert!(lock().files.len() <= MAX_OPEN);
        for (i, c) in clips.iter().enumerate() {
            let mut b = [0u8; 4];
            c.read_exact_at(0, &mut b, 2).unwrap();
            assert_eq!(b, [i as u8; 4]);
            assert_eq!(c.file_len(0).unwrap(), 8);
        }
        assert!(lock().files.len() <= MAX_OPEN);
        drop(clips);
        assert!(paths.iter().all(|p| !lock().files.contains_key(p)));
    }
}
