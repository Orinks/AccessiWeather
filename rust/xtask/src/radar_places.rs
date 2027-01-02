//! Build the offline radar landmarks. See testdata/radar/README.md for provenance.
use crate::Result;
use flate2::{write::GzEncoder, Compression};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

const SHA256: &str = "ba197a3c0cef828d47981ed7435d820d040d3199bf39a719cd9b11412c59afa6";

// Remove one exact legal/statistical area description (LSAD) only. In particular,
// "Kansas City city" has LSAD 25, while "Carson City" has no suffix (LSAD 00).
fn place_name<'a>(name: &'a str, lsad: &str) -> &'a str {
    let suffix = match lsad {
        "21" => " borough",
        "25" => " city",
        "35" => " metro township",
        "37" => " municipality",
        "43" => " town",
        "47" => " village",
        "53" => " city and borough",
        "55" => " comunidad",
        "57" => " CDP",
        "62" => " zona urbana",
        "CG" => " consolidated government",
        "CN" => " corporation",
        "MG" => " metropolitan government",
        "UC" => " urban county",
        "UG" => " unified government",
        _ => return name,
    };
    name.strip_suffix(suffix).unwrap_or(name)
}

pub fn run(gazetteer: &Path) -> Result<()> {
    let text = fs::read_to_string(gazetteer)?;
    let hash = Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if hash != SHA256 {
        return Err(
            "Expected the unmodified 2024_Gaz_place_national.txt. See testdata/radar/README.md."
                .into(),
        );
    }
    let mut places = BTreeMap::<_, Vec<_>>::new();
    let coordinate =
        |s: &str| -> Result<f64> { Ok((s.trim().parse::<f64>()? * 1000.).round() / 1000.) };
    for row in text.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        let [state, _, _, name, lsad, _, _, _, _, _, lat, lon] = fields.as_slice() else {
            return Err("Unexpected Gazetteer columns".into());
        };
        // Several states have distinct places with identical names. Keep each point.
        places.entry(*state).or_default().push((
            place_name(name, lsad),
            coordinate(lat)?,
            coordinate(lon)?,
        ));
    }
    let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
    serde_json::to_writer(
        &mut gzip,
        &serde_json::json!({
            "source": "US Census Bureau Gazetteer Files 2024, Places (public domain)",
            "places": places,
        }),
    )?;
    fs::write(
        crate::rust_dir().join("crates/aw-providers/src/radar/us-places-2024.json.gz"),
        gzip.finish()?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matching_designators_are_removed_once() {
        for (name, code, expected) in [
            ("Traverse City city", "25", "Traverse City"),
            ("Carson City", "00", "Carson City"),
            ("White City metro township", "35", "White City"),
            ("Jewett City borough", "21", "Jewett City"),
            ("Juneau city and borough", "53", "Juneau"),
            ("Macon-Bibb County", "00", "Macon-Bibb County"),
            ("Kansas town", "25", "Kansas town"),
            ("Carson City", "25", "Carson City"),
        ] {
            assert_eq!(place_name(name, code), expected);
        }
    }
}
