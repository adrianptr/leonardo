// Swapping. A process that has nothing to do can leave its memory on the swap
// partition and get it back when it has work again, so idle processes do not
// hold on to memory that busy ones could use. The kernel gives the mechanism,
// Kernel.process.swapKinds and the calls after it, the choices are made here.

import { scan } from "./disks.js";

// The size of one page of memory, and of one slot of the swap area.
const PAGE = 4096;
const SECTORS_PER_PAGE = PAGE / 512;

// Pages of untouched stack and of zeros are not written, they cost nothing.
const KIND_DATA = 2;

// The slots of a swap partition.
export class SwapSpace {
  #used;

  constructor(device) {
    this.device = device;
    this.slots = Math.floor(device.sectors / SECTORS_PER_PAGE);
    this.#used = new Uint8Array(this.slots);
    this.free = this.slots;
    this.next = 0;
  }

  // Takes a free slot, or returns -1 when the area is full.
  allocate() {
    if (this.free === 0) {
      return -1;
    }
    for (let i = 0; i < this.slots; i++) {
      const slot = (this.next + i) % this.slots;
      if (this.#used[slot] === 0) {
        this.#used[slot] = 1;
        this.free--;
        this.next = slot + 1;
        return slot;
      }
    }
    return -1;
  }

  release(slot) {
    if (this.#used[slot] === 1) {
      this.#used[slot] = 0;
      this.free++;
    }
  }

  write(slot, bytes) {
    this.device.write(slot * SECTORS_PER_PAGE, bytes);
  }

  read(slot) {
    return this.device.read(slot * SECTORS_PER_PAGE, SECTORS_PER_PAGE);
  }
}

// Moves processes between memory and the swap area.
export class SwapManager {
  constructor() {
    this.space = null;
    // For each swapped process the kind of every page and the slot of the data pages.
    this.images = new Map();
    this.pagesOut = 0;
    this.pagesIn = 0;
  }

  attach(device) {
    this.space = new SwapSpace(device);
  }

  get available() {
    return this.space !== null;
  }

  // Writes the data of a process to the swap area and gives its memory back.
  // Returns false when the process cannot be swapped or the area is full.
  out(pid) {
    if (!this.space || this.images.has(pid)) {
      return false;
    }
    const kinds = Kernel.process.swapKinds(pid);
    if (!kinds) {
      return false;
    }
    let needed = 0;
    for (let i = 0; i < kinds.length; i++) {
      if (kinds[i] === KIND_DATA) {
        needed++;
      }
    }
    if (needed > this.space.free) {
      return false;
    }
    const slots = new Map();
    for (let i = 0; i < kinds.length; i++) {
      if (kinds[i] === KIND_DATA) {
        const slot = this.space.allocate();
        this.space.write(slot, Kernel.process.swapPage(pid, i));
        slots.set(i, slot);
      }
    }
    if (!Kernel.process.swapOut(pid)) {
      this.#release(slots);
      return false;
    }
    this.images.set(pid, { kinds, slots });
    this.pagesOut += needed;
    return true;
  }

  // Brings a process back. Returns false when the machine has no memory for it.
  in(pid) {
    const image = this.images.get(pid);
    if (!image) {
      return false;
    }
    if (!Kernel.process.swapIn(pid, image.kinds)) {
      return false;
    }
    for (const [index, slot] of image.slots) {
      Kernel.process.swapWrite(pid, index, this.space.read(slot));
    }
    this.pagesIn += image.slots.size;
    this.#release(image.slots);
    this.images.delete(pid);
    return true;
  }

  // Forgets what a process that ended left on the swap area.
  forget(pid) {
    const image = this.images.get(pid);
    if (image) {
      this.#release(image.slots);
      this.images.delete(pid);
    }
  }

  #release(slots) {
    for (const slot of slots.values()) {
      this.space.release(slot);
    }
  }

  // Swaps out processes that wait for something, the biggest first, until the
  // machine has at least wanted free pages or nothing else can go.
  reclaim(wanted) {
    let freed = 0;
    const idle = Kernel.process
      .list()
      .filter((p) => !p.swapped && (p.state === "idle" || p.state === "waiting") && p.pages > 0)
      .sort((a, b) => b.pages - a.pages);
    for (const p of idle) {
      if (Kernel.memory.stats().freePages >= wanted) {
        break;
      }
      if (this.out(p.pid)) {
        freed += p.pages;
      }
    }
    return freed;
  }

  // Drops the swap data of processes that ended.
  sweep() {
    for (const pid of [...this.images.keys()]) {
      const info = Kernel.process.list().find((p) => p.pid === pid);
      if (!info || info.state === "exited" || info.state === "crashed") {
        this.forget(pid);
      }
    }
  }
}

export const swap = new SwapManager();

// The first partition of the swap type is the swap area.
scan.onDone.push(() => {
  const partition = scan.partitions.find((p) => p.kind === "swap");
  if (partition) {
    swap.attach(partition);
  }
});
