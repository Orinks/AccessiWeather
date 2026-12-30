# OPERA test grids (synthetic)

Every `.h5` file here is **synthetic**. None of it is EUMETNET OPERA radar
data, live or archived. `make_synthetic.py` writes them with h5py (HDF5
2.0.0) and pyproj (PROJ 9.8.1).

They copy the layout of an OPERA NIMBUS RATE composite as documented by the
Open Radar Data service and ODIM H5 2.4: `/what` object `COMP`, `/where`
`projdef` LAEA (lat_0 55, lon_0 10, x_0 1950000, y_0 -2100000, WGS84) with
corner coordinates, 1900 x 2200 cells of 2 km, float32 data at
`/dataset1/data1/data` with `nodata` -9999000 and `undetect` -8888000.
`/what/source` says `SYNTHETIC TEST DATA - NOT REAL RADAR`.

- `synthetic-rate-2026122918{00,15,30}.h5`: one elliptical precipitation area
  (peak 8.3 mm/h) moving exactly 3 columns (6 km) east every 15 minutes, a
  2-cell speck below the minimum area, no coverage from 60 km east of
  Amsterdam and around Kyiv.
- `synthetic-jumpy-rate-2026122919{00,15,30}.h5`: the same area jumping 0, 9
  and 2 columns, so the two motion estimates disagree.

The LAEA test points in `laea.rs` come from pyproj 3.6.1 / PROJ 9.4.0.

## Real data check, 2026-12-30 UTC

The [EUMETNET OPERA](https://eumetnet.github.io/openradardata-documentation/1-ORD-API-overview/)
composites are [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
The following derived observations use unmodified ODIM H5 files from
`https://s3.r1.cloud.eumetsat.int/openradar-24h/2026/12/30/OPERA/COMP/`.
The bucket rotates. Save copies for a dated replay.

The listing from 00:00 through 03:15 contained 14 NIMBUS RATE slots, every
15 minutes. CIRRUS DBZH had five-minute slots. Both grids used float64,
unit gain, zero offset and the same sentinel values as the synthetic tests.
At Groningen (53.2204, 6.58), the 03:00 DBZH maximum composite showed
23.5 dBZ (row 2292, column 1721, 1 km) while RATE was undetect.
At 03:15 RATE showed 2.9 mm/h (row 1146, column 860, 2 km).
Madrid (40.402, -3.6853) was covered with no detection within 97 km.
Kyiv (50.4353, 30.5147) had no coverage. All indices are zero-based.

### Matched 03:00 UTC replay

At 44.25013943, -1.45447965 off France, DBZH was 11 dBZ (3221, 1035)
and RATE was undetect (1610, 517). Both total quality fields read 1.0.
There were no qualifying RATE areas within 97 km. The broadcast previously
said “No precipitation detected within 97 kilometers.” It now reports the
empty surface rate map and a possible echo with uncertain ground conditions.
Groningen had nearby RATE detections, so it never produced that empty report.

The DBZH maximum covers 02:50:01–03:00:00 UTC. RATE is instantaneous at
03:00. At Groningen their total quality values were 0.0 and 0.99 respectively.
These are raw quality indicators, not probabilities. The RATE sentinel was
undetect (-8888000), distinct from nodata (-9999000), numeric zero and a
positive value below the app's 0.1 mm/h reporting threshold. Neither product
establishes surface conditions or the cause of the discrepancy.

| File | SHA-256 |
| --- | --- |
| OPERA@20261230T0245@0@RATE.h5 | 8d3c6a25a49ecfda404359adb5de9cc0ebf4b994bbe982f3c9bf03c0d1e22fc5 |
| OPERA@20261230T0300@0@RATE.h5 | fe603e4868cf0935e05a2ff29941547a6e2a21a504a9e87090f5beb47dda3d2c |
| OPERA@20261230T0315@0@RATE.h5 | ab2ef453eca8430ce40561998795f295cffd248b64d80c2a1a4e87eb8ae58a04 |
| OPERA@20261230T0300@0@DBZH.h5 | 3cf4c0a188173cddd07112c5082e0824f26bc59950cd255fea4ed07811da7bc4 |

## European landmarks (real, public domain)

`crates/aw-providers/src/radar/opera/eu-places-naturalearth.json.gz` holds
the 967 records of Natural Earth 10m populated places (public domain) that
fall inside the OPERA CIRRUS grid, from
`geojson/ne_10m_populated_places_simple.geojson` in nvkelso/natural-earth-vector
at commit ca96624a56bd078437bca8184e78163e5039ad19 (SHA-256
`fd3fa867a320cbd5c5b6bb5bc550afeec2939fb2cef688e508007282a55ac42f`, the same
file the Canadian list uses). Each record keeps `name`, `latitude` and
`longitude` rounded to four decimals, grouped by `adm0name`. Selection: the
point projects into x 0..3,800 km, y -4,400..0 km of the LAEA grid. Same
script as the Canadian one, with that test in place of `adm0_a3 == "CAN"`
and `adm0name` as the group.
