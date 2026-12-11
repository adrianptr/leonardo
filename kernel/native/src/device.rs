//! Safe access to device registers and DMA memory for drivers written in
//! JavaScript. A driver may only touch regions it asked for: register areas
//! it mapped and memory it took for the device to read and write.

use crate::memory;
use core::cell::UnsafeCell;

/// The most regions the kernel tracks at the same time.
const SLOTS: usize = 32;

/// A region a driver may reach, `bytes` of 0 means the slot is free.
#[derive(Clone, Copy)]
struct Region {
    start: usize,
    bytes: usize,
    dma: bool,
}

/// The regions that were handed out.
pub struct Regions {
    slots: [Region; SLOTS],
}

impl Regions {
    pub const fn new() -> Regions {
        Regions {
            slots: [Region {
                start: 0,
                bytes: 0,
                dma: false,
            }; SLOTS],
        }
    }

    /// Records a region. Returns false when the table is full.
    pub fn add(&mut self, start: usize, bytes: usize, dma: bool) -> bool {
        match self.slots.iter_mut().find(|r| r.bytes == 0) {
            Some(slot) => {
                *slot = Region { start, bytes, dma };
                true
            }
            None => false,
        }
    }

    /// Forgets the DMA region that starts at `start`, returns its size.
    pub fn remove_dma(&mut self, start: usize) -> Option<usize> {
        let slot = self
            .slots
            .iter_mut()
            .find(|r| r.dma && r.bytes != 0 && r.start == start)?;
        let bytes = slot.bytes;
        slot.bytes = 0;
        Some(bytes)
    }

    /// Whether `bytes` from `address` lie inside one recorded region.
    pub fn contains(&self, address: usize, bytes: usize) -> bool {
        let Some(end) = address.checked_add(bytes) else {
            return false;
        };
        self.slots
            .iter()
            .any(|r| r.bytes != 0 && address >= r.start && end <= r.start + r.bytes)
    }
}

impl Default for Regions {
    fn default() -> Self {
        Regions::new()
    }
}

struct Shared(UnsafeCell<Regions>);

// SAFETY: every access happens with the kernel lock held.
unsafe impl Sync for Shared {}

static REGIONS: Shared = Shared(UnsafeCell::new(Regions::new()));

fn with<R>(f: impl FnOnce(&mut Regions) -> R) -> R {
    let _guard = crate::preempt::Guard::new();
    // SAFETY: the kernel lock is held, nobody else touches the table.
    f(unsafe { &mut *REGIONS.0.get() })
}

/// Takes zeroed pages the device can read and write. Returns the physical
/// address, which is also the virtual one.
pub fn dma_alloc(pages: usize) -> Option<usize> {
    if pages == 0 || pages > 1024 {
        return None;
    }
    let address = memory::alloc_pages(pages)?;
    let bytes = pages * 4096;
    // SAFETY: the pages were just taken and are identity mapped.
    unsafe { core::ptr::write_bytes(address as *mut u8, 0, bytes) };
    if with(|r| r.add(address, bytes, true)) {
        Some(address)
    } else {
        memory::free_pages(address, pages);
        None
    }
}

/// Gives DMA pages back. Only the exact address from `dma_alloc` works.
pub fn dma_free(address: usize) -> bool {
    match with(|r| r.remove_dma(address)) {
        Some(bytes) => {
            memory::free_pages(address, bytes / 4096);
            true
        }
        None => false,
    }
}

/// Maps a register area uncached and lets the driver use it.
#[cfg(target_arch = "x86_64")]
pub fn map_registers(address: usize, bytes: usize) -> bool {
    if bytes == 0 || bytes > (16 << 20) {
        return false;
    }
    let first = address & !4095;
    let end = (address + bytes + 4095) & !4095;
    let mut page = first;
    while page < end {
        if !crate::paging::map_device(page) {
            return false;
        }
        page += 4096;
    }
    with(|r| r.add(first, end - first, false))
}

/// Reads 8, 16 or 32 bits from an allowed region.
pub fn read(address: usize, width: usize) -> Option<u32> {
    if !matches!(width, 1 | 2 | 4)
        || !address.is_multiple_of(width)
        || !with(|r| r.contains(address, width))
    {
        return None;
    }
    // SAFETY: the region is mapped and the address is aligned.
    unsafe {
        Some(match width {
            1 => u32::from(core::ptr::read_volatile(address as *const u8)),
            2 => u32::from(core::ptr::read_volatile(address as *const u16)),
            _ => core::ptr::read_volatile(address as *const u32),
        })
    }
}

/// Writes 8, 16 or 32 bits to an allowed region.
pub fn write(address: usize, width: usize, value: u32) -> bool {
    if !matches!(width, 1 | 2 | 4)
        || !address.is_multiple_of(width)
        || !with(|r| r.contains(address, width))
    {
        return false;
    }
    // SAFETY: the region is mapped and the address is aligned.
    unsafe {
        match width {
            1 => core::ptr::write_volatile(address as *mut u8, value as u8),
            2 => core::ptr::write_volatile(address as *mut u16, value as u16),
            _ => core::ptr::write_volatile(address as *mut u32, value),
        }
    }
    true
}

/// Copies from an allowed region into `out`.
pub fn copy_out(address: usize, out: &mut [u8]) -> bool {
    if !with(|r| r.contains(address, out.len())) {
        return false;
    }
    // SAFETY: the region is mapped and big enough.
    unsafe { core::ptr::copy_nonoverlapping(address as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

/// Copies `data` into an allowed region.
pub fn copy_in(address: usize, data: &[u8]) -> bool {
    if !with(|r| r.contains(address, data.len())) {
        return false;
    }
    // SAFETY: the region is mapped and big enough.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len()) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_limit_access() {
        let mut r = Regions::new();
        assert!(r.add(0x1000, 0x2000, true));
        assert!(r.contains(0x1000, 4));
        assert!(r.contains(0x2ffc, 4));
        assert!(!r.contains(0x2ffd, 4));
        assert!(!r.contains(0xfff, 2));
        assert!(!r.contains(usize::MAX, 2));
    }

    #[test]
    fn dma_regions_can_be_removed() {
        let mut r = Regions::new();
        assert!(r.add(0x1000, 0x1000, true));
        assert!(r.add(0x9000, 0x1000, false));
        assert_eq!(r.remove_dma(0x9000), None);
        assert_eq!(r.remove_dma(0x1000), Some(0x1000));
        assert!(!r.contains(0x1000, 1));
    }

    #[test]
    fn table_fills_up() {
        let mut r = Regions::new();
        for i in 0..SLOTS {
            assert!(r.add(i * 0x1000, 0x1000, true));
        }
        assert!(!r.add(0x100000, 0x1000, true));
    }
}
