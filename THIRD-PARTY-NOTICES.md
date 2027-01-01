# Third-party notices for Busyholm 0.1.12

Busyholm itself is released under the MIT License (Copyright (c) 2026 Busyholm contributors; the full text is the
LICENSE file in the public repository). The app is built from open source packages made by other people. This page
lists every third-party package that goes into the macOS app, with the licence each one declares.

## Where the full licence texts are

Every release build runs `python3 tools/verify/run.py licenses` (the first step of `app/scripts/build-release.mjs`).
It writes `THIRD-PARTY-NOTICES.txt` with the full licence and copyright text of each package, plus the Fraunces font
licence (`OFL.txt`) and the source code of the MPL-2.0 packages (`third-party-sources.tar.gz`). All three are bundled
inside the app at `Busyholm.app/Contents/Resources/`, and the text is shown in Busyholm under Settings, Third-party
notices. That file was 3,105,359 bytes in this check, so this page lists the packages and points to it instead of
repeating it.

## How this list was made

- Date: 2026-12-31. Source: the Busyholm 0.1.12 source (this repository). Target: `aarch64-apple-darwin` (Apple
  Silicon).
- Rust: `cargo metadata --offline --locked --filter-platform aarch64-apple-darwin`, run on `app/src-tauri/Cargo.toml`
  with `--features collector` (the feature the release build uses) and on the root `Cargo.toml`. "Shipped" means
  reachable through normal dependencies from `busyholm-app` (the app) or `busyholm-shim` (the `busyholm-hook` helper
  bundled beside it). Packages reached only as build-time or test dependencies are listed separately below.
- npm: the three lock files the licence check reads (`package-lock.json`, `app/package-lock.json`,
  `world/art/package-lock.json`), filtered to macOS arm64.
- The licence check read the packages the build had already fetched. It passed: 348 package entries, 0 errors, every
  installed licence text found.
- Lock file SHA-256 in this repository at version 0.1.12:
  - `Cargo.lock`: `11303141e4a784ab795743f706c5e1a0543655b05714e37aef12e329eade7565`
  - `app/src-tauri/Cargo.lock`: `8928a8079f553d35c8fa71196e0ceea6b33cadd3a85e3353ce2fff1fac7212a0`
  - `package-lock.json`: `5b5298870a04754faacd932f74133ae522ad8a5458d9bcfdd24d29556c061a8d`
  - `app/package-lock.json`: `0b1119384116d0faedb10973bff14f72f3080dc680552489739d2fc35f98b356`
  - `world/art/package-lock.json`: `20e211bafdd8e2c68bfa3a952a8f2fa4b89bd18b57e5f6702e3f13033ce6559e`

## Summary of the shipped Rust packages (272)

Licences as each package declares them (SPDX expressions; "OR" means you may pick either licence).

| Licence expression | Packages |
|---|---|
| MIT OR Apache-2.0 | 136 |
| MIT | 44 |
| Apache-2.0 OR MIT | 28 |
| Unicode-3.0 | 18 |
| Zlib OR Apache-2.0 OR MIT | 12 |
| Unlicense OR MIT | 11 |
| MPL-2.0 | 5 |
| BSD-3-Clause | 3 |
| Zlib | 2 |
| MIT OR Zlib OR Apache-2.0 | 2 |
| BSD-3-Clause OR Apache-2.0 | 2 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| BSD-3-Clause AND MIT | 1 |
| BSD-3-Clause OR MIT | 1 |
| Apache-2.0 AND MIT | 1 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | 1 |
| CC0-1.0 | 1 |
| MIT OR Apache-2.0 OR Zlib | 1 |
| Apache-2.0 | 1 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 |

### MPL-2.0 packages

These five are under the Mozilla Public License 2.0. Their unmodified source code is bundled in the app as
`third-party-sources.tar.gz`, and each is also published on crates.io.

- cssparser 0.38.0 (MPL-2.0)
- cssparser-macros 0.7.1 (MPL-2.0)
- dtoa-short 0.3.5 (MPL-2.0)
- option-ext 0.2.0 (MPL-2.0)
- selectors 0.41.0 (MPL-2.0)

### Font

Busyholm bundles a subset of the Fraunces typeface (`ui/src/fonts/Fraunces-SemiBold-Soft.subset.woff2`) under the
SIL Open Font License 1.1. Its copyright line reads:

> Copyright 2018 The Fraunces Project Authors (https://github.com/undercasetype/Fraunces)

The full OFL text ships in the app as `OFL.txt`.

## Every shipped Rust package (272)

Packages marked "build-time macro" are procedural macros: they run while the app is compiled and generate code in it,
but their own code is not in the app. They are listed because the code they generate is.

| Package | Version | Licence | Note |
|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |  |
| aho-corasick | 1.1.5 | Unlicense OR MIT |  |
| alloc-no-stdlib | 3.0.0 | BSD-3-Clause |  |
| alloc-stdlib | 0.3.0 | BSD-3-Clause |  |
| anyhow | 1.0.105 | MIT OR Apache-2.0 |  |
| ascii | 1.1.0 | Apache-2.0 OR MIT |  |
| auto-launch | 0.6.0 | MIT |  |
| base64 | 0.21.7 | MIT OR Apache-2.0 |  |
| base64 | 0.23.1 | MIT OR Apache-2.0 |  |
| bit-set | 0.11.1 | Apache-2.0 OR MIT |  |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT |  |
| bitflags | 2.13.2 | MIT OR Apache-2.0 |  |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 |  |
| block-buffer | 0.12.1 | MIT OR Apache-2.0 |  |
| block2 | 0.6.2 | MIT |  |
| brotli | 9.1.3 | BSD-3-Clause AND MIT |  |
| brotli-decompressor | 6.4.0 | BSD-3-Clause OR MIT |  |
| bs58 | 0.5.1 | MIT OR Apache-2.0 |  |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT |  |
| byteorder | 1.5.0 | Unlicense OR MIT |  |
| byteorder-lite | 0.1.0 | Unlicense OR MIT |  |
| bytes | 1.12.2 | MIT |  |
| camino | 1.2.6 | MIT OR Apache-2.0 |  |
| cargo-platform | 0.3.3 | MIT OR Apache-2.0 |  |
| cargo_metadata | 0.23.1 | MIT |  |
| cfb | 0.14.0 | MIT |  |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 |  |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 |  |
| chrono | 0.4.45 | MIT OR Apache-2.0 |  |
| chunked_transfer | 1.5.0 | MIT OR Apache-2.0 |  |
| const-oid | 0.10.3 | Apache-2.0 OR MIT |  |
| cookie | 0.18.3 | MIT OR Apache-2.0 |  |
| core-foundation | 0.10.1 | MIT OR Apache-2.0 |  |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 |  |
| core-graphics | 0.25.0 | MIT OR Apache-2.0 |  |
| core-graphics-types | 0.2.0 | MIT OR Apache-2.0 |  |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 |  |
| cpufeatures | 0.3.1 | MIT OR Apache-2.0 |  |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 |  |
| crossbeam-channel | 0.5.17 | MIT OR Apache-2.0 |  |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 |  |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 |  |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 |  |
| cssparser | 0.38.0 | MPL-2.0 |  |
| cssparser-macros | 0.7.1 | MPL-2.0 | build-time macro |
| ctor | 1.0.14 | Apache-2.0 OR MIT |  |
| darling | 0.24.1 | MIT |  |
| darling_core | 0.24.1 | MIT |  |
| darling_macro | 0.24.1 | MIT | build-time macro |
| deranged | 0.5.9 | MIT OR Apache-2.0 |  |
| derive_more | 2.1.1 | MIT |  |
| derive_more-impl | 2.1.1 | MIT | build-time macro |
| digest | 0.10.7 | MIT OR Apache-2.0 |  |
| digest | 0.11.3 | MIT OR Apache-2.0 |  |
| dirs | 6.0.0 | MIT OR Apache-2.0 |  |
| dirs | 7.0.0 | MIT OR Apache-2.0 |  |
| dirs-sys | 0.5.0 | MIT OR Apache-2.0 |  |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT |  |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | build-time macro |
| dom_query | 0.30.0 | MIT |  |
| dpi | 0.1.2 | Apache-2.0 AND MIT |  |
| dtoa | 1.0.11 | MIT OR Apache-2.0 |  |
| dtoa-short | 0.3.5 | MPL-2.0 |  |
| dunce | 1.0.5 | CC0-1.0 OR MIT-0 OR Apache-2.0 |  |
| dyn-clone | 1.0.20 | MIT OR Apache-2.0 |  |
| embed_plist | 1.2.2 | MIT OR Apache-2.0 |  |
| equivalent | 1.0.3 | Apache-2.0 OR MIT |  |
| erased-serde | 0.4.11 | MIT OR Apache-2.0 |  |
| errno | 0.3.15 | MIT OR Apache-2.0 |  |
| fastrand | 2.5.0 | Apache-2.0 OR MIT |  |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 |  |
| flate2 | 1.1.11 | MIT OR Apache-2.0 |  |
| fnv | 1.0.7 | Apache-2.0 OR MIT |  |
| foldhash | 0.2.0 | Zlib |  |
| foreign-types | 0.5.0 | MIT OR Apache-2.0 |  |
| foreign-types-macros | 0.2.4 | MIT OR Apache-2.0 | build-time macro |
| foreign-types-shared | 0.3.1 | MIT OR Apache-2.0 |  |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 |  |
| fsevent-sys | 4.1.0 | MIT |  |
| generic-array | 0.14.7 | MIT |  |
| getrandom | 0.2.16 | MIT OR Apache-2.0 |  |
| getrandom | 0.3.4 | MIT OR Apache-2.0 |  |
| getrandom | 0.4.3 | MIT OR Apache-2.0 |  |
| glob | 0.3.4 | MIT OR Apache-2.0 |  |
| global-hotkey | 0.8.0 | Apache-2.0 OR MIT |  |
| hashbrown | 0.12.3 | MIT OR Apache-2.0 |  |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 |  |
| heck | 0.5.0 | MIT OR Apache-2.0 |  |
| hex | 0.4.3 | MIT OR Apache-2.0 |  |
| hmac | 0.12.1 | MIT OR Apache-2.0 |  |
| html5ever | 0.40.1 | MIT OR Apache-2.0 |  |
| http | 1.5.0 | MIT OR Apache-2.0 |  |
| httpdate | 1.0.3 | MIT OR Apache-2.0 |  |
| hybrid-array | 0.4.15 | MIT OR Apache-2.0 |  |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 |  |
| ico | 0.6.0 | MIT |  |
| icu_collections | 2.4.0 | Unicode-3.0 |  |
| icu_locale_core | 2.4.0 | Unicode-3.0 |  |
| icu_normalizer | 2.4.0 | Unicode-3.0 |  |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 |  |
| icu_properties | 2.4.0 | Unicode-3.0 |  |
| icu_properties_data | 2.4.0 | Unicode-3.0 |  |
| icu_provider | 2.4.0 | Unicode-3.0 |  |
| ident_case | 1.0.1 | MIT OR Apache-2.0 |  |
| idna | 1.1.0 | MIT OR Apache-2.0 |  |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT |  |
| image | 0.25.10 | MIT OR Apache-2.0 |  |
| indexmap | 1.9.3 | Apache-2.0 OR MIT |  |
| indexmap | 2.14.2 | Apache-2.0 OR MIT |  |
| infer | 0.22.0 | MIT |  |
| itoa | 1.0.18 | MIT OR Apache-2.0 |  |
| itoa | 1.0.19 | MIT OR Apache-2.0 |  |
| jiff | 0.2.46 | Unlicense OR MIT |  |
| jiff | 1.0.3 | Unlicense OR MIT |  |
| jiff-core | 0.1.8 | Unlicense OR MIT |  |
| jiff-core | 1.0.2 | Unlicense OR MIT |  |
| jiff-static | 1.0.3 | Unlicense OR MIT | build-time macro |
| json-patch | 5.0.0 | MIT OR Apache-2.0 |  |
| jsonptr | 0.8.2 | MIT OR Apache-2.0 |  |
| keyboard-types | 0.7.0 | MIT OR Apache-2.0 |  |
| keyboard-types | 0.8.3 | MIT OR Apache-2.0 |  |
| libc | 0.2.190 | MIT OR Apache-2.0 |  |
| libc | 0.2.191 | MIT OR Apache-2.0 |  |
| litemap | 0.8.3 | Unicode-3.0 |  |
| lock_api | 0.4.14 | MIT OR Apache-2.0 |  |
| log | 0.4.35 | MIT OR Apache-2.0 |  |
| mac-notification-sys | 0.6.15 | MIT OR Apache-2.0 |  |
| markup5ever | 0.40.0 | MIT OR Apache-2.0 |  |
| memchr | 2.8.3 | Unlicense OR MIT |  |
| mime | 0.3.18 | MIT OR Apache-2.0 |  |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 |  |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 |  |
| mio | 1.2.5 | MIT |  |
| moxcms | 0.8.1 | BSD-3-Clause OR Apache-2.0 |  |
| muda | 0.22.0 | Apache-2.0 OR MIT |  |
| new_debug_unreachable | 1.0.6 | MIT |  |
| nix | 0.31.4 | MIT |  |
| notify | 8.2.0 | CC0-1.0 |  |
| notify-rust | 4.19.0 | MIT OR Apache-2.0 |  |
| notify-types | 2.3.1 | MIT OR Apache-2.0 |  |
| num-conv | 0.2.2 | MIT OR Apache-2.0 |  |
| num-traits | 0.2.19 | MIT OR Apache-2.0 |  |
| objc2 | 0.6.5 | MIT |  |
| objc2-app-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-core-graphics | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-encode | 4.1.0 | MIT |  |
| objc2-exception-helper | 0.1.1 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-foundation | 0.3.2 | MIT |  |
| objc2-io-surface | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-quartz-core | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-security | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-service-management | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| objc2-web-kit | 0.3.2 | Zlib OR Apache-2.0 OR MIT |  |
| once_cell | 1.21.4 | MIT OR Apache-2.0 |  |
| option-ext | 0.2.0 | MPL-2.0 |  |
| os_info | 3.15.0 | MIT |  |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 |  |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 |  |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 |  |
| phf | 0.14.0 | MIT |  |
| phf_generator | 0.14.0 | MIT |  |
| phf_macros | 0.14.0 | MIT | build-time macro |
| phf_shared | 0.14.0 | MIT |  |
| pin-project-lite | 0.2.18 | Apache-2.0 OR MIT |  |
| plist | 1.10.5 | MIT |  |
| png | 0.18.1 | MIT OR Apache-2.0 |  |
| potential_utf | 0.1.6 | Unicode-3.0 |  |
| powerfmt | 0.2.1 | MIT OR Apache-2.0 |  |
| precomputed-hash | 0.1.1 | MIT |  |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 |  |
| pxfm | 0.1.30 | BSD-3-Clause OR Apache-2.0 |  |
| quick-xml | 0.42.0 | MIT |  |
| quote | 1.0.47 | MIT OR Apache-2.0 |  |
| rand | 0.10.4 | MIT OR Apache-2.0 |  |
| rand_core | 0.10.1 | MIT OR Apache-2.0 |  |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib |  |
| ref-cast | 1.0.27 | MIT OR Apache-2.0 |  |
| ref-cast-impl | 1.0.27 | MIT OR Apache-2.0 | build-time macro |
| regex | 1.13.2 | MIT OR Apache-2.0 |  |
| regex-automata | 0.4.19 | MIT OR Apache-2.0 |  |
| regex-syntax | 0.8.12 | MIT OR Apache-2.0 |  |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT |  |
| same-file | 1.0.6 | Unlicense OR MIT |  |
| schemars | 0.8.22 | MIT |  |
| schemars | 0.9.0 | MIT |  |
| schemars | 1.2.3 | MIT |  |
| schemars_derive | 0.8.22 | MIT | build-time macro |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 |  |
| selectors | 0.41.0 | MPL-2.0 |  |
| semver | 1.0.28 | MIT OR Apache-2.0 |  |
| serde | 1.0.229 | MIT OR Apache-2.0 |  |
| serde-untagged | 0.1.9 | MIT OR Apache-2.0 |  |
| serde_core | 1.0.229 | MIT OR Apache-2.0 |  |
| serde_derive | 1.0.229 | MIT OR Apache-2.0 | build-time macro |
| serde_derive_internals | 0.29.1 | MIT OR Apache-2.0 |  |
| serde_json | 1.0.154 | MIT OR Apache-2.0 |  |
| serde_repr | 0.1.21 | MIT OR Apache-2.0 | build-time macro |
| serde_spanned | 1.1.3 | MIT OR Apache-2.0 |  |
| serde_with | 3.25.0 | MIT OR Apache-2.0 |  |
| serde_with_macros | 3.25.0 | MIT OR Apache-2.0 | build-time macro |
| serialize-to-javascript | 0.1.2 | MIT OR Apache-2.0 |  |
| serialize-to-javascript-impl | 0.1.2 | MIT OR Apache-2.0 | build-time macro |
| servo_arc | 0.5.0 | MIT OR Apache-2.0 |  |
| sha2 | 0.10.9 | MIT OR Apache-2.0 |  |
| sha2 | 0.11.2 | MIT OR Apache-2.0 |  |
| signal-hook-registry | 1.4.8 | MIT OR Apache-2.0 |  |
| simd-adler32 | 0.3.10 | MIT |  |
| siphasher | 1.0.4 | MIT OR Apache-2.0 |  |
| smallvec | 1.16.6 | MIT OR Apache-2.0 |  |
| smappservice-rs | 0.1.3 | MIT |  |
| socket2 | 0.6.5 | MIT OR Apache-2.0 |  |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 |  |
| string_cache | 0.11.0 | MIT OR Apache-2.0 |  |
| strsim | 0.11.1 | MIT |  |
| subtle | 2.6.1 | BSD-3-Clause |  |
| swift-rs | 1.0.9 | MIT OR Apache-2.0 |  |
| syn | 2.0.119 | MIT OR Apache-2.0 |  |
| syn | 3.0.10 | MIT OR Apache-2.0 |  |
| synstructure | 0.14.0 | MIT |  |
| tao | 0.38.0 | Apache-2.0 |  |
| tauri | 2.12.7 | Apache-2.0 OR MIT |  |
| tauri-codegen | 2.7.6 | Apache-2.0 OR MIT |  |
| tauri-macros | 2.7.6 | Apache-2.0 OR MIT | build-time macro |
| tauri-plugin-autostart | 2.7.0 | Apache-2.0 OR MIT |  |
| tauri-plugin-global-shortcut | 2.4.1 | Apache-2.0 OR MIT |  |
| tauri-runtime | 2.12.4 | Apache-2.0 OR MIT |  |
| tauri-runtime-wry | 2.12.5 | Apache-2.0 OR MIT |  |
| tauri-utils | 2.10.4 | Apache-2.0 OR MIT |  |
| tendril | 0.5.1 | MIT OR Apache-2.0 |  |
| thiserror | 2.0.21 | MIT OR Apache-2.0 |  |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | build-time macro |
| time | 0.3.55 | MIT OR Apache-2.0 |  |
| time-core | 0.1.9 | MIT OR Apache-2.0 |  |
| time-macros | 0.2.32 | MIT OR Apache-2.0 | build-time macro |
| tiny_http | 0.12.0 | MIT OR Apache-2.0 |  |
| tinystr | 0.8.5 | Unicode-3.0 |  |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT |  |
| tokio | 1.54.1 | MIT |  |
| toml | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 |  |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 |  |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 |  |
| toml_writer | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 |  |
| tracing | 0.1.44 | MIT |  |
| tracing-attributes | 0.1.31 | MIT | build-time macro |
| tracing-core | 0.1.36 | MIT |  |
| tray-icon | 0.27.0 | MIT OR Apache-2.0 |  |
| typeid | 1.0.3 | MIT OR Apache-2.0 |  |
| typenum | 1.20.1 | MIT OR Apache-2.0 |  |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |  |
| unicode-segmentation | 1.13.3 | MIT OR Apache-2.0 |  |
| url | 2.5.9 | MIT OR Apache-2.0 |  |
| urlpattern | 0.6.0 | MIT |  |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT |  |
| utf_types | 1.0.0 | Apache-2.0 OR MIT |  |
| uuid | 1.29.3 | Apache-2.0 OR MIT |  |
| walkdir | 2.5.1 | Unlicense OR MIT |  |
| web-time | 1.1.0 | MIT OR Apache-2.0 |  |
| web_atoms | 0.3.0 | MIT OR Apache-2.0 |  |
| window-vibrancy | 0.8.1 | Apache-2.0 OR MIT |  |
| winnow | 1.0.5 | MIT |  |
| writeable | 0.6.4 | Unicode-3.0 |  |
| wry | 0.58.2 | Apache-2.0 OR MIT |  |
| yoke | 0.8.4 | Unicode-3.0 |  |
| yoke-derive | 0.8.4 | Unicode-3.0 | build-time macro |
| zerofrom | 0.1.8 | Unicode-3.0 |  |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | build-time macro |
| zerotrie | 0.2.5 | Unicode-3.0 |  |
| zerovec | 0.11.9 | Unicode-3.0 |  |
| zerovec-derive | 0.11.7 | Unicode-3.0 | build-time macro |
| zlib-rs | 0.6.9 | Zlib |  |
| zmij | 1.0.23 | MIT |  |

## Rust packages used only to build or test (53, not shipped)

These appear in the lock files for this target but are reached only as build scripts, the OpenCode SQLite poll that is
switched off in this version, or test dependencies. They are also listed in the in-app notices file, which covers
the whole locked tree.

| Package | Version | Licence |
|---|---|---|
| autocfg | 1.5.1 | Apache-2.0 OR MIT |
| bit-set | 0.8.0 | Apache-2.0 OR MIT |
| bit-vec | 0.8.0 | Apache-2.0 OR MIT |
| cargo-platform | 0.1.9 | MIT OR Apache-2.0 |
| cargo_metadata | 0.19.2 | MIT |
| cargo_toml | 1.0.1 | Apache-2.0 OR MIT |
| cc | 1.8.0 | MIT OR Apache-2.0 |
| cc | 1.12.0 | MIT OR Apache-2.0 |
| cfg_aliases | 0.2.2 | MIT |
| cssparser | 0.37.0 | MPL-2.0 |
| dom_query | 0.28.0 | MIT |
| embed-resource | 3.0.12 | MIT |
| errno | 0.3.14 | MIT OR Apache-2.0 |
| fallible-iterator | 0.3.0 | MIT OR Apache-2.0 |
| fallible-streaming-iterator | 0.1.9 | MIT OR Apache-2.0 |
| find-msvc-tools | 0.1.14 | MIT OR Apache-2.0 |
| find-msvc-tools | 0.1.16 | MIT OR Apache-2.0 |
| hashbrown | 0.17.1 | MIT OR Apache-2.0 |
| hashlink | 0.12.2 | MIT OR Apache-2.0 |
| html5ever | 0.39.0 | MIT OR Apache-2.0 |
| json-patch | 4.2.0 | MIT OR Apache-2.0 |
| jsonptr | 0.7.1 | MIT OR Apache-2.0 |
| libsqlite3-sys | 0.40.0 | MIT |
| log | 0.4.34 | MIT OR Apache-2.0 |
| markup5ever | 0.39.0 | MIT OR Apache-2.0 |
| notify-types | 2.1.0 | MIT OR Apache-2.0 |
| phf | 0.13.1 | MIT |
| phf_codegen | 0.13.1 | MIT |
| phf_codegen | 0.14.0 | MIT |
| phf_generator | 0.13.1 | MIT |
| phf_macros | 0.13.1 | MIT |
| phf_shared | 0.13.1 | MIT |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 |
| rusqlite | 0.43.0 | MIT |
| rustc_version | 0.4.1 | MIT OR Apache-2.0 |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| selectors | 0.38.0 | MPL-2.0 |
| servo_arc | 0.4.3 | MIT OR Apache-2.0 |
| shlex | 2.0.1 | MIT OR Apache-2.0 |
| smallvec | 1.16.3 | MIT OR Apache-2.0 |
| static_vcruntime | 3.0.0 | MIT OR Apache-2.0 OR Zlib |
| string_cache | 0.9.0 | MIT OR Apache-2.0 |
| string_cache_codegen | 0.6.1 | MIT OR Apache-2.0 |
| string_cache_codegen | 0.11.2 | MIT OR Apache-2.0 |
| syn | 3.0.8 | MIT OR Apache-2.0 |
| tauri-build | 2.7.6 | Apache-2.0 OR MIT |
| tauri-plugin | 2.7.4 | Apache-2.0 OR MIT |
| tauri-winres | 0.3.7 | MIT |
| tempfile | 3.27.0 | MIT OR Apache-2.0 |
| vcpkg | 0.2.15 | MIT OR Apache-2.0 |
| version_check | 0.9.5 | MIT OR Apache-2.0 |
| walkdir | 2.5.0 | Unlicense OR MIT |
| web_atoms | 0.2.6 | MIT OR Apache-2.0 |

## npm packages (13, not shipped as code)

The app pages are plain JavaScript assembled by `app/scripts/assemble-frontend.mjs`. The npm packages are build
tools (TypeScript, esbuild, the Tauri command line tool) and, for `ajv` and its four helpers, the schema validator
that the contract tests use. The app's own code imports the contracts package only as TypeScript types
(`import type`, removed when compiled), and a text search of the built pages in `app/dist` on 2026-12-25 found no
`ajv` code. They are listed here, with their licences, because the in-app notices file covers them too.

| Package | Version | Licence | Lock file | Dev only |
|---|---|---|---|---|
| @esbuild/darwin-arm64 | 0.28.2 | MIT | `world/art/package-lock.json` | yes |
| @tauri-apps/cli | 2.12.2 | Apache-2.0 OR MIT | `app/package-lock.json` | yes |
| @tauri-apps/cli-darwin-arm64 | 2.12.2 | Apache-2.0 OR MIT | `app/package-lock.json` | yes |
| @types/node | 24.19.2 | MIT | `package-lock.json` | yes |
| @typescript/typescript-darwin-arm64 | 7.0.2 | Apache-2.0 | `package-lock.json` | yes |
| ajv | 8.20.0 | MIT | `package-lock.json` | no |
| esbuild | 0.28.2 | MIT | `world/art/package-lock.json` | yes |
| fast-deep-equal | 3.1.3 | MIT | `package-lock.json` | no |
| fast-uri | 3.1.9 | BSD-3-Clause | `package-lock.json` | no |
| json-schema-traverse | 1.0.0 | MIT | `package-lock.json` | no |
| require-from-string | 2.0.2 | MIT | `package-lock.json` | no |
| typescript | 7.0.2 | Apache-2.0 | `package-lock.json` | yes |
| undici-types | 7.24.6 | MIT | `package-lock.json` | yes |
