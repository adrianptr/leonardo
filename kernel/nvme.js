// NVMe disk driver. The controller is driven through queues in memory that it
// reads and writes by DMA, one pair for admin commands and one for reads and
// writes. A command goes in the submission queue, the doorbell tells the
// controller, and the answer shows in the completion queue. The answers raise
// a message signaled interrupt, polling is the fallback.

import { BlockDevice, storage, vectors } from "./storage.js";

const CLASS = 0x01;
const SUBCLASS = 0x08;
const INTERFACE = 0x02;

const SECTOR = 512;
// Entries in each queue, and the size of one entry in each kind.
const ENTRIES = 16;
const SUBMISSION = 64;
const COMPLETION = 16;
const PAGE = 4096;
// A request moves at most one page, 8 sectors.
const MAX_SECTORS = 8;
const WAIT_MS = 50;
const WAITS = 100;

// Registers, offsets from the base address.
const CAP = 0x00;
const CC = 0x14;
const CSTS = 0x1c;
const AQA = 0x24;
const ASQ = 0x28;
const ACQ = 0x30;
const DOORBELLS = 0x1000;

// Admin and NVM command codes.
const ADMIN_CREATE_SQ = 0x01;
const ADMIN_CREATE_CQ = 0x05;
const ADMIN_IDENTIFY = 0x06;
const NVM_WRITE = 0x01;
const NVM_READ = 0x02;

// One pair of queues, with the place of its doorbells.
class QueuePair {
  constructor(submission, completion, sqDoorbell, cqDoorbell) {
    this.submission = submission;
    this.completion = completion;
    this.sqDoorbell = sqDoorbell;
    this.cqDoorbell = cqDoorbell;
    this.tail = 0;
    this.head = 0;
    // The controller flips the phase bit of its answers each time it goes around the queue.
    this.phase = 1;
    this.next = 1;
  }
}

export class NvmeDisk extends BlockDevice {
  static matches(pci) {
    return pci.class === CLASS && pci.subclass === SUBCLASS && pci.interface === INTERFACE;
  }

  static name(index) {
    return "nvme" + index + "n1";
  }

  static probe(pci, index) {
    const disk = new NvmeDisk(NvmeDisk.name(index), pci);
    return disk.initialize() ? [disk] : [];
  }

  constructor(name, pci) {
    super(name, 0);
    this.kind = "nvme";
    this.pci = pci;
    this.interrupts = false;
    this.vector = 0;
    this.admin = null;
    this.io = null;
    this.data = 0;
  }

  static write64(address, value) {
    Kernel.device.write32(address, value >>> 0);
    Kernel.device.write32(address + 4, Math.floor(value / 4294967296));
  }

  #read(offset) {
    return Kernel.device.read32(this.base + offset);
  }

  #write(offset, value) {
    Kernel.device.write32(this.base + offset, value >>> 0);
  }

  // Waits until the ready bit of the controller has the wanted value.
  #waitReady(wanted) {
    for (let i = 0; i < 2000000; i++) {
      if ((this.#read(CSTS) & 1) === wanted) {
        return true;
      }
    }
    return false;
  }

  // Sends one command and waits for its answer, returns the first word of the answer.
  #command(queue, opcode, nsid, prp, cdw10, cdw11, cdw12) {
    const at = queue.submission + queue.tail * SUBMISSION;
    for (let i = 0; i < SUBMISSION; i += 4) {
      Kernel.device.write32(at + i, 0);
    }
    Kernel.device.write32(at, opcode | (queue.next << 16));
    Kernel.device.write32(at + 4, nsid);
    NvmeDisk.write64(at + 24, prp);
    Kernel.device.write32(at + 40, cdw10 >>> 0);
    Kernel.device.write32(at + 44, cdw11 >>> 0);
    Kernel.device.write32(at + 48, cdw12 >>> 0);
    queue.next = (queue.next + 1) & 0xffff;
    queue.tail = (queue.tail + 1) % ENTRIES;
    // The count is read before the doorbell so an answer cannot be missed.
    let seen = this.interrupts ? Kernel.msi.count(this.vector) : 0;
    Kernel.device.write32(queue.sqDoorbell, queue.tail);
    const answer = queue.completion + queue.head * COMPLETION;
    const limit = this.interrupts ? WAITS : 2000000;
    for (let spin = 0; spin < limit; spin++) {
      const word = Kernel.device.read32(answer + 12);
      if (((word >>> 16) & 1) === queue.phase) {
        const result = Kernel.device.read32(answer);
        queue.head = (queue.head + 1) % ENTRIES;
        if (queue.head === 0) {
          queue.phase ^= 1;
        }
        Kernel.device.write32(queue.cqDoorbell, queue.head);
        const status = word >>> 17;
        if (status !== 0) {
          throw new Error("nvme command failed with status " + status.toString(16));
        }
        return result;
      }
      if (this.interrupts) {
        seen = Kernel.msi.wait(this.vector, seen, WAIT_MS);
      }
    }
    throw new Error("nvme command timed out");
  }

  // Starts the controller and finds the first namespace. False when it cannot be used.
  initialize() {
    const bar = this.pci.bar(0);
    const size = this.pci.barSize(0);
    if (bar === 0 || size === 0 || !Kernel.device.mapRegisters(bar, Math.min(size, 0x2000))) {
      return false;
    }
    this.base = bar;
    this.pci.enable();
    this.vector = vectors.next;
    this.interrupts = this.pci.enableMsix(1, this.vector) === 1;
    if (this.interrupts) {
      vectors.take();
    }
    const stride = 4 << (this.#read(CAP + 4) & 0xf);

    // Stop the controller before its queues change.
    this.#write(CC, 0);
    if (!this.#waitReady(0)) {
      return false;
    }
    const memory = Kernel.device.dmaAlloc(5);
    if (memory === null) {
      return false;
    }
    this.memory = memory;
    this.data = memory + 4 * PAGE;
    this.admin = new QueuePair(memory, memory + PAGE, this.base + DOORBELLS, this.base + DOORBELLS + stride);
    this.io = new QueuePair(
      memory + 2 * PAGE,
      memory + 3 * PAGE,
      this.base + DOORBELLS + 2 * stride,
      this.base + DOORBELLS + 3 * stride,
    );
    this.#write(AQA, ((ENTRIES - 1) << 16) | (ENTRIES - 1));
    NvmeDisk.write64(this.base + ASQ, this.admin.submission);
    NvmeDisk.write64(this.base + ACQ, this.admin.completion);
    // Enable it with 64 byte submission entries, 16 byte completion entries and 4 KiB pages.
    this.#write(CC, 1 | (6 << 16) | (4 << 20));
    if (!this.#waitReady(1)) {
      return false;
    }

    // The first namespace, its size and the size of its sectors.
    this.#command(this.admin, ADMIN_IDENTIFY, 1, this.data, 0, 0, 0);
    const low = Kernel.device.read32(this.data);
    const high = Kernel.device.read32(this.data + 4);
    const format = Kernel.device.read8(this.data + 26) & 0xf;
    const sectorShift = (Kernel.device.read32(this.data + 128 + 4 * format) >>> 16) & 0xff;
    if (sectorShift !== 9) {
      return false;
    }
    this.sectors = high * 4294967296 + low;

    // One pair of queues for reads and writes, both use vector 0 of the table.
    const flags = this.interrupts ? 3 : 1;
    this.#command(this.admin, ADMIN_CREATE_CQ, 0, this.io.completion, ((ENTRIES - 1) << 16) | 1, flags, 0);
    this.#command(this.admin, ADMIN_CREATE_SQ, 0, this.io.submission, ((ENTRIES - 1) << 16) | 1, (1 << 16) | 1, 0);
    return true;
  }

  #transfer(opcode, sector, count) {
    this.#command(this.io, opcode, 1, this.data, sector >>> 0, Math.floor(sector / 4294967296), count - 1);
  }

  readSectors(sector, count) {
    const out = new Uint8Array(count * SECTOR);
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      this.#transfer(NVM_READ, sector + done, n);
      out.set(Kernel.device.copyOut(this.data, n * SECTOR), done * SECTOR);
    }
    return out;
  }

  writeSectors(sector, data) {
    const count = data.length / SECTOR;
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      Kernel.device.copyIn(this.data, data.slice(done * SECTOR, (done + n) * SECTOR));
      this.#transfer(NVM_WRITE, sector + done, n);
    }
  }
}

storage.register(NvmeDisk);
