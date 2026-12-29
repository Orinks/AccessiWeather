//! Conservative translation estimates for isolated, compact rain or snow
//! regions. A change in the nearest pixel alone never establishes motion.
use super::{compass, origin, Area, DateTime, Location, Mosaic, Utc, W};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Tracker {
    recent: Option<Frame>,
    previous: Option<Frame>,
}

struct Frame {
    scanned: DateTime<Utc>,
    shapes: Vec<Shape>,
}

struct Shape {
    kind: &'static str,
    cells: HashSet<(i32, i32)>,
    center: (f64, f64),
    peak_mm_hr: Option<f64>,
    // Velocity over the immediately preceding pair, in miles per hour.
    velocity: Option<(f64, f64)>,
}

fn indices(k: u16) -> (i32, i32) {
    (i32::from(k) % W as i32 - 160, 90 - i32::from(k) / W as i32)
}

impl Shape {
    fn new(a: &Area) -> Option<Self> {
        // Ignore speckle, broad fronts, and patches cut off by the search radius.
        if !matches!(a.kind, "Rain" | "Snow")
            || !(12..=2500).contains(&a.footprint.len())
            || a.farthest >= 59.
        {
            return None;
        }
        let cells: HashSet<_> = a.footprint.iter().copied().map(indices).collect();
        let (x, y) = cells
            .iter()
            .fold((0, 0), |(sx, sy), (x, y)| (sx + x, sy + y));
        let n = cells.len() as f64;
        Some(Self {
            kind: a.kind,
            cells,
            center: (x as f64 / n, y as f64 / n),
            peak_mm_hr: a.peak_mm_hr.filter(|_| !a.rate_incomplete),
            velocity: None,
        })
    }

    fn matches(&self, old: &Self, scale: f64, hours: f64) -> bool {
        let dx = self.center.0 - old.center.0;
        let dy = self.center.1 - old.center.1;
        let speed = (dx * scale).hypot(dy * 0.691) / hours;
        if self.kind != old.kind || speed > 75. {
            return false;
        }
        let (dx, dy) = (dx.round() as i32, dy.round() as i32);
        let overlap = old
            .cells
            .iter()
            .filter(|(x, y)| self.cells.contains(&(x + dx, y + dy)))
            .count();
        // At least 75% of BOTH shapes must agree after translation.
        overlap * 4 >= 3 * self.cells.len().max(old.cells.len())
    }

    fn describe(&self, place: &Location, scale: f64, velocity: (f64, f64)) -> String {
        let (east, north) = velocity;
        let speed = east.hypot(north);
        let heading = compass(east.atan2(north).to_degrees());
        let rounded = (speed / 5.).round() * 5.;
        let mut text =
            format!("Three scans suggest movement {heading} at about {rounded:.0} miles per hour.");
        let (cx, cy) = origin(place);
        let ox = (cx as f64 - (place.longitude + 129.995) * 100.) * scale;
        let oy = ((54.995 - place.latitude) * 100. - cy as f64) * 0.691;
        // Project observed grid points rather than extrapolating the center
        // of a potentially hollow region. Only describe a near pass.
        let mut minutes = f64::INFINITY;
        for &(i, j) in &self.cells {
            let x = i as f64 * scale + ox;
            let y = j as f64 * 0.691 + oy;
            if x.hypot(y) < 1. {
                return text;
            }
            let cross = (x * north - y * east).abs() / speed;
            let along = -(x * east + y * north) / speed;
            if cross <= 1. && along > 0. {
                minutes = minutes.min(along / speed * 60.);
            }
        }
        if (3.0..=30.).contains(&minutes) {
            let estimate = (minutes / 5.).round() * 5.;
            text+=&format!(" If the pattern holds, its edge may pass near the location about {estimate:.0} minutes after the scan.");
        } else if (self.center.0 * scale + ox) * east + (self.center.1 * 0.691 + oy) * north > 0. {
            text += " The center appears to be moving away.";
        } else {
            text += " No reliable near-pass time.";
        }
        text
    }
}

impl Tracker {
    pub(super) fn update(&mut self, grid: &mut Mosaic, place: &Location) {
        if grid.partial {
            *self = Self::default();
            return;
        }
        if let Some(old) = &self.recent {
            if old.scanned > grid.scanned {
                return;
            }
            // A refresh can receive the same scan (possibly corrected).
            // Recompute against the preceding distinct observation.
            if old.scanned == grid.scanned {
                self.recent = self.previous.take();
            }
        }
        let mut shapes = Vec::new();
        let mut rows = Vec::new();
        for (row, a) in grid.areas.iter().enumerate() {
            if let Some(shape) = Shape::new(a) {
                shapes.push(shape);
                rows.push(row);
            }
        }
        let scale = 0.691 * place.latitude.to_radians().cos();
        if let Some(old) = &self.recent {
            let seconds = (grid.scanned - old.scanned).num_seconds();
            if (120..=600).contains(&seconds) && shapes.len() <= 100 && old.shapes.len() <= 100 {
                let hours = seconds as f64 / 3600.;
                // Reject splits and mergers. Each candidate must be the only
                // matching shape in both directions.
                let mut matches = vec![Vec::new(); shapes.len()];
                let mut counts = vec![0; old.shapes.len()];
                for (i, new) in shapes.iter().enumerate() {
                    for (j, prior) in old.shapes.iter().enumerate() {
                        if new.matches(prior, scale, hours) {
                            matches[i].push(j);
                            counts[j] += 1;
                        }
                    }
                }
                for (i, new) in shapes.iter_mut().enumerate() {
                    let [j] = matches[i].as_slice() else { continue };
                    if counts[*j] != 1 {
                        continue;
                    }
                    let prior = &old.shapes[*j];
                    let vx = (new.center.0 - prior.center.0) * scale / hours;
                    let vy = (new.center.1 - prior.center.1) * 0.691 / hours;
                    let speed = vx.hypot(vy);
                    if speed < 5. {
                        continue;
                    }
                    new.velocity = Some((vx, vy));
                    let Some((px, py)) = prior.velocity else {
                        continue;
                    };
                    if (vx - px).hypot(vy - py) > speed.min(px.hypot(py)) * 0.35 {
                        continue;
                    }
                    let (ex, ny) = ((vx + px) / 2., (vy + py) / 2.);
                    let mut motion = new.describe(place, scale, (ex, ny));
                    // Compare measured peaks, without inferring a change in
                    // storm severity or the rainfall at the user's location.
                    if let (Some(before), Some(now)) = (prior.peak_mm_hr, new.peak_mm_hr) {
                        if before != now {
                            let change = if now > before { "higher" } else { "lower" };
                            motion += &format!(
                                " Estimated peak rain rate is {change} than on the preceding matched scan, when it was {before:.1} millimeters per hour."
                            );
                        }
                    }
                    let span = self
                        .previous
                        .as_ref()
                        .map_or(0, |p| (grid.scanned - p.scanned).num_minutes());
                    let extra = motion
                        .split_once(". ")
                        .map(|(_, rest)| rest.trim().to_string())
                        .filter(|rest| !rest.is_empty());
                    grid.areas[rows[i]].track = Some(super::Track {
                        toward_deg: ex.atan2(ny).to_degrees().rem_euclid(360.),
                        mph: ex.hypot(ny),
                        scans: 3,
                        span_minutes: span,
                        extra,
                    });
                    grid.areas[rows[i]].motion = Some(motion);
                }
            }
        }
        self.previous = self.recent.take();
        self.recent = Some(Frame {
            scanned: grid.scanned,
            shapes,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::regions;
    use super::*;
    fn grid(minute: i64, center: i32, kind: u8) -> Mosaic {
        let at = "2026-11-28T18:44:00Z".parse::<DateTime<Utc>>().unwrap()
            + chrono::Duration::minutes(minute);
        regions(at, |x, y| {
            let wet = (x - center).abs() <= 3 && y.abs() <= 3;
            (
                if wet { kind } else { 3 },
                (x as f64 * 0.53).hypot(y as f64 * 0.69),
                if x < 0 { 270. } else { 90. },
            )
        })
        .unwrap()
    }
    fn run(grids: Vec<Mosaic>) -> Option<String> {
        let place = Location::new("Home", 40., -90.);
        let mut tracker = Tracker::default();
        let mut motion = None;
        for mut g in grids {
            tracker.update(&mut g, &place);
            motion = g.areas[0].motion.take();
        }
        motion
    }
    #[test]
    fn three_translating_grids_estimate_pass_or_departure() {
        let approaching = run(vec![grid(0, -24, 4), grid(4, -20, 4), grid(8, -16, 4)]).unwrap();
        assert!(
            approaching.contains("east at about 30")
                && approaching.contains("minutes after the scan"),
            "{approaching}"
        );
        let repeated = run(vec![
            grid(0, -24, 4),
            grid(4, -20, 4),
            grid(8, -16, 4),
            grid(8, -16, 4),
        ]);
        assert_eq!(repeated.as_ref(), Some(&approaching));
        let leaving = run(vec![grid(0, -16, 6), grid(4, -20, 6), grid(8, -24, 6)]).unwrap();
        assert!(
            leaving.contains("west")
                && leaving.contains("moving away")
                && !leaving.contains("may pass")
        );
    }
    #[test]
    fn rates_compared_only_on_matched_scans_with_data() {
        for (old, expected) in [(Some(2.), "higher"), (Some(8.), "lower"), (None, "")] {
            let mut prior = grid(4, -20, 4);
            prior.areas[0].peak_mm_hr = old;
            let mut current = grid(8, -16, 4);
            current.areas[0].peak_mm_hr = Some(5.);
            let motion = run(vec![grid(0, -24, 4), prior, current]).unwrap();
            assert_eq!(motion.contains("peak rain rate"), old.is_some());
            assert!(motion.contains(expected));
        }
    }

    #[test]
    fn no_translation_on_duplicates_reversals_partial_or_ambiguous_scans() {
        let mut partial = grid(8, -16, 4);
        partial.partial = true;
        let mut split = grid(8, -16, 4);
        split.areas.push(grid(8, -24, 4).areas.remove(0));
        for last in [
            grid(4, -16, 4),
            grid(8, -24, 4),
            grid(8, -16, 6),
            grid(26, -16, 4),
            partial,
            split,
        ] {
            assert!(run(vec![grid(0, -24, 4), grid(4, -20, 4), last]).is_none());
        }
    }
}
