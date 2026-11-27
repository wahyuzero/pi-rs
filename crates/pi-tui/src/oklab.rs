use crate::terminal_colors::RgbColor;

type Vector = [f64; 3];

fn multiply(m: &[[f64; 3]; 3], v: Vector) -> Vector {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

// ============================================================================
// OKHSL <-> sRGB
// ============================================================================

const LINEAR_SRGB_TO_LMS: [[f64; 3]; 3] = [
    [0.4122214694707629, 0.5363325372617349, 0.0514459932675022],
    [0.2119034958178251, 0.6806995506452344, 0.1073969535369405],
    [0.0883024591900564, 0.2817188391361215, 0.6299787016738222],
];
const LMS_TO_LAB: [[f64; 3]; 3] = [
    [0.210454268309314, 0.793617774702305, -0.0040720430116193],
    [1.9779985324311684, -2.42859224204858, 0.450593709617411],
    [0.0259040424655478, 0.7827717124575296, -0.8086757549230774],
];
const LAB_TO_LMS: [[f64; 3]; 3] = [
    [1.0, 0.3963377773761749, 0.2158037573099136],
    [1.0, -0.1055613458156586, -0.0638541728258133],
    [1.0, -0.0894841775298119, -1.2914855480194092],
];
const LMS_TO_LINEAR_SRGB: [[f64; 3]; 3] = [
    [4.0767416360759583, -3.3077115392580629, 0.2309699031821043],
    [-1.2684379732850315, 2.6097573492876882, -0.341319376002657],
    [-0.0041960761386756, -0.7034186179359362, 1.7076146940746117],
];
const SATURATION_FIT: [([f64; 2], [f64; 5]); 3] = [
    ([-1.8817031, -0.80936501], [1.19086277, 1.76576728, 0.59662641, 0.75515197, 0.56771245]),
    ([1.8144408, -1.19445267], [0.73956515, -0.45954404, 0.08285427, 0.12541073, -0.14503204]),
    ([0.13110758, 1.81333971], [1.35733652, -0.00915799, -1.1513021, -0.50559606, 0.00692167]),
];
const K1: f64 = 0.206;
const K2: f64 = 0.03;
const K3: f64 = (1.0 + K1) / (1.0 + K2);

/// Oklab lightness to OKHSL lightness.
pub fn oklab_to_okhsl_lightness(x: f64) -> f64 {
    0.5 * (K3 * x - K1 + { let k = K3 * x - K1; (k * k + 4.0 * K2 * K3 * x).sqrt() })
}

/// OKHSL lightness to Oklab lightness.
fn okhsl_to_oklab_lightness(x: f64) -> f64 {
    (x * x + K1 * x) / (K3 * (x + K2))
}

/// sRGB transfer function: linear to encoded channel, both 0-1.
fn linear_to_srgb(value: f64) -> f64 {
    if value > 0.0031308 {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    } else {
        12.92 * value
    }
}

/// Inverse sRGB transfer function: encoded to linear channel, both 0-1.
fn srgb_to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Oklab [L, a, b] to linear sRGB [r, g, b] (0-1, may leave the gamut).
pub fn oklab_to_linear_srgb(lab: Vector) -> Vector {
    let lms = multiply(&LAB_TO_LMS, lab);
    multiply(
        &LMS_TO_LINEAR_SRGB,
        [lms[0] * lms[0] * lms[0], lms[1] * lms[1] * lms[1], lms[2] * lms[2] * lms[2]],
    )
}

/// Linear sRGB [r, g, b] (0-1) to Oklab [L, a, b].
fn linear_srgb_to_oklab(rgb: Vector) -> Vector {
    let lms = multiply(&LINEAR_SRGB_TO_LMS, rgb);
    multiply(&LMS_TO_LAB, [lms[0].cbrt(), lms[1].cbrt(), lms[2].cbrt()])
}

/// sRGB channels (0-255) to Oklab [L, a, b].
pub fn rgb_to_oklab(rgb: RgbColor) -> Vector {
    let l = srgb_to_linear(rgb.r as f64 / 255.0);
    let g = srgb_to_linear(rgb.g as f64 / 255.0);
    let b = srgb_to_linear(rgb.b as f64 / 255.0);
    linear_srgb_to_oklab([l, g, b])
}

fn js_max_pos(v: f64) -> f64 {
    if v.is_nan() {
        return v;
    }
    if v < 0.0 {
        0.0
    } else {
        v
    }
}

/// `Math.min(1, v)` — NaN-propagating.
fn js_min_one(v: f64) -> f64 {
    if v.is_nan() {
        return v;
    }
    if v > 1.0 {
        1.0
    } else {
        v
    }
}

pub fn linear_srgb_to_rgb(linear: Vector) -> RgbColor {
    let clip = |v: f64| js_min_one(js_max_pos(linear_to_srgb(v)));
    RgbColor {
        r: crate::terminal_colors::js_round(clip(linear[0]) * 255.0),
        g: crate::terminal_colors::js_round(clip(linear[1]) * 255.0),
        b: crate::terminal_colors::js_round(clip(linear[2]) * 255.0),
    }
}

/// Rate of change of each cube-root LMS component along a chroma direction.
fn lms_slopes(a: f64, b: f64) -> Vector {
    [
        LAB_TO_LMS[0][1] * a + LAB_TO_LMS[0][2] * b,
        LAB_TO_LMS[1][1] * a + LAB_TO_LMS[1][2] * b,
        LAB_TO_LMS[2][1] * a + LAB_TO_LMS[2][2] * b,
    ]
}

fn max_saturation(a: f64, b: f64) -> f64 {
    let mut channel = 2usize;
    for (index, ([x, y], _)) in SATURATION_FIT.iter().enumerate() {
        if index == 2 || x * a + y * b > 1.0 {
            channel = index;
            break;
        }
    }
    let (k0, k1, k2, k3, k4) = (
        SATURATION_FIT[channel].1[0],
        SATURATION_FIT[channel].1[1],
        SATURATION_FIT[channel].1[2],
        SATURATION_FIT[channel].1[3],
        SATURATION_FIT[channel].1[4],
    );
    let weights = LMS_TO_LINEAR_SRGB[channel];
    let saturation = k0 + k1 * a + k2 * b + k3 * a * a + k4 * a * b;

    let slopes = lms_slopes(a, b);
    let base = [
        1.0 + saturation * slopes[0],
        1.0 + saturation * slopes[1],
        1.0 + saturation * slopes[2],
    ];
    let dot = |values: [f64; 3]| {
        weights[0] * values[0] + weights[1] * values[1] + weights[2] * values[2]
    };
    let f = dot([base[0] * base[0] * base[0], base[1] * base[1] * base[1], base[2] * base[2] * base[2]]);
    let f1 = dot([
        3.0 * slopes[0] * (base[0] * base[0]),
        3.0 * slopes[1] * (base[1] * base[1]),
        3.0 * slopes[2] * (base[2] * base[2]),
    ]);
    let f2 = dot([
        6.0 * slopes[0] * slopes[0] * base[0],
        6.0 * slopes[1] * slopes[1] * base[1],
        6.0 * slopes[2] * slopes[2] * base[2],
    ]);
    saturation - (f * f1) / (f1 * f1 - 0.5 * f * f2)
}

fn cusp(a: f64, b: f64) -> (f64, f64) {
    let saturation = max_saturation(a, b);
    let rgb = oklab_to_linear_srgb([1.0, saturation * a, saturation * b]);
    let max_component = rgb[0].max(rgb[1]).max(rgb[2]);
    let lightness = (1.0 / max_component).cbrt();
    (lightness, lightness * saturation)
}

fn max_chroma(a: f64, b: f64, lightness: f64, cusp_l: f64, cusp_c: f64) -> f64 {
    if lightness <= cusp_l {
        return (cusp_c * lightness) / cusp_l;
    }
    // Upper half: triangle edge, then one Halley step per channel → 1.
    let t = (cusp_c * (lightness - 1.0)) / (cusp_l - 1.0);
    let slopes = lms_slopes(a, b);
    let lms = [
        lightness + t * slopes[0],
        lightness + t * slopes[1],
        lightness + t * slopes[2],
    ];
    let cubes = [lms[0] * lms[0] * lms[0], lms[1] * lms[1] * lms[1], lms[2] * lms[2] * lms[2]];
    let first = [
        3.0 * slopes[0] * (lms[0] * lms[0]),
        3.0 * slopes[1] * (lms[1] * lms[1]),
        3.0 * slopes[2] * (lms[2] * lms[2]),
    ];
    let second = [
        6.0 * (slopes[0] * slopes[0]) * lms[0],
        6.0 * (slopes[1] * slopes[1]) * lms[1],
        6.0 * (slopes[2] * slopes[2]) * lms[2],
    ];
    let dot = |row: [f64; 3], v: [f64; 3]| row[0] * v[0] + row[1] * v[1] + row[2] * v[2];
    let mut steps = [f64::MAX; 3];
    for (i, row) in LMS_TO_LINEAR_SRGB.iter().enumerate() {
        let f = dot(*row, cubes) - 1.0;
        let f1 = dot(*row, first);
        let f2 = dot(*row, second);
        let u = f1 / (f1 * f1 - 0.5 * f * f2);
        steps[i] = if u >= 0.0 { -f * u } else { f64::MAX };
    }
    t + steps[0].min(steps[1]).min(steps[2])
}

/// OKHSL's chroma reference points at lightness L and hue (a, b):
/// [c0, cMid, cMax].
fn chroma_stops(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let (peak_l, peak_c) = cusp(a, b);
    let c_max = max_chroma(a, b, l, peak_l, peak_c);
    let k = c_max / (l * (peak_c / peak_l))
        .min((1.0 - l) * (peak_c / (1.0 - peak_l)));
    let mid_s = 0.11516993
        + 1.0
            / (7.4477897
                + 4.1590124 * b
                + a * (-2.19557347
                    + 1.75198401 * b
                    + a * (-2.13704948 - 10.02301043 * b + a * (-4.24894561 + 5.38770819 * b + 4.69891013 * a))));
    let mid_t = 0.11239642
        + 1.0
            / (1.6132032
                - 0.68124379 * b
                + a * (0.40370612
                    + 0.90148123 * b
                    + a * (-0.27087943 + 0.6122399 * b + a * (0.00299215 - 0.45399568 * b - 0.14661872 * a))));
    let c_mid = 0.9
        * k
        * (1.0 / (1.0 / {
                let a = l * mid_s;
                (a * a) * (a * a)
            } + 1.0 / {
                let b = (1.0 - l) * mid_t;
                (b * b) * (b * b)
            }))
            .sqrt()
            .sqrt();
    let c0 = (1.0 / (1.0 / {
        let a = l * 0.4;
        a * a
    } + 1.0 / {
        let b = (1.0 - l) * 0.8;
        b * b
    }))
    .sqrt();
    (c0, c_mid, c_max)
}

pub fn okhsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> RgbColor {
    let l = okhsl_to_oklab_lightness(lightness);
    let mut lab: Vector = [l, 0.0, 0.0];
    if l > 0.0 && l < 1.0 && saturation > 0.0 {
        let normalized_hue = ((hue % 360.0) + 360.0) % 360.0;
        let angle = (2.0 * std::f64::consts::PI * normalized_hue) / 360.0;
        let a = angle.cos();
        let b = angle.sin();
        let (c0, c_mid, c_max) = chroma_stops(l, a, b);
        // Chroma rises from 0 through cMid at s = 0.8 to cMax at s = 1.
        let chroma: f64;
        if saturation < 0.8 {
            let t = 1.25 * saturation;
            let k1 = 0.8 * c0;
            chroma = (t * k1) / (1.0 - (1.0 - k1 / c_mid) * t);
        } else {
            let t = 5.0 * (saturation - 0.8);
            let k1 = (0.2 * (c_mid * c_mid) * (1.25f64 * 1.25f64)) / c0;
            chroma = c_mid + (t * k1) / (1.0 - (1.0 - k1 / (c_max - c_mid)) * t);
        }
        lab = [l, chroma * a, chroma * b];
    }
    linear_srgb_to_rgb(oklab_to_linear_srgb(lab))
}

/// OKHSL channels: hue degrees (0 for grays), saturation & lightness 0-1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OkhslChannels {
    pub h: f64,
    pub s: f64,
    pub l: f64,
}

/// Convert sRGB channels (0-255) to OKHSL.
pub fn rgb_to_okhsl(rgb: RgbColor) -> OkhslChannels {
    let [l, lab_a, lab_b] = rgb_to_oklab(rgb);
    let chroma = lab_a.hypot(lab_b);
    let lightness = oklab_to_okhsl_lightness(l);
    if chroma < 1e-9 || lightness <= 0.0 || lightness >= 1.0 {
        return OkhslChannels { h: 0.0, s: 0.0, l: lightness };
    }

    let hue = (lab_b.atan2(lab_a) * 180.0 / std::f64::consts::PI + 360.0) % 360.0;
    let (c0, c_mid, c_max) = chroma_stops(l, lab_a / chroma, lab_b / chroma);
    let saturation: f64;
    if chroma < c_mid {
        let k1 = 0.8 * c0;
        saturation = 0.8 * (chroma / (k1 + (1.0 - k1 / c_mid) * chroma));
    } else {
        let k1 = (0.2 * (c_mid * c_mid) * (1.25f64 * 1.25f64)) / c0;
        let offset = chroma - c_mid;
        saturation = 0.8 + 0.2 * (offset / (k1 + (1.0 - k1 / (c_max - c_mid)) * offset));
    }
    OkhslChannels { h: hue, s: saturation.clamp(0.0, 1.0), l: lightness }
}
