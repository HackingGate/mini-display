#!/bin/sh
# Draws pages.png, the picture in README.md, with sample values. It needs
# ImageMagick, and a font with Japanese characters.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
cargo build --quiet --locked

# draw NAME PAGE SIZE [FILE]: with the settings from stdin, and with FILE in conf.d.
draw() {
    mkdir -p "$work/$1/conf.d"
    cat >"$work/$1/config.ini"
    [ $# -lt 4 ] || cp "$4" "$work/$1/conf.d/"
    LC_ALL=C.UTF-8 cargo run --quiet --locked -- --data data --board none --config "$work/$1/config.ini" \
        --demo --render "$2" --size "$3" >"$work/$1.png"
}

draw overview overview 240x320 </dev/null
printf '[ui]\nstatus_left = {time:%%H:%%M}\nstatus_right = {battery.number}\n' | draw power power 240x320
# As in examples/wifi-qr.ini, whose command would need an access point.
draw wifi wifi 240x320 <<'EOF'
[page.wifi]
title = Wi-Fi
item = qr | WIFI:T:WPA;S:Example;P:example password;;
item = text | {wifi.ap.ssid} | align = center
EOF
draw network network 480x320 </dev/null
printf '[ui]\ntheme = light\n' | draw light overview 240x320
printf '[ui]\ntheme = contrast\n' | draw contrast power 240x320
printf '[ui]\nlanguage = ja\n' | draw japanese system 240x320
draw traffic traffic 480x320 docs/examples/traffic.ini </dev/null

cd "$work"
magick montage overview.png power.png wifi.png network.png light.png contrast.png \
    japanese.png traffic.png -tile 4x2 -geometry +8+8 -background '#7f868d' -strip pages.png
cd - >/dev/null
mv "$work/pages.png" docs/pages.png
