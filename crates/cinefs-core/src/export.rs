//! Writes a mounted clip's virtual CinemaDNG folder to disk.
//!
//! The files are built from the clip's live runtime (look, stretch bake, conform, defect
//! fixes, dual ISO), so with the clip's own payload mode they are byte-identical to what an
//! editing application reads through the mount. Frames are written in parallel into a
//! `<folder>.partial` directory that is renamed into place once everything succeeded, and
//! removed again on error or cancel.

use crate::vfs::MountedClip;
use crate::{DngPayloadMode, Error, Result};
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Instant;

/// Space kept free on the destination on top of the export itself.
const FREE_SPACE_MARGIN: u64 = 256 * 1024 * 1024;
const WAV_CHUNK: usize = 8 * 1024 * 1024;

/// What to export.
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// Payload mode; `None` uses the clip's mount mode (byte-identical to the mount).
    pub mode: Option<DngPayloadMode>,
    /// Frames to write (source frame indices, file names keep them); `None` = whole clip.
    /// The `.wav` is only written for the whole clip.
    pub range: Option<Range<usize>>,
    /// Worker threads; `0` = one less than the number of cores.
    pub threads: usize,
    /// Extra small files written into the folder as-is, e.g. the clip's `.xmp` sidecar
    /// (see [`crate::vfs::CineFs::clip_xmp_files`] / [`MountedClip::sidecar_xmp_from_disk`]).
    pub extra_files: Vec<(String, Vec<u8>)>,
}

/// Progress of a running export (cumulative).
#[derive(Debug, Clone, Copy)]
pub struct ExportProgress {
    pub frames_done: usize,
    pub frames_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Result of a finished export.
#[derive(Debug, Clone)]
pub struct ExportReport {
    /// The clip folder that was written.
    pub out_dir: PathBuf,
    pub frames: usize,
    pub bytes: u64,
    pub elapsed_secs: f64,
    /// Description of the DNG payload mode that was written.
    pub mode_description: &'static str,
}

/// `true` when `err` is the error [`export_clip`] returns after being cancelled.
pub fn is_cancelled(err: &Error) -> bool {
    matches!(err, Error::Io(e) if e.kind() == io::ErrorKind::Interrupted)
}

fn cancelled() -> Error {
    Error::Io(io::Error::new(io::ErrorKind::Interrupted, "export cancelled"))
}

fn frame_range(clip: &MountedClip, opts: &ExportOptions) -> Range<usize> {
    let n = clip.clip.frames.len();
    match &opts.range {
        Some(r) => r.start.min(n)..r.end.min(n).max(r.start.min(n)),
        None => 0..n,
    }
}

fn is_whole_clip(clip: &MountedClip, range: &Range<usize>) -> bool {
    range.start == 0 && range.end == clip.clip.frames.len()
}

/// Total bytes [`export_clip`] would write, computed from headers only (no pixel decoding).
pub fn estimate_bytes(clip: &MountedClip, opts: &ExportOptions) -> u64 {
    let (tpl, info_json) = clip.template_for_mode(opts.mode.unwrap_or(clip.requested_mode));
    let range = frame_range(clip, opts);
    let mut total: u64 = range.clone().map(|i| tpl.file_size(&clip.clip, i)).sum();
    if is_whole_clip(clip, &range) {
        total += clip.visible_wav().map_or(0, |w| w.file_size());
    }
    total += info_json.len() as u64;
    total += opts.extra_files.iter().map(|(_, b)| b.len() as u64).sum::<u64>();
    total
}

/// First name `<base>`, `<base> (2)`, `<base> (3)`, … for which neither the folder nor its
/// `.partial` sibling exists in `root`.
fn unique_folder(root: &Path, base: &str) -> (PathBuf, PathBuf) {
    let mut n = 1usize;
    loop {
        let name = if n == 1 { base.to_string() } else { format!("{base} ({n})") };
        let final_dir = root.join(&name);
        let partial_dir = root.join(format!("{name}.partial"));
        if !final_dir.exists() && !partial_dir.exists() {
            return (final_dir, partial_dir);
        }
        n += 1;
    }
}

fn with_frame_context(err: Error, idx: usize, name: &str) -> Error {
    let ctx = format!("frame {idx} ({name})");
    match err {
        Error::Io(e) => Error::Io(io::Error::new(e.kind(), format!("{ctx}: {e}"))),
        Error::InvalidFormat(m) => Error::InvalidFormat(format!("{ctx}: {m}")),
        Error::CorruptData(m) => Error::CorruptData(format!("{ctx}: {m}")),
        Error::NotFound(m) => Error::NotFound(format!("{ctx}: {m}")),
    }
}

/// Writes `clip` as a CinemaDNG folder inside `out_root` (which must exist).
///
/// `progress` is called from the worker threads after every file; `cancel` is polled between
/// frames. Stops at the first failing frame and reports it; nothing partial is left behind.
pub fn export_clip(
    clip: &MountedClip,
    out_root: &Path,
    opts: &ExportOptions,
    progress: &(dyn Fn(ExportProgress) + Sync),
    cancel: &AtomicBool,
) -> Result<ExportReport> {
    let t0 = Instant::now();
    if !out_root.is_dir() {
        return Err(Error::NotFound(format!("Export folder not found: {}", out_root.display())));
    }
    let (tpl, info_json) = clip.template_for_mode(opts.mode.unwrap_or(clip.requested_mode));
    let range = frame_range(clip, opts);
    let frames_total = range.len();
    let bytes_total = estimate_bytes(clip, opts);

    if let Some(free) = available_space(out_root) {
        if free < bytes_total.saturating_add(FREE_SPACE_MARGIN) {
            return Err(Error::Io(io::Error::new(
                io::ErrorKind::StorageFull,
                format!(
                    "Not enough space on the destination: {:.2} GB needed, {:.2} GB free",
                    bytes_total as f64 / 1e9,
                    free as f64 / 1e9
                ),
            )));
        }
    }

    let (final_dir, partial_dir) = unique_folder(out_root, &clip.folder_name);
    fs::create_dir(&partial_dir)?;
    let result = write_all(
        clip, &tpl, &info_json, &partial_dir, range, opts, frames_total, bytes_total, progress, cancel,
    )
    .and_then(|bytes| {
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        fs::rename(&partial_dir, &final_dir)?;
        Ok(bytes)
    });
    match result {
        Ok(bytes) => Ok(ExportReport {
            out_dir: final_dir,
            frames: frames_total,
            bytes,
            elapsed_secs: t0.elapsed().as_secs_f64(),
            mode_description: tpl.mode.description(),
        }),
        Err(e) => {
            let _ = fs::remove_dir_all(&partial_dir);
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_all(
    clip: &MountedClip,
    tpl: &crate::dng::DngTemplate,
    info_json: &[u8],
    dir: &Path,
    range: Range<usize>,
    opts: &ExportOptions,
    frames_total: usize,
    bytes_total: u64,
    progress: &(dyn Fn(ExportProgress) + Sync),
    cancel: &AtomicBool,
) -> Result<u64> {
    let whole_clip = is_whole_clip(clip, &range);
    let frames_done = AtomicUsize::new(0);
    let bytes_done = AtomicU64::new(0);
    let report = |bytes: u64| {
        let b = bytes_done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        progress(ExportProgress {
            frames_done: frames_done.load(Ordering::Relaxed),
            frames_total,
            bytes_done: b,
            bytes_total,
        });
    };

    // Small files first: a full disk or permission problem shows up before the long part.
    fs::write(dir.join("info.json"), info_json)?;
    report(info_json.len() as u64);
    for (name, bytes) in &opts.extra_files {
        if name.contains(['/', '\\']) || name.starts_with('.') {
            continue;
        }
        fs::write(dir.join(name), bytes)?;
        report(bytes.len() as u64);
    }

    // Frames, in parallel. The first failure (lowest frame index) is the one reported.
    let threads = match opts.threads {
        0 => thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).max(1),
        n => n,
    }
    .min(frames_total.max(1));
    let next = AtomicUsize::new(range.start);
    let stop = AtomicBool::new(false);
    let failure: Mutex<Option<(usize, Error)>> = Mutex::new(None);
    thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    break;
                }
                let idx = next.fetch_add(1, Ordering::Relaxed);
                if idx >= range.end {
                    break;
                }
                let name = clip.frame_file_name(idx);
                let res = (|| -> Result<u64> {
                    let hdr = tpl.build_header(&clip.clip, idx);
                    let payload = tpl.build_payload(&clip.clip, idx)?;
                    let mut f = File::create(dir.join(&name))?;
                    f.write_all(&hdr)?;
                    f.write_all(&payload)?;
                    Ok((hdr.len() + payload.len()) as u64)
                })();
                match res {
                    Ok(n) => {
                        frames_done.fetch_add(1, Ordering::Relaxed);
                        report(n);
                    }
                    Err(e) => {
                        stop.store(true, Ordering::Relaxed);
                        let mut slot = failure.lock().unwrap();
                        if slot.as_ref().is_none_or(|(i, _)| idx < *i) {
                            *slot = Some((idx, with_frame_context(e, idx, &name)));
                        }
                        break;
                    }
                }
            });
        }
    });
    if let Some((_, e)) = failure.into_inner().unwrap() {
        return Err(e);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }

    if whole_clip {
        if let Some(wav) = clip.visible_wav() {
            let mut f = File::create(dir.join(clip.wav_file_name()))?;
            let mut buf = vec![0u8; WAV_CHUNK];
            let mut off = 0u64;
            while off < wav.file_size() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(cancelled());
                }
                let n = wav.read_at(&clip.clip, off, &mut buf)?;
                if n == 0 {
                    break;
                }
                f.write_all(&buf[..n])?;
                off += n as u64;
                report(n as u64);
            }
        }
    }
    Ok(bytes_done.load(Ordering::Relaxed))
}

/// Free bytes available to the current user on the volume holding `path`.
#[cfg(target_os = "macos")]
pub fn available_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        // 64-bit-inode `struct statfs` (the only layout on arm64; `$INODE64` on x86_64).
        #[cfg_attr(target_arch = "x86_64", link_name = "statfs$INODE64")]
        fn statfs(path: *const std::ffi::c_char, buf: *mut u8) -> i32;
    }
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // Leading fields: u32 f_bsize, i32 f_iosize, u64 f_blocks, u64 f_bfree, u64 f_bavail, …
    // The buffer is larger than the whole struct (~2.2 KB), so the tail layout does not matter.
    let mut buf = vec![0u64; 512];
    let rc = unsafe { statfs(c.as_ptr(), buf.as_mut_ptr() as *mut u8) };
    if rc != 0 {
        return None;
    }
    let bsize = (buf[0] & 0xFFFF_FFFF) as u32 as u64;
    let bavail = buf[3];
    Some(bavail.saturating_mul(bsize))
}

#[cfg(windows)]
pub fn available_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(avail)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn available_space(_path: &Path) -> Option<u64> {
    None
}

/// Event of a running [`ExportJob`]. `index` / `count` refer to the job's list of clips.
#[derive(Debug)]
pub enum ExportEvent<'a> {
    /// Clip `index` started (`name` = its folder name).
    ClipStarted { index: usize, count: usize, name: &'a str },
    /// Progress inside clip `index` (sent at most every 0.1 %).
    Progress { index: usize, count: usize, progress: ExportProgress },
    ClipDone { index: usize, count: usize, report: &'a ExportReport },
    ClipFailed { index: usize, count: usize, error: &'a Error },
    /// Always the last event. `cancelled` is set when the job was cancelled.
    Finished { exported: usize, failed: usize, cancelled: bool },
}

/// A clip to export with the small files to copy next to it (its `.xmp`).
pub struct ExportItem {
    pub clip: std::sync::Arc<MountedClip>,
    pub extra_files: Vec<(String, Vec<u8>)>,
}

/// Exports clips one after another on a background thread (each clip's frames in parallel).
/// A failing clip is reported and the next one is exported; running out of space stops the job.
/// Dropping the job does not stop it; call [`ExportJob::cancel`].
pub struct ExportJob {
    cancel: std::sync::Arc<AtomicBool>,
}

impl ExportJob {
    pub fn start<F>(items: Vec<ExportItem>, out_root: PathBuf, mode: Option<DngPayloadMode>, on_event: F) -> Self
    where
        F: FnMut(ExportEvent) + Send + 'static,
    {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cancel);
        thread::Builder::new()
            .name("cinefs-export".into())
            .spawn(move || run_job(items, &out_root, mode, &flag, on_event))
            .expect("spawn export thread");
        Self { cancel }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn run_job<F: FnMut(ExportEvent) + Send>(
    items: Vec<ExportItem>,
    out_root: &Path,
    mode: Option<DngPayloadMode>,
    cancel: &AtomicBool,
    on_event: F,
) {
    let on_event = Mutex::new(on_event);
    let emit = |e: ExportEvent| (on_event.lock().unwrap())(e);
    let count = items.len();
    let (mut exported, mut failed) = (0usize, 0usize);
    for (index, item) in items.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        emit(ExportEvent::ClipStarted { index, count, name: &item.clip.folder_name });
        let opts = ExportOptions { mode, range: None, threads: 0, extra_files: item.extra_files };
        let last_permille = AtomicU64::new(u64::MAX);
        let res = export_clip(
            &item.clip,
            out_root,
            &opts,
            &|p| {
                let pm = (p.bytes_done * 1000).checked_div(p.bytes_total).unwrap_or(1000);
                if last_permille.swap(pm, Ordering::Relaxed) != pm {
                    emit(ExportEvent::Progress { index, count, progress: p });
                }
            },
            cancel,
        );
        match res {
            Ok(report) => {
                crate::log::write(
                    "INFO",
                    &format!(
                        "exported '{}' -> '{}' ({} frames, {:.1} MB, {:.1} s)",
                        item.clip.folder_name,
                        report.out_dir.display(),
                        report.frames,
                        report.bytes as f64 / 1e6,
                        report.elapsed_secs
                    ),
                );
                exported += 1;
                emit(ExportEvent::ClipDone { index, count, report: &report });
            }
            Err(e) if is_cancelled(&e) => break,
            Err(e) => {
                crate::log::write("ERROR", &format!("export of '{}' failed: {e}", item.clip.folder_name));
                failed += 1;
                emit(ExportEvent::ClipFailed { index, count, error: &e });
                if matches!(&e, Error::Io(io) if io.kind() == io::ErrorKind::StorageFull) {
                    break;
                }
            }
        }
    }
    emit(ExportEvent::Finished { exported, failed, cancelled: cancel.load(Ordering::Relaxed) });
}
