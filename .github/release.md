The [README](https://github.com/HackingGate/mini-display#readme) shows what mini-display looks like, and what it was tested on.

## Which file

| System | Processor | File |
|---|---|---|
| Debian 13 or newer, Ubuntu 24.04 or newer | 64-bit PC (x86-64) | `mini-display_{version}_amd64.deb` |
| Debian 13 or newer, Ubuntu 24.04 or newer | 64-bit ARM | `mini-display_{version}_arm64.deb` |
| OpenWrt {openwrt_series} | 64-bit PC (`x86_64`) | `mini-display-{version}-r1_openwrt-{openwrt}_x86_64.apk` |
| OpenWrt {openwrt_series} | 64-bit ARM (`aarch64_generic`) | `mini-display-{version}-r1_openwrt-{openwrt}_aarch64_generic.apk` |

For any other system, [build it from the source](https://github.com/HackingGate/mini-display#install).

## Install

On Debian and Ubuntu, in the directory with the file:

```bash
sudo apt install ./mini-display_{version}_*.deb
```

On OpenWrt, in the directory with the file:

```bash
apk add --allow-untrusted ./mini-display-{version}-r1_*.apk
```

This compares the files with `SHA256SUMS`:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```
