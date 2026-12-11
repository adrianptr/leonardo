<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/leonardo-logo-white.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/logo/leonardo-logo-black.png">
    <img src="assets/logo/leonardo-logo-black.png" alt="Leonardo" width="320">
  </picture>
</p>

<p align="center"><strong>Beyond Imagination</strong></p>

<p align="center">An operating system written in JavaScript.</p>

---

## About

Leonardo is an experimental research project that aims to create something relatively impossible: a complete operating system where drivers, scheduler and every core component are written in JavaScript, running on Mantis, a bootable JavaScript engine written from scratch. Rust or assembly are used only for the engine and the boot phase.

## Goals

- Bootable on x64 (Intel and AMD) and ARM, including smartphones and tablets
- Multitasking
- GPU accelerated graphics engine, with a lightweight graphics mode as fallback
- No runtime dependencies

## Mantis

Mantis is the JavaScript engine of Leonardo. It is written from scratch in Rust with no dependencies, and it is built around a fast register based bytecode virtual machine. The core is `no_std`, so the same code runs on the bare metal kernel, runs applications, and will later ship as a standalone runtime with a command line shell for Windows, macOS and Linux. Its source lives in the [mantis](mantis) folder.

## Screenshot

<p align="center">
  <img src="assets/screenshots/hello.png" alt="Leonardo booting in QEMU" width="640">
</p>

## Status

Version 0.0.0. A minimal UEFI image boots in QEMU and prints the Leonardo banner. See [ROADMAP.md](ROADMAP.md) for progress.

## Building

Prerequisites on Linux

- Rust nightly toolchain via rustup (the repository pins it in rust-toolchain.toml, with the x86_64 and aarch64 UEFI targets)
- QEMU (qemu-system-x86_64)
- OVMF firmware (on Debian based systems the package ovmf, files in /usr/share/OVMF)

Commands

```
cargo xtask build            # build the UEFI boot application and lay out target/esp
cargo xtask run              # start Leonardo in QEMU, serial output on the terminal
cargo xtask run --headless   # same, without a window
cargo xtask test             # Mantis unit tests on the host
cargo xtask check            # formatting and lint checks
```

More details in [docs/building.md](docs/building.md).

## Documentation

All documentation lives in the [docs](docs) folder. Project conventions and decisions are tracked in [MEMORY.md](MEMORY.md).

## Contributing

Pull requests are not taken into consideration at this stage of the project. See [docs/contributing.md](docs/contributing.md) for the project conventions.

## Branding

Logo files are in [assets/logo](assets/logo), in black and white versions with transparent background, with and without the wordmark.

## License

Leonardo is released under the GPL 3.0 license. See [LICENSE](LICENSE).

## Copyright

Copyright (c) Adriano Patrizio. All rights reserved where not granted by the license.
