//! A player bound to one clip and one native window surface.

use crate::audio::AudioOutput;
use crate::engine::{Engine, FrameProvider, Stats};
use crate::gpu::{FrameFormat, Gpu, Grade, Renderer};
use crate::still::{self, StillFormat};
use cinefs_core::vfs::MountedClip;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Decodes frames of a mounted clip with focus-pixel correction (the stretch is done by the viewport).
pub struct ClipProvider {
    clip: Arc<MountedClip>,
}

impl ClipProvider {
    pub fn new(clip: Arc<MountedClip>) -> Self {
        Self { clip }
    }
}

impl FrameProvider for ClipProvider {
    fn frame_count(&self) -> usize {
        self.clip.clip.frames.len()
    }

    fn fps(&self) -> f64 {
        self.clip.playback_fps()
    }

    fn decode(&self, index: usize) -> Result<Vec<u16>, String> {
        let c = &self.clip.clip;
        let rt = self.clip.runtime();
        let (w, h) = (c.width as usize, c.height as usize);
        let mut px = cinefs_core::focus_probe::decode_frame_u16(c, index).map_err(|e| e.to_string())?;
        if let Some(fix) = &rt.focus_fix {
            fix.apply_u16_ex(&mut px, w, h, rt.dual_iso.is_some());
        }
        if let Some(bp) = &rt.bad_pixels {
            bp.apply_u16_ex(&mut px, w, h, rt.dual_iso.is_some());
        }
        if let Some(diso) = &rt.dual_iso {
            diso.apply_u16(&mut px, w, h);
        }
        if let Some(st) = &rt.stripes {
            st.apply_u16(&mut px, w, h);
        }
        Ok(px)
    }
}

/// GPU frame description for `clip` (levels, CFA, white balance, camera -> Rec.709) with the
/// clip's look (exposure, white balance, highlight recovery) applied for preview.
pub fn format_for_clip(clip: &MountedClip) -> FrameFormat {
    let c = &clip.clip;
    let rt = clip.runtime();
    let look = rt.look;
    let meta = c.dynamic_metas.first();
    let as_shot = meta.map(|m| [m.wb_gain_r, m.wb_gain_g, m.wb_gain_b]).unwrap_or([1.0; 3]);
    let gains = look
        .white_balance
        .and_then(|(k, t)| cinefs_core::look::wb_gains(&c.color_matrix1, k, t))
        .unwrap_or(as_shot);
    let g = gains[1].max(0.001);
    let wb = [gains[0] / g, 1.0, gains[2] / g];
    let cfa = c.cfa_pattern.dng_bytes().map(|v| v as u32);
    let matrix = cinefs_core::thumbnail::camera_to_rec709(&c.color_matrix1, c.forward_matrix1.as_ref(), gains)
        .unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let (black, white) = if rt.dual_iso.is_some() {
        (0.0f32, 65535.0f32)
    } else {
        (c.levels.black as f32, c.levels.white as f32)
    };
    FrameFormat {
        width: c.width,
        height: c.height,
        cfa,
        black,
        white,
        wb,
        matrix,
        exposure: look.exposure_gain(),
        highlight_recovery: look.highlight_recovery,
        grade: Grade {
            contrast: look.contrast / 100.0,
            highlights: look.highlights / 100.0,
            shadows: look.shadows / 100.0,
            saturation: look.saturation / 100.0,
            vibrance: look.vibrance / 100.0,
            clarity: look.clarity / 100.0,
        },
        stretch_y: rt.stretch_y,
    }
}

pub struct Player {
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    pub engine: Engine,
    /// Declared after `engine` so the engine (which holds the audio clock) is dropped first.
    audio: Option<AudioOutput>,
    clip: Arc<MountedClip>,
    /// Look currently on the GPU; the clip's look is polled each tick and re-applied on change.
    look: cinefs_core::look::ClipLook,
    /// Conformed rate the engine runs at (polled each tick like the look).
    conform: Option<(u32, u32)>,
    dirty: bool,
    /// A decoded frame has been drawn (until then the window shows a loading indicator).
    has_picture: bool,
    /// Index of the frame currently on the GPU (what the window shows).
    shown_frame: Option<usize>,
}

/// Surface format the renderer is built for before the window exists. Nearly every Metal / DX12
/// swap chain offers it; if the real surface picks another one the renderer is rebuilt.
const PREFERRED_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// The slow part of starting a player, which needs no window: GPU device, shader compilation
/// and the decoder threads. [`Player::prepare`] runs on any thread, so the UI can open the window
/// (and show a loading indicator) while it works; [`Player::attach`] then finishes on the UI thread.
pub struct Prepared {
    gpu: Gpu,
    renderer: Renderer,
    format: wgpu::TextureFormat,
    fmt: FrameFormat,
    engine: Engine,
    clip: Arc<MountedClip>,
    fps: f64,
    /// Crash marker, removed when the player is attached (or this is dropped).
    init_guard: crate::gpu::InitGuard,
}

// `prepare` runs on a worker thread and the result moves to the UI thread.
const _: fn() = || {
    fn is_send<T: Send>() {}
    is_send::<Prepared>();
};

impl Player {
    /// Builds everything that does not need the window. Safe to call from a background thread.
    pub fn prepare(clip: Arc<MountedClip>) -> Result<Prepared, String> {
        // Armed across the driver-facing calls; a crash in there leaves the marker behind.
        let init_guard = crate::gpu::InitGuard::begin()?;
        let gpu = Gpu::with_instance(crate::gpu::new_instance(), None)?;
        let mut renderer = Renderer::new(&gpu, PREFERRED_FORMAT);
        let fmt = format_for_clip(&clip);
        renderer.set_format(&fmt)?;

        let frame_bytes = (fmt.width * fmt.height * 2) as usize;
        let fps = clip.playback_fps();
        let (threads, window) = Engine::auto_config(frame_bytes, fps);
        crate::log_info(&format!(
            "player: '{}' {}x{} @ {:.2} fps, {} decode threads, {}-frame read-ahead, GPU {:?}",
            clip.folder_name,
            fmt.width,
            fmt.height,
            fps,
            threads,
            window,
            gpu.adapter.get_info().name
        ));
        let engine = Engine::new(Arc::new(ClipProvider::new(clip.clone())), threads, window);
        Ok(Prepared { gpu, renderer, format: PREFERRED_FORMAT, fmt, engine, clip, fps, init_guard })
    }

    /// Finishes a [`Prepared`] player on the thread that owns the window (surface, audio device).
    ///
    /// # Safety
    /// `target` must refer to a live native view/window that outlives the returned player.
    pub unsafe fn attach(
        prepared: Prepared,
        target: wgpu::SurfaceTargetUnsafe,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let Prepared { gpu, mut renderer, format, fmt, mut engine, clip, fps, init_guard } = prepared;
        let surface = gpu.instance.create_surface_unsafe(target).map_err(|e| format!("surface: {e}"))?;
        let mut config = surface
            .get_default_config(&gpu.adapter, width.max(1), height.max(1))
            .ok_or("surface is not supported by the GPU adapter")?;
        // The shader applies the Rec.709 curve itself, so the surface must not be an sRGB format.
        let caps = surface.get_capabilities(&gpu.adapter);
        if let Some(f) = caps.formats.iter().copied().find(|f| !f.is_srgb()) {
            config.format = f;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        surface.configure(&gpu.device, &config);
        if config.format != format {
            renderer = Renderer::new(&gpu, config.format);
            renderer.set_format(&fmt)?;
        }
        drop(init_guard);

        let audio = match AudioOutput::for_clip(&clip) {
            Ok(a) => a,
            Err(e) => {
                // A missing / busy output device must not stop the picture: play silently.
                crate::log_warn(&format!("player: no audio output ({e}); using the wall clock"));
                None
            }
        };
        let rt = clip.runtime();
        let (look, conform) = (rt.look, rt.conform);
        if let Some(a) = &audio {
            engine.set_audio(a.core.clone());
        }
        // A conformed clip plays slowed down (or sped up): its sound would not line up.
        engine.set_rate(fps, conform.is_none());
        Ok(Self { gpu, surface, config, renderer, engine, audio, clip, look, conform, dirty: true, has_picture: false, shown_frame: None })
    }

    /// Prepare and attach in one go (blocks the calling thread for the whole start-up).
    ///
    /// # Safety
    /// `target` must refer to a live native view/window that outlives the returned player.
    pub unsafe fn new(
        clip: Arc<MountedClip>,
        target: wgpu::SurfaceTargetUnsafe,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Self::attach(Self::prepare(clip)?, target, width, height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if w == self.config.width && h == self.config.height {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.gpu.device, &self.config);
        self.dirty = true;
    }

    /// Call at display rate. Uploads and draws when a new frame is due (or after a resize).
    /// Returns `true` if something was drawn.
    pub fn tick(&mut self) -> bool {
        if let Some(a) = &mut self.audio {
            a.sync_device();
        }
        let rt = self.clip.runtime();
        if rt.look != self.look {
            self.look = rt.look;
            self.renderer.update_color(&format_for_clip(&self.clip));
            self.dirty = true;
        }
        if rt.conform != self.conform {
            self.conform = rt.conform;
            self.engine.set_rate(self.clip.playback_fps(), rt.conform.is_none());
        }
        if let Some((index, frame)) = self.engine.next_frame() {
            self.renderer.upload(&frame);
            self.shown_frame = Some(index);
            self.dirty = true;
        }
        if !self.dirty {
            return false;
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                let view = t.texture.create_view(&Default::default());
                self.renderer.render(&view, self.config.width, self.config.height);
                self.gpu.queue.present(t);
                self.dirty = false;
                if self.engine.stats().shown > 0 {
                    self.has_picture = true;
                }
                true
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.gpu.device, &self.config);
                false
            }
            _ => false, // occluded / timeout: try again next tick
        }
    }

    /// Forces the next `tick` to draw (after the window was uncovered / restored).
    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    /// `true` once a decoded frame has been presented.
    pub fn has_picture(&self) -> bool {
        self.has_picture
    }

    /// The clip this player shows (its look is set with [`MountedClip::set_look`]).
    pub fn clip(&self) -> &Arc<MountedClip> {
        &self.clip
    }

    /// `true` when sound is playing along (an output is open and the clip is not conformed).
    pub fn has_audio(&self) -> bool {
        self.audio.is_some() && self.engine.audio_active()
    }

    /// Chooses the preview transfer curve / gamut; redraws the shown frame.
    pub fn set_output(&mut self, output: crate::output::OutputTransform) {
        self.renderer.set_output(output);
        self.dirty = true;
    }

    /// Output volume 0..1 (0 = muted; the audio clock keeps running).
    pub fn set_volume(&self, v: f32) {
        if let Some(a) = &self.audio {
            a.core.set_volume(v);
        }
    }

    pub fn stats(&self) -> Stats {
        self.engine.stats()
    }

    /// The frame on screen (the transport position until the first frame is drawn).
    pub fn shown_frame(&self) -> usize {
        let last = self.engine.frame_count().saturating_sub(1);
        self.shown_frame.unwrap_or_else(|| self.engine.position().max(0.0).round() as usize).min(last)
    }

    /// Exports the frame on screen as a still image on a background thread (decoded again at full
    /// resolution and rendered with the clip's current look, on this player's GPU device).
    /// `done` runs on that thread with the image size or an error.
    pub fn export_still<F>(&self, path: PathBuf, format: StillFormat, done: F)
    where
        F: FnOnce(Result<(u32, u32), String>) + Send + 'static,
    {
        let (gpu, clip, frame) = (self.gpu.clone(), Arc::clone(&self.clip), self.shown_frame());
        // `done` must run exactly once, also when the thread cannot be started.
        let slot = Arc::new(Mutex::new(Some(done)));
        let thread_slot = Arc::clone(&slot);
        let spawned = std::thread::Builder::new().name("cinefs-still".into()).spawn(move || {
            let result = still::export_still(&gpu, &clip, frame, &path, format);
            if let Err(e) = &result {
                crate::log_warn(&format!("still: '{}' frame {frame}: {e}", clip.folder_name));
            }
            if let Some(done) = thread_slot.lock().ok().and_then(|mut d| d.take()) {
                done(result);
            }
        });
        if let Err(e) = spawned {
            let msg = format!("could not start the export thread: {e}");
            if let Some(done) = slot.lock().ok().and_then(|mut d| d.take()) {
                done(Err(msg.clone()));
            }
            crate::log_warn(&format!("still: {msg}"));
        }
    }
}
