#!/usr/bin/env python3
"""Writes a new version into every file that has it, with its changes for
debian/changelog, from which the notes of the release are made. Debian's own "dch" is not
on other systems.

Usage: version.py VERSION <CHANGES    one change in each line
"""
import email.utils
import pathlib
import re
import sys
import textwrap

ROOT = pathlib.Path(__file__).resolve().parent.parent
FILES = {
    "Cargo.toml": r'(?m)^(version = ")(.*)(")$',
    "Cargo.lock": r'(name = "mini-display"\nversion = ")(.*)(")',
    "fuzz/Cargo.lock": r'(name = "mini-display"\nversion = ")(.*)(")',
}


def number(version):
    if not re.fullmatch(r"(0|[1-9]\d*)(\.(0|[1-9]\d*)){2}", version):
        sys.exit(f"{version} is not a version such as 1.0.0")
    return tuple(map(int, version.split(".")))


def main():
    version, = sys.argv[1:]
    changes = [line.strip() for line in sys.stdin if line.strip()]
    if not changes:
        sys.exit("no changes at standard input")
    new = {}
    for name, pattern in FILES.items():
        text = (ROOT / name).read_text()
        (_, old, _), = re.findall(pattern, text)
        if number(version) <= number(old):
            sys.exit(f"{version} is not newer than {old} in {name}")
        new[name] = re.sub(pattern, rf"\g<1>{version}\g<3>", text)
    log = (ROOT / "debian/changelog").read_text()
    # The system and the maintainer are those of the version before.
    first = re.match(r"mini-display \(.*?\) (.*)\n", log)[1]
    maintainer = re.search(r"^ -- (.* <.*>)  ", log, re.M)[1]
    entries = "\n".join(textwrap.fill(change, 79, initial_indent="  * ", subsequent_indent="    ",
                                      break_on_hyphens=False) for change in changes)
    now = email.utils.formatdate(localtime=True)
    new["debian/changelog"] = (f"mini-display ({version}) {first}\n\n{entries}\n\n"
                               f" -- {maintainer}  {now}\n\n{log}")
    # Nothing is written before all of it is known to be right.
    for name, text in new.items():
        (ROOT / name).write_text(text)


if __name__ == "__main__":
    main()
