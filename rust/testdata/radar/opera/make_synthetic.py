"""Write SYNTHETIC OPERA-style ODIM HDF5 composites for decoder tests.

Nothing here is real radar data. The layout (groups, attribute names, float32
data with nodata -9999000 and undetect -8888000, LAEA 2 km grid of 1900 x 2200)
follows the ODIM H5 2.4 conventions and what OPERA documents for CIRRUS RATE
composites. Values are invented: one elliptical precipitation area that moves
exactly 3 grid columns east every 10 minutes, and a block with no coverage.

Run with python3 + h5py + pyproj (HDF5 1.10.10, PROJ 9.4 when generated):
    python3 make_synthetic.py
"""
import numpy as np, h5py
from pyproj import Transformer

PROJDEF = "+proj=laea +lat_0=55.0 +lon_0=10.0 +x_0=1950000.0 +y_0=-2100000.0 +units=m +ellps=WGS84"
XSIZE, YSIZE, SCALE = 1900, 2200, 2000.0
NODATA, UNDETECT = -9999000.0, -8888000.0
inv = Transformer.from_crs(PROJDEF, "EPSG:4326", always_xy=True)
fwd = Transformer.from_crs("EPSG:4326", PROJDEF, always_xy=True)

def corner(x, y):
    lon, lat = inv.transform(x, y)
    return lat, lon

def cell_of(lat, lon):
    x, y = fwd.transform(lon, lat)
    return int(-y // SCALE), int(x // SCALE)

def grid(minutes, jitter=None):
    a = np.full((YSIZE, XSIZE), UNDETECT, dtype=np.float32)
    # No radar coverage east of the place used for the "partial" test and
    # over a block around Kyiv for the "none" test.
    r, c = cell_of(52.37, 4.90)
    a[:, c + 30 : c + 200] = NODATA          # starts 60 km east of Amsterdam
    kr, kc = cell_of(50.45, 30.52)
    a[kr - 150 : kr + 150, kc - 150 : kc + 150] = NODATA
    # Moving area: starts 24 cells (48 km) west and 4 cells south of Amsterdam.
    shift = 3 * (minutes // 10)
    if jitter is not None:
        shift = jitter
    cr, cc = r + 4, c - 24 + shift
    yy, xx = np.ogrid[:YSIZE, :XSIZE]
    d = ((yy - cr) / 6.0) ** 2 + ((xx - cc) / 4.0) ** 2
    blob = d <= 1.0
    a[blob] = (8.0 * (1.0 - d[blob]) + 0.3).astype(np.float32)
    # A tiny 2-cell speck far north-west, below the minimum area.
    a[r - 30, c - 30 : c - 28] = 0.5
    return a

def write(path, when, data):
    with h5py.File(path, "w") as f:
        f.attrs["Conventions"] = np.bytes_("ODIM_H5/V2_4")
        w = f.create_group("what")
        w.attrs["object"] = np.bytes_("COMP")
        w.attrs["version"] = np.bytes_("H5rad 2.4")
        w.attrs["date"] = np.bytes_(when[:8])
        w.attrs["time"] = np.bytes_(when[8:] + "00")
        w.attrs["source"] = np.bytes_("ORG:247,CMT:SYNTHETIC TEST DATA - NOT REAL RADAR")
        g = f.create_group("where")
        g.attrs["projdef"] = np.bytes_(PROJDEF)
        g.attrs["xsize"] = np.int64(XSIZE)
        g.attrs["ysize"] = np.int64(YSIZE)
        g.attrs["xscale"] = SCALE
        g.attrs["yscale"] = SCALE
        for name, x, y in [("UL", 0, 0), ("UR", XSIZE * SCALE, 0),
                           ("LL", 0, -YSIZE * SCALE), ("LR", XSIZE * SCALE, -YSIZE * SCALE)]:
            lat, lon = corner(x, y)
            g.attrs[name + "_lat"] = lat
            g.attrs[name + "_lon"] = lon
        ds = f.create_group("dataset1")
        dw = ds.create_group("what")
        dw.attrs["product"] = np.bytes_("COMP")
        for k, v in [("startdate", when[:8]), ("starttime", when[8:] + "00"),
                     ("enddate", when[:8]), ("endtime", when[8:] + "00")]:
            dw.attrs[k] = np.bytes_(v)
        d1 = ds.create_group("data1")
        d1.create_dataset("data", data=data, chunks=(200, 200), compression="gzip", compression_opts=6)
        q = d1.create_group("what")
        q.attrs["quantity"] = np.bytes_("RATE")
        q.attrs["gain"] = 1.0
        q.attrs["offset"] = 0.0
        q.attrs["nodata"] = NODATA
        q.attrs["undetect"] = UNDETECT

for minutes, stamp in [(0, "202612291800"), (10, "202612291810"), (20, "202612291820")]:
    write(f"synthetic-rate-{stamp}.h5", stamp, grid(minutes))
# Disagreeing scans: the area jumps back and forth, so no motion is justified.
for stamp, j in [("202612291900", 0), ("202612291910", 9), ("202612291920", 2)]:
    write(f"synthetic-jumpy-rate-{stamp}.h5", stamp, grid(0, jitter=j))
