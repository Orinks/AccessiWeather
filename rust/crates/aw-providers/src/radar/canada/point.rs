//! GeoMet WMS GetFeatureInfo when WCS is disabled. Each response describes
//! one pixel only. Never infer surrounding conditions from it.
use super::*;

fn invalid() -> Failure {
    Failure::Invalid("Environment Canada radar point data unavailable.".into())
}

fn feature(body: &str, layer: &str) -> Result<bool, Failure> {
    let body = body.trim();
    if !body.starts_with("GetFeatureInfo results:") {
        return Err(invalid());
    }
    if body.trim_start_matches("GetFeatureInfo results:").trim() == "Search returned no results." {
        return Ok(false);
    }
    if body.contains(&format!("Layer '{layer}'")) && body.contains("Feature 0:") {
        return Ok(true);
    }
    Err(invalid())
}

// GeoMet can return a nearby feature outside the requested image. Check
// its actual cell center before using its value at the selected location.
fn local(body: &str, place: &Location) -> Result<bool, Failure> {
    let coordinate = |key: &str| {
        body.lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix(key)?
                    .strip_suffix('\'')?
                    .parse::<f64>()
                    .ok()
            })
            .filter(|x| x.is_finite())
            .ok_or_else(invalid)
    };
    let (x, y) = (coordinate("x = '")?, coordinate("y = '")?);
    if x.abs() > 180. || y.abs() > 90. {
        return Err(invalid());
    }
    Ok(distance(place.latitude, place.longitude, y, x) * KM_PER_MILE <= 1.)
}

fn value(body: &str) -> Result<f64, Failure> {
    body.lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("value_0 = '")?
                .strip_suffix('\'')?
                .parse::<f64>()
                .ok()
        })
        .filter(|x| x.is_finite() && *x >= 0.)
        .ok_or_else(invalid)
}

pub(super) fn scan(
    ctx: &ScanContext<'_>,
    place: &Location,
    at: DateTime<Utc>,
) -> Result<Report, Failure> {
    let (x, y) = (place.longitude, place.latitude);
    let query = |layer: &str| -> Result<Option<String>, Failure> {
        let url = format!(
            "{GEOMET}?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetFeatureInfo\
             &LAYERS={layer}&QUERY_LAYERS={layer}&CRS=CRS:84\
             &BBOX={:.6},{:.6},{:.6},{:.6}&WIDTH=11&HEIGHT=11&I=5&J=5\
             &STYLES=&FORMAT=image/png&INFO_FORMAT=text/plain&TIME={}",
            x - 0.05,
            y - 0.05,
            x + 0.05,
            y + 0.05,
            at.format("%Y-%m-%dT%H:%M:00Z")
        );
        let bytes = ctx.get(&url, 16384)?;
        let body = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        if !feature(body, layer)? {
            return Ok(None);
        }
        let numeric = [Layer::Type, Layer::Rain, Layer::Snow]
            .iter()
            .any(|l| l.coverage_id() == layer);
        if numeric && !local(body, place)? {
            return Ok(None);
        }
        Ok(Some(body.to_owned()))
    };
    // Coverage polygons and the numeric grids are separate layers. A missing
    // feature on the type layer alone does not establish dry conditions.
    let rain = query(Layer::RainCoverage.coverage_id())?.is_some();
    let snow = query("RADAR_COVERAGE_RSNO")?.is_some();
    let typed = query(Layer::TypeCoverage.coverage_id())?.is_some();
    let mut echoes = vec![];
    let coverage = if !rain && !snow && !typed {
        Coverage::None
    } else {
        if !(rain && snow && typed) {
            return Err(invalid());
        }
        let kind = query(Layer::Type.coverage_id())?
            .map(|s| value(&s))
            .transpose()?;
        let rate = |l: Layer| value(&query(l.coverage_id())?.ok_or_else(invalid)?);
        match kind {
            None | Some(0.) => {
                if rate(Layer::Rain)? != 0. || rate(Layer::Snow)? != 0. {
                    return Err(invalid());
                }
            }
            Some(code) => {
                let Cell::Wet(kind, intensity) = classify(code) else {
                    return Err(invalid());
                };
                if code.fract() != 0. {
                    return Err(invalid());
                }
                let measure = match kind {
                    PrecipKind::Rain => Some((Layer::Rain, RateMeasure::Rainfall)),
                    PrecipKind::Snow => Some((Layer::Snow, RateMeasure::SnowDepth)),
                    _ => None,
                };
                let rate = if let Some((layer, measure)) = measure {
                    let peak = rate(layer)?;
                    if peak == 0. {
                        return Err(invalid());
                    }
                    Some(Rate {
                        peak,
                        here: Some(peak),
                        measure,
                        complete: true,
                    })
                } else {
                    None
                };
                echoes.push(Echo {
                    kind,
                    intensity,
                    rate,
                    points: 1,
                    nearest_km: 0.,
                    bearing_deg: 0.,
                    farthest_km: 0.,
                    footprint: vec![],
                    landmark: None,
                    quality: None,
                    max_dbz: None,
                    motion: None,
                    radial: None,
                });
            }
        }
        Coverage::Full
    };
    Ok(Report {
        source: source(),
        capabilities: capabilities(),
        scanned: at,
        freshness: freshness(at, ctx.clock, &capabilities())?,
        coverage,
        radius_km: 0.,
        echoes,
        notes: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exceptions_and_malformed_values_are_not_dry() {
        assert!(feature(
            "<ServiceException>time outside valid hours</ServiceException>",
            "rain"
        )
        .is_err());
        assert!(feature("GetFeatureInfo results:\nLayer 'snow'\nFeature 0:", "rain").is_err());
        for bad in ["NaN", "inf", "-1", "", "0.0 mm"] {
            assert!(value(&format!("value_0 = '{bad}'")).is_err());
        }
    }
}
