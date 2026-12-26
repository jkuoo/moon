//! A lit sphere sampled at 2 × 4 subpixels per terminal cell. The surface moves
//! with longitude. A fixed ordered dither keeps the shadow from flickering.
const BITS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
use std::fmt::Write;

// Interpolate a cool shadow, violet midtones and a near-white sunlit rim.
fn rgb(level: u8) -> [u8; 3] {
    const RAMP: [[u8; 3]; 5] = [
        [62, 61, 103],
        [111, 103, 183],
        [161, 134, 244],
        [193, 187, 255],
        [242, 240, 255],
    ];
    let i = (level as usize / 8).min(3);
    let t = level as u16 - i as u16 * 8;
    std::array::from_fn(|k| ((RAMP[i][k] as u16 * (8 - t) + RAMP[i + 1][k] as u16 * t) / 8) as u8)
}
// Longitudes, latitudes and radii of stylized lunar basins.
const BASINS: &[(f32, f32, f32)] = &[
    (-0.48, -0.28, 0.30),
    (-0.65, 0.11, 0.23),
    (-0.24, 0.04, 0.15),
    (0.18, -0.31, 0.2),
    (0.4, -0.09, 0.19),
    (0.59, 0.16, 0.11),
    (0.85, -0.28, 0.14),
    (-0.6, 0.58, 0.095),
    (0.03, 0.55, 0.11),
    (1.48, 0.2, 0.21),
    (1.2, -0.5, 0.14),
    (-1.09, -0.12, 0.13),
    (-1.65, 0.34, 0.24),
    (-1.12, 0.4, 0.12),
    (0.78, 0.42, 0.18),
    (0.26, 0.68, 0.055),
    (-0.2, 0.38, 0.08),
    (-0.73, -0.69, 0.095),
    (0.68, -0.72, 0.13),
    (0.05, -0.76, 0.065),
    (-0.98, 0.72, 0.15),
    (1.27, 0.76, 0.07),
    (1.66, -0.22, 0.11),
    (-1.58, -0.56, 0.17),
];

struct Lighting {
    sun_x: f32,
    sun_z: f32,
    longitude: f32,
}
impl Lighting {
    fn new(t: f32) -> Self {
        let phase = t.rem_euclid(12.) * std::f32::consts::TAU / 12.;
        let (sl, cl) = (phase + 0.5).sin_cos();
        Self {
            sun_x: cl * 0.96,
            sun_z: sl * 0.96,
            longitude: 0.78 * phase.sin(),
        }
    }
    fn shade(&self, s: Sample) -> f32 {
        let Sample {
            x,
            y,
            z,
            lat,
            lon,
            scale,
        } = s;
        if z < 0. {
            return 0.;
        }
        let light = x * self.sun_x - y * 0.28 + z * self.sun_z;
        let lon = lon + self.longitude;
        let rock = (lon * 22.0 + lat * 9.0).sin() * (lat * 28.0 - lon * 3.0).cos();
        let mut surface = 0.87 + 0.08 * rock;

        for &(cx, cy, r) in BASINS {
            let dy = lat - cy;
            if dy.abs() > 1.3 * r {
                continue;
            }
            let dx = (lon - cx) * scale;
            let d = (dx * dx + dy * dy) / (r * r) - 0.1 * rock;
            if d < 1.5 {
                // Smooth the basin edge and light the raised rim from the sunward side.
                let rim = (1. - (d - 1.).abs() * 2.).max(0.);
                surface *= 0.51 + 0.49 * ((d - 0.58) * 2.2).clamp(0., 1.);
                surface += rim * (0.12 + 0.24 * (dx * self.sun_x - dy * 0.28) / r);
            }
        }
        let rim = 0.45 * (1. - 2.9 * z).max(0.);
        let earthshine = 0.13 + 0.085 * z;
        (0.02 + (earthshine + light.max(0.0).sqrt() * 0.83) * surface + rim).min(1.0)
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    x: f32,
    y: f32,
    z: f32,
    lon: f32,
    lat: f32,
    scale: f32,
}
impl Sample {
    fn new(x: f32, y: f32) -> Self {
        let r2 = x * x + y * y;
        if r2 > 1. {
            return Self {
                z: -1.,
                ..Self::default()
            };
        }
        let z = (1. - r2).sqrt();
        let lat = y.asin();
        Self {
            x,
            y,
            z,
            lat,
            lon: x.atan2(z),
            scale: lat.cos(),
        }
    }
}

// Keep only the current terminal size. Drop the cache on exit from the greeting.
thread_local! {
    static SURFACE: std::cell::RefCell<Vec<[Sample;4]>> = const {std::cell::RefCell::new(Vec::new())};
}
pub fn release() {
    SURFACE.with(|s| *s.borrow_mut() = Vec::new());
}
pub fn render(rows: usize, t: f32, colors: bool) -> Vec<String> {
    SURFACE.with(|s| {
        let mut samples = s.borrow_mut();
        let w = (2 * rows + 12) * 2;
        let h = rows * 4;
        if samples.len() != w * h {
            let r = rows as f32 * 2. - 0.35;
            *samples = (0..w * h)
                .map(|i| {
                    let x = ((i % w) as f32 + 0.5 - w as f32 / 2.) / r;
                    let y = ((i / w) as f32 + 0.5 - h as f32 / 2.) / r;
                    let q = 0.25 / r;
                    [
                        Sample::new(x - q, y - q),
                        Sample::new(x + q, y - q),
                        Sample::new(x - q, y + q),
                        Sample::new(x + q, y + q),
                    ]
                })
                .collect();
        }
        draw(rows, t, colors, &samples)
    })
}

fn draw(rows: usize, t: f32, colors: bool, samples: &[[Sample; 4]]) -> Vec<String> {
    let cols = 2 * rows + 12;
    let lighting = Lighting::new(t);
    let mut out = Vec::with_capacity(rows);
    for j in 0..rows {
        let mut line = String::new();
        let mut prev = None;
        for i in 0..cols {
            let (mut dots, mut sum) = (0u8, 0.0f32);
            for (dy, bits) in BITS.iter().enumerate() {
                for (dx, bit) in bits.iter().enumerate() {
                    let px = i * 2 + dx;
                    let py = j * 4 + dy;
                    let value = samples[py * cols * 2 + px]
                        .iter()
                        .map(|s| lighting.shade(*s))
                        .sum::<f32>()
                        * 0.25;
                    sum += value;
                    let density = if colors { value.sqrt() * 1.09 } else { value };
                    if density * 16.0 > BAYER[py % 4][px % 4] as f32 + 0.5 {
                        dots |= *bit
                    }
                }
            }
            let mut index = (sum * 4.).round() as u8;
            // Sparse stars on the two sides, gently out of phase.
            if rows >= 7
                && ((i == 2 && j == rows / 3)
                    || (i == cols - 4 && j == rows / 5)
                    || (i == cols - 2 && j == rows * 3 / 4)
                    || (i == 4 && j == rows * 4 / 5))
            {
                let pulse = (t * std::f32::consts::PI * 0.5 + (i + j) as f32).sin();
                index = ((pulse + 1.0) * 14.) as u8;
                dots = if pulse > 0.8 { 0x3a } else { 0x10 };
            }
            if dots == 0 {
                line.push(' ');
                continue;
            }
            if colors && prev != Some(index) {
                let [r, g, b] = rgb(index);
                write!(line, "\x1b[38;2;{r};{g};{b}m").unwrap();
                prev = Some(index);
            }
            line.push(char::from_u32(0x2800 + dots as u32).unwrap());
        }
        if colors {
            line.push_str("\x1b[0m")
        }
        out.push(line)
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn frames_change_without_moving_the_layout() {
        for h in [5, 9, 14] {
            let f = super::render(h, 0.0, false);
            assert_ne!(f, super::render(h, 1.8, false));
            assert_eq!(f.len(), h);
            assert!(f.iter().all(|l| l.chars().count() == 2 * h + 12));
        }
    }

    #[test]
    fn colors_include_smooth_intermediate_shades_and_loop() {
        let frame = super::render(22, 0.0, true);
        assert_eq!(frame, super::render(22, 12.0, true));
        let colors: std::collections::HashSet<_> = frame
            .iter()
            .flat_map(|s| s.split("\x1b[38;2;").skip(1))
            .filter_map(|s| s.split_once('m').map(|p| p.0))
            .collect();
        assert!(colors.len() >= 24);
    }
}
