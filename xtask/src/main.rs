//! Build and run helper for Leonardo. Usage: cargo xtask <command>.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

const BOOT_CRATE: &str = "leonardo-boot-uefi";
const TARGET: &str = "x86_64-unknown-uefi";
const OVMF_CODE: &str = "/usr/share/OVMF/OVMF_CODE_4M.fd";
const OVMF_VARS: &str = "/usr/share/OVMF/OVMF_VARS_4M.fd";

fn main() {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    let result = match command.as_str() {
        "build" => build().map(|_| ()),
        "run" => build().and_then(|esp| run(&esp, &rest)),
        "check" => check(),
        "test" => test(),
        _ => {
            eprintln!(
                "Usage: cargo xtask <build|run|check|test>\n  run [--headless]  start QEMU with OVMF"
            );
            exit(2);
        }
    };
    if let Err(message) = result {
        eprintln!("error: {message}");
        exit(1);
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn status(command: &mut Command) -> Result<(), String> {
    let status = command.status().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("command failed with {status}"))
    }
}

/// Builds the UEFI application and lays out an EFI system partition folder.
fn build() -> Result<PathBuf, String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    status(Command::new(cargo).current_dir(root()).args([
        "build",
        "--release",
        "-p",
        BOOT_CRATE,
        "--target",
        TARGET,
    ]))?;
    let efi = root().join(format!("target/{TARGET}/release/{BOOT_CRATE}.efi"));
    let esp = root().join("target/esp");
    let boot_dir = esp.join("EFI/BOOT");
    fs::create_dir_all(&boot_dir).map_err(|e| e.to_string())?;
    fs::copy(&efi, boot_dir.join("BOOTX64.EFI")).map_err(|e| e.to_string())?;
    Ok(esp)
}

/// Runs the image in QEMU. Serial output goes to the terminal.
fn run(esp: &Path, flags: &[String]) -> Result<(), String> {
    let vars = root().join("target/OVMF_VARS.fd");
    fs::copy(OVMF_VARS, &vars).map_err(|e| format!("OVMF vars not found: {e}"))?;
    let mut qemu = Command::new("qemu-system-x86_64");
    qemu.args(["-machine", "q35", "-m", "256M"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={OVMF_CODE}"))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", vars.display()))
        .arg("-drive")
        .arg(format!("format=raw,file=fat:rw:{}", esp.display()))
        .args(["-serial", "stdio", "-no-reboot"]);
    if flags.iter().any(|f| f == "--headless") {
        qemu.args(["-display", "none"]);
    }
    status(&mut qemu)
}

fn check() -> Result<(), String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    status(
        Command::new(&cargo)
            .current_dir(root())
            .args(["fmt", "--all", "--check"]),
    )?;
    status(Command::new(&cargo).current_dir(root()).args([
        "clippy", "-p", BOOT_CRATE, "--target", TARGET, "--", "-D", "warnings",
    ]))?;
    status(Command::new(&cargo).current_dir(root()).args([
        "clippy",
        "-p",
        "leonardo-engine",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]))
}

/// Runs the unit tests of the crates that can be tested on the host.
fn test() -> Result<(), String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    status(
        Command::new(cargo)
            .current_dir(root())
            .args(["test", "-p", "leonardo-engine"]),
    )
}
