"""A board's package installs a profile; the pages then have its panel's size.

Usage: test_board.py MINI_DISPLAY DATA_DIR
"""
import pathlib
import subprocess
import sys
import tempfile

from test_render import read_png

PROFILE = """[display]
driver = spi
device = /dev/spidev0.0
dc = gpiochip0:24
width = 240
height = 135
offset_x = 40
mirror_x = yes
safe_area = 2 4 2 4
"""


def main():
    exe, source = sys.argv[1], pathlib.Path(sys.argv[2]).resolve()
    with tempfile.TemporaryDirectory() as tmp:
        data = pathlib.Path(tmp) / "data"
        (data / "boards").mkdir(parents=True)
        (data / "boards" / "vendor,board.ini").write_text(PROFILE)
        (data / "default.ini").symlink_to(source / "default.ini")
        (data / "fonts").symlink_to(source / "fonts")

        def run(*args):
            return subprocess.run([exe, "--data", data, "--config", "/dev/null", *args],
                                  capture_output=True, text=True, timeout=30)

        check = run("--board", "vendor,board", "--check")
        # A program without the driver could not start with this board, and says so.
        left_out = ("built without display-spi" in check.stderr
                    and check.stdout.startswith("1 problem"))
        assert check.returncode == 0 or left_out, check.stdout + check.stderr
        shots = pathlib.Path(tmp) / "shots"
        shown = run("--board", "vendor,board", "--demo", "--screenshot", shots)
        assert shown.returncode == 0 and not shown.stderr, shown.stderr
        assert read_png(shots / "1-overview.png")[:2] == (240, 135)
        assert run("--board", "vendor,other", "--check").returncode != 0
    print("ok")


main()
