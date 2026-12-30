# OPERA test grids (synthetic)

Every `.h5` file here is **synthetic**. None of it is EUMETNET OPERA radar
data, live or archived. `make_synthetic.py` writes them with h5py (HDF5
1.10.10) and pyproj (PROJ 9.4.0).

They copy the layout of an OPERA CIRRUS RATE composite as documented by the
Open Radar Data service and ODIM H5 2.4: `/what` object `COMP`, `/where`
`projdef` LAEA (lat_0 55, lon_0 10, x_0 1950000, y_0 -2100000, WGS84) with
corner coordinates, 1900 x 2200 cells of 2 km, float32 data at
`/dataset1/data1/data` with `nodata` -9999000 and `undetect` -8888000.
`/what/source` says `SYNTHETIC TEST DATA - NOT REAL RADAR`.

- `synthetic-rate-2026122918{00,10,20}.h5`: one elliptical precipitation area
  (peak 8.3 mm/h) moving exactly 3 columns (6 km) east every 10 minutes, a
  2-cell speck below the minimum area, no coverage from 60 km east of
  Amsterdam and around Kyiv.
- `synthetic-jumpy-rate-2026122919{00,10,20}.h5`: the same area jumping 0, 9
  and 2 columns, so the two motion estimates disagree.

The LAEA test points in `laea.rs` come from pyproj 3.6.1 / PROJ 9.4.0.

To check the real format once the hosts are reachable, fetch for example
`https://s3.r1.cloud.eumetsat.int/openradar-24h/YYYY/MM/DD/OPERA/COMP/OPERA@YYYYMMDDTHHMM@0@RATE.h5`
and compare its `/where` and `/dataset1/data1/what` with these files.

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
