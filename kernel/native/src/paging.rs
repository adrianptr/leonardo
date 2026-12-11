//! Page tables owned by the kernel.
//!
//! The firmware leaves the machine with its own tables, which live in memory
//! the kernel takes back and which allow everything. This module builds new
//! ones. Memory stays identity mapped, so a virtual address is the physical
//! one, but with rules the firmware did not enforce.
//!
//! - Nothing is executable except the code of the kernel image.
//! - The code and the read only data of the image cannot be written.
//! - Ring 3 can reach only the code and read only data of the image, which
//!   hold the engine that processes run, and the memory of its own process.
//!   Every process has its own tables that share these for the kernel part.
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
const NO_CACHE: u64 = (1 << 3) | (1 << 4);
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
                slot.write(address as u64 | PRESENT | WRITE | HUGE | NO_EXECUTE);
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
            let flags = (value & (WRITE | NO_EXECUTE)) | PRESENT;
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
    PRESENT | if write { WRITE } else { USER } | if execute { 0 } else { NO_EXECUTE }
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
                    // Data of the kernel is closed to ring 3, code and
                    // read only data stay open because processes run the
                    // engine that lives in the image.
                    value |= WRITE;
                    value &= !USER;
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
    crate::smp::flush_others();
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
            slot.write(address as u64 | PRESENT | WRITE | NO_EXECUTE);
        }
    }
    flush(address);
    crate::smp::flush_others();
}

// Address spaces of processes

/// The first byte of the part of the address space that belongs to one
/// process. It is the last slot of the lower half, far above any memory or
/// device the kernel maps, so every table can share the kernel below it.
pub const PRIVATE_BASE: usize = 255 << 39;

/// Where the heap of a process starts. The first page holds the state of the
/// allocator and the number of the process, the memory comes after it.
pub const HEAP_BASE: usize = PRIVATE_BASE + (1 << 30);
/// Where in the first heap page the number of the process is kept.
pub const PID_ADDRESS: usize = HEAP_BASE + 2048;

/// Switches to another set of page tables.
pub fn activate(root: usize) {
    // SAFETY: the callers pass the root of tables that map the kernel, the
    // code that runs now included.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack)) };
}

/// The tables the kernel itself runs on, 0 before `init_uefi`.
pub fn kernel_root() -> usize {
    ROOT.load(Ordering::Relaxed)
}

/// The part of memory that belongs to one process, and the tables that map
/// it. Everything the kernel maps is shared with it by pointing at the same
/// lower level tables, what the process owns lives from `PRIVATE_BASE` up and
/// goes back to the machine when the value is dropped.
pub struct AddressSpace {
    root: usize,
    tables: alloc::vec::Vec<usize>,
    /// Blocks of memory the process owns, as physical address, pages and the
    /// address they are mapped at. The physical address is 0 while the block
    /// is swapped out.
    blocks: alloc::vec::Vec<(usize, usize, usize)>,
    /// The memory is out on the swap area.
    swapped: bool,
    /// Pages the heap has after its first one.
    heap_pages: usize,
    /// The most pages the heap may have.
    heap_limit: usize,
    /// Where the stack of the process is.
    stack: (usize, usize),
}

impl AddressSpace {
    /// Makes tables that map the kernel and nothing else yet.
    pub fn new() -> Option<AddressSpace> {
        let kernel = kernel_root();
        if kernel == 0 {
            return None;
        }
        let root = new_table()?;
        // SAFETY: both are live tables of 512 entries and the slot is below the private one.
        unsafe {
            for i in 0..(PRIVATE_BASE >> 39) {
                entry(root, i).write(entry(kernel, i).read());
            }
        }
        Some(AddressSpace {
            root,
            tables: alloc::vec![root],
            blocks: alloc::vec::Vec::new(),
            swapped: false,
            heap_pages: 0,
            heap_limit: 0,
            stack: (0, 0),
        })
    }

    /// The root of the tables, what goes into cr3.
    pub fn root(&self) -> usize {
        self.root
    }

    /// Takes `pages` zeroed pages from the machine, maps them readable and
    /// writable but not executable at `address`, and returns where they are
    /// in physical memory.
    pub fn allocate(&mut self, address: usize, pages: usize) -> Option<usize> {
        let physical = memory::alloc_pages(pages)?;
        // SAFETY: the pages are ours.
        unsafe { core::ptr::write_bytes(physical as *mut u8, 0, pages * PAGE_SIZE) };
        self.blocks.push((physical, pages, address));
        for i in 0..pages {
            if !self.map_page(address + i * PAGE_SIZE, physical + i * PAGE_SIZE) {
                return None;
            }
        }
        Some(physical)
    }

    fn map_page(&mut self, address: usize, physical: usize) -> bool {
        debug_assert!(address >= PRIVATE_BASE);
        let mut table = self.root;
        for shift in [39, 30, 21] {
            // SAFETY: the table is one of ours and the index is masked to 9 bits.
            let slot = unsafe { entry(table, (address >> shift) & 511) };
            // SAFETY: as above.
            let value = unsafe { slot.read() };
            if value & PRESENT == 0 {
                let Some(next) = new_table() else {
                    return false;
                };
                self.tables.push(next);
                // SAFETY: the slot is an entry of a live table.
                unsafe { slot.write(next as u64 | PRESENT | WRITE | USER) };
                table = next;
            } else {
                table = (value & ADDRESS) as usize;
            }
        }
        // SAFETY: the last level table is one of ours.
        unsafe {
            entry(table, (address >> 12) & 511)
                .write(physical as u64 | PRESENT | WRITE | USER | NO_EXECUTE);
        }
        true
    }

    /// Sets up the heap, with the page for the allocator state, and the most
    /// bytes it may grow to. Returns where the state page is in physical
    /// memory.
    pub fn start_heap(&mut self, limit_bytes: usize) -> Option<usize> {
        self.heap_limit = limit_bytes / PAGE_SIZE;
        self.allocate(HEAP_BASE, 1)
    }

    /// Adds `bytes` to the end of the heap and returns where they begin, or
    /// None when the limit is reached or memory has run out.
    pub fn grow_heap(&mut self, bytes: usize) -> Option<usize> {
        let pages = bytes.div_ceil(PAGE_SIZE);
        if pages == 0 || self.heap_pages + pages > self.heap_limit {
            return None;
        }
        let address = HEAP_BASE + PAGE_SIZE + self.heap_pages * PAGE_SIZE;
        self.allocate(address, pages)?;
        self.heap_pages += pages;
        Some(address)
    }

    /// Tells where the stack is, for `owns`.
    pub fn set_stack(&mut self, start: usize, bytes: usize) {
        self.stack = (start, bytes);
    }

    /// True when the whole range lies in memory the process owns.
    pub fn owns(&self, address: usize, bytes: usize) -> bool {
        let Some(end) = address.checked_add(bytes) else {
            return false;
        };
        let (stack, stack_bytes) = self.stack;
        let heap_end = HEAP_BASE + PAGE_SIZE * (1 + self.heap_pages);
        (address >= stack && end <= stack + stack_bytes)
            || (address >= HEAP_BASE && end <= heap_end)
    }

    /// Pages the process owns, tables not counted.
    pub fn pages(&self) -> usize {
        self.blocks.iter().map(|b| b.1).sum()
    }

    /// Pages that sit in memory now, none while the process is swapped out.
    pub fn resident_pages(&self) -> usize {
        self.blocks.iter().filter(|b| b.0 != 0).map(|b| b.1).sum()
    }

    pub fn is_swapped(&self) -> bool {
        self.swapped
    }

    /// The block and the offset in it of a page of the whole memory, counted
    /// block after block.
    fn locate(&self, index: usize) -> Option<(usize, usize)> {
        let mut left = index;
        for (i, block) in self.blocks.iter().enumerate() {
            if left < block.1 {
                return Some((i, left));
            }
            left -= block.1;
        }
        None
    }

    /// What every page holds, 0 when all zero, 1 when it is all `paint` and 2
    /// when it has anything else, in the order of `read_page`.
    pub fn page_kinds(&self, paint: u64) -> alloc::vec::Vec<u8> {
        let mut kinds = alloc::vec::Vec::new();
        for &(physical, pages, _) in &self.blocks {
            for i in 0..pages {
                let words = (physical + i * PAGE_SIZE) as *const u64;
                let (mut zero, mut painted) = (true, true);
                for w in 0..PAGE_SIZE / 8 {
                    // SAFETY: the block is ours and is not swapped out.
                    let value = unsafe { words.add(w).read() };
                    zero &= value == 0;
                    painted &= value == paint;
                    if !zero && !painted {
                        break;
                    }
                }
                kinds.push(if zero {
                    0
                } else if painted {
                    1
                } else {
                    2
                });
            }
        }
        kinds
    }

    /// The bytes of one page, while the memory is not swapped out.
    pub fn read_page(&self, index: usize) -> Option<&[u8]> {
        if self.swapped {
            return None;
        }
        let (block, offset) = self.locate(index)?;
        let physical = self.blocks[block].0 + offset * PAGE_SIZE;
        // SAFETY: the page is part of a block that is ours and resident.
        Some(unsafe { core::slice::from_raw_parts(physical as *const u8, PAGE_SIZE) })
    }

    fn unmap_page(&mut self, address: usize) {
        let mut table = self.root;
        for shift in [39, 30, 21] {
            // SAFETY: the table is one of ours and the index is masked to 9 bits.
            let value = unsafe { entry(table, (address >> shift) & 511).read() };
            if value & PRESENT == 0 {
                return;
            }
            table = (value & ADDRESS) as usize;
        }
        // SAFETY: the last level table is one of ours.
        unsafe { entry(table, (address >> 12) & 511).write(0) };
    }

    /// Gives the pages of the process back to the machine and unmaps them. The
    /// tables stay, so `restore` can put the memory back at the same addresses.
    pub fn discard(&mut self) {
        if self.swapped {
            return;
        }
        for i in 0..self.blocks.len() {
            let (physical, pages, address) = self.blocks[i];
            for p in 0..pages {
                self.unmap_page(address + p * PAGE_SIZE);
            }
            memory::free_pages(physical, pages);
            self.blocks[i].0 = 0;
        }
        self.swapped = true;
    }

    /// Takes pages again for a swapped memory, maps them where they were and
    /// fills the pages that were all `paint`. Pages of kind 2 are zero until
    /// `write_page` fills them. False when the machine has no memory for it,
    /// nothing changes then.
    pub fn restore(&mut self, kinds: &[u8], paint: u64) -> bool {
        if !self.swapped || kinds.len() != self.pages() {
            return false;
        }
        let mut taken: alloc::vec::Vec<(usize, usize)> = alloc::vec::Vec::new();
        for block in &self.blocks {
            match memory::alloc_pages(block.1) {
                Some(physical) => taken.push((physical, block.1)),
                None => {
                    for (physical, pages) in taken {
                        memory::free_pages(physical, pages);
                    }
                    return false;
                }
            }
        }
        let mut index = 0;
        for (i, &(physical, pages)) in taken.iter().enumerate() {
            let address = self.blocks[i].2;
            for p in 0..pages {
                let at = physical + p * PAGE_SIZE;
                // SAFETY: the pages are ours.
                unsafe {
                    let words = at as *mut u64;
                    let fill = if kinds[index] == 1 { paint } else { 0 };
                    for w in 0..PAGE_SIZE / 8 {
                        words.add(w).write(fill);
                    }
                }
                self.map_page(address + p * PAGE_SIZE, at);
                index += 1;
            }
            self.blocks[i].0 = physical;
        }
        self.swapped = false;
        true
    }

    /// Fills a page of a memory that was just restored.
    pub fn write_page(&mut self, index: usize, data: &[u8]) -> bool {
        if self.swapped || data.len() != PAGE_SIZE {
            return false;
        }
        let Some((block, offset)) = self.locate(index) else {
            return false;
        };
        let physical = self.blocks[block].0 + offset * PAGE_SIZE;
        // SAFETY: the page is part of a block that is ours and resident.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), physical as *mut u8, PAGE_SIZE) };
        true
    }

    /// Where the first block is, which is the stack.
    pub fn first_block(&self) -> usize {
        self.blocks.first().map_or(0, |b| b.0)
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        for &(physical, pages, _) in &self.blocks {
            if physical != 0 {
                memory::free_pages(physical, pages);
            }
        }
        // The first table is the root, the others come after.
        for &table in &self.tables {
            memory::free_pages(table, 1);
        }
    }
}

/// Maps the page of a device register area so that the processor does not
/// cache it. Returns false when the kernel does not run on its own tables.
pub fn map_device(address: usize) -> bool {
    if !active() {
        return false;
    }
    let page = address & !(PAGE_SIZE - 1);
    let _guard = crate::preempt::Guard::new();
    // SAFETY: the tables are live, and the page is mapped first when it is not.
    unsafe {
        if !map_range(page, PAGE_SIZE) {
            return false;
        }
        let Some(slot) = page_entry(page) else {
            return false;
        };
        slot.write(page as u64 | PRESENT | WRITE | NO_EXECUTE | NO_CACHE);
    }
    flush(page);
    crate::smp::flush_others();
    true
}

/// Lets code run from a page, or takes that right away again. Used for the
/// short time the start code of other processors lives in low memory.
pub fn set_executable(address: usize, executable: bool) {
    if !active() {
        return;
    }
    let page = address & !(PAGE_SIZE - 1);
    let _guard = crate::preempt::Guard::new();
    // SAFETY: the tables are live and the page is mapped.
    unsafe {
        if let Some(slot) = page_entry(page) {
            let value = slot.read();
            slot.write(if executable {
                value & !NO_EXECUTE
            } else {
                value | NO_EXECUTE
            });
        }
    }
    flush(page);
    crate::smp::flush_others();
}
