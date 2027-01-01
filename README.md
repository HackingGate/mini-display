# mini-display

A status display daemon for small screens on Linux machines: single-board computers,
routers, servers, home-built devices. It shows load, temperatures, network, battery and
whatever else you tell it to, and needs a few megabytes of memory.

![Pages with sample values. Above: overview, a charging battery with a header as on phones, a QR code for the Wi-Fi, and network. Below: the theme light with a low battery, the theme contrast on external power, Japanese, and the traffic of today and this month.](docs/pages.png)

- **Any Linux.** It reads what the kernel offers and needs no particular
  distribution, board or service manager.
- **No setup where the kernel drives the panel.** A small display is found by itself.
  Panels without a kernel driver are described in an INI file, not in code, and any
  other display can be shown by a program of yours.
- **Pages are data.** Lines such as `item = row | Fan | {fan.rpm}` make up a page of
  [rows, bars, charts, large numbers and QR codes](docs/configuration.md#pagename). Your own
  metrics come from a file or a command, and other packages can
  [drop in](docs/configuration.md#drop-ins) pages of their own.
- **Pages to copy.** There are [examples](docs/configuration.md#drop-ins) for joining the Wi-Fi with a
  QR code, mobile broadband, text messages, GPS, traffic, the cores of a server, the weather, and a
  header with the connection and the battery as on phones.
- **Many machines, not one.** Every network interface, any disk you name and whatever prints
  JSON can supply values, and a limit turns a value red.
- **Your language and icons.** Texts follow the language of the system, a
  [file](docs/configuration.md#languages) adds another one, and
  [icons](docs/configuration.md#icons) come from any SVG file or icon font.
- **Your look.** Colors, sizes and columns are [settings](docs/configuration.md#layout), a
  color can [depend on a value](docs/configuration.md#tint), and a
  [theme](docs/configuration.md#themes) changes all of it at once.
- **Any button.** A key can show a page, or [run a command](docs/configuration.md#keys), and
  other programs can [turn pages and set values](docs/configuration.md#control).
- **Any panel size.** Fonts scale with the panel, wide panels get columns, and
  what does not fit continues on another page. All pages have one text size that suits
  them, and the theme `large` is for reading from afar.
- **Nothing leaves this machine.** The program itself sends nothing over the network. Only
  commands of yours can, and the examples name nobody.

## Install

[Releases](https://github.com/HackingGate/mini-display/releases) have packages for Debian,
distributions based on it, and OpenWrt. This builds one for Debian from the source:

```bash
sudo apt install build-essential debhelper cargo python3
dpkg-buildpackage -b -uc -us
sudo apt install ../mini-display_*.deb
```

On any other distribution, install [Rust](https://www.rust-lang.org) 1.85 or newer, a C
linker and Make, and then:

```bash
make
sudo make install
sudo systemctl enable --now mini-display
```

For [OpenWrt](https://openwrt.org), this builds a package with the SDK of a release, here for
64-bit ARM boards with a Rockchip processor. It runs on x86-64 Linux and needs
[GnuPG](https://gnupg.org) and the
[tools of the SDK](https://openwrt.org/docs/guide-developer/toolchain/install-buildsystem):

```bash
openwrt/build.sh rockchip/armv8         # the target, as in the address of its downloads
```

Copy the file from `target/openwrt/packages` to the router, and install it there:

```bash
apk add --allow-untrusted ./mini-display-*.apk
apk add kmod-spi-dev                    # only for a panel on SPI without a kernel driver
/etc/init.d/mini-display reload         # apply changed settings
```

A build for one device can leave out what that does not have, together with the libraries for
it. All of these are included by default:

| Feature | |
|---|---|
| `display-drm`, `display-spi` | Displays of these drivers; those for `fbdev` and `command` are always there |
| `collect-net`, `collect-wifi` | The metrics `net.*` and `wifi.*` |
| `input-evdev` | Buttons, and the names of keys |

```bash
cargo build --release --no-default-features --features display-spi,input-evdev
```

Without systemd, let your service manager run `mini-display` as root. It stays in the
foreground and logs to stderr.

## Which display

Without a `[display]` section, the daemon takes the first connected display of at most
1024x600 pixels that the kernel drives, through DRM or as a framebuffer. Larger ones are
taken for monitors and left alone. To use one of those, or to choose between several,
name it in `/etc/mini-display/config.ini`:

```ini
[display]
driver = drm
connector = HDMI-A-1
```

A panel on SPI with a MIPI DBI controller (ST7789, ILI9341, GC9307 and many others)
works without a kernel driver:

```ini
[display]
driver = spi
device = /dev/spidev0.0
dc = gpiochip0:24
reset = gpiochip0:25
width = 240
height = 320
```

Wrong colors usually mean `bgr` or `invert`, an upside-down picture `rotation = 180`,
mirrored text `mirror_x`, and a shifted picture `offset_x` and `offset_y`. Only name
GPIO lines that belong to the panel. The daemon asks the kernel for them and stops if
another driver owns one.

Any other display needs a program that knows it, such as a USB screen with a protocol of
its own. The daemon [hands it the pictures](docs/configuration.md#a-display-of-another-program):

```ini
[display]
driver = command
command = python3 /usr/local/lib/my-display.py
width = 480
height = 320
```

The kernel has drivers for more small displays than one might expect. They need an entry in
the device tree or nothing at all, and no `[display]` section:

| Display | Kernel driver |
|---|---|
| OLEDs with SSD1306, SH1106 and similar, on I2C or SPI | `ssd130x-i2c`, `ssd130x-spi` |
| MIPI DBI panels on SPI | `panel-mipi-dbi` |
| USB displays with the [GUD](https://github.com/notro/gud) protocol | `gud` |

A section that works can be shared. Put it into a file of its own in
`/etc/mini-display/conf.d/`, or let the board's package install it as
`/usr/share/mini-display/boards/<compatible>.ini`. That one is used only on machines
whose `/proc/device-tree/compatible` contains the name.

## Use

Without a button, the pages turn by themselves every ten seconds and the screen stays
on. With one, named in [`[input]`](docs/configuration.md#input), it is this, unless
[`[keys]`](docs/configuration.md#keys) says otherwise:

| Button | Screen on | Screen off |
|---|---|---|
| Short press | Next page | Turns on |
| Hold for 0.8 s | Turns off | |

Settings go into `/etc/mini-display/config.ini`; see
[docs/configuration.md](docs/configuration.md) and [docs/examples](docs/examples).

```bash
sudo mini-display --check                 # find mistakes in the configuration
sudo mini-display --settings              # print the settings in effect, as JSON
sudo mini-display --metrics               # list every metric and its value
mini-display --icons                      # list the icons
mini-display --texts                      # print all texts, to translate them
sudo mini-display --screenshot /tmp/shots # see the pages without a panel
sudo systemctl reload mini-display        # apply changed settings
sudo mini-display --send next             # next page; also: page NAME, set NAME VALUE, ...
```

Other programs can use the parts: `--metrics --json` prints what was measured, each with its
`value`, its `unit` and, if it is one, its `number`, and `--render` prints the picture of a page.
`--check --json` tells where a mistake is, and `--draft` tries a file of settings
[before it is saved](docs/configuration.md#configuration). Messages go to stderr.

```bash
sudo mini-display --metrics --json | jq '."cpu.temp".number'
sudo mini-display --render overview --size 480x320 --format ppm | ppmtosixel
```

## Develop

```bash
cargo test
cargo run -- --data data --demo --size 480x320 --screenshot /tmp/shots
```

The tests need Python 3 as well. They feed damaged input to everything that reads files,
commands or the kernel's answers. [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)
looks for more of it, with `mise install && cargo fuzz run pages` in `fuzz/`.

| Script | What it does |
|---|---|
| `tests/features.sh` | Tests the builds that leave something out |
| `tests/mutants.sh` | Plants mistakes into what you changed, with [cargo-mutants](https://github.com/sourcefrog/cargo-mutants), and names those that no test notices |
| `tests/test_docs.py` | Compares the other documents with the sources: defaults, lists of files, versions, options and samples |
| `tests/virtual_display.py` | Shows pages on a display that another program held before, in a virtual machine of [QEMU](https://www.qemu.org). A hook runs it before a push that changes `src/display/` |
| `docs/pages.py` | Draws the picture at the top, and writes its description. A hook runs it when you commit, so neither is edited by hand |

To release a version, run `.github/version.py 1.0.0` with its changes at standard input, one in
each line. Merge what it writes, and push the tag, such as `v1.0.0`. The
[Release workflow](.github/workflows/release.yml) builds and tests everything again, and
publishes the packages.

Hooks check every commit and push, with [uphold](https://github.com/HackingGate/uphold)
holding the tree to `policy/principles.toml`. [mise](https://mise.jdx.dev) installs
what they need:

```bash
mise install && prek install
```

`uphold probe` shows that the hooks named in `policy/hooks.toml` can still refuse what they
are for.

Cargo downloads the libraries that `Cargo.lock` names. For offline builds, of the package
too, fetch them beforehand:

```bash
mkdir -p .cargo && cargo vendor --locked >.cargo/config.toml
```

| Files | |
|---|---|
| `src/display/` | Panel drivers, and the search for a display |
| `src/collect/` | Metrics, gathered in background threads |
| `src/metrics.rs` | The values, as they were measured |
| `src/ui/` | Pages: `template.rs` makes text of the values, `layout.rs` places it, `draw.rs` paints what changed, and `code.rs` makes QR codes |
| `src/screen.rs`, `src/input.rs` | Backlight, timeout and buttons |
| `src/control.rs` | Commands of other programs |
| `src/config.rs` | The settings, and their mistakes |
| `src/look.rs` | Fonts, icons and languages |
| `data/` | Defaults, fonts, icons, languages and themes |
| `docs/examples/` | Pages and settings to copy |
| `debian/`, `openwrt/` | Packages |

Shapes are drawn with [tiny-skia](https://github.com/linebender/tiny-skia). Letters come
from [skrifa](https://github.com/googlefonts/fontations) and are placed by
[HarfRust](https://github.com/harfbuzz/harfrust), SVG icons are read by
[usvg](https://github.com/linebender/resvg), and QR codes are made by
[qrcodegen](https://github.com/nayuki/QR-Code-generator). The program itself has no `unsafe` code.

Nothing here may depend on a certain board, vendor or distribution. The
`no-board-in-generic-code` rule checks that.

## Tested

| | |
|---|---|
| Debian, Fedora, Arch Linux, Alpine (musl), 32-bit Debian | Built and tested for every pull request |
| OpenWrt 25.12 | Package installed and run in containers, x86-64 and emulated 64-bit ARM. The program alone, without a display, on a real router with a MIPS processor, for which there is no package |
| SPI panel | On a board with a GC9307 at 172x320 |
| DRM and fbdev | In a virtual machine with a virtio GPU |
| A display of another program | Pictures handed to `cat` and to a Python script; no real device |
| OLED and USB displays of the kernel | Not tried |
| Mobile broadband with [mbimcli](https://gitlab.freedesktop.org/mobile-broadband/libmbim) | With a real LTE modem |
| Mobile broadband and messages with [ModemManager](https://modemmanager.org), position with [gpsd](https://gpsd.io) | With a simulated modem and receiver |
| QR codes | Read by a program from pictures of 135x240 to 800x480 pixels, by the test suite |
| Other sizes, from 80x160 and 128x64 to 1024x600 | Rendered to images by the test suite, which fails if text is cut off |

## License

[Apache License 2.0](LICENSE). The fonts in `data/fonts/` have a license of their own, the
[SIL Open Font License 1.1](data/fonts/OFL.txt): [Barlow](https://github.com/jpt/barlow), and icons
from [Font Awesome Free](https://fontawesome.com) 5.9.0, of which those for USB and Bluetooth are trademarks of
their owners. The icons in `data/icons/` are from
[Material Design Icons](https://github.com/Templarian/MaterialDesign) 7.4.47, under the Apache License 2.0.
