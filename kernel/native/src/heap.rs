//! The kernel allocator.
//!
//! Small blocks come from size classes (16 to 2048 bytes) that are recycled
//! through free lists and never merged. Larger blocks live in an address
//! ordered free list with first fit and merging of neighbours, and the space
//! after the last block is handed out by a bump pointer. Alignments up to 16
//! bytes are supported, which covers everything Mantis allocates.
//!
//! When the memory in hand runs out, the heap asks its grow function for
//! another chunk. The kernel wires that function to the page allocator, so
//! the heap starts small and grows with the machine.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::null_mut;

const GRANULE: usize = 16;
const CLASS_COUNT: usize = 8;
const MAX_SMALL: usize = GRANULE << (CLASS_COUNT - 1);

/// A free block. It lives inside the block it describes.
#[repr(C)]
struct Free {
    size: usize,
    next: *mut Free,
}

struct State {
    classes: [*mut Free; CLASS_COUNT],
    large: *mut Free,
    bump: usize,
    end: usize,
    /// Bytes of every chunk the heap ever received.
    capacity: usize,
    grow: Option<Grow>,
    /// Whether the kernel threads must be kept from switching in the middle of
    /// a change. A heap that belongs to one process is all zeros when it is
    /// made, so zero means no guard.
    guarded: bool,
}

/// Provides a new chunk for at least the given number of bytes, as address and size.
pub type Grow = fn(usize) -> Option<(usize, usize)>;

pub struct Heap {
    state: UnsafeCell<State>,
}

// SAFETY: the kernel runs on one core with interrupts that never allocate.
unsafe impl Sync for Heap {}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

fn class_of(size: usize) -> usize {
    let granules = size.max(1).div_ceil(GRANULE);
    granules.next_power_of_two().trailing_zeros() as usize
}

fn round_up(size: usize) -> usize {
    size.max(GRANULE).div_ceil(GRANULE) * GRANULE
}

impl Heap {
    pub const fn new() -> Heap {
        Heap {
            state: UnsafeCell::new(State {
                classes: [null_mut(); CLASS_COUNT],
                large: null_mut(),
                bump: 0,
                end: 0,
                capacity: 0,
                grow: None,
                guarded: true,
            }),
        }
    }

    /// Gives the heap its memory.
    ///
    /// # Safety
    ///
    /// `base` must point to `size` bytes of writable memory that nothing else uses.
    pub unsafe fn init(&self, base: *mut u8, size: usize) {
        // SAFETY: the kernel is single threaded and init runs before any allocation.
        let state = unsafe { &mut *self.state.get() };
        let start = (base as usize).div_ceil(GRANULE) * GRANULE;
        state.bump = start;
        state.end = (base as usize + size) / GRANULE * GRANULE;
        state.capacity = state.end - state.bump;
    }

    /// Sets the function that supplies more memory when the heap is full.
    pub fn set_grow(&self, grow: Grow) {
        // SAFETY: single threaded access.
        unsafe { (*self.state.get()).grow = Some(grow) };
    }

    /// Sets the function that supplies memory, unless one is set already.
    pub fn ensure_grow(&self, grow: Grow) {
        // SAFETY: the heap is used by one thread at a time.
        let state = unsafe { &mut *self.state.get() };
        state.grow.get_or_insert(grow);
    }

    /// Total bytes the heap manages.
    pub fn capacity(&self) -> usize {
        // SAFETY: single threaded access.
        unsafe { (*self.state.get()).capacity }
    }

    /// Bytes that were never handed out, plus the bytes in large free blocks.
    pub fn free_bytes(&self) -> usize {
        // SAFETY: single threaded access.
        let state = unsafe { &*self.state.get() };
        let mut total = state.end - state.bump;
        let mut node = state.large;
        while !node.is_null() {
            // SAFETY: nodes of the large list are valid free blocks.
            unsafe {
                total += (*node).size;
                node = (*node).next;
            }
        }
        total
    }
}

impl State {
    fn carve(&mut self, size: usize) -> *mut u8 {
        if self.end - self.bump < size && !self.extend(size) {
            return null_mut();
        }
        let p = self.bump;
        self.bump += size;
        p as *mut u8
    }

    /// Asks for a new chunk and continues the bump area there. The space left
    /// in the old chunk becomes a free block.
    fn extend(&mut self, size: usize) -> bool {
        let Some(grow) = self.grow else {
            return false;
        };
        let Some((base, bytes)) = grow(size) else {
            return false;
        };
        let start = base.div_ceil(GRANULE) * GRANULE;
        let end = (base + bytes) / GRANULE * GRANULE;
        if end < start + size {
            return false;
        }
        let rest = self.end - self.bump;
        let old = self.bump;
        self.bump = start;
        self.end = end;
        self.capacity += end - start;
        if rest >= GRANULE {
            // Hand the old tail to the free list. The bump pointer has moved
            // away so the block cannot be merged back into it.
            self.free_large(old as *mut u8, rest);
        }
        true
    }

    fn alloc_large(&mut self, size: usize) -> *mut u8 {
        let mut prev: *mut Free = null_mut();
        let mut node = self.large;
        while !node.is_null() {
            // SAFETY: nodes of the large list are valid free blocks.
            unsafe {
                if (*node).size >= size {
                    let rest = (*node).size - size;
                    let next = if rest >= GRANULE {
                        let tail = (node as usize + size) as *mut Free;
                        (*tail).size = rest;
                        (*tail).next = (*node).next;
                        tail
                    } else {
                        (*node).next
                    };
                    if prev.is_null() {
                        self.large = next;
                    } else {
                        (*prev).next = next;
                    }
                    return node as *mut u8;
                }
                prev = node;
                node = (*node).next;
            }
        }
        self.carve(size)
    }

    fn free_large(&mut self, ptr: *mut u8, size: usize) {
        let addr = ptr as usize;
        // The block that ends where the bump pointer starts just lowers it.
        if addr + size == self.bump {
            self.bump = addr;
            self.release_tail();
            return;
        }
        let mut prev: *mut Free = null_mut();
        let mut node = self.large;
        // SAFETY: nodes of the large list are valid free blocks, and the new
        // block is memory the caller owned.
        unsafe {
            while !node.is_null() && (node as usize) < addr {
                prev = node;
                node = (*node).next;
            }
            let block = ptr as *mut Free;
            (*block).size = size;
            (*block).next = node;
            if prev.is_null() {
                self.large = block;
            } else {
                (*prev).next = block;
            }
            if !node.is_null() && addr + size == node as usize {
                (*block).size += (*node).size;
                (*block).next = (*node).next;
            }
            if !prev.is_null() && prev as usize + (*prev).size == addr {
                (*prev).size += (*block).size;
                (*prev).next = (*block).next;
            }
        }
        self.release_tail();
    }

    /// Gives the last free block back to the bump area when it touches it.
    fn release_tail(&mut self) {
        let mut prev: *mut Free = null_mut();
        let mut node = self.large;
        // SAFETY: nodes of the large list are valid free blocks.
        unsafe {
            while !node.is_null() {
                if (node as usize) + (*node).size == self.bump {
                    self.bump = node as usize;
                    if prev.is_null() {
                        self.large = (*node).next;
                    } else {
                        (*prev).next = (*node).next;
                    }
                    return;
                }
                prev = node;
                node = (*node).next;
            }
        }
    }
}

// SAFETY: blocks never overlap, are aligned to 16 and stay valid until freed.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > GRANULE {
            return null_mut();
        }
        // A thread switch in the middle would let another thread see half a change.
        // SAFETY: single threaded access.
        let state = unsafe { &mut *self.state.get() };
        let _guard = state.guarded.then(crate::preempt::Guard::new);
        if layout.size() <= MAX_SMALL {
            let class = class_of(layout.size());
            let head = state.classes[class];
            if !head.is_null() {
                // SAFETY: free blocks of a class list are valid and unused.
                state.classes[class] = unsafe { (*head).next };
                return head as *mut u8;
            }
            return state.carve(GRANULE << class);
        }
        state.alloc_large(round_up(layout.size()))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: single threaded access.
        let state = unsafe { &mut *self.state.get() };
        let _guard = state.guarded.then(crate::preempt::Guard::new);
        if layout.size() <= MAX_SMALL {
            let class = class_of(layout.size());
            let block = ptr as *mut Free;
            // SAFETY: the block is at least 16 bytes and no longer used.
            unsafe { (*block).next = state.classes[class] };
            state.classes[class] = block;
            return;
        }
        state.free_large(ptr, round_up(layout.size()));
    }
}

#[cfg(test)]
mod tests {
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
}
