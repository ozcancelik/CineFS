//! Preview output transforms: which transfer curve (and, for the log curves, which camera gamut)
//! the player encodes the picture with. Preview only; stills and DNGs are not affected.
//!
//! The picture reaches the display pass as scene-linear Rec.709 / D65 (middle grey = 0.18). A log
//! output converts it to the curve's own gamut with a 3x3 matrix, then applies the curve.
//!
//! Sources (all public): Sony "Technical Summary for S-Gamut3.Cine/S-Log3 and S-Gamut3/S-Log3",
//! ARRI "LogC Curve - Usage in VFX" (LogC3, EI 800), Canon "Canon Log 3 / Cinema Gamut" white
//! paper, Blackmagic "DaVinci Resolve Wide Gamut Intermediate" white paper, and the primaries
//! published with each gamut. The tests below pin every curve and matrix to values produced by
//! the Colour Science reference implementation. The GPU shader (`display.wgsl`) is checked against
//! [`OutputTransform::encode`].

/// CIE xy chromaticities of a gamut: red, green, blue primaries and the white point.
type Primaries = ([f64; 2], [f64; 2], [f64; 2], [f64; 2]);

const D65: [f64; 2] = [0.3127, 0.3290];
const REC709: Primaries = ([0.640, 0.330], [0.300, 0.600], [0.150, 0.060], D65);
const DAVINCI_WIDE_GAMUT: Primaries = ([0.8000, 0.3130], [0.1682, 0.9877], [0.0790, -0.1155], D65);
const CANON_CINEMA_GAMUT: Primaries = ([0.7400, 0.2700], [0.1700, 1.1400], [0.0800, -0.1000], D65);
const SONY_SGAMUT3_CINE: Primaries = ([0.7660, 0.2750], [0.2250, 0.8000], [0.0890, -0.0870], D65);
const ARRI_WIDE_GAMUT_3: Primaries = ([0.6840, 0.3130], [0.2210, 0.8480], [0.0861, -0.1020], D65);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputTransform {
    /// Rec.709 OETF on Rec.709 primaries: the normal viewing picture.
    #[default]
    Rec709,
    DaVinciIntermediate,
    CanonLog3,
    SLog3,
    LogC3,
}

impl OutputTransform {
    pub const ALL: [OutputTransform; 5] = [
        OutputTransform::Rec709,
        OutputTransform::DaVinciIntermediate,
        OutputTransform::CanonLog3,
        OutputTransform::SLog3,
        OutputTransform::LogC3,
    ];

    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|&t| t == self).unwrap_or(0) as u32
    }

    /// Unknown indices fall back to Rec.709 (a stale preference must never break playback).
    pub fn from_index(i: u32) -> Self {
        Self::ALL.get(i as usize).copied().unwrap_or_default()
    }

    /// Menu title: curve and gamut.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rec709 => "Rec.709",
            Self::DaVinciIntermediate => "DaVinci Intermediate / Wide Gamut",
            Self::CanonLog3 => "Canon Log 3 / Cinema Gamut",
            Self::SLog3 => "S-Log3 / S-Gamut3.Cine",
            Self::LogC3 => "ARRI LogC3 / Wide Gamut 3",
        }
    }

    pub fn is_log(self) -> bool {
        self != Self::Rec709
    }

    fn gamut(self) -> Primaries {
        match self {
            Self::Rec709 => REC709,
            Self::DaVinciIntermediate => DAVINCI_WIDE_GAMUT,
            Self::CanonLog3 => CANON_CINEMA_GAMUT,
            Self::SLog3 => SONY_SGAMUT3_CINE,
            Self::LogC3 => ARRI_WIDE_GAMUT_3,
        }
    }

    /// Row-major 3x3 matrix taking linear Rec.709 / D65 to this output's linear gamut.
    /// All gamuts here use the D65 white point, so no chromatic adaptation is involved.
    pub fn gamut_matrix_f64(self) -> [f64; 9] {
        if self == Self::Rec709 {
            return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        }
        mul3(&inv3(&rgb_to_xyz(&self.gamut())), &rgb_to_xyz(&REC709))
    }

    pub fn gamut_matrix(self) -> [f32; 9] {
        self.gamut_matrix_f64().map(|v| v as f32)
    }

    /// Reference encoder (scene-linear in the output gamut -> code value). The GPU shader
    /// implements the same formulas in f32. Log curves keep negative input (their linear
    /// segments handle it) and are not clamped; Rec.709 clamps like the display always did.
    pub fn encode(self, x: f64) -> f64 {
        match self {
            Self::Rec709 => {
                let c = x.clamp(0.0, 1.0);
                if c < 0.018 {
                    4.5 * c
                } else {
                    1.099 * c.powf(0.45) - 0.099
                }
            }
            // Blackmagic, DaVinci Resolve Wide Gamut Intermediate.
            Self::DaVinciIntermediate => {
                const A: f64 = 0.0075;
                const B: f64 = 7.0;
                const C: f64 = 0.07329248;
                const M: f64 = 10.44426855;
                const LIN_CUT: f64 = 0.00262409;
                if x > LIN_CUT {
                    ((x + A).log2() + B) * C
                } else {
                    x * M
                }
            }
            // Canon Log 3 v1.2 (Canon, 2020). The input is scene reflection with 90 % white = 1.0,
            // hence the division by 0.9 (18 % grey -> 34.3 %). Output is the normalised code value
            // exactly as Canon publishes it.
            Self::CanonLog3 => {
                let x = x / 0.9;
                if x < -0.014 {
                    -0.36726845 * (1.0 - 14.98325 * x).log10() + 0.12783901
                } else if x <= 0.014 {
                    1.9754798 * x + 0.12512219
                } else {
                    0.36726845 * (14.98325 * x + 1.0).log10() + 0.12240537
                }
            }
            // Sony S-Log3 (reflection input, normalised code value 0..1 = 0..1023).
            Self::SLog3 => {
                if x >= 0.01125 {
                    (420.0 + ((x + 0.01) / (0.18 + 0.01)).log10() * 261.5) / 1023.0
                } else {
                    (x * (171.2102946929 - 95.0) / 0.01125 + 95.0) / 1023.0
                }
            }
            // ARRI LogC3, EI 800.
            Self::LogC3 => {
                const CUT: f64 = 0.010591;
                const A: f64 = 5.555556;
                const B: f64 = 0.052272;
                const C: f64 = 0.247190;
                const D: f64 = 0.385537;
                const E: f64 = 5.367655;
                const F: f64 = 0.092809;
                if x > CUT {
                    C * (A * x + B).log10() + D
                } else {
                    E * x + F
                }
            }
        }
    }
}

type M3 = [f64; 9];

fn mul3(a: &M3, b: &M3) -> M3 {
    let mut o = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            o[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum();
        }
    }
    o
}

fn inv3(m: &M3) -> M3 {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let s = 1.0 / det;
    [
        (e * i - f * h) * s,
        (c * h - b * i) * s,
        (b * f - c * e) * s,
        (f * g - d * i) * s,
        (a * i - c * g) * s,
        (c * d - a * f) * s,
        (d * h - e * g) * s,
        (b * g - a * h) * s,
        (a * e - b * d) * s,
    ]
}

/// RGB -> XYZ matrix of a gamut (columns are the primaries scaled so that RGB (1,1,1) is white).
fn rgb_to_xyz(p: &Primaries) -> M3 {
    let xyz = |xy: [f64; 2]| [xy[0] / xy[1], 1.0, (1.0 - xy[0] - xy[1]) / xy[1]];
    let (r, g, b, w) = (xyz(p.0), xyz(p.1), xyz(p.2), xyz(p.3));
    let prim = [r[0], g[0], b[0], r[1], g[1], b[1], r[2], g[2], b[2]];
    let s = {
        let i = inv3(&prim);
        [
            i[0] * w[0] + i[1] * w[1] + i[2] * w[2],
            i[3] * w[0] + i[4] * w[1] + i[5] * w[2],
            i[6] * w[0] + i[7] * w[1] + i[8] * w[2],
        ]
    };
    [
        r[0] * s[0], g[0] * s[1], b[0] * s[2],
        r[1] * s[0], g[1] * s[1], b[1] * s[2],
        r[2] * s[0], g[2] * s[1], b[2] * s[2],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    // (input, code value) produced by Colour Science 0.3.16 (colour.models.LOG_ENCODINGS /
    // oetf_DaVinciIntermediate). The inputs cover each curve's negative side, its linear
    // segment, both sides of every cut, middle grey and several stops of highlight.
    const XS: [f64; 14] = [-0.05, -0.02, -0.005, 0.0, 0.002, 0.005, 0.01, 0.012, 0.0126, 0.18, 0.5, 1.0, 4.0, 16.0];
    const DI: [f64; 14] = [
        -0.5222134275, -0.208885371, -0.05222134275, 0.0, 0.0208885371, 0.049697571544029866,
        0.08527570756586829, 0.09671807105000665, 0.09992251923081738, 0.33604327238485526,
        0.4413291824916359, 0.5138374411162252, 0.6598303944208878, 0.8062668334012492,
    ];
    const CLOG3: [f64; 14] = [
        0.031239716512205265, 0.0819974879036659, 0.11414730222222222, 0.12512219,
        0.12951214511111112, 0.13609707777777777, 0.14707196555555554, 0.15146192066666667,
        0.15277890719999998, 0.3433893703739355, 0.4785101661121913, 0.5802777942163708,
        0.7944687038255565, 1.013806617662423,
    ];
    const SLOG3: [f64; 14] = [
        -0.23823306046660148, -0.0395747491133268, 0.059754406563310526, 0.09286412512218964,
        0.10610801254574129, 0.12597384368106876, 0.15908356223994785, 0.1712115976401194,
        0.17419871963624692, 0.41055718475073316, 0.5201715878792235, 0.5960273436901234,
        0.749098911819172, 0.9027900944748114,
    ];
    const LOGC3: [f64; 14] = [
        -0.17557375, -0.014544100000000004, 0.06597072500000001, 0.092809, 0.10354431,
        0.119647275, 0.14648555000000002, 0.15696611340855465, 0.15993337000382365,
        0.39100683203408376, 0.49721598568107694, 0.5706315581204173, 0.7187016313741403,
        0.8673357281585075,
    ];

    #[test]
    fn curves_match_colour_science() {
        for (t, want) in [
            (OutputTransform::DaVinciIntermediate, DI),
            (OutputTransform::CanonLog3, CLOG3),
            (OutputTransform::SLog3, SLOG3),
            (OutputTransform::LogC3, LOGC3),
        ] {
            for (x, w) in XS.iter().zip(want) {
                let got = t.encode(*x);
                assert!((got - w).abs() < 1e-9, "{t:?} at {x}: got {got}, want {w}");
            }
        }
    }

    /// Published anchor values: 18% grey and black for each curve.
    #[test]
    fn published_anchor_points() {
        let near = |a: f64, b: f64| (a - b).abs() < 5e-4;
        assert!(near(OutputTransform::SLog3.encode(0.18), 420.0 / 1023.0)); // Sony: 18% grey = CV 420
        assert!(near(OutputTransform::SLog3.encode(0.0), 95.0 / 1023.0)); // Sony: black = CV 95
        assert!(near(OutputTransform::SLog3.encode(0.9), 598.0 / 1023.0)); // Sony: 90% white = CV 598
        assert!(near(OutputTransform::LogC3.encode(0.18), 0.391)); // ARRI: 18% grey = 0.391
        assert!(near(OutputTransform::CanonLog3.encode(0.18), 0.343)); // Canon: 18% grey = 34.3 %
        assert!(near(OutputTransform::DaVinciIntermediate.encode(0.18), 0.336)); // Blackmagic: 0.336
    }

    #[test]
    fn curves_are_continuous_at_their_cuts() {
        for (t, cut) in [
            (OutputTransform::DaVinciIntermediate, 0.00262409),
            (OutputTransform::CanonLog3, 0.014),
            (OutputTransform::CanonLog3, -0.014),
            (OutputTransform::SLog3, 0.01125),
            (OutputTransform::LogC3, 0.010591),
        ] {
            let (lo, hi) = (t.encode(cut - 1e-9), t.encode(cut + 1e-9));
            assert!((lo - hi).abs() < 1e-5, "{t:?} jumps at {cut}: {lo} vs {hi}");
        }
    }

    #[test]
    fn gamut_matrices_match_colour_science() {
        for (t, want) in [
            (OutputTransform::DaVinciIntermediate, [0.56276746, 0.32351659, 0.11371596, 0.07775464, 0.74957735, 0.17266802, 0.0646692, 0.19199869, 0.74333211]),
            (OutputTransform::CanonLog3, [0.55615748, 0.32917461, 0.11466791, 0.08241325, 0.75746979, 0.16011696, 0.03310447, 0.22581196, 0.74108357]),
            (OutputTransform::SLog3, [0.64567948, 0.25911455, 0.09520598, 0.08752999, 0.75969956, 0.15277045, 0.03695742, 0.1292809, 0.83376168]),
            (OutputTransform::LogC3, [0.63132117, 0.27080077, 0.09787812, 0.0368198, 0.79303684, 0.17014276, 0.01736946, 0.1487887, 0.83384052]),
        ] {
            for (g, w) in t.gamut_matrix_f64().iter().zip(want) {
                assert!((g - w).abs() < 1e-6, "{t:?}: {g} vs {w}");
            }
        }
    }

    /// Rows sum to 1: white (and every neutral) stays neutral, no tint from the gamut change.
    #[test]
    fn gamut_matrices_keep_neutrals_neutral() {
        for t in OutputTransform::ALL {
            let m = t.gamut_matrix_f64();
            for r in 0..3 {
                let s: f64 = m[r * 3..r * 3 + 3].iter().sum();
                assert!((s - 1.0).abs() < 1e-9, "{t:?} row {r} sums to {s}");
            }
        }
    }

    /// The C names (ffi.rs) must be the Rust names, or the Mac menu and the Windows menu diverge.
    #[test]
    fn ffi_names_match() {
        for t in OutputTransform::ALL {
            let p = crate::ffi::cinefs_output_transform_name(t.index());
            let s = unsafe { std::ffi::CStr::from_ptr(p) }.to_str().unwrap();
            assert_eq!(s, t.name());
        }
        assert!(crate::ffi::cinefs_output_transform_name(99).is_null());
    }

    #[test]
    fn index_round_trips_and_bad_index_is_rec709() {
        for t in OutputTransform::ALL {
            assert_eq!(OutputTransform::from_index(t.index()), t);
        }
        assert_eq!(OutputTransform::from_index(99), OutputTransform::Rec709);
    }
}
