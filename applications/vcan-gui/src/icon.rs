//! Purpose: Draw the CAN icon of the window and the tray.
//! Rationale: Drawing it at the exact size keeps the letters readable at 16 pixels, and the strip can carry the state of the broker.
//! Reference: plans/20261226_161353_native-tool-access.md

type Point = (f32, f32);

const BLUE: [u8; 3] = [0x0B, 0x4F, 0x9C];
const WHITE: [u8; 3] = [0xFF; 3];

/// The drawing is laid out on a square of this many units.
const GRID: f32 = 16.0;
const CORNER: f32 = 3.0;
/// Where the blue field ends and the strip begins.
const STRIP: f32 = 10.0;
/// Samples per pixel in each direction, for smooth edges.
const SAMPLES: u32 = 4;

/// The letters C, A and N.
const LETTERS: [&[Point]; 4] = [
    &[(4.6, 2.6), (1.9, 2.6), (1.9, 7.6), (4.6, 7.6)],
    &[(6.6, 8.1), (6.6, 2.6), (9.4, 2.6), (9.4, 8.1)],
    &[(6.6, 5.6), (9.4, 5.6)],
    &[(11.5, 8.1), (11.5, 2.6), (14.3, 7.6), (14.3, 2.6)],
];
/// CAN_H and CAN_L: together while recessive, apart while dominant.
const BUS: [&[Point]; 2] = [
    &[
        (1.0, 13.0),
        (4.5, 13.0),
        (5.5, 11.6),
        (10.5, 11.6),
        (11.5, 13.0),
        (15.0, 13.0),
    ],
    &[
        (1.0, 13.0),
        (4.5, 13.0),
        (5.5, 14.4),
        (10.5, 14.4),
        (11.5, 13.0),
        (15.0, 13.0),
    ],
];

/// What the strip of the icon says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// No broker answers.
    Stopped,
    Running,
    /// An interface needs attention.
    Problem,
}

impl Health {
    fn color(self) -> [u8; 3] {
        match self {
            Self::Stopped => [0x6B, 0x72, 0x80],
            Self::Running => [0x1F, 0x8A, 0x43],
            Self::Problem => [0xD0, 0x3B, 0x3B],
        }
    }
}

/// Draws the icon as rows of RGBA pixels, `size` pixels wide and high.
pub fn draw(size: u32, health: Health) -> Vec<u8> {
    let step = GRID / (size * SAMPLES) as f32;
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0; 3];
            let mut covered = 0;
            for sample in 0..SAMPLES * SAMPLES {
                let point = (
                    ((x * SAMPLES + sample % SAMPLES) as f32 + 0.5) * step,
                    ((y * SAMPLES + sample / SAMPLES) as f32 + 0.5) * step,
                );
                if let Some(color) = color_at(point, health) {
                    covered += 1;
                    for (total, part) in sum.iter_mut().zip(color) {
                        *total += u32::from(part);
                    }
                }
            }
            pixels.extend(sum.map(|total| (total / covered.max(1)) as u8));
            pixels.push((covered * 255 / (SAMPLES * SAMPLES)) as u8);
        }
    }
    pixels
}

/// `None` outside the rounded square.
fn color_at(point: Point, health: Health) -> Option<[u8; 3]> {
    let inside = |value: f32| value.clamp(CORNER, GRID - CORNER);
    if distance(point, (inside(point.0), inside(point.1))) > CORNER {
        return None;
    }
    let near = |lines: &[&[Point]], width: f32| {
        lines
            .iter()
            .flat_map(|line| line.windows(2))
            .any(|ends| distance_to_line(point, ends[0], ends[1]) <= width / 2.0)
    };
    Some(if near(&LETTERS, 1.3) || near(&BUS, 0.9) {
        WHITE
    } else if point.1 < STRIP {
        BLUE
    } else {
        health.color()
    })
}

fn distance(a: Point, b: Point) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn distance_to_line(point: Point, start: Point, end: Point) -> f32 {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let along = (point.0 - start.0) * dx + (point.1 - start.1) * dy;
    let part = (along / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    distance(point, (start.0 + part * dx, start.1 + part * dy))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(pixels: &[u8], size: usize, x: usize, y: usize) -> &[u8] {
        &pixels[(y * size + x) * 4..][..4]
    }

    #[test]
    fn draws_every_tray_size() {
        for size in [16, 20, 24, 32, 48, 64] {
            let pixels = draw(size, Health::Running);
            let size = size as usize;
            assert_eq!(pixels.len(), size * size * 4);
            assert_eq!(pixel(&pixels, size, 0, 0)[3], 0, "corners are clear");
            assert_eq!(pixel(&pixels, size, size / 2, 0), [0x0B, 0x4F, 0x9C, 0xFF]);
        }
    }

    #[test]
    fn strip_shows_the_health() {
        let strip = |health| pixel(&draw(64, health), 64, 32, 52).to_vec();
        assert_ne!(strip(Health::Stopped), strip(Health::Running));
        assert_ne!(strip(Health::Running), strip(Health::Problem));
    }
}
