#!/usr/bin/env python3
"""Draws pages.png, the picture in README.md, and writes what it shows below it.

Usage: pages.py [--check | --update] [MINI_DISPLAY]

Both are made here and never by hand. With --check, this only tells whether they
are what it would make; "cargo test" does that. With --update, as in the hook of
each commit, it makes them only if they are not, and fails then. Without MINI_DISPLAY, it is
built. A font with Japanese characters has to be installed to draw.
"""
import hashlib
import json
import os
import pathlib
import re
import struct
import subprocess
import sys
import tempfile
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))
from test_render import read_png  # noqa: E402

PICTURE, README = ROOT / "docs/pages.png", ROOT / "README.md"
HOSTAPD = "/etc/hostapd/hostapd.conf"
ACCESS_POINT = "ssid=Example\nwpa=2\nwpa_passphrase=example password\n"
TIME = "17:36"  # the same whenever this runs
BACKGROUND = bytes.fromhex("7f868d")
GAP = 16
# Rounding can differ between processors and compilers.
TOLERANCE = 8


def example(name):
    return (ROOT / "docs/examples" / name).read_text()


def wifi():
    """The first page of the example, with what its command makes of an access point."""
    text = example("wifi-qr.ini")
    page = re.search(r"^\[page\.wifi\]\n(?:.+\n)+", text, re.M)[0]
    command = re.search(r"^command = (.*)$", text, re.M)[1]
    with tempfile.NamedTemporaryFile("w") as settings:
        settings.write(ACCESS_POINT)
        settings.flush()
        assert command.count(HOSTAPD) == 1, command
        command = command.replace(HOSTAPD, settings.name)
        network, = json.loads(subprocess.check_output(["/bin/sh", "-c", command]))
    for name, value in network.items():
        assert f"{{wifi.join.0.{name}}}" in page, name
        page = page.replace(f"{{wifi.join.0.{name}}}", value)
    return page


def pages():
    """What each picture is called, its page, width, power as after --demo=, and settings. Most
    machines have no battery; the others show what it can look like."""
    number = f"[ui]\nstatus_left = {TIME}\nstatus_right = {{battery.number}}\n"
    return {"Above": [
        ("overview", "overview", 240, "none", ""),
        ("a charging battery with a header as on phones", "power", 240, "charging", number),
        ("a QR code for the Wi-Fi", "wifi", 240, "none", wifi()),
        ("network", "network", 480, "none", ""),
    ], "Below": [
        ("the theme light with a low battery", "overview", 240, "low",
         "[ui]\ntheme = light\n"),
        ("the theme contrast on external power", "power", 240, "plugged",
         "[ui]\ntheme = contrast\n"),
        (JAPANESE, "system", 240, "none", "[ui]\nlanguage = ja\n"),
        ("the traffic of today and this month", "traffic", 480, "none", example("traffic.ini")),
    ]}


JAPANESE = "Japanese"
HEIGHT = 320


def description():
    rows = (f"{row}: {', '.join(p[0] for p in pictures[:-1])}, and {pictures[-1][0]}."
            for row, pictures in pages().items())
    return f"![Pages with sample values. {' '.join(rows)}](docs/pages.png)"


def render(program, page, width, power, settings):
    """The rows of one page."""
    with tempfile.TemporaryDirectory() as tmp:
        config = pathlib.Path(tmp) / "config.ini"
        config.write_text("")
        drop_ins = pathlib.Path(tmp) / "conf.d"
        drop_ins.mkdir()
        # The usual header, with a clock that stands still.
        defaults = (ROOT / "data/default.ini").read_text()
        header = re.search(r"^status_right = .*$", defaults, re.M)[0]
        assert "{time:%H:%M}" in header, header
        (drop_ins / "a.ini").write_text(f"[ui]\n{header.replace('{time:%H:%M}', TIME)}\n")
        (drop_ins / "b.ini").write_text(settings)
        run = subprocess.run(
            [*program, "--data", ROOT / "data", "--board", "none", "--config", config,
             f"--demo={power}", "--render", page, "--size", f"{width}x{HEIGHT}", "--format", "ppm"],
            capture_output=True, cwd=ROOT, env={**os.environ, "LC_ALL": "C.UTF-8"})
    start = f"P6\n{width} {HEIGHT}\n255\n".encode()
    assert run.returncode == 0 and run.stdout.startswith(start), run.stderr.decode()
    data = run.stdout[len(start):]
    return [data[y * width * 3:(y + 1) * width * 3] for y in range(HEIGHT)]


def compose(program):
    """All pictures as rows of pixels, and where the one is that depends on installed fonts."""
    rows, japanese = [], None
    half = GAP // 2
    for pictures in pages().values():
        drawn = [render(program, *picture[1:]) for picture in pictures]
        x = half
        for name, _, width, *_ in pictures:
            if name == JAPANESE:
                japanese = (x, len(rows) + half, width)
            x += width + GAP
        between, side = BACKGROUND * GAP, BACKGROUND * half
        lines = [side + between.join(parts) + side for parts in zip(*drawn)]
        empty = [BACKGROUND * (len(lines[0]) // 3)] * half
        rows += empty + lines + empty
    return rows, japanese


def font():
    """A note in the picture of the installed font for Japanese. Where it is the same, that page
    has to be the same too."""
    try:
        file = subprocess.check_output(["fc-match", "-f", "%{file}", ":lang=ja"], text=True)
        return b"Comment\0Japanese font " + hashlib.sha256(
            pathlib.Path(file).read_bytes()).hexdigest().encode()
    except (OSError, subprocess.CalledProcessError):
        return None


def write_png(path, rows):
    def chunk(kind, data):
        crc = zlib.crc32(kind + data)
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)
    size = struct.pack(">IIBBBBB", len(rows[0]) // 3, len(rows), 8, 2, 0, 0, 0)
    data = zlib.compress(b"".join(b"\0" + row for row in rows), 9)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", size)
                     + (chunk(b"tEXt", note) if (note := font()) else b"")
                     + chunk(b"IDAT", data) + chunk(b"IEND", b""))


def differences(rows, japanese):
    """How many pixels of pages.png are others, without those of the Japanese page if it was
    drawn with another font than this machine has."""
    width, height, old = read_png(PICTURE)
    # That of another program can have fewer bytes for each pixel, or filters.
    if (width, height) != (len(rows[0]) // 3, len(rows)) or len(old[-1]) != len(rows[0]):
        return "all"
    left, top, wide = japanese
    note = font()
    leave_out = not note or note not in PICTURE.read_bytes()
    count = 0
    for y, (a, b) in enumerate(zip(rows, old)):
        a, b = bytearray(a), bytearray(b)
        if leave_out and top <= y < top + HEIGHT:
            a[left * 3:(left + wide) * 3] = b[left * 3:(left + wide) * 3] = b""
        if a != b:
            count += sum(max(abs(p - q) for p, q in zip(a[x:x + 3], b[x:x + 3])) > TOLERANCE
                         for x in range(0, len(a), 3))
    return count


def main():
    args = sys.argv[1:]
    check, update = "--check" in args, "--update" in args
    program = [a for a in args if not a.startswith("--")]
    program = program or ["cargo", "run", "--quiet", "--locked", "--"]
    rows, japanese = compose(program)
    text = README.read_text()
    new, found = re.subn(r"^!\[[^\]]*\]\(docs/pages\.png\)$", lambda _: description(), text,
                         flags=re.M)
    assert found == 1, "README.md has no line for docs/pages.png"
    wrong = []
    if (check or update) and (changed := differences(rows, japanese)):
        wrong.append(f"docs/pages.png is not what the program draws ({changed} pixels)")
    if (check or update) and new != text:
        wrong.append("README.md does not describe docs/pages.png")
    if wrong or not (check or update):
        if not check:
            write_png(PICTURE, rows)
            README.write_text(new)
    if wrong:
        todo = "Run docs/pages.py, look" if check else "They are made again. Look"
        sys.exit("\n".join(wrong) + f"\n{todo} at the picture, and commit both.")


if __name__ == "__main__":
    main()
