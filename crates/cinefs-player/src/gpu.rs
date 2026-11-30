//! wgpu renderer: uploads a Bayer mosaic (`R16Uint`), debayers + colour-converts on the GPU into a
//! linear `Rgba16Float` image, then displays it aspect-fitted with the preview adjustments
//! ([`Grade`]) and the Rec.709 transfer curve. Clarity adds a pass that box-averages the linear
//! image into a small texture used as the local average.

use crate::output::OutputTransform;
use bytemuck::{Pod, Zeroable};

/// Preview-only adjustments applied in the display pass, each -1 .. 1 (0 = neutral).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grade {
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub clarity: f32,
}

/// Everything the GPU needs to know about the frames of one clip.
#[derive(Clone, Debug)]
pub struct FrameFormat {
    pub width: u32,
    pub height: u32,
    /// CFA colours of the 2x2 block in row-major order: 0 = R, 1 = G, 2 = B.
    pub cfa: [u32; 4],
    pub black: f32,
    pub white: f32,
    /// R, G, B white-balance gains.
    pub wb: [f32; 3],
    /// Row-major 3x3 camera(WB) -> linear Rec.709 matrix (identity when unknown).
    pub matrix: [f32; 9],
    /// Linear exposure gain applied after the colour matrix.
    pub exposure: f32,
    /// Rebuild clipped highlights from the unclipped channels and roll them off softly.
    pub highlight_recovery: bool,
    pub grade: Grade,
    /// Pixel height / width ratio (anamorphic stretch); 1.0 = square pixels.
    pub stretch_y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    size: [u32; 2],
    cfa_shift: [u32; 2],
    cfa: [u32; 4],
    black: f32,
    inv_range: f32,
    exposure: f32,
    highlight: f32,
    wb: [f32; 4],
    m0: [f32; 4],
    m1: [f32; 4],
    m2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GradeParams {
    contrast: f32,
    highlights: f32,
    shadows: f32,
    saturation: f32,
    vibrance: f32,
    clarity: f32,
    shoulder: f32,
    /// [`OutputTransform::index`]; 0 = Rec.709.
    curve: u32,
    blur_texel: [f32; 2],
    _pad2: [f32; 2],
    /// Rec.709 -> output gamut matrix rows (xyz used).
    gm0: [f32; 4],
    gm1: [f32; 4],
    gm2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ReduceParams {
    src_size: [f32; 2],
    block: f32,
    _pad: f32,
}

/// Source pixels per texel of the clarity local-average image (larger for big frames so the
/// effect covers a similar share of the picture).
fn reduce_block(width: u32) -> u32 {
    if width >= 2500 { 16 } else { 8 }
}

/// Cheap to clone: the wgpu handles are reference counted, so a clone shares the same device
/// (used to render stills on a background thread next to the player).
#[derive(Clone)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

/// Instance limited to the native backends (DX12/Vulkan on Windows, Metal on macOS). The default
/// instance also probes OpenGL, which crashes inside some old Intel OpenGL drivers.
pub fn new_instance() -> wgpu::Instance {
    #[cfg(windows)]
    let backends = wgpu::Backends::DX12 | wgpu::Backends::VULKAN;
    #[cfg(not(windows))]
    let backends = wgpu::Backends::PRIMARY;
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = backends;
    wgpu::Instance::new(desc)
}

/// Crash marker for GPU start-up. A native driver crash (access violation) cannot be caught in
/// Rust, so a marker file is written before the risky calls and removed once they succeed. If it
/// is still there on the next start, the previous start-up killed the process.
pub struct InitGuard(std::path::PathBuf);

impl InitGuard {
    /// `Err` (once) when the previous GPU start-up crashed the app; the marker is cleared so the
    /// next attempt (e.g. after a driver update) goes ahead.
    pub fn begin() -> Result<Self, String> {
        let path = cinefs_core::log::log_dir().join("gpu_init.pending");
        if path.exists() {
            let _ = std::fs::remove_file(&path);
            crate::log_warn("previous GPU start-up crashed the app (gpu_init.pending was left behind)");
            return Err("The graphics driver crashed the last time the player started. \
                Update your graphics driver, then try again."
                .into());
        }
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
        let _ = std::fs::write(&path, b"1");
        Ok(Self(path))
    }
}

impl Drop for InitGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Gpu {
    /// Creates a device; pass the target surface when presenting to a window so the adapter is compatible.
    pub fn new(surface: Option<&wgpu::Surface<'_>>) -> Result<Self, String> {
        Self::with_instance(new_instance(), surface)
    }

    pub fn with_instance(instance: wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self, String> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .map_err(|e| format!("no GPU adapter: {e}"))?;
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("cinefs-player"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: limits.max_texture_dimension_2d,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .map_err(|e| format!("GPU device: {e}"))?;
        Ok(Self { instance, adapter, device, queue })
    }
}

struct Resources {
    fmt: FrameFormat,
    bayer: wgpu::Texture,
    lin_view: wgpu::TextureView,
    small_view: wgpu::TextureView,
    small_size: (u32, u32),
    debayer_bg: wgpu::BindGroup,
    reduce_bg: wgpu::BindGroup,
    display_bg: wgpu::BindGroup,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    debayer_pipe: wgpu::RenderPipeline,
    debayer_bgl: wgpu::BindGroupLayout,
    reduce_pipe: wgpu::RenderPipeline,
    reduce_bgl: wgpu::BindGroupLayout,
    display_pipe: wgpu::RenderPipeline,
    display_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    grade_params: wgpu::Buffer,
    reduce_params: wgpu::Buffer,
    res: Option<Resources>,
    output: OutputTransform,
}

impl Renderer {
    /// `target_format` must be a non-sRGB format (the shader applies the Rec.709 curve itself).
    pub fn new(gpu: &Gpu, target_format: wgpu::TextureFormat) -> Self {
        let device = gpu.device.clone();
        let queue = gpu.queue.clone();

        let debayer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("debayer-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let uniform_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let reduce_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reduce-bgl"),
            entries: &[tex_entry(0), sampler_entry, uniform_entry(2)],
        });
        let display_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("display-bgl"),
            entries: &[tex_entry(0), sampler_entry, uniform_entry(2), tex_entry(3)],
        });

        let debayer_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("debayer"),
            source: wgpu::ShaderSource::Wgsl(include_str!("debayer.wgsl").into()),
        });
        let reduce_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reduce"),
            source: wgpu::ShaderSource::Wgsl(include_str!("reduce.wgsl").into()),
        });
        let display_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("display"),
            source: wgpu::ShaderSource::Wgsl(include_str!("display.wgsl").into()),
        });

        let make_pipe = |label: &str,
                         module: &wgpu::ShaderModule,
                         bgl: &wgpu::BindGroupLayout,
                         fs: &str,
                         format: wgpu::TextureFormat| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(bgl)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let debayer_pipe = make_pipe("debayer", &debayer_mod, &debayer_bgl, "fs_debayer", wgpu::TextureFormat::Rgba16Float);
        let reduce_pipe = make_pipe("reduce", &reduce_mod, &reduce_bgl, "fs_reduce", wgpu::TextureFormat::Rgba16Float);
        let display_pipe = make_pipe("display", &display_mod, &display_bgl, "fs_display", target_format);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = |label: &str, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let params = uniform("params", std::mem::size_of::<Params>());
        let grade_params = uniform("grade", std::mem::size_of::<GradeParams>());
        let reduce_params = uniform("reduce", std::mem::size_of::<ReduceParams>());

        Self {
            device,
            queue,
            debayer_pipe,
            debayer_bgl,
            reduce_pipe,
            reduce_bgl,
            display_pipe,
            display_bgl,
            sampler,
            params,
            grade_params,
            reduce_params,
            res: None,
            output: OutputTransform::default(),
        }
    }

    /// Chooses the preview transfer curve / gamut (takes effect at the next draw).
    pub fn set_output(&mut self, output: OutputTransform) {
        if self.output == output {
            return;
        }
        self.output = output;
        if let Some(fmt) = self.res.as_ref().map(|r| r.fmt.clone()) {
            self.write_params(&fmt);
        }
    }

    pub fn max_texture_dimension(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    /// (Re)allocates textures and uniforms for a clip's frame format.
    pub fn set_format(&mut self, fmt: &FrameFormat) -> Result<(), String> {
        let max = self.max_texture_dimension();
        if fmt.width > max || fmt.height > max {
            return Err(format!("frame {}x{} exceeds the GPU texture limit {max}", fmt.width, fmt.height));
        }
        let size = wgpu::Extent3d { width: fmt.width, height: fmt.height, depth_or_array_layers: 1 };
        let bayer = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bayer"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let lin = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("linear"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let block = reduce_block(fmt.width);
        let small_size = (fmt.width.div_ceil(block).max(1), fmt.height.div_ceil(block).max(1));
        let small = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("local-average"),
            size: wgpu::Extent3d { width: small_size.0, height: small_size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let bayer_view = bayer.create_view(&Default::default());
        let lin_view = lin.create_view(&Default::default());
        let small_view = small.create_view(&Default::default());
        let debayer_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("debayer-bg"),
            layout: &self.debayer_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&bayer_view) },
            ],
        });
        let reduce_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reduce-bg"),
            layout: &self.reduce_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&lin_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: self.reduce_params.as_entire_binding() },
            ],
        });
        let display_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("display-bg"),
            layout: &self.display_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&lin_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: self.grade_params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&small_view) },
            ],
        });
        let rp = ReduceParams { src_size: [fmt.width as f32, fmt.height as f32], block: block as f32, _pad: 0.0 };
        self.queue.write_buffer(&self.reduce_params, 0, bytemuck::bytes_of(&rp));

        self.res = Some(Resources {
            fmt: fmt.clone(),
            bayer,
            lin_view,
            small_view,
            small_size,
            debayer_bg,
            reduce_bg,
            display_bg,
        });
        self.write_params(fmt);
        Ok(())
    }

    /// Updates colour settings (white balance, matrix, exposure, highlight recovery) without
    /// reallocating textures. Size, CFA and levels must match the current format.
    pub fn update_color(&mut self, fmt: &FrameFormat) {
        if let Some(r) = &mut self.res {
            r.fmt = fmt.clone();
        }
        self.write_params(fmt);
    }

    fn write_params(&self, fmt: &FrameFormat) {
        let m = &fmt.matrix;
        let p = Params {
            size: [fmt.width, fmt.height],
            cfa_shift: [0, 0],
            cfa: fmt.cfa,
            black: fmt.black,
            inv_range: 1.0 / (fmt.white - fmt.black).max(1.0),
            exposure: fmt.exposure,
            highlight: if fmt.highlight_recovery { 1.0 } else { 0.0 },
            wb: [fmt.wb[0], fmt.wb[1], fmt.wb[2], 0.0],
            m0: [m[0], m[1], m[2], 0.0],
            m1: [m[3], m[4], m[5], 0.0],
            m2: [m[6], m[7], m[8], 0.0],
        };
        self.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));

        let small = self.res.as_ref().map_or((1, 1), |r| r.small_size);
        let gr = &fmt.grade;
        let gm = self.output.gamut_matrix();
        let gp = GradeParams {
            contrast: gr.contrast,
            highlights: gr.highlights,
            shadows: gr.shadows,
            saturation: gr.saturation,
            vibrance: gr.vibrance,
            clarity: gr.clarity,
            // A log curve needs its highlight headroom, so the soft roll-off is Rec.709 only.
            shoulder: if fmt.highlight_recovery && !self.output.is_log() { 1.0 } else { 0.0 },
            curve: self.output.index(),
            blur_texel: [1.0 / small.0 as f32, 1.0 / small.1 as f32],
            _pad2: [0.0; 2],
            gm0: [gm[0], gm[1], gm[2], 0.0],
            gm1: [gm[3], gm[4], gm[5], 0.0],
            gm2: [gm[6], gm[7], gm[8], 0.0],
        };
        self.queue.write_buffer(&self.grade_params, 0, bytemuck::bytes_of(&gp));
    }

    /// Uploads one Bayer frame (`width * height` samples).
    pub fn upload(&self, samples: &[u16]) {
        let Some(r) = &self.res else { return };
        let (w, h) = (r.fmt.width, r.fmt.height);
        if samples.len() < (w * h) as usize {
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &r.bayer,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytemuck::cast_slice(&samples[..(w * h) as usize]),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 2), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }

    /// Aspect-fitted viewport `(x, y, w, h)` inside a `tw x th` target.
    pub fn fit_viewport(&self, tw: u32, th: u32) -> (f32, f32, f32, f32) {
        let Some(r) = &self.res else { return (0.0, 0.0, tw as f32, th as f32) };
        let stretch = if r.fmt.stretch_y.is_finite() && r.fmt.stretch_y > 0.0 { r.fmt.stretch_y } else { 1.0 };
        let aspect = r.fmt.width as f64 / (r.fmt.height as f64 * stretch);
        let (tw_f, th_f) = (tw as f64, th as f64);
        let (w, h) = if tw_f / th_f > aspect { (th_f * aspect, th_f) } else { (tw_f, tw_f / aspect) };
        (((tw_f - w) / 2.0).floor() as f32, ((th_f - h) / 2.0).floor() as f32, w.floor() as f32, h.floor() as f32)
    }

    /// Debayers the last uploaded frame and draws it into `target` (a `tw x th` colour attachment).
    pub fn render(&self, target: &wgpu::TextureView, tw: u32, th: u32) {
        self.render_into(target, self.fit_viewport(tw, th));
    }

    /// Output size `(w, h)` at full sensor resolution with the stretch applied (one axis is
    /// enlarged, never reduced), so the whole target is picture with no letterbox.
    pub fn full_size(&self) -> (u32, u32) {
        let Some(r) = &self.res else { return (1, 1) };
        let s = if r.fmt.stretch_y.is_finite() && r.fmt.stretch_y > 0.0 { r.fmt.stretch_y } else { 1.0 };
        let (w, h) = (r.fmt.width as f64, r.fmt.height as f64);
        let (ow, oh) = if s >= 1.0 { (w, h * s) } else { (w / s, h) };
        (ow.round().max(1.0) as u32, oh.round().max(1.0) as u32)
    }

    fn render_into(&self, target: &wgpu::TextureView, viewport: (f32, f32, f32, f32)) {
        let Some(r) = &self.res else { return };
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("debayer"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &r.lin_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.debayer_pipe);
            pass.set_bind_group(0, &r.debayer_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        if r.fmt.grade.clarity != 0.0 {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reduce"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &r.small_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.reduce_pipe);
            pass.set_bind_group(0, &r.reduce_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("display"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let (x, y, w, h) = viewport;
            pass.set_viewport(x, y, w.max(1.0), h.max(1.0), 0.0, 1.0);
            pass.set_pipeline(&self.display_pipe);
            pass.set_bind_group(0, &r.display_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(Some(enc.finish()));
    }

    /// Renders into an offscreen `Rgba8Unorm` target and reads it back (tests / screenshots).
    /// The renderer must have been created with `TextureFormat::Rgba8Unorm`.
    pub fn render_to_rgba8(&self, tw: u32, th: u32) -> Vec<u8> {
        self.render_offscreen(wgpu::TextureFormat::Rgba8Unorm, 4, tw, th, self.fit_viewport(tw, th))
    }

    /// Renders the whole frame at [`Renderer::full_size`] into an `Rgba32Float` target and reads
    /// it back: display-encoded (Rec.709 curve) RGBA, 0..1, row-major. The renderer must have
    /// been created with `TextureFormat::Rgba32Float`. Returns `(width, height, pixels)`.
    pub fn render_full_rgba32f(&self) -> Result<(u32, u32, Vec<f32>), String> {
        let (w, h) = self.full_size();
        let max = self.max_texture_dimension();
        if w > max || h > max {
            return Err(format!("output {w}x{h} exceeds the GPU texture limit {max}"));
        }
        let bytes = self.render_offscreen(wgpu::TextureFormat::Rgba32Float, 16, w, h, (0.0, 0.0, w as f32, h as f32));
        Ok((w, h, bytes.chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect()))
    }

    fn render_offscreen(
        &self,
        format: wgpu::TextureFormat,
        bytes_per_px: u32,
        tw: u32,
        th: u32,
        viewport: (f32, f32, f32, f32),
    ) -> Vec<u8> {
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        self.render_into(&view, viewport);

        let line = tw * bytes_per_px;
        let row = line.div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row as u64) * (th as u64),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(th) },
            },
            wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(enc.finish()));
        let slice = buf.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range().expect("map readback");
        let (line, row) = (line as usize, row as usize);
        let mut out = vec![0u8; line * th as usize];
        for y in 0..th as usize {
            out[y * line..(y + 1) * line].copy_from_slice(&data[y * row..y * row + line]);
        }
        drop(data);
        buf.unmap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec709_oetf(v: f32) -> f32 {
        let c = v.clamp(0.0, 1.0);
        if c < 0.018 { 4.5 * c } else { 1.099 * c.powf(0.45) - 0.099 }
    }

    /// Smooth RGB test scene, mosaicked as RGGB, must come back (almost) unchanged after the GPU
    /// debayer + display chain. Skips when the machine has no GPU adapter.
    #[test]
    fn gpu_debayer_reproduces_smooth_scene() {
        let Ok(gpu) = Gpu::new(None) else {
            eprintln!("no GPU adapter, skipping");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let scene = |x: u32, y: u32| -> [f32; 3] {
            let fx = x as f32 / (w - 1) as f32;
            let fy = y as f32 / (h - 1) as f32;
            [0.15 + 0.5 * fx, 0.2 + 0.3 * fy + 0.1 * fx, 0.7 - 0.4 * fx * fy]
        };
        let cfa = [0u32, 1, 1, 2]; // RGGB
        let (black, white) = (64.0f32, 4095.0f32);
        let mut mosaic = vec![0u16; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let c = cfa[((y & 1) * 2 + (x & 1)) as usize] as usize;
                mosaic[(y * w + x) as usize] = (black + scene(x, y)[c] * (white - black)).round() as u16;
            }
        }
        let fmt = FrameFormat {
            width: w,
            height: h,
            cfa,
            black,
            white,
            wb: [1.0, 1.0, 1.0],
            matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            exposure: 1.0,
            highlight_recovery: false,
            grade: Grade::default(),
            stretch_y: 1.0,
        };
        let mut r = Renderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
        r.set_format(&fmt).unwrap();
        r.upload(&mosaic);
        let out = r.render_to_rgba8(w, h);

        let mut worst = 0.0f32;
        for y in 4..h - 4 {
            for x in 4..w - 4 {
                let exp = scene(x, y);
                for c in 0..3 {
                    let got = out[((y * w + x) * 4) as usize + c] as f32 / 255.0;
                    worst = worst.max((got - rec709_oetf(exp[c])).abs());
                }
            }
        }
        assert!(worst < 0.02, "worst channel error {worst}");
    }

    /// A fully clipped sensor area with strong WB gains and negative exposure must render
    /// neutral grey (not magenta); highlight recovery must keep it neutral and below white.
    #[test]
    fn clipped_highlights_stay_neutral() {
        let Ok(gpu) = Gpu::new(None) else { return };
        let (w, h) = (16u32, 16u32);
        let mosaic = vec![4095u16; (w * h) as usize];
        for recovery in [false, true] {
            let fmt = FrameFormat {
                width: w,
                height: h,
                cfa: [0, 1, 1, 2],
                black: 0.0,
                white: 4095.0,
                wb: [2.0, 1.0, 1.6],
                matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                exposure: 0.5,
                highlight_recovery: recovery,
                grade: Grade::default(),
                stretch_y: 1.0,
            };
            let mut r = Renderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
            r.set_format(&fmt).unwrap();
            r.upload(&mosaic);
            let out = r.render_to_rgba8(w, h);
            let i = ((8 * w + 8) * 4) as usize;
            let (cr, cg, cb) = (out[i] as i32, out[i + 1] as i32, out[i + 2] as i32);
            assert!((cr - cg).abs() <= 2 && (cb - cg).abs() <= 2, "recovery={recovery}: {cr} {cg} {cb}");
            assert!(cg < 250, "recovery={recovery}: clipped to white ({cg})");
        }
    }

    /// Renders a flat colour (linear, already white-balanced) through the full chain.
    fn render_flat(gpu: &Gpu, rgb: [f32; 3], grade: Grade) -> [i32; 3] {
        let (w, h) = (32u32, 32u32);
        let white = 4095.0f32;
        let cfa = [0u32, 1, 1, 2];
        let mut mosaic = vec![0u16; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let c = cfa[((y & 1) * 2 + (x & 1)) as usize] as usize;
                mosaic[(y * w + x) as usize] = (rgb[c] * white).round() as u16;
            }
        }
        let fmt = FrameFormat {
            width: w,
            height: h,
            cfa,
            black: 0.0,
            white,
            wb: [1.0; 3],
            matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            exposure: 1.0,
            highlight_recovery: false,
            grade,
            stretch_y: 1.0,
        };
        let mut r = Renderer::new(gpu, wgpu::TextureFormat::Rgba8Unorm);
        r.set_format(&fmt).unwrap();
        r.upload(&mosaic);
        let out = r.render_to_rgba8(w, h);
        let i = ((16 * w + 16) * 4) as usize;
        [out[i] as i32, out[i + 1] as i32, out[i + 2] as i32]
    }

    #[test]
    fn grade_adjustments_behave() {
        let Ok(gpu) = Gpu::new(None) else { return };
        let colour = [0.30, 0.15, 0.08];
        let base = render_flat(&gpu, colour, Grade::default());
        // Saturation -100: grey.
        let grey = render_flat(&gpu, colour, Grade { saturation: -1.0, ..Default::default() });
        assert!((grey[0] - grey[1]).abs() <= 1 && (grey[2] - grey[1]).abs() <= 1, "{grey:?}");
        // Contrast pivots on middle grey: an 18% grey stays put, a brighter tone gets brighter.
        let mid = [0.18; 3];
        let mid_c = render_flat(&gpu, mid, Grade { contrast: 1.0, ..Default::default() });
        let mid_0 = render_flat(&gpu, mid, Grade::default());
        assert!((mid_c[1] - mid_0[1]).abs() <= 2, "{mid_c:?} vs {mid_0:?}");
        let hi = [0.5; 3];
        assert!(render_flat(&gpu, hi, Grade { contrast: 1.0, ..Default::default() })[1] > render_flat(&gpu, hi, Grade::default())[1]);
        // Shadows lift dark tones; highlights pull bright ones down.
        let dark = [0.02; 3];
        assert!(render_flat(&gpu, dark, Grade { shadows: 1.0, ..Default::default() })[1] > render_flat(&gpu, dark, Grade::default())[1]);
        assert!(render_flat(&gpu, hi, Grade { highlights: -1.0, ..Default::default() })[1] < render_flat(&gpu, hi, Grade::default())[1]);
        // Clarity on a flat field changes nothing (no local contrast to boost), but runs the extra pass.
        let clar = render_flat(&gpu, colour, Grade { clarity: 1.0, ..Default::default() });
        for c in 0..3 {
            assert!((clar[c] - base[c]).abs() <= 2, "{clar:?} vs {base:?}");
        }
    }

    #[test]
    fn viewport_letterboxes_with_stretch() {
        let Ok(gpu) = Gpu::new(None) else { return };
        let mut r = Renderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
        let fmt = FrameFormat {
            width: 1408,
            height: 846,
            cfa: [0, 1, 1, 2],
            black: 0.0,
            white: 1.0,
            wb: [1.0; 3],
            matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            exposure: 1.0,
            highlight_recovery: false,
            grade: Grade::default(),
            stretch_y: 3.0,
        };
        r.set_format(&fmt).unwrap();
        // 1408 x (846*3) is portrait: in a 1000x500 window it must be pillarboxed.
        let (x, _, w, h) = r.fit_viewport(1000, 500);
        assert!(x > 0.0 && (h - 500.0).abs() <= 1.0 && w < 1000.0);
    }

    /// The WGSL curves and gamut matrix must agree with the reference in `output.rs`.
    #[test]
    fn output_transforms_match_reference() {
        let Ok(gpu) = Gpu::new(None) else { return };
        let (w, h) = (32u32, 32u32);
        let white = 4095.0f32;
        let cfa = [0u32, 1, 1, 2];
        // Linear Rec.709 test colours, from deep shadow to several stops over white.
        let colours = [[0.002f32, 0.004, 0.003], [0.02, 0.01, 0.015], [0.18, 0.18, 0.18], [0.30, 0.15, 0.08], [0.9, 0.5, 0.2], [2.0, 1.0, 0.6]];
        for t in OutputTransform::ALL {
            for rgb in colours {
                // The mosaic is 12-bit; pre-scale by 1/4 and use the exposure gain to reach > 1.0.
                let gain = 4.0f32;
                let mut mosaic = vec![0u16; (w * h) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let c = cfa[((y & 1) * 2 + (x & 1)) as usize] as usize;
                        mosaic[(y * w + x) as usize] = (rgb[c] / gain * white).round() as u16;
                    }
                }
                let fmt = FrameFormat {
                    width: w,
                    height: h,
                    cfa,
                    black: 0.0,
                    white,
                    wb: [1.0; 3],
                    matrix: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                    exposure: gain,
                    highlight_recovery: false,
                    grade: Grade::default(),
                    stretch_y: 1.0,
                };
                let mut r = Renderer::new(&gpu, wgpu::TextureFormat::Rgba32Float);
                r.set_format(&fmt).unwrap();
                r.set_output(t);
                r.upload(&mosaic);
                let (rw, _, px) = r.render_full_rgba32f().unwrap();
                let i = ((16 * rw + 16) * 4) as usize;
                // What was actually put in (the 12-bit mosaic rounds), through the reference.
                let lin: Vec<f64> = (0..3)
                    .map(|c| ((rgb[c] / gain * white).round() / white * gain) as f64)
                    .collect();
                let m = t.gamut_matrix_f64();
                for c in 0..3 {
                    let v = m[c * 3] * lin[0] + m[c * 3 + 1] * lin[1] + m[c * 3 + 2] * lin[2];
                    let want = t.encode(v).clamp(0.0, 1.0);
                    let got = px[i + c] as f64;
                    assert!((got - want).abs() < 4e-3, "{t:?} {rgb:?} ch{c}: GPU {got:.5}, reference {want:.5}");
                }
            }
        }
    }

    /// Rec.709 output must be exactly what the display produced before output transforms existed.
    #[test]
    fn rec709_output_is_unchanged_by_default() {
        let Ok(gpu) = Gpu::new(None) else { return };
        let grey = render_flat(&gpu, [0.18, 0.18, 0.18], Grade::default());
        // Rec.709 OETF of 0.18 = 0.4090 -> 104/255.
        assert!((grey[1] - 104).abs() <= 1, "{grey:?}");
    }
}
