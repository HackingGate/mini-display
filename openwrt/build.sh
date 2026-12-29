#!/bin/bash
# Builds the package with the SDK of OpenWrt, for a target such as x86/64 or
# rockchip/armv8: openwrt/build.sh TARGET [DIRECTORY FOR THE PACKAGE]
#
# openwrt/build.sh --release only prints the release of OpenWrt that it would take.
#
# The package asks for the compiler of OpenWrt's feed, which the feed builds from
# source, with LLVM. This takes the same version as Rust publishes it instead.
#
# The keys that sign what this downloads are in openwrt/keys. A series of releases that
# is signed with another key needs that one there first; see openwrt/keys/README.md.
#
# OPENWRT_RELEASE names a release, such as 25.12.7. Without it, the stable one counts.
set -euo pipefail
target=$1
root=$(cd "$(dirname "$0")/.." && pwd)
site=https://downloads.openwrt.org
# Gives up on a server that does not answer, or sends next to nothing for a minute.
get() {
    curl -sSfL --connect-timeout 30 --speed-limit 1000 --speed-time 60 --retry 2 "$@"
}
release=${OPENWRT_RELEASE:-$(get "$site/.versions.json" |
    sed -n 's/.*"stable_version": *"\([^"]*\)".*/\1/p')}
[ -n "$release" ]
if [ "$target" = --release ]; then
    echo "$release"
    exit
fi
work=${OPENWRT_WORK:-$root/target/openwrt}
out=$(realpath -m "${2:-$work/packages}")
files=$site/releases/$release/targets/$target
rust=https://static.rust-lang.org/dist
mkdir -p "$work/dl" "$out"
cd "$work/dl"

# fetch URL SUM
fetch() {
    local name=${1##*/}
    sha256sum --status -c <<<"$2  $name" 2>/dev/null || get -O "$1"
    sha256sum --quiet -c <<<"$2  $name"
}

# signed KEY FILE SIGNATURE: ends the script unless the key, and no other, signed the file.
# A checksum from where the file is from only tells that it arrived whole.
signed() {
    gpg --batch --yes --dearmor -o "$work/$1.gpg" "$root/openwrt/keys/$1.asc"
    gpgv --keyring "$work/$1.gpg" "$3" "$2"
}

sums=$work/sha256sums-${target//\//-}
for end in "" .asc; do get -o "$sums$end" "$files/sha256sums$end"; done
signed openwrt "$sums" "$sums.asc"
read -r sum sdk < <(sed -n 's/ \*\(openwrt-sdk-.*\)/ \1/p' "$sums")
fetch "$files/$sdk" "$sum"
tree=$work/$release-${target//\//-}
if [ ! -e "$tree/feeds/packages" ]; then
    rm -rf "$tree"
    mkdir "$tree"
    tar xf "$sdk" -C "$tree" --strip-components=1
    (cd "$tree" && ./scripts/feeds update packages)
fi

ln -sfn "$root/openwrt/mini-display" "$tree/package/mini-display"
make -C "$tree" defconfig

version=$(sed -n 's/^PKG_VERSION:=//p' "$tree/feeds/packages/lang/rust/Makefile")
# The name that Rust has for the target.
arch=$(make -s --no-print-directory -C "$tree" -f - TOPDIR="$tree" name <<'MAKE'
include $(TOPDIR)/rules.mk
include $(TOPDIR)/feeds/packages/lang/rust/rust-values.mk
name:
	@echo $(RUSTC_TARGET_ARCH)
MAKE
)
# Apart from the SDK, whose own C library would not suit it.
toolchain=$work/rust-$version
for name in "rust-$version-x86_64-unknown-linux-gnu" "rust-std-$version-$arch"; do
    [ ! -e "$toolchain/$name" ] || continue
    read -r sum _ < <(get "$rust/$name.tar.xz.sha256")
    fetch "$rust/$name.tar.xz" "$sum"
    get -o "$work/$name.asc" "$rust/$name.tar.xz.asc"
    signed rust "$name.tar.xz" "$work/$name.asc"
    unpacked=$(mktemp -d -p "$work")
    tar xf "$name.tar.xz" -C "$unpacked" --strip-components=1
    "$unpacked/install.sh" --prefix="$toolchain" --disable-ldconfig --without=rust-docs >/dev/null
    rm -rf "$unpacked"
    touch "$toolchain/$name"
done
export PATH=$toolchain/bin:$PATH

cd "$tree"
make package/mini-display/clean package/mini-display/compile -j"$(nproc)" V=s
# Packages of different processors have the same name.
for package in bin/packages/*/*/mini-display[-_]*; do
    processor=$(cut -d / -f 3 <<<"$package")
    mkdir -p "$out/$release/$processor"
    cp -v "$package" "$out/$release/$processor/"
done
