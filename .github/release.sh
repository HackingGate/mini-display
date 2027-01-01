#!/bin/sh
# Makes what a release publishes: files/ and notes.md in OUT, from the packages
# of the Build workflow, with one directory for each of its artifacts.
#
# Usage: release.sh PACKAGES OUT
#        release.sh --check TAG    whether the sources are the version of the tag
set -eu
here=$(dirname "$0")
version=$(sed -n '/^\[package\]/,/^\[dep/s/^version = "\(.*\)"/\1/p' "$here/../Cargo.toml")
logged=$(sed -n '1s/.*(\(.*\)).*/\1/p' "$here/../debian/changelog")
fail() {
    echo "$*" >&2
    exit 1
}
[ "$version" = "$logged" ] || fail "Cargo.toml has version $version, debian/changelog $logged"
if [ "$1" = --check ]; then
    [ "$2" = "v$version" ] || fail "the tag is $2, and the version $version"
    exit
fi

mkdir -p "$2/files"
cp "$1"/mini-display-*/*.deb "$2/files"
for package in "$1"/mini-display-openwrt-*/*/*/*.apk; do
    processor=$(basename "$(dirname "$package")")
    openwrt=$(basename "$(dirname "$(dirname "$package")")")
    # Packages of different processors have the same name.
    cp "$package" "$2/files/$(basename "$package" .apk)_openwrt-${openwrt}_$processor.apk"
done
changes=$(sed -n '2,/^ -- /{/^ -- /!p;}' "$here/../debian/changelog" | sed 's/^  //')
sed "s/{version}/$version/g; s/{openwrt}/$openwrt/g; s/{openwrt_series}/${openwrt%.*}/g" \
    "$here/release.md" >"$2/notes.md"
printf '\n## Changes\n%s\n' "$changes" >>"$2/notes.md"
grep -qF "| OpenWrt ${openwrt%.*} |" "$here/../README.md" ||
    fail "README.md does not name OpenWrt ${openwrt%.*} among what was tested"
cd "$2/files"
for file in *; do
    grep -qF "\`$file\`" ../notes.md || fail "the notes do not name $file"
done
for file in $(grep -o '^|.*`mini-display[^`]*`' ../notes.md | sed 's/.*`\(.*\)`/\1/'); do
    [ -e "$file" ] || fail "there is no $file, which the notes name"
done
sha256sum -- * >../SHA256SUMS
mv ../SHA256SUMS .
