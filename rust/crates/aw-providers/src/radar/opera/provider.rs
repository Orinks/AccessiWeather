//! EUMETNET OPERA as a shared [`RadarProvider`].
use super::super::shared::{
    freshness, Basis, Capabilities, Failure, RadarProvider, Reach, Report, ScanContext, SourceInfo,
};
use super::{
    analyse, candidate_times, decode, object_url, Composite, Laea, OperaError, Quantity, Sample,
    ATTRIBUTION, CADENCE_MINUTES, DOWNLOAD_LIMIT, LICENSE_URL, MAX_AGE_MINUTES, RADIUS_KM,
    S3_BACKUP, S3_PRIMARY,
};
use aw_core::model::Location;
use chrono::{DateTime, Duration, Utc};

/// CIRRUS grid used only to decide, without network, whether a place is worth
/// asking about. Every decode uses the geometry inside the file.
const CIRRUS_PROJDEF: &str =
    "+proj=laea +lat_0=55.0 +lon_0=10.0 +x_0=1950000.0 +y_0=-2100000.0 +ellps=WGS84";
const GRID_WIDTH_M: f64 = 3_800_000.0;
const GRID_HEIGHT_M: f64 = 4_400_000.0;
/// Earlier scans compared with the newest, minutes before it.
const PRIORS: [i64; 2] = [CADENCE_MINUTES, 2 * CADENCE_MINUTES];

/// OPERA composite, using the surface rate product.
pub struct Opera {
    bases: Vec<String>,
    /// Host of a non-official copy, named in every report that uses it.
    mirror: Option<String>,
}

/// Point the app at a copy of the 24-hour cache laid out the same way, for
/// reproducible tests or a local mirror. Every report read this way names the
/// copy's host, so its files never pass as data from EUMETNET's servers.
pub const MIRROR_ENV: &str = "AW_OPERA_MIRROR";

impl Default for Opera {
    fn default() -> Self {
        match std::env::var(MIRROR_ENV) {
            Ok(base) if base.starts_with("http://") || base.starts_with("https://") => {
                Self::with_bases(vec![base])
            }
            _ => Self {
                bases: vec![S3_PRIMARY.into(), S3_BACKUP.into()],
                mirror: None,
            },
        }
    }
}

impl Opera {
    /// Read from other copies of the 24-hour cache, for tests and mirrors.
    /// Reports then name the copy's host, so its files never pass as data
    /// from EUMETNET's own servers.
    pub fn with_bases(bases: Vec<String>) -> Self {
        let official = |b: &String| b == S3_PRIMARY || b == S3_BACKUP;
        let mirror = bases.iter().find(|b| !official(b)).map(|b| {
            url::Url::parse(b)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| b.clone())
        });
        Self { bases, mirror }
    }

    fn info(&self) -> SourceInfo {
        let mut info = source();
        if let Some(host) = &self.mirror {
            info.name = format!("EUMETNET OPERA (unofficial copy at {host})");
            info.attribution += &format!(" Read from an unofficial copy at {host}.");
        }
        info
    }
}

pub fn source() -> SourceInfo {
    SourceInfo {
        id: "opera",
        name: "EUMETNET OPERA".into(),
        attribution: format!(
            "{ATTRIBUTION}. Produced by the EUMETNET OPERA programme from national weather radars, via the Open Radar Data service."
        ),
        licence: format!("CC BY 4.0, {LICENSE_URL}"),
        info_url: "https://eumetnet.github.io/openradardata-documentation/".into(),
    }
}

pub fn capabilities(quantity: Quantity) -> Capabilities {
    Capabilities {
        basis: match quantity {
            Quantity::Dbzh => Basis::Observed,
            _ => Basis::RadarDerived,
        },
        precipitation_type: false,
        rate: quantity == Quantity::Rate,
        reflectivity: quantity == Quantity::Dbzh,
        motion: true,
        radial_velocity: false,
        resolution_km: if quantity == Quantity::Dbzh { 1.0 } else { 2.0 },
        cadence_minutes: if quantity == Quantity::Dbzh {
            5
        } else {
            CADENCE_MINUTES as u32
        },
        max_age_minutes: MAX_AGE_MINUTES,
    }
}

// A maximum echo can be aloft or earlier in the scan interval. It cannot
// supply an instantaneous surface rate, a phase or a motion track.
fn needs_reflectivity(rate: Sample) -> bool {
    match rate {
        Sample::NoCoverage => false,
        Sample::Dry => true,
        Sample::Value(v) => v < Quantity::Rate.wet_threshold(),
    }
}

pub(super) fn point_note(rate: Sample, dbzh: Sample) -> Option<&'static str> {
    if !needs_reflectivity(rate)
        || !matches!(dbzh, Sample::Value(v) if v >= Quantity::Dbzh.wet_threshold())
    {
        return None;
    }
    Some("Radar shows a possible echo here. Precipitation at ground level is uncertain.")
}

impl RadarProvider for Opera {
    fn source(&self) -> SourceInfo {
        self.info()
    }
    fn capabilities(&self) -> Capabilities {
        capabilities(Quantity::Rate)
    }
    fn reach(&self, place: &Location) -> Reach {
        reach(place.latitude, place.longitude)
    }
    fn scan(&self, ctx: &ScanContext<'_>, place: &Location) -> Result<Report, Failure> {
        if self.reach(place) == Reach::Outside {
            return Err(Failure::OutsideCoverage);
        }
        let now = ctx.clock.now();
        // Use NIMBUS RATE. A missing file and a network
        // failure look alike through the shared download, so there is no
        // reflectivity fallback that could double the requests on a dead link.
        let quantity = Quantity::Rate;
        let newest = self.newest(ctx, quantity, place, now)?;
        let caps = capabilities(quantity);
        let fresh = freshness(newest.nominal, ctx.clock, &caps)?;
        // A wholly uncovered window cannot produce a comparison or motion.
        // Keep history at coverage edges, even if the place itself is missing.
        let priors = if newest.cells.iter().all(|s| *s == Sample::NoCoverage) {
            &[][..]
        } else {
            &PRIORS[..]
        };
        let mut scans = vec![newest];
        for &minutes in priors {
            let at = scans[0].nominal - Duration::minutes(minutes);
            match self.exact(ctx, quantity, place, at) {
                Ok(Some(scan)) => scans.push(scan),
                Ok(None) => break,
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(_) => break,
            }
        }
        if ctx.cancelled() {
            return Err(Failure::Cancelled);
        }
        let found = analyse(&scans, RADIUS_KM);
        let mut notes = found.notes;
        let rate = scans[0].get(scans[0].at.0, scans[0].at.1);
        if needs_reflectivity(rate) {
            // One matching slot only. Keep RATE usable when DBZH is missing.
            match self.exact(ctx, Quantity::Dbzh, place, scans[0].nominal) {
                Ok(Some(scan)) => {
                    if let Some(note) = point_note(rate, scan.get(scan.at.0, scan.at.1)) {
                        notes.insert(0, note.into());
                    }
                }
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                _ => {}
            }
        }
        if ctx.cancelled() {
            return Err(Failure::Cancelled);
        }
        if let Some(host) = &self.mirror {
            notes.insert(
                0,
                format!("These files were read from an unofficial copy at {host}, not EUMETNET's servers."),
            );
        }
        if scans.len() < 3 && !found.echoes.is_empty() {
            notes.push("Earlier scans were not available, so no motion estimate.".into());
        }
        Ok(Report {
            source: self.info(),
            capabilities: caps,
            scanned: scans[0].nominal,
            freshness: fresh,
            coverage: found.coverage,
            radius_km: RADIUS_KM,
            echoes: found.echoes,
            notes,
        })
    }
}

impl Opera {
    /// Walk back from the newest slot that could be published.
    fn newest(
        &self,
        ctx: &ScanContext<'_>,
        quantity: Quantity,
        place: &Location,
        now: DateTime<Utc>,
    ) -> Result<Composite, Failure> {
        let mut last = None;
        for at in candidate_times(now) {
            match self.exact(ctx, quantity, place, at) {
                Ok(Some(scan)) => return Ok(scan),
                Ok(None) => continue,
                Err(e @ (Failure::Cancelled | Failure::OutsideCoverage | Failure::Invalid(_))) => {
                    return Err(e)
                }
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(Failure::Unavailable(_)) => {
                Failure::Unavailable("Could not reach EUMETNET OPERA radar.".into())
            }
            Some(other) => other,
            None => Failure::Unavailable(OperaError::NotPublished.to_string()),
        })
    }

    /// The scan at exactly `at`, or `None` when no copy has it.
    fn exact(
        &self,
        ctx: &ScanContext<'_>,
        quantity: Quantity,
        place: &Location,
        at: DateTime<Utc>,
    ) -> Result<Option<Composite>, Failure> {
        let mut failure = None;
        for base in &self.bases {
            let url = object_url(base, quantity, at);
            let bytes = match ctx.get(&url, DOWNLOAD_LIMIT) {
                Ok(bytes) => bytes,
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(e) => {
                    failure = Some(e);
                    continue;
                }
            };
            return match decode(
                &bytes,
                quantity,
                place.latitude,
                place.longitude,
                if quantity == Quantity::Dbzh {
                    0.0
                } else {
                    RADIUS_KM
                },
            ) {
                // The file must say it is the scan its name promises.
                Ok(scan) if scan.nominal == at => Ok(Some(scan)),
                Ok(_) => Err(Failure::Invalid(
                    "OPERA file time does not match its name.".into(),
                )),
                Err(OperaError::OutsideGrid) => Err(Failure::OutsideCoverage),
                Err(e) => Err(Failure::Invalid(e.to_string())),
            };
        }
        // Not published yet, already pruned or a network error: the caller
        // walks on to the next slot, or stops looking for earlier scans.
        match failure {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }
}

pub fn reach(lat: f64, lon: f64) -> Reach {
    let Some(proj) = Laea::from_projdef(CIRRUS_PROJDEF) else {
        return Reach::Outside;
    };
    if !(25.0..=80.0).contains(&lat) || !(-45.0..=70.0).contains(&lon) {
        return Reach::Outside;
    }
    let Some((x, y)) = proj.forward(lat, lon) else {
        return Reach::Outside;
    };
    if !(0.0..GRID_WIDTH_M).contains(&x) || !(-GRID_HEIGHT_M..0.0).contains(&y) {
        return Reach::Outside;
    }
    // Close to the grid edge the search radius runs off it.
    let margin = RADIUS_KM * 1000.0;
    if x < margin || x > GRID_WIDTH_M - margin || y > -margin || y < -GRID_HEIGHT_M + margin {
        Reach::Edge
    } else {
        // Whether radars actually cover the place is only known from the data;
        // the report says Partial or None when they don't.
        Reach::Covered
    }
}
