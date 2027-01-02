//! Provider-neutral radar observations shared by Local Radar and Local
//! Broadcast. Every provider (NOAA MRMS, ECCC, EUMETNET OPERA, NEXRAD Level II)
//! fills the same [`Report`], and the same [`describe`] turns it into words, so
//! both views say the same thing about the same scan.
//!
//! Rules every provider follows:
//! - Missing or partial coverage is reported as such, never as "no precipitation".
//! - Precipitation type, rate and motion are optional: leave them `None`
//!   unless the source measured or derived them for this exact scan.
//! - Motion needs evidence from more than one scan ([`Motion::scans`] >= 2).
//! - Radial velocity is motion toward or away from one radar, not wind.
//! - Archived replays carry [`Freshness::Archived`] and are always named that way.
use aw_core::model::Location;
use chrono::{DateTime, Duration, Utc};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::http::HttpClient;

pub const KM_PER_MILE: f64 = 1.609_344;

/// Where the time a scan is judged against comes from. Production uses
/// [`Clock::Live`]. A replay of an archived scan uses [`Clock::Archived`],
/// which moves only the reference time: the same freshness limits still apply,
/// and the result is labelled archived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    Live,
    Archived(DateTime<Utc>),
}

impl Clock {
    pub fn now(self) -> DateTime<Utc> {
        match self {
            Clock::Live => Utc::now(),
            Clock::Archived(at) => at,
        }
    }
    pub fn is_archived(self) -> bool {
        matches!(self, Clock::Archived(_))
    }
}

/// Who made the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Measured directly by radar (reflectivity, radial velocity).
    Observed,
    /// Derived from radar observations by the provider (MRMS type and rate,
    /// composite rain rate). Still an observation product, not a forecast.
    RadarDerived,
    /// A numerical model or nowcast. Never presented as observed.
    ModelEstimate,
    /// Satellite estimate (for example IMERG). Never presented as radar.
    SatelliteEstimate,
}

impl Basis {
    pub fn phrase(self) -> &'static str {
        match self {
            Basis::Observed => "radar observation",
            Basis::RadarDerived => "radar-derived estimate",
            Basis::ModelEstimate => "model estimate, not an observation",
            Basis::SatelliteEstimate => "satellite estimate, not radar",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    /// Stable short id, for example `noaa-mrms`, `eccc-composite`, `opera`.
    pub id: &'static str,
    /// Spoken name, for example "NOAA MRMS".
    pub name: String,
    /// Required attribution text, shown in Local Radar details.
    pub attribution: String,
    /// Licence or terms, for example "US public domain" or "CC BY 4.0".
    pub licence: String,
    pub info_url: String,
}

/// What a provider can report at all. Fields the provider never supplies stay
/// false so the views can say "not available from this source" instead of
/// implying nothing was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Capabilities {
    pub basis: Basis,
    pub precipitation_type: bool,
    pub rate: bool,
    pub reflectivity: bool,
    /// Translation of echoes estimated from consecutive scans.
    pub motion: bool,
    /// Doppler motion toward or away from a radar.
    pub radial_velocity: bool,
    pub resolution_km: f64,
    /// Nominal time between scans.
    pub cadence_minutes: u32,
    /// Older scans are refused as stale.
    pub max_age_minutes: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Coverage {
    /// Every grid point in the search radius has valid data.
    Full,
    /// Some points are missing or outside the network. `covered` is the
    /// fraction with data, 0 to 1, when known.
    Partial { covered: Option<f64> },
    /// No radar data for this place at all.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Live {
        age_minutes: i64,
    },
    /// Older than the source's normal cadence but still within its limit.
    Delayed {
        age_minutes: i64,
    },
    /// Replayed from an archive. Never presented as current.
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrecipKind {
    Rain,
    Snow,
    /// Mixed rain and snow, when the source says so.
    Mixed,
    FreezingRain,
    Convective,
    /// The source flags hail. Only providers that classify hail set this.
    HailIndication,
    /// Echo without a type: reflectivity or rate only.
    Precipitation,
}

impl PrecipKind {
    pub fn name(self) -> &'static str {
        match self {
            PrecipKind::Rain => "Rain",
            PrecipKind::Snow => "Snow",
            PrecipKind::Mixed => "Mixed precipitation",
            PrecipKind::FreezingRain => "Freezing rain",
            PrecipKind::Convective => "Convection",
            PrecipKind::HailIndication => "Hail indication",
            PrecipKind::Precipitation => "Precipitation",
        }
    }
}

/// What a rate measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateMeasure {
    /// Rainfall, millimeters per hour.
    Rainfall,
    /// Liquid equivalent of snow or mixed precipitation, millimeters per hour.
    LiquidEquivalent,
    /// Snow depth, centimeters per hour.
    SnowDepth,
}

/// Peak rate at scan time. `peak` is in mm/h, or cm/h for
/// [`RateMeasure::SnowDepth`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub peak: f64,
    /// Rate at the location itself, when the location is inside the echo.
    pub here: Option<f64>,
    pub measure: RateMeasure,
    /// False when part of the echo had no rate value.
    pub complete: bool,
}

impl Rate {
    pub fn phrase(&self) -> String {
        if self.peak < 0.05 {
            return match self.measure {
                RateMeasure::SnowDepth => "under 0.1 centimeters of snow per hour".into(),
                _ => "under 0.1 millimeters per hour".into(),
            };
        }
        match self.measure {
            RateMeasure::Rainfall => {
                format!("{:.1} millimeters per hour", self.peak)
            }
            RateMeasure::LiquidEquivalent => {
                format!("{:.1} millimeters per hour liquid equivalent", self.peak)
            }
            RateMeasure::SnowDepth => format!("{:.1} centimeters of snow per hour", self.peak),
        }
    }
}

/// An intensity class the source assigns itself. Never derived by guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intensity {
    Light,
    Moderate,
    Heavy,
}

impl Intensity {
    pub fn word(self) -> &'static str {
        match self {
            Intensity::Light => "Light",
            Intensity::Moderate => "Moderate",
            Intensity::Heavy => "Heavy",
        }
    }
}

/// Echo translation over consecutive scans. Only build this from at least two
/// scans of the same source whose shapes agree.
#[derive(Debug, Clone, PartialEq)]
pub struct Motion {
    /// Degrees clockwise from north, the direction the echo is moving toward.
    pub toward_deg: f64,
    pub speed_kmh: f64,
    pub scans: u8,
    pub span_minutes: i64,
    /// Arrival or passage sentence the provider can justify, if any.
    pub arrival: Option<String>,
}

/// Doppler motion relative to one radar. Not wind and not a warning.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialMotion {
    pub radar: String,
    /// Strongest inbound (toward the radar) speed, metres per second.
    pub toward_radar_ms: Option<f64>,
    /// Strongest outbound speed, metres per second.
    pub away_from_radar_ms: Option<f64>,
    /// Elevation angle of the sweep, degrees.
    pub elevation_deg: f64,
    /// Bins that passed quality checks, 0 to 1.
    pub usable_fraction: f64,
    /// Plain caveats, for example velocity folding not corrected.
    pub caveats: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Echo {
    pub kind: PrecipKind,
    /// From the place to the nearest edge.
    pub nearest_km: f64,
    pub bearing_deg: f64,
    pub farthest_km: f64,
    /// Grid points or bins in the echo, for detail views.
    pub points: usize,
    /// Opaque cell ids on the provider's own grid, so a view can find the
    /// same area again after a refresh by overlap. Empty when unknown.
    pub footprint: Vec<u32>,
    pub landmark: Option<String>,
    pub rate: Option<Rate>,
    /// Share of the echo's points that the source rates as good radar
    /// quality, 0 to 1. `None` when the source gives no quality.
    pub quality: Option<f64>,
    /// Source-assigned class, for example ECCC light, moderate or heavy.
    pub intensity: Option<Intensity>,
    pub max_dbz: Option<f64>,
    pub motion: Option<Motion>,
    pub radial: Option<RadialMotion>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub source: SourceInfo,
    pub capabilities: Capabilities,
    pub scanned: DateTime<Utc>,
    pub freshness: Freshness,
    pub coverage: Coverage,
    /// Zero means a single location, with no information about nearby areas.
    pub radius_km: f64,
    /// Nearest first.
    pub echoes: Vec<Echo>,
    /// Extra sentences, for example a comparison with an earlier scan.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The provider does not cover this place.
    OutsideCoverage,
    /// The newest available scan is older than the provider allows.
    Stale {
        scanned: DateTime<Utc>,
    },
    /// Access needs a credential the user hasn't supplied (never a paid one
    /// silently).
    NeedsCredential(String),
    Unavailable(String),
    Invalid(String),
    Cancelled,
}

impl Failure {
    pub fn sentence(&self) -> String {
        match self {
            Failure::OutsideCoverage => "No radar coverage for this location.".into(),
            Failure::Stale { .. } => "Radar data is out of date, so it is not used.".into(),
            Failure::NeedsCredential(what) => format!("Radar needs {what}."),
            Failure::Unavailable(why) | Failure::Invalid(why) => why.clone(),
            Failure::Cancelled => "Radar check stopped.".into(),
        }
    }
}

/// Whether a provider is worth asking for a place, checked without network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Covered,
    /// Near the network edge: expect partial coverage.
    Edge,
    Outside,
}

pub struct ScanContext<'a> {
    pub http: &'a dyn HttpClient,
    pub clock: Clock,
    pub cancel: &'a AtomicBool,
    pub cache: &'a ScanCache,
}

impl ScanContext<'_> {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
    /// A binary GET of a file that never changes (a timestamped scan),
    /// through the shared cache. Cancellation is checked before and after.
    pub fn get(&self, url: &str, limit: usize) -> Result<Arc<Vec<u8>>, Failure> {
        self.fetch(url, limit, true)
    }
    /// A binary GET of a "latest" file, cached only for the cache's TTL.
    pub fn get_latest(&self, url: &str, limit: usize) -> Result<Arc<Vec<u8>>, Failure> {
        self.fetch(url, limit, false)
    }
    fn fetch(&self, url: &str, limit: usize, immutable: bool) -> Result<Arc<Vec<u8>>, Failure> {
        if self.cancelled() {
            return Err(Failure::Cancelled);
        }
        let bytes = self.cache.get_or_fetch(url, immutable, || {
            self.http
                .get_binary_until(url, limit, self.cancel)
                .map_err(|e| {
                    if self.cancelled() {
                        tracing::info!("radar download stopped: {e}");
                        return Failure::Cancelled;
                    }
                    // The URL and transport detail go to the log, not to
                    // text a screen reader reads character by character.
                    tracing::warn!("radar download failed: {e}");
                    Failure::Unavailable("Radar data could not be downloaded.".into())
                })
        })?;
        if self.cancelled() {
            return Err(Failure::Cancelled);
        }
        Ok(bytes)
    }
}

pub trait RadarProvider: Send + Sync {
    fn source(&self) -> SourceInfo;
    fn capabilities(&self) -> Capabilities;
    fn reach(&self, place: &Location) -> Reach;
    fn scan(&self, ctx: &ScanContext<'_>, place: &Location) -> Result<Report, Failure>;
}

/// The first provider that covers `place`, preferring full coverage over an
/// edge. Order in `providers` breaks ties.
pub fn select<'a>(
    providers: &'a [Box<dyn RadarProvider>],
    place: &Location,
) -> Option<&'a dyn RadarProvider> {
    let pick = |want| {
        providers
            .iter()
            .find(|p| p.reach(place) == want)
            .map(|p| p.as_ref())
    };
    pick(Reach::Covered).or_else(|| pick(Reach::Edge))
}

/// Shared scan downloads, so Local Radar, Local Broadcast and several saved
/// places reuse one grid. Bounded by entry count and total bytes; entries
/// expire after `ttl`. A URL with a timestamp in it never changes, and a
/// "latest" URL expires with the TTL.
pub struct ScanCache {
    inner: Mutex<VecDeque<Entry>>,
    max_entries: usize,
    max_bytes: usize,
    ttl: Duration,
}

struct Entry {
    url: String,
    immutable: bool,
    fetched: std::time::Instant,
    bytes: Arc<Vec<u8>>,
}

impl Default for ScanCache {
    fn default() -> Self {
        Self::new(16, 48 * 1024 * 1024, Duration::minutes(2))
    }
}

impl ScanCache {
    pub fn new(max_entries: usize, max_bytes: usize, ttl: Duration) -> Self {
        Self {
            inner: Mutex::default(),
            max_entries,
            max_bytes,
            ttl,
        }
    }

    /// `immutable` entries are kept until evicted by size or count; others
    /// expire after the TTL.
    pub fn get_or_fetch(
        &self,
        url: &str,
        immutable: bool,
        fetch: impl FnOnce() -> Result<Vec<u8>, Failure>,
    ) -> Result<Arc<Vec<u8>>, Failure> {
        let ttl = self.ttl.to_std().unwrap_or_default();
        {
            let mut entries = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|e| e.immutable || e.fetched.elapsed() < ttl);
            if let Some(e) = entries.iter().find(|e| e.url == url) {
                return Ok(e.bytes.clone());
            }
        }
        let bytes = Arc::new(fetch()?);
        let mut entries = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if bytes.len() <= self.max_bytes && !entries.iter().any(|e| e.url == url) {
            entries.push_back(Entry {
                url: url.into(),
                immutable,
                fetched: std::time::Instant::now(),
                bytes: bytes.clone(),
            });
            while entries.len() > self.max_entries
                || entries.iter().map(|e| e.bytes.len()).sum::<usize>() > self.max_bytes
            {
                entries.pop_front();
            }
        }
        Ok(bytes)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|e| e.len()).unwrap_or(0)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Canada's side of the border from Lake of the Woods to New Brunswick,
/// closed along 49.5 N. Rough (a few kilometers), for places without a
/// country code only.
const CANADA_EAST: [(f64, f64); 55] = [
    (-95.15, 49.0),
    (-94.6, 48.72),
    (-93.8, 48.52),
    (-93.4, 48.625),
    (-92.6, 48.45),
    (-92.0, 48.3),
    (-91.4, 48.07),
    (-90.8, 48.2),
    (-89.6, 48.0),
    (-88.4, 48.3),
    (-86.5, 47.6),
    (-84.85, 46.9),
    (-84.58, 46.49),
    (-84.36, 46.505),
    (-84.12, 46.52),
    (-84.05, 46.38),
    (-84.1, 46.25),
    (-83.6, 46.1),
    (-83.5, 45.95),
    (-82.5, 45.3),
    (-82.15, 43.6),
    (-82.42, 43.0),
    (-82.5, 42.65),
    (-82.6, 42.55),
    (-82.9, 42.35),
    (-83.07, 42.31),
    (-83.11, 42.2),
    (-83.13, 42.05),
    (-82.7, 41.68),
    (-81.25, 42.2),
    (-80.1, 42.4),
    (-79.75, 42.5),
    (-78.92, 42.9),
    (-79.05, 43.08),
    (-79.06, 43.26),
    (-78.7, 43.6),
    (-77.0, 43.6),
    (-76.3, 44.2),
    (-75.8, 44.4),
    (-75.3, 44.85),
    (-74.75, 45.0),
    (-71.5, 45.0),
    (-71.1, 45.3),
    (-70.8, 45.4),
    (-70.25, 45.95),
    (-70.0, 46.7),
    (-69.25, 47.45),
    (-68.3, 47.35),
    (-67.8, 47.07),
    (-67.78, 45.7),
    (-67.45, 45.4),
    (-67.2, 45.15),
    (-66.95, 44.8),
    (-66.0, 44.6),
    (-66.0, 49.5),
];

fn in_canada_east(lat: f64, lon: f64) -> bool {
    let mut ring: Vec<(f64, f64)> = CANADA_EAST.to_vec();
    ring.push((-95.15, 49.5));
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let ((xi, yi), (xj, yj)) = (ring[i], ring[j]);
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Whether `place` is in the US, for picking a radar source and units.
/// A country code decides. Without one, `aw_core::is_us_location` is used,
/// except across the eastern border strip, where it calls everything north
/// of 43 N Canadian (all of northern Michigan, New York and New England);
/// there a rough border polygon decides instead.
pub fn is_us(place: &Location) -> bool {
    if let Some(code) = place.country_code.as_deref().filter(|c| !c.is_empty()) {
        return code.eq_ignore_ascii_case("US");
    }
    let (lat, lon) = (place.latitude, place.longitude);
    if (41.5..49.5).contains(&lat) && (-95.15..-66.0).contains(&lon) {
        return !in_canada_east(lat, lon);
    }
    aw_core::is_us_location(place)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Units {
    Imperial,
    Metric,
}

impl Units {
    pub fn for_place(place: &Location) -> Self {
        if is_us(place) {
            Units::Imperial
        } else {
            Units::Metric
        }
    }
    pub fn distance(self, km: f64) -> String {
        match self {
            Units::Imperial => match (km / KM_PER_MILE).round() as i64 {
                0 => "less than a mile".into(),
                1 => "about 1 mile".into(),
                n => format!("about {n} miles"),
            },
            Units::Metric => match km.round() as i64 {
                0 => "less than a kilometer".into(),
                1 => "about 1 kilometer".into(),
                n => format!("about {n} kilometers"),
            },
        }
    }
    pub fn speed(self, kmh: f64) -> String {
        match self {
            Units::Imperial => {
                format!(
                    "about {:.0} miles per hour",
                    (kmh / KM_PER_MILE / 5.).round() * 5.
                )
            }
            Units::Metric => format!("about {:.0} kilometers per hour", (kmh / 5.).round() * 5.),
        }
    }
}

pub fn compass(deg: f64) -> &'static str {
    super::compass(deg)
}

/// Eight-point compass, for headings measured too coarsely for sixteen.
pub fn compass8(deg: f64) -> &'static str {
    const POINTS: [&str; 8] = [
        "north",
        "northeast",
        "east",
        "southeast",
        "south",
        "southwest",
        "west",
        "northwest",
    ];
    POINTS[((deg.rem_euclid(360.0) / 45.).round() as usize) % 8]
}

/// Tracks that moved less than this over their span get a coarse heading.
pub const COARSE_TRACK_KM: f64 = 5.;

/// Echoes smaller than this are summarized as small patches.
pub const SMALL_KM2: f64 = 10.;

impl Echo {
    /// Describe a single sampled pixel without implying an area peak.
    pub fn point_label(&self, units: Units) -> String {
        let mut point = self.clone();
        let rate = point.rate.take();
        let mut text = point.label(units);
        if let Some(r) = rate {
            if let Some(peak) = r.here {
                text += &format!(", estimated rate here {}", Rate { peak, ..r }.phrase());
            }
        }
        text
    }

    /// Under [`SMALL_KM2`] at the source's grid resolution.
    pub fn is_small(&self, caps: &Capabilities) -> bool {
        (self.points as f64) * caps.resolution_km.powi(2) < SMALL_KM2
    }

    /// One line for a list control or a sentence in the broadcast.
    pub fn label(&self, units: Units) -> String {
        let name = match self.intensity {
            Some(i) => format!("{} {}", i.word(), self.kind.name().to_lowercase()),
            None => self.kind.name().into(),
        };
        let kind = name;
        let mut label = if self.nearest_km < 1. {
            format!("{kind} at or near the location")
        } else {
            format!(
                "{kind}, nearest edge {} {}",
                units.distance(self.nearest_km),
                compass(self.bearing_deg)
            )
        };
        if let Some(dbz) = self.max_dbz {
            label += &format!(", strongest return {dbz:.0} dBZ");
        }
        if let Some(near) = &self.landmark {
            label += &format!(", {near}");
        }
        if let Some(rate) = &self.rate {
            match rate.here {
                Some(here) => {
                    let here = Rate {
                        peak: here,
                        ..*rate
                    };
                    label += &format!(
                        ", estimated rate here {}, heaviest in this area {}",
                        here.phrase(),
                        rate.phrase()
                    );
                }
                None => {
                    label += &format!(", heaviest estimated rate in this area {}", rate.phrase())
                }
            }
        }
        if self.quality.is_some_and(|q| q < 0.5) {
            label += ". Radar quality is low here, so this may not be a radar detection. Treat it as uncertain";
        }
        if let Some(m) = self.motion.as_ref().filter(|m| m.scans >= 2) {
            // A shift of only a few grid cells can't tell east from
            // east-southeast, so short tracks get eight points and "roughly".
            let moved_km = m.speed_kmh * m.span_minutes as f64 / 60.;
            let (rough, heading) = if moved_km < COARSE_TRACK_KM {
                ("roughly ", compass8(m.toward_deg))
            } else {
                ("", compass(m.toward_deg))
            };
            label += &format!(
                ". {} scans over {} minutes suggest movement {rough}toward the {heading} at {}",
                m.scans,
                m.span_minutes,
                units.speed(m.speed_kmh)
            );
            if let Some(arrival) = &m.arrival {
                label += ". ";
                label += arrival.trim_end_matches('.');
            }
        }
        if let Some(r) = &self.radial {
            label += ". ";
            label += &r.sentence();
        }
        label
    }
}

impl Echo {
    /// Longer text for a details box: label plus extent, source and limits.
    pub fn details(&self, report: &Report, units: Units) -> String {
        if report.radius_km == 0. {
            return format!(
                "{}. Selected location only. No information about nearby areas or movement.",
                self.point_label(units)
            );
        }
        let caps = &report.capabilities;
        let mut s = format!(
            "{}. Data points in the search area, {}. The farthest is {} away. {} {}, {} kilometer resolution.",
            self.label(units),
            self.points,
            units.distance(self.farthest_km),
            report.source.name,
            caps.basis.phrase(),
            if caps.resolution_km < 1. {
                format!("about {:.2}", caps.resolution_km)
                    .trim_end_matches('0')
                    .to_string()
            } else {
                format!("about {:.0}", caps.resolution_km)
            }
        );
        if report.source.id == "eccc-wms-region" {
            s += " The map gives no regional rates or movement. Extent is limited to the mapped area.";
            if self.points == 1 {
                s += " A single point may be noise.";
            }
            return s;
        }
        s += match (&self.rate, caps.rate, self.kind) {
            (Some(r), _, _) if !r.complete => {
                " Rate is the peak over the covered part of this area at scan time."
            }
            (Some(_), _, _) => " Rate is the peak over this area at scan time.",
            (None, false, _) => " This source gives no precipitation rate.",
            (None, true, PrecipKind::Snow) => " Snowfall rate unavailable.",
            (None, true, _) => " Matching precipitation rate unavailable.",
        };
        if self.motion.is_none() && self.radial.is_none() {
            s += if caps.motion {
                " No reliable motion or arrival estimate."
            } else {
                " This source gives no motion."
            };
        }
        if self.points == 1 {
            s += " A single point may be noise.";
        }
        s
    }
}

impl RadialMotion {
    pub fn sentence(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = self.toward_radar_ms {
            parts.push(format!(
                "up to {v:.0} meters per second toward {}",
                self.radar
            ));
        }
        if let Some(v) = self.away_from_radar_ms {
            parts.push(format!(
                "up to {v:.0} meters per second away from {}",
                self.radar
            ));
        }
        let mut s = if parts.is_empty() {
            format!("No usable radial velocity from {}", self.radar)
        } else {
            format!("Radial velocity {}", parts.join(" and "))
        };
        s += &format!(
            ", {:.1} degree sweep, {:.0} percent of bins usable. Motion along the radar beam only, not total wind",
            self.elevation_deg,
            self.usable_fraction * 100.
        );
        for c in &self.caveats {
            s += ". ";
            s += c.trim_end_matches('.');
        }
        s
    }
}

/// The shared spoken and written description. Local Radar's overview row and
/// the Local Broadcast radar segment both use this.
pub fn describe(report: &Report, place: &Location, units: Units, twelve: bool) -> String {
    let when = super::local_time(report.scanned, place, twelve);
    let mut s = match report.freshness {
        Freshness::Archived => format!(
            "Archived {} scan from {when}, {} UTC, not live. ",
            report.source.name,
            report.scanned.format("%H:%M")
        ),
        Freshness::Live { .. } => format!("{}, {when}. ", report.source.name),
        Freshness::Delayed { age_minutes } => format!(
            "{}, {when}, {age_minutes} minutes old. ",
            report.source.name
        ),
    };
    if report.capabilities.basis != Basis::Observed {
        s += &format!("This is a {}. ", report.capabilities.basis.phrase());
    }
    if report.radius_km == 0. && report.coverage != Coverage::None {
        s += "Selected location only. ";
        if let Some(echo) = report.echoes.first() {
            s += &echo.point_label(units);
            s += ".";
        } else if report.coverage != Coverage::Full {
            s += "Radar coverage is incomplete, so precipitation here is unknown.";
        } else {
            s += "No precipitation detected here. Radar information about nearby precipitation and its movement is unavailable.";
        }
        return s;
    }
    let radius = units.distance(report.radius_km);
    let radius = radius.trim_start_matches("about ");
    match (&report.coverage, report.echoes.is_empty()) {
        (Coverage::None, _) => {
            s += "No radar coverage here, so precipitation is unknown.";
            return s;
        }
        (coverage, true) if report.source.id == "eccc-wms-region" => {
            s += &format!("No precipitation types identified on the map within {radius}. Blank pixels do not confirm dry conditions.");
            if matches!(coverage, Coverage::Partial { .. }) {
                s += " Coverage is incomplete.";
            }
        }
        (coverage, true) if report.source.id == "opera" => {
            s += &format!("The surface rate map shows no precipitation areas within {radius}.");
            if matches!(coverage, Coverage::Partial { .. }) {
                s += " Coverage is incomplete.";
            }
        }
        (Coverage::Full, true) => {
            s += &format!("No precipitation detected within {radius}.");
        }
        (Coverage::Partial { .. }, true) => {
            s += &format!(
                "No precipitation detected in the covered part of the area within {radius}. Coverage is incomplete, so some precipitation may be missed."
            );
        }
        (coverage, false) => {
            let caps = &report.capabilities;
            let small = report.echoes.iter().filter(|e| e.is_small(caps)).count();
            let n = report.echoes.len() - small;
            let plural = |n: usize, one: &'static str, many: &'static str| {
                if n == 1 {
                    one
                } else {
                    many
                }
            };
            s += &match (n, small) {
                (n, 0) => format!(
                    "{n} precipitation {} within {radius}. ",
                    plural(n, "area", "areas")
                ),
                (0, small) => format!(
                    "{small} small precipitation {} within {radius}. ",
                    plural(small, "patch", "patches")
                ),
                (n, small) => format!(
                    "{n} precipitation {} within {radius}, plus {small} small {}. ",
                    plural(n, "area", "areas"),
                    plural(small, "patch", "patches")
                ),
            };
            let mut told: Vec<PrecipKind> = Vec::new();
            let mut lines = Vec::new();
            for e in &report.echoes {
                if !told.contains(&e.kind) {
                    told.push(e.kind);
                    lines.push(e.label(units));
                }
            }
            s += &lines.join(". ");
            s += ".";
            if let Coverage::Partial { covered } = coverage {
                s += &match covered {
                    Some(f) => format!(" Coverage is incomplete, about {:.0} percent.", f * 100.),
                    None => " Coverage is incomplete.".into(),
                };
            }
        }
    }
    for note in &report.notes {
        s += " ";
        s += note.trim();
    }
    s
}

/// Age of a scan against `clock`, refusing future or over-age scans. Shared
/// by every provider so the freshness guard is the same everywhere.
pub fn freshness(
    scanned: DateTime<Utc>,
    clock: Clock,
    caps: &Capabilities,
) -> Result<Freshness, Failure> {
    let now = clock.now();
    let age = (now - scanned).num_minutes();
    // A live clock may be a few minutes slow. An archived clock is exact:
    // a replay never uses a scan from after its own time.
    let ahead = match clock {
        Clock::Live => Duration::minutes(5),
        Clock::Archived(_) => Duration::zero(),
    };
    if scanned > now + ahead || now - scanned >= Duration::minutes(i64::from(caps.max_age_minutes))
    {
        return Err(Failure::Stale { scanned });
    }
    Ok(match clock {
        Clock::Archived(_) => Freshness::Archived,
        Clock::Live if age > i64::from(caps.cadence_minutes) * 3 => {
            Freshness::Delayed { age_minutes: age }
        }
        Clock::Live => Freshness::Live {
            age_minutes: age.max(0),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpError;

    fn caps() -> Capabilities {
        Capabilities {
            basis: Basis::RadarDerived,
            precipitation_type: true,
            rate: true,
            reflectivity: false,
            motion: true,
            radial_velocity: false,
            resolution_km: 1.,
            cadence_minutes: 2,
            max_age_minutes: 15,
        }
    }

    fn report(coverage: Coverage, echoes: Vec<Echo>) -> Report {
        Report {
            source: SourceInfo {
                id: "test",
                name: "Test radar".into(),
                attribution: String::new(),
                licence: String::new(),
                info_url: String::new(),
            },
            capabilities: caps(),
            scanned: "2026-11-28T18:44:00Z".parse().unwrap(),
            freshness: Freshness::Archived,
            coverage,
            radius_km: 60. * KM_PER_MILE,
            echoes,
            notes: vec![],
        }
    }

    fn echo(kind: PrecipKind, km: f64) -> Echo {
        Echo {
            kind,
            nearest_km: km,
            bearing_deg: 90.,
            farthest_km: km + 5.,
            points: 20,
            footprint: vec![],
            landmark: None,
            rate: None,
            quality: None,
            intensity: None,
            max_dbz: None,
            motion: None,
            radial: None,
        }
    }

    #[test]
    fn missing_or_partial_coverage_is_never_a_clear_report() {
        let place = Location::new("Toronto", 43.65, -79.38);
        let none = describe(
            &report(Coverage::None, vec![]),
            &place,
            Units::Metric,
            false,
        );
        assert!(none.contains("No radar coverage") && !none.contains("No precipitation"));
        let part = describe(
            &report(Coverage::Partial { covered: None }, vec![]),
            &place,
            Units::Metric,
            false,
        );
        assert!(part.contains("covered part") && part.contains("may be missed"));
        let mut point = report(Coverage::Partial { covered: None }, vec![]);
        point.radius_km = 0.;
        let uncertain = describe(&point, &place, Units::Metric, false);
        assert!(uncertain.contains("unknown") && !uncertain.contains("No precipitation"));
        let full = describe(
            &report(Coverage::Full, vec![]),
            &place,
            Units::Metric,
            false,
        );
        assert!(full.contains("No precipitation detected within 97 kilometers"));
        assert!(full.starts_with("Archived Test radar scan"));
        assert!(full.contains("radar-derived estimate"));
    }

    #[test]
    fn motion_needs_two_scans_and_radial_is_not_wind() {
        let place = Location::new("New York", 40.71, -74.0);
        let mut e = echo(PrecipKind::Rain, 20.);
        e.motion = Some(Motion {
            toward_deg: 45.,
            speed_kmh: 40.,
            scans: 1,
            span_minutes: 0,
            arrival: None,
        });
        assert!(!e.label(Units::Imperial).contains("movement"));
        e.motion.as_mut().unwrap().scans = 3;
        e.motion.as_mut().unwrap().span_minutes = 8;
        let label = e.label(Units::Imperial);
        assert!(label.contains("3 scans over 8 minutes suggest movement toward the northeast at about 25 miles per hour"));
        // About 2 km in 8 minutes: a couple of grid cells, so no 16-point heading.
        let slow = e.motion.as_mut().unwrap();
        slow.toward_deg = 106.;
        slow.speed_kmh = 16.;
        let label = e.label(Units::Imperial);
        assert!(
            label.contains("suggest movement roughly toward the east at about 10 miles per hour"),
            "{label}"
        );
        e.motion.as_mut().unwrap().speed_kmh = 40.;
        e.radial = Some(RadialMotion {
            radar: "KOKX".into(),
            toward_radar_ms: Some(18.),
            away_from_radar_ms: None,
            elevation_deg: 0.5,
            usable_fraction: 0.82,
            caveats: vec!["Velocity folding not corrected".into()],
        });
        let label = e.label(Units::Imperial);
        assert!(
            label.contains("18 meters per second toward KOKX") && label.contains("not total wind")
        );
        let text = describe(
            &report(Coverage::Full, vec![e]),
            &place,
            Units::Imperial,
            true,
        );
        assert!(text.contains("1 precipitation area within 60 miles"));
        let mut tiny = echo(PrecipKind::Rain, 30.);
        tiny.points = 3;
        let both = describe(
            &report(
                Coverage::Full,
                vec![echo(PrecipKind::Snow, 5.), tiny.clone(), tiny.clone()],
            ),
            &place,
            Units::Imperial,
            true,
        );
        assert!(
            both.contains("1 precipitation area within 60 miles, plus 2 small patches."),
            "{both}"
        );
        let only = describe(
            &report(Coverage::Full, vec![tiny]),
            &place,
            Units::Imperial,
            true,
        );
        assert!(only.contains("1 small precipitation patch within 60 miles."));
    }

    #[test]
    fn snow_depth_rate_and_intensity_are_worded_by_measure() {
        let mut e = echo(PrecipKind::Snow, 10.);
        e.intensity = Some(Intensity::Moderate);
        e.rate = Some(Rate {
            peak: 1.5,
            here: None,
            measure: RateMeasure::SnowDepth,
            complete: true,
        });
        let label = e.label(Units::Metric);
        assert!(
            label
                .starts_with("Moderate snow, nearest edge about 10 kilometers east, heaviest estimated rate in this area 1.5 centimeters of snow per hour"),
            "{label}"
        );
        e.kind = PrecipKind::FreezingRain;
        e.rate = None;
        assert!(e
            .label(Units::Metric)
            .starts_with("Moderate freezing rain, nearest edge"));
    }

    #[test]
    fn freshness_guard_is_shared_and_archive_is_labelled() {
        let at: DateTime<Utc> = "2026-11-28T18:44:00Z".parse().unwrap();
        assert_eq!(
            freshness(at, Clock::Archived(at), &caps()),
            Ok(Freshness::Archived)
        );
        let limit = at + Duration::minutes(i64::from(caps().max_age_minutes));
        assert!(freshness(at, Clock::Archived(limit - Duration::seconds(1)), &caps()).is_ok());
        assert_eq!(
            freshness(at, Clock::Archived(limit), &caps()),
            Err(Failure::Stale { scanned: at })
        );
        assert_eq!(
            freshness(at, Clock::Archived(at + Duration::minutes(16)), &caps()),
            Err(Failure::Stale { scanned: at })
        );
        assert!(freshness(at, Clock::Live, &caps()).is_err());
        assert!(freshness(at + Duration::seconds(5), Clock::Archived(at), &caps()).is_err());
        assert_eq!(
            freshness(Utc::now() - Duration::minutes(9), Clock::Live, &caps()),
            Ok(Freshness::Delayed { age_minutes: 9 })
        );
    }

    #[test]
    fn cache_shares_downloads_and_stays_bounded() {
        let cache = ScanCache::new(2, 10, Duration::minutes(5));
        let mut calls = 0;
        for _ in 0..3 {
            cache
                .get_or_fetch("a", true, || {
                    calls += 1;
                    Ok(vec![1; 4])
                })
                .unwrap();
        }
        assert_eq!(calls, 1);
        cache.get_or_fetch("b", true, || Ok(vec![2; 4])).unwrap();
        cache.get_or_fetch("c", true, || Ok(vec![3; 4])).unwrap();
        assert_eq!(cache.len(), 2);
        cache.get_or_fetch("big", true, || Ok(vec![0; 11])).unwrap();
        assert_eq!(cache.len(), 2);
        let short = ScanCache::new(4, 100, Duration::zero());
        short.get_or_fetch("latest", false, || Ok(vec![1])).unwrap();
        short.get_or_fetch("scan", true, || Ok(vec![1])).unwrap();
        let mut refetched = false;
        short
            .get_or_fetch("latest", false, || {
                refetched = true;
                Ok(vec![1])
            })
            .unwrap();
        assert!(refetched);
        short.get_or_fetch("scan", true, || unreachable!()).unwrap();
        assert!(cache
            .get_or_fetch("err", true, || Err(Failure::Cancelled))
            .is_err());
    }

    #[test]
    fn a_download_stopped_by_cancel_is_cancelled_not_unavailable_and_not_cached() {
        struct ClosesMidway;
        impl HttpClient for ClosesMidway {
            fn get_json(&self, url: &str) -> Result<serde_json::Value, HttpError> {
                Err(HttpError::MissingFixture(url.into()))
            }
            fn get_binary_until(
                &self,
                url: &str,
                _: usize,
                cancel: &AtomicBool,
            ) -> Result<Vec<u8>, HttpError> {
                // The person closes the dialog while bytes are arriving.
                cancel.store(true, Ordering::Release);
                Err(HttpError::Transport {
                    url: url.into(),
                    message: "Cancelled".into(),
                })
            }
        }
        let cancel = AtomicBool::new(false);
        let cache = ScanCache::new(4, 1000, Duration::minutes(2));
        let ctx = ScanContext {
            http: &ClosesMidway,
            clock: Clock::Live,
            cancel: &cancel,
            cache: &cache,
        };
        assert!(matches!(ctx.get("scan", 100), Err(Failure::Cancelled)));
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn border_places_without_a_country_code() {
        let us = [
            ("Traverse City", 44.76, -85.62),
            ("Grayling fixture", 44.465, -85.055),
            ("Marquette", 46.54, -87.39),
            ("Duluth", 46.78, -92.1),
            ("International Falls", 48.6, -93.41),
            ("Buffalo", 42.89, -78.88),
            ("Detroit", 42.33, -83.05),
            ("Syracuse", 43.05, -76.15),
            ("Burlington", 44.48, -73.21),
            ("Bangor", 44.8, -68.77),
            ("Presque Isle", 46.68, -68.0),
            ("Minneapolis", 44.98, -93.27),
            ("Green Bay", 44.51, -88.01),
            ("Sault Ste. Marie MI", 46.495, -84.345),
            ("Brimley", 46.41, -84.57),
            ("Sugar Island", 46.43, -84.17),
            ("Caribou", 46.86, -68.01),
            ("Seattle", 47.61, -122.33),
        ];
        let canada = [
            ("Toronto", 43.65, -79.38),
            ("Ottawa", 45.42, -75.7),
            ("Montreal", 45.5, -73.57),
            ("Thunder Bay", 48.38, -89.25),
            ("London ON", 42.98, -81.25),
            ("Sudbury", 46.49, -80.99),
            ("Quebec City", 46.81, -71.21),
            ("Fredericton", 45.96, -66.64),
            ("Kingston", 44.23, -76.48),
            ("Kenora", 49.77, -94.49),
            ("Sault Ste. Marie ON", 46.52, -84.33),
            ("St. Joseph Island", 46.22, -83.95),
            ("Windsor", 42.3, -83.03),
            ("Edmundston", 47.37, -68.33),
            ("Vancouver", 49.28, -123.12),
        ];
        for (name, lat, lon) in us {
            assert!(is_us(&Location::new(name, lat, lon)), "{name}");
        }
        for (name, lat, lon) in canada {
            assert!(!is_us(&Location::new(name, lat, lon)), "{name}");
        }
        let coded = Location::new("Coded", 44.465, -85.055).with_country("CA");
        assert!(!is_us(&coded));
        assert_eq!(
            Units::for_place(&Location::new("x", 44.465, -85.055)),
            Units::Imperial
        );
    }

    #[test]
    fn selection_prefers_full_coverage() {
        struct P(&'static str, Reach);
        impl RadarProvider for P {
            fn source(&self) -> SourceInfo {
                SourceInfo {
                    id: self.0,
                    name: self.0.into(),
                    attribution: String::new(),
                    licence: String::new(),
                    info_url: String::new(),
                }
            }
            fn capabilities(&self) -> Capabilities {
                caps()
            }
            fn reach(&self, _: &Location) -> Reach {
                self.1
            }
            fn scan(&self, _: &ScanContext<'_>, _: &Location) -> Result<Report, Failure> {
                Err(Failure::OutsideCoverage)
            }
        }
        let place = Location::new("Windsor", 42.3, -83.0);
        let list: Vec<Box<dyn RadarProvider>> = vec![
            Box::new(P("edge", Reach::Edge)),
            Box::new(P("full", Reach::Covered)),
        ];
        assert_eq!(select(&list, &place).unwrap().source().id, "full");
        let none: Vec<Box<dyn RadarProvider>> = vec![Box::new(P("x", Reach::Outside))];
        assert!(select(&none, &place).is_none());
    }
}
