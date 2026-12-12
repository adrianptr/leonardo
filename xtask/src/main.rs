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

/// Where the test disk and its helper files live. The system temporary folder
/// is used because the project folder may sit on a slow mounted volume, which
/// makes every disk write of the emulator wait.
fn work_dir() -> PathBuf {
    let dir = env::temp_dir().join("leonardo-test");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Makes a 2 MiB disk with the marker and nothing else, the NVMe and AHCI
/// drivers are tested on it.
fn make_spare_disk(path: &Path) -> Result<(), String> {
    let mut data = vec![0u8; 2 << 20];
    data[..13].copy_from_slice(b"LEONARDO-TEST");
    fs::write(path, data).map_err(|e| format!("cannot write a spare test disk: {e}"))
}

/// Makes the small disk the storage driver is tested with. Its first sector
/// holds a marker, the driver writes to a disk only when it finds it.
fn make_test_disk(path: &Path) -> Result<(), String> {
    // Only the start is written, the rest of the file stays a hole.
    let mut data = vec![0u8; 1 << 20];
    data[..13].copy_from_slice(b"LEONARDO-TEST");
    write_partition_table(&mut data, TEST_DISK_SECTORS);
    let error = |e: std::io::Error| format!("cannot write the test disk: {e}");
    fs::write(path, data).map_err(error)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(error)?;
    file.set_len(TEST_DISK_SECTORS * 512).map_err(error)?;
    // The data partition gets a FAT32 file system from the host tools.
    let made = Command::new(find_tool("mkfs.fat"))
        .args(["-F", "32", "-s", "1", "-S", "512", "-n", "LEODATA"])
        .arg(format!("--offset={DATA_FIRST}"))
        .arg(path)
        .arg((DATA_SECTORS / 2).to_string())
        .output()
        .map_err(|e| format!("mkfs.fat is needed to build the test disk: {e}"))?;
    if !made.status.success() {
        return Err(format!(
            "mkfs.fat failed: {}",
            String::from_utf8_lossy(&made.stderr)
        ));
    }
    make_fat_partition(path, "16", FAT16_FIRST, FAT16_SECTORS, "1", "LEOFAT16")?;
    make_fat_partition(path, "12", FAT12_FIRST, FAT12_SECTORS, "2", "LEOFAT12")?;
    make_system_partition(path)?;
    make_ext_partition(path)?;
    make_exfat_partition(path)?;
    make_ntfs_partition(path)
}

/// Gives a partition of the test disk a FAT12 or FAT16 file system with the host tools.
fn make_fat_partition(
    disk: &Path,
    bits: &str,
    first: u64,
    sectors: u64,
    cluster_sectors: &str,
    label: &str,
) -> Result<(), String> {
    let made = Command::new(find_tool("mkfs.fat"))
        .args(["-F", bits, "-s", cluster_sectors, "-S", "512", "-r", "512"])
        .args(["-n", label])
        .arg(format!("--offset={first}"))
        .arg(disk)
        .arg((sectors / 2).to_string())
        .output()
        .map_err(|e| format!("mkfs.fat is needed to build the test disk: {e}"))?;
    if made.status.success() {
        Ok(())
    } else {
        Err(format!(
            "mkfs.fat failed: {}",
            String::from_utf8_lossy(&made.stderr)
        ))
    }
}

/// Formats a separate image with exFAT and copies it into its partition.
fn make_exfat_partition(disk: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let error = |e: std::io::Error| format!("cannot build the exFAT partition: {e}");
    let image = work_dir().join("exfat.img");
    fs::write(&image, vec![0u8; (EXFAT_SECTORS * 512) as usize]).map_err(error)?;
    let made = Command::new(find_tool("mkfs.exfat"))
        .args(["-L", "LEOEXF"])
        .arg(&image)
        .output()
        .map_err(|e| format!("mkfs.exfat is needed to build the test disk: {e}"))?;
    if !made.status.success() {
        return Err(format!(
            "mkfs.exfat failed: {}",
            String::from_utf8_lossy(&made.stderr)
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(&image)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(error)?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .open(disk)
        .map_err(error)?;
    target
        .seek(SeekFrom::Start(EXFAT_FIRST * 512))
        .and_then(|_| target.write_all(&bytes))
        .map_err(error)?;
    let _ = fs::remove_file(&image);
    Ok(())
}

/// Formats a separate image with NTFS, copies files in with the host tools and
/// then puts the image in its partition.
fn make_ntfs_partition(disk: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let error = |e: std::io::Error| format!("cannot build the NTFS partition: {e}");
    let image = work_dir().join("ntfs.img");
    let source = work_dir().join("ntfs-root");
    let _ = fs::remove_dir_all(&source);
    fs::create_dir_all(&source).map_err(error)?;
    fs::write(&image, vec![0u8; (NTFS_SECTORS * 512) as usize]).map_err(error)?;
    let run = |tool: &str, args: &[&str]| -> Result<(), String> {
        let out = Command::new(find_tool(tool))
            .args(args)
            .output()
            .map_err(|e| format!("{tool} is needed to build the test disk: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{tool} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    };
    let image_text = image.to_string_lossy().into_owned();
    run(
        "mkntfs",
        &["-F", "-Q", "-q", "-s", "512", "-L", "LEONTFS", &image_text],
    )?;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("hello.txt".into(), b"Hello from NTFS\n".to_vec()),
        ("Long Name With Spaces.txt".into(), b"long\n".to_vec()),
        (
            "big.bin".into(),
            (0..300_000usize).map(|i| (i * 31 + 7) as u8).collect(),
        ),
    ];
    for i in 0..80 {
        files.push((format!("f{i}.txt"), format!("{i}\n").into_bytes()));
    }
    for (name, data) in &files {
        let local = source.join(name);
        fs::write(&local, data).map_err(error)?;
        run(
            "ntfscp",
            &["-f", &image_text, &local.to_string_lossy(), name],
        )?;
    }
    let mut bytes = Vec::new();
    fs::File::open(&image)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(error)?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .open(disk)
        .map_err(error)?;
    target
        .seek(SeekFrom::Start(NTFS_FIRST * 512))
        .and_then(|_| target.write_all(&bytes))
        .map_err(error)?;
    let _ = fs::remove_file(&image);
    let _ = fs::remove_dir_all(&source);
    Ok(())
}

/// Copies the files of a folder that end with one of the extensions, folders included.
fn copy_tree(from: &Path, to: &Path, extensions: &[&str]) -> Result<(), String> {
    let error = |e: std::io::Error| format!("cannot copy {}: {e}", from.display());
    fs::create_dir_all(to).map_err(error)?;
    for entry in fs::read_dir(from).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            // The native crate and the build output are not part of the system.
            if entry.file_name() != "native" {
                copy_tree(&path, &target, extensions)?;
            }
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| extensions.contains(&e))
        {
            fs::copy(&path, &target).map_err(error)?;
        }
    }
    Ok(())
}

/// Builds the system partition, an ext4 volume that holds the parts of the
/// system the boot image does not carry: the kernel modules and the layouts.
fn make_system_partition(disk: &Path) -> Result<(), String> {
    let error = |e: std::io::Error| format!("cannot build the system partition: {e}");
    let source = work_dir().join("system-root");
    let _ = fs::remove_dir_all(&source);
    copy_tree(&root().join("kernel"), &source.join("kernel"), &["js"])?;
    copy_tree(
        &root().join("system"),
        &source.join("system"),
        &["js", "json"],
    )?;
    fs::create_dir_all(&source).map_err(error)?;
    let made = Command::new(find_tool("mke2fs"))
        .args(["-q", "-F", "-t", "ext4", "-L", "LEOSYS"])
        .arg("-d")
        .arg(&source)
        .arg("-E")
        .arg(format!("offset={}", SYSTEM_FIRST * 512))
        .arg(disk)
        .arg((SYSTEM_SECTORS / 2).to_string())
        .output()
        .map_err(|e| format!("mke2fs is needed to build the test disk: {e}"))?;
    if made.status.success() {
        Ok(())
    } else {
        Err(format!(
            "mke2fs failed: {}",
            String::from_utf8_lossy(&made.stderr)
        ))
    }
}

/// Fills a folder on the host and turns it into the ext4 partition of the test disk.
fn make_ext_partition(disk: &Path) -> Result<(), String> {
    let error = |e: std::io::Error| format!("cannot build the ext4 partition: {e}");
    let source = work_dir().join("ext4-root");
    let _ = fs::remove_dir_all(&source);
    fs::create_dir_all(source.join("docs")).map_err(error)?;
    fs::create_dir_all(source.join("many")).map_err(error)?;
    fs::write(source.join("hello.txt"), "Hello from ext4\n").map_err(error)?;
    fs::write(source.join("empty.txt"), "").map_err(error)?;
    fs::write(source.join("docs/long name with spaces.txt"), "nested\n").map_err(error)?;
    let big: Vec<u8> = (0..300_000usize).map(|i| (i * 31 + 7) as u8).collect();
    fs::write(source.join("big.bin"), big).map_err(error)?;
    std::os::unix::fs::symlink("../hello.txt", source.join("docs/link.txt")).map_err(error)?;
    for i in 0..600 {
        fs::write(source.join(format!("many/f{i}.txt")), format!("{i}\n")).map_err(error)?;
    }
    let made = Command::new(find_tool("mke2fs"))
        .args(["-q", "-F", "-t", "ext4", "-L", "LEOEXT"])
        .arg("-d")
        .arg(&source)
        .arg("-E")
        .arg(format!("offset={}", EXT_FIRST * 512))
        .arg(disk)
        .arg((EXT_SECTORS / 2).to_string())
        .output()
        .map_err(|e| format!("mke2fs is needed to build the test disk: {e}"))?;
    if !made.status.success() {
        return Err(format!(
            "mke2fs failed: {}",
            String::from_utf8_lossy(&made.stderr)
        ));
    }
    Ok(())
}

/// Lets the host check the volumes the system wrote, when their checkers are there.
fn verify_data_partition() -> Result<(), String> {
    verify_volume("fsck.fat", "FAT32", DATA_FIRST, DATA_SECTORS)?;
    verify_volume("fsck.fat", "FAT16", FAT16_FIRST, FAT16_SECTORS)?;
    verify_volume("fsck.fat", "FAT12", FAT12_FIRST, FAT12_SECTORS)?;
    verify_volume("fsck.exfat", "exFAT", EXFAT_FIRST, EXFAT_SECTORS)
}

fn verify_volume(tool: &str, name: &str, first: u64, sectors: u64) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let checker = find_tool(tool);
    if !checker.exists() {
        println!("{tool} not found, the {name} volume was not checked by the host");
        return Ok(());
    }
    let error = |e: std::io::Error| e.to_string();
    let mut disk = fs::File::open(work_dir().join("disk.img")).map_err(error)?;
    let copy = work_dir().join("volume-check.img");
    disk.seek(SeekFrom::Start(first * 512)).map_err(error)?;
    let mut bytes = vec![0u8; (sectors * 512) as usize];
    disk.read_exact(&mut bytes).map_err(error)?;
    fs::File::create(&copy)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(error)?;
    let out = Command::new(checker)
        .arg("-n")
        .arg(&copy)
        .output()
        .map_err(error)?;
    let _ = fs::remove_file(&copy);
    if out.status.success() {
        println!("{tool} found the {name} volume consistent");
        Ok(())
    } else {
        Err(format!(
            "{tool} found problems in the {name} volume\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Finds a tool that may live in the system folders, which are often not in the path.
fn find_tool(name: &str) -> PathBuf {
    ["/sbin", "/usr/sbin", "/usr/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(name))
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Writes a primary GUID partition table with a system and a swap partition.
fn write_partition_table(disk: &mut [u8], sectors: u64) {
    const SECTOR: usize = 512;
    // GUIDs as stored, the first three fields are little endian.
    let guid = |last: u8| -> [u8; 16] {
        let mut g = [0u8; 16];
        g[..4].copy_from_slice(&0x4c45_4f4eu32.to_le_bytes());
        g[4..6].copy_from_slice(&0x4152u16.to_le_bytes());
        g[6..8].copy_from_slice(&0x444fu16.to_le_bytes());
        g[15] = last;
        g
    };
    // The third type is the one for basic data, mixed endian like the others.
    let data_type = [
        0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99,
        0xc7,
    ];
    let linux_type = [
        0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d,
        0xe4,
    ];
    let parts = [
        (
            guid(1),
            SYSTEM_FIRST,
            SYSTEM_FIRST + SYSTEM_SECTORS - 1,
            "system",
        ),
        (guid(2), 34816, 51199, "swap"),
        (data_type, DATA_FIRST, DATA_FIRST + DATA_SECTORS - 1, "data"),
        (linux_type, EXT_FIRST, EXT_FIRST + EXT_SECTORS - 1, "linux"),
        (
            data_type,
            EXFAT_FIRST,
            EXFAT_FIRST + EXFAT_SECTORS - 1,
            "exfat",
        ),
        (data_type, NTFS_FIRST, NTFS_FIRST + NTFS_SECTORS - 1, "ntfs"),
        (
            data_type,
            FAT16_FIRST,
            FAT16_FIRST + FAT16_SECTORS - 1,
            "fat16",
        ),
        (
            data_type,
            FAT12_FIRST,
            FAT12_FIRST + FAT12_SECTORS - 1,
            "fat12",
        ),
    ];
    let mut entries = vec![0u8; 128 * 128];
    for (i, (kind, first, last, name)) in parts.iter().enumerate() {
        let at = i * 128;
        entries[at..at + 16].copy_from_slice(kind);
        let mut unique = *kind;
        unique[14] = 0x55;
        entries[at + 16..at + 32].copy_from_slice(&unique);
        entries[at + 32..at + 40].copy_from_slice(&first.to_le_bytes());
        entries[at + 40..at + 48].copy_from_slice(&last.to_le_bytes());
        for (k, c) in name.encode_utf16().enumerate() {
            entries[at + 56 + k * 2..at + 58 + k * 2].copy_from_slice(&c.to_le_bytes());
        }
    }
    let mut header = [0u8; 92];
    header[..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&(sectors - 1).to_le_bytes());
    header[40..48].copy_from_slice(&34u64.to_le_bytes());
    header[48..56].copy_from_slice(&(sectors - 34).to_le_bytes());
    header[56..72].copy_from_slice(&guid(9));
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&128u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
    let header_crc = crc32(&header);
    header[16..20].copy_from_slice(&header_crc.to_le_bytes());
    disk[SECTOR..SECTOR + 92].copy_from_slice(&header);
    disk[2 * SECTOR..2 * SECTOR + entries.len()].copy_from_slice(&entries);
}

/// The QEMU command that boots the image, without any serial or display choice.
fn qemu_command(esp: &Path) -> Result<Command, String> {
    let vars = root().join("target/OVMF_VARS.fd");
    fs::copy(OVMF_VARS, &vars).map_err(|e| format!("OVMF vars not found: {e}"))?;
    let disk = work_dir().join("disk.img");
    make_test_disk(&disk)?;
    let nvme = work_dir().join("nvme.img");
    let sata = work_dir().join("sata.img");
    make_spare_disk(&nvme)?;
    make_spare_disk(&sata)?;
    let mut qemu = Command::new("qemu-system-x86_64");
    qemu.args(["-machine", "q35", "-m", "256M", "-smp", "4"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={OVMF_CODE}"))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", vars.display()))
        .arg("-drive")
        .arg(format!("format=raw,file=fat:rw:{}", esp.display()))
        .arg("-drive")
        .arg(format!(
            "if=none,id=disk0,format=raw,file={}",
            disk.display()
        ))
        .args(["-device", "virtio-blk-pci,drive=disk0,disable-legacy=on"])
        .arg("-drive")
        .arg(format!(
            "if=none,id=nvme0,format=raw,file={}",
            nvme.display()
        ))
        .args(["-device", "nvme,drive=nvme0,serial=leonardo0"])
        .arg("-drive")
        .arg(format!(
            "if=none,id=sata0,format=raw,file={}",
            sata.display()
        ))
        .args(["-device", "ide-hd,drive=sata0,bus=ide.1"])
        .arg("-no-reboot");
    // Hardware virtualization is much faster, but it changes the timing the
    // scheduler checks rely on, so it is opt in: LEONARDO_KVM=1.
    if env::var_os("LEONARDO_KVM").is_some() {
        qemu.args(["-accel", "kvm", "-cpu", "host"]);
    }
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

/// Where the FAT32 data partition of the test disk starts and how long it is.
/// The size of the test disk, 176 MiB.
const TEST_DISK_SECTORS: u64 = 360_448;
const SYSTEM_FIRST: u64 = 2048;
const SYSTEM_SECTORS: u64 = 32_768;
const DATA_FIRST: u64 = 51200;
const DATA_SECTORS: u64 = 81920;
/// The ext4 partition, filled by the host, 32 MiB.
const EXT_FIRST: u64 = 133_120;
const EXT_SECTORS: u64 = 65_536;
/// The exFAT partition, 32 MiB.
const EXFAT_FIRST: u64 = 198_656;
const EXFAT_SECTORS: u64 = 65_536;
/// The NTFS partition, filled by the host, 32 MiB.
const NTFS_FIRST: u64 = 264_192;
const NTFS_SECTORS: u64 = 65_536;

const FAT16_FIRST: u64 = 329_728;
const FAT16_SECTORS: u64 = 16_384;

const FAT12_FIRST: u64 = 346_112;
const FAT12_SECTORS: u64 = 6_144;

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
    for _ in 0..800 {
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
        // The kernel may still be busy with the file system checks, so the wait is long.
        for _ in 0..240 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if fs::read_to_string(&log).is_ok_and(|text| text.contains("key \"e\"")) {
                break;
            }
        }
        let typed = fs::read_to_string(&log).is_ok_and(|t| t.contains("key \"l\""));
        if result.is_ok() && !typed {
            result = Err("the keyboard driver did not report the typed keys".into());
        }
        // Move the mouse and press a button, the mouse driver must report both.
        if result.is_ok() {
            result = send_monitor(
                &socket,
                &["mouse_move 30 20", "mouse_button 1", "mouse_button 0"],
            );
            for _ in 0..240 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                if fs::read_to_string(&log).is_ok_and(|text| text.contains("mouse button 0 at")) {
                    break;
                }
            }
            let text = fs::read_to_string(&log).unwrap_or_default();
            if result.is_ok()
                && !(text.contains("mouse moved to") && text.contains("mouse button 0 at"))
            {
                result = Err("the mouse driver did not report the movement and the click".into());
            }
        }
    }
    if ready && !screenshot && result.is_ok() {
        result = check_scheduler(&fs::read_to_string(&log).unwrap_or_default());
    }
    if ready && screenshot {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        result = take_screenshot(&socket);
    }
    let _ = child.kill();
    let _ = child.wait();
    if ready && !screenshot && result.is_ok() {
        result = verify_data_partition();
    }
    let text = fs::read_to_string(&log).unwrap_or_default();
    print!("{}", clean_serial(&text));
    if !ready {
        return Err("the system did not report that it is ready".into());
    }
    result
}

/// Checks what the scheduler demo must have shown. A process that sits in one
/// long native call must not stop the others, so the beats of the heartbeat
/// process have to appear before the long call is done.
fn check_scheduler(log: &str) -> Result<(), String> {
    // Exceptions that processes cause on purpose come from ring 3 (cs 0x33),
    // any other one is a fault of the kernel.
    let lines: Vec<&str> = log.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("EXCEPTION") && !lines.get(i + 1).is_some_and(|l| l.contains("cs 0x33"))
        {
            return Err("the kernel reported an exception of its own".into());
        }
    }
    if !log.contains("Partition vda1 system system") || !log.contains("Partition vda2 swap swap") {
        return Err("the partition table of the test disk was not read".into());
    }
    if !log.contains("Mounted vda1 as ext4 on /, label LEOSYS") {
        return Err("the system partition was not mounted".into());
    }
    if !log.contains("System start up ok") {
        return Err("the rest of the system was not loaded from the system partition".into());
    }
    if !log.contains("Mounted vda3 as fat32 on /vda3, label LEODATA") {
        return Err("the FAT32 volume was not mounted".into());
    }
    if !log.contains("Mounted vda4 as ext4 on /vda4, label LEOEXT") {
        return Err("the ext4 volume was not mounted".into());
    }
    if !log.contains("Filesystem ext4 ok") {
        return Err("the ext driver failed to read the host made volume".into());
    }
    if !log.contains("Mounted vda5 as exfat on /vda5, label LEOEXF") {
        return Err("the exFAT volume was not mounted".into());
    }
    if !log.contains("Filesystem exfat ok") {
        return Err("the exFAT driver failed its test".into());
    }
    if !log.contains("Mounted vda6 as ntfs on /vda6, label LEONTFS") {
        return Err("the NTFS volume was not mounted".into());
    }
    if !log.contains("Filesystem ntfs ok") {
        return Err("the NTFS driver failed to read the host made volume".into());
    }
    if !log.contains("Filesystem fat16 ok") || !log.contains("Filesystem fat12 ok") {
        return Err("the FAT12 or FAT16 driver failed its test".into());
    }
    if !log.contains("Filesystem fat32 ok") {
        return Err("the FAT32 driver failed its test".into());
    }
    if !log.contains("Partition offset ok") {
        return Err("a partition did not write at its own offset".into());
    }
    if !log.contains("Storage read ok") || !log.contains("Storage write ok") {
        return Err("the storage driver could not read and write the test disk".into());
    }
    if !log.contains("Scheduler OK") {
        return Err("the scheduler demo did not finish".into());
    }
    if !log.contains("Storage interrupts msix") {
        return Err("the disk did not answer with interrupts".into());
    }
    if !log.contains("Storage nvme ok") {
        return Err("the NVMe driver could not read and write its disk".into());
    }
    if !log.contains("Storage ahci ok") {
        return Err("the AHCI driver could not read and write its disk".into());
    }
    if !log.contains("Block cache hits") {
        return Err("the block cache did not report".into());
    }
    if !log.contains("Swap out ok") || !log.contains("Swap in ok") {
        return Err("a process did not go out to the swap area and back".into());
    }
    if !log.contains("Swap process answered 188890 20000 7") {
        return Err("a swapped process lost its data".into());
    }
    if !log.contains("Layouts ok us it test") {
        return Err("the keyboard layout packs did not work".into());
    }
    if !log.contains("Process files ok") {
        return Err("a process could not use its files".into());
    }
    if !log.contains("Process file access denied") {
        return Err("a process read a file it was not granted".into());
    }
    if !log.contains("Process modules ok hello modules 14 44999850000") {
        return Err("a process could not run its modules".into());
    }
    if !log.contains("Process dynamic ok read at the top 42") {
        return Err("a process could not use await and import()".into());
    }
    if !log.contains("Process import denied") {
        return Err("a process imported a module it was not granted".into());
    }
    if !log.contains("Processors 4 of 4") {
        return Err("the processor tables were not read".into());
    }
    if !log.contains("Other processors started 3") {
        return Err("the other processors did not start".into());
    }
    if !log.contains("Cores that ran processes 4") {
        return Err("processes did not run on every processor".into());
    }
    if !log.contains("Cores ticking 4") {
        return Err("not every processor runs its timer".into());
    }
    if !log.contains("Interrupt controller apic") {
        return Err("the kernel did not switch to the apic".into());
    }
    if !log.contains("Kernel page tables active") {
        return Err("the kernel did not switch to its own page tables".into());
    }
    if !log.contains("overflow crashed, the stack of the process overflowed") {
        return Err("a stack overflow in a process was not contained".into());
    }
    if !log.contains("intruder crashed, the process caused an exception") {
        return Err("a privileged instruction in a process was not contained".into());
    }
    if !log.contains("Memory returned all") {
        return Err("memory of ended processes was not given back".into());
    }
    if !log.contains("snoop crashed, the process caused an exception") {
        return Err("a process could read memory of the kernel".into());
    }
    let done = log
        .find("native call done")
        .ok_or("the long native call never finished")?;
    let beats = log[..done].matches("] beat ").count();
    if beats < 3 {
        return Err(format!(
            "only {beats} beats came before the long native call ended, the timer did not preempt it"
        ));
    }
    Ok(())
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

/// Sends commands to the QEMU monitor, one after the other.
fn send_monitor(socket: &Path, commands: &[&str]) -> Result<(), String> {
    use std::io::Write;
    let mut stream = std::os::unix::net::UnixStream::connect(socket).map_err(|e| e.to_string())?;
    for command in commands {
        writeln!(stream, "{command}").map_err(|e| e.to_string())?;
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Ok(())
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
    check_layout()?;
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

/// JavaScript and native code are kept apart. A folder with JavaScript holds it
/// directly and keeps the native code in a `native` subfolder, as `kernel` does.
/// A folder with only native code needs no `native` subfolder.
/// The JavaScript conventions of the project: modules use import and export
/// instead of globals, and constants of a module have UPPER_CASE names.
fn check_javascript_style(path: &Path, relative: &Path, wrong: &mut Vec<String>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for (number, line) in text.lines().enumerate() {
        let number = number + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        if line.contains("globalThis.") {
            wrong.push(format!(
                "{}:{number} shares a value through globalThis, use export and import",
                relative.display()
            ));
        }
        // A top level constant holding a number or a text is a constant of the module.
        if let Some(rest) = line.strip_prefix("const ") {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let value = rest[name.len()..].trim_start();
            let literal = value
                .strip_prefix('=')
                .map(str::trim_start)
                .is_some_and(|v| {
                    v.starts_with(|c: char| c.is_ascii_digit() || c == '"' || c == '\'')
                });
            if literal && name.chars().any(|c| c.is_lowercase()) {
                wrong.push(format!(
                    "{}:{number} the constant {name} must be UPPER_CASE",
                    relative.display()
                ));
            }
        }
    }
}

fn check_layout() -> Result<(), String> {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "target" || name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                walk(&path, found);
            } else {
                found.push(path);
            }
        }
    }
    fn is_js(path: &Path) -> bool {
        matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("js" | "mjs")
        )
    }
    let root = root();
    let mut files = Vec::new();
    walk(&root, &mut files);
    // True when JavaScript sits in the folder or below it, outside a native folder.
    let has_js = |dir: &Path| {
        files.iter().any(|f| {
            is_js(f)
                && f.strip_prefix(dir).is_ok_and(|below| {
                    !below
                        .components()
                        .any(|c| c.as_os_str() == std::ffi::OsStr::new("native"))
                })
        })
    };
    let mut wrong = Vec::new();
    for path in &files {
        let relative = path.strip_prefix(&root).unwrap_or(path);
        let in_native = relative
            .components()
            .any(|c| c.as_os_str() == std::ffi::OsStr::new("native"));
        if is_js(path) && in_native {
            wrong.push(format!(
                "{} is JavaScript inside a native folder",
                relative.display()
            ));
        }
        if is_js(path) && !in_native {
            check_javascript_style(path, relative, &mut wrong);
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        // Rust may not sit beside JavaScript, only below a `native` folder.
        let mut dir = path.parent();
        while let Some(d) = dir {
            if d == root {
                break;
            }
            let below = path.strip_prefix(d).unwrap_or(path);
            let through_native = below
                .components()
                .any(|c| c.as_os_str() == std::ffi::OsStr::new("native"));
            if has_js(d) && !through_native {
                wrong.push(format!(
                    "{} is Rust next to JavaScript, move it into a native folder",
                    relative.display()
                ));
                break;
            }
            dir = d.parent();
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("\n"))
    }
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
