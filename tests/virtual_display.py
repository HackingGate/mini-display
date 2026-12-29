#!/usr/bin/env python3
"""Shows pages on the display of a virtual machine, also after another program held it.

Usage: virtual_display.py MINI_DISPLAY

Needs x86-64, QEMU, /dev/kvm, and the kernel that runs with its virtio_gpu module.
"""
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile
import threading

DATA = pathlib.Path(__file__).resolve().parent.parent / "data"
SECONDS = 90
HELD = "another program shows something on /dev/dri/card0"
GAVE_UP = [f"waiting for a display: {HELD}", f"error: {HELD}", "exit 78"]
GUEST = r"""#!/bin/sh
exec >/dev/console 2>&1
export PATH=/bin
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
for m in /modules/*; do insmod $m; done
show() {
    /mini-display --data /data --board none --config /$1.ini --demo >/$1.log 2>&1 &
    pid=$!
}
tell() { while read -r line; do echo "$1| $line"; done </$1.log; }
show holder; holder=$pid; sleep 3; tell holder
show named; named=$pid; show auto; auto=$pid
wait $named; echo "exit $?" >>/named.log; tell named
# One that wrongly takes the display does not end.
sleep 1; kill $auto; wait $auto; echo "exit $?" >>/auto.log; tell auto
show late; late=$pid; sleep 3; kill $holder; sleep 3; tell late
echo "now| look"; sleep 3
kill $late; wait $late; echo "late| exit $?"
echo "now| end"; sleep 60
"""
CONFIGS = {
    "holder": "",
    "named": "[display]\nconnector = Virtual-1\n",
    "auto": "",
    "late": "[colors]\nbackground = FF0000\n",
}


def archive(files):
    """What the kernel unpacks as its first file system, from paths and contents."""
    out, seen = bytearray(), set()

    def add(name, mode, content=b""):
        fields = [len(seen), mode, 0, 0, 1, 0, len(content), 0, 0, 0, 0, len(name) + 1, 0]
        out.extend(b"070701" + b"".join(b"%08X" % n for n in fields) + name.encode() + b"\0")
        out.extend(bytes(-len(out) % 4) + content)
        out.extend(bytes(-len(out) % 4))
        seen.add(name)

    for path, content in files.items():
        for parent in reversed(pathlib.PurePath(path).parents):
            if str(parent) not in seen | {"."}:
                add(str(parent), 0o040755)
        add(path, 0o100755, content)
    add("TRAILER!!!", 0)
    return bytes(out)


def with_libraries(name, program):
    files = {name: pathlib.Path(program).read_bytes()}
    ldd = subprocess.run(["ldd", program], capture_output=True, text=True).stdout
    for word in ldd.split():
        if word.startswith("/"):
            files[word.rstrip(":").lstrip("/")] = pathlib.Path(word.rstrip(":")).read_bytes()
    return files


def first_files(exe, kernel):
    files = {"init": GUEST.encode(), "proc/x": b"", "sys/x": b"", "dev/x": b""}
    files |= with_libraries("mini-display", exe)
    path = os.environ["PATH"] + ":/usr/sbin:/sbin"
    for tool in ["sh", "mount", "insmod", "sleep"]:
        files |= with_libraries(f"bin/{tool}", shutil.which(tool, path=path))
    modprobe = [shutil.which("modprobe", path=path), "-S", kernel, "--show-depends", "virtio_gpu"]
    lines = subprocess.run(modprobe, capture_output=True, text=True, check=True).stdout
    unpack = {".zst": ["zstd", "-dc"], ".xz": ["xz", "-dc"], ".gz": ["gzip", "-dc"], ".ko": ["cat"]}
    modules = [line.split()[1] for line in lines.splitlines() if line.startswith("insmod")]
    for i, module in enumerate(modules):
        command = [*unpack[pathlib.Path(module).suffix], module]
        files[f"modules/{i:02}"] = subprocess.run(command, capture_output=True, check=True).stdout
    for name, text in CONFIGS.items():
        files[f"{name}.ini"] = f"{text}[control]\nsocket = none\n".encode()
    for file in DATA.rglob("*"):
        if file.is_file():
            files[f"data/{file.relative_to(DATA)}"] = file.read_bytes()
    return files


def corner(monitor, shot):
    """The color of the last pixel that the display shows."""
    def ask(**command):
        monitor.write(json.dumps(command) + "\n")
        monitor.flush()
        while not (answer := json.loads(monitor.readline())).keys() & {"return", "error"}:
            pass
        assert "return" in answer, answer
    monitor.readline()
    ask(execute="qmp_capabilities")
    ask(execute="screendump", arguments={"filename": str(shot)})
    return tuple(shot.read_bytes()[-3:])


def run(exe):
    kernel = os.uname().release
    images = [f"/usr/lib/modules/{kernel}/vmlinuz", f"/boot/vmlinuz-{kernel}"]
    image = next(path for path in images if os.access(path, os.R_OK))
    said, color = {}, None
    with tempfile.TemporaryDirectory() as tmp, socket.socket(socket.AF_UNIX) as control:
        tmp = pathlib.Path(tmp)
        (tmp / "first").write_bytes(archive(first_files(exe, kernel)))
        control.bind(str(tmp / "control"))
        control.listen()
        vm = subprocess.Popen(
            ["qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-m", "2G", "-nodefaults",
             "-display", "none", "-serial", "stdio", "-qmp", f"unix:{tmp / 'control'}",
             "-device", "virtio-gpu-pci,xres=800,yres=480", "-kernel", image,
             "-initrd", str(tmp / "first"), "-append", "console=ttyS0 quiet loglevel=1"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True, errors="replace")
        limit = threading.Timer(SECONDS, vm.kill)
        limit.start()
        try:
            monitor = control.accept()[0].makefile("rw")
            for line in vm.stdout:
                who, bar, what = line.strip().partition("| ")
                if (who, what) == ("now", "look"):
                    color = corner(monitor, tmp / "shot")
                elif (who, what) == ("now", "end"):
                    break
                elif bar:
                    said.setdefault(who, []).append(what)
                else:
                    print(line, end="")
        finally:
            limit.cancel()
            vm.kill()
            vm.wait()
    return said, color


def main(exe):
    said, color = run(exe)
    runs = ["screen on: start", "running: 800x480"]
    wanted = {
        "holder": runs,
        "named": GAVE_UP,
        "auto": GAVE_UP,
        "late": [GAVE_UP[0], *runs, "exit 0"],
    }
    for name, lines in wanted.items():
        assert said.get(name) == lines, f"{name}: {said.get(name)}, not {lines}"
    assert color == (255, 0, 0), f"the display shows {color}"


if __name__ == "__main__":
    main(*sys.argv[1:])
