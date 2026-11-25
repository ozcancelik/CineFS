//! Still frame export: renders one frame of a clip exactly like the player shows it (look,
//! adjustments, Rec.709 curve) at full sensor resolution with the stretch applied, and writes it
//! as an 8-bit PNG or a 16-bit TIFF.

use crate::engine::FrameProvider;
use crate::gpu::{Gpu, Renderer};
use crate::image_io;
use crate::player::{format_for_clip, ClipProvider};
use cinefs_core::vfs::MountedClip;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StillFormat {
    /// 8-bit RGB PNG: what the player shows, for sharing and reference.
    Png8,
    /// 16-bit RGB TIFF: for grading and retouching.
    Tiff16,
}

impl StillFormat {
    pub fn extension(self) -> &'static str {
        match self {
            StillFormat::Png8 => "png",
            StillFormat::Tiff16 => "tif",
        }
    }

    /// From a file extension (`png`, `tif`, `tiff`; any case).
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(StillFormat::Png8),
            "tif" | "tiff" => Some(StillFormat::Tiff16),
            _ => None,
        }
    }
}

/// A rendered frame: display-encoded RGBA, 0..1, row-major.
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<f32>,
}

/// Decodes frame `frame` of `clip` and renders it with the clip's current look.
pub fn render_still(gpu: &Gpu, clip: &Arc<MountedClip>, frame: usize) -> Result<Still, String> {
    let provider = ClipProvider::new(Arc::clone(clip));
    if frame >= provider.frame_count() {
        return Err(format!("frame {frame} is out of range (clip has {})", provider.frame_count()));
    }
    let samples = provider.decode(frame)?;
    let mut renderer = Renderer::new(gpu, wgpu::TextureFormat::Rgba32Float);
    renderer.set_format(&format_for_clip(clip))?;
    renderer.upload(&samples);
    let (width, height, rgba) = renderer.render_full_rgba32f()?;
    Ok(Still { width, height, rgba })
}

/// Encodes `still` as `format` (tagged sRGB, see [`crate::image_io`]).
pub fn encode_still(still: &Still, format: StillFormat) -> Vec<u8> {
    let (w, h) = (still.width as usize, still.height as usize);
    let rgb = still.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]);
    match format {
        StillFormat::Png8 => {
            let px: Vec<u8> = rgb.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
            image_io::encode_png_rgb8(w, h, &px, true)
        }
        StillFormat::Tiff16 => {
            let px: Vec<u16> = rgb.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16).collect();
            image_io::encode_tiff_rgb16(w, h, &px, Some(&image_io::srgb_icc_profile()))
        }
    }
}

/// Renders frame `frame` of `clip` and writes it to `path` (via a temporary file, so a failed
/// export never leaves a half-written image). Returns the image size.
pub fn export_still(
    gpu: &Gpu,
    clip: &Arc<MountedClip>,
    frame: usize,
    path: &Path,
    format: StillFormat,
) -> Result<(u32, u32), String> {
    let still = render_still(gpu, clip, frame)?;
    let bytes = encode_still(&still, format);
    let tmp = path.with_extension(format!("{}.partial", format.extension()));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })?;
    crate::log_info(&format!(
        "still: '{}' frame {frame} -> '{}' ({}x{}, {:?})",
        clip.folder_name,
        path.display(),
        still.width,
        still.height,
        format
    ));
    Ok((still.width, still.height))
}
