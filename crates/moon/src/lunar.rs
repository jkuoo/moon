//! A lit sphere sampled at 2 × 4 subpixels per terminal cell. The surface moves
//! with longitude. A fixed ordered dither keeps the shadow from flickering.
const BITS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
const PALETTE: [&str; 7] = [
    "38;5;60", "38;5;97", "38;5;104", "38;5;141", "38;5;147", "38;5;183", "38;5;189",
];
// Longitudes, latitudes and radii of stylized lunar basins.
const BASINS: [(f32, f32, f32); 14] = [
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
];

fn shade(x: f32, y: f32, t: f32) -> f32 {
    let r2 = x * x + y * y;
    if r2 > 1.0 {
        return 0.0;
    }
    let z = (1.0 - r2).sqrt();
    let (sl, cl) = (t * std::f32::consts::TAU / 12.0 + 0.5).sin_cos();
    let light = x * cl * 0.96 - y * 0.28 + z * sl * 0.96;
    let lon = x.atan2(z) + 0.78 * (t * std::f32::consts::TAU / 12.0).sin();
    let lat = y.asin();
    let rock = (lon * 22.0 + lat * 9.0).sin() * (lat * 28.0 - lon * 3.0).cos();
    let mut surface = 0.9 + 0.09 * rock;
    for &(cx, cy, r) in &BASINS {
        let d = ((lon - cx) * lat.cos()).powi(2) + (lat - cy).powi(2);
        if d < r * r * (1.0 + 0.14 * rock) {
            surface *= 0.58
        } else if d < r * r * 1.4 {
            surface += 0.12
        }
    }
    let rim = if r2 > 0.935 { 0.23 } else { 0.0 };
    (0.07 + light.max(0.0).powf(0.42) * surface + rim).min(1.0)
}

pub fn render(rows: usize, t: f32, colors: bool) -> Vec<String> {
    let cols = 2 * rows + 12;
    let radius = rows as f32 * 2.0 - 0.35;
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
                    let x = (px as f32 + 0.5 - cols as f32) / radius;
                    let y = (py as f32 + 0.5 - 2.0 * rows as f32) / radius;
                    let value = shade(x, y, t);
                    sum += value;
                    if value * 16.0 > BAYER[py % 4][px % 4] as f32 + 0.5 {
                        dots |= *bit
                    }
                }
            }
            let mut index = ((sum / 8.0 * 7.0) as usize).min(6);
            // Sparse stars on the two sides, gently out of phase.
            if rows >= 7
                && ((i == 2 && j == rows / 3)
                    || (i == cols - 4 && j == rows / 5)
                    || (i == cols - 2 && j == rows * 3 / 4)
                    || (i == 4 && j == rows * 4 / 5))
            {
                let pulse = (t * std::f32::consts::PI * 0.5 + (i + j) as f32).sin();
                index = ((pulse + 1.0) * 2.5) as usize;
                dots = if pulse > 0.8 { 0x3a } else { 0x10 };
            }
            if dots == 0 {
                line.push(' ');
                continue;
            }
            if colors && prev != Some(index) {
                line.push_str(&format!("\x1b[{}m", PALETTE[index]));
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
}
