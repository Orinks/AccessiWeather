//! Radial velocity near a place, read from the lowest Doppler sweep.
//!
//! A WSR-88D measures only the part of a target's motion along its beam:
//! toward the radar or away from it. That is what is reported here. It is
//! not the full wind, not a surface wind, and never a warning: rotation and
//! tornado detection need the forecaster's whole picture.

use chrono::{DateTime, Duration, Utc};

use super::decode::{Gate, MomentName, Radial, SiteLocation, Sweep, Volume};

const EARTH_RADIUS_KM: f64 = 6371.0;
/// Standard-refraction beam path, the 4/3 effective earth radius.
const EFFECTIVE_EARTH: f64 = 4.0 / 3.0;
const MS_TO_MPH: f64 = 2.236_936;
const KM_TO_MILES: f64 = 0.621_371;
const M_TO_FEET: f64 = 3.280_84;

/// Velocity sweeps older than this are told as stale.
pub const STALE_MINUTES: i64 = 15;
/// Past this range the lowest beam is far above the ground and gates are
/// a kilometre or more wide, so nothing is reported.
pub const MAX_RANGE_KM: f64 = 230.0;
/// Half-width of the square of gates sampled around the place.
pub const WINDOW_KM: f64 = 5.0;
/// Echoes weaker than this may not be precipitation.
pub const PRECIP_DBZ: f32 = 10.0;
/// Correlation coefficient at or above this marks a weather echo; ground
/// clutter, birds and insects sit lower.
pub const WEATHER_CC: f32 = 0.85;
const MIN_VALID_GATES: usize = 12;
const MIN_VALID_FRACTION: f64 = 0.1;
/// Below this the motion along the beam is told as little or none.
const SLOW_MS: f64 = 2.0;
/// A gate this fast toward or away counts toward a "mixed" verdict.
const MIXED_MS: f64 = 5.0;
const MIXED_FRACTION: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    TowardRadar,
    AwayFromRadar,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// Most gates agree on one direction along the beam.
    Consistent {
        /// Median radial velocity, m/s; negative is toward the radar.
        median_ms: f64,
        /// Interquartile spread of the gates, m/s.
        spread_ms: f64,
        /// Gates at or near the unambiguous velocity may be folded
        /// (aliased), so their sign can be wrong.
        possibly_aliased: bool,
    },
    /// Strong motion toward and away from the radar sit side by side.
    /// Not interpreted: it may be rotation, convergence, shear or noise.
    Mixed {
        toward_fraction: f64,
        away_fraction: f64,
        possibly_aliased: bool,
    },
    /// Too few gates had a return above the noise threshold.
    NoEchoes,
    /// Most gates were range folded, so velocity there is unknown.
    RangeFolded,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GateCounts {
    pub sampled: usize,
    pub valid: usize,
    pub below_threshold: usize,
    pub range_folded: usize,
    /// Valid gates whose reflectivity was at least [`PRECIP_DBZ`].
    pub precipitation: usize,
    /// Valid gates with no co-located reflectivity to check.
    pub reflectivity_unknown: usize,
    /// Valid gates with reflectivity but a correlation coefficient below
    /// [`WEATHER_CC`]: clutter, birds, insects or other non-weather targets.
    pub non_weather: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VelocityReport {
    pub radar: String,
    pub site: SiteLocation,
    pub elevation_number: u8,
    pub elevation_deg: f64,
    /// Time of the last radial in the sweep.
    pub scanned: DateTime<Utc>,
    /// False when the sweep was still arriving or cut short.
    pub sweep_complete: bool,
    /// From the radar to the place.
    pub range_km: f64,
    pub azimuth_from_radar: f64,
    /// Beam centre above the antenna at the place's range.
    pub beam_height_m: f64,
    /// Width of the beam (0.95 degree) at that range.
    pub beam_width_m: f64,
    pub nyquist_ms: Option<f64>,
    pub gates: GateCounts,
    pub reading: Reading,
    /// 90th percentile inbound speed, m/s, when at least a tenth of the
    /// gates move toward the radar faster than the slow limit.
    pub toward_p90_ms: Option<f64>,
    /// The same for outbound gates.
    pub away_p90_ms: Option<f64>,
    /// A dual-polarization sweep at the same angle was there to tell weather
    /// echoes from clutter and birds.
    pub dual_pol_checked: bool,
}

/// Correlation coefficient from the surveillance cut at the same angle as a
/// Doppler cut. Split-cut VCPs carry dual-polarization moments only there.
pub struct DualPol<'a> {
    source: &'a Sweep,
    slots: Vec<Option<&'a Radial>>,
}

impl<'a> DualPol<'a> {
    pub fn for_sweep(volume: &'a Volume, doppler: &'a Sweep) -> Option<Self> {
        let angle = doppler.elevation_deg();
        let source = volume
            .sweeps
            .iter()
            .filter(|s| {
                (s.elevation_deg() - angle).abs() < 0.2 && s.has(MomentName::CorrelationCoefficient)
            })
            .min_by_key(|s| {
                (i32::from(s.elevation_number) - i32::from(doppler.elevation_number)).abs()
            })
            .or_else(|| {
                doppler
                    .has(MomentName::CorrelationCoefficient)
                    .then_some(doppler)
            })?;
        let mut slots = vec![None; 720];
        for r in &source.radials {
            let i = ((r.azimuth_deg.rem_euclid(360.0)) * 2.0) as usize % 720;
            slots[i] = Some(r);
            if r.azimuth_spacing_deg >= 1.0 {
                slots[(i + 1) % 720] = Some(r);
            }
        }
        Some(Self { source, slots })
    }

    /// The sweep the dual-polarization moments come from.
    pub fn sweep(&self) -> &'a Sweep {
        self.source
    }

    pub fn cc(&self, azimuth_deg: f32, range_m: f32) -> Option<f32> {
        let i = (azimuth_deg.rem_euclid(360.0) * 2.0) as usize % 720;
        match self.slots[i]?
            .moment(MomentName::CorrelationCoefficient)?
            .gate_at(range_m)?
        {
            Gate::Value(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Lookup {
    /// The place is beyond [`MAX_RANGE_KM`] of this radar.
    OutOfRange {
        radar: String,
        range_km: f64,
    },
    /// The volume had no velocity sweep, or no site position.
    NoVelocity {
        radar: String,
    },
    Report(Box<VelocityReport>),
}

impl VelocityReport {
    pub fn age(&self, now: DateTime<Utc>) -> Duration {
        now - self.scanned
    }

    pub fn is_stale(&self, now: DateTime<Utc>) -> bool {
        self.age(now) > Duration::minutes(STALE_MINUTES)
    }
}

/// The most recent lowest-elevation sweep with velocity. Volumes using SAILS
/// repeat the 0.5 degree cut mid-volume; the later one is fresher.
pub fn lowest_velocity_sweep(volume: &Volume) -> Option<&Sweep> {
    let with_velocity = volume
        .sweeps
        .iter()
        .filter(|s| s.has(MomentName::Velocity) && !s.radials.is_empty());
    let lowest = with_velocity
        .clone()
        .map(|s| s.elevation_deg())
        .fold(f32::INFINITY, f32::min);
    with_velocity
        .filter(|s| s.elevation_deg() - lowest < 0.2)
        .max_by_key(|s| s.end())
}

/// Reads radial velocity in a [`WINDOW_KM`] box around the place.
pub fn analyse(volume: &Volume, latitude: f64, longitude: f64) -> Lookup {
    let radar = volume.icao.clone();
    let (Some(site), Some(sweep)) = (volume.site, lowest_velocity_sweep(volume)) else {
        return Lookup::NoVelocity { radar };
    };
    let range_km = distance_km(site.latitude, site.longitude, latitude, longitude);
    if range_km > MAX_RANGE_KM {
        return Lookup::OutOfRange { radar, range_km };
    }
    let azimuth = bearing(site.latitude, site.longitude, latitude, longitude);
    let elevation_deg = f64::from(sweep.elevation_deg());
    let mut counts = GateCounts {
        sampled: 0,
        valid: 0,
        below_threshold: 0,
        range_folded: 0,
        precipitation: 0,
        reflectivity_unknown: 0,
        non_weather: 0,
    };
    let dual = DualPol::for_sweep(volume, sweep);
    let mut values = Vec::new();
    let mut nyquist: Option<f64> = None;
    // Angular half-width of the box; at close range, a wider wedge.
    let half_angle = (WINDOW_KM / range_km.max(WINDOW_KM)).atan().to_degrees();
    for radial in &sweep.radials {
        if angle_between(f64::from(radial.azimuth_deg), azimuth) > half_angle {
            continue;
        }
        let Some(vel) = radial.moment(MomentName::Velocity) else {
            continue;
        };
        if let Some(n) = radial.nyquist_ms {
            nyquist = Some(nyquist.map_or(f64::from(n), |m: f64| m.min(f64::from(n))));
        }
        for index in 0..vel.raw.len() {
            let r = f64::from(vel.range_m(index)) / 1000.0;
            if (r - range_km).abs() > WINDOW_KM {
                continue;
            }
            counts.sampled += 1;
            match vel.gate(index) {
                Some(Gate::Value(v)) => {
                    counts.valid += 1;
                    let range_m = vel.range_m(index);
                    // With a dual-pol sweep, a gate needs a weather-like
                    // correlation coefficient to count as precipitation.
                    let not_weather = dual.as_ref().is_some_and(|d| {
                        d.cc(radial.azimuth_deg, range_m)
                            .is_none_or(|c| c < WEATHER_CC)
                    });
                    match reflectivity(radial, range_m) {
                        Some(dbz) if dbz >= PRECIP_DBZ && not_weather => counts.non_weather += 1,
                        Some(dbz) if dbz >= PRECIP_DBZ => counts.precipitation += 1,
                        Some(_) => {}
                        None => counts.reflectivity_unknown += 1,
                    }
                    values.push(f64::from(v));
                }
                Some(Gate::RangeFolded) => counts.range_folded += 1,
                Some(Gate::BelowThreshold) | None => counts.below_threshold += 1,
            }
        }
    }
    let reading = classify(&values, &counts, nyquist);
    let enough = !matches!(reading, Reading::NoEchoes | Reading::RangeFolded);
    let tail = |inbound: bool| -> Option<f64> {
        let mut side: Vec<f64> = values
            .iter()
            .filter(|v| {
                if inbound {
                    **v <= -SLOW_MS
                } else {
                    **v >= SLOW_MS
                }
            })
            .map(|v| v.abs())
            .collect();
        if !enough || (side.len() as f64) < 0.1 * values.len() as f64 {
            return None;
        }
        side.sort_by(f64::total_cmp);
        Some(side[((side.len() - 1) as f64 * 0.9).round() as usize])
    };
    let (toward_p90_ms, away_p90_ms) = (tail(true), tail(false));
    let r_m = range_km * 1000.0;
    let ke_a = EFFECTIVE_EARTH * EARTH_RADIUS_KM * 1000.0;
    let beam_height_m =
        (r_m.powi(2) + ke_a.powi(2) + 2.0 * r_m * ke_a * elevation_deg.to_radians().sin()).sqrt()
            - ke_a;
    let last = sweep.radials.last();
    Lookup::Report(Box::new(VelocityReport {
        radar,
        site,
        elevation_number: sweep.elevation_number,
        elevation_deg,
        scanned: sweep.end().unwrap_or_default(),
        // Status 2 ends an elevation, 4 ends the volume.
        sweep_complete: last.is_some_and(|r| matches!(r.status, 2 | 4)),
        range_km,
        azimuth_from_radar: azimuth,
        beam_height_m,
        beam_width_m: r_m * 0.95_f64.to_radians(),
        nyquist_ms: nyquist,
        gates: counts,
        reading,
        toward_p90_ms,
        away_p90_ms,
        dual_pol_checked: dual.is_some(),
    }))
}

fn reflectivity(radial: &Radial, range_m: f32) -> Option<f32> {
    match radial.moment(MomentName::Reflectivity)?.gate_at(range_m)? {
        Gate::Value(dbz) => Some(dbz),
        Gate::BelowThreshold => Some(f32::NEG_INFINITY),
        Gate::RangeFolded => None,
    }
}

fn classify(values: &[f64], counts: &GateCounts, nyquist: Option<f64>) -> Reading {
    let enough = counts.valid >= MIN_VALID_GATES
        && counts.valid as f64 >= MIN_VALID_FRACTION * counts.sampled.max(1) as f64;
    if !enough {
        return if counts.range_folded > counts.valid && counts.range_folded > counts.below_threshold
        {
            Reading::RangeFolded
        } else {
            Reading::NoEchoes
        };
    }
    let n = values.len() as f64;
    let toward = values.iter().filter(|v| **v <= -MIXED_MS).count() as f64 / n;
    let away = values.iter().filter(|v| **v >= MIXED_MS).count() as f64 / n;
    let near_limit = nyquist.map_or(0.0, |ny| {
        values.iter().filter(|v| v.abs() >= 0.9 * ny).count() as f64 / n
    });
    let possibly_aliased = near_limit >= 0.05;
    if toward >= MIXED_FRACTION && away >= MIXED_FRACTION {
        return Reading::Mixed {
            toward_fraction: toward,
            away_fraction: away,
            possibly_aliased,
        };
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let q = |p: f64| sorted[((sorted.len() - 1) as f64 * p).round() as usize];
    Reading::Consistent {
        median_ms: q(0.5),
        spread_ms: q(0.75) - q(0.25),
        possibly_aliased,
    }
}

impl VelocityReport {
    pub fn direction(&self) -> Option<Direction> {
        match self.reading {
            Reading::Consistent { median_ms, .. } if median_ms.abs() >= SLOW_MS => {
                Some(if median_ms < 0.0 {
                    Direction::TowardRadar
                } else {
                    Direction::AwayFromRadar
                })
            }
            _ => None,
        }
    }

    /// Plain-language description. `scanned_at` is the scan time already
    /// formatted for the place's time zone.
    pub fn summary(&self, scanned_at: &str, now: DateTime<Utc>) -> String {
        let radar_side = compass(self.azimuth_from_radar + 180.0);
        let miles = (self.range_km * KM_TO_MILES).round();
        let mut text = format!(
            "Doppler velocity from the {} radar, {} miles {radar_side} of you, {} degree scan at {scanned_at}.",
            self.radar,
            miles,
            trim(self.elevation_deg, 1),
        );
        let minutes = self.age(now).num_minutes();
        if self.is_stale(now) {
            text.push_str(&format!(
                " This scan is {minutes} minutes old, so it may not show what is happening now."
            ));
        }
        if !self.sweep_complete {
            text.push_str(" The scan was still incomplete.");
        }
        let height = round_to(self.beam_height_m * M_TO_FEET, 500.0);
        let near = format!(
            "near you (within about {} miles, about {} feet above the radar)",
            (WINDOW_KM * KM_TO_MILES).round(),
            thousands(height)
        );
        match &self.reading {
            Reading::NoEchoes => text.push_str(&format!(
                " No usable echoes {near}. The beam can pass over light precipitation, so this does not mean it is dry."
            )),
            Reading::RangeFolded => text.push_str(&format!(
                " Velocity {near} is hidden by range folding, so motion there is unknown."
            )),
            Reading::Mixed { possibly_aliased, .. } => {
                text.push_str(&format!(
                    " Echoes {near} show strong motion both toward and away from the radar close together, so there is no single direction to report."
                ));
                if *possibly_aliased {
                    text.push_str(" Some values are near the radar's velocity limit and may be folded.");
                }
                text.push_str(" Check official warnings for what this means.");
            }
            Reading::Consistent {
                median_ms,
                possibly_aliased,
                ..
            } => {
                let mph = (median_ms.abs() * MS_TO_MPH).round();
                let kind = if self.gates.precipitation * 2 >= self.gates.valid {
                    "Precipitation echoes"
                } else if self.gates.non_weather * 2 >= self.gates.valid {
                    "Non-weather echoes, such as birds, insects or ground clutter,"
                } else if self.gates.reflectivity_unknown * 2 >= self.gates.valid {
                    "Echoes"
                } else {
                    "Weak echoes, which may not be precipitation,"
                };
                match self.direction() {
                    None => text.push_str(&format!(
                        " {kind} {near} show little motion toward or away from the radar."
                    )),
                    Some(dir) => {
                        let (verb, heading) = match dir {
                            Direction::TowardRadar => ("toward", radar_side),
                            Direction::AwayFromRadar => ("away from", compass(self.azimuth_from_radar)),
                        };
                        text.push_str(&format!(
                            " {kind} {near} are moving {verb} the radar at about {mph} miles per hour. That is only the part of their motion pointing {heading}; the full speed and direction can differ."
                        ));
                    }
                }
                if *possibly_aliased {
                    text.push_str(
                        " Some values are near the radar's velocity limit and may be folded, so the direction is less certain.",
                    );
                }
            }
        }
        if !matches!(self.reading, Reading::NoEchoes | Reading::RangeFolded) {
            let covered = self.gates.valid as f64 / self.gates.sampled.max(1) as f64;
            if covered < 0.5 {
                text.push_str(&format!(
                    " Echoes cover only about {:.0} percent of that area.",
                    (covered * 10.0).round() * 10.0
                ));
            }
        }
        text.push_str(" Radial velocity is not a surface wind reading and not a warning.");
        text
    }

    /// One sentence on the motion along the beam, for a caveat line.
    pub fn motion_phrase(&self) -> Option<String> {
        let Reading::Consistent { median_ms, .. } = self.reading else {
            return None;
        };
        let radar_side = compass(self.azimuth_from_radar + 180.0);
        Some(match self.direction() {
            None => "Little motion toward or away from the radar near you".into(),
            Some(Direction::TowardRadar) => format!(
                "Near you, echoes move toward the radar at about {:.0} miles per hour, the part of their motion pointing {radar_side}",
                median_ms.abs() * MS_TO_MPH
            ),
            Some(Direction::AwayFromRadar) => format!(
                "Near you, echoes move away from the radar at about {:.0} miles per hour, the part of their motion pointing {}",
                median_ms.abs() * MS_TO_MPH,
                compass(self.azimuth_from_radar)
            ),
        })
    }

    pub fn beam_height_feet(&self) -> f64 {
        round_to(self.beam_height_m * M_TO_FEET, 500.0)
    }
}

fn trim(value: f64, places: usize) -> String {
    let s = format!("{value:.places$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn round_to(value: f64, step: f64) -> f64 {
    ((value / step).round() * step).max(step)
}

fn thousands(value: f64) -> String {
    let n = value.round() as i64;
    if n >= 1000 {
        format!("{},{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}

pub(crate) fn angle_between(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

pub(crate) fn distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dlat = p2 - p1;
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dlon / 2.0).sin().powi(2);
    EARTH_RADIUS_KM * 2.0 * a.sqrt().atan2((1.0 - a).max(0.0).sqrt())
}

pub(crate) fn bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dlon.cos();
    y.atan2(x).to_degrees().rem_euclid(360.0)
}

pub(crate) fn compass(deg: f64) -> &'static str {
    const NAMES: [&str; 16] = [
        "north",
        "north-northeast",
        "northeast",
        "east-northeast",
        "east",
        "east-southeast",
        "southeast",
        "south-southeast",
        "south",
        "south-southwest",
        "southwest",
        "west-southwest",
        "west",
        "west-northwest",
        "northwest",
        "north-northwest",
    ];
    NAMES[((deg.rem_euclid(360.0) / 22.5).round() as usize) % 16]
}
