//! Player window for the Windows app: the shared GPU player (`cinefs-player`, wgpu on DX12) draws
//! into a child window, and a transport bar is painted underneath with the app's own canvas.
//!
//! Timing: a small pacer thread waits for each desktop composition (`DwmFlush`, i.e. the display
//! refresh) and posts one tick message to the window, so frames are drawn on the UI thread in step
//! with the screen instead of on the coarse `WM_TIMER` grid. The picture follows the audio clock
//! when the clip has sound (see `cinefs_player::audio`).
//!
//! Keys (same as the Mac player): Space play/pause, ←/→ one frame (Shift: 10), Home/End, L loop, M mute,
//! Ctrl+Shift+S export the frame on screen as PNG / TIFF.
//!
//! The adjustments sidebar (toggled from the transport bar) sets the clip's look: always shown in
//! the player, and with "Apply to DNG" exposure and white balance are also written into the DNG
//! metadata (see `cinefs_core::look`).

use super::*;
use cinefs_core::look::{self, ClipLook};
use cinefs_core::vfs::{CineFs, MountedClip};
use cinefs_player::output::OutputTransform;
use cinefs_player::player::Player;
use cinefs_player::still::StillFormat;
use cinefs_player::raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[link(name = "user32", kind = "raw-dylib")]
extern "system" {
    fn PostMessageW(hWnd: *mut c_void, Msg: u32, wParam: usize, lParam: isize) -> i32;
    fn SetWindowLongPtrW(hWnd: *mut c_void, nIndex: i32, dwNewLong: isize) -> isize;
    fn GetWindowLongPtrW(hWnd: *mut c_void, nIndex: i32) -> isize;
    fn GetParent(hWnd: *mut c_void) -> *mut c_void;
    fn SetCapture(hWnd: *mut c_void) -> *mut c_void;
    fn ReleaseCapture() -> i32;
    fn GetCapture() -> *mut c_void;
    fn SetFocus(hWnd: *mut c_void) -> *mut c_void;
    fn GetKeyState(nVirtKey: i32) -> i16;
    fn MoveWindow(hWnd: *mut c_void, X: i32, Y: i32, nWidth: i32, nHeight: i32, bRepaint: i32) -> i32;
    fn AdjustWindowRectEx(lpRect: *mut Rect, dwStyle: u32, bMenu: i32, dwExStyle: u32) -> i32;
    fn IsIconic(hWnd: *mut c_void) -> i32;
    fn GetWindowRect(hWnd: *mut c_void, lpRect: *mut Rect) -> i32;
    fn ScreenToClient(hWnd: *mut c_void, lpPoint: *mut Point) -> i32;
    fn GetCursorPos(lpPoint: *mut Point) -> i32;
}

#[link(name = "comdlg32", kind = "raw-dylib")]
extern "system" {
    fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
}

#[link(name = "dwmapi", kind = "raw-dylib")]
extern "system" {
    fn DwmFlush() -> i32;
}

const WM_ACTIVATE: u32 = 0x0006;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_MOUSEWHEEL_MSG: u32 = 0x020A;
const CS_DBLCLKS: u32 = 0x0008;
const WM_APP_TICK: u32 = 0x8000 + 17;
/// A still export finished; `lParam` is a `Box<StillDone>`.
const WM_APP_STILL: u32 = 0x8000 + 18;
/// The GPU player is prepared (on a worker thread); `lParam` is a `Box<Result<Prepared, String>>`.
const WM_APP_PREPARED: u32 = 0x8000 + 19;
const WS_CHILD: u32 = 0x4000_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
const GWLP_USERDATA: i32 = -21;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;

const PLAYER_CLASS: &str = "CineFSPlayerWindowClass";
const VIDEO_CLASS: &str = "CineFSPlayerVideoClass";

/// Transport bar height at 96 dpi.
const BAR_H: i32 = 44;
/// Adjustments sidebar width at 96 dpi (same as the Mac panel).
const SIDE_W: i32 = 268;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Seek,
    Volume,
    Adjust(Adj),
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Play,
    Seek,
    Mute,
    Volume,
    Loop,
    Look,
    /// Frame-rate chip: opens the playback-rate menu.
    Fps,
    /// Output chip: Rec.709 or a log curve (preview only).
    Output,
    /// "Export Frame…" (camera).
    Still,
    /// "Frame saved" after an export: shows the file in Explorer.
    StillSaved,
}

/// Outcome of the last still export, shown on the transport bar for a few seconds.
enum StillStatus {
    Saving,
    Saved(PathBuf),
    Failed,
}

/// Sent from the export thread back to the window.
type StillDone = (PathBuf, Result<(u32, u32), String>);

struct PlayerWin {
    hwnd: *mut c_void,
    video: *mut c_void,
    player: Player,
    vfs: Arc<CineFs>,
    clip_index: usize,
    show_look: bool,
    /// Preview output transform, shared by every player window (saved in the settings).
    output: OutputTransform,
    look: ClipLook,
    /// As-shot white balance as (kelvin, tint); `None` when the clip has no colour matrix.
    as_shot: Option<(f32, f32)>,
    look_parts: Vec<(LookPart, Rect)>,
    look_hover: Option<LookPart>,
    /// The DNG output changed and the clip list has not been told yet (sent when a drag ends).
    dng_dirty: bool,
    /// Sidebar: left edge in client coordinates, scroll offset / limit, collapsed sections.
    side_x: i32,
    look_scroll: i32,
    look_max_scroll: i32,
    collapsed: [bool; 3],
    dpi: i32,
    has_audio: bool,
    volume: f32,
    muted: bool,
    drag: Option<Drag>,
    hover: Option<Part>,
    parts: Vec<(Part, Rect)>,
    still: Option<(StillStatus, Instant)>,
    ticks: u32,
    tick_pending: Arc<AtomicBool>,
    pacer_stop: Arc<AtomicBool>,
    pacer: Option<JoinHandle<()>>,
}

thread_local! {
    /// Open player windows (UI thread only): top-level HWND + volume + clip index.
    static OPEN: RefCell<Vec<(usize, Arc<CineFs>, usize)>> = const { RefCell::new(Vec::new()) };
}

/// A player window that exists but is still waiting for its GPU player (UI thread only).
struct Opening {
    hwnd: usize,
    video: usize,
    vfs: Arc<CineFs>,
    clip: Arc<MountedClip>,
    clip_index: usize,
    title: String,
    start_frame: usize,
    dpi: i32,
    video_w: i32,
    video_h: i32,
    /// The main window, for the status line.
    main: usize,
}

thread_local! {
    static PENDING: RefCell<Vec<Opening>> = const { RefCell::new(Vec::new()) };
}

const OPENING_STATUS: &str = "Opening player…";

unsafe fn win_state<'a>(hwnd: *mut c_void) -> Option<&'a mut PlayerWin> {
    (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PlayerWin).as_mut()
}

fn lparam_xy(l: isize) -> (i32, i32) {
    ((l & 0xFFFF) as i16 as i32, ((l >> 16) & 0xFFFF) as i16 as i32)
}

fn timecode(frame: f64, fps: f64) -> String {
    let f = frame.round().max(0.0) as i64;
    let r = (fps.round() as i64).max(1);
    let s = f / r;
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60, f % r)
}

unsafe fn register_classes() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let h_inst = GetModuleHandleW(ptr::null());
    let cursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    let player_cls = wstr(PLAYER_CLASS);
    let video_cls = wstr(VIDEO_CLASS);
    let icon_big = load_embedded_icon(256);
    let icon_sm = load_embedded_icon(32);
    for (name, proc_, big, sm) in [
        (&player_cls, player_proc as unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize, icon_big, icon_sm),
        (&video_cls, video_proc as unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize, ptr::null_mut(), ptr::null_mut()),
    ] {
        let wc = WndClassExW {
            cb_size: size_of::<WndClassExW>() as u32,
            style: CS_DBLCLKS,
            lpfn_wnd_proc: proc_,
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: h_inst,
            h_icon: big,
            h_cursor: cursor,
            hbr_background: ptr::null_mut(),
            lpsz_menu_name: ptr::null(),
            lpsz_class_name: name.as_ptr(),
            h_icon_sm: sm,
        };
        RegisterClassExW(&wc);
    }
}

/// Opens a player for clip `clip_index` of `vfs`, starting at `start_frame` (the frame the clip
/// preview was scrubbed to). Errors are returned for the status banner.
pub(super) unsafe fn open(
    main: *mut c_void,
    vfs: Arc<CineFs>,
    clip_index: usize,
    title: &str,
    start_frame: usize,
) -> Result<(), String> {
    // A second click while the first player is still starting must not open another one.
    if PENDING.with(|p| p.borrow().iter().any(|o| Arc::ptr_eq(&o.vfs, &vfs) && o.clip_index == clip_index)) {
        return Ok(());
    }
    if let Some(existing) = OPEN.with(|o| {
        o.borrow()
            .iter()
            .find(|(_, v, c)| Arc::ptr_eq(v, &vfs) && *c == clip_index)
            .map(|(h, _, _)| *h)
    }) {
        const SW_RESTORE: i32 = 9;
        let hwnd = existing as *mut c_void;
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        return Ok(());
    }
    let clip: Arc<MountedClip> = vfs.clips.get(clip_index).cloned().ok_or("clip index out of range")?;
    let prefs = crate::settings::Settings::load(&settings_path());
    register_classes();
    let h_inst = GetModuleHandleW(ptr::null());

    // Window size from the clip's display aspect, capped to a comfortable default.
    let aspect = (clip.clip.width as f64 / (clip.clip.height as f64 * clip.clip.stretch_y.max(0.01))).clamp(0.3, 4.0);
    let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    let title_w = wstr(title);
    let class_w = wstr(PLAYER_CLASS);
    let hwnd = CreateWindowExW(
        0,
        class_w.as_ptr(),
        title_w.as_ptr(),
        style,
        200,
        140,
        960,
        600,
        ptr::null_mut(),
        ptr::null_mut(),
        h_inst,
        ptr::null_mut(),
    );
    if hwnd.is_null() {
        return Err("could not create the player window".into());
    }
    apply_dark_titlebar(hwnd);
    let dpi = get_window_dpi(hwnd);
    let bar_h = scale_dpi(BAR_H, dpi);
    let side = if prefs.player_show_look { scale_dpi(SIDE_W, dpi) } else { 0 };
    let video_w = scale_dpi(960, dpi);
    let video_h = ((video_w as f64 / aspect).round() as i32).clamp(scale_dpi(240, dpi), scale_dpi(720, dpi));
    let mut rc = Rect { left: 0, top: 0, right: video_w + side, bottom: video_h + bar_h };
    AdjustWindowRectEx(&mut rc, style, 0, 0);
    SetWindowPos(hwnd, ptr::null_mut(), 0, 0, rc.right - rc.left, rc.bottom - rc.top, 0x0002 | 0x0004); // NOMOVE | NOZORDER

    let video_cls = wstr(VIDEO_CLASS);
    let video = CreateWindowExW(
        0,
        video_cls.as_ptr(),
        ptr::null(),
        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
        0,
        0,
        video_w,
        video_h,
        hwnd,
        ptr::null_mut(),
        h_inst,
        ptr::null_mut(),
    );
    if video.is_null() {
        DestroyWindow(hwnd);
        return Err("could not create the video view".into());
    }

    // The window exists (still hidden); the slow part of the player (GPU device, shaders, decoder
    // threads) is prepared on a worker thread so the UI never freezes. `finish_open` continues
    // when `WM_APP_PREPARED` arrives.
    PENDING.with(|p| {
        p.borrow_mut().push(Opening {
            hwnd: hwnd as usize,
            video: video as usize,
            vfs: vfs.clone(),
            clip: clip.clone(),
            clip_index,
            title: title.to_string(),
            start_frame,
            dpi,
            video_w,
            video_h,
            main: main as usize,
        })
    });
    let hw = hwnd as usize;
    let worker_clip = clip.clone();
    let spawned = std::thread::Builder::new().name("cinefs-player-prepare".into()).spawn(move || {
        let t0 = Instant::now();
        cinefs_core::log_info!("player: preparing (GPU, shaders, decoder threads)…");
        // A panic here must still reach the window, or it would wait for the result forever.
        let result = catch_unwind(AssertUnwindSafe(|| Player::prepare(worker_clip))).unwrap_or_else(|p| {
            let what = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown panic".into());
            Err(format!("the GPU player crashed while starting: {what}"))
        });
        cinefs_core::log_info!("player: prepared in {} ms (ok = {})", t0.elapsed().as_millis(), result.is_ok());
        let boxed = Box::into_raw(Box::new(result));
        // The window may be gone by now: then nobody receives the result, so free it here.
        if unsafe { PostMessageW(hw as *mut c_void, WM_APP_PREPARED, 0, boxed as isize) } == 0 {
            drop(unsafe { Box::from_raw(boxed) });
        }
    });
    if let Err(e) = spawned {
        PENDING.with(|p| p.borrow_mut().retain(|o| o.hwnd != hwnd as usize));
        DestroyWindow(hwnd);
        return Err(format!("could not start the player: {e}"));
    }
    if !main.is_null() {
        set_status(main, OPENING_STATUS.to_string(), false);
    }
    Ok(())
}

/// Second half of opening a player (UI thread): the GPU player is prepared, so attach it to the
/// window's video child, show the window and start playing.
unsafe fn finish_open(hwnd: *mut c_void, prepared: Result<cinefs_player::player::Prepared, String>) {
    let Some(opening) = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        p.iter().position(|o| o.hwnd == hwnd as usize).map(|i| p.remove(i))
    }) else {
        return; // the window was destroyed meanwhile; `prepared` is dropped here
    };
    let main = opening.main as *mut c_void;
    // Drop the "Opening player…" line again (only if nothing newer replaced it).
    if !main.is_null() {
        if let Ok(mut g) = APP_STATE.lock() {
            if let Some(st) = g.as_mut() {
                if matches!(&st.status_message, Some((m, false)) if m == OPENING_STATUS) {
                    st.status_message = None;
                }
            }
        }
        InvalidateRect(main, ptr::null(), 0);
    }
    let result = match prepared {
        Ok(prepared) => attach_player(hwnd, &opening, prepared),
        Err(e) => {
            DestroyWindow(hwnd);
            Err(format!("GPU player: {e}"))
        }
    };
    if let Err(e) = result {
        cinefs_core::log_warn!("player: {e}");
        if !main.is_null() {
            set_status(main, format!("Could not open the player: {e}"), true);
        }
    }
}

unsafe fn attach_player(hwnd: *mut c_void, o: &Opening, prepared: cinefs_player::player::Prepared) -> Result<(), String> {
    let video = o.video as *mut c_void;
    let (vfs, clip, clip_index, start_frame, dpi, video_w, video_h) =
        (o.vfs.clone(), o.clip.clone(), o.clip_index, o.start_frame, o.dpi, o.video_w, o.video_h);
    let title = o.title.as_str();
    let prefs = crate::settings::Settings::load(&settings_path());
    let clip_look = clip.look();
    let as_shot = clip.as_shot_kelvin_tint();
    let h_inst = GetModuleHandleW(ptr::null());
    let Some(handle) = NonZeroIsize::new(video as isize) else {
        DestroyWindow(hwnd);
        return Err("invalid video window".into());
    };
    let mut wh = Win32WindowHandle::new(handle);
    wh.hinstance = NonZeroIsize::new(h_inst as isize);
    let target = cinefs_player::wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
        raw_window_handle: RawWindowHandle::Win32(wh),
    };
    cinefs_core::log_info!("player: attaching to the window");
    let player = match Player::attach(prepared, target, video_w as u32, video_h as u32) {
        Ok(p) => p,
        Err(e) => {
            DestroyWindow(hwnd);
            return Err(format!("GPU player: {e}"));
        }
    };
    player.engine.set_looping(true);
    if start_frame > 0 {
        player.engine.seek(start_frame as f64);
    }

    let mut player = player;
    player.set_output(OutputTransform::from_index(prefs.player_output as u32));
    let has_audio = player.has_audio();
    let state = Box::new(PlayerWin {
        hwnd,
        video,
        player,
        vfs: vfs.clone(),
        clip_index,
        show_look: prefs.player_show_look,
        output: OutputTransform::from_index(prefs.player_output as u32),
        look: clip_look,
        as_shot,
        look_parts: Vec::new(),
        look_hover: None,
        dng_dirty: false,
        side_x: 0,
        look_scroll: 0,
        look_max_scroll: 0,
        collapsed: [false; 3],
        dpi,
        has_audio,
        volume: prefs.player_volume,
        muted: prefs.player_muted,
        drag: None,
        hover: None,
        parts: Vec::new(),
        still: None,
        ticks: 0,
        tick_pending: Arc::new(AtomicBool::new(false)),
        pacer_stop: Arc::new(AtomicBool::new(false)),
        pacer: None,
    });
    let st = Box::into_raw(state);
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, st as isize);
    let st = &mut *st;
    apply_volume(st);
    st.player.engine.play();
    st.pacer = Some(spawn_pacer(hwnd, st.tick_pending.clone(), st.pacer_stop.clone()));

    OPEN.with(|o| o.borrow_mut().push((hwnd as usize, vfs, clip_index)));
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    cinefs_core::log_info!("player window opened: '{title}' (audio: {has_audio})");
    Ok(())
}

/// Closes the players that read from `vfs` (before it is unmounted).
pub(super) unsafe fn close_for(vfs: &Arc<CineFs>) {
    let hwnds: Vec<usize> = OPEN.with(|o| {
        o.borrow().iter().filter(|(_, v, _)| Arc::ptr_eq(v, vfs)).map(|(h, _, _)| *h).collect()
    });
    for h in hwnds {
        DestroyWindow(h as *mut c_void);
    }
}

pub(super) unsafe fn close_all() {
    let hwnds: Vec<usize> = OPEN.with(|o| o.borrow().iter().map(|(h, _, _)| *h).collect());
    for h in hwnds {
        DestroyWindow(h as *mut c_void);
    }
}

/// Posts one tick per display refresh (never more than one queued).
fn spawn_pacer(hwnd: *mut c_void, pending: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    let hwnd = hwnd as usize;
    std::thread::Builder::new()
        .name("cinefs-player-pacer".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let t = Instant::now();
                let hr = unsafe { DwmFlush() };
                // DwmFlush returns at once when composition is off / the window is minimised:
                // never spin, never tick faster than ~250 Hz.
                if hr != 0 || t.elapsed() < Duration::from_millis(2) {
                    std::thread::sleep(Duration::from_millis(4));
                }
                if !pending.swap(true, Ordering::AcqRel) {
                    unsafe { PostMessageW(hwnd as *mut c_void, WM_APP_TICK, 0, 0) };
                }
            }
        })
        .expect("spawn pacer thread")
}

fn apply_volume(st: &mut PlayerWin) {
    st.player.set_volume(if st.muted { 0.0 } else { st.volume });
}

fn save_volume(st: &PlayerWin) {
    let path = settings_path();
    let mut s = crate::settings::Settings::load(&path);
    s.player_volume = st.volume;
    s.player_muted = st.muted;
    if let Err(e) = s.save(&path) {
        cinefs_core::log_warn!("Could not save player volume: {e}");
    }
}

unsafe fn invalidate_bar(st: &PlayerWin) {
    let mut rc = Rect::default();
    GetClientRect(st.hwnd, &mut rc);
    rc.top = rc.bottom - scale_dpi(BAR_H, st.dpi);
    rc.right -= side_w(st);
    InvalidateRect(st.hwnd, &rc, 0);
}

/// Video fills the area left of the sidebar and above the transport bar.
unsafe fn layout_video(st: &mut PlayerWin) {
    let mut rc = Rect::default();
    GetClientRect(st.hwnd, &mut rc);
    st.side_x = rc.right - side_w(st);
    let w = (rc.right - rc.left - side_w(st)).max(1);
    let h = (rc.bottom - rc.top - scale_dpi(BAR_H, st.dpi)).max(1);
    MoveWindow(st.video, 0, 0, w, h, 0);
    st.player.resize(w as u32, h as u32);
    st.player.redraw();
}

fn step(st: &mut PlayerWin, delta: i64) {
    let e = &st.player.engine;
    e.pause();
    let n = e.frame_count().max(1) as i64;
    let cur = e.position().round() as i64;
    e.seek((cur + delta).clamp(0, n - 1) as f64);
}

fn part_at(st: &PlayerWin, x: i32, y: i32) -> Option<Part> {
    st.parts
        .iter()
        .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
        .map(|(p, _)| *p)
}

fn part_rect(st: &PlayerWin, part: Part) -> Option<Rect> {
    st.parts.iter().find(|(p, _)| *p == part).map(|(_, r)| *r)
}

/// Fraction 0..1 of `x` across a slider rectangle (with the thumb radius as inset).
fn slider_fraction(r: Rect, x: i32, inset: i32) -> f64 {
    let left = r.left + inset;
    let width = (r.right - r.left - 2 * inset).max(1);
    ((x - left) as f64 / width as f64).clamp(0.0, 1.0)
}

unsafe fn drag_to(st: &mut PlayerWin, drag: Drag, x: i32) {
    let inset = scale_dpi(6, st.dpi);
    match drag {
        Drag::Seek => {
            if let Some(r) = part_rect(st, Part::Seek) {
                let n = st.player.engine.frame_count().max(1);
                let f = slider_fraction(r, x, inset) * (n - 1) as f64;
                st.player.engine.seek(f.round());
            }
        }
        Drag::Volume => {
            if let Some(r) = part_rect(st, Part::Volume) {
                st.volume = slider_fraction(r, x, inset) as f32;
                if st.muted && st.volume > 0.0 {
                    st.muted = false;
                }
                apply_volume(st);
            }
        }
        Drag::Adjust(a) => {
            if let Some(r) = look_part_rect(st, LookPart::Slider(a)) {
                let knob = scale_dpi(11, st.dpi) / 2;
                let p = slider_fraction(r, x - st.side_x, knob);
                set_look(st, with_adj(st, a, a.value_at(p)));
                invalidate_look(st);
            }
        }
    }
    invalidate_bar(st);
}

// ---- Adjustments sidebar ------------------------------------------------------------------
//
// Same layout and colours as the Mac panel (`macos/CineFS/LookPanel.swift`): output switch on
// top, then collapsible RAW / Tone / Presence sections of thin sliders. Double-click a slider to
// reset it; the mouse wheel scrolls the sidebar.

/// One slider of the sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Adj {
    Exposure,
    Temp,
    Tint,
    Contrast,
    Highlights,
    Shadows,
    Clarity,
    Vibrance,
    Saturation,
}

impl Adj {
    fn label(self) -> &'static str {
        match self {
            Adj::Exposure => "Exposure",
            Adj::Temp => "Temperature",
            Adj::Tint => "Tint",
            Adj::Contrast => "Contrast",
            Adj::Highlights => "Highlights",
            Adj::Shadows => "Shadows",
            Adj::Clarity => "Clarity",
            Adj::Vibrance => "Vibrance",
            Adj::Saturation => "Saturation",
        }
    }

    fn range(self) -> (f32, f32) {
        match self {
            Adj::Exposure => (look::EXPOSURE_MIN, look::EXPOSURE_MAX),
            Adj::Temp => (look::KELVIN_MIN, look::KELVIN_MAX),
            Adj::Tint => (look::TINT_MIN, look::TINT_MAX),
            _ => (look::ADJUST_MIN, look::ADJUST_MAX),
        }
    }

    fn step(self) -> f32 {
        match self {
            Adj::Exposure => 0.05,
            Adj::Temp => 50.0,
            _ => 1.0,
        }
    }

    fn is_wb(self) -> bool {
        matches!(self, Adj::Temp | Adj::Tint)
    }

    /// Slider position 0..1 of `v` (temperature is spaced evenly in mired, like the Mac panel).
    fn pos(self, v: f32) -> f64 {
        let (lo, hi) = self.range();
        if self == Adj::Temp {
            let (a, b) = (1.0 / lo as f64, 1.0 / hi as f64);
            return ((a - 1.0 / v as f64) / (a - b)).clamp(0.0, 1.0);
        }
        frac_of(v, lo, hi)
    }

    fn value_at(self, p: f64) -> f32 {
        let (lo, hi) = self.range();
        let p = p.clamp(0.0, 1.0);
        if self == Adj::Temp {
            let (a, b) = (1.0 / lo as f64, 1.0 / hi as f64);
            let v = (1.0 / (a - p * (a - b))) as f32;
            return ((v / self.step()).round() * self.step()).clamp(lo, hi);
        }
        snap(lo, hi, p, self.step())
    }

    fn text(self, v: f32) -> String {
        match self {
            Adj::Exposure => signed(v, 2),
            Adj::Temp => format!("{} K", v.round() as i32),
            _ => signed(v, 0),
        }
    }
}

/// "+0.70" / "−12" / "0" (with a real minus sign).
fn signed(v: f32, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, v.abs());
    if s.parse::<f32>().unwrap_or(0.0) == 0.0 {
        return format!("{:.*}", decimals, 0.0);
    }
    format!("{}{s}", if v > 0.0 { "+" } else { "\u{2212}" })
}

/// Value at fraction `f` of `lo..hi`, rounded to `step`.
fn snap(lo: f32, hi: f32, f: f64, step: f32) -> f32 {
    let v = lo + (hi - lo) * f as f32;
    ((v / step).round() * step).clamp(lo, hi)
}

fn frac_of(v: f32, lo: f32, hi: f32) -> f64 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f64
}

/// White balance in effect (custom, else as shot); `None` when the clip has no colour matrix.
fn current_wb(st: &PlayerWin) -> Option<(f32, f32)> {
    st.as_shot.map(|a| st.look.white_balance.unwrap_or(a))
}

fn adj_value(st: &PlayerWin, a: Adj) -> f32 {
    let l = &st.look;
    match a {
        Adj::Exposure => l.exposure_ev,
        Adj::Temp => current_wb(st).map_or(5600.0, |w| w.0),
        Adj::Tint => current_wb(st).map_or(0.0, |w| w.1),
        Adj::Contrast => l.contrast,
        Adj::Highlights => l.highlights,
        Adj::Shadows => l.shadows,
        Adj::Clarity => l.clarity,
        Adj::Vibrance => l.vibrance,
        Adj::Saturation => l.saturation,
    }
}

fn with_adj(st: &PlayerWin, a: Adj, v: f32) -> ClipLook {
    let mut l = st.look;
    match a {
        Adj::Exposure => l.exposure_ev = v,
        Adj::Temp | Adj::Tint => {
            if let Some((k, t)) = current_wb(st) {
                l.white_balance = Some(if a == Adj::Temp { (v, t) } else { (k, v) });
            }
        }
        Adj::Contrast => l.contrast = v,
        Adj::Highlights => l.highlights = v,
        Adj::Shadows => l.shadows = v,
        Adj::Clarity => l.clarity = v,
        Adj::Vibrance => l.vibrance = v,
        Adj::Saturation => l.saturation = v,
    }
    l
}

/// Double-click: back to neutral (white balance back to as shot).
fn reset_adj(st: &PlayerWin, a: Adj) -> ClipLook {
    if a.is_wb() {
        return ClipLook { white_balance: None, ..st.look };
    }
    with_adj(st, a, 0.0)
}

fn adj_is_default(st: &PlayerWin, a: Adj) -> bool {
    if a.is_wb() {
        st.look.white_balance.is_none()
    } else {
        adj_value(st, a) == 0.0
    }
}

/// Controls of the sidebar (rectangles in sidebar coordinates, scroll already applied).
#[derive(Clone, Copy, PartialEq)]
enum LookPart {
    Reset,
    Preview,
    Apply,
    AsShot,
    Section(usize),
    Label(Adj),
    Slider(Adj),
    Recovery,
}

const SECTIONS: [&str; 3] = ["RAW", "TONE", "PRESENCE"];

// Sidebar palette (matches the Mac panel).
const SIDE_BG: u32 = 0x1D1D1F;
const SIDE_HAIR: u32 = 0x2C2C2E;
const SIDE_TRACK: u32 = 0x3A3A3C;
const SIDE_TITLE: u32 = 0xEBEBED;
const SIDE_LABEL: u32 = 0xD2D2D4;
const SIDE_VALUE: u32 = 0x8E8E90;
const SIDE_VALUE_ON: u32 = 0xE8E8EA;
const SIDE_SECTION: u32 = 0x7C7C7E;
const SIDE_CAPTION: u32 = 0x6E6E70;
const SIDE_SEG_BG: u32 = 0x2A2A2C;
const SIDE_SEG_SEL: u32 = 0x47474A;
const SIDE_SEG_HOVER: u32 = 0x353538;

/// Mixes two 0xRRGGBB colours (`t` = share of `b`).
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |c: u32, s: u32| ((c >> s) & 0xFF) as f32;
    let l = |s: u32| (ch(a, s) + (ch(b, s) - ch(a, s)) * t).round().clamp(0.0, 255.0) as u32;
    (l(16) << 16) | (l(8) << 8) | l(0)
}

/// Colour at `t` (0..1) along a three-stop gradient.
fn gradient3(stops: [u32; 3], t: f32) -> u32 {
    if t < 0.5 {
        mix(stops[0], stops[1], t * 2.0)
    } else {
        mix(stops[1], stops[2], (t - 0.5) * 2.0)
    }
}

const TEMP_STOPS: [u32; 3] = [0x598CFF, 0xD9D9D9, 0xFFAD40];
const TINT_STOPS: [u32; 3] = [0x59D966, 0xD9D9D9, 0xF266D9];

fn side_w(st: &PlayerWin) -> i32 {
    if st.show_look { scale_dpi(SIDE_W, st.dpi) } else { 0 }
}

fn look_part_at(st: &PlayerWin, x: i32, y: i32) -> Option<LookPart> {
    st.look_parts
        .iter()
        .find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
        .map(|(p, _)| *p)
}

fn look_part_rect(st: &PlayerWin, part: LookPart) -> Option<Rect> {
    st.look_parts.iter().find(|(p, _)| *p == part).map(|(_, r)| *r)
}

/// Sets the clip's look; the player shows it on its next tick.
fn set_look(st: &mut PlayerWin, l: ClipLook) {
    // The frame rate is set from its own menu (here or in the clip list): keep the clip's.
    st.look = ClipLook { playback_fps: st.player.clip().look().playback_fps, ..l }.sanitized();
    if st.player.clip().set_look(st.look) {
        st.dng_dirty = true;
    }
}

/// Tells the clip list once the DNG output changed (after a drag or click, not on every step).
fn flush_dng(st: &mut PlayerWin) {
    if std::mem::take(&mut st.dng_dirty) {
        super::clip_look_dng_changed(&st.vfs, st.clip_index);
    }
}

unsafe fn invalidate_look(st: &PlayerWin) {
    if !st.show_look {
        return;
    }
    let mut rc = Rect::default();
    GetClientRect(st.hwnd, &mut rc);
    rc.left = rc.right - side_w(st);
    InvalidateRect(st.hwnd, &rc, 0);
}

unsafe fn toggle_look_bar(st: &mut PlayerWin) {
    st.show_look = !st.show_look;
    st.look_hover = None;
    let path = settings_path();
    let mut s = crate::settings::Settings::load(&path);
    s.player_show_look = st.show_look;
    if let Err(e) = s.save(&path) {
        cinefs_core::log_warn!("Could not save player settings: {e}");
    }
    // Widen / narrow the window so the picture keeps its size.
    let delta = scale_dpi(SIDE_W, st.dpi) * if st.show_look { 1 } else { -1 };
    let mut wr = Rect::default();
    GetWindowRect(st.hwnd, &mut wr);
    SetWindowPos(st.hwnd, ptr::null_mut(), 0, 0, wr.right - wr.left + delta, wr.bottom - wr.top, 0x0002 | 0x0004);
    layout_video(st);
    InvalidateRect(st.hwnd, ptr::null(), 0);
}

/// Mouse down in the sidebar (`x`, `y` in sidebar coordinates).
unsafe fn look_click(st: &mut PlayerWin, x: i32, y: i32, double: bool) {
    let mut drag = None;
    match look_part_at(st, x, y) {
        Some(LookPart::Slider(a) | LookPart::Label(a)) if double => set_look(st, reset_adj(st, a)),
        Some(LookPart::Slider(a)) if !a.is_wb() || st.as_shot.is_some() => drag = Some(Drag::Adjust(a)),
        Some(LookPart::Reset) => set_look(st, st.look.reset()),
        Some(LookPart::Preview) => set_look(st, ClipLook { apply_to_dng: false, ..st.look }),
        Some(LookPart::Apply) => set_look(st, ClipLook { apply_to_dng: true, ..st.look }),
        Some(LookPart::AsShot) => set_look(st, ClipLook { white_balance: None, ..st.look }),
        Some(LookPart::Recovery) => {
            set_look(st, ClipLook { highlight_recovery: !st.look.highlight_recovery, ..st.look })
        }
        Some(LookPart::Section(i)) => st.collapsed[i] = !st.collapsed[i],
        _ => {}
    }
    if let Some(d) = drag {
        st.drag = Some(d);
        SetCapture(st.hwnd);
        drag_to(st, d, x + st.side_x);
    } else {
        flush_dng(st);
    }
    invalidate_look(st);
}

/// Scrolls the sidebar by a mouse-wheel `delta`.
unsafe fn scroll_look(st: &mut PlayerWin, delta: i32) {
    let next = (st.look_scroll - delta * scale_dpi(48, st.dpi) / 120).clamp(0, st.look_max_scroll);
    if next != st.look_scroll {
        st.look_scroll = next;
        invalidate_look(st);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Font {
    px: i32,
    weight: i32,
    face: &'static str,
}

const F_TITLE: Font = Font { px: 13, weight: 600, face: "Segoe UI" };
const F_LABEL: Font = Font { px: 12, weight: 400, face: "Segoe UI" };
const F_SECTION: Font = Font { px: 11, weight: 600, face: "Segoe UI" };
const F_SEG: Font = Font { px: 12, weight: 400, face: "Segoe UI" };
const F_SEG_ON: Font = Font { px: 12, weight: 600, face: "Segoe UI" };
const F_CAPTION: Font = Font { px: 11, weight: 400, face: "Segoe UI" };
const F_TAG: Font = Font { px: 9, weight: 700, face: "Segoe UI" };
const F_GLYPH: Font = Font { px: 12, weight: 400, face: "Segoe MDL2 Assets" };
const F_CHEVRON: Font = Font { px: 8, weight: 400, face: "Segoe MDL2 Assets" };

struct PanelText {
    text: String,
    rect: Rect,
    color: u32,
    font: Font,
    flags: u32,
}

fn text(texts: &mut Vec<PanelText>, s: impl Into<String>, rect: Rect, color: u32, font: Font, flags: u32) {
    texts.push(PanelText { text: s.into(), rect, color, font, flags: flags | DT_SINGLELINE });
}

/// Thin slider: 3 px track (plain or a colour gradient), an amber span from the origin to the
/// thumb for plain tracks, and a white thumb.
fn draw_thin_slider(canvas: &mut Canvas, r: Rect, pos: f64, origin: Option<f64>, stops: Option<[u32; 3]>, dpi: i32) {
    let knob = scale_dpi(11, dpi) as f32 / 2.0;
    let x0 = r.left as f32 + knob;
    let width = (r.right - r.left) as f32 - 2.0 * knob;
    let cy = (r.top + r.bottom) / 2;
    let th = scale_dpi(3, dpi).max(2);
    let ty = cy - th / 2;
    match stops {
        Some(s) => {
            for x in r.left..r.right {
                let t = ((x - r.left) as f32 / (r.right - r.left - 1).max(1) as f32).clamp(0.0, 1.0);
                canvas.fill_rect(x, ty, 1, th, mix(SIDE_BG, gradient3(s, t), 0.6));
            }
        }
        None => canvas.draw_rounded_rect(r.left, ty, r.right - r.left, th, th as f32 / 2.0, SIDE_TRACK, 255, None),
    }
    let kx = x0 + width * pos.clamp(0.0, 1.0) as f32;
    if stops.is_none() {
        if let Some(o) = origin {
            let ox = x0 + width * o as f32;
            canvas.fill_rect(ox.round() as i32, cy - scale_dpi(3, dpi), 1, scale_dpi(7, dpi), 0x5A5A5C);
            let (a, b) = (ox.min(kx).round() as i32, ox.max(kx).round() as i32);
            if b > a {
                canvas.draw_rounded_rect(a, ty, b - a, th, th as f32 / 2.0, COL_ACCENT, 255, None);
            }
        }
    }
    canvas.fill_circle(kx, cy as f32 + 0.5, knob + 1.0, 0x000000, 110);
    canvas.fill_circle(kx, cy as f32, knob, 0xFFFFFF, 255);
}

/// Paints the sidebar (`client_w` x `client_h` client area) and records its hit regions.
unsafe fn paint_look(st: &mut PlayerWin, hdc_win: *mut c_void, client_w: i32, client_h: i32) {
    let dpi = st.dpi;
    let w = side_w(st);
    if w <= 0 {
        st.look_parts.clear();
        return;
    }
    let h = client_h.max(1);
    st.side_x = client_w - w;
    let s = |v: i32| scale_dpi(v, dpi);
    let l = st.look;
    let hover = st.look_hover;
    let collapsed = st.collapsed;
    let as_shot = st.as_shot;
    let values: Vec<(Adj, f32, bool)> = [
        Adj::Exposure,
        Adj::Temp,
        Adj::Tint,
        Adj::Contrast,
        Adj::Highlights,
        Adj::Shadows,
        Adj::Clarity,
        Adj::Vibrance,
        Adj::Saturation,
    ]
    .into_iter()
    .map(|a| (a, adj_value(st, a), adj_is_default(st, a)))
    .collect();
    let value_of = |a: Adj| values.iter().find(|v| v.0 == a).map(|v| (v.1, v.2)).unwrap_or((0.0, true));
    let scroll = st.look_scroll;
    let mut parts: Vec<(LookPart, Rect)> = Vec::new();
    let mut content_h = 0;

    blit_panel(hdc_win, st.side_x, 0, w, h, dpi, |canvas| {
        let mut texts: Vec<PanelText> = Vec::new();
        canvas.clear(SIDE_BG);
        canvas.fill_rect(0, 0, 1, h, 0x000000);
        let pad = s(16);
        let inner = w - 2 * pad;
        let mut y = -scroll;
        let part = |parts: &mut Vec<(LookPart, Rect)>, p: LookPart, r: Rect| parts.push((p, r));

        // Header: title + reset.
        text(&mut texts, "Adjustments", Rect { left: pad, top: y + s(12), right: w - pad - s(26), bottom: y + s(34) }, SIDE_TITLE, F_TITLE, DT_LEFT | DT_VCENTER);
        let neutral = l.is_neutral();
        let rr = Rect { left: w - pad - s(22), top: y + s(12), right: w - pad, bottom: y + s(34) };
        if hover == Some(LookPart::Reset) && !neutral {
            canvas.draw_rounded_rect(rr.left, rr.top, rr.right - rr.left, rr.bottom - rr.top, s(5) as f32, SIDE_SEG_HOVER, 255, None);
        }
        text(&mut texts, "\u{E7A7}", rr, if neutral { 0x4A4A4C } else { 0xC8C8CA }, F_GLYPH, DT_CENTER | DT_VCENTER);
        part(&mut parts, LookPart::Reset, rr);

        // Output switch.
        let sw = Rect { left: pad, top: y + s(44), right: w - pad, bottom: y + s(72) };
        canvas.draw_rounded_rect(sw.left, sw.top, inner, sw.bottom - sw.top, s(7) as f32, SIDE_SEG_BG, 255, None);
        let half = (inner - s(4)) / 2;
        for (i, (label, on, p)) in [("Preview", !l.apply_to_dng, LookPart::Preview), ("Apply to DNG", l.apply_to_dng, LookPart::Apply)]
            .into_iter()
            .enumerate()
        {
            let r = Rect { left: sw.left + s(2) + i as i32 * half, top: sw.top + s(2), right: sw.left + s(2) + (i as i32 + 1) * half, bottom: sw.bottom - s(2) };
            if on || hover == Some(p) {
                let fill = if on { SIDE_SEG_SEL } else { SIDE_SEG_HOVER };
                canvas.draw_rounded_rect(r.left, r.top, r.right - r.left, r.bottom - r.top, s(5) as f32, fill, 255, None);
            }
            text(&mut texts, label, r, if on { 0xFFFFFF } else { 0x8C8C8E }, if on { F_SEG_ON } else { F_SEG }, DT_CENTER | DT_VCENTER);
            part(&mut parts, p, r);
        }
        let caption = if l.apply_to_dng {
            "Exposure and white balance are written to the DNG."
        } else {
            "Adjustments are shown in this player only."
        };
        text(&mut texts, caption, Rect { left: pad, top: y + s(78), right: w - pad, bottom: y + s(96) }, SIDE_CAPTION, F_CAPTION, DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
        y += s(108);
        canvas.fill_rect(0, y, w, 1, SIDE_HAIR);
        y += 1;

        // Sections.
        let rows: [&[Adj]; 3] = [
            if as_shot.is_some() { &[Adj::Exposure, Adj::Temp, Adj::Tint] } else { &[Adj::Exposure] },
            &[Adj::Contrast, Adj::Highlights, Adj::Shadows],
            &[Adj::Clarity, Adj::Vibrance, Adj::Saturation],
        ];
        for (si, title) in SECTIONS.iter().enumerate() {
            let hr = Rect { left: 0, top: y, right: w, bottom: y + s(34) };
            let chevron = if collapsed[si] { "\u{E76C}" } else { "\u{E70D}" };
            text(&mut texts, chevron, Rect { left: pad - s(2), top: hr.top, right: pad + s(10), bottom: hr.bottom }, SIDE_SECTION, F_CHEVRON, DT_LEFT | DT_VCENTER);
            text(&mut texts, *title, Rect { left: pad + s(14), top: hr.top, right: w / 2, bottom: hr.bottom }, SIDE_SECTION, F_SECTION, DT_LEFT | DT_VCENTER);
            part(&mut parts, LookPart::Section(si), Rect { right: w / 2, ..hr });
            // Tag: where these values go (only shown while "Apply to DNG" is on).
            let mut right = w - pad;
            if l.apply_to_dng {
                let dng = si == 0;
                let tw = s(if dng { 32 } else { 48 });
                let tr = Rect { left: right - tw, top: hr.top + s(10), right, bottom: hr.top + s(25) };
                let (fg, bg) = if dng { (COL_ACCENT, mix(SIDE_BG, COL_ACCENT, 0.16)) } else { (0x8A8A8C, 0x2E2E30) };
                canvas.draw_rounded_rect(tr.left, tr.top, tw, tr.bottom - tr.top, (tr.bottom - tr.top) as f32 / 2.0, bg, 255, None);
                text(&mut texts, if dng { "DNG" } else { "PREVIEW" }, tr, fg, F_TAG, DT_CENTER | DT_VCENTER);
                right = tr.left - s(8);
            }
            if si == 0 && as_shot.is_some() && l.white_balance.is_some() {
                let ar = Rect { left: right - s(72), top: hr.top, right, bottom: hr.bottom };
                let c = if hover == Some(LookPart::AsShot) { mix(COL_ACCENT, 0xFFFFFF, 0.3) } else { COL_ACCENT };
                text(&mut texts, "As Shot WB", ar, c, F_CAPTION, DT_RIGHT | DT_VCENTER);
                part(&mut parts, LookPart::AsShot, ar);
            }
            y = hr.bottom;

            if !collapsed[si] {
                for &a in rows[si] {
                    let (v, is_default) = value_of(a);
                    let lr = Rect { left: pad, top: y, right: w - pad, bottom: y + s(17) };
                    text(&mut texts, a.label(), lr, SIDE_LABEL, F_LABEL, DT_LEFT | DT_VCENTER);
                    text(&mut texts, a.text(v), lr, if is_default { SIDE_VALUE } else { SIDE_VALUE_ON }, F_LABEL, DT_RIGHT | DT_VCENTER);
                    part(&mut parts, LookPart::Label(a), lr);
                    let tr = Rect { left: pad, top: y + s(19), right: w - pad, bottom: y + s(35) };
                    let stops = match a {
                        Adj::Temp => Some(TEMP_STOPS),
                        Adj::Tint => Some(TINT_STOPS),
                        _ => None,
                    };
                    draw_thin_slider(canvas, tr, a.pos(v), Some(a.pos(0.0)), stops, dpi);
                    part(&mut parts, LookPart::Slider(a), tr);
                    y += s(35 + 12);
                }
                if si == 0 && as_shot.is_none() {
                    let cr = Rect { left: pad, top: y, right: w - pad, bottom: y + s(16) };
                    text(&mut texts, "White balance: as shot (no colour matrix).", cr, SIDE_VALUE, F_CAPTION, DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS);
                    y += s(16 + 12);
                }
                if si == 1 {
                    let rr = Rect { left: pad, top: y, right: w - pad, bottom: y + s(18) };
                    text(&mut texts, "Highlight recovery", rr, SIDE_LABEL, F_LABEL, DT_LEFT | DT_VCENTER);
                    let (sw_w, sw_h) = (s(26), s(15));
                    let sx = rr.right - sw_w;
                    let sy = (rr.top + rr.bottom - sw_h) / 2;
                    let on = l.highlight_recovery;
                    canvas.draw_rounded_rect(sx, sy, sw_w, sw_h, sw_h as f32 / 2.0, if on { COL_ACCENT } else { 0x3A3A3C }, 255, None);
                    let kr = s(11) as f32 / 2.0;
                    let kx = if on { (sx + sw_w) as f32 - s(2) as f32 - kr } else { sx as f32 + s(2) as f32 + kr };
                    canvas.fill_circle(kx, (sy + sw_h / 2) as f32, kr, 0xFFFFFF, 255);
                    part(&mut parts, LookPart::Recovery, rr);
                    y += s(18 + 12);
                }
                y += s(2);
            }
            if si + 1 < SECTIONS.len() {
                canvas.fill_rect(0, y, w, 1, SIDE_HAIR);
                y += 1;
            }
        }
        content_h = y + scroll + s(16);
        texts
    });
    st.look_parts = parts;
    st.look_max_scroll = (content_h - h).max(0);
    if st.look_scroll > st.look_max_scroll {
        st.look_scroll = st.look_max_scroll;
        invalidate_look(st);
    }
}

/// Draws a `w x h` panel into an offscreen canvas with `draw` (which returns the texts to render
/// on top) and copies it to `hdc_win` at (`x0`, `y0`).
unsafe fn blit_panel(
    hdc_win: *mut c_void,
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    dpi: i32,
    draw: impl FnOnce(&mut Canvas) -> Vec<PanelText>,
) {
    let hdc_mem = CreateCompatibleDC(hdc_win);
    if hdc_mem.is_null() {
        return;
    }
    let bmi = BitmapInfo {
        bmi_header: BitmapInfoHeader {
            bi_size: size_of::<BitmapInfoHeader>() as u32,
            bi_width: w,
            bi_height: -h,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        bmi_colors: [0],
    };
    let mut bits: *mut u32 = ptr::null_mut();
    let h_bm = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    if h_bm.is_null() || bits.is_null() {
        DeleteDC(hdc_mem);
        return;
    }
    let old_bm = SelectObject(hdc_mem, h_bm);
    let mut canvas = Canvas {
        pixels: std::slice::from_raw_parts_mut(bits, (w * h) as usize),
        width: w,
        height: h,
        clip_top: 0,
        clip_bottom: h,
    };
    let texts = draw(&mut canvas);

    GdiFlush();
    SetBkMode(hdc_mem, TRANSPARENT);
    let mut fonts: Vec<(Font, *mut c_void)> = Vec::new();
    for t in &texts {
        let font = match fonts.iter().find(|(f, _)| *f == t.font) {
            Some((_, h)) => *h,
            None => {
                let face = wstr(t.font.face);
                let h = CreateFontW(-scale_dpi(t.font.px, dpi), 0, 0, 0, t.font.weight, 0, 0, 0, 1, 0, 0, CLEARTYPE_QUALITY, 0, face.as_ptr());
                fonts.push((t.font, h));
                h
            }
        };
        let prev = SelectObject(hdc_mem, font);
        SetTextColor(hdc_mem, rgb_to_colorref(t.color));
        let ws = wstr(&t.text);
        let mut rc = t.rect;
        DrawTextW(hdc_mem, ws.as_ptr(), (ws.len() - 1) as i32, &mut rc, t.flags | DT_NOPREFIX);
        SelectObject(hdc_mem, prev);
    }
    for (_, f) in fonts {
        if !f.is_null() {
            DeleteObject(f);
        }
    }
    BitBlt(hdc_win, x0, y0, w, h, hdc_mem, 0, 0, SRCCOPY);
    SelectObject(hdc_mem, old_bm);
    DeleteObject(h_bm);
    DeleteDC(hdc_mem);
}

unsafe fn handle_key(st: &mut PlayerWin, vk: usize) -> bool {
    let shift = GetKeyState(VK_SHIFT) < 0;
    let ctrl = GetKeyState(VK_CONTROL) < 0;
    match vk {
        0x53 if ctrl && shift => export_frame(st),           // Ctrl+Shift+S
        0x20 => st.player.engine.toggle(),                    // Space
        0x25 => step(st, if shift { -10 } else { -1 }),       // Left
        0x27 => step(st, if shift { 10 } else { 1 }),         // Right
        0x24 => st.player.engine.seek(0.0),                   // Home
        0x23 => {
            let n = st.player.engine.frame_count().max(1);
            st.player.engine.seek((n - 1) as f64);            // End
        }
        0x4C => {
            let on = !st.player.engine.is_looping();          // L
            st.player.engine.set_looping(on);
        }
        0x4D if st.has_audio => {
            st.muted = !st.muted;                             // M
            apply_volume(st);
            save_volume(st);
        }
        _ => return false,
    }
    invalidate_bar(st);
    true
}

unsafe fn click(st: &mut PlayerWin, x: i32, y: i32) {
    match part_at(st, x, y) {
        Some(Part::Play) => st.player.engine.toggle(),
        Some(Part::Loop) => {
            let on = !st.player.engine.is_looping();
            st.player.engine.set_looping(on);
        }
        Some(Part::Mute) => {
            st.muted = !st.muted;
            apply_volume(st);
            save_volume(st);
        }
        Some(Part::Look) => toggle_look_bar(st),
        Some(Part::Still) => export_frame(st),
        Some(Part::StillSaved) => {
            if let Some((StillStatus::Saved(path), _)) = &st.still {
                reveal_file(path);
            }
        }
        Some(Part::Fps) => {
            if let Some(&(_, r)) = st.parts.iter().find(|(p, _)| *p == Part::Fps) {
                let mut rc = Rect::default();
                GetClientRect(st.hwnd, &mut rc);
                let bar_top = rc.bottom - scale_dpi(BAR_H, st.dpi);
                let chip_top = bar_top + (scale_dpi(BAR_H, st.dpi) - fps_chip_h(st.dpi)) / 2;
                let mut pt = Point { x: r.left, y: chip_top - 4 };
                ClientToScreen(st.hwnd, &mut pt);
                let vfs = st.vfs.clone();
                show_fps_popup(st.hwnd, &vfs, st.clip_index, pt, true);
                st.hover = None;
            }
        }
        Some(Part::Output) => {
            if let Some(&(_, r)) = st.parts.iter().find(|(p, _)| *p == Part::Output) {
                let mut rc = Rect::default();
                GetClientRect(st.hwnd, &mut rc);
                let bar_top = rc.bottom - scale_dpi(BAR_H, st.dpi);
                let chip_top = bar_top + (scale_dpi(BAR_H, st.dpi) - fps_chip_h(st.dpi)) / 2;
                let mut pt = Point { x: r.left, y: chip_top - 4 };
                ClientToScreen(st.hwnd, &mut pt);
                st.hover = None;
                choose_output(st, pt);
            }
        }
        Some(Part::Seek) => {
            st.drag = Some(Drag::Seek);
            SetCapture(st.hwnd);
            drag_to(st, Drag::Seek, x);
        }
        Some(Part::Volume) => {
            st.drag = Some(Drag::Volume);
            SetCapture(st.hwnd);
            drag_to(st, Drag::Volume, x);
        }
        None => {}
    }
    invalidate_bar(st);
}

/// Output menu above the chip at screen point `pt`; applies and remembers the choice.
unsafe fn choose_output(st: &mut PlayerWin, pt: Point) {
    const MF_GRAYED: u32 = 0x0000_0001;
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    for (i, t) in OutputTransform::ALL.iter().enumerate() {
        let label = wstr(t.name());
        let flags = if *t == st.output { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(menu, flags, 1 + i, label.as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    let note = wstr("For viewing only. Export Frame and the DNGs are not changed.");
    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, note.as_ptr());
    let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD, pt.x, pt.y, 0, st.hwnd, ptr::null()) as usize;
    DestroyMenu(menu);
    if cmd == 0 {
        return;
    }
    let chosen = OutputTransform::from_index((cmd - 1) as u32);
    if chosen == st.output {
        return;
    }
    st.output = chosen;
    st.player.set_output(chosen);
    let path = settings_path();
    let mut s = crate::settings::Settings::load(&path);
    s.player_output = chosen.index() as u8;
    if let Err(e) = s.save(&path) {
        cinefs_core::log_warn!("Could not save player output: {e}");
    }
}

// ---- Still frame export ----

fn still_pref_path(name: &str) -> PathBuf {
    crate::shell::data_dir().join(name)
}

/// Folder of the last exported still, else the user's Pictures folder.
fn still_initial_dir() -> Option<PathBuf> {
    std::fs::read_to_string(still_pref_path("still_folder.txt"))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Pictures")).filter(|p| p.is_dir()))
}

/// Save dialog for a still: returns the path (with the format's extension) and the format.
unsafe fn save_still_dialog(hwnd: *mut c_void, default_name: &str, format: StillFormat) -> Option<(PathBuf, StillFormat)> {
    const OFN_OVERWRITEPROMPT: u32 = 0x2;
    const OFN_NOCHANGEDIR: u32 = 0x8;
    const OFN_PATHMUSTEXIST: u32 = 0x800;
    const OFN_EXPLORER: u32 = 0x80000;
    let mut file_buf = [0u16; 1024];
    for (i, c) in default_name.encode_utf16().take(file_buf.len() - 1).enumerate() {
        file_buf[i] = c;
    }
    // Filter order matches the index check below: 1 = TIFF, 2 = PNG.
    let filter: Vec<u16> = "TIFF image, 16-bit (*.tif)\0*.tif;*.tiff\0PNG image, 8-bit (*.png)\0*.png\0\0".encode_utf16().collect();
    let title = wstr("Export Frame");
    let def_ext = wstr(format.extension());
    let initial = still_initial_dir().map(|p| wstr(&p.to_string_lossy()));
    let mut ofn: OpenFileNameW = std::mem::zeroed();
    ofn.l_struct_size = std::mem::size_of::<OpenFileNameW>() as u32;
    ofn.hwnd_owner = hwnd;
    ofn.lpstr_filter = filter.as_ptr();
    ofn.n_filter_index = if format == StillFormat::Png8 { 2 } else { 1 };
    ofn.lpstr_file = file_buf.as_mut_ptr();
    ofn.n_max_file = file_buf.len() as u32;
    ofn.lpstr_initial_dir = initial.as_ref().map_or(ptr::null(), |v| v.as_ptr());
    ofn.lpstr_title = title.as_ptr();
    ofn.lpstr_def_ext = def_ext.as_ptr();
    ofn.flags = OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_EXPLORER;
    if GetSaveFileNameW(&mut ofn) == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let mut path = PathBuf::from(String::from_utf16_lossy(&file_buf[..len]));
    // A typed .png / .tif wins; otherwise the chosen file type decides and its extension is added.
    let typed = path.extension().and_then(|e| e.to_str()).and_then(StillFormat::from_extension);
    let format = typed.unwrap_or(if ofn.n_filter_index == 2 { StillFormat::Png8 } else { StillFormat::Tiff16 });
    if typed.is_none() {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".");
        name.push(format.extension());
        path.set_file_name(name);
    }
    Some((path, format))
}

/// Pauses, asks where to save the frame on screen and exports it on a background thread.
unsafe fn export_frame(st: &mut PlayerWin) {
    if matches!(st.still, Some((StillStatus::Saving, _))) {
        return;
    }
    st.player.engine.pause();
    let frame = st.player.shown_frame();
    let saved_format = std::fs::read_to_string(still_pref_path("still_format.txt")).ok();
    let format = saved_format.as_deref().and_then(|s| StillFormat::from_extension(s.trim())).unwrap_or(StillFormat::Tiff16);
    let default_name = format!("{}_{frame:06}.{}", st.player.clip().folder_name, format.extension());
    let Some((path, format)) = save_still_dialog(st.hwnd, &default_name, format) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::write(still_pref_path("still_folder.txt"), dir.to_string_lossy().as_bytes());
        if export_ui::inside_mount(dir) {
            still_error(st.hwnd, "Choose a folder outside the CineFS drive to save the frame to.");
            return;
        }
    }
    let _ = std::fs::write(still_pref_path("still_format.txt"), format.extension());
    cinefs_core::log_info!("UI: export frame {frame} -> '{}'", path.display());
    st.still = Some((StillStatus::Saving, Instant::now()));
    let hwnd = st.hwnd as usize;
    let target = path.clone();
    st.player.export_still(path, format, move |result| {
        let done: *mut StillDone = Box::into_raw(Box::new((target, result)));
        // If the window is gone the message is not posted: free the result here.
        if unsafe { PostMessageW(hwnd as *mut c_void, WM_APP_STILL, 0, done as isize) } == 0 {
            drop(unsafe { Box::from_raw(done) });
        }
    });
}

unsafe fn still_finished(st: &mut PlayerWin, (path, result): StillDone) {
    match result {
        Ok((w, h)) => {
            cinefs_core::log_info!("UI: frame saved to '{}' ({w}x{h})", path.display());
            st.still = Some((StillStatus::Saved(path), Instant::now()));
        }
        Err(e) => {
            st.still = Some((StillStatus::Failed, Instant::now()));
            invalidate_bar(st);
            still_error(st.hwnd, &format!("The frame could not be saved to\n{}\n\n{e}", path.display()));
        }
    }
    invalidate_bar(st);
}

unsafe fn still_error(hwnd: *mut c_void, text: &str) {
    const MB_ICONWARNING: u32 = 0x30;
    MessageBoxW(hwnd, wstr(text).as_ptr(), wstr("Export Frame").as_ptr(), MB_ICONWARNING);
}

/// Opens Explorer with `path` selected.
fn reveal_file(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let arg = format!("/select,\"{}\"", path.display());
    if let Err(e) = std::process::Command::new("explorer.exe").raw_arg(&arg).spawn() {
        cinefs_core::log_warn!("explorer.exe /select failed: {e}");
    }
}

/// Paints the transport bar (canvas shapes + GDI text) and records the hit regions.
unsafe fn paint_bar(st: &mut PlayerWin, hdc_win: *mut c_void, client_w: i32, client_h: i32) {
    let dpi = st.dpi;
    let bar_h = scale_dpi(BAR_H, dpi);
    let w = client_w.max(1);
    let y0 = client_h - bar_h;
    if bar_h <= 0 {
        return;
    }
    let mut parts: Vec<(Part, Rect)> = Vec::new();
    // A finished export's message goes away after a while (an error stays longer).
    if let Some((status, at)) = &st.still {
        let keep = match status {
            StillStatus::Saving => None,
            StillStatus::Saved(_) => Some(6),
            StillStatus::Failed => Some(12),
        };
        if keep.is_some_and(|secs| at.elapsed() > Duration::from_secs(secs)) {
            st.still = None;
        }
    }
    // Sound plays along unless the clip is conformed to another frame rate.
    st.has_audio = st.player.has_audio();
    let source_audio = st.player.clip().wav.is_some();
    let clip_fps = st.player.clip().clip.fps_f64();
    let conform = st.player.clip().conform();
    blit_panel(hdc_win, 0, y0, w, bar_h, dpi, |canvas| {
        canvas.clear(COL_FOOTER_BG);
        canvas.fill_rect(0, 0, w, 1, COL_DIVIDER);

        // Text is drawn after the shapes; icon glyphs come from Segoe MDL2 Assets (Windows 10+).
        let mut texts: Vec<BarText> = Vec::new();

        let e = &st.player.engine;
        let n = e.frame_count().max(1);
        let pos = e.position();
        let fps = e.fps();
        let playing = e.is_playing();
        let looping = e.is_looping();
        let dropped = st.player.stats().dropped;

        let pad = scale_dpi(10, dpi);
        let btn = scale_dpi(30, dpi);
        let hover = st.hover;
        let button = |canvas: &mut Canvas,
                          texts: &mut Vec<BarText>,
                          parts: &mut Vec<(Part, Rect)>,
                          part: Part,
                          x: i32,
                          glyph: char,
                          active: bool|
         -> Rect {
            bar_button(canvas, texts, parts, BarButton { part, x, glyph, active, hover: hover == Some(part) }, btn, bar_h, dpi)
        };

        // Left: play / pause.
        let play_r = button(canvas, &mut texts, &mut parts, Part::Play, pad, if playing { '\u{E769}' } else { '\u{E768}' }, false);

        // Right side, laid out from the right edge.
        let mut right = w - pad;
        let look_r = button(canvas, &mut texts, &mut parts, Part::Look, right - btn, '\u{E9E9}', st.show_look || !st.look.is_neutral());
        right = look_r.left - scale_dpi(6, dpi);
        let still_r = button(canvas, &mut texts, &mut parts, Part::Still, right - btn, '\u{E722}', false);
        right = still_r.left - scale_dpi(6, dpi);
        let loop_r = button(canvas, &mut texts, &mut parts, Part::Loop, right - btn, '\u{E8EE}', looping);
        right = loop_r.left - scale_dpi(8, dpi);
        if st.has_audio {
            let vol_w = scale_dpi(80, dpi);
            let vol_r = Rect { left: right - vol_w, top: 0, right, bottom: bar_h };
            draw_slider(canvas, vol_r, if st.muted { 0.0 } else { st.volume as f64 }, st.muted, dpi);
            parts.push((Part::Volume, vol_r));
            right = vol_r.left - scale_dpi(6, dpi);
            let silent = st.muted || st.volume == 0.0;
            let mute_r = button(canvas, &mut texts, &mut parts, Part::Mute, right - btn, if silent { '\u{E74F}' } else { '\u{E767}' }, false);
            right = mute_r.left - scale_dpi(10, dpi);
        } else if source_audio && conform.is_some() {
            // Not a button: the sound is off while the clip plays at a conformed rate.
            let r = Rect { left: right - btn, top: 0, right, bottom: bar_h };
            texts.push(('\u{E74F}'.to_string(), r, COL_TEXT_MUTED, true, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
            right = r.left - scale_dpi(10, dpi);
        }

        // Result of the last still export (the saved one opens Explorer).
        if let Some((status, _)) = &st.still {
            let (label, color) = match status {
                StillStatus::Saving => ("Saving frame…", COL_TEXT_SECONDARY),
                StillStatus::Saved(_) => ("Frame saved", COL_EMERALD_TEXT),
                StillStatus::Failed => ("Export failed", COL_ERR_TEXT),
            };
            let r = Rect { left: right - scale_dpi(8 * label.chars().count() as i32 + 4, dpi), top: 0, right, bottom: bar_h };
            texts.push((label.to_string(), r, color, false, DT_RIGHT | DT_VCENTER | DT_SINGLELINE));
            if matches!(status, StillStatus::Saved(_)) {
                parts.push((Part::StillSaved, r));
            }
            right = r.left - scale_dpi(10, dpi);
        }

        // Frame-rate chip: "30.1 fps", or "59.94 → 24 fps" in amber while conformed.
        {
            let label = match conform {
                Some((num, den)) => format!("{} → {} fps", look::format_fps(clip_fps), look::format_fps(num as f64 / den as f64)),
                None => format!("{} fps", look::format_fps(clip_fps)),
            };
            let chip_h = fps_chip_h(dpi);
            let chip_w = scale_dpi(30 + 7 * label.chars().count() as i32, dpi);
            let top = (bar_h - chip_h) / 2;
            let r = Rect { left: right - chip_w, top, right, bottom: top + chip_h };
            let hover = st.hover == Some(Part::Fps);
            let (bg, bd, fg) = if conform.is_some() {
                (COL_AMBER_BG, if hover { COL_AMBER_TEXT } else { COL_AMBER_BORDER }, COL_AMBER_TEXT)
            } else {
                (if hover { COL_BTN_SEC_HOVER } else { COL_BTN_SEC }, COL_BTN_SEC_BORDER, COL_TEXT_SECONDARY)
            };
            canvas.draw_rounded_rect(r.left, r.top, chip_w, chip_h, chip_h as f32 / 2.0, bg, 255, Some((bd, 1.0)));
            let chevron_w = scale_dpi(18, dpi);
            let text_r = Rect { left: r.left + scale_dpi(10, dpi), right: r.right - chevron_w, ..r };
            texts.push((label, text_r, fg, false, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
            let chev_r = Rect { left: r.right - chevron_w - scale_dpi(4, dpi), right: r.right - scale_dpi(4, dpi), ..r };
            texts.push(('\u{E70D}'.to_string(), chev_r, COL_TEXT_MUTED, true, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
            parts.push((Part::Fps, Rect { top: 0, bottom: bar_h, ..r }));
            right = r.left - scale_dpi(10, dpi);
        }

        // Output chip: "Rec.709", or the log curve ("S-Log3") in amber.
        {
            let label = st.output.name().split(" / ").next().unwrap_or("Rec.709").to_string();
            let chip_h = fps_chip_h(dpi);
            let chip_w = scale_dpi(30 + 7 * label.chars().count() as i32, dpi);
            let top = (bar_h - chip_h) / 2;
            let r = Rect { left: right - chip_w, top, right, bottom: top + chip_h };
            let hover = st.hover == Some(Part::Output);
            let (bg, bd, fg) = if st.output.is_log() {
                (COL_AMBER_BG, if hover { COL_AMBER_TEXT } else { COL_AMBER_BORDER }, COL_AMBER_TEXT)
            } else {
                (if hover { COL_BTN_SEC_HOVER } else { COL_BTN_SEC }, COL_BTN_SEC_BORDER, COL_TEXT_SECONDARY)
            };
            canvas.draw_rounded_rect(r.left, r.top, chip_w, chip_h, chip_h as f32 / 2.0, bg, 255, Some((bd, 1.0)));
            let chevron_w = scale_dpi(18, dpi);
            let text_r = Rect { left: r.left + scale_dpi(10, dpi), right: r.right - chevron_w, ..r };
            texts.push((label, text_r, fg, false, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
            let chev_r = Rect { left: r.right - chevron_w - scale_dpi(4, dpi), right: r.right - scale_dpi(4, dpi), ..r };
            texts.push(('\u{E70D}'.to_string(), chev_r, COL_TEXT_MUTED, true, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
            parts.push((Part::Output, Rect { top: 0, bottom: bar_h, ..r }));
            right = r.left - scale_dpi(10, dpi);
        }

        let info_w = scale_dpi(if dropped > 0 { 250 } else { 170 }, dpi);
        let info_r = Rect { left: (right - info_w).max(play_r.right + pad), top: 0, right, bottom: bar_h };
        // Until the first decoded frame is on screen (a slow drive can take a while).
        let mut info = if st.player.has_picture() {
            format!("{}  {}/{}", timecode(pos, fps), pos.round() as usize + 1, n)
        } else {
            String::from("Loading…")
        };
        if dropped > 0 {
            info.push_str(&format!("  dropped {dropped}"));
        }
        texts.push((info, info_r, if dropped > 0 { COL_AMBER_TEXT } else { COL_TEXT_SECONDARY }, false, DT_RIGHT | DT_VCENTER | DT_SINGLELINE));

        // Middle: seek slider.
        let seek_r = Rect { left: play_r.right + pad, top: 0, right: info_r.left - pad, bottom: bar_h };
        if seek_r.right - seek_r.left > scale_dpi(40, dpi) {
            let frac = if n > 1 { pos / (n - 1) as f64 } else { 0.0 };
            draw_slider(canvas, seek_r, frac, false, dpi);
            parts.push((Part::Seek, seek_r));
        }
        let text_font = Font { px: 12, weight: 400, face: "Consolas" };
        let icon_font = Font { px: 14, weight: 400, face: "Segoe MDL2 Assets" };
        texts
            .into_iter()
            .map(|(text, rect, color, icon, flags)| PanelText { text, rect, color, font: if icon { icon_font } else { text_font }, flags })
            .collect()
    });
    st.parts = parts;
}

/// Height of the frame-rate chip on the transport bar.
fn fps_chip_h(dpi: i32) -> i32 {
    scale_dpi(24, dpi)
}

/// Text to draw on the bar: string, rectangle, colour, icon font?, DrawText flags.
type BarText = (String, Rect, u32, bool, u32);

struct BarButton {
    part: Part,
    x: i32,
    glyph: char,
    active: bool,
    hover: bool,
}

fn bar_button(
    canvas: &mut Canvas,
    texts: &mut Vec<BarText>,
    parts: &mut Vec<(Part, Rect)>,
    b: BarButton,
    size: i32,
    bar_h: i32,
    dpi: i32,
) -> Rect {
    let top = (bar_h - size) / 2;
    let r = Rect { left: b.x, top, right: b.x + size, bottom: top + size };
    let bg = if b.active { COL_AMBER_BG } else if b.hover { COL_BTN_SEC_HOVER } else { COL_BTN_SEC };
    let bd = if b.active { COL_AMBER_BORDER } else { COL_BTN_SEC_BORDER };
    canvas.draw_rounded_rect(r.left, r.top, size, size, scale_dpi(6, dpi) as f32, bg, 255, Some((bd, 1.0)));
    let fg = if b.active { COL_AMBER_TEXT } else { COL_TEXT_PRIMARY };
    texts.push((b.glyph.to_string(), r, fg, true, DT_CENTER | DT_VCENTER | DT_SINGLELINE));
    parts.push((b.part, Rect { top: 0, bottom: bar_h, ..r }));
    r
}

fn draw_slider(canvas: &mut Canvas, r: Rect, frac: f64, disabled: bool, dpi: i32) {
    let inset = scale_dpi(6, dpi);
    let track_h = scale_dpi(4, dpi).max(2);
    let cy = (r.top + r.bottom) / 2;
    let x0 = r.left + inset;
    let width = (r.right - r.left - 2 * inset).max(1);
    let filled = (width as f64 * frac.clamp(0.0, 1.0)).round() as i32;
    let radius = track_h as f32 / 2.0;
    canvas.draw_rounded_rect(x0, cy - track_h / 2, width, track_h, radius, COL_BTN_SEC_BORDER, 255, None);
    let accent = if disabled { COL_TEXT_MUTED } else { COL_ACCENT };
    if filled > 0 {
        canvas.draw_rounded_rect(x0, cy - track_h / 2, filled, track_h, radius, accent, 255, None);
    }
    canvas.fill_circle((x0 + filled) as f32, cy as f32, scale_dpi(6, dpi) as f32, if disabled { COL_TEXT_MUTED } else { COL_TEXT_PRIMARY }, 255);
}

unsafe fn destroy_state(hwnd: *mut c_void) {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PlayerWin;
    if p.is_null() {
        return;
    }
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    let mut st = Box::from_raw(p);
    flush_dng(&mut st);
    st.pacer_stop.store(true, Ordering::Relaxed);
    if let Some(h) = st.pacer.take() {
        let _ = h.join();
    }
    OPEN.with(|o| o.borrow_mut().retain(|(h, _, _)| *h != hwnd as usize));
    drop(st); // stops audio + decoder threads, releases the GPU surface (video child still alive)
}

unsafe extern "system" fn player_proc(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_APP_TICK => {
            if let Some(st) = win_state(hwnd) {
                st.tick_pending.store(false, Ordering::Release);
                if IsIconic(hwnd) == 0 {
                    st.player.tick();
                    st.ticks = st.ticks.wrapping_add(1);
                    // The bar shows position / state: refresh it ~15 times a second.
                    if st.ticks % 4 == 0 {
                        invalidate_bar(st);
                    }
                }
            }
            0
        }
        WM_APP_PREPARED => {
            let prepared = *Box::from_raw(l_param as *mut Result<cinefs_player::player::Prepared, String>);
            finish_open(hwnd, prepared);
            0
        }
        WM_APP_STILL => {
            let done = Box::from_raw(l_param as *mut StillDone);
            if let Some(st) = win_state(hwnd) {
                still_finished(st, *done);
            }
            0
        }
        WM_SIZE => {
            if let Some(st) = win_state(hwnd) {
                layout_video(st);
                invalidate_bar(st);
            }
            0
        }
        WM_DPICHANGED => {
            if let Some(st) = win_state(hwnd) {
                st.dpi = ((w_param >> 16) & 0xFFFF) as i32;
                let r = &*(l_param as *const Rect);
                SetWindowPos(hwnd, ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, 0x0004);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PaintStruct = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Some(st) = win_state(hwnd) {
                let mut rc = Rect::default();
                GetClientRect(hwnd, &mut rc);
                let (cw, ch) = (rc.right - rc.left, rc.bottom - rc.top);
                paint_look(st, hdc, cw, ch);
                paint_bar(st, hdc, cw - side_w(st), ch);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_ACTIVATE => {
            SetFocus(hwnd);
            0
        }
        WM_KEYDOWN => {
            if let Some(st) = win_state(hwnd) {
                if handle_key(st, w_param) {
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, w_param, l_param)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Some(st) = win_state(hwnd) {
                let (x, y) = lparam_xy(l_param);
                let mut rc = Rect::default();
                GetClientRect(hwnd, &mut rc);
                let bar_top = rc.bottom - scale_dpi(BAR_H, st.dpi);
                if st.show_look && x >= st.side_x {
                    look_click(st, x - st.side_x, y, msg == WM_LBUTTONDBLCLK);
                } else if y >= bar_top {
                    click(st, x, y - bar_top);
                }
            }
            0
        }
        WM_MOUSEWHEEL_MSG => {
            if let Some(st) = win_state(hwnd) {
                let mut pt = Point { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                if st.show_look && pt.x >= st.side_x {
                    scroll_look(st, ((w_param >> 16) as i16) as i32);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if let Some(st) = win_state(hwnd) {
                let (x, y) = lparam_xy(l_param);
                if let Some(d) = st.drag {
                    drag_to(st, d, x);
                } else {
                    let mut rc = Rect::default();
                    GetClientRect(hwnd, &mut rc);
                    let in_side = st.show_look && x >= st.side_x;
                    let hover = if in_side { None } else { part_at(st, x, y - (rc.bottom - scale_dpi(BAR_H, st.dpi))) };
                    let look_hover = if in_side { look_part_at(st, x - st.side_x, y) } else { None };
                    if hover != st.hover {
                        st.hover = hover;
                        invalidate_bar(st);
                    }
                    if look_hover != st.look_hover {
                        st.look_hover = look_hover;
                        invalidate_look(st);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some(st) = win_state(hwnd) {
                if st.drag.take() == Some(Drag::Volume) {
                    save_volume(st);
                }
                flush_dng(st);
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if let Some(st) = win_state(hwnd) {
                if st.drag.take() == Some(Drag::Volume) {
                    save_volume(st);
                }
                flush_dng(st);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PENDING.with(|p| p.borrow_mut().retain(|o| o.hwnd != hwnd as usize));
            destroy_state(hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }))
    .unwrap_or(0)
}

/// The child the GPU draws into: it only forwards input to the player window.
unsafe extern "system" fn video_proc(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize {
    catch_unwind(AssertUnwindSafe(|| match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PaintStruct = zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            if let Some(st) = win_state(GetParent(hwnd)) {
                st.player.redraw(); // uncovered: draw on the next tick
            }
            0
        }
        WM_LBUTTONDOWN => {
            SetFocus(GetParent(hwnd));
            0
        }
        WM_KEYDOWN => {
            SendMessageW(GetParent(hwnd), msg, w_param, l_param);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }))
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timecode_matches_the_mac_player() {
        assert_eq!(timecode(0.0, 24.0), "00:00:00:00");
        assert_eq!(timecode(49.0, 23.976), "00:00:02:01");
        assert_eq!(timecode(3600.0 * 25.0, 25.0), "01:00:00:00");
    }

    #[test]
    fn look_slider_values_snap_to_their_step() {
        assert_eq!(snap(-4.0, 4.0, 0.5, 0.1), 0.0);
        assert_eq!(snap(-4.0, 4.0, 1.0, 0.1), 4.0);
        assert_eq!(snap(2000.0, 12000.0, 0.351, 50.0), 5500.0);
        assert!((frac_of(snap(-150.0, 150.0, 0.25, 1.0), -150.0, 150.0) - 0.25).abs() < 0.01);
    }

    #[test]
    fn sidebar_sliders_round_trip() {
        for a in [Adj::Exposure, Adj::Temp, Adj::Tint, Adj::Contrast] {
            let (lo, hi) = a.range();
            for v in [lo, (lo + hi) / 2.0, hi] {
                let back = a.value_at(a.pos(v));
                assert!((back - v).abs() <= a.step(), "{a:?} {v} -> {back}");
            }
        }
        // Temperature is spaced in mired: 5000 K sits well right of the linear midpoint.
        assert!(Adj::Temp.pos(5000.0) > 0.6);
        assert_eq!(signed(0.0, 2), "0.00");
        assert_eq!(signed(-12.0, 0), "\u{2212}12");
        assert_eq!(signed(0.7, 2), "+0.70");
    }

    #[test]
    fn slider_fraction_is_clamped_and_inset() {
        let r = Rect { left: 100, top: 0, right: 220, bottom: 40 };
        assert_eq!(slider_fraction(r, 110, 10), 0.0);
        assert_eq!(slider_fraction(r, 160, 10), 0.5);
        assert_eq!(slider_fraction(r, 500, 10), 1.0);
        assert_eq!(slider_fraction(r, 0, 10), 0.0);
    }
}
