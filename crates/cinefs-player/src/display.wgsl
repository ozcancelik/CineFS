// Pass 3: sample the linear image (bilinear, aspect-fitted viewport), apply the preview-only
// adjustments (clarity, shadows / highlights, contrast, saturation / vibrance), an optional soft
// highlight roll-off, and the output transform: the Rec.709 OETF, or a log curve after a gamut
// change (see output.rs, which holds the reference maths and the sources). All adjustments are
// neutral at 0.

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

struct Grade {
    contrast: f32,     // -1 .. 1 (each of these: 0 = neutral)
    highlights: f32,
    shadows: f32,
    saturation: f32,
    vibrance: f32,
    clarity: f32,
    shoulder: f32,     // 1 = soft roll-off of values above ~0.8 (with highlight recovery)
    curve: u32,        // 0 Rec.709, 1 DaVinci Intermediate, 2 Canon Log 3, 3 S-Log3, 4 ARRI LogC3
    blur_texel: vec2<f32>, // texel size of the local-average image used by clarity
    _pad2: vec2<f32>,
    gm0: vec4<f32>,    // linear Rec.709 -> output gamut matrix rows (xyz used)
    gm1: vec4<f32>,
    gm2: vec4<f32>,
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: VsOut;
    o.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return o;
}

@group(0) @binding(0) var lin_tex: texture_2d<f32>;
@group(0) @binding(1) var lin_samp: sampler;
@group(0) @binding(2) var<uniform> g: Grade;
@group(0) @binding(3) var blur_tex: texture_2d<f32>;

fn oetf709(v: f32) -> f32 {
    let c = clamp(v, 0.0, 1.0);
    if (c < 0.018) { return 4.5 * c; }
    return 1.099 * pow(c, 0.45) - 0.099;
}

const LOG10_2: f32 = 0.30102999566;

fn log10f(v: f32) -> f32 {
    return log2(v) * LOG10_2;
}

// Blackmagic DaVinci Intermediate.
fn enc_davinci(x: f32) -> f32 {
    if (x > 0.00262409) { return (log2(x + 0.0075) + 7.0) * 0.07329248; }
    return x * 10.44426855;
}

// Canon Log 3.
fn enc_clog3(xr: f32) -> f32 {
    let x = xr / 0.9;   // reflection input: 90 % white = 1.0
    if (x < -0.014) { return -0.36726845 * log10f(1.0 - 14.98325 * x) + 0.12783901; }
    if (x <= 0.014) { return 1.9754798 * x + 0.12512219; }
    return 0.36726845 * log10f(14.98325 * x + 1.0) + 0.12240537;
}

// Sony S-Log3.
fn enc_slog3(x: f32) -> f32 {
    if (x >= 0.01125) { return (420.0 + log10f((x + 0.01) / 0.19) * 261.5) / 1023.0; }
    return (x * (171.2102946929 - 95.0) / 0.01125 + 95.0) / 1023.0;
}

// ARRI LogC3, EI 800.
fn enc_logc3(x: f32) -> f32 {
    if (x > 0.010591) { return 0.24719 * log10f(5.555556 * x + 0.052272) + 0.385537; }
    return 5.367655 * x + 0.092809;
}

fn encode_curve(v: f32) -> f32 {
    switch g.curve {
        case 1u: { return enc_davinci(v); }
        case 2u: { return enc_clog3(v); }
        case 3u: { return enc_slog3(v); }
        case 4u: { return enc_logc3(v); }
        default: { return oetf709(v); }
    }
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Linear up to the knee, then compresses everything above into 1.0.
fn shoulder(x: f32) -> f32 {
    let k = 0.8;
    if (x <= k) { return x; }
    return k + (1.0 - k) * (1.0 - exp(-(x - k) / (1.0 - k)));
}

@fragment
fn fs_display(in: VsOut) -> @location(0) vec4<f32> {
    var c = textureSampleLevel(lin_tex, lin_samp, in.uv, 0.0).rgb;
    let y0 = max(luma(c), 1e-6);
    let e = log2(y0 / 0.18);   // stops from middle grey
    var stops = 0.0;

    if (g.clarity != 0.0) {
        // Local contrast: distance (in stops) from a soft local average, strongest in midtones.
        var b = vec3<f32>(0.0);
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let w = f32((2 - abs(dx)) * (2 - abs(dy)));
                let o = vec2<f32>(f32(dx), f32(dy)) * g.blur_texel;
                b += textureSampleLevel(blur_tex, lin_samp, in.uv + o, 0.0).rgb * w;
            }
        }
        let yb = max(luma(b / 16.0), 1e-6);
        let d = clamp(log2(y0 / yb), -2.0, 2.0);
        stops += g.clarity * 0.8 * d * exp(-e * e / 18.0);
    }

    // Shadows lift / lower the tones below middle grey, highlights the ones above it.
    stops += g.shadows * 1.5 * (1.0 - smoothstep(-5.0, 0.0, e));
    stops += g.highlights * 1.5 * smoothstep(-1.0, 2.5, e);
    // Contrast pivots around middle grey in log space.
    stops += (e + stops) * g.contrast * 0.6;
    c = c * exp2(stops);

    // Saturation scales all colour; vibrance mostly the less saturated colours.
    let y = luma(c);
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let s = select(0.0, (mx - mn) / mx, mx > 1e-6);
    let k = max(1.0 + g.saturation + g.vibrance * (1.0 - s), 0.0);
    c = max(vec3<f32>(y) + (c - vec3<f32>(y)) * k, vec3<f32>(0.0));

    if (g.shoulder > 0.5) {
        c = vec3<f32>(shoulder(c.r), shoulder(c.g), shoulder(c.b));
    }
    if (g.curve != 0u) {
        c = vec3<f32>(dot(g.gm0.xyz, c), dot(g.gm1.xyz, c), dot(g.gm2.xyz, c));
    }
    return vec4<f32>(clamp(vec3<f32>(encode_curve(c.r), encode_curve(c.g), encode_curve(c.b)), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
