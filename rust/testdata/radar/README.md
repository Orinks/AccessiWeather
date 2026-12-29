# Surface precipitation test data

The compressed GRIB2 file is a US government NOAA/NSSL MRMS CONUS surface precipitation type grid from 2026-11-28 18:44 UTC. It is public NOAA data, used only in tests.

- [NOAA open data registry](https://registry.opendata.aws/noaa-mrms-pds/)
- [NOAA product and flag tables](https://www.nssl.noaa.gov/projects/mrms/operational/tables.php)
- [Archived copy used for the fixture](https://github.com/bgage72590/Skyline/blob/9054190f3d68f1987d841870b4a9e860a0562b33/Tests/SkylineCoreTests/Fixtures/PrecipType/MRMS_PrecipFlag_00.00_20261128-184400.grib2.gz)
- SHA-256 `5d3f7e2ce58f4c151f694cddd3b0e5af3718c4753487b4f9777445710fced4ec`

The Wyoming and Michigan pixel centers used in the test were checked independently against the unpacked grayscale field. Pixel values 6 and 4 correspond to snow and warm stratiform rain after applying the reference value of -3.

The second NOAA US government fixture is a separate MRMS radar precipitation rate grid at 2025-06-01 00:58 UTC. It was [archived here](https://github.com/Ryuma-sudo/precipitation-nowcasting/blob/6bd4acb296fdb67d65e971f9486750d67f01d4e7/data/raw-data/MRMS_PrecipRate_00.00_20250601-005800.grib2.gz), SHA-256 `4b9a28b258bf665ec2d7a8114745a1933c50068759ee9ac56a49d0ff6658ccc8`. The native 16-bit grayscale sample at zero-based column 2389, row 1674 is 300. The reference value -30 and decimal scale 1 give 27.0 millimeters per hour. This scan is intentionally from a different date to check timestamp mismatch handling. The positive pairing test supplies a synthetic rain classification with the rate grid's timestamp.

## Location references

`crates/aw-providers/src/radar/us-places-2024.json.gz` contains 32,057 public-domain US Census Bureau [2024 Gazetteer place references](https://www.census.gov/geographies/reference-files/time-series/geo/gazetteer-files.html). The [JSON snapshot](https://github.com/3rdGen-Labs/minisplit-designer/blob/af7eacebc6f7ae3a6626c4b268bffb612aeb4927/app/src/data/us-places.json) groups the names by state or territory and rounds internal points to three decimals. Its uncompressed SHA-256 is `d3cead1416522041837f3d3d5f79427c2258d38c5af64a1454f4974c5a6baad8`. Only gzip compression was applied here. Points are approximate references and do not describe city limits.
