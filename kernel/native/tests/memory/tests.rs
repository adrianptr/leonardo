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
