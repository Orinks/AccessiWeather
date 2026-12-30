# NEXRAD Level II test data

US government NOAA National Weather Service WSR-88D data, public domain,
from the NOAA Open Data Dissemination program's Level II buckets on AWS
([registry](https://registry.opendata.aws/noaa-nexrad/)), read over plain
HTTPS without credentials. Both files are subsets made of whole, byte-identical
LDM records: nothing inside a record was changed or re-compressed.

## KGRR20240508_000303_V06_doppler05.ar2 (archived)

- Source: `https://unidata-nexrad-level2.s3.amazonaws.com/2024/05/08/KGRR/KGRR20240508_000303_V06`
  (13,495,040 bytes, SHA-256 `aa31a8ec6e309ca8a358151c262e42a12aa0c4942dad30566716b3115e6e3911`).
- Kept: the 24-byte volume header and metadata record (bytes 0..2331) and the
  six records of elevation 2, the 0.5 degree Doppler cut of VCP 212
  (bytes 1410032..1952753). 545,052 bytes, SHA-256
  `016a6e6f31e4bb6fc6f8181297c99590996be65a574edf3a54d736b2dcc4dbec`.
- Grand Rapids, Michigan radar, scan 00:03:20 to 00:03:44 UTC on 8 May 2024,
  Nyquist velocity 25.6 m/s. Rain east and southeast of the radar.

## KGRR_431_20261229-235222_chunks.bin (captured live)

- Captured at 23:55 UTC on 29 December 2026 from the real-time chunk bucket,
  `https://unidata-nexrad-level2-chunks.s3.amazonaws.com/KGRR/431/`.
- Chunks `20261229-235222-001-S` and `-008-I` to `-013-I`, concatenated in
  that order (76,663 bytes, SHA-256
  `403cb6e584dfc300a42419348815262320a5f5397a712be1ce47dc1b5cb37e86`).
  Chunks 002 to 007 (the reflectivity-only surveillance cut) were left out.
  Per-chunk SHA-256: 001-S `7c2bbf07…`, 008 `18af89f1…`, 009 `623284f9…`,
  010 `db38dff5…`, 011 `89abb0b7…`, 012 `903ed15a…`, 013 `fe0b16ee…`.
- VCP 35 clear-air mode, 0.5 degree Doppler cut 23:53:35 to 23:53:55 UTC.
  No precipitation near Grand Rapids at the time.

## Radar site table

`crates/aw-providers/src/nexrad_level2/sites.csv` lists 157 WSR-88D radars
(CONUS, Alaska, Hawaii, Guam, Puerto Rico). Each latitude, longitude and
antenna height was read with this decoder from the VOL block of that radar's
own Level II volume of 29 December 2026 in the archive bucket, so it is the
position the radar reports about itself. TDWR (T***) and the two Korean sites
in the bucket are left out. Regenerate with the `level2_site` example.
