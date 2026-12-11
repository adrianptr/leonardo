//! Physical memory management.
//!
//! The boot code reports which ranges of memory are free. This module keeps
//! one bit per 4 KiB page (set means in use), hands out single pages and
//! runs of contiguous pages, and takes them back. The kernel heap asks for
//! more pages here when it runs out.

use core::cell::UnsafeCell;

pub const PAGE_SIZE: usize = 4096;

/// Memory below this address is never handed out (legacy areas, the first megabyte).
const LOW_LIMIT: usize = 1 << 20;

/// The page for the start code of other processors lies between these.
const LOW_FLOOR: usize = 0x8000;
const LOW_CEILING: usize = 0xA0000;

/// Pages covered by the global bitmap, 32 GiB of physical memory.
const GLOBAL_PAGES: usize = 8 * 1024 * 1024;

/// A bitmap of pages. The storage is borrowed so the type works with a static
/// array in the kernel and with a vector in tests.
pub struct Pages<'a> {
    bits: &'a mut [u64],
    pages: usize,
    free: usize,
    total: usize,
    hint: usize,
}

impl<'a> Pages<'a> {
    /// Creates a map with every page in use. `bits` covers `bits.len() * 64` pages.
    pub fn new(bits: &'a mut [u64]) -> Pages<'a> {
        bits.fill(u64::MAX);
        let pages = bits.len() * 64;
        Pages {
            bits,
            pages,
            free: 0,
            total: 0,
            hint: 0,
        }
    }

    fn is_used(&self, page: usize) -> bool {
        self.bits[page / 64] & (1 << (page % 64)) != 0
    }

    fn set(&mut self, page: usize, used: bool) {
        let mask = 1u64 << (page % 64);
        if used {
            self.bits[page / 64] |= mask;
        } else {
            self.bits[page / 64] &= !mask;
        }
    }

    /// Marks a range of memory as free. Partial pages are left out, and so is
    /// everything under the first megabyte or beyond the map.
    pub fn add_free(&mut self, start: usize, bytes: usize) {
        let first = start.max(LOW_LIMIT).div_ceil(PAGE_SIZE);
        let last = ((start + bytes) / PAGE_SIZE).min(self.pages);
        for page in first..last {
            if self.is_used(page) {
                self.set(page, false);
                self.free += 1;
                self.total += 1;
            }
        }
    }

    /// Marks a range as in use, for example the memory of the kernel image.
    pub fn reserve(&mut self, start: usize, bytes: usize) {
        let first = start / PAGE_SIZE;
        let last = (start + bytes).div_ceil(PAGE_SIZE).min(self.pages);
        for page in first..last {
            if !self.is_used(page) {
                self.set(page, true);
                self.free -= 1;
            }
        }
    }

    /// Takes `count` contiguous pages and returns the address of the first.
    pub fn alloc(&mut self, count: usize) -> Option<usize> {
        if count == 0 || count > self.free {
            return None;
        }
        // Start after the last allocation and wrap once, which spreads the
        // use of memory and keeps the search short.
        for (from, to) in [(self.hint, self.pages), (0, self.hint)] {
            let mut run = 0;
            let mut page = from;
            while page < to {
                if self.is_used(page) {
                    run = 0;
                    // Skip a full word of used pages at once.
                    if page % 64 == 0 && self.bits[page / 64] == u64::MAX {
                        page += 64;
                        continue;
                    }
                } else {
                    run += 1;
                    if run == count {
                        let first = page + 1 - count;
                        for p in first..=page {
                            self.set(p, true);
                        }
                        self.free -= count;
                        self.hint = page + 1;
                        return Some(first * PAGE_SIZE);
                    }
                }
                page += 1;
            }
        }
        None
    }

    /// Gives pages back. Pages that are already free are ignored.
    pub fn free(&mut self, address: usize, count: usize) {
        let first = address / PAGE_SIZE;
        for page in first..(first + count).min(self.pages) {
            if self.is_used(page) {
                self.set(page, false);
                self.free += 1;
            }
        }
        self.hint = self.hint.min(first);
    }

    pub fn free_pages(&self) -> usize {
        self.free
    }

    /// Pages that were ever reported free, in use or not.
    pub fn total_pages(&self) -> usize {
        self.total
    }
}

/// One run of memory in the map the boot code hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub start: usize,
    pub bytes: usize,
}

/// What the firmware map says about a run of memory, simplified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Free for the kernel to use.
    Usable,
    /// Anything else, kept for the report.
    Reserved,
}

/// Reads the descriptors of a UEFI memory map. Memory that the firmware
/// services used (code and data) is free once they have ended, and so is
/// plain conventional memory. Everything else stays reserved.
///
/// # Safety
///
/// `map` must point to `size` readable bytes of descriptors spaced `stride` apart.
pub unsafe fn parse_uefi_map(
    map: *const u8,
    size: usize,
    stride: usize,
    mut visit: impl FnMut(Region, Kind),
) {
    if stride < 40 {
        return;
    }
    let mut offset = 0;
    while offset + stride <= size {
        // SAFETY: the descriptor lies inside the buffer, the reads are unaligned safe.
        let (kind, start, pages) = unsafe {
            let p = map.add(offset);
            (
                (p as *const u32).read_unaligned(),
                (p.add(8) as *const u64).read_unaligned(),
                (p.add(24) as *const u64).read_unaligned(),
            )
        };
        let usable = matches!(kind, 3 | 4 | 7);
        visit(
            Region {
                start: start as usize,
                bytes: pages as usize * PAGE_SIZE,
            },
            if usable { Kind::Usable } else { Kind::Reserved },
        );
        offset += stride;
    }
}

struct Global {
    bits: UnsafeCell<[u64; GLOBAL_PAGES / 64]>,
    pages: UnsafeCell<Option<Pages<'static>>>,
    regions: UnsafeCell<usize>,
    low_page: UnsafeCell<usize>,
}

// SAFETY: the kernel runs on one core and interrupt handlers never allocate pages.
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    bits: UnsafeCell::new([u64::MAX; GLOBAL_PAGES / 64]),
    pages: UnsafeCell::new(None),
    regions: UnsafeCell::new(0),
    low_page: UnsafeCell::new(0),
};

fn global() -> Option<&'static mut Pages<'static>> {
    // SAFETY: single threaded access, see the Sync impl.
    unsafe { (*GLOBAL.pages.get()).as_mut() }
}

/// Starts the page allocator from the UEFI memory map the boot code obtained
/// when it left the firmware.
///
/// # Safety
///
/// Same contract as `parse_uefi_map`, and it must be called once. Memory that
/// the kernel already uses (the heap handed over at boot, the map buffer)
/// must be reported by the firmware as loader data so it stays reserved.
pub unsafe fn init_uefi(map: *const u8, size: usize, stride: usize) {
    // SAFETY: single threaded access, called once.
    let pages = unsafe {
        let bits = &mut *GLOBAL.bits.get();
        let slot = &mut *GLOBAL.pages.get();
        slot.insert(Pages::new(bits))
    };
    let mut regions = 0;
    // SAFETY: forwarded from the caller contract.
    unsafe {
        parse_uefi_map(map, size, stride, |region, kind| {
            regions += 1;
            if kind == Kind::Usable {
                pages.add_free(region.start, region.bytes);
                // A free page under 640 KiB, the highest one, is kept for the
                // code that starts the other processors.
                let end = (region.start + region.bytes).min(LOW_CEILING) & !(PAGE_SIZE - 1);
                if end >= region.start + PAGE_SIZE && end - PAGE_SIZE >= LOW_FLOOR {
                    let page = end - PAGE_SIZE;
                    // Single threaded access, called once.
                    let slot = &mut *GLOBAL.low_page.get();
                    if page > *slot {
                        *slot = page;
                    }
                }
            }
        });
        *GLOBAL.regions.get() = regions;
    }
}

/// A free page of memory below 640 KiB that the kernel keeps out of the
/// allocator, or 0 when there is none. The other processors start from there.
pub fn low_page() -> usize {
    // SAFETY: written once by `init_uefi`, before anything reads it.
    unsafe { *GLOBAL.low_page.get() }
}

/// Takes contiguous pages from the machine. Returns the physical address,
/// which is also the virtual one while the kernel runs identity mapped.
pub fn alloc_pages(count: usize) -> Option<usize> {
    let _guard = crate::preempt::Guard::new();
    global()?.alloc(count)
}

/// Gives pages back to the machine.
pub fn free_pages(address: usize, count: usize) {
    let _guard = crate::preempt::Guard::new();
    if let Some(pages) = global() {
        pages.free(address, count);
    }
}

/// A snapshot of the page counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub page_size: usize,
    pub total_pages: usize,
    pub free_pages: usize,
    pub regions: usize,
}

pub fn stats() -> Stats {
    let (total_pages, free_pages) = global().map_or((0, 0), |p| (p.total_pages(), p.free_pages()));
    Stats {
        page_size: PAGE_SIZE,
        total_pages,
        free_pages,
        // SAFETY: single threaded access.
        regions: unsafe { *GLOBAL.regions.get() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1 << 20;

    fn map(bits: &mut [u64]) -> Pages<'_> {
        Pages::new(bits)
    }

    #[test]
    fn free_ranges_are_trimmed_to_whole_pages_above_the_first_megabyte() {
        let mut bits = std::vec![0u64; 64];
        let mut pages = map(&mut bits);
        pages.add_free(0, 4 * MIB / 2);
        // 2 MiB range, the first megabyte is left out.
        assert_eq!(pages.free_pages(), MIB / PAGE_SIZE);
        pages.add_free(2 * MIB + 100, 2 * PAGE_SIZE);
        assert_eq!(pages.free_pages(), MIB / PAGE_SIZE + 1);
        assert_eq!(pages.total_pages(), pages.free_pages());
    }

    #[test]
    fn pages_are_allocated_freed_and_reused() {
        let mut bits = std::vec![0u64; 64];
        let mut pages = map(&mut bits);
        pages.add_free(2 * MIB, 64 * PAGE_SIZE);
        let a = pages.alloc(1).unwrap();
        let b = pages.alloc(10).unwrap();
        assert_eq!(b, a + PAGE_SIZE);
        assert_eq!(pages.free_pages(), 53);
        pages.free(a, 1);
        pages.free(b, 10);
        assert_eq!(pages.free_pages(), 64);
        assert!(pages.alloc(65).is_none());
        assert_eq!(pages.alloc(64).unwrap(), 2 * MIB);
        assert!(pages.alloc(1).is_none());
    }

    #[test]
    fn contiguous_runs_skip_holes_and_wrap_around() {
        let mut bits = std::vec![0u64; 64];
        let mut pages = map(&mut bits);
        pages.add_free(2 * MIB, 16 * PAGE_SIZE);
        let first = pages.alloc(4).unwrap();
        let _second = pages.alloc(4).unwrap();
        let _third = pages.alloc(4).unwrap();
        pages.free(first, 4);
        // A freed run lowers the search start, then the run at the end follows.
        assert_eq!(pages.alloc(4).unwrap(), first);
        assert_eq!(pages.alloc(4).unwrap(), 2 * MIB + 12 * PAGE_SIZE);
        assert!(pages.alloc(1).is_none());
    }

    #[test]
    fn reserved_ranges_are_never_handed_out() {
        let mut bits = std::vec![0u64; 64];
        let mut pages = map(&mut bits);
        pages.add_free(2 * MIB, 8 * PAGE_SIZE);
        pages.reserve(2 * MIB + PAGE_SIZE, 2 * PAGE_SIZE);
        assert_eq!(pages.free_pages(), 6);
        assert_eq!(pages.alloc(1).unwrap(), 2 * MIB);
        assert_eq!(pages.alloc(5).unwrap(), 2 * MIB + 3 * PAGE_SIZE);
    }

    #[test]
    fn a_uefi_map_is_read_with_its_stride() {
        // Two descriptors of 48 bytes, conventional memory and loader data.
        let mut buffer = std::vec![0u8; 96];
        let entries = [(7u32, 0x200000u64, 16u64), (2u32, 0x400000u64, 8u64)];
        for (i, (kind, start, pages)) in entries.iter().enumerate() {
            let o = i * 48;
            buffer[o..o + 4].copy_from_slice(&kind.to_le_bytes());
            buffer[o + 8..o + 16].copy_from_slice(&start.to_le_bytes());
            buffer[o + 24..o + 32].copy_from_slice(&pages.to_le_bytes());
        }
        let mut seen = std::vec::Vec::new();
        // SAFETY: the buffer holds two descriptors of 48 bytes.
        unsafe { parse_uefi_map(buffer.as_ptr(), 96, 48, |r, k| seen.push((r, k))) };
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].1, Kind::Usable);
        assert_eq!(seen[0].0.bytes, 16 * PAGE_SIZE);
        assert_eq!(seen[1].1, Kind::Reserved);
    }
}
