# Nodus CLI 开源协议与第三方依赖登记

作者：可莉唯一的狗

## 随附 Core 二进制许可

随附的 Nodus Core 最小构建二进制按 **MIT** 许可使用。许可全文与版权声明放在/core/{版本号}/目录内。该目录用于交付二进制、许可文件及版本与校验清单，不包含私有 Core 项目目录或源码。Core 二进制所含第三方组件的许可原文及声明保留于 [notices/](notices/)。

## 一、Nodus CLI 直接依赖选用许可登记

| 组件 | 上游 SPDX 许可表达式 | Nodus-CLI 实际选用许可 | 项目地址 |
| --- | --- | --- | --- |
| `qrcodegen` | `MIT` | `MIT` | [qrcodegen](https://github.com/nayuki/QR-Code-generator) |
| `serde` | `MIT OR Apache-2.0` | `MIT` | [serde](https://github.com/serde-rs/serde) |
| `serde_json` | `MIT OR Apache-2.0` | `MIT` | [serde_json](https://github.com/serde-rs/json) |
| `zeroize` | `Apache-2.0 OR MIT` | `MIT` | [zeroize](https://github.com/RustCrypto/utils) |
| `nix` | `MIT` | `MIT` | [nix](https://github.com/nix-rust/nix) |
| `tokio` | `MIT` | `MIT` | [tokio](https://github.com/tokio-rs/tokio) |

## 二、Nodus CLI 传递依赖选用许可登记

按当前 Linux 构建依赖图登记；所需许可证原文、版权及 NOTICE 保留于 `notices/`。

| 组件 | 上游 SPDX 许可表达式 | Nodus-CLI 实际选用许可 | 项目地址 |
| --- | --- | --- | --- |
| `bitflags` | `MIT OR Apache-2.0` | `MIT` | [bitflags](https://github.com/bitflags/bitflags) |
| `cfg-if` | `MIT OR Apache-2.0` | `MIT` | [cfg-if](https://github.com/rust-lang/cfg-if) |
| `cfg_aliases` | `MIT` | `MIT` | [cfg_aliases](https://github.com/katharostech/cfg_aliases) |
| `itoa` | `MIT OR Apache-2.0` | `MIT` | [itoa](https://github.com/dtolnay/itoa) |
| `libc` | `MIT OR Apache-2.0` | `MIT` | [libc](https://github.com/rust-lang/libc) |
| `memchr` | `Unlicense OR MIT` | `MIT` | [memchr](https://github.com/BurntSushi/memchr) |
| `mio` | `MIT` | `MIT` | [mio](https://github.com/tokio-rs/mio) |
| `pin-project-lite` | `Apache-2.0 OR MIT` | `MIT` | [pin-project-lite](https://github.com/taiki-e/pin-project-lite) |
| `proc-macro2` | `MIT OR Apache-2.0` | `MIT` | [proc-macro2](https://github.com/dtolnay/proc-macro2) |
| `quote` | `MIT OR Apache-2.0` | `MIT` | [quote](https://github.com/dtolnay/quote) |
| `serde_core` | `MIT OR Apache-2.0` | `MIT` | [serde_core](https://github.com/serde-rs/serde) |
| `serde_derive` | `MIT OR Apache-2.0` | `MIT` | [serde_derive](https://github.com/serde-rs/serde) |
| `socket2` | `MIT OR Apache-2.0` | `MIT` | [socket2](https://github.com/rust-lang/socket2) |
| `syn` | `MIT OR Apache-2.0` | `MIT` | [syn](https://github.com/dtolnay/syn) |
| `unicode-ident` | `(MIT OR Apache-2.0) AND Unicode-3.0` | `MIT AND Unicode-3.0` | [unicode-ident](https://github.com/dtolnay/unicode-ident) |
| `zeroize_derive` | `Apache-2.0 OR MIT` | `MIT` | [zeroize_derive](https://github.com/RustCrypto/utils) |
| `zmij` | `MIT` | `MIT` | [zmij](https://github.com/dtolnay/zmij) |

Core 二进制的第三方许可材料随对应版本维护，与 CLI 的 Cargo 依赖登记分别核对。实际构建组件、版本及原文文件的 SHA-256 登记在 [Core 资产清单](core/1.0.0/manifest.json) 的 `third_party` 中；各架构通过 `third_party_components` 关联适用组件。原文及适用的嵌套版权声明存放在 `notices/<组件>-<版本>/`，打包前及复制到包内后均须通过完整性核验。

## 独立 Nodus Core 配套组件补充

本次随包 Core 的既有依赖，沿用上游宽松许可；实际架构清单和原文校验见 core/1.0.0/manifest.json。未给 CLI 增加 Rust 依赖。

| 组件 | 许可表达式 | 项目 |
| --- | --- | --- |
| aho-corasick@1.1.4 | Unlicense OR MIT | [上游](https://github.com/BurntSushi/aho-corasick) |
| bindgen@0.72.1 | BSD-3-Clause | [上游](https://github.com/rust-lang/rust-bindgen) |
| bit-vec@0.9.1 | Apache-2.0 OR MIT | [上游](https://github.com/contain-rs/bit-vec) |
| capnp@0.28.3 | MIT | [上游](https://github.com/capnproto/capnproto-rust) |
| cexpr@0.6.0 | Apache-2.0/MIT | [上游](https://github.com/jethrogb/rust-cexpr) |
| clang-sys@1.9.1 | Apache-2.0 | [上游](https://github.com/KyleMayes/clang-sys) |
| convert_case@0.12.0 | MIT | [上游](https://github.com/rutrum/convert-case) |
| ctutils@0.4.8 | Apache-2.0 OR MIT | [上游](https://github.com/RustCrypto/utils) |
| either@1.19.0 | MIT OR Apache-2.0 | [上游](https://github.com/rayon-rs/either) |
| glob@0.3.4 | MIT OR Apache-2.0 | [上游](https://github.com/rust-lang/glob) |
| indexmap@2.14.2 | Apache-2.0 OR MIT | [上游](https://github.com/indexmap-rs/indexmap) |
| itertools@0.13.0 | MIT OR Apache-2.0 | [上游](https://github.com/rust-itertools/itertools) |
| libloading@0.8.9 | ISC | [上游](https://github.com/nagisa/rust_libloading/) |
| log@0.4.34 | MIT OR Apache-2.0 | [上游](https://github.com/rust-lang/log) |
| ml-dsa@0.1.2 | Apache-2.0 OR MIT | [上游](https://github.com/RustCrypto/signatures) |
| ml-kem@0.3.4 | Apache-2.0 OR MIT | [上游](https://github.com/RustCrypto/KEMs) |
| module-lattice@0.2.4 | Apache-2.0 OR MIT | [上游](https://github.com/RustCrypto/KEMs) |
| prettyplease@0.2.37 | MIT OR Apache-2.0 | [上游](https://github.com/dtolnay/prettyplease) |
| proc-macro-crate@3.5.0 | MIT OR Apache-2.0 | [上游](https://github.com/bkchr/proc-macro-crate) |
| regex@1.13.1 | MIT OR Apache-2.0 | [上游](https://github.com/rust-lang/regex) |
| relative-path@2.0.2 | MIT OR Apache-2.0 | [上游](https://github.com/udoprog/relative-path) |
| rquickjs-macro@0.14.0 | MIT | [上游](https://github.com/DelSkayn/rquickjs.git) |
| sha3@0.12.0 | MIT OR Apache-2.0 | [上游](https://github.com/RustCrypto/hashes) |
| shake@0.1.0 | MIT OR Apache-2.0 | [上游](https://github.com/RustCrypto/XOFs) |
| shlex@1.3.0 | MIT OR Apache-2.0 | [上游](https://github.com/comex/rust-shlex) |
| signature@3.0.0 | Apache-2.0 OR MIT | [上游](https://github.com/RustCrypto/traits) |
| sponge-cursor@0.1.0 | MIT OR Apache-2.0 | [上游](https://github.com/RustCrypto/utils) |
| toml_datetime@1.1.1+spec-1.1.0 | MIT OR Apache-2.0 | [上游](https://github.com/toml-rs/toml) |
| toml_edit@0.25.15+spec-1.1.0 | MIT OR Apache-2.0 | [上游](https://github.com/toml-rs/toml) |
| toml_parser@1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | [上游](https://github.com/toml-rs/toml) |
| unicode-segmentation@1.13.3 | MIT OR Apache-2.0 | [上游](https://github.com/unicode-rs/unicode-segmentation) |
| winnow@1.0.4 | MIT | [上游](https://github.com/winnow-rs/winnow) |
