# Surface precipitation test data

The compressed GRIB2 file is a US government NOAA/NSSL MRMS CONUS surface precipitation type grid from 2026-11-28 18:44 UTC. It is public NOAA data, used only in tests.

- [NOAA open data registry](https://registry.opendata.aws/noaa-mrms-pds/)
- [NOAA product and flag tables](https://www.nssl.noaa.gov/projects/mrms/operational/tables.php)
- [Archived copy used for the fixture](https://github.com/bgage72590/Skyline/blob/9054190f3d68f1987d841870b4a9e860a0562b33/Tests/SkylineCoreTests/Fixtures/PrecipType/MRMS_PrecipFlag_00.00_20261128-184400.grib2.gz)
- SHA-256 `5d3f7e2ce58f4c151f694cddd3b0e5af3718c4753487b4f9777445710fced4ec`

The Wyoming and Michigan pixel centers used in the test were checked independently against the unpacked grayscale field. Pixel values 6 and 4 correspond to snow and warm stratiform rain after applying the reference value of -3.
