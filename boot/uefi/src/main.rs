//! UEFI boot application for Leonardo.
//!
//! It asks the firmware for memory, hands it to the kernel allocator, prints
//! on the firmware console, leaves the firmware services and starts the
//! kernel, which runs the boot script written in JavaScript.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicPtr, Ordering};
use leonardo_kernel_native::framebuffer::{Framebuffer, PixelFormat};
use leonardo_kernel_native::host;

/// The system boot script, compiled into the image.
/// The modules of the kernel, every one by the name its imports use.
/// Data files that are not code, found by the kernel through Kernel.resource.
const FILES: [(&str, &str); 2] = [
    (
        "system/layouts/us.json",
        include_str!("../../../system/layouts/us.json"),
    ),
    (
        "system/layouts/it.json",
        include_str!("../../../system/layouts/it.json"),
    ),
];

const MODULES: [(&str, &str); 28] = [
    ("main.js", include_str!("../../../kernel/main.js")),
    ("boot.js", include_str!("../../../kernel/boot.js")),
    (
        "interrupts.js",
        include_str!("../../../kernel/interrupts.js"),
    ),
    ("bytes.js", include_str!("../../../kernel/bytes.js")),
    ("input.js", include_str!("../../../kernel/input.js")),
    ("pci.js", include_str!("../../../kernel/pci.js")),
    ("storage.js", include_str!("../../../kernel/storage.js")),
    (
        "partitions.js",
        include_str!("../../../kernel/partitions.js"),
    ),
    ("vfs.js", include_str!("../../../kernel/vfs.js")),
    ("modules.js", include_str!("../../../kernel/modules.js")),
    ("swap.js", include_str!("../../../kernel/swap.js")),
    ("services.js", include_str!("../../../kernel/services.js")),
    ("fat.js", include_str!("../../../kernel/fat.js")),
    ("exfat.js", include_str!("../../../kernel/exfat.js")),
    ("ext.js", include_str!("../../../kernel/ext.js")),
    ("ntfs.js", include_str!("../../../kernel/ntfs.js")),
    (
        "filesystems.js",
        include_str!("../../../kernel/filesystems.js"),
    ),
    ("disks.js", include_str!("../../../kernel/disks.js")),
    ("scheduler.js", include_str!("../../../kernel/scheduler.js")),
    (
        "tests/filesystems.js",
        include_str!("../../../kernel/tests/filesystems.js"),
    ),
    (
        "tests/scheduler.js",
        include_str!("../../../kernel/tests/scheduler.js"),
    ),
    (
        "tests/process-files.js",
        include_str!("../../../kernel/tests/process-files.js"),
    ),
    (
        "tests/storage-devices.js",
        include_str!("../../../kernel/tests/storage-devices.js"),
    ),
    ("ahci.js", include_str!("../../../kernel/ahci.js")),
    ("nvme.js", include_str!("../../../kernel/nvme.js")),
    (
        "tests/swap.js",
        include_str!("../../../kernel/tests/swap.js"),
    ),
    (
        "tests/layouts.js",
        include_str!("../../../kernel/tests/layouts.js"),
    ),
    (
        "tests/process-modules.js",
        include_str!("../../../kernel/tests/process-modules.js"),
    ),
];

/// The module that starts the system.
const ENTRY: &str = "main.js";

const BANNER: &str = "Leonardo 0.0.0 - Beyond Imagination\nBoot via UEFI OK\n";

/// Sizes of the kernel heap to try, largest first, in MiB.
const HEAP_SIZES_MIB: [usize; 4] = [16, 8, 4, 2];
const PAGE_SIZE: usize = 4096;
const ALLOCATE_ANY_PAGES: u32 = 0;
const LOADER_DATA: u32 = 2;

pub type Handle = *mut c_void;

#[repr(C)]
pub struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
pub struct SimpleTextOutput {
    reset: usize,
    output_string: extern "efiapi" fn(this: *mut SimpleTextOutput, string: *const u16) -> usize,
}

/// The start of the boot services table, up to the entries that are used.
#[repr(C)]
pub struct BootServices {
    header: TableHeader,
    raise_tpl: usize,
    restore_tpl: usize,
    allocate_pages:
        extern "efiapi" fn(kind: u32, memory_type: u32, pages: usize, memory: *mut u64) -> usize,
    free_pages: usize,
    get_memory_map: extern "efiapi" fn(
        size: *mut usize,
        map: *mut u8,
        key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> usize,
    // Entries 5 to 25 of the table are not used.
    unused: [usize; 21],
    exit_boot_services: extern "efiapi" fn(image: Handle, key: usize) -> usize,
    // Entries 27 and 28.
    unused_after_exit: [usize; 2],
    set_watchdog_timer:
        extern "efiapi" fn(timeout: usize, code: u64, data_size: usize, data: *const u16) -> usize,
    // Entries 30 to 36.
    unused_protocols: [usize; 7],
    locate_protocol: extern "efiapi" fn(
        protocol: *const Guid,
        registration: *mut c_void,
        interface: *mut *mut c_void,
    ) -> usize,
}

#[repr(C)]
pub struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const GRAPHICS_OUTPUT_PROTOCOL: Guid = Guid {
    data1: 0x9042_a9de,
    data2: 0x23dc,
    data3: 0x4a38,
    data4: [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
};

#[repr(C)]
struct GraphicsModeInfo {
    version: u32,
    horizontal: u32,
    vertical: u32,
    pixel_format: u32,
    pixel_info: [u32; 4],
    pixels_per_scan_line: u32,
}

#[repr(C)]
struct GraphicsMode {
    max_mode: u32,
    mode: u32,
    info: *const GraphicsModeInfo,
    info_size: usize,
    frame_buffer_base: u64,
    frame_buffer_size: usize,
}

#[repr(C)]
struct GraphicsOutput {
    query_mode: usize,
    set_mode: usize,
    blt: usize,
    mode: *const GraphicsMode,
}

/// Finds the framebuffer that the firmware set up, if it has one the kernel can draw on.
fn find_framebuffer(services: &BootServices) -> Option<Framebuffer> {
    let mut interface: *mut c_void = core::ptr::null_mut();
    let status = (services.locate_protocol)(
        &GRAPHICS_OUTPUT_PROTOCOL,
        core::ptr::null_mut(),
        &mut interface,
    );
    if status != 0 || interface.is_null() {
        return None;
    }
    // SAFETY: the firmware returned a valid graphics output protocol, which stays
    // valid while the boot services run, and the mode data is read right away.
    let (mode, info) = unsafe {
        let gop = &*(interface as *const GraphicsOutput);
        let mode = &*gop.mode;
        (mode, &*mode.info)
    };
    let format = match info.pixel_format {
        0 => PixelFormat::Rgb,
        1 => PixelFormat::Bgr,
        _ => return None,
    };
    Some(Framebuffer {
        base: mode.frame_buffer_base as usize,
        width: info.horizontal as usize,
        height: info.vertical as usize,
        stride: info.pixels_per_scan_line as usize,
        format,
    })
}

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    firmware_vendor: *const u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut c_void,
    console_out_handle: Handle,
    con_out: *mut SimpleTextOutput,
    std_err_handle: Handle,
    std_err: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut BootServices,
    number_of_table_entries: usize,
    configuration_table: *const ConfigurationTable,
}

/// An entry of the list of tables that the firmware hands over.
#[repr(C)]
pub struct ConfigurationTable {
    guid: [u8; 16],
    table: usize,
}

/// The identity of the ACPI 2.0 root pointer in that list.
const ACPI_20_GUID: [u8; 16] = [
    0x71, 0xe8, 0x68, 0x88, 0xf1, 0xe4, 0xd3, 0x11, 0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81,
];

/// The address of the ACPI root pointer, 0 when the firmware has none.
fn find_acpi(table: &SystemTable) -> usize {
    for i in 0..table.number_of_table_entries {
        // SAFETY: the firmware reports this many entries in its table.
        let entry = unsafe { &*table.configuration_table.add(i) };
        if entry.guid == ACPI_20_GUID {
            return entry.table;
        }
    }
    0
}

/// The firmware console, set once at startup for the print hook.
static CON_OUT: AtomicPtr<SimpleTextOutput> = AtomicPtr::new(core::ptr::null_mut());

/// Prints text on the firmware console, converting to UCS-2 in chunks.
fn console_print(text: &str) {
    let out = CON_OUT.load(Ordering::Relaxed);
    if out.is_null() {
        return;
    }
    let mut buffer = [0u16; 64];
    let mut len = 0;
    for ch in text.chars() {
        // Only plain characters are shown, anything else becomes a question mark.
        let unit = if ch.is_ascii() {
            ch as u16
        } else {
            b'?' as u16
        };
        if unit == u16::from(b'\n') {
            buffer[len] = u16::from(b'\r');
            len += 1;
        }
        buffer[len] = unit;
        len += 1;
        if len >= buffer.len() - 2 {
            flush(out, &mut buffer, len);
            len = 0;
        }
    }
    flush(out, &mut buffer, len);
}

fn flush(out: *mut SimpleTextOutput, buffer: &mut [u16; 64], len: usize) {
    if len == 0 {
        return;
    }
    buffer[len] = 0;
    // SAFETY: con_out is provided by the firmware and the buffer is NUL terminated.
    unsafe {
        ((*out).output_string)(out, buffer.as_ptr());
    }
}

/// Takes the largest block of memory that the firmware gives and hands it to the kernel.
fn init_heap(services: &BootServices) -> bool {
    for mib in HEAP_SIZES_MIB {
        let size = mib << 20;
        let mut address: u64 = 0;
        let status = (services.allocate_pages)(
            ALLOCATE_ANY_PAGES,
            LOADER_DATA,
            size / PAGE_SIZE,
            &mut address,
        );
        if status == 0 {
            // SAFETY: the firmware just gave this block to us and nothing else uses it.
            unsafe { leonardo_kernel_native::init_heap(address as *mut u8, size) };
            return true;
        }
    }
    false
}

/// Size of the buffer that receives the memory map, in pages.
const MAP_PAGES: usize = 32;

/// The memory map the firmware gave at the end: address, bytes used and descriptor size.
struct MemoryMap {
    base: *const u8,
    size: usize,
    stride: usize,
}

/// Ends the firmware services. After this the firmware console is gone and the
/// kernel owns the machine. Returns the final memory map, or nothing when the
/// firmware refuses.
fn leave_firmware(image: Handle, services: &BootServices) -> Option<MemoryMap> {
    // The firmware would reset the machine after a while if the watchdog stayed on.
    (services.set_watchdog_timer)(0, 0, 0, core::ptr::null());
    let mut buffer: u64 = 0;
    if (services.allocate_pages)(ALLOCATE_ANY_PAGES, LOADER_DATA, MAP_PAGES, &mut buffer) != 0 {
        return None;
    }
    // The map can change between asking for it and leaving, so ask again when
    // the firmware says the key is stale. Nothing may print in between.
    for _ in 0..4 {
        let mut size = MAP_PAGES * PAGE_SIZE;
        let (mut key, mut descriptor_size, mut version) = (0usize, 0usize, 0u32);
        let status = (services.get_memory_map)(
            &mut size,
            buffer as *mut u8,
            &mut key,
            &mut descriptor_size,
            &mut version,
        );
        if status != 0 {
            return None;
        }
        if (services.exit_boot_services)(image, key) == 0 {
            return Some(MemoryMap {
                base: buffer as *const u8,
                size,
                stride: descriptor_size,
            });
        }
    }
    None
}

#[no_mangle]
/// # Safety
///
/// Must be called only by the UEFI firmware with a valid system table pointer.
pub unsafe extern "efiapi" fn efi_main(image: Handle, table: *mut SystemTable) -> usize {
    // SAFETY: guaranteed by the caller contract above.
    let table = unsafe { &*table };
    CON_OUT.store(table.con_out, Ordering::Relaxed);
    host::set_console(console_print);
    host::print(BANNER);
    // SAFETY: the firmware provides the boot services table while it runs.
    let services = unsafe { &*table.boot_services };
    if !init_heap(services) {
        host::print("No memory for the kernel heap\n");
        halt();
    }
    host::print("Leaving the firmware services\n");
    let framebuffer = find_framebuffer(services);
    let acpi = find_acpi(table);
    let Some(map) = leave_firmware(image, services) else {
        host::print("The firmware did not let go\n");
        halt();
    };
    // SAFETY: the map buffer was filled by the firmware and stays reserved
    // as loader data, so the page allocator never hands it out.
    unsafe { leonardo_kernel_native::memory::init_uefi(map.base, map.size, map.stride) };
    // SAFETY: same map, and the allocator was just started.
    let paged = unsafe {
        leonardo_kernel_native::paging::init_uefi(
            map.base,
            map.size,
            map.stride,
            framebuffer.map(|fb| (fb.base, fb.stride * 4 * fb.height)),
        )
    };
    host::clear_console();
    if let Some(fb) = framebuffer {
        // SAFETY: the firmware reported this memory as the screen, it stays mapped
        // after the boot services end and nothing else uses it.
        unsafe { leonardo_kernel_native::framebuffer::init(fb) };
    }
    host::print(BANNER);
    // SAFETY: the firmware reported this address, its tables stay mapped
    // as reserved memory and nothing changes them.
    unsafe { leonardo_kernel_native::acpi::init(acpi) };
    host::print(if paged {
        "Kernel page tables active\n"
    } else {
        "Firmware page tables kept\n"
    });
    leonardo_kernel_native::start(ENTRY, &MODULES, &FILES)
}

fn halt() -> ! {
    loop {
        // SAFETY: halting the CPU is always safe here.
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(host::Serial, "\npanic, {info}");
    halt()
}
