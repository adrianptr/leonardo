use super::*;

fn heap(size: usize) -> (Heap, std::vec::Vec<u8>) {
    let mut arena = std::vec![0u8; size + GRANULE];
    let heap = Heap::new();
    // SAFETY: the arena outlives the heap in every test.
    unsafe { heap.init(arena.as_mut_ptr(), size + GRANULE) };
    (heap, arena)
}

fn layout(size: usize) -> Layout {
    Layout::from_size_align(size, 8).unwrap()
}

#[test]
fn small_blocks_are_recycled() {
    let (heap, _arena) = heap(4096);
    // SAFETY: layouts are valid and blocks are freed with their layout.
    unsafe {
        let a = heap.alloc(layout(24));
        assert!(!a.is_null());
        heap.dealloc(a, layout(24));
        let b = heap.alloc(layout(30));
        assert_eq!(a, b);
    }
}

#[test]
fn large_blocks_merge_and_return_to_the_bump_area() {
    let (heap, _arena) = heap(64 * 1024);
    let before = heap.free_bytes();
    // SAFETY: layouts are valid and blocks are freed with their layout.
    unsafe {
        let a = heap.alloc(layout(5000));
        let b = heap.alloc(layout(6000));
        let c = heap.alloc(layout(7000));
        assert!(!a.is_null() && !b.is_null() && !c.is_null());
        heap.dealloc(a, layout(5000));
        heap.dealloc(c, layout(7000));
        heap.dealloc(b, layout(6000));
    }
    assert_eq!(heap.free_bytes(), before);
    // SAFETY: as above.
    unsafe {
        let big = heap.alloc(layout(18000));
        assert!(!big.is_null());
    }
}

#[test]
fn a_freed_hole_is_reused_and_split() {
    let (heap, _arena) = heap(64 * 1024);
    // SAFETY: layouts are valid and blocks are freed with their layout.
    unsafe {
        let a = heap.alloc(layout(8000));
        let _keep = heap.alloc(layout(100));
        heap.dealloc(a, layout(8000));
        let b = heap.alloc(layout(3000));
        assert_eq!(a, b);
        let c = heap.alloc(layout(4000));
        assert_eq!(c as usize, a as usize + 3008);
    }
}

fn more(size: usize) -> Option<(usize, usize)> {
    // Leaks a chunk on purpose, the process ends with the test.
    let bytes = size.max(8192);
    let chunk = std::vec![0u8; bytes + GRANULE].leak();
    Some((chunk.as_mut_ptr() as usize, bytes + GRANULE))
}

#[test]
fn the_heap_grows_when_it_runs_out() {
    let (heap, _arena) = heap(1024);
    heap.set_grow(more);
    let before = heap.capacity();
    // SAFETY: the layouts are valid and blocks are freed with their layout.
    unsafe {
        let a = heap.alloc(layout(4096));
        assert!(!a.is_null());
        assert!(heap.capacity() > before);
        // The tail of the first chunk still serves small blocks.
        let b = heap.alloc(layout(64));
        assert!(!b.is_null());
        heap.dealloc(a, layout(4096));
    }
}

#[test]
fn running_out_gives_null() {
    let (heap, _arena) = heap(1024);
    // SAFETY: the layout is valid.
    assert!(unsafe { heap.alloc(layout(4096)) }.is_null());
}
