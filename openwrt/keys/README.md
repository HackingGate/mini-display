# Keys

`openwrt/build.sh` takes only what these keys signed.

| File | Fingerprint | Signs | From |
|---|---|---|---|
| `openwrt.asc` | `8A8BC12F46B836C0F9CDB36F1D53D1877742E911` | The checksums of [OpenWrt](https://openwrt.org) 25.12, with its subkey `92C561DE55AE6552F3C736B82B0151090606D1D9` | [openwrt/keyring](https://github.com/openwrt/keyring) |
| `rust.asc` | `108F66205EAEB0AAA8DD5E1C85AB96E6FA1BE5FE` | The archives of [Rust](https://www.rust-lang.org) | [static.rust-lang.org](https://static.rust-lang.org/rust-key.gpg.ascii) |

A new key comes from somewhere else than what it signs. Compare its fingerprint in two places, such
as the repository above and [keys.openpgp.org](https://keys.openpgp.org).
