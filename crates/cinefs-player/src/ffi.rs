//! C ABI for the native shells. The Mac app passes an `NSView*`; Windows uses the Rust API directly.

use crate::player::Player;
use cinefs_core::ffi::CineFsMountHandle;
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::ffi::CString;
#[cfg(target_os = "macos")]
use std::os::raw::c_char;
#[cfg(target_os = "macos")]
use std::ptr;

#[cfg(target_os = "macos")]
fn set_error(out: *mut *mut c_char, msg: &str) {
    if !out.is_null() {
        if let Ok(c) = CString::new(msg) {
            unsafe { *out = c.into_raw() };
        }
    }
}

/// Creates a player for clip `clip_index` of `handle`, drawing into `ns_view` (macOS `NSView*`).
/// Returns `NULL` on failure (message in `out_error`, free with `cinefs_free_string`).
/// The mount `handle` must outlive the player.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_create(
    handle: *const CineFsMountHandle,
    clip_index: usize,
    ns_view: *mut c_void,
    width: u32,
    height: u32,
    out_error: *mut *mut c_char,
) -> *mut Player {
    use raw_window_handle::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};
    if !out_error.is_null() {
        *out_error = ptr::null_mut();
    }
    if handle.is_null() || ns_view.is_null() {
        set_error(out_error, "null argument");
        return ptr::null_mut();
    }
    let mount = &*handle;
    let Some(clip) = mount.vfs.clips.get(clip_index).cloned() else {
        set_error(out_error, "clip index out of range");
        return ptr::null_mut();
    };
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
        raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr::NonNull::new_unchecked(ns_view))),
    };
    match Player::new(clip, target, width, height) {
        Ok(p) => Box::into_raw(Box::new(p)),
        Err(e) => {
            crate::log_warn(&format!("player create failed: {e}"));
            set_error(out_error, &e);
            ptr::null_mut()
        }
    }
}

/// First half of opening a player, which needs no view: GPU device, shaders, decoder threads.
/// Slow, so call it from a background thread; finish with `cinefs_player_create_prepared` on the
/// main thread. Returns `NULL` on failure (message in `out_error`, free with `cinefs_free_string`).
/// The mount `handle` must outlive the result.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_prepare(
    handle: *const CineFsMountHandle,
    clip_index: usize,
    out_error: *mut *mut c_char,
) -> *mut crate::player::Prepared {
    if !out_error.is_null() {
        *out_error = ptr::null_mut();
    }
    if handle.is_null() {
        set_error(out_error, "null argument");
        return ptr::null_mut();
    }
    let mount = &*handle;
    let Some(clip) = mount.vfs.clips.get(clip_index).cloned() else {
        set_error(out_error, "clip index out of range");
        return ptr::null_mut();
    };
    // A panic must not unwind across the C boundary (that aborts the whole app).
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Player::prepare(clip)))
        .unwrap_or_else(|_| Err("the GPU player crashed while starting".to_string()));
    match result {
        Ok(p) => Box::into_raw(Box::new(p)),
        Err(e) => {
            crate::log_warn(&format!("player prepare failed: {e}"));
            set_error(out_error, &e);
            ptr::null_mut()
        }
    }
}

/// Second half (main thread): attaches a prepared player to `ns_view`. Consumes `prepared`,
/// whether it succeeds or not.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_create_prepared(
    prepared: *mut crate::player::Prepared,
    ns_view: *mut c_void,
    width: u32,
    height: u32,
    out_error: *mut *mut c_char,
) -> *mut Player {
    use raw_window_handle::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};
    if !out_error.is_null() {
        *out_error = ptr::null_mut();
    }
    if prepared.is_null() {
        set_error(out_error, "null argument");
        return ptr::null_mut();
    }
    let prepared = *Box::from_raw(prepared);
    let Some(view) = ptr::NonNull::new(ns_view) else {
        set_error(out_error, "null argument");
        return ptr::null_mut();
    };
    let target = wgpu::SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
        raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(view)),
    };
    match Player::attach(prepared, target, width, height) {
        Ok(p) => Box::into_raw(Box::new(p)),
        Err(e) => {
            crate::log_warn(&format!("player create failed: {e}"));
            set_error(out_error, &e);
            ptr::null_mut()
        }
    }
}

/// Frees a prepared player that was never attached (the window closed first).
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_prepared_free(prepared: *mut crate::player::Prepared) {
    if !prepared.is_null() {
        drop(Box::from_raw(prepared));
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_destroy(p: *mut Player) {
    if !p.is_null() {
        drop(Box::from_raw(p));
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_resize(p: *mut Player, width: u32, height: u32) {
    if let Some(p) = p.as_mut() {
        p.resize(width, height);
    }
}

/// Call at display rate from the main thread. Returns 1 if a frame was drawn.
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_tick(p: *mut Player) -> u32 {
    p.as_mut().map_or(0, |p| p.tick() as u32)
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_play(p: *mut Player) {
    if let Some(p) = p.as_ref() {
        p.engine.play();
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_pause(p: *mut Player) {
    if let Some(p) = p.as_ref() {
        p.engine.pause();
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_toggle(p: *mut Player) {
    if let Some(p) = p.as_ref() {
        p.engine.toggle();
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_seek(p: *mut Player, frame: f64) {
    if let Some(p) = p.as_ref() {
        p.engine.seek(frame);
    }
}

#[no_mangle]
pub unsafe extern "C" fn cinefs_player_set_loop(p: *mut Player, on: u32) {
    if let Some(p) = p.as_ref() {
        p.engine.set_looping(on != 0);
    }
}

/// 1 once a decoded frame has been drawn (the window can drop its loading indicator).
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_has_picture(p: *const Player) -> u32 {
    p.as_ref().map_or(0, |p| p.has_picture() as u32)
}

/// 1 if the clip has sound and an output device is open (the picture then follows the audio clock).
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_has_audio(p: *const Player) -> u32 {
    p.as_ref().map_or(0, |p| p.has_audio() as u32)
}

/// Output volume, 0.0 (muted) .. 1.0.
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_set_volume(p: *mut Player, volume: f32) {
    if let Some(p) = p.as_ref() {
        p.set_volume(volume);
    }
}

/// Number of preview output transforms (Rec.709 first = 0).
#[no_mangle]
pub extern "C" fn cinefs_output_transform_count() -> u32 {
    crate::output::OutputTransform::ALL.len() as u32
}

/// Menu title of output transform `index` (static, NUL-terminated, never freed); `NULL` if out of range.
#[no_mangle]
pub extern "C" fn cinefs_output_transform_name(index: u32) -> *const std::os::raw::c_char {
    use crate::output::OutputTransform as T;
    match T::ALL.get(index as usize) {
        Some(T::Rec709) => c"Rec.709".as_ptr(),
        Some(T::DaVinciIntermediate) => c"DaVinci Intermediate / Wide Gamut".as_ptr(),
        Some(T::CanonLog3) => c"Canon Log 3 / Cinema Gamut".as_ptr(),
        Some(T::SLog3) => c"S-Log3 / S-Gamut3.Cine".as_ptr(),
        Some(T::LogC3) => c"ARRI LogC3 / Wide Gamut 3".as_ptr(),
        None => std::ptr::null(),
    }
}

/// Selects the preview output transform (index from the list above). Preview only.
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_set_output(p: *mut Player, index: u32) {
    if let Some(p) = p.as_mut() {
        p.set_output(crate::output::OutputTransform::from_index(index));
    }
}

/// Reads the transport state. Any output pointer may be `NULL`.
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_state(
    p: *const Player,
    out_position: *mut f64,
    out_frame_count: *mut u64,
    out_fps: *mut f64,
    out_playing: *mut u32,
    out_dropped: *mut u64,
) {
    let Some(p) = p.as_ref() else { return };
    if !out_position.is_null() {
        *out_position = p.engine.position();
    }
    if !out_frame_count.is_null() {
        *out_frame_count = p.engine.frame_count() as u64;
    }
    if !out_fps.is_null() {
        *out_fps = p.engine.fps();
    }
    if !out_playing.is_null() {
        *out_playing = p.engine.is_playing() as u32;
    }
    if !out_dropped.is_null() {
        *out_dropped = p.stats().dropped;
    }
}

/// Index of the frame on screen (for naming an exported still).
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_shown_frame(p: *const Player) -> u64 {
    p.as_ref().map_or(0, |p| p.shown_frame() as u64)
}

/// Called once when a still export ends: `ok` 1 with the image size, or 0 with the reason in
/// `error` (only valid during the call). Runs on a background thread.
pub type CineFsStillDoneFn =
    unsafe extern "C" fn(ctx: *mut c_void, ok: u32, width: u32, height: u32, error: *const std::os::raw::c_char);

struct SendPtr(*mut c_void);
// SAFETY: the pointer is only handed back to the caller's callback, which owns its thread safety.
unsafe impl Send for SendPtr {}

/// Exports the frame on screen to `path` in the background. `format`: 0 = 8-bit PNG,
/// 1 = 16-bit TIFF. Returns 1 if started (`done` is then called exactly once), 0 on bad arguments.
#[no_mangle]
pub unsafe extern "C" fn cinefs_player_export_still(
    p: *const Player,
    path: *const std::os::raw::c_char,
    format: u32,
    done: Option<CineFsStillDoneFn>,
    ctx: *mut c_void,
) -> u32 {
    let (Some(p), Some(done)) = (p.as_ref(), done) else { return 0 };
    if path.is_null() {
        return 0;
    }
    let Ok(path) = std::ffi::CStr::from_ptr(path).to_str() else { return 0 };
    let format = match format {
        0 => crate::still::StillFormat::Png8,
        1 => crate::still::StillFormat::Tiff16,
        _ => return 0,
    };
    let ctx = SendPtr(ctx);
    p.export_still(path.into(), format, move |result| {
        let ctx = ctx;
        match result {
            Ok((w, h)) => done(ctx.0, 1, w, h, std::ptr::null()),
            Err(e) => {
                let msg = std::ffi::CString::new(e.replace('\0', " ")).unwrap_or_default();
                done(ctx.0, 0, 0, 0, msg.as_ptr());
            }
        }
    });
    1
}

#[allow(dead_code)]
fn _keep(_: *mut c_void, _: *const CineFsMountHandle) {}
