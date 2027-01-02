# Surface precipitation test data

The compressed GRIB2 file is a US government NOAA/NSSL MRMS CONUS surface precipitation type grid from 2026-11-28 18:44 UTC. It is public NOAA data, used only in tests.

- [NOAA open data registry](https://registry.opendata.aws/noaa-mrms-pds/)
- [NOAA product and flag tables](https://www.nssl.noaa.gov/projects/mrms/operational/tables.php)
- [Archived copy used for the fixture](https://github.com/bgage72590/Skyline/blob/9054190f3d68f1987d841870b4a9e860a0562b33/Tests/SkylineCoreTests/Fixtures/PrecipType/MRMS_PrecipFlag_00.00_20261128-184400.grib2.gz)
- SHA-256 `5d3f7e2ce58f4c151f694cddd3b0e5af3718c4753487b4f9777445710fced4ec`

The Wyoming and Michigan pixel centers used in the test were checked independently against the unpacked grayscale field. Pixel values 6 and 4 correspond to snow and warm stratiform rain after applying the reference value of -3.

The second NOAA US government fixture is a separate MRMS radar precipitation rate grid at 2025-06-01 00:58 UTC. It was [archived here](https://github.com/Ryuma-sudo/precipitation-nowcasting/blob/6bd4acb296fdb67d65e971f9486750d67f01d4e7/data/raw-data/MRMS_PrecipRate_00.00_20250601-005800.grib2.gz), SHA-256 `4b9a28b258bf665ec2d7a8114745a1933c50068759ee9ac56a49d0ff6658ccc8`. The native 16-bit grayscale sample at zero-based column 2389, row 1674 is 300. The reference value -30 and decimal scale 1 give 27.0 millimeters per hour. This scan is intentionally from a different date to check timestamp mismatch handling. The positive pairing test supplies a synthetic rain classification with the rate grid's timestamp.

## Archived scans for the November 28 replay

`archive-20261128/` holds the NOAA MRMS scans that go with the 18:44 UTC flag grid above, downloaded unchanged from the [NOAA Open Data Dissemination bucket](https://registry.opendata.aws/noaa-mrms-pds/) (`https://noaa-mrms-pds.s3.amazonaws.com/CONUS/<product>_00.00/20261128/<file>`). The 18:44 flag grid in this folder's parent is byte-identical to the bucket's copy.

| File | SHA-256 |
|------|---------|
| MRMS_PrecipFlag_00.00_20261128-181400.grib2.gz | 1ba8ef3dd4f861b297cb1d01a1112687d0c5692f75ea224ac989970983dc1133 |
| MRMS_PrecipFlag_00.00_20261128-183600.grib2.gz | b7db5df919898be6b66fbc2bd8ca1876848e08bb73b9ba333c1d8157e1286554 |
| MRMS_PrecipFlag_00.00_20261128-184000.grib2.gz | 96f2b989c042d0e4c514563a5635b0c3ebb21a8c82cce7818c3a3f228e5f68c4 |
| MRMS_PrecipRate_00.00_20261128-184400.grib2.gz | 34836137ba76146fd32a220929cc4696ce7f2dc0be0ac45dde3917dc9feee91a |

The rate grid has the same timestamp as the flag grid, so the replay's rates are real, not paired across dates. The earlier flag grids are the exact 30, 8 and 4 minute priors the app requests for comparison and motion.

## Location references

`crates/aw-providers/src/radar/us-places-2024.json.gz` includes all 32,333 place records from the public-domain [US Census Bureau 2024 Gazetteer](https://www.census.gov/geographies/reference-files/time-series/geo/gazetteer-files.html), including places that share a name and state. Interior points are rounded to three decimals and do not describe city limits.

Download and extract the [national place file](https://www2.census.gov/geo/docs/maps-data/data/gazetteer/2024_Gazetteer/2024_Gaz_place_national.zip) or use the [archived Census text file](https://github.com/mrinaalr/CaseLinker/blob/710c9bcebf16661fab26a1e952fcc6fe49351894/data/gazetteer/2024_Gaz_place_national.txt). The generator checks the uncompressed SHA-256, `ba197a3c0cef828d47981ed7435d820d040d3199bf39a719cd9b11412c59afa6`.

From `rust/`, run `cargo xtask radar-places /path/to/2024_Gaz_place_national.txt` and then `cargo test --workspace radar`. The generator removes at most one exact suffix from `NAME` when the Census legal/statistical area description (`LSAD`) calls for it. For example, `Kansas City city` (25) becomes `Kansas City`. `Carson City` (00) stays unchanged.

At the Michigan point the 18:44 rate is 1.9 millimeters per hour and the radar quality index is 1.0. At the Wyoming point the quality index is 0.0, so the snow classification there is reported with a low-quality caveat. An independent eccodes 2.34.1 decode of the same objects gave the same values.

## Archived scans for the July 15 motion replay

`archive-20260715/` holds three NOAA MRMS PrecipFlag grids 4 minutes apart, downloaded unchanged from the same bucket (`CONUS/PrecipFlag_00.00/20260715/`). They give the tracker real consecutive scans for a compact rain area near 32.0 N, 86.0 W in Alabama.

| File | SHA-256 |
|------|---------|
| MRMS_PrecipFlag_00.00_20260715-205200.grib2.gz | 496de4a46700758f151b2b4e212e629f2d56e342ea288a2d2fb8ba12fd29f2c0 |
| MRMS_PrecipFlag_00.00_20260715-205600.grib2.gz | cafd99a889c84195a39460b871d611c21d8468514a0e4a4116ab460dc03765cf |
| MRMS_PrecipFlag_00.00_20260715-210000.grib2.gz | dc81ad36a920ee640bc0144927bf2ac857440413fb2d425c56ec7686ee083cd5 |

At 21:00 the app reports rain about 2 miles north-northwest, moving east-southeast at about 10 miles per hour, with the edge possibly passing near the point about 15 minutes after the scan. In the bucket's later scans, which aren't committed here, the nearest rain pixel was 2.9 km away at 21:00 and 1.5 km away from 21:08 to 21:20, just north of the point, and 2.2 km away at 21:24. The point itself stayed dry.

### Canadian places

`crates/aw-providers/src/radar/ca-places-naturalearth.json.gz` holds the 255 Canadian records (`adm0_a3` CAN) of the public-domain [Natural Earth](https://www.naturalearthdata.com/) 10m populated places, from `geojson/ne_10m_populated_places_simple.geojson` in nvkelso/natural-earth-vector at commit ca96624a56bd078437bca8184e78163e5039ad19 (SHA-256 `fd3fa867a320cbd5c5b6bb5bc550afeec2939fb2cef688e508007282a55ac42f`). Each record keeps `name`, `latitude` and `longitude` rounded to four decimals, grouped by `adm1name`. This is far sparser than the US file, so many Canadian echoes have no landmark. A denser source (Statistics Canada population centres or the Canadian Geographical Names Database) needs a host that is blocked from the build container.

To regenerate, run this with the GeoJSON path:

```python
import gzip, io, json, sys, collections
d = json.load(open(sys.argv[1]))
out = collections.defaultdict(list)
for f in d["features"]:
    p = f["properties"]
    if p.get("adm0_a3") == "CAN":
        out[p["adm1name"]].append([p["name"], round(p["latitude"], 4), round(p["longitude"], 4)])
for v in out.values():
    v.sort()
data = json.dumps({"places": dict(sorted(out.items()))}, ensure_ascii=False, separators=(",", ":")).encode()
buf = io.BytesIO()
with gzip.GzipFile(fileobj=buf, mode="wb", mtime=0) as g:
    g.write(data)
open("ca-places-naturalearth.json.gz", "wb").write(buf.getvalue())
```

### Environment Canada radar tests

The GeoTIFF decoder tests use synthetic grids from `geotiff::testing`. The application replay tests use archived MSC GeoMet WMS responses from **Environment and Climate Change Canada**, 2026-12-30 at 14:06 UTC. See the [radar composite product](https://open.canada.ca/data/en/dataset/37aecae5-7783-4274-b595-df02aa003ac3) and [GeoMet documentation](https://eccc-msc.github.io/open-data/en/msc-data/obs_radar/readme_radar_geomet/).

- [Point readings](../eccc-20261230T1406Z.json) and [the additional location east of Halifax](../eccc-region/east.json) contain GetFeatureInfo responses.
- [Regional images](../eccc-region/) pair each 41 by 41 pixel precipitation type map (suffix 2) with its matching coverage map (suffix 4). The replay keeps the two layers separate and does not infer a rate from map colors.
- [The replay tests](../../crates/aw-app/src/ui/eccc_replay.rs) check the requested layers and time. They do not fetch live weather.
