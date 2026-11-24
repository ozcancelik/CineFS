//! Per-clip "look" set from the player: exposure, white balance, tone, colour and detail.
//!
//! A look always drives the player preview. When `apply_to_dng` is set, exposure and white
//! balance are also written into the virtual DNG as metadata (`BaselineExposure`,
//! `AsShotNeutral`), so the editing application opens the clip with them while the raw pixels
//! (and LJ92 passthrough) stay untouched. Everything else (contrast, highlights, shadows,
//! saturation, vibrance, clarity, highlight recovery) has no DNG equivalent and is preview-only.
//!
//! The look also carries the clip's playback frame rate ([`FpsChoice`]): a high-frame-rate clip
//! can be conformed to e.g. 24 fps, which slows it down in the player and writes the new rate
//! into the DNG `FrameRate` tag, so the editing application treats it as slow motion. Unlike the
//! adjustments, a conform always reaches the DNG (there is no preview-only frame rate).
//!
//! Looks are remembered per source clip in a small tab-separated file whose path the app sets
//! with [`set_store_path`], so they come back when the clip is mounted again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Exposure range offered by the UIs (stops).
pub const EXPOSURE_MIN: f32 = -4.0;
pub const EXPOSURE_MAX: f32 = 4.0;
/// White balance ranges offered by the UIs.
pub const KELVIN_MIN: f32 = 2000.0;
pub const KELVIN_MAX: f32 = 12000.0;
pub const TINT_MIN: f32 = -150.0;
pub const TINT_MAX: f32 = 150.0;
/// Range of the preview-only adjustments (contrast, highlights, ...): -100 .. 100, 0 = neutral.
pub const ADJUST_MIN: f32 = -100.0;
pub const ADJUST_MAX: f32 = 100.0;

/// Frame rates offered for conforming (`num / den`).
pub const PLAYBACK_RATES: [(u32, u32); 5] = [(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1)];

/// Clips recorded at this rate or faster count as high frame rate for the global conform rule.
pub const HFR_MIN_FPS: f64 = 47.0;

/// Playback frame rate chosen for one clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FpsChoice {
    /// Follow the global high-frame-rate rule ([`set_conform_rule`]).
    #[default]
    Auto,
    /// Always the capture frame rate, whatever the rule says.
    Native,
    /// Play and deliver the clip at `num / den` fps.
    Rate(u32, u32),
}

/// Per-clip look set from the player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipLook {
    /// Exposure offset in stops.
    pub exposure_ev: f32,
    /// `Some((kelvin, tint))` overrides the as-shot white balance; `None` keeps it.
    pub white_balance: Option<(f32, f32)>,
    /// Preview only, each -100 .. 100 (0 = neutral).
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub clarity: f32,
    /// Preview only: rebuild clipped highlights from the unclipped channels and roll them off.
    pub highlight_recovery: bool,
    /// Also write exposure and white balance into the DNG metadata for the editing application.
    pub apply_to_dng: bool,
    /// Playback frame rate (player and DNG `FrameRate`); see [`effective_fps`].
    pub playback_fps: FpsChoice,
}

impl Default for ClipLook {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            white_balance: None,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            saturation: 0.0,
            vibrance: 0.0,
            clarity: 0.0,
            highlight_recovery: false,
            apply_to_dng: false,
            playback_fps: FpsChoice::Auto,
        }
    }
}

/// What a look changes in the DNG header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DngLook {
    pub exposure_ev: f32,
    pub white_balance: Option<(f32, f32)>,
}

impl ClipLook {
    /// Clamps every value to the supported ranges (and rejects non-finite input).
    pub fn sanitized(self) -> Self {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        let adj = |v: f32| fin(v, 0.0).clamp(ADJUST_MIN, ADJUST_MAX);
        Self {
            exposure_ev: fin(self.exposure_ev, 0.0).clamp(EXPOSURE_MIN, EXPOSURE_MAX),
            white_balance: self.white_balance.and_then(|(k, t)| {
                (k.is_finite() && k > 0.0)
                    .then(|| (k.clamp(KELVIN_MIN, KELVIN_MAX), fin(t, 0.0).clamp(TINT_MIN, TINT_MAX)))
            }),
            contrast: adj(self.contrast),
            highlights: adj(self.highlights),
            shadows: adj(self.shadows),
            saturation: adj(self.saturation),
            vibrance: adj(self.vibrance),
            clarity: adj(self.clarity),
            highlight_recovery: self.highlight_recovery,
            apply_to_dng: self.apply_to_dng,
            playback_fps: match self.playback_fps {
                FpsChoice::Rate(n, d) if !valid_rate(n, d) => FpsChoice::Auto,
                c => c,
            },
        }
    }

    /// The DNG metadata part of the look, `None` when it is preview-only (or changes nothing).
    pub fn dng(&self) -> Option<DngLook> {
        if !self.apply_to_dng || (self.exposure_ev == 0.0 && self.white_balance.is_none()) {
            return None;
        }
        Some(DngLook { exposure_ev: self.exposure_ev, white_balance: self.white_balance })
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// `true` when nothing changes the picture (the output choice and frame rate do not count).
    pub fn is_neutral(&self) -> bool {
        Self { apply_to_dng: false, playback_fps: FpsChoice::Auto, ..*self } == Self::default()
    }

    /// The same look with every adjustment back to neutral, keeping the output choice and the
    /// frame rate.
    pub fn reset(&self) -> Self {
        Self { apply_to_dng: self.apply_to_dng, playback_fps: self.playback_fps, ..Self::default() }
    }

    /// Linear gain of the exposure offset.
    pub fn exposure_gain(&self) -> f32 {
        2f32.powf(self.exposure_ev)
    }
}

// ---- Playback frame rate (conform) ----------------------------------------------------------

fn valid_rate(num: u32, den: u32) -> bool {
    num > 0 && den > 0 && (1.0..=240.0).contains(&(num as f64 / den as f64))
}

/// Global rule: conform high-frame-rate clips (>= [`HFR_MIN_FPS`]) whose choice is
/// [`FpsChoice::Auto`] to this rate. `None` = off.
static CONFORM_RULE: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// Sets the global high-frame-rate rule (`None` = off). Mounted clips pick it up with
/// [`crate::vfs::CineFs::refresh_conform`]; clips mounted later use it straight away.
pub fn set_conform_rule(rate: Option<(u32, u32)>) {
    *CONFORM_RULE.lock().unwrap() = rate.filter(|&(n, d)| valid_rate(n, d));
}

pub fn conform_rule() -> Option<(u32, u32)> {
    *CONFORM_RULE.lock().unwrap()
}

/// The rate a clip recorded at `capture` fps is played and delivered at, `None` when it stays
/// at its capture rate.
pub fn effective_fps(choice: FpsChoice, capture: f64) -> Option<(u32, u32)> {
    effective_fps_with(choice, capture, conform_rule())
}

fn effective_fps_with(choice: FpsChoice, capture: f64, rule: Option<(u32, u32)>) -> Option<(u32, u32)> {
    let (n, d) = match choice {
        FpsChoice::Auto => rule.filter(|_| capture >= HFR_MIN_FPS)?,
        FpsChoice::Native => return None,
        FpsChoice::Rate(n, d) => (n, d),
    };
    let f = n as f64 / d as f64;
    (valid_rate(n, d) && (f - capture).abs() > 0.001).then_some((n, d))
}

/// Short display form of a frame rate: "24", "23.976", "29.97", "59.94", "30.1".
pub fn format_fps(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.005 {
        return format!("{}", fps.round() as i64);
    }
    // NTSC-style rates (n * 1000 / 1001) keep three decimals, anything else two.
    let ntsc = (fps * 1.001 - (fps * 1.001).round()).abs() < 0.002;
    let s = if ntsc { format!("{fps:.3}") } else { format!("{fps:.2}") };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn format_choice(c: FpsChoice) -> String {
    match c {
        FpsChoice::Auto => "auto".into(),
        FpsChoice::Native => "native".into(),
        FpsChoice::Rate(n, d) => format!("{n}/{d}"),
    }
}

fn parse_choice(s: &str) -> FpsChoice {
    let s = s.trim();
    if s == "native" {
        return FpsChoice::Native;
    }
    let mut it = s.split('/');
    match (it.next().and_then(|v| v.parse().ok()), it.next().and_then(|v| v.parse().ok())) {
        (Some(n), Some(d)) if valid_rate(n, d) => FpsChoice::Rate(n, d),
        _ => FpsChoice::Auto,
    }
}

// ---- Colour temperature <-> camera white balance -------------------------------------------

/// Planckian locus in CIE 1960 (u, v) (Krystek's approximation, 1000 K .. 15000 K).
fn planck_uv(t: f64) -> (f64, f64) {
    let u = (0.860_117_757 + 1.541_182_54e-4 * t + 1.286_412_12e-7 * t * t)
        / (1.0 + 8.424_202_35e-4 * t + 7.081_451_63e-7 * t * t);
    let v = (0.317_398_726 + 4.228_062_45e-5 * t + 4.204_816_91e-8 * t * t)
        / (1.0 - 2.897_418_16e-5 * t + 1.614_560_53e-7 * t * t);
    (u, v)
}

/// Illuminant XYZ (Y = 1) for a colour temperature and tint. Positive tint is a greener
/// illuminant, which renders the picture more magenta (same direction as Adobe / Resolve sliders).
pub fn kelvin_tint_to_xyz(kelvin: f64, tint: f64) -> [f64; 3] {
    let t = kelvin.clamp(1000.0, 15000.0);
    let (u0, v0) = planck_uv(t);
    let (u1, v1) = planck_uv(t + 1.0);
    let (du, dv) = (u1 - u0, v1 - v0);
    let len = (du * du + dv * dv).sqrt().max(1e-12);
    // Unit normal to the locus pointing towards green (+v).
    let (mut nu, mut nv) = (-dv / len, du / len);
    if nv < 0.0 {
        nu = -nu;
        nv = -nv;
    }
    let d = tint / 3000.0;
    let (u, v) = (u0 + nu * d, v0 + nv * d);
    let den = 2.0 * u - 8.0 * v + 4.0;
    let (x, y) = (3.0 * u / den, 2.0 * v / den);
    [x / y, 1.0, (1.0 - x - y) / y]
}

fn usable_matrix(cm: &[f64; 9]) -> bool {
    let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    cm.iter().all(|v| v.is_finite()) && cm.iter().any(|v| *v != 0.0) && *cm != identity
}

/// Camera RGB of a neutral under the illuminant, normalised to green = 1.
fn camera_neutral(cm: &[f64; 9], xyz: [f64; 3]) -> Option<[f64; 3]> {
    let n = [
        cm[0] * xyz[0] + cm[1] * xyz[1] + cm[2] * xyz[2],
        cm[3] * xyz[0] + cm[4] * xyz[1] + cm[5] * xyz[2],
        cm[6] * xyz[0] + cm[7] * xyz[1] + cm[8] * xyz[2],
    ];
    if n.iter().any(|v| !v.is_finite() || *v <= 1e-6) {
        return None;
    }
    Some([n[0] / n[1], 1.0, n[2] / n[1]])
}

/// White-balance gains (R, G = 1, B) for `kelvin` / `tint` through the DNG `ColorMatrix1`
/// (XYZ -> camera). `None` when the clip has no usable matrix.
pub fn wb_gains(cm: &[f64; 9], kelvin: f32, tint: f32) -> Option<[f32; 3]> {
    if !usable_matrix(cm) {
        return None;
    }
    let n = camera_neutral(cm, kelvin_tint_to_xyz(kelvin as f64, tint as f64))?;
    Some([(1.0 / n[0]) as f32, 1.0, (1.0 / n[2]) as f32])
}

/// Closest (kelvin, tint) for as-shot gains (R, G, B), for showing the as-shot value in the UI.
pub fn estimate_kelvin_tint(cm: &[f64; 9], gains: [f32; 3]) -> Option<(f32, f32)> {
    if !usable_matrix(cm) || gains.iter().any(|g| !g.is_finite() || *g <= 0.0) {
        return None;
    }
    let g = gains[1] as f64;
    // Compare in log space so red and blue errors weigh the same.
    let target = [(g / gains[0] as f64).ln(), (g / gains[2] as f64).ln()];
    let err = |k: f64, t: f64| -> f64 {
        match camera_neutral(cm, kelvin_tint_to_xyz(k, t)) {
            Some(n) => (n[0].ln() - target[0]).powi(2) + (n[2].ln() - target[1]).powi(2),
            None => f64::INFINITY,
        }
    };
    let (kmin, kmax) = (KELVIN_MIN as f64, KELVIN_MAX as f64);
    let (tmin, tmax) = (TINT_MIN as f64, TINT_MAX as f64);
    let mut best = (5000.0, 0.0, f64::INFINITY);
    // Coarse grid (mired steps are perceptually even), then local refinement.
    for i in 0..=80 {
        let mired = 1e6 / kmax + (1e6 / kmin - 1e6 / kmax) * i as f64 / 80.0;
        let k = 1e6 / mired;
        for j in 0..=30 {
            let t = tmin + (tmax - tmin) * j as f64 / 30.0;
            let e = err(k, t);
            if e < best.2 {
                best = (k, t, e);
            }
        }
    }
    let (mut dk, mut dt) = (best.0 * 0.05, 10.0);
    for _ in 0..40 {
        let mut improved = false;
        for (sk, st) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let (k, t) = ((best.0 + sk * dk).clamp(kmin, kmax), (best.1 + st * dt).clamp(tmin, tmax));
            let e = err(k, t);
            if e < best.2 {
                best = (k, t, e);
                improved = true;
            }
        }
        if !improved {
            dk *= 0.5;
            dt *= 0.5;
        }
    }
    best.2.is_finite().then(|| (best.0.round() as f32, best.1.round() as f32))
}

// ---- Persistence -------------------------------------------------------------------------

struct Store {
    path: Option<PathBuf>,
    looks: HashMap<String, ClipLook>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

fn key_for(source: &Path) -> String {
    std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf()).to_string_lossy().into_owned()
}

fn parse_line(line: &str) -> Option<(String, ClipLook)> {
    let f: Vec<&str> = line.split('\t').collect();
    if f.len() < 6 || f[0].is_empty() || f[0].starts_with('#') {
        return None;
    }
    let num = |s: &str| s.trim().parse::<f32>().ok();
    // Columns added later are optional (missing = neutral).
    let opt = |i: usize| f.get(i).and_then(|s| num(s)).unwrap_or(0.0);
    let kelvin = num(f[2])?;
    let look = ClipLook {
        exposure_ev: num(f[1])?,
        white_balance: (kelvin > 0.0).then_some((kelvin, num(f[3])?)),
        highlight_recovery: f[4].trim() == "1",
        apply_to_dng: f[5].trim() == "1",
        contrast: opt(6),
        highlights: opt(7),
        shadows: opt(8),
        saturation: opt(9),
        vibrance: opt(10),
        clarity: opt(11),
        playback_fps: f.get(12).map_or(FpsChoice::Auto, |s| parse_choice(s)),
    }
    .sanitized();
    Some((f[0].to_string(), look))
}

fn format_line(key: &str, l: &ClipLook) -> String {
    let (k, t) = l.white_balance.unwrap_or((0.0, 0.0));
    format!(
        "{key}\t{}\t{k}\t{t}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        l.exposure_ev,
        l.highlight_recovery as u8,
        l.apply_to_dng as u8,
        l.contrast,
        l.highlights,
        l.shadows,
        l.saturation,
        l.vibrance,
        l.clarity,
        format_choice(l.playback_fps),
    )
}

/// Sets the file that remembers looks across launches and loads it (call once at startup,
/// before mounting). Without a store path, looks only live while the clip is mounted.
pub fn set_store_path(path: impl Into<PathBuf>) {
    let path = path.into();
    let mut looks = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(&path) {
        for line in text.lines() {
            if let Some((k, l)) = parse_line(line) {
                looks.insert(k, l);
            }
        }
    }
    *STORE.lock().unwrap() = Some(Store { path: Some(path), looks });
}

/// The remembered look for `source` (the clip's first file), if any.
pub fn stored_look(source: &Path) -> Option<ClipLook> {
    let guard = STORE.lock().unwrap();
    guard.as_ref()?.looks.get(&key_for(source)).copied()
}

/// Remembers `look` for `source` (a default look forgets it) and rewrites the store file.
pub fn remember_look(source: &Path, look: ClipLook) {
    let mut guard = STORE.lock().unwrap();
    let store = guard.get_or_insert_with(|| Store { path: None, looks: HashMap::new() });
    let key = key_for(source);
    if look.is_default() {
        if store.looks.remove(&key).is_none() {
            return;
        }
    } else if store.looks.get(&key) == Some(&look) {
        return;
    } else {
        store.looks.insert(key, look);
    }
    let Some(path) = store.path.clone() else { return };
    let mut keys: Vec<&String> = store.looks.keys().collect();
    keys.sort();
    let mut out = String::from(
        "# CineFS per-clip looks: path\texposure_ev\tkelvin(0 = as shot)\ttint\thighlight_recovery\tapply_to_dng\t\
         contrast\thighlights\tshadows\tsaturation\tvibrance\tclarity\tplayback_fps\n",
    );
    for k in keys {
        out.push_str(&format_line(k, &store.looks[k]));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, &path)).is_err() {
        crate::log::write("WARN", &format!("could not save clip looks to {}", path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Canon 5D Mark III ColorMatrix (D65), as used for MLV clips.
    const CM: [f64; 9] = [0.6722, -0.0635, -0.0963, -0.4287, 1.2460, 0.2028, -0.0908, 0.2162, 0.5668];

    #[test]
    fn d65_is_close_to_6500k() {
        let xyz = kelvin_tint_to_xyz(6504.0, 0.0);
        assert!((xyz[0] - 0.9505).abs() < 0.02 && (xyz[2] - 1.089).abs() < 0.05, "{xyz:?}");
    }

    #[test]
    fn warmer_light_needs_more_blue_gain() {
        let tungsten = wb_gains(&CM, 3200.0, 0.0).unwrap();
        let daylight = wb_gains(&CM, 5600.0, 0.0).unwrap();
        assert!(tungsten[2] > daylight[2] && tungsten[0] < daylight[0]);
    }

    #[test]
    fn estimate_round_trips() {
        for (k, t) in [(3200.0, 0.0), (5600.0, 10.0), (7500.0, -20.0)] {
            let g = wb_gains(&CM, k, t).unwrap();
            let (ek, et) = estimate_kelvin_tint(&CM, g).unwrap();
            assert!((ek - k).abs() / k < 0.02 && (et - t).abs() < 3.0, "{k} {t} -> {ek} {et}");
        }
    }

    #[test]
    fn identity_matrix_has_no_kelvin() {
        let id = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        assert!(wb_gains(&id, 5000.0, 0.0).is_none());
    }

    #[test]
    fn dng_part_only_when_applied() {
        let mut l = ClipLook { exposure_ev: -1.0, ..Default::default() };
        assert!(l.dng().is_none());
        l.apply_to_dng = true;
        assert_eq!(l.dng().unwrap().exposure_ev, -1.0);
        l.exposure_ev = 0.0;
        assert!(l.dng().is_none());
    }

    #[test]
    fn preview_adjustments_never_reach_the_dng() {
        let l = ClipLook { contrast: 40.0, clarity: 20.0, apply_to_dng: true, ..Default::default() };
        assert!(l.dng().is_none());
        assert!(!l.is_neutral());
        assert!(l.reset().is_neutral() && l.reset().apply_to_dng);
    }

    #[test]
    fn old_store_lines_still_load() {
        let (_, l) = parse_line("/a.MLV\t-1\t0\t0\t1\t0").unwrap();
        assert_eq!(l, ClipLook { exposure_ev: -1.0, highlight_recovery: true, ..Default::default() });
        assert!(parse_line("# comment\t1\t2\t3\t4\t5").is_none());
    }

    #[test]
    fn store_line_round_trips() {
        let l = ClipLook {
            exposure_ev: -1.5,
            white_balance: Some((4300.0, 7.0)),
            contrast: 25.0,
            highlights: -60.0,
            shadows: 30.0,
            saturation: -10.0,
            vibrance: 15.0,
            clarity: 40.0,
            highlight_recovery: true,
            apply_to_dng: true,
            playback_fps: FpsChoice::Rate(24000, 1001),
        };
        let line = format_line("/a/b.MLV", &l);
        let (k, back) = parse_line(line.trim_end()).unwrap();
        assert_eq!(k, "/a/b.MLV");
        assert_eq!(back, l);
        let as_shot = ClipLook { white_balance: None, playback_fps: FpsChoice::Native, ..l };
        assert_eq!(parse_line(format_line("x", &as_shot).trim_end()).unwrap().1, as_shot);
    }

    #[test]
    fn conform_rule_only_touches_high_frame_rates() {
        let rule = Some((24, 1));
        assert_eq!(effective_fps_with(FpsChoice::Auto, 59.94, rule), Some((24, 1)));
        assert_eq!(effective_fps_with(FpsChoice::Auto, 48.0, rule), Some((24, 1)));
        assert_eq!(effective_fps_with(FpsChoice::Auto, 25.0, rule), None);
        assert_eq!(effective_fps_with(FpsChoice::Auto, 30.0, rule), None);
        assert_eq!(effective_fps_with(FpsChoice::Auto, 59.94, None), None);
        assert_eq!(effective_fps_with(FpsChoice::Native, 59.94, rule), None);
        // A per-clip rate wins over the rule, at any capture rate; its own rate is a no-op.
        assert_eq!(effective_fps_with(FpsChoice::Rate(25, 1), 50.0, rule), Some((25, 1)));
        assert_eq!(effective_fps_with(FpsChoice::Rate(24, 1), 30.0, None), Some((24, 1)));
        assert_eq!(effective_fps_with(FpsChoice::Rate(24, 1), 24.0, rule), None);
        assert_eq!(effective_fps_with(FpsChoice::Rate(0, 1), 60.0, rule), None);
    }

    #[test]
    fn frame_rate_is_not_an_adjustment() {
        let l = ClipLook { playback_fps: FpsChoice::Rate(24, 1), ..Default::default() };
        assert!(l.is_neutral() && !l.is_default() && l.dng().is_none());
        assert_eq!(l.reset().playback_fps, FpsChoice::Rate(24, 1));
    }

    #[test]
    fn fps_labels() {
        assert_eq!(format_fps(24.0), "24");
        assert_eq!(format_fps(24000.0 / 1001.0), "23.976");
        assert_eq!(format_fps(30000.0 / 1001.0), "29.97");
        assert_eq!(format_fps(60000.0 / 1001.0), "59.94");
        assert_eq!(format_fps(30.103), "30.1");
        assert_eq!(format_fps(22.257), "22.26");
        assert_eq!(parse_choice("bogus"), FpsChoice::Auto);
        assert_eq!(parse_choice("0/1"), FpsChoice::Auto);
    }
}
