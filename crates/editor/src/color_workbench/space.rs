//! Цветовые пространства D65 и короткая дуга для циклических оттенков.

use super::{ColorSpace, Rgb};

type Components = [f64; 3];

pub(super) fn mix(a: Rgb, b: Rgb, t: f64, space: ColorSpace) -> Rgb {
    if t <= 0. {
        return a;
    }
    if t >= 1. {
        return b;
    }
    let a = normalize(a);
    let b = normalize(b);
    let rgb = match space {
        ColorSpace::Rgb => lerp(a, b, t),
        ColorSpace::Hsl => from_hsl(lerp_hue(hsl(a), hsl(b), t, 0, 1)),
        ColorSpace::Oklab => from_oklab(lerp(oklab(a), oklab(b), t)),
        ColorSpace::Oklch => from_oklab(from_lch(lerp_hue(lch(oklab(a)), lch(oklab(b)), t, 2, 1))),
        ColorSpace::Cielab => from_xyz(from_lab(lerp(lab(xyz(a)), lab(xyz(b)), t))),
        ColorSpace::LuvLch => from_xyz(from_luv(from_lch(lerp_hue(
            lch(luv(xyz(a))),
            lch(luv(xyz(b))),
            t,
            2,
            1,
        )))),
    };
    rgb.map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8)
}

fn normalize(rgb: Rgb) -> Components {
    rgb.map(|channel| f64::from(channel) / 255.)
}

fn lerp(a: Components, b: Components, t: f64) -> Components {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

fn lerp_hue(mut a: Components, mut b: Components, t: f64, hue: usize, chroma: usize) -> Components {
    // Насыщенность нуля не скорее означает красный, чем любой другой цвет.
    if a[chroma] < 1e-6 {
        a[hue] = b[hue];
    }
    if b[chroma] < 1e-6 {
        b[hue] = a[hue];
    }
    let mut result = lerp(a, b, t);
    let delta = (b[hue] - a[hue] + 0.5).rem_euclid(1.) - 0.5;
    result[hue] = (a[hue] + delta * t).rem_euclid(1.);
    result
}

fn hsl([r, g, b]: Components) -> Components {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let light = (max + min) * 0.5;
    if d == 0. {
        return [0., 0., light];
    }
    let hue = if max == r {
        (g - b) / d
    } else if max == g {
        (b - r) / d + 2.
    } else {
        (r - g) / d + 4.
    };
    [
        (hue / 6.).rem_euclid(1.),
        d / (1. - (2. * light - 1.).abs()),
        light,
    ]
}

fn from_hsl([h, s, l]: Components) -> Components {
    let chroma = (1. - (2. * l - 1.).abs()) * s;
    let phase = h * 6.;
    let secondary = chroma * (1. - (phase.rem_euclid(2.) - 1.).abs());
    let rgb = match phase as usize {
        0 => [chroma, secondary, 0.],
        1 => [secondary, chroma, 0.],
        2 => [0., chroma, secondary],
        3 => [0., secondary, chroma],
        4 => [secondary, 0., chroma],
        _ => [chroma, 0., secondary],
    };
    let floor = l - chroma * 0.5;
    rgb.map(|v| v + floor)
}

fn linear(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn gamma(v: f64) -> f64 {
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1. / 2.4) - 0.055
    }
}

fn xyz(rgb: Components) -> Components {
    let [r, g, b] = rgb.map(linear);
    [
        0.4124564 * r + 0.3575761 * g + 0.1804375 * b,
        0.2126729 * r + 0.7151522 * g + 0.0721750 * b,
        0.0193339 * r + 0.1191920 * g + 0.9503041 * b,
    ]
}

fn from_xyz([x, y, z]: Components) -> Components {
    [
        3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 * y + 0.0415560 * z,
        0.0556434 * x - 0.2040259 * y + 1.0572252 * z,
    ]
    .map(gamma)
}

fn oklab(rgb: Components) -> Components {
    let [r, g, b] = rgb.map(linear);
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

fn from_oklab([l, a, b]: Components) -> Components {
    let t = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    [
        4.0767416621 * t - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * t + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * t - 0.7034186147 * m + 1.7076147010 * s,
    ]
    .map(gamma)
}

fn lch([l, a, b]: Components) -> Components {
    [
        l,
        a.hypot(b),
        (b.atan2(a) / std::f64::consts::TAU).rem_euclid(1.),
    ]
}

fn from_lch([l, c, h]: Components) -> Components {
    let (sin, cos) = (h * std::f64::consts::TAU).sin_cos();
    [l, c * cos, c * sin]
}

const WHITE: Components = [0.95047, 1., 1.08883];
const DELTA: f64 = 6. / 29.;

fn lab_transform(v: f64) -> f64 {
    if v > DELTA.powi(3) {
        v.cbrt()
    } else {
        v / (3. * DELTA * DELTA) + 4. / 29.
    }
}

fn lab_inverse(v: f64) -> f64 {
    if v > DELTA {
        v.powi(3)
    } else {
        3. * DELTA * DELTA * (v - 4. / 29.)
    }
}

fn lab([x, y, z]: Components) -> Components {
    let x = lab_transform(x / WHITE[0]);
    let y = lab_transform(y);
    let z = lab_transform(z / WHITE[2]);
    [116. * y - 16., 500. * (x - y), 200. * (y - z)]
}

fn from_lab([l, a, b]: Components) -> Components {
    let ly = (l + 16.) / 116.;
    [
        WHITE[0] * lab_inverse(ly + a / 500.),
        lab_inverse(ly),
        WHITE[2] * lab_inverse(ly - b / 200.),
    ]
}

fn uv([x, y, z]: Components) -> [f64; 2] {
    let d = x + 15. * y + 3. * z;
    if d <= f64::EPSILON {
        [0., 0.]
    } else {
        [4. * x / d, 9. * y / d]
    }
}

fn luv(xyz: Components) -> Components {
    let l = 116. * lab_transform(xyz[1]) - 16.;
    let [u, v] = uv(xyz);
    let [un, vn] = uv(WHITE);
    [l, 13. * l * (u - un), 13. * l * (v - vn)]
}

fn from_luv([l, u, v]: Components) -> Components {
    if l <= f64::EPSILON {
        return [0.; 3];
    }
    let [un, vn] = uv(WHITE);
    let up = u / (13. * l) + un;
    let vp = v / (13. * l) + vn;
    if vp <= f64::EPSILON {
        return [0.; 3];
    }
    let y = lab_inverse((l + 16.) / 116.);
    [
        9. * y * up / (4. * vp),
        y,
        y * (12. - 3. * up - 20. * vp) / (4. * vp),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_spaces_preserve_equal_colors_and_choose_shortest_hue_arc() {
        for space in ColorSpace::ALL {
            assert_eq!(mix([120, 10, 35], [120, 10, 35], 0.5, space), [120, 10, 35]);
            assert_eq!(mix([0; 3], [0; 3], 0.5, space), [0; 3]);
        }
        assert_eq!(
            mix([255, 0, 43], [255, 43, 0], 0.5, ColorSpace::Hsl),
            [255, 0, 0]
        );
        assert_eq!(
            mix([255, 0, 0], [0, 0, 255], 0.5, ColorSpace::Oklab),
            [140, 83, 162]
        );
    }
}
