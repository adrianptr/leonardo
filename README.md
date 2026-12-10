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

Leonardo is an experimental research project that aims to create something relatively impossible: a complete operating system where drivers, scheduler and every core component are written in JavaScript, running on a bootable JavaScript engine. Rust or assembly are used only for the engine and the boot phase.

## Goals

- Bootable on x64 (Intel and AMD) and ARM, including smartphones and tablets
- Multitasking
- GPU accelerated graphics engine, with a lightweight graphics mode as fallback
- No runtime dependencies

## Status

Version 0.0.0, project initialization. Nothing is bootable yet. See [ROADMAP.md](ROADMAP.md) for progress.

## Building

The toolchain has not been chosen yet, so there is nothing to build at the moment. This section will be updated with prerequisites, build and run instructions (including emulator usage) as soon as the first bootable image exists.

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
