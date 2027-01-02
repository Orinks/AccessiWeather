//! Exact-time GeoMet type and coverage maps, sampled at roughly 1 km.
//! A transparent type pixel has no classification. Only the numeric point
//! queries can establish zero rates, and only at the selected location.
use super::*;
use crate::radar::shared::{compass8, Units};
use std::io::Cursor;

const SIDE: usize = 41;
const MID: usize = SIDE / 2;
const CENTER: usize = MID * SIDE + MID;
const RADIUS: f64 = 20.;
const DY: f64 = 0.009;
type Pixel = [u8; 4];

fn invalid() -> Failure {
    Failure::Invalid("Environment Canada regional radar unavailable.".into())
}

fn image(bytes: &[u8]) -> Result<Vec<Pixel>, Failure> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits { bytes: 256 * 1024 });
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    let info = reader.info();
    if info.width != SIDE as u32
        || info.height != SIDE as u32
        || info.color_type != png::ColorType::Rgba
        || info.bit_depth != png::BitDepth::Eight
        || info.animation_control.is_some()
    {
        return Err(invalid());
    }
    let mut rgba = vec![0; SIDE * SIDE * 4];
    reader.next_frame(&mut rgba).map_err(|_| invalid())?;
    Ok(rgba.as_chunks::<4>().0.to_vec())
}

// SfcPrecipType_Dis. Only exact opaque colors confirmed by numeric
// GetFeatureInfo at mapped pixels on 2026-12-30. Never estimate a rate.
fn pixel(p: Pixel) -> Cell {
    match p {
        [155, 254, 155, 255] => classify(310.),
        [0, 204, 0, 255] => classify(320.),
        [0, 128, 0, 255] => classify(330.),
        [127, 224, 236, 255] => classify(110.),
        // 410 can be hail OR rain. Do not announce hail from this color.
        [255, 193, 7, 255] => Cell::Wet(PrecipKind::Precipitation, None),
        [_, _, _, 0] => Cell::Missing,
        _ => Cell::Unknown,
    }
}

fn dx(place: &Location) -> f64 {
    DY / place.latitude.to_radians().cos()
}

fn map(
    ctx: &ScanContext<'_>,
    place: &Location,
    at: DateTime<Utc>,
    layer: Layer,
    style: &str,
) -> Result<Vec<Pixel>, Failure> {
    let (x, y) = (place.longitude, place.latitude);
    let (w, h) = (dx(place) * 20.5, DY * 20.5);
    let url = format!(
        "{GEOMET}?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap\
        &LAYERS={}&STYLES={style}&CRS=CRS:84&BBOX={:.6},{:.6},{:.6},{:.6}\
        &WIDTH=41&HEIGHT=41&FORMAT=image/png&TRANSPARENT=TRUE&TIME={}",
        layer.coverage_id(),
        x - w,
        y - h,
        x + w,
        y + h,
        at.format("%Y-%m-%dT%H:%M:00Z")
    );
    image(&ctx.get(&url, 64 * 1024)?)
}

pub(super) fn scan(
    ctx: &ScanContext<'_>,
    place: &Location,
    at: DateTime<Utc>,
) -> Result<Report, Failure> {
    let point = match point::scan(ctx, place, at) {
        Err(Failure::Cancelled) => return Err(Failure::Cancelled),
        result => result,
    };
    let regional = || {
        let types = map(ctx, place, at, Layer::Type, "SfcPrecipType_Dis")?;
        let mask = map(
            ctx,
            place,
            at,
            Layer::TypeCoverage,
            "Radar-Coverage_BlueFill",
        )?;
        let base = match &point {
            Ok(report) => report.clone(),
            // A missing rate is not a reason to discard a valid type map.
            Err(_) => Report {
                source: source(),
                capabilities: capabilities(),
                scanned: at,
                freshness: freshness(at, ctx.clock, &capabilities())?,
                coverage: Coverage::Partial { covered: None },
                radius_km: 0.,
                echoes: vec![],
                notes: vec![],
            },
        };
        analyse(place, &base, &types, &mask)
    };
    let mut report = match regional() {
        Ok(report) => report,
        Err(Failure::Cancelled) => return Err(Failure::Cancelled),
        Err(_) => point?,
    };
    report.freshness = freshness(at, ctx.clock, &capabilities())?;
    Ok(report)
}

fn position(place: &Location, id: usize) -> (f64, f64) {
    let (x, y) = (place.longitude, place.latitude);
    let lat = y + (MID as f64 - (id / SIDE) as f64) * DY;
    let lon = x + ((id % SIDE) as f64 - MID as f64) * dx(place);
    (
        distance(y, x, lat, lon) * KM_PER_MILE,
        bearing(y, x, lat, lon),
    )
}

fn analyse(
    place: &Location,
    point: &Report,
    types: &[Pixel],
    mask: &[Pixel],
) -> Result<Report, Failure> {
    let mut cells = vec![None; SIDE * SIDE];
    let mut covered = 0;
    let mut total = 0;
    let mut unknown = false;
    let mut clipped = false;
    for i in 0..cells.len() {
        // Include the outer sample centers despite sub-kilometer projection differences.
        if position(place, i).0 > RADIUS + 0.1 {
            continue;
        }
        total += 1;
        // BlueFill has 50% opacity. Exclude outlines and antialiased boundaries.
        if mask[i] != [0, 0, 251, 128] {
            continue;
        }
        match pixel(types[i]) {
            Cell::Wet(kind, _) => {
                cells[i] = Some(kind);
                clipped |= position(place, i).0 >= RADIUS - 1.4;
            }
            Cell::Unknown => {
                unknown = true;
                continue;
            }
            _ => {}
        }
        covered += 1;
    }
    if covered == 0
        || (!matches!(point.coverage, Coverage::Partial { .. })
            && (mask[CENTER] == [0, 0, 251, 128]) != (point.coverage == Coverage::Full))
    {
        return Err(invalid());
    }
    if point.coverage == Coverage::Full
        && (cells[CENTER] != point.echoes.first().map(|e| e.kind)
            || pixel(types[CENTER]) == Cell::Unknown)
    {
        return Err(invalid());
    }
    let mut echoes = areas(place, cells);
    echoes.sort_by(|a, b| a.nearest_km.total_cmp(&b.nearest_km));
    let mut notes = vec![];
    let units = Units::for_place(place);
    if matches!(point.coverage, Coverage::Partial { .. }) {
        notes.push("The separate reading at the selected location is unavailable.".into());
    } else if point.coverage == Coverage::None {
        notes.push("No coverage at the selected location.".into());
    } else if let Some(e) = point.echoes.first() {
        if let Some(rate) = &e.rate {
            let intensity = e.intensity.map(|i| i.word()).unwrap_or("");
            notes.push(format!(
                "At the location, {} {}, estimated rate {}.",
                intensity.to_lowercase(),
                e.kind.name().to_lowercase(),
                rate.phrase()
            ));
        }
    } else {
        notes.push("No precipitation detected at the selected location.".into());
    }
    if let Some(e) = echoes.first() {
        if e.points > 1 {
            let mut sectors = [0.0_f64; 4];
            let mut far = (0., 0.);
            for &id in &e.footprint {
                let p = position(place, id as usize);
                let sector = ((p.1 + 22.5) / 45.) as usize % 8;
                if sector.is_multiple_of(2) {
                    sectors[sector / 2] = sectors[sector / 2].max(p.0);
                }
                if p.0 > far.0 {
                    far = p;
                }
            }
            let area = if e.points >= 100 {
                (e.points + 5) / 10 * 10
            } else {
                e.points
            };
            let extent = if sectors.iter().all(|km| *km >= RADIUS - 0.5) && e.nearest_km == 0. {
                "the northern, eastern, southern and western edges of the map".to_string()
            } else if e.nearest_km == 0. && sectors.iter().any(|d| *d > 0.) {
                ["north", "east", "south", "west"]
                    .iter()
                    .zip(sectors)
                    .filter(|(_, km)| *km > 0.)
                    .map(|(dir, km)| format!("{} {dir}", units.distance(km)))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                format!("{} {}", units.distance(far.0), compass8(far.1))
            };
            notes.push(format!("The nearest patch covers roughly {area} square kilometers on the map. It reaches {extent}."));
        }
        if clipped {
            notes.push("Precipitation near the map edge may extend farther.".into());
        }
    }
    if unknown {
        notes.push("Some map colors could not be identified.".into());
    }
    notes.push("Movement is unknown.".into());
    let mut report = point.clone();
    report.source.id = "eccc-wms-region";
    report.capabilities.rate = false;
    report.radius_km = RADIUS;
    report.coverage = if covered == total {
        Coverage::Full
    } else {
        Coverage::Partial { covered: None }
    };
    report.echoes = echoes;
    report.notes = notes;
    Ok(report)
}

// Eight-connected components. Each id is a stable row-major map pixel for
// this location. Exclude uncovered pixels before connecting or counting.
fn areas(place: &Location, mut cells: Vec<Option<PrecipKind>>) -> Vec<Echo> {
    let mut result = vec![];
    for start in 0..cells.len() {
        let Some(kind) = cells[start].take() else {
            continue;
        };
        let mut stack = vec![start];
        let mut footprint = vec![];
        let mut near = (f64::INFINITY, 0.);
        let mut far: f64 = 0.;
        while let Some(id) = stack.pop() {
            footprint.push(id as u32);
            let p = position(place, id);
            if p.0 < near.0 {
                near = p;
            }
            far = far.max(p.0);
            let (x, y) = (id % SIDE, id / SIDE);
            for row in y.saturating_sub(1)..=(y + 1).min(SIDE - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(SIDE - 1) {
                    let j = row * SIDE + col;
                    if cells[j] == Some(kind) {
                        cells[j] = None;
                        stack.push(j);
                    }
                }
            }
        }
        footprint.sort_unstable();
        result.push(Echo {
            kind,
            nearest_km: near.0,
            bearing_deg: near.1,
            farthest_km: far,
            points: footprint.len(),
            footprint,
            landmark: None,
            rate: None,
            quality: None,
            intensity: None,
            max_dbz: None,
            motion: None,
            radial: None,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radar::shared::describe;
    fn dry() -> Report {
        Report {
            source: source(),
            capabilities: capabilities(),
            scanned: Utc::now(),
            freshness: Freshness::Archived,
            coverage: Coverage::Full,
            radius_km: 0.,
            echoes: vec![],
            notes: vec![],
        }
    }

    #[test]
    fn rejects_non_map_responses_and_unverified_colors() {
        assert!(image(b"<ServiceException/>").is_err());
        assert_eq!(pixel([0, 204, 0, 254]), Cell::Unknown);
        assert_eq!(pixel([0, 204, 1, 255]), Cell::Unknown);
        assert_eq!(pixel([0, 0, 0, 0]), Cell::Missing);
        assert_eq!(
            pixel([255, 193, 7, 255]),
            Cell::Wet(PrecipKind::Precipitation, None)
        );
    }

    #[test]
    fn incomplete_mask_excludes_echoes_and_unknown_colors_are_not_dry() {
        let p = Location::new("Test", 44.74, -63.23);
        let mut types = vec![[0; 4]; SIDE * SIDE];
        let mut mask = vec![[0, 0, 251, 128]; SIDE * SIDE];
        types[CENTER + 4] = [0, 204, 0, 255];
        mask[CENTER + 4] = [0; 4];
        types[CENTER - 1] = [23, 41, 52, 255];
        let r = analyse(&p, &dry(), &types, &mask).unwrap();
        assert!(r.echoes.is_empty() && matches!(r.coverage, Coverage::Partial { .. }));
        let summary = describe(&r, &p, Units::Metric, false);
        assert!(summary.contains("incomplete") && summary.contains("could not be identified"));
        assert!(!summary.contains("No precipitation detected within"));
        types[CENTER] = [0, 204, 0, 255];
        assert!(analyse(&p, &dry(), &types, &mask).is_err());
    }

    #[test]
    fn missing_point_never_becomes_a_dry_reading() {
        let p = Location::new("Test", 44.74, -63.23);
        let mut point = dry();
        point.coverage = Coverage::Partial { covered: None };
        let mut types = vec![[0; 4]; SIDE * SIDE];
        let mask = vec![[0, 0, 251, 128]; SIDE * SIDE];
        types[CENTER - 4] = [0, 204, 0, 255];
        let r = analyse(&p, &point, &types, &mask).unwrap();
        let text = describe(&r, &p, Units::Metric, false);
        assert!(text.contains("4 kilometers west") && text.contains("unavailable"));
        assert!(!text.contains("No precipitation detected"));
    }

    #[test]
    fn north_is_up_and_distances_are_kilometers() {
        let place = Location::new("Test", 44.74, -63.23);
        let (km, deg) = position(&place, CENTER - 5 * SIDE - 11);
        assert!((km - 12.08).abs() < 0.05 && (deg - 294.5).abs() < 0.2);
        let mut cells = vec![None; SIDE * SIDE];
        for i in [CENTER - 5 * SIDE - 11, CENTER - 5 * SIDE - 12, CENTER + 6] {
            cells[i] = Some(PrecipKind::Rain);
        }
        let groups = areas(&place, cells);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].points, 2);
        assert!(groups
            .iter()
            .all(|g| g.rate.is_none() && g.motion.is_none()));
    }

    #[test]
    fn covered_dry_point_and_nearby_rain_remain_distinct() {
        let p = Location::new("Test", 44.74, -63.23);
        let mut types = vec![[0; 4]; SIDE * SIDE];
        let mask = vec![[0, 0, 251, 128]; SIDE * SIDE];
        types[CENTER + 4..=CENTER + 8].fill([0, 204, 0, 255]);
        let report = analyse(&p, &dry(), &types, &mask).unwrap();
        let text = describe(&report, &p, Units::Metric, false);
        println!("{text}");
        assert!(text.contains("No precipitation detected at the selected location."));
        assert!(text.contains("Rain") && text.contains("Movement is unknown."));
        assert_eq!(report.echoes.len(), 1);
        assert!(report.echoes[0].motion.is_none());
    }
}
