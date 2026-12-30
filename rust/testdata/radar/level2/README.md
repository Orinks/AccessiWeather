# NEXRAD Level II test data

US government NOAA National Weather Service WSR-88D data, public domain,
from the NOAA Open Data Dissemination program's Level II buckets on AWS
([registry](https://registry.opendata.aws/noaa-nexrad/)), read over plain
HTTPS without credentials. Both files are subsets made of whole, byte-identical
LDM records: nothing inside a record was changed or re-compressed.

## KGRR20240508_000303_V06_doppler05.ar2 (archived)

- Source: `https://unidata-nexrad-level2.s3.amazonaws.com/2024/05/08/KGRR/KGRR20240508_000303_V06`
  (13,495,040 bytes, SHA-256 `aa31a8ec6e309ca8a358151c262e42a12aa0c4942dad30566716b3115e6e3911`).
- Kept, in file order: the 24-byte volume header and metadata record
  (bytes 0..2331); two records of elevation 1, the 0.5 degree surveillance
  cut with dual-polarization moments (bytes 2331..183531, azimuths 161 to 221,
  and 1085017..1410032, azimuths 101 to 161); and two records of elevation 2,
  the 0.5 degree Doppler cut of VCP 212 (bytes 1708583..1952753, azimuths 72
  to 192). 752,716 bytes, SHA-256
  `1613c5cbf0a32d5ff017ef4411b5c37f5831d61a7d034e4eeeaeb1e10b5adee1`.
- Battle Creek and Jackson, Michigan, both south-southeast to southeast of
  the radar, fall inside the kept azimuths.
- Grand Rapids, Michigan radar, scan 00:03:20 to 00:03:44 UTC on 8 May 2024,
  Nyquist velocity 25.6 m/s. Rain east and southeast of the radar.

## KGRR_431_20261229-235222_chunks.bin (captured live)

- Captured at 23:55 UTC on 29 December 2026 from the real-time chunk bucket,
  `https://unidata-nexrad-level2-chunks.s3.amazonaws.com/KGRR/431/`.
- Chunks `20261229-235222-001-S` to `-013-I`, concatenated in order
  (442,702 bytes, SHA-256
  `961218e2ce1bdda7a9a51bfc3df882357e67105885097328089ae7cc3bc62014`).
  Per-chunk SHA-256: 001-S `7c2bbf07…`, 002 `d23cdc3b…`, 003 `fe7edbb0…`,
  004 `ebc42b34…`, 005 `ff759d29…`, 006 `8c5c2409…`, 007 `78be35c0…`,
  008 `18af89f1…`, 009 `623284f9…`, 010 `db38dff5…`, 011 `89abb0b7…`,
  012 `903ed15a…`, 013 `fe0b16ee…`. Chunks 002 to 007 are the surveillance
  cut, 008 to 013 the Doppler cut. This is what the live path downloads.
- VCP 35 clear-air mode, 0.5 degree Doppler cut 23:53:35 to 23:53:55 UTC.
  No precipitation near Grand Rapids at the time.

## Radar site table

`crates/aw-providers/src/nexrad_level2/sites.csv` lists 157 WSR-88D radars
(CONUS, Alaska, Hawaii, Guam, Puerto Rico). Each latitude, longitude and
antenna height was read with this decoder from the VOL block of that radar's
own Level II volume of 29 December 2026 in the archive bucket, so it is the
position the radar reports about itself. TDWR (T***) and the two Korean sites
in the bucket are left out. Regenerate with the `level2_site` example.
