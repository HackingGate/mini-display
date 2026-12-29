"""The default colors stay visible on a panel that only knows on and off: the
kernel lights a pixel there when its brightness is at least half.

Usage: test_palette.py DEFAULT_INI
"""
import configparser
import sys

parser = configparser.ConfigParser(strict=False, interpolation=None)
parser.read(sys.argv[1], encoding="utf-8")


def brightness(name):
    r, g, b = bytes.fromhex(parser["colors"][name])
    return (3 * r + 6 * g + b) / 10


for name in "foreground", "dim", "accent", "alert", "charging":
    assert brightness(name) >= 128, f"{name} would vanish: {brightness(name)}"
assert brightness("background") < 128, "the background would be lit"
print("ok")
