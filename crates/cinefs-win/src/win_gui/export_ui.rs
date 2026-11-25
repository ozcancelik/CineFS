//! CinemaDNG export from the main window: the destination picker, the export job and its card
//! (overall progress with Cancel, then one row per clip), mirroring the macOS app.

use super::*;
use cinefs_core::export::{ExportEvent, ExportJob};
use std::path::Path;

/// One export run (one or more clips of a mount into one folder).
pub(super) struct ExportCard {
    pub id: u64,
    pub destination: PathBuf,
    pub clips: Vec<(String, ExportClip)>,
    /// Byte progress of the clip being written.
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub finished: bool,
    pub cancelled: bool,
    pub cancelling: bool,
    job: Option<ExportJob>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ExportClip {
    Waiting,
    Running,
    Done(PathBuf),
    Failed(String),
}

impl ExportCard {
    fn done_count(&self) -> usize {
        self.clips.iter().filter(|c| matches!(c.1, ExportClip::Done(_))).count()
    }

    fn failed_count(&self) -> usize {
        self.clips.iter().filter(|c| matches!(c.1, ExportClip::Failed(_))).count()
    }

    /// Overall progress 0..1 (finished clips + the running clip's byte fraction).
    fn fraction(&self) -> f64 {
        if self.clips.is_empty() {
            return 0.0;
        }
        let settled = self.clips.iter().filter(|c| matches!(c.1, ExportClip::Done(_) | ExportClip::Failed(_))).count();
        let running = self.clips.iter().any(|c| c.1 == ExportClip::Running) && self.bytes_total > 0;
        let part = if running { self.bytes_done as f64 / self.bytes_total as f64 } else { 0.0 };
        ((settled as f64 + part) / self.clips.len() as f64).min(1.0)
    }

    /// The folder to open: the only exported clip folder, else the destination.
    pub fn reveal_path(&self) -> PathBuf {
        let written: Vec<&PathBuf> =
            self.clips.iter().filter_map(|c| if let ExportClip::Done(p) = &c.1 { Some(p) } else { None }).collect();
        if written.len() == 1 { written[0].clone() } else { self.destination.clone() }
    }

    fn apply(&mut self, e: ExportEvent) {
        match e {
            ExportEvent::ClipStarted { index, .. } => {
                if let Some(c) = self.clips.get_mut(index) {
                    c.1 = ExportClip::Running;
                }
                self.bytes_done = 0;
                self.bytes_total = 0;
            }
            ExportEvent::Progress { progress, .. } => {
                self.bytes_done = progress.bytes_done;
                self.bytes_total = progress.bytes_total;
            }
            ExportEvent::ClipDone { index, report, .. } => {
                if let Some(c) = self.clips.get_mut(index) {
                    c.1 = ExportClip::Done(report.out_dir.clone());
                }
            }
            ExportEvent::ClipFailed { index, error, .. } => {
                if let Some(c) = self.clips.get_mut(index) {
                    c.1 = ExportClip::Failed(error.to_string());
                }
            }
            ExportEvent::Finished { cancelled, .. } => {
                self.finished = true;
                self.cancelled = cancelled;
                self.cancelling = false;
                self.job = None;
                for c in &mut self.clips {
                    if matches!(c.1, ExportClip::Waiting | ExportClip::Running) {
                        c.1 = ExportClip::Failed(String::from(if cancelled { "Cancelled" } else { "Not exported" }));
                    }
                }
            }
        }
    }
}

static NEXT_EXPORT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn last_folder_path() -> PathBuf {
    data_dir().join("export_folder.txt")
}

/// `SHBrowseForFolderW` callback: preselects the folder passed in `lParam` (`BFFM_INITIALIZED`).
unsafe extern "system" fn browse_callback(hwnd: *mut c_void, msg: u32, _lparam: isize, data: isize) -> i32 {
    const BFFM_INITIALIZED: u32 = 1;
    const BFFM_SETSELECTIONW: u32 = WM_USER + 103;
    if msg == BFFM_INITIALIZED && data != 0 {
        SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
    }
    0
}

/// Folder picker starting at the last export folder. `None` when cancelled.
unsafe fn pick_folder(hwnd: *mut c_void, title: &str) -> Option<PathBuf> {
    let initial = fs::read_to_string(last_folder_path()).ok().map(|s| s.trim().to_string()).filter(|s| Path::new(s).is_dir());
    let initial_w = initial.as_deref().map(wstr);
    let mut display_buf = [0u16; 260];
    let title_w = wstr(title);
    let bi = BrowseInfoW {
        hwnd_owner: hwnd,
        pidl_root: ptr::null(),
        psz_display_name: display_buf.as_mut_ptr(),
        lpsz_title: title_w.as_ptr(),
        ul_flags: 0x0000_0001 | 0x0000_0040, // BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE
        lpfn: browse_callback as *const c_void,
        l_param: initial_w.as_ref().map_or(0, |w| w.as_ptr() as isize),
        i_image: 0,
    };
    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut path_buf = [0u16; 1024];
    let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) != 0;
    CoTaskMemFree(pidl);
    let len = path_buf.iter().position(|&c| c == 0).unwrap_or(0);
    (ok && len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&path_buf[..len])))
}

/// Applies one event of export `id` to its card and repaints (called from the export thread).
fn update_card(hwnd: usize, id: u64, e: ExportEvent) {
    if let Ok(mut guard) = APP_STATE.lock() {
        if let Some(card) = guard.as_mut().and_then(|st| st.exports.iter_mut().find(|c| c.id == id)) {
            card.apply(e);
        }
    }
    unsafe {
        InvalidateRect(hwnd as *mut c_void, ptr::null(), 0);
    }
}

/// Case-insensitive comparison key for a folder, ending in a backslash.
fn path_key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().trim_end_matches('\\').to_string() + "\\"
}

/// `true` when `dest` lies on a mounted CineFS drive (writing there would go back through the
/// virtual filesystem).
pub(super) fn inside_mount(dest: &Path) -> bool {
    let key = path_key(dest);
    APP_STATE.lock().ok().is_some_and(|g| {
        g.as_ref().is_some_and(|st| st.mounts.iter().any(|m| key.starts_with(&path_key(&m.explorer_root_path()))))
    })
}

/// Asks for a destination folder and exports clips `clip_indices` (`None` = all) of mount
/// `m_idx`. `mode`: `None` = same as the mount (byte-identical), else e.g. uncompressed 16-bit.
pub(super) unsafe fn start_export(
    hwnd: *mut c_void,
    m_idx: usize,
    clip_indices: Option<Vec<usize>>,
    mode: Option<DngPayloadMode>,
) {
    let Some((vfs, mount_root)) = APP_STATE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|st| st.mounts.get(m_idx).map(|m| (Arc::clone(&m.vfs), m.explorer_root_path()))))
    else {
        return;
    };
    let indices: Vec<usize> = clip_indices.unwrap_or_else(|| (0..vfs.clips.len()).collect());
    let items = vfs.export_items(&indices);
    if items.is_empty() {
        return;
    }
    let title = if items.len() == 1 {
        format!("Export {} as CinemaDNG — choose a folder", items[0].clip.folder_name)
    } else {
        format!("Export {} clips as CinemaDNG — each gets its own folder inside the one you choose", items.len())
    };
    let Some(dest) = pick_folder(hwnd, &title) else { return };
    let _ = fs::write(last_folder_path(), dest.to_string_lossy().as_bytes());

    // Writing into a CineFS drive would go back through the virtual filesystem.
    if inside_mount(&dest) || path_key(&dest).starts_with(&path_key(&mount_root)) {
        set_status(hwnd, String::from("Choose a folder outside the CineFS drive to export to."), true);
        return;
    }

    let id = NEXT_EXPORT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let names: Vec<String> = items.iter().map(|i| i.clip.folder_name.clone()).collect();
    cinefs_core::log_info!("export: {} clip(s) -> '{}' (mode {:?})", names.len(), dest.display(), mode);
    // Insert the card first so the job's events always find it.
    if let Ok(mut guard) = APP_STATE.lock() {
        if let Some(st) = guard.as_mut() {
            st.exports.insert(
                0,
                ExportCard {
                    id,
                    destination: dest.clone(),
                    clips: names.into_iter().map(|n| (n, ExportClip::Waiting)).collect(),
                    bytes_done: 0,
                    bytes_total: 0,
                    finished: false,
                    cancelled: false,
                    cancelling: false,
                    job: None,
                },
            );
            st.scroll_y = 0;
        }
    }
    let hwnd_addr = hwnd as usize;
    let job = ExportJob::start(items, dest, mode, move |e| update_card(hwnd_addr, id, e));
    if let Ok(mut guard) = APP_STATE.lock() {
        if let Some(card) = guard.as_mut().and_then(|st| st.exports.iter_mut().find(|c| c.id == id)) {
            if !card.finished {
                card.job = Some(job);
            }
        }
    }
    InvalidateRect(hwnd, ptr::null(), 0);
}

pub(super) fn cancel_export(hwnd: *mut c_void, id: u64) {
    if let Ok(mut guard) = APP_STATE.lock() {
        if let Some(card) = guard.as_mut().and_then(|st| st.exports.iter_mut().find(|c| c.id == id)) {
            if let Some(job) = &card.job {
                job.cancel();
                card.cancelling = true;
            }
        }
    }
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

pub(super) fn close_export(hwnd: *mut c_void, id: u64) {
    if let Ok(mut guard) = APP_STATE.lock() {
        if let Some(st) = guard.as_mut() {
            st.exports.retain(|c| c.id != id || !c.finished);
        }
    }
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

pub(super) fn open_export(id: u64) {
    let path = APP_STATE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|st| st.exports.iter().find(|c| c.id == id).map(|c| c.reveal_path())));
    if let Some(p) = path {
        unsafe { open_path_in_explorer(&p, "export-card") };
    }
}

/// Menu with the two export formats at screen point `pt`; returns the chosen mode
/// (`Some(None)` = same as the mount) or `None` when dismissed.
pub(super) unsafe fn choose_mode_popup(hwnd: *mut c_void, pt: Point, all: bool) -> Option<Option<DngPayloadMode>> {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return None;
    }
    let what = if all { "Export All" } else { "Export" };
    let a = wstr(&format!("{what} as CinemaDNG (same as mount)…"));
    let b = wstr(&format!("{what} as CinemaDNG (uncompressed 16-bit)…"));
    AppendMenuW(menu, MF_STRING, 1, a.as_ptr());
    AppendMenuW(menu, MF_STRING, 2, b.as_ptr());
    let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, pt.x, pt.y, 0, hwnd, ptr::null()) as usize;
    DestroyMenu(menu);
    match cmd {
        1 => Some(None),
        2 => Some(Some(DngPayloadMode::Unpacked16)),
        _ => None,
    }
}

/// Right-click menu of clip row `(m_idx, c_idx)` at the cursor.
pub(super) unsafe fn show_clip_context_menu(hwnd: *mut c_void, m_idx: usize, c_idx: usize) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let open = wstr("Open in Explorer");
    let a = wstr("Export as CinemaDNG…");
    let b = wstr("Export as CinemaDNG (uncompressed 16-bit)…");
    AppendMenuW(menu, MF_STRING, 1, open.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, MF_STRING, 2, a.as_ptr());
    AppendMenuW(menu, MF_STRING, 3, b.as_ptr());
    let mut pt = Point { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, pt.x, pt.y, 0, hwnd, ptr::null()) as usize;
    DestroyMenu(menu);
    match cmd {
        1 => dispatch_hit_action(hwnd, HitAction::ClipExplorer(m_idx, c_idx)),
        2 => start_export(hwnd, m_idx, Some(vec![c_idx]), None),
        3 => start_export(hwnd, m_idx, Some(vec![c_idx]), Some(DngPayloadMode::Unpacked16)),
        _ => {}
    }
}

const HDR_H: i32 = 46;
const ROW_H: i32 = 22;

pub(super) fn card_height(c: &ExportCard, dpi: i32) -> i32 {
    scale_dpi(HDR_H + 10, dpi) + c.clips.len() as i32 * scale_dpi(ROW_H, dpi)
}

/// Draws export card `idx` of `st.exports` at `(x, y)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_card(
    st: &mut AppState,
    idx: usize,
    canvas: &mut Canvas<'_>,
    text_cmds: &mut Vec<TextDrawCmd>,
    x: i32,
    y: i32,
    w: i32,
    dpi: i32,
) {
    let c = &st.exports[idx];
    let id = c.id;
    let h = card_height(c, dpi);
    let n = c.clips.len();
    let (done, failed) = (c.done_count(), c.failed_count());
    let finished = c.finished;
    let cancelling = c.cancelling;
    let fraction = c.fraction();
    let headline = if finished {
        if c.cancelled {
            format!("Export cancelled — {done} of {n} exported")
        } else if failed > 0 {
            format!("Export finished with errors — {done} of {n} exported")
        } else if n == 1 {
            String::from("Export finished")
        } else {
            format!("Export finished — {n} clips")
        }
    } else if cancelling {
        String::from("Cancelling…")
    } else {
        let current = (done + failed + 1).min(n);
        let bytes = if c.bytes_total > 0 {
            format!("   {} / {}", format_bytes(c.bytes_done), format_bytes(c.bytes_total))
        } else {
            String::new()
        };
        if n == 1 { format!("Exporting CinemaDNG…{bytes}") } else { format!("Exporting clip {current} / {n}…{bytes}") }
    };
    let tone = if !finished {
        COL_ACCENT
    } else if failed > 0 || c.cancelled {
        COL_ERR_TEXT
    } else {
        COL_EMERALD_TEXT
    };
    let title = c.destination.display().to_string();
    let rows = c.clips.clone();

    canvas.draw_rounded_rect(x, y, w, h, scale_dpi(10, dpi) as f32, COL_CARD_BG, 255, Some((COL_CARD_BORDER, 1.0)));
    let pad = scale_dpi(16, dpi);

    // Buttons on the right of the header.
    let btn_h = scale_dpi(26, dpi);
    let btn_y = y + scale_dpi(10, dpi);
    let mut right = x + w - pad;
    let mut place = |bw: i32| {
        let rc = Rect { left: right - scale_dpi(bw, dpi), top: btn_y, right, bottom: btn_y + btn_h };
        right = rc.left - scale_dpi(6, dpi);
        rc
    };
    if finished {
        let close = place(70);
        let open = place(110);
        render_button(st, canvas, text_cmds, close, "Close", HitAction::ExportClose(id), BtnStyle::Secondary, dpi);
        render_button(st, canvas, text_cmds, open, "Open Folder", HitAction::ExportOpen(id), BtnStyle::Secondary, dpi);
    } else if !cancelling {
        let cancel = place(80);
        render_button(st, canvas, text_cmds, cancel, "Cancel", HitAction::ExportCancel(id), BtnStyle::Danger, dpi);
    }
    let text_right = right - scale_dpi(4, dpi);

    text_cmds.push(TextDrawCmd {
        text: title,
        rect: Rect { left: x + pad, top: y + scale_dpi(6, dpi), right: text_right, bottom: y + scale_dpi(26, dpi) },
        color: COL_TEXT_PRIMARY,
        font_kind: FontKind::BodySemibold,
        flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
        clip_y: None,
    });
    text_cmds.push(TextDrawCmd {
        text: headline,
        rect: Rect { left: x + pad, top: y + scale_dpi(24, dpi), right: text_right, bottom: y + scale_dpi(42, dpi) },
        color: tone,
        font_kind: FontKind::Subtitle,
        flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        clip_y: None,
    });

    // Progress bar along the bottom of the header.
    let bar_y = y + scale_dpi(HDR_H, dpi);
    canvas.fill_rect(x + pad, bar_y, w - pad * 2, scale_dpi(2, dpi), COL_CARD_BORDER);
    let filled = if finished { w - pad * 2 } else { ((w - pad * 2) as f64 * fraction) as i32 };
    canvas.fill_rect(x + pad, bar_y, filled, scale_dpi(2, dpi), tone);

    let mut ry = bar_y + scale_dpi(8, dpi);
    let row_h = scale_dpi(ROW_H, dpi);
    let state_w = scale_dpi(320, dpi);
    for (name, state) in rows {
        let waiting = state == ExportClip::Waiting;
        let (mark, label, color) = match state {
            ExportClip::Waiting => ("•", String::from("Waiting"), COL_TEXT_MUTED),
            ExportClip::Running => ("…", String::from("Writing…"), COL_ACCENT),
            ExportClip::Done(_) => ("✓", String::from("Done"), COL_EMERALD_TEXT),
            ExportClip::Failed(msg) => ("⚠", msg, COL_ERR_TEXT),
        };
        text_cmds.push(TextDrawCmd {
            text: String::from(mark),
            rect: Rect { left: x + pad, top: ry, right: x + pad + scale_dpi(16, dpi), bottom: ry + row_h },
            color,
            font_kind: FontKind::BodySemibold,
            flags: DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            clip_y: None,
        });
        text_cmds.push(TextDrawCmd {
            text: name,
            rect: Rect {
                left: x + pad + scale_dpi(24, dpi),
                top: ry,
                right: x + w - pad - state_w - scale_dpi(10, dpi),
                bottom: ry + row_h,
            },
            color: if waiting { COL_TEXT_SECONDARY } else { COL_TEXT_PRIMARY },
            font_kind: FontKind::MonoClip,
            flags: DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            clip_y: None,
        });
        text_cmds.push(TextDrawCmd {
            text: label,
            rect: Rect { left: x + w - pad - state_w, top: ry, right: x + w - pad, bottom: ry + row_h },
            color,
            font_kind: FontKind::Subtitle,
            flags: DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            clip_y: None,
        });
        ry += row_h;
    }
}
