"""Renders the default pages, and one with every kind of item, at one size and looks at the
pixels. The program itself reports text that is cut off; any message fails the test.

Usage: test_render.py MINI_DISPLAY DATA_DIR WIDTHxHEIGHT [TEXT_SCALE_PERCENT [LANGUAGE]]
"""
import pathlib
import struct
import subprocess
import sys
import tempfile
import zlib

EVERY_KIND = """[page.kinds]
item = big | {icon:down} | net.rx_rate
item = caption | Caption
item = text | Text that is long enough to need a second line
item = line
item = row | Row | {uptime}
item = bar | Bar | cpu.percent
item = chart | | net.tx_rate | 5
"""


def read_png(path):
    """Width, height and rows of a picture without filters. Only with what Python has, as the
    tests run wherever a package is built."""
    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    pos, idat = 8, b""
    while pos < len(data):
        size, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + size]
        crc, = struct.unpack(">I", data[pos + 8 + size:pos + 12 + size])
        assert crc == zlib.crc32(kind + body), f"bad CRC in {kind}"
        if kind == b"IHDR":
            w, h = struct.unpack(">II", body[:8])
        elif kind == b"IDAT":
            idat += body
        pos += 12 + size
    raw = zlib.decompress(idat)
    row = w * 3 + 1
    return w, h, [raw[y * row + 1:(y + 1) * row] for y in range(h)]


def main():
    exe, data, size, *more = sys.argv[1:]
    want = tuple(map(int, size.split("x")))
    with tempfile.TemporaryDirectory() as tmp, tempfile.NamedTemporaryFile("w") as config:
        config.write(EVERY_KIND)
        config.write("[ui]\n")
        config.writelines(f"{key} = {value}\n" for key, value in zip(("scale", "language"), more))
        config.flush()
        run = subprocess.run(
            [exe, "--data", data, "--board", "none", "--config", config.name,
             "--demo", "--size", size, "--screenshot", tmp],
            capture_output=True, text=True, timeout=30)
        assert run.returncode == 0, run.stderr
        assert not run.stderr, f"unexpected messages: {run.stderr}"
        shots = sorted(pathlib.Path(tmp).iterdir(), key=lambda p: int(p.name.split("-")[0]))
        names = {p.stem.split("-", 1)[1] for p in shots}
        assert names == {"overview", "network", "power", "system", "kinds"}, names
        images = []
        for shot in shots:
            w, h, rows = read_png(shot)
            assert (w, h) == want, (w, h)
            lit = sum(1 for r in rows for x in range(0, len(r), 3) if max(r[x:x + 3]) > 40)
            assert lit > w * h * 0.01, f"{shot.name} is nearly blank"
            images.append(b"".join(rows))
        assert len(set(images)) == len(images), "two pages look the same"
        print(f"{size}: {len(shots)} pages")


if __name__ == "__main__":
    main()
