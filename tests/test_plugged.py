"""On external power the battery icon turns green, and nothing else changes.

Usage: test_plugged.py MINI_DISPLAY DATA_DIR
"""
import pathlib
import subprocess
import sys
import tempfile

from test_render import read_png

CLOCK = "status_left = clock"  # the same in both pictures
RIGHT = "status_right = #1 {net.type} {battery.icon} {battery.percent}"


def render(exe, data, demo):
    with tempfile.TemporaryDirectory() as tmp, tempfile.NamedTemporaryFile("w") as config:
        config.write(f"[ui]\n{CLOCK}\n{RIGHT}\n")
        config.flush()
        run = subprocess.run(
            [exe, "--data", data, "--board", "none", "--config", config.name, demo,
             "--size", "320x240", "--screenshot", tmp],
            capture_output=True, text=True, timeout=30)
        assert run.returncode == 0 and not run.stderr, run.stderr
        w, _, rows = read_png(pathlib.Path(tmp) / "1-overview.png")
        return [[tuple(r[x * 3:x * 3 + 3]) for x in range(w)] for r in rows]


def main():
    battery, plugged = (render(*sys.argv[1:], demo) for demo in ("--demo", "--demo=plugged"))
    changed = [(x, y) for y, row in enumerate(plugged) for x, p in enumerate(row)
               if p != battery[y][x]]
    assert changed, "the icon looks the same on external power"
    assert all(plugged[y][x][1] >= max(plugged[y][x]) for x, y in changed), "not green"
    xs, ys = zip(*changed)
    size = max(xs) - min(xs) + 1, max(ys) - min(ys) + 1
    assert size[0] < 40 and size[1] < 30, f"more than the icon changed: {size}"
    print(f"{len(changed)} pixels turned green")


main()
