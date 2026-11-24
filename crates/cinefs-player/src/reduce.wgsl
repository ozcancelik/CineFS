// Pass 2 (only when clarity is used): box-average the linear image into a small texture
// (one texel per `block x block` source pixels) that pass 3 samples as the local average.

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

struct Reduce {
    src_size: vec2<f32>,
    block: f32,
    _pad: f32,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VsOut;
    o.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return o;
}

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> r: Reduce;

@fragment
fn fs_reduce(in: VsOut) -> @location(0) vec4<f32> {
    // 4 x 4 bilinear taps, each averaging a 2 x 2 group, spread over the block.
    let base = floor(in.pos.xy) * r.block;
    let step = r.block / 4.0;
    var acc = vec3<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let p = base + vec2<f32>((f32(i) + 0.5) * step, (f32(j) + 0.5) * step);
            acc += textureSampleLevel(src, samp, p / r.src_size, 0.0).rgb;
        }
    }
    return vec4<f32>(acc / 16.0, 1.0);
}
