"""Another package adds a page by dropping a file into conf.d.

Usage: test_drop_ins.py MINI_DISPLAY DATA_DIR
"""
import pathlib
import subprocess
import sys
import tempfile


def pages(exe, data, config):
    with tempfile.TemporaryDirectory() as out:
        run = subprocess.run(
            [exe, "--data", data, "--board", "none", "--config", str(config), "--demo",
             "--size", "320x240", "--screenshot", out],
            capture_output=True, text=True, timeout=30)
        assert run.returncode == 0 and not run.stderr, run.stderr
        shots = sorted(pathlib.Path(out).iterdir(), key=lambda p: int(p.name.split("-")[0]))
        return [p.stem.split("-", 1)[1] for p in shots]


def main():
    exe, data = sys.argv[1:]
    with tempfile.TemporaryDirectory() as tmp:
        config = pathlib.Path(tmp) / "config.ini"
        drop_ins = pathlib.Path(tmp) / "conf.d"
        drop_ins.mkdir()
        config.write_text("")
        (drop_ins / "20-b.ini").write_text("[page.b]\nitem = text | b\n")
        (drop_ins / "10-a.ini").write_text("[page.a]\nitem = text | a\n")
        (drop_ins / "30-c.ini.dpkg-old").write_text("[page.c]\nitem = text | c\n")
        got = pages(exe, data, config)
        assert got == ["overview", "network", "power", "system", "a", "b"], got

        config.write_text("[ui]\npages = b, *, overview\n")
        got = pages(exe, data, config)
        assert got[0] == "b" and got[-1] == "overview" and len(got) == len(set(got)) == 6, got

        # A name may contain a space, and a page of nothing but a line is none.
        config.write_text("[ui]\npages = my page, *\n[page.my page]\nitem = text | x\n"
                          "[page.page]\nitem = text | y\n[page.none]\nitem = line\n")
        got = pages(exe, data, config)
        assert got.count("my page") == 1 and "page" in got and "none" not in got, got

        # The package that brought the only page is gone.
        config.write_text("[ui]\npages = gone\n")
        run = subprocess.run([exe, "--data", data, "--board", "none", "--config", str(config),
                              "--demo", "--screenshot", tmp + "/none"],
                             capture_output=True, text=True, timeout=30)
        assert run.returncode == 0 and "gone" in run.stderr, (run.returncode, run.stderr)

        config.write_text("[ui]\npages = a\n")
        got = pages(exe, data, config)
        assert got == ["a"], got
    print("ok")


main()
