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
