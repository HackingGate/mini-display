"""The documents say what the sources say. Each fact that is written down twice is compared
here, and each sample in the documents is given to the program.

Usage: test_docs.py MINI_DISPLAY DATA_DIR
"""
import configparser
import pathlib
import re
import subprocess
import sys
import tempfile

EXE, DATA = sys.argv[1:]
ROOT = pathlib.Path(__file__).resolve().parent.parent
wrong = []


def read(name):
    return (ROOT / name).read_text(encoding="utf-8")


def found(pattern, text, flags=re.M):
    """What a pattern finds. Nothing at all means that this test looks at the wrong place."""
    all_ = re.findall(pattern, text, flags)
    assert all_, f"nothing matches {pattern}"
    return all_


def same(what, written, wanted):
    if written != wanted:
        wrong.append(f"{what}: {written!r} is written, and it is {wanted!r}")


def settings(text):
    # Pages have a key more than once. Nothing here reads those.
    parser = configparser.ConfigParser(strict=False, interpolation=None, delimiters="=",
                                       default_section=None)
    parser.optionxform = str
    parser.read_string(text)
    return {name: dict(parser[name]) for name in parser.sections()}


def spans(text):
    return re.findall(r"`([^`\n]+)`", text)


README, MANUAL, CARGO = read("README.md"), read("docs/configuration.md"), read("Cargo.toml")
DEFAULTS = settings(read("data/default.ini"))
# What a table says in words, or cuts short.
IN_WORDS = {"status_left", "status_right", "font", "font_bold", "lan_never"}


def part(title):
    """The text below a heading of the manual, to the next one of any level."""
    return found(rf"^#+ {re.escape(title)}\n(.*?)(?=^#+ |\Z)", MANUAL, re.M | re.S)[0]


def defaults():
    """The tables with a column for defaults have those of default.ini, and all of its keys."""
    for section in "screen", "ui", "layout", "system", "network", "input":
        text, keys = part(f"`[{section}]`"), DEFAULTS[section]
        rows = found(r"^\| (`[^|]*) \| ([^|]*?) ?\| ", text)
        for names, values in rows:
            names, values = spans(names), spans(values)
            if IN_WORDS.isdisjoint(names):
                values *= len(names) if len(values) == 1 else 1
                same(f"[{section}] {names}", values or [""], [keys.get(n) for n in names])
        missing = sorted(set(keys) - set(spans(text)))
        same(f"keys of [{section}] that are not described", missing, [])
    for key, value in DEFAULTS["alert"].items():
        if f"`{key} = {value}`" not in part("`[alert]`"):
            wrong.append(f"[alert]: the default {key} = {value} is not described")
    # Settings to copy, which stand there with their defaults.
    section = ""
    for line in read("etc/config.ini").splitlines():
        if line.startswith("["):
            section = line.strip("[]")
        elif m := re.match(r"#(\w+) = (.*)", line):
            same(f"etc/config.ini: {m[1]}", m[2], DEFAULTS[section].get(m[1]))


def lists():
    """Lists of files, metrics and parts are complete, and name nothing that is gone."""
    def stems(directory):
        return sorted(p.stem for p in (ROOT / directory).glob("*.ini"))
    same("examples", sorted(found(r"^\| \[([\w-]+)\.ini\]", part("Drop-ins"))),
         [name for name in stems("docs/examples") if name != "config"])
    included = found(r"Included are (.*?)\. ", part("Languages"), re.S)[0]
    same("languages", sorted(spans(included)), [n for n in stems("data/lang") if n != "en"])
    included = found(r"settings go before.*?\. (.*?) are\s+included", part("Themes"), re.S)[0]
    same("themes", sorted(spans(included)), stems("data/themes"))
    own = part("Metrics").split("**Part of the program**")
    assert len(own) == 2, "the table of metrics has no second part"
    rows = " ".join(found(r"^\| (`[^|]*) \|", own[0]))
    same("metrics of default.ini", sorted(spans(rows)),
         sorted(name[7:] for name in DEFAULTS if name.startswith("metric.")))
    features = found(r"^default = \[(.*?)\]", CARGO, re.M | re.S)[0]
    rows = " ".join(found(r"^\| (`(?:display|collect|input)-[^|]*) \|", README))
    same("features", sorted(spans(rows)), sorted(re.findall(r'"(.*?)"', features)))


def numbers():
    """Versions, sizes and times are the same everywhere."""
    version, = found(r'^version = "(.*)"', CARGO)
    same("debian/changelog", found(r"\((.*?)\)", read("debian/changelog"))[0], version)
    for lock in "Cargo.lock", "fuzz/Cargo.lock":
        same(lock, found(r'name = "mini-display"\nversion = "(.*)"', read(lock)), [version])
    rust, = found(r'^rust-version = "(.*)"', CARGO)
    same("Rust in README.md", found(r"([\d.]+) or newer, a C\b", README), [rust])
    same("Rust in debian/control", found(r"rustc \(>= ([\d.]+)\)", read("debian/control")), [rust])
    same("the largest display in README.md", found(r"at most\s+(\d+x\d+) pixels", README),
         [DEFAULTS["display"]["largest"]])
    same("holding a button in README.md", [float(s) for s in found(r"Hold for ([\d.]+) s", README)],
         [int(DEFAULTS["input"]["hold_ms"]) / 1000])


def in_code():
    """Where the code has a default of its own, for an empty value, it is that of default.ini."""
    calls = []
    for path in sorted((ROOT / "src").rglob("*.rs")):
        code = path.read_text(encoding="utf-8").split("#[cfg(test)]\nmod tests")[0]
        calls += re.findall(r'\b(?:int|flag)\(\s*"(\w+)",\s*"(\w+)",\s*(\w+),?\s*\)', code)
        calls += re.findall(r'\bget\("(\w+)", "(\w+)"\)\s*\.unwrap_or\("(.*?)"\)', code)
    assert len(calls) > 8, calls
    for section, key, value in calls:
        default = DEFAULTS.get(section, {}).get(key)
        if value != "default" and default is not None:
            same(f"the default of [{section}] {key} in src",
                 {"true": "yes", "false": "no"}.get(value, value), default)


def by_themselves():
    """A hook, a workflow or the test suite runs each test, and nobody has to remember it."""
    runners = [".pre-commit-config.yaml", "tests/program.rs", "tests/build_and_test.sh",
               *(f".github/workflows/{p.name}" for p in ROOT.glob(".github/workflows/*.yml"))]
    text = "".join(read(name) for name in runners)
    tests = [p.name for p in (ROOT / "tests").iterdir() if p.suffix in (".py", ".sh")]
    same("tests that nothing runs", sorted(name for name in tests if name not in text), [])
    # One version of a tool, wherever it is named.
    hook, = found(r"crate-ci/typos\n\s+rev: v(\S+)", read(".pre-commit-config.yaml"))
    same("typos in policy/principles.toml",
         found(r"crate-ci/typos@([\d.]+)", read("policy/principles.toml")), [hook])


def tested():
    """README.md claims no test that is not there."""
    row, = found(r"^\| (.*) \| Built and tested for every pull request", README)
    claimed = {re.sub(r" \(.*\)|32-bit | ", "", name).lower() for name in row.split(", ")}
    images = set(found(r"- image: (\w+)", read(".github/workflows/build.yml")))
    same("distributions", sorted(claimed), sorted(images))
    row, = found(r"^\| (Other sizes.*?) \|", README)
    missing = set(found(r"\d+x\d+", row)) - set(found(r'"(\d+x\d+)"', read("tests/program.rs")))
    same("sizes that are not tested", sorted(missing), [])


def samples():
    """The program takes the options and settings that the documents show."""
    def run(*args):
        return subprocess.run([EXE, *args], capture_output=True, text=True, timeout=30)
    options = set(found(r"--?[\w-]+", run("--help").stdout))
    documents = {"README.md": README, "docs/configuration.md": MANUAL,
                 "etc/config.ini": read("etc/config.ini")}
    for name, text in documents.items():
        joined = text.replace("\\\n", " ")
        shown = " ".join(re.findall(r"mini-display +(-[^|`\n#]*)", joined))
        if text is MANUAL:
            shown += " " + " ".join(s for s in spans(text) if s.startswith("--"))
        # Without what is sent, in quotes.
        used = set(re.findall(r"(?<!\S)--?[a-zA-Z][\w-]*", re.sub(r'"[^"]*"', "", shown)))
        same(f"options in {name} that do not exist", sorted(used - options), [])
        for path in re.findall(r"`((?:src|tests|docs|data|etc|fuzz|openwrt|policy|debian|systemd)/"
                               r"[^`\s]*)[^`\n]*`", text):
            if not (ROOT / path).exists():
                wrong.append(f"{name}: there is no {path}")
        # One sample can use what one before it defines.
        with tempfile.TemporaryDirectory() as tmp:
            config = pathlib.Path(tmp) / "config.ini"
            config.write_text("")
            (config.parent / "conf.d").mkdir()
            if name.endswith(".ini"):
                # With the settings that are there to be taken in.
                shown = [re.sub(r"^#(?=\w+ = )", "", text, flags=re.M)]
            else:
                shown = found(r"^```ini\n(.*?)^```", text, re.M | re.S)
            for i, sample in enumerate(shown):
                (config.parent / f"conf.d/{i:02}.ini").write_text(sample, encoding="utf-8")
            out = run("--data", DATA, "--board", "none", "--check", "--config", str(config))
            if out.returncode:
                wrong.append(f"samples in {name}: {out.stdout}{out.stderr}")


for check in defaults, lists, numbers, in_code, by_themselves, tested, samples:
    check()
if wrong:
    sys.exit("\n".join(wrong))
print("ok")
