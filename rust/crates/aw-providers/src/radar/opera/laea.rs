//! Lambert azimuthal equal-area projection on an ellipsoid, after Snyder,
//! "Map Projections: A Working Manual" (USGS PP 1395, 1987), pages 187-190.
//! Only what an ODIM `projdef` such as
//! `+proj=laea +lat_0=55.0 +lon_0=10.0 +x_0=1950000.0 +y_0=-2100000.0 +ellps=WGS84`
//! can say is accepted; anything else is refused rather than guessed.

#[derive(Debug, Clone, PartialEq)]
pub struct Laea {
    a: f64,
    e: f64,
    lon0: f64,
    x0: f64,
    y0: f64,
    qp: f64,
    rq: f64,
    d: f64,
    sin_b1: f64,
    cos_b1: f64,
}

const WGS84_A: f64 = 6_378_137.0;
const WGS84_INV_F: f64 = 298.257_223_563;

impl Laea {
    /// Parse a PROJ.4 definition. Returns `None` for anything but `laea`.
    pub fn from_projdef(def: &str) -> Option<Self> {
        let mut proj = None;
        let (mut lat0, mut lon0, mut x0, mut y0) = (None, None, 0.0, 0.0);
        let (mut a, mut b, mut r, mut rf, mut ellps) = (None, None, None, None, None);
        for token in def.split_whitespace() {
            let token = token.trim_start_matches('+');
            let (key, value) = token.split_once('=').unwrap_or((token, ""));
            let num = || value.parse::<f64>().ok();
            match key {
                "proj" => proj = Some(value.to_string()),
                "lat_0" => lat0 = num(),
                "lon_0" => lon0 = num(),
                "x_0" => x0 = num()?,
                "y_0" => y0 = num()?,
                "a" => a = num(),
                "b" => b = num(),
                "R" => r = num(),
                "rf" => rf = num(),
                "ellps" | "datum" => ellps = Some(value.to_string()),
                "units" if value != "m" => return None,
                // Grid shifts or axis swaps would change the meaning of x and y.
                "towgs84" | "nadgrids" | "axis" | "k" | "k_0" | "lat_ts" => return None,
                _ => {}
            }
        }
        if proj.as_deref() != Some("laea") {
            return None;
        }
        let (a, inv_f) = match (r, a, b, rf, ellps.as_deref()) {
            (Some(r), ..) => (r, f64::INFINITY),
            (None, Some(a), Some(b), _, _) if b > 0.0 && a >= b => {
                (a, if a == b { f64::INFINITY } else { a / (a - b) })
            }
            (None, Some(a), None, Some(rf), _) => (a, rf),
            (None, None, None, None, Some("WGS84")) => (WGS84_A, WGS84_INV_F),
            _ => return None,
        };
        Self::new(a, inv_f, lat0?, lon0?, x0, y0)
    }

    fn new(a: f64, inv_f: f64, lat0: f64, lon0: f64, x0: f64, y0: f64) -> Option<Self> {
        if !(-90.0..=90.0).contains(&lat0) || !a.is_finite() || a <= 0.0 {
            return None;
        }
        let f = if inv_f.is_finite() { 1.0 / inv_f } else { 0.0 };
        let e = (2.0 * f - f * f).sqrt();
        let qp = q(e, 1.0);
        let rq = a * (qp / 2.0).sqrt();
        let phi1 = lat0.to_radians();
        let beta1 = (q(e, phi1.sin()) / qp).clamp(-1.0, 1.0).asin();
        let m1 = phi1.cos() / (1.0 - (e * phi1.sin()).powi(2)).sqrt();
        let d = if beta1.cos() < 1e-12 {
            1.0
        } else {
            a * m1 / (rq * beta1.cos())
        };
        Some(Self {
            a,
            e,
            lon0: lon0.to_radians(),
            x0,
            y0,
            qp,
            rq,
            d,
            sin_b1: beta1.sin(),
            cos_b1: beta1.cos(),
        })
    }

    /// Degrees to projected metres.
    pub fn forward(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        let phi = lat.to_radians();
        let dl = lon.to_radians() - self.lon0;
        let beta = (q(self.e, phi.sin()) / self.qp).clamp(-1.0, 1.0).asin();
        let denom = 1.0 + self.sin_b1 * beta.sin() + self.cos_b1 * beta.cos() * dl.cos();
        if denom <= 1e-12 {
            return None; // antipode of the centre
        }
        let b = self.rq * (2.0 / denom).sqrt();
        let x = b * self.d * beta.cos() * dl.sin();
        let y = (b / self.d) * (self.cos_b1 * beta.sin() - self.sin_b1 * beta.cos() * dl.cos());
        Some((x + self.x0, y + self.y0))
    }

    /// Projected metres to degrees (latitude, longitude).
    pub fn inverse(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = (x - self.x0, y - self.y0);
        let rho = ((x / self.d).powi(2) + (self.d * y).powi(2)).sqrt();
        if rho < 1e-9 {
            let beta = self.sin_b1.asin();
            return Some((
                authalic_to_geodetic(self.e, beta).to_degrees(),
                self.lon0.to_degrees(),
            ));
        }
        let s = rho / (2.0 * self.rq);
        if s > 1.0 {
            return None;
        }
        let ce = 2.0 * s.asin();
        let beta = (ce.cos() * self.sin_b1 + self.d * y * ce.sin() * self.cos_b1 / rho)
            .clamp(-1.0, 1.0)
            .asin();
        let lon = self.lon0
            + (x * ce.sin()).atan2(
                self.d * rho * self.cos_b1 * ce.cos()
                    - self.d * self.d * y * self.sin_b1 * ce.sin(),
            );
        let lon = (lon.to_degrees() + 540.0).rem_euclid(360.0) - 180.0;
        Some((authalic_to_geodetic(self.e, beta).to_degrees(), lon))
    }

    pub fn semi_major(&self) -> f64 {
        self.a
    }
}

/// Snyder eq. 3-12.
fn q(e: f64, sin_phi: f64) -> f64 {
    if e < 1e-12 {
        return 2.0 * sin_phi;
    }
    let es = e * sin_phi;
    (1.0 - e * e) * (sin_phi / (1.0 - es * es) - (1.0 / (2.0 * e)) * ((1.0 - es) / (1.0 + es)).ln())
}

/// Snyder eq. 3-18.
fn authalic_to_geodetic(e: f64, beta: f64) -> f64 {
    let e2 = e * e;
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    beta + (e2 / 3.0 + 31.0 * e4 / 180.0 + 517.0 * e6 / 5040.0) * (2.0 * beta).sin()
        + (23.0 * e4 / 360.0 + 251.0 * e6 / 3780.0) * (4.0 * beta).sin()
        + (761.0 * e6 / 45360.0) * (6.0 * beta).sin()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPERA: &str =
        "+proj=laea +lat_0=55.0 +lon_0=10.0 +x_0=1950000.0 +y_0=-2100000.0 +units=m +ellps=WGS84";

    /// Expected metres from PROJ 9.4.0 through pyproj 3.6.1:
    /// `Transformer.from_crs(OPERA, "EPSG:4326", always_xy=True)`, run in the
    /// cloud container on 2026-12-29. See rust/testdata/radar/opera/README.md.
    const PROJ_POINTS: &[(f64, f64, f64, f64)] = &[
        // lat, lon, x, y
        (55.0, 10.0, 1950000.0, -2100000.0),
        (52.3676, 4.9041, 1603159.515598, -2380452.027544),
        (48.8566, 2.3522, 1389240.635715, -2753205.952575),
        (59.3293, 18.0686, 2408491.066297, -1591229.678828),
        (40.4168, -3.7038, 785205.591346, -3608029.022709),
        (64.1466, -21.9426, 455113.624302, -722603.903080),
        (37.9838, 23.7275, 3161407.102864, -3871988.617265),
    ];

    #[test]
    fn matches_proj_both_ways() {
        let p = Laea::from_projdef(OPERA).unwrap();
        for &(lat, lon, x, y) in PROJ_POINTS {
            let (fx, fy) = p.forward(lat, lon).unwrap();
            assert!(
                (fx - x).abs() < 0.01 && (fy - y).abs() < 0.01,
                "{lat},{lon}: {fx},{fy}"
            );
            let (ilat, ilon) = p.inverse(x, y).unwrap();
            assert!(
                (ilat - lat).abs() < 1e-7 && (ilon - lon).abs() < 1e-7,
                "{ilat},{ilon}"
            );
        }
    }

    #[test]
    fn refuses_other_projections_and_shifts() {
        assert!(Laea::from_projdef("+proj=stere +lat_0=90 +lon_0=0 +ellps=WGS84").is_none());
        assert!(
            Laea::from_projdef("+proj=laea +lat_0=55 +lon_0=10 +ellps=WGS84 +towgs84=0,0,0")
                .is_none()
        );
        assert!(Laea::from_projdef("+proj=laea +lat_0=55 +lon_0=10").is_none());
        assert!(Laea::from_projdef("+proj=laea +lat_0=55 +lon_0=10 +ellps=intl").is_none());
        assert!(
            Laea::from_projdef("+proj=laea +lat_0=55 +lon_0=10 +ellps=WGS84 +units=km").is_none()
        );
    }

    #[test]
    fn sphere_round_trip() {
        let p = Laea::from_projdef("+proj=laea +lat_0=52 +lon_0=10 +R=6371000").unwrap();
        let (x, y) = p.forward(47.0, 3.0).unwrap();
        let (lat, lon) = p.inverse(x, y).unwrap();
        assert!((lat - 47.0).abs() < 1e-9 && (lon - 3.0).abs() < 1e-9);
    }
}
