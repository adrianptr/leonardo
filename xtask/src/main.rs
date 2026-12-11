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
        "smoke" => build().and_then(|esp| smoke(&esp, false)),
        "screenshot" => build().and_then(|esp| smoke(&esp, true)),
        "check" => check(),
        "test" => test(),
        _ => {
            eprintln!(
                "Usage: cargo xtask <build|run|smoke|screenshot|check|test>\n  run [--headless]  start QEMU with OVMF\n  smoke             boot headless and wait for the ready message\n  screenshot        boot headless and save target/screen.png"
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

/// The QEMU command that boots the image, without any serial or display choice.
fn qemu_command(esp: &Path) -> Result<Command, String> {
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
        .arg("-no-reboot");
    Ok(qemu)
}

/// Runs the image in QEMU. Serial output goes to the terminal.
fn run(esp: &Path, flags: &[String]) -> Result<(), String> {
    let mut qemu = qemu_command(esp)?;
    qemu.args(["-serial", "stdio"]);
    if flags.iter().any(|f| f == "--headless") {
        qemu.args(["-display", "none"]);
    }
    status(&mut qemu)
}

const READY_MESSAGE: &str = "Leonardo ready";

/// Boots the image headless, waits for the ready message on the serial port and
/// prints what the system said. With `screenshot` it also saves the screen.
fn smoke(esp: &Path, screenshot: bool) -> Result<(), String> {
    let log = root().join("target/serial.log");
    let socket = root().join("target/qemu.sock");
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(&socket);
    let mut qemu = qemu_command(esp)?;
    qemu.arg("-serial")
        .arg(format!("file:{}", log.display()))
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", socket.display()));
    if !screenshot {
        qemu.args(["-display", "none"]);
    }
    let mut child = qemu.spawn().map_err(|e| e.to_string())?;
    let mut ready = false;
    for _ in 0..240 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if fs::read_to_string(&log).is_ok_and(|text| text.contains(READY_MESSAGE)) {
            ready = true;
            break;
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            break;
        }
    }
    let mut result = Ok(());
    if ready && !screenshot {
        // Type two keys through the monitor, the keyboard driver in JavaScript must report them.
        result = type_keys(&socket, &["l", "e"]);
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if fs::read_to_string(&log).is_ok_and(|text| text.contains("key \"e\"")) {
                break;
            }
        }
        let typed = fs::read_to_string(&log).is_ok_and(|t| t.contains("key \"l\""));
        if result.is_ok() && !typed {
            result = Err("the keyboard driver did not report the typed keys".into());
        }
    }
    if ready && screenshot {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        result = take_screenshot(&socket);
    }
    let _ = child.kill();
    let _ = child.wait();
    let text = fs::read_to_string(&log).unwrap_or_default();
    print!("{}", clean_serial(&text));
    if !ready {
        return Err("the system did not report that it is ready".into());
    }
    result
}

/// Drops the firmware escape sequences and its own messages from the serial log.
fn clean_serial(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            while let Some(&n) = chars.peek() {
                chars.next();
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out.lines()
        .filter(|l| !l.starts_with("BdsDxe"))
        .map(|l| format!("{l}\n"))
        .collect()
}

/// Types keys on the emulated keyboard through the QEMU monitor.
fn type_keys(socket: &Path, keys: &[&str]) -> Result<(), String> {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(socket).map_err(|e| e.to_string())?;
    for key in keys {
        writeln!(stream, "sendkey {key}").map_err(|e| e.to_string())?;
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
}

/// Asks QEMU for a screen dump and converts it to a PNG file.
fn take_screenshot(socket: &Path) -> Result<(), String> {
    use std::io::Write;
    let ppm = root().join("target/screen.ppm");
    let _ = fs::remove_file(&ppm);
    let mut stream = std::os::unix::net::UnixStream::connect(socket).map_err(|e| e.to_string())?;
    writeln!(stream, "screendump {}", ppm.display()).map_err(|e| e.to_string())?;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if fs::metadata(&ppm).is_ok_and(|m| m.len() > 0) {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let data = fs::read(&ppm).map_err(|e| format!("no screen dump, {e}"))?;
    let png = ppm_to_png(&data)?;
    let target = root().join("target/screen.png");
    fs::write(&target, png).map_err(|e| e.to_string())?;
    println!("screenshot saved in {}", target.display());
    Ok(())
}

/// Converts a binary PPM (P6) into an uncompressed PNG.
fn ppm_to_png(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0;
    let mut fields = Vec::new();
    while fields.len() < 4 {
        while pos < data.len() && data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while pos < data.len() && !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return Err("bad screen dump".into());
        }
        fields.push(String::from_utf8_lossy(&data[start..pos]).to_string());
    }
    pos += 1;
    let (width, height): (usize, usize) = (
        fields[1].parse().map_err(|_| "bad width")?,
        fields[2].parse().map_err(|_| "bad height")?,
    );
    let pixels = data
        .get(pos..pos + width * height * 3)
        .ok_or("short screen dump")?;
    let mut raw = Vec::with_capacity((width * 3 + 1) * height);
    for row in pixels.chunks(width * 3) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut header = Vec::new();
    header.extend_from_slice(&(width as u32).to_be_bytes());
    header.extend_from_slice(&(height as u32).to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut png, b"IHDR", &header);
    png_chunk(&mut png, b"IDAT", &zlib_store(&raw));
    png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let mut checked = kind.to_vec();
    checked.extend_from_slice(body);
    out.extend_from_slice(&checked);
    out.extend_from_slice(&crc32(&checked).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A zlib stream made of stored (uncompressed) blocks.
fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65535).peekable();
    while let Some(chunk) = chunks.next() {
        out.push(u8::from(chunks.peek().is_none()));
        out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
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
        "leonardo-kernel-native",
        "--target",
        TARGET,
        "--",
        "-D",
        "warnings",
    ]))?;
    status(Command::new(&cargo).current_dir(root()).args([
        "clippy",
        "-p",
        "leonardo-kernel-native",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]))?;
    status(Command::new(&cargo).current_dir(root()).args([
        "clippy",
        "-p",
        "mantis",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]))
}

/// Runs the unit tests of the crates that can be tested on the host.
fn test() -> Result<(), String> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    status(Command::new(cargo).current_dir(root()).args([
        "test",
        "-p",
        "mantis",
        "-p",
        "leonardo-kernel-native",
    ]))
}
