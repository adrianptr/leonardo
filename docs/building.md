# Building Leonardo

## Prerequisites

- Rust nightly with the UEFI targets. rust-toolchain.toml selects it automatically once rustup is installed:
  `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
- QEMU with x86_64 support
- OVMF firmware. The xtask currently expects /usr/share/OVMF/OVMF_CODE_4M.fd and OVMF_VARS_4M.fd (Debian layout)

The solution has no runtime dependencies. Dependencies are allowed only for development tooling, and none are used so far.

## Commands

All commands are run through cargo xtask (see .cargo/config.toml).

| Command | Effect |
| --- | --- |
| cargo xtask build | Builds the UEFI application and creates target/esp/EFI/BOOT/BOOTX64.EFI |
| cargo xtask run | Builds and starts QEMU with OVMF. Serial output is shown in the terminal |
| cargo xtask run --headless | Same, without a graphical window |
| cargo xtask smoke | Boots headless, waits for the ready message and prints what the system said |
| cargo xtask screenshot | Same, and saves the screen as target/screen.png |
| cargo xtask test | Runs the Mantis and kernel unit tests on the host |
| cargo xtask check | Runs rustfmt and clippy with warnings as errors |

## Expected result

The firmware console and the serial port show:

```
Leonardo 0.0.0 - Beyond Imagination
Boot via UEFI OK
Hello from JavaScript
...
Leonardo ready
```

The lines after the banner are printed by the modules of kernel/, which run inside Mantis. The firmware console stops once the kernel takes over, so from then on the text goes to the serial port and to a text console drawn on the framebuffer. cargo xtask smoke also types two keys and checks that the keyboard driver in JavaScript reports them.

Close QEMU with Ctrl+A then X when using the serial console, or close its window.
