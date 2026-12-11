//! Page tables owned by the kernel.
//!
//! The firmware leaves the machine with its own tables, which live in memory
//! the kernel takes back and which allow everything. This module builds new
//! ones. Memory stays identity mapped, so a virtual address is the physical
//! one, but with rules the firmware did not enforce.
//!
//! - Nothing is executable except the code of the kernel image.
//! - The code and the read only data of the image cannot be written.
//! - Every page is also open to ring 3 for now. Processes run in ring 3 but
//!   still share these tables, so the user bit is set everywhere. The next
//!   step is a table per process that leaves the kernel out.
//! - The first page is unmapped, so a null pointer faults.
//! - Single pages can be unmapped, which is how guard pages under the stacks
//!   of the process threads work.
//!
//! Memory is mapped in 2 MiB pages and a 2 MiB page is split into 4 KiB pages
//! the first time one of its pages needs its own rules.

use crate::memory::{self, PAGE_SIZE};
use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

const PRESENT: u64 = 1;
const WRITE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const HUGE_SIZE: usize = 2 * 1024 * 1024;
const ENTRIES: usize = 512;

/// Memory below this address is always mapped, for the devices that sit there.
const DEVICE_HOLE: usize = 4 * 1024 * 1024 * 1024;

const EFER: u32 = 0xC000_0080;
const EFER_NO_EXECUTE: u64 = 1 << 11;
const CR0_WRITE_PROTECT: u64 = 1 << 16;

/// The top level table, 0 until `init` ran.
static ROOT: AtomicUsize = AtomicUsize::new(0);

fn new_table() -> Option<usize> {
    let page = memory::alloc_pages(1)?;
    // SAFETY: the page is ours and one page is 512 entries of 8 bytes.
    unsafe { core::ptr::write_bytes(page as *mut u8, 0, PAGE_SIZE) };
    Some(page)
}

/// The entry of a table.
///
/// # Safety
///
/// `table` must be the address of a live table and `index` below 512.
unsafe fn entry(table: usize, index: usize) -> *mut u64 {
    // SAFETY: forwarded from the caller contract.
    unsafe { (table as *mut u64).add(index) }
}

/// Follows an entry to the table below it and makes the table when the entry
/// is empty. Returns None when memory ran out or the entry is a huge page.
///
/// # Safety
///
/// `slot` must point to an entry of a live table above the last level.
unsafe fn descend(slot: *mut u64) -> Option<usize> {
    // SAFETY: forwarded from the caller contract.
    unsafe {
        let value = slot.read();
        if value & PRESENT == 0 {
            let table = new_table()?;
            slot.write(table as u64 | PRESENT | WRITE | USER);
            Some(table)
        } else if value & HUGE != 0 {
            None
        } else {
            Some((value & ADDRESS) as usize)
        }
    }
}

/// The entry of the second level table for an address, which is the one that
/// holds a 2 MiB page.
///
/// # Safety
///
/// The tables must be the ones `init` is building or has built.
unsafe fn directory_entry(address: usize) -> Option<*mut u64> {
    let root = ROOT.load(Ordering::Relaxed);
    // SAFETY: the indices are masked to 9 bits and the tables are live.
    unsafe {
        let pdpt = descend(entry(root, (address >> 39) & 511))?;
        let pd = descend(entry(pdpt, (address >> 30) & 511))?;
        Some(entry(pd, (address >> 21) & 511))
    }
}

/// Maps the 2 MiB pages that cover a range, readable, writable and not
/// executable. Pages that are already mapped are left alone.
unsafe fn map_range(start: usize, bytes: usize) -> bool {
    let first = start & !(HUGE_SIZE - 1);
    let last = (start + bytes).div_ceil(HUGE_SIZE) * HUGE_SIZE;
    let mut address = first;
    while address < last {
        // SAFETY: forwarded from the caller contract.
        unsafe {
            let Some(slot) = directory_entry(address) else {
                return false;
            };
            if slot.read() & PRESENT == 0 {
                slot.write(address as u64 | PRESENT | WRITE | USER | HUGE | NO_EXECUTE);
            }
        }
        address += HUGE_SIZE;
    }
    true
}

/// The entry of the last level table for a page, splitting the 2 MiB page
/// that holds it when needed.
///
/// # Safety
///
/// The tables must be live and the address mapped.
unsafe fn page_entry(address: usize) -> Option<*mut u64> {
    // SAFETY: forwarded from the caller contract.
    unsafe {
        let slot = directory_entry(address)?;
        let value = slot.read();
        if value & PRESENT == 0 {
            return None;
        }
        if value & HUGE != 0 {
            let table = new_table()?;
            let base = value & ADDRESS & !((HUGE_SIZE as u64) - 1);
            let flags = value & (WRITE | NO_EXECUTE | USER) | PRESENT;
            for i in 0..ENTRIES {
                entry(table, i).write((base + (i * PAGE_SIZE) as u64) | flags);
            }
            slot.write(table as u64 | PRESENT | WRITE | USER);
        }
        let table = (slot.read() & ADDRESS) as usize;
        Some(entry(table, (address >> 12) & 511))
    }
}

fn flush(address: usize) {
    // SAFETY: invalidating a translation has no effect on memory.
    unsafe { asm!("invlpg [{}]", in(reg) address, options(nostack, preserves_flags)) };
}

/// How a page of the image may be used.
fn image_flags(write: bool, execute: bool) -> u64 {
    PRESENT | USER | if write { WRITE } else { 0 } | if execute { 0 } else { NO_EXECUTE }
}

/// Reads the sections of the loaded image and sets the rules of its pages.
///
/// # Safety
///
/// The tables must be live and the image mapped.
unsafe fn protect_image() -> bool {
    let probe = protect_image as *const () as usize;
    let mut base = probe & !(PAGE_SIZE - 1);
    // The image starts with the MZ header on a page boundary.
    let found = loop {
        // SAFETY: the pages from the code back to the header belong to the image.
        let ok = unsafe {
            let p = base as *const u8;
            let lfanew = (p.add(0x3C) as *const u32).read_unaligned() as usize;
            p.read() == b'M'
                && p.add(1).read() == b'Z'
                && lfanew < PAGE_SIZE - 4
                && (p.add(lfanew) as *const u32).read_unaligned() == 0x0000_4550
        };
        if ok {
            break true;
        }
        if base < PAGE_SIZE || probe - base > 64 * 1024 * 1024 {
            break false;
        }
        base -= PAGE_SIZE;
    };
    if !found {
        return false;
    }
    // SAFETY: the header was just validated.
    unsafe {
        let p = base as *const u8;
        let pe = p.add((p.add(0x3C) as *const u32).read_unaligned() as usize);
        let sections = (pe.add(6) as *const u16).read_unaligned() as usize;
        let optional = (pe.add(20) as *const u16).read_unaligned() as usize;
        let image_size = (pe.add(24 + 56) as *const u32).read_unaligned() as usize;
        let headers_size = (pe.add(24 + 60) as *const u32).read_unaligned() as usize;
        let table = pe.add(24 + optional);
        let end = base + image_size.div_ceil(PAGE_SIZE) * PAGE_SIZE;
        // Everything in the image is read only and not executable, then the
        // sections add what they need.
        let mut page = base;
        while page < end {
            let Some(slot) = page_entry(page) else {
                return false;
            };
            slot.write(page as u64 | image_flags(false, false));
            page += PAGE_SIZE;
        }
        let _ = headers_size;
        for i in 0..sections {
            let s = table.add(i * 40);
            let size = (s.add(8) as *const u32).read_unaligned() as usize;
            let address = base + (s.add(12) as *const u32).read_unaligned() as usize;
            let flags = (s.add(36) as *const u32).read_unaligned();
            let (execute, write) = (flags & 0x2000_0000 != 0, flags & 0x8000_0000 != 0);
            let mut page = address & !(PAGE_SIZE - 1);
            while page < address + size {
                let Some(slot) = page_entry(page) else {
                    return false;
                };
                let mut value = slot.read() | PRESENT;
                if write {
                    value |= WRITE;
                }
                if execute {
                    value &= !NO_EXECUTE;
                }
                slot.write(value);
                page += PAGE_SIZE;
            }
        }
    }
    true
}

/// Builds the tables and switches to them. Returns false, and leaves the
/// firmware tables in place, when something is missing.
///
/// `map` and its arguments are the memory map the boot code obtained from the
/// firmware, and `screen` is the framebuffer as address and size in bytes.
///
/// # Safety
///
/// Same contract as `memory::parse_uefi_map`. The page allocator must be
/// running and this must be called once, before threads exist.
pub unsafe fn init_uefi(
    map: *const u8,
    size: usize,
    stride: usize,
    screen: Option<(usize, usize)>,
) -> bool {
    let Some(root) = new_table() else {
        return false;
    };
    ROOT.store(root, Ordering::Relaxed);
    let mut ok = true;
    // SAFETY: the tables are the new ones, nothing uses them yet.
    unsafe {
        ok &= map_range(0, DEVICE_HOLE);
        memory::parse_uefi_map(map, size, stride, |region, _| {
            ok &= map_range(region.start, region.bytes);
        });
        if let Some((base, bytes)) = screen {
            ok &= map_range(base, bytes);
        }
        ok &= protect_image();
        // The first page stays unmapped so that a null pointer faults.
        if let Some(slot) = page_entry(0) {
            slot.write(0);
        }
    }
    if !ok {
        ROOT.store(0, Ordering::Relaxed);
        return false;
    }
    let efer = rdmsr(EFER);
    wrmsr(EFER, efer | EFER_NO_EXECUTE);
    // SAFETY: the new tables map everything the kernel is using, with the
    // image and the stack it runs on among them.
    unsafe {
        let cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack));
        asm!("mov cr0, {}", in(reg) cr0 | CR0_WRITE_PROTECT, options(nostack));
        asm!("mov cr3, {}", in(reg) root, options(nostack));
    }
    true
}

fn rdmsr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: the register exists on every processor the kernel runs on.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack))
    };
    u64::from(high) << 32 | u64::from(low)
}

fn wrmsr(msr: u32, value: u64) {
    // SAFETY: as above.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nomem, nostack))
    };
}

/// True once the kernel runs on its own tables.
pub fn active() -> bool {
    ROOT.load(Ordering::Relaxed) != 0
}

/// Unmaps one page, so that any access to it faults. Returns false when the
/// kernel still runs on the firmware tables or memory ran out.
pub fn unmap_page(address: usize) -> bool {
    if !active() {
        return false;
    }
    let _guard = crate::preempt::Guard::new();
    // SAFETY: the tables are live and the address is page aligned by the caller.
    unsafe {
        let Some(slot) = page_entry(address) else {
            return false;
        };
        slot.write(0);
    }
    flush(address);
    true
}

/// Maps a page that `unmap_page` took away, readable, writable and not executable.
pub fn remap_page(address: usize) {
    if !active() {
        return;
    }
    let _guard = crate::preempt::Guard::new();
    // SAFETY: as in `unmap_page`.
    unsafe {
        if let Some(slot) = page_entry(address) {
            slot.write(address as u64 | PRESENT | WRITE | USER | NO_EXECUTE);
        }
    }
    flush(address);
}
