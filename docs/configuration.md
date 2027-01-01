# Configuration

These files are read, each overriding the one before it key by key:

1. `/usr/share/mini-display/default.ini`: defaults for every board
2. `/usr/share/mini-display/boards/<compatible>.ini`: the board's hardware, if its
   package installed such a profile. It is chosen by the device tree's `compatible` strings;
   `--board` overrides that.
3. `/etc/mini-display/conf.d/*.ini`: [drop-ins](#drop-ins), in alphabetical order
4. `/etc/mini-display/config.ini`: your settings, such as [these](examples/config.ini)

Fonts, icons, languages and [themes](#themes) are files as well, in `fonts`, `icons`, `lang`
and `themes`. They are looked for next to `config.ini` first, in
`/etc/mini-display`, and then in `/usr/share/mini-display`.

A `[page.*]` or `[metric.*]` section is the exception: a later file that contains
one replaces it whole.

A value that cannot be right, such as a word in place of a number, does not count: the one before
it does. In `[display]`, a wrong `driver`, size, `rotation` or `safe_area` keeps the program from
starting instead.

`sudo mini-display --check` reports mistakes, with the file and the line of each. `sudo systemctl reload mini-display`, or the signal
`SIGHUP`, applies changes; charts go on. Only `[display]` needs a restart.
Comments start with `#` or `;` and need a line of their own.

A program that edits a drop-in can try it before it saves: with `--draft NAME`, the file `NAME`
of `conf.d` is read from standard input, whether it exists or not, and all other files as usual.
`--check --draft my.ini` reports its mistakes and no others, and `--render overview --demo --draft my.ini`
writes the picture of a page.

`--settings` prints the settings in effect as JSON, such as `{"colors": {"accent": {"value":
"5CC8FF"}}}`: those of all files and the theme together, without pages and metrics. It takes
`--draft` as well, and then tells what an empty value in that file leaves in effect.

`--check --json` prints the mistakes for programs, such as `{"mistakes": [{"message": "expected a
color", "file": "/etc/mini-display/config.ini", "line": 3, "section": "colors", "key": "accent",
"value": "yellow"}]}`. Only `message` is always there. The file of a draft is `draft`. The exit
status is 1 if there are mistakes, with and without `--json`; it is 1 with a message at stderr
as well if the settings cannot be used at all, such as for a file that cannot be read.

| Exit status | |
|---|---|
| 0 | Done, or stopped by `SIGTERM` or `SIGINT` |
| 1 | It failed, and stderr says why; or `--check` found mistakes |
| 2 | Options that it does not know, or that do not go together |
| 78 | There was no display to use for 30 seconds. The unit for systemd does not try again then |

## Drop-ins

A package that has something to show installs a file into `/etc/mini-display/conf.d/`,
and neither side needs to know the other:

```ini
[page.backup]
item = row? | Last backup | {backup.age}

[metric.backup.age]
command = backup-tool --age
```

The page appears after the others, because `pages` ends in `*` by default.
These are complete examples:

| File | Page |
|---|---|
| [router.ini](examples/router.ini) | Addresses and clients of a router, and its traffic if traffic.ini is there as well |
| [internet.ini](examples/internet.ini) | The connection and the battery in the header, as on phones. It asks nobody unless you name an address |
| [traffic.ini](examples/traffic.ini) | Traffic of today and this month. Needs [vnStat](https://humdi.net/vnstat/) |
| [wifi-qr.ini](examples/wifi-qr.ini) | QR codes for joining the Wi-Fi, with a page for each of the first three networks, or for those that you name |
| [modem.ini](examples/modem.ini) | Mobile broadband with [ModemManager](https://modemmanager.org) |
| [modem-mbim.ini](examples/modem-mbim.ini) | Mobile broadband with [mbimcli](https://gitlab.freedesktop.org/mobile-broadband/libmbim) |
| [sms.ini](examples/sms.ini) | Text messages with [ModemManager](https://modemmanager.org) |
| [gps.ini](examples/gps.ini) | Speed and position with [gpsd](https://gpsd.io) |
| [ping.ini](examples/ping.ini) | How long another machine takes to answer. It asks nobody until you name one |
| [server.ini](examples/server.ini) | Cores, disks and backups of a server |
| [weather.ini](examples/weather.ini) | The weather, with icons that depend on it. It needs a service of your choice |
| [clock.ini](examples/clock.ini) | A large clock |
| [buttons.ini](examples/buttons.ini) | No page, but two buttons and what they do |

A drop-in can also hold the
`[display]` and `[input]` sections for a panel that is sold as an add-on.

A drop-in can hold commands, which run as root. One whose name ends in `.limited.ini` cannot: only
its sections `[screen]`, `[ui]`, `[colors]`, `[tint]`, `[layout]`, `[alert]` and `[units]` count, and
`theme` and the fonts in `[ui]` have to be names without a `/`. `--check` reports everything else in
it. This is for a program that lets others change the look, such as a web page: it should
only be able to write files with such a name.

## `[screen]`

| Key | Default | Meaning |
|---|---|---|
| `brightness` | `40` | Percent of the backlight's range, 1 to 100 |
| `timeout_ac` | `auto` | Seconds without activity until the screen turns off on external power; `0` = never. `auto` is 300 if `[input]` has something that turns it on again, and never if not |
| `timeout_battery` | `auto` | Seconds without activity until the screen turns off on battery; `0` = never. `auto` is 60, or never if `[input]` has nothing that turns it on again |
| `power` | `power.external` | The metric that is 0 on battery, which chooses between the two timeouts. While it has no value, or if this is empty, `timeout_ac` counts |
| `wake_on` | `charger.online` | Metrics, separated by commas, that turn the screen on when they change or appear |
| `backlight` | `auto` | Name under `/sys/class/backlight`, or `none`. `auto` is the first one, but none for a display at HDMI, DisplayPort or USB, or [of another program](#a-display-of-another-program) |
| `fade_in_ms`, `fade_out_ms` | `300`, `800` | Milliseconds that the screen takes to turn on and off, at most 10000 |
| `off_level` | `0` | Raw level written while the screen is off. For backlights that can stay lit when the kernel stops their PWM at level 0 |

A button, the `wake_file` and a change of a metric in `wake_on` count as activity.
Pages that turn by themselves do not.

## `[ui]`

| Key | Default | Meaning |
|---|---|---|
| `pages` | `overview, network, power, system, *` | Pages in order, each a `[page.NAME]` section. `*` stands for all that are not named, and can be there once. A page with nothing to show is left out |
| `page_seconds` | `auto` | Seconds until the next page comes by itself; `0` = never. `auto` is 10 without a button for that, and never with one |
| `status_left`, `status_right` | title; battery and clock | [Templates](#templates) for the header. Both have the size `title` |
| `header`, `strip` | `yes` | Whether to show the header, and the strip below it with one segment per page. Without them, more fits on a small panel |
| `theme` | | Name of a [theme](#themes), such as `light`, `contrast` or `large` |
| `kilobyte` | `1024` | Bytes in a KB, KB in a MB and so on: `1024` or `1000` |
| `slide_ms` | `240` | Milliseconds that a page takes to slide in, at most 5000; `0` = none |
| `scale` | `100` | Percent by which to enlarge or shrink everything, 10 to 1000 |
| `language` | `auto` | Name of a [language](#languages), such as `de` or `zh_TW`. `auto` is that of the system, from `LC_ALL`, `LC_MESSAGES` or `LANG`; `en` leaves all texts as they are |
| `font`, `font_bold` | Barlow Semi Condensed | TTF or OTF file, absolute or in `fonts`. If it cannot be used, the one that was set before it counts |
| `font_fallback` | `auto` | Files for characters that the font lacks, such as Chinese or Japanese, separated by commas. `FILE:2` is the third font in a TTC file. `auto` asks [fontconfig](https://www.freedesktop.org/wiki/Software/fontconfig/) for an installed one, if `fc-match` exists |
| `icon_fonts` | `icons.ttf` | Fonts to take [icons](#icons) from, separated by commas |

## `[colors]`

Six colors are what the others are made of: `background`, `foreground`, `dim`, `accent`, `alert`
and `charging`, which is that of the battery icon on external power while the battery does not run down, through [`[tint]`](#tint).
Then there are those of the parts of the screen: `title`, `caption`, `lead` and `unit` (what is before
and after a large number), `bar`, `chart`, `track` (the empty part of a bar, and other pages'
segments), `line`, `strip` and `strip_alert`. Any other key is a color of your own, for
`[tint]` and [items](#pagename):

```ini
[colors]
warm = FFB000
bar = warm
track = dim 20%
```

A color is `RRGGBB` or the name of another one. A percentage after it says how much of it is
mixed with the background.

## `[tint]`

Colors that depend on values. Each key is a metric, followed by conditions and colors:

```ini
[tint]
cpu.temp = < 40: 40A0FF, > 60: warm, > 75: alert
battery.status = Charging: charging, Not charging: dim
```

A condition is `>` or `<` and a number, or a value as `--metrics` prints it, which has no comma
or colon. Bit rates count in bits per second, sizes in bytes and durations in seconds. The last
one that holds counts.

A condition can ask for more:

| Condition | Holds when |
|---|---|
| `!= Full` | There is another value |
| `{battery.percent} < 16` | Another metric has such a value. After a name in braces comes `>`, `<`, `=` or `!=` |
| `{battery.percent} alert` | Another metric is beyond its limit in [`[alert]`](#alert) |
| `> 60 & {fan.rpm} = 0` | Both hold |

This is how the battery icon gets its colors in `default.ini`. A key of your own replaces them:

```ini
[tint]
battery.icon = {battery.percent} < 50: warm, {battery.percent} alert: alert
```

The color applies to the value, the bar or the chart
of items that show the metric, and to the metric in `status_right`. [`[alert]`](#alert) goes
before it.

## `[layout]`

Sizes are in units that grow with the panel. The program tries each number of columns up to
`max_columns` and takes the one with the largest text for which `page_height` units fit from
top to bottom, and `column_width` units into each column.

| Key | Default | Meaning |
|---|---|---|
| `column_width`, `page_height` | `160`, `240` | What has to fit. Smaller numbers make everything larger |
| `max_columns` | `3` | At most 8. `columns` in a page overrides it for that page |
| `column_gap` | `14` | Between columns, which can become a tenth narrower for it |
| `margin` | `2.5` | Around everything, in percent of the panel's shorter side |
| `text`, `caption`, `big`, `title` | `18`, `15`, `40`, `17` | Height of the lines. A large number shrinks if its column is too narrow |
| `shrink`, `grow` | `80`, `130` | Percent of these sizes that the text of the pages can have. It gets smaller if that saves a screen, and larger if there is room on every page. All pages have the same size. The header only gets smaller, when its two sides do not fit on one line. `100` and `100` keep the sizes above |
| `min_text` | `12` | Pixels; the smallest text |
| `item_gap`, `item_spread` | `4`, `40` | Between items, and by how much that can grow to fill a page. Around a QR code, it grows as far as there is room |
| `bar`, `chart`, `chart_line`, `strip` | `6`, `40`, `2`, `3` | Height of a bar, a chart, its line and the strip below the header |
| `round_bars` | `yes` | Whether bars have round ends |

Digits in the header all have one width, so that a clock is as wide at any time. When the
title and the status do not fit on one line, the header gets smaller, as far as `shrink`
allows, and takes two lines only if that is not enough. It does so at once, and returns
to its size and to one line when they have fitted for five seconds. When the header
changes height, the program fits the pages again immediately. While the header height and the set of
items stay the same, the text gets smaller at once, but larger only after a larger size
has fitted for five seconds, and then only as large as fitted during all of that time.
This keeps a changing transfer rate from resizing every page on each update.

## Themes

A theme is a file such as `/etc/mini-display/themes/mine.ini` with any of the sections `[ui]`,
`[colors]`, `[tint]`, `[layout]` and `[icons]`. `[ui] theme = mine` uses it, and your own
settings go before those of the theme. `light`, `contrast` and `large` are
included. The last two have larger text, with which pages can take more screens.

## `[page.NAME]`

`title` is a [template](#templates) for the header; without it, the page's name is
shown. `columns` sets the number of columns, from 1 to 8. Then follows one `item = TYPE | ARGUMENT | ...` line per item, from top to
bottom:

| Item | Shows |
|---|---|
| `big \| TEMPLATE \| METRIC` | A large number with its unit; the template is a short lead, usually an icon |
| `row \| TEMPLATE \| TEMPLATE` | A caption on the left and a value on the right |
| `text \| TEMPLATE` | Text; long text wraps |
| `caption \| TEMPLATE` | A small, dim line |
| `bar \| TEMPLATE \| METRIC \| RANGE` | A caption, the value and a bar; the range is `0..100` if left out |
| `chart \| TEMPLATE \| METRIC \| MINUTES \| RANGE` | A caption, the value and its history (5 minutes by default, from 1 to 1440); an empty template leaves out the caption line |
| `bars \| TEMPLATE \| PATTERN \| RANGE` | A caption and a small upright bar for each metric that the pattern stands for, such as `cpu.*.percent`; the range is `0..100` if left out |
| `qr \| TEMPLATE` | A [QR code](https://www.qrcode.com/en/about/) of the text, always dark on light. The longer the text, the smaller its modules. Values are as they were measured: sizes in bytes, rates in bits per second, durations in seconds, and texts with their line breaks. While one is missing, or is longer than 600 bytes, there is no code |
| `line` | A separator |
| `break` | Nothing; what follows starts in the next column |

These can follow the arguments, as in `text | {time:%H:%M} | size = big | align = center`:

| Option | For | Meaning |
|---|---|---|
| `color = COLOR` | all but `qr` and `break` | A [color](#colors) for the value, the bar or the chart, or for all of a text |
| `size = SIZE` | `text`, `caption` | `caption`, `text`, `title` or `big` |
| `align = SIDE` | `text`, `caption`, `big`, `qr` | `left`, `center` or `right` |
| `height = UNITS` | `bar`, `chart`, `bars`, `qr` | Its height, instead of the one in [`[layout]`](#layout). Without it, `bars` are as high as a chart, and a QR code takes the room that the other items leave, and goes on the next page or column if that is too little for a phone to read it. It is never wider than its column |
| `scroll = yes` | `row`, `text`, `caption` | Text that is too wide moves past in one line, instead of taking several. The screen is drawn all the time then, which takes more power |

A range such as `20..90` says which values are at the lower and the upper end:
`bar | Fan | fan.rpm | 0..3000` or `chart | Temperature | cpu.temp | 30 | 20..90`. Without
one, a chart goes from 0 to its highest value; with `auto`, it goes from its lowest to its
highest. Ranges are in bits per second for bit rates, in bytes for sizes and in seconds for
durations.

A `?` after the type (`row? | Fan | {fan.rpm}`) hides the item while one of its
metrics has no value. Items that do not fit continue on another page, as does text that is longer
than a page, and wide panels show several columns. A value too wide for its row moves to a line of its
own. `mini-display --screenshot DIR` reports text that is still cut off.

The default pages become many on very small panels such as 128x64. Shorter pages of
your own, and `header = no`, suit those better.

## Templates

| Syntax | Becomes |
|---|---|
| `{cpu.temp}` | The metric with its unit: `48 °C` |
| `{cpu.temp:value}` | The value alone: `48` |
| `{time:%H:%M}` | The time, in `strftime` format |
| `{page.title}` | The title of the page shown; for the header |
| `{icon:wifi}` | An [icon](#icons) |
| `[ ... ]` | Its contents, or nothing when a metric inside has no value |
| `\[` | A literal `[`; the same works for `]`, `{` and `\` |

## Icons

`mini-display --icons` lists the names for `{icon:NAME}`. To add your own:

- **SVG files:** `/etc/mini-display/icons/cat.svg` is `{icon:cat}`. Sets such as
  [Lucide](https://lucide.dev) or [Tabler](https://tabler.io/icons) work as they are. Icons
  have the color of the text around them, and one of your files replaces an included
  icon of the same name.
- **Icon fonts:** with `icon_fonts = icons.ttf, materialdesignicons-webfont.ttf`, every glyph
  that has a name in the font is an icon of that name. Others are `{icon:U+F1EB}`.

`[icons]` gives them other names. The value is a file, a character or a name:

```ini
[icons]
sunny = /usr/share/icons/weather/clear-day.svg
router = U+F0E8
hot = thermometer-alert
```

A metric can choose the icon: with [`as = icon`](#metricname), its value is the name of one.

## Languages

Included are German (`de`), Spanish (`es`), French (`fr`), Japanese (`ja`) and Chinese (`zh`,
`zh_TW`). For another one, print all texts, those of your own pages too, and write the
translations after the `=`:

```bash
sudo mkdir -p /etc/mini-display/lang
mini-display --texts | sudo tee /etc/mini-display/lang/pt.ini
```

`pt_BR` uses `pt_BR.ini`, or else `pt.ini`. What has no translation stays in English. `[text]` in
`config.ini` or a drop-in changes single texts, whatever the language:

```ini
[text]
Memory = RAM
{h}h {m}m = {h}:{m}
```

Names of the machine, of networks and of metrics are never translated, and the values that
`--metrics` prints stay the same. If no font has the letters of a language, all texts stay in
English and a message says so. Pages are always laid out from left to right.

## Metrics

`sudo mini-display --metrics` prints all metrics of the machine with their current
values. Metrics that the hardware does not have are absent. The list has addresses, names of
networks and whatever your own commands supply, so read it before you show it to others.

The program itself sends nothing over the network. Only [commands](#metricname) can.

Those in the first part of this table are [`[metric.NAME]`](#metricname) sections in
`default.ini`, written like your own. A section of the same name in your file replaces one, and
without any key it takes the metric away.

| Metric | |
|---|---|
| `cpu.percent`, `cpu.temp`, `uptime` | |
| `cpu.time.all`, `cpu.time.idle` | Hundredths of a second for each second, of all CPUs together |
| `load.1`, `load.5`, `load.15` | |
| `mem.used`, `mem.available`, `mem.total`, `mem.percent` | |
| `fan.rpm` | Fastest fan known to hwmon |
| `host.name`, `os.name`, `os.kernel`, `board.name` | |
| **Part of the program** | |
| `cpu.N.percent` | Each core of the CPU, from 0 |
| `disk.free`, `disk.percent` | Root file system |
| `disk.NAME.free`, `disk.NAME.percent` | Those in [`[disks]`](#disks) |
| `battery.percent`, `.status`, `.voltage`, `.power` | |
| `battery.icon`, `battery.number` | A battery that is more or less full, or a sign while it charges; and one with the percentage in it, and the sign as well while it charges below 100%. Each is as wide in any state. `status_right = {battery.number}` shows it in the header |
| `charger.online`, `charger.voltage` | 1 while a charger is in use, else 0; and its voltage, if it tells one |
| `power.external` | 1 on external power, else 0. Without a charger that the kernel knows, the state of the battery tells |
| `net.uplink`, `net.type` | Interface and kind of the uplink. Without one, the kind is `No connection` |
| `net.rx_rate`, `net.tx_rate` | Its throughput |
| `net.ip`, `net.ip6`, `net.gateway` | Addresses of the uplink |
| `net.lan_ip` | Address of the inner side, on a router |
| `net.IFACE.rx_rate`, `.tx_rate`, `.ip` | Every interface that is up, such as `net.eth1.ip` |
| `wifi.ssid`, `wifi.signal`, `wifi.icon` | The Wi-Fi network that this machine joined, its signal in dBm, and an icon for that with one to four levels |
| `wifi.ap.ssid`, `wifi.ap.clients` | The networks that this machine offers as an access point, and how many devices joined them |
| `wifi.IFACE.ssid` | The network of every Wi-Fi interface, such as `wifi.wlan0.ssid` |

### `[metric.NAME]`

Adds or replaces a metric. `NAME` may contain dots, but no spaces and none of `: { } | *`. Its
value comes from one of these:

| Source | |
|---|---|
| `command` | What a shell command prints |
| `file` | What a file holds. Several are separated by commas, and `*` stands for any text. `hwmon:NAME/FILE` finds a hwmon device by name, and `thermal:TYPE` a thermal zone |
| `expression` | A calculation with other metrics, whose names are in braces: `100 * {mem.used} / {mem.total}`. It has `+ - * / ^`, functions such as `max({a}, {b})`, `abs`, `round` and `sqrt`, and no value while one of the metrics has none. Bit rates count in bits per second, sizes in bytes and durations in seconds |
| `from` | Another metric, to show it in a different way |

And these keys say what to do with it:

| Key | Default | Meaning |
|---|---|---|
| `pattern` | | [Regular expression](https://docs.rs/regex/latest/regex/#syntax) for the part of a file or an output that counts: what its group in parentheses holds. The numbers of several groups are added up. `^` and `$` stand for the start and the end of a line. Without a pattern, the first line counts |
| `not` | | Values that stand for none, separated by commas |
| `pick` | `first` | Which of several files counts: the `first` that has a value, or the `max`, `min` or `sum` of all. New files are found within ten seconds |
| `rate` | `no` | The number only grows, and its change per second counts |
| `stream` | `no` | The command [keeps running](#streams) |
| `json` | `no` | The command or file holds JSON, which becomes [many metrics](#json) |
| `interval` | | Seconds between runs of the command, 30 by default, or between readings of the file, by default those of [`[system]`](#system) |
| `timeout` | `5` | Seconds until the command is killed, at most 60 |
| `scale`, `offset`, `decimals` | `1`, `0`, `0` | Multiplies the number, adds to it, and rounds it to at most 9 decimals. `scale = 1.8` and `offset = 32` make °F of °C |
| `unit` | | Shown after the value |
| `as` | | `bytes`, `bitrate` (from bits per second) or `duration` (from seconds) chooses a unit that suits the number. `word` translates the value like any [text](#languages), and `icon` shows the [icon](#icons) of that name |

Commands run as root. The unit for systemd confines them: `/home` is hidden, the file
system is read-only but for `/dev`, `/proc` and `/sys`, and there are no extra privileges. Without
systemd, as on OpenWrt, nothing does, so a command can do whatever root can. They run side by side, so a slow one
holds up no other. What a command leaves running in the background is stopped when it ends, unless it has
a process group of its own, such as with `setsid COMMAND &`.

The traffic of a disk in both directions, for example:

```ini
[metric.disk.traffic]
file = /sys/block/nvme0n1/stat
pattern = ^ *\d+ +\d+ +(\d+) +\d+ +\d+ +\d+ +(\d+)
rate = yes
scale = 4096
as = bitrate
```

The kernel counts sectors of 512 bytes, which are 4096 bits.

### Streams

With `stream = yes`, a command does not end: every line that it prints is a new value, shown at
once. That suits programs that wait for something, such as an
[MQTT](https://mqtt.org) client:

```ini
[metric.garden]
command = mosquitto_sub -h broker.example -t garden/temperature
stream = yes
unit = °C
```

With `json = yes` as well, each line is JSON, and values that a line does not have stay as they
were. When the command ends, its values are removed, and it starts again after `interval`
seconds.

### JSON

With `json = yes`, one command or file supplies many metrics. The names that lead to a value are
joined with dots, and list entries are numbered from 0. Characters other than letters,
digits, `-` and `+` become `_`:

```ini
[metric.nas]
command = curl -s http://nas.example/status
json = yes
```

| Printed | Metric |
|---|---|
| `{"temp": 41.5}` | `nas.temp` |
| `{"disks": [{"free space": 12}]}` | `nas.disks.0.free_space` |

These have no units. A second section adds one:

```ini
[metric.nas.space]
from = nas.disks.0.free_space
as = bytes
```

## `[alert]`

Each key is a metric, and its value a limit: `cpu.temp = > 80` or `mem.percent = > 95`.
Beyond it, items that show the metric have the color `alert`, and so has their page's
segment at the top of the screen. The conditions are those of [`[tint]`](#tint), so
`backup.state = != ok` and `battery.percent = < 16 & {power.external} = 0` work as well, but
`{NAME} alert` does not. The defaults are `disk.percent = > 90` and
`battery.percent = < 16`; an empty value removes one.

## `[disks]`

Each key is a name of your choice, and its value a path: `data = /srv` adds
`disk.data.free` and `disk.data.percent` for the file system that holds `/srv`. Use it for
local file systems: one on a network that does not answer would stop all metrics. The service
cannot see `/home`.

## `[system]`

| Key | Default | Meaning |
|---|---|---|
| `interval` | `2` | Seconds between two readings, at most 3600; five times as many while the screen is off |

## `[collect]`

What the program itself supplies: `battery` (with `charger` and `power`), `cpu` (each core), `disk`, `net`
and `wifi`. With `auto`, the default, each runs only while something needs one of its metrics:
a page, the header, a color, another metric that is shown, or [`[screen]`](#screen). A
`[metric.NAME]` section of your own counts as the source of that metric.

`no` turns one off, for example to supply its metrics with a script, and `yes` runs it always.
`--metrics` prints all but those with `no`.

## `[network]`

`uplink` and `lan` name the interfaces when the automatic choice is wrong. The other keys are
patterns for names of interfaces, separated by commas, where `*` stands for any text:

| Key | Default | Meaning |
|---|---|---|
| `lan_first` | `br-lan, br0, lan*` | The inner side of a router, the most likely first |
| `lan_never` | `docker*, br-*, ...` | What the inner side never is |
| `mobile`, `tunnel` | `ww*, ppp*`; `wg*, tun*` | Interfaces of which `net.type` is `WWAN` or `VPN` |
| `hidden` | `veth*` | Interfaces that get no metrics of their own |

The uplink is the interface of the default route with the lowest metric in the main routing
table, as `ip route` lists it. If that leads to a VRF, it is the best one inside of the VRF, and
if main has none, the best one of the other tables. Of several that share the traffic, it is the
first. Traffic that a rule sends elsewhere does not count, and IPv6 only without one for IPv4.

## `[input]`

| Key | Default | Meaning |
|---|---|---|
| `device` | | Names of the button devices, separated by commas, as in `/proc/bus/input/devices`; `*` stands for any text |
| `hold_ms` | `800` | Milliseconds after which a key counts as held, at most 60000 |
| `grab` | `yes` | Keep the keys from other programs, so that logind does not power off |
| `wake_file` | | sysfs attribute that supports `poll(2)`; a value other than 0 wakes the screen |

## `[keys]`

What the keys of the devices in [`[input]`](#input) do. Each key is a code or a name, such as `102` or `KEY_HOME`; [evtest](https://gitlab.freedesktop.org/libevdev/evtest)
shows both. With `hold` after it, it is for when the key is held for `hold_ms`:

```ini
[keys]
102 = page overview
103 = run systemctl restart backup
103 hold = none
```

| Action | |
|---|---|
| `next`, `previous` | Turns the page |
| `page NAME` | Shows `[page.NAME]`, which has to be among the `pages` of [`[ui]`](#ui), if it has something to show |
| `run COMMAND` | Runs a shell command, in the same way as those of [metrics](#metricname). One runs at a time, for at most a minute |
| `off` | Turns the screen off, which is what holding a key does if nothing else is set |
| `none` | Nothing |

The default is `116 = next`, which is the power key, and an empty value takes a key away.
While the screen is off, a key only turns it
on, and holding one for `off` does nothing.

## `[control]`

Other programs can control the display: a rule of udev, a rotary encoder, a cron job, or you
over SSH. The service takes commands at the Unix socket `/run/mini-display/control`, which only
root can write to. On OpenWrt, which has no `/run`, it is `/var/run/mini-display/control`:

```bash
sudo mini-display --send "page network"
```

| Command | |
|---|---|
| `next`, `previous` | Turns the page. While the screen is off, it only turns it on, as a button does |
| `page NAME` | Turns the screen on and shows `[page.NAME]` |
| `wake`, `off` | Turns the screen on or off. `[input]` or `wake` turns it on again |
| `set NAME VALUE` | Sets a [metric](#metrics), which stays until the service stops |
| `clear NAME` | Takes away one that was set |
| `reload` | Reads the settings again. Their pages come a few seconds later |

Each line that a program writes to the socket is a command, answered with a line that is `ok` or
starts with `error:`. `socket` is a path of your own, or `none`. Its default, `auto`, is the file
`control` in the directory that the variable `RUNTIME_DIRECTORY` names; without it, there is no
socket. `--send` takes the path above for `auto`: the one in `/run` if it is there, or else
the one in `/var/run`.

At most 8 programs can be connected. When another one comes, it takes the place of one that sent
nothing for 10 seconds.

Next to the socket is another one, `control.live`. It gives the values and charts of the pages to
whoever connects, and takes nothing. Their format can change with every version, so
only give them to the same one. With `--live`, `--render` and `--screenshot` draw them instead
of measuring:

```bash
sudo mini-display --live=/run/mini-display/control.live --render overview > overview.png
```

`--live` also takes a file with what the socket gave. Without a name, it takes the credential `live` of
systemd, so a program without any rights can show what the display would look like:

```bash
sudo systemd-run --pipe -p DynamicUser=yes -p LoadCredential=live:/run/mini-display/control.live \
    mini-display --live --render overview > overview.png
```

This shows a message, and turns the screen on for it:

```ini
[screen]
wake_on = charger.online, message

[page.message]
item = text? | {message} | size = title
```

```bash
sudo mini-display --send "set message The backup is done"
sudo mini-display --send "page message"
```

## `[units]`

Shows values in another unit. Each key is a unit, followed by the one to show, by what to
multiply and what to add:

```ini
[units]
°C = °F, 1.8, 32
W = mW, 1000
```

This is only for the screen: `--metrics`, [limits](#alert), [`[tint]`](#tint) and the ranges of
bars keep to the first unit. The number keeps as many digits as it has. A translation of the unit in `[text]` applies to the one shown.

## `[display]`

| Key | Drivers | Meaning |
|---|---|---|
| `driver` | | `auto`, `drm`, `fbdev`, `spi`, `command` or `headless`. `auto`, the default, takes the first display that is not larger than `largest` |
| `largest` | auto | The most pixels such a display may have, as a size; default: `1024x600` |
| `device` | all | `/dev/spidevB.C`, `/dev/dri/cardN` (default: the first with a connected display) or `/dev/fbN`. With `auto`, it also tells the driver |
| `command` | command | Shell command that shows the pictures; see [below](#a-display-of-another-program) |
| `connector` | auto, drm | Which display, as in `/sys/class/drm` after the card: `HDMI-A-1`, `DSI-1`. It may have any size |
| `safe_area` | all | Pixels hidden by the case: top right bottom left |
| `width`, `height` | spi, command | Size of the panel before rotation |
| `rotation` | all | `0`, `90`, `180` or `270` |
| `dc`, `reset` | spi | GPIO lines as `chip:line`, the chip by label or name; `reset` may be left out |
| `speed_hz` | spi | SPI clock; default: the device tree's limit |
| `offset_x`, `offset_y` | spi | First visible column and row of the controller, as rotated, at most 4096 |
| `bgr` | spi, fbdev | For panels that show red as blue |
| `mirror_x`, `mirror_y`, `invert` | spi | For panels that need them |
| `init` | spi | Extra setup, repeatable: a command and its parameters in hex, or `delay MS` |

### A display of another program

Some displays, such as USB screens with a protocol of their own, need a program or library
made for them. With `driver = command`, that program only has to show pictures:

```ini
[display]
driver = command
command = python3 /usr/local/lib/my-display.py
width = 480
height = 320
```

Its standard input is one binary [PPM](https://netpbm.sourceforge.net/doc/ppm.html) picture
after another, each of the whole screen: the line `P6`, a line with width and height, the line
`255`, and three bytes for red, green and blue per pixel. A new one comes when something
changed. A slow program misses some, but always gets the newest. In Python:

```python
import sys

pictures = sys.stdin.buffer
while pictures.readline() == b"P6\n":
    width, height = map(int, pictures.readline().split())
    pictures.readline()
    show(width, height, pictures.read(width * height * 3))
```

`show` is up to you. A program that buffers its input, as FFmpeg does, shows a picture only
after several more have come.

A program that ends is started again after five seconds, and so is one that reads nothing for a
minute while a picture waits. When the daemon stops, or the screen
turns off, the last picture is black. The command runs under the same limits as those of
[metrics](#metricname).
