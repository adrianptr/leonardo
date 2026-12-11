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
use leonardo_kernel::host;

/// The system boot script, compiled into the image.
const BOOT_SCRIPT: &str = include_str!("../../../system/boot.js");

const BANNER: &str = "Leonardo 0.0.0 - Beyond Imagination\nBoot via UEFI OK\n";

/// Sizes of the kernel heap to try, largest first, in MiB.
const HEAP_SIZES_MIB: [usize; 6] = [128, 64, 32, 16, 8, 4];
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
            unsafe { leonardo_kernel::init_heap(address as *mut u8, size) };
            return true;
        }
    }
    false
}

/// Size of the buffer that receives the memory map, in pages.
const MAP_PAGES: usize = 32;

/// Ends the firmware services. After this the firmware console is gone and the
/// kernel owns the machine. Returns false when the firmware refuses.
fn leave_firmware(image: Handle, services: &BootServices) -> bool {
    // The firmware would reset the machine after a while if the watchdog stayed on.
    (services.set_watchdog_timer)(0, 0, 0, core::ptr::null());
    let mut buffer: u64 = 0;
    if (services.allocate_pages)(ALLOCATE_ANY_PAGES, LOADER_DATA, MAP_PAGES, &mut buffer) != 0 {
        return false;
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
            return false;
        }
        if (services.exit_boot_services)(image, key) == 0 {
            return true;
        }
    }
    false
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
    if !leave_firmware(image, services) {
        host::print("The firmware did not let go\n");
        halt();
    }
    host::clear_console();
    leonardo_kernel::start(BOOT_SCRIPT)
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
