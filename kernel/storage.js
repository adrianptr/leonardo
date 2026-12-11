// Block storage. A block device is anything made of 512 byte sectors that can
// be read and written, a disk or a partition of one. File systems only know
// this interface, so they work on any device a driver provides.

import { pci } from "./pci.js";

const SECTOR = 512;

// The interface every block device offers. A driver implements readSectors
// and writeSectors, the checks and the shape of the calls live here.
export class BlockDevice {
  constructor(name, sectors) {
    this.name = name;
    this.sectors = sectors;
    this.sectorSize = SECTOR;
  }

  #check(sector, count) {
    if (!Number.isInteger(sector) || !Number.isInteger(count) || sector < 0 || count < 1) {
      throw new RangeError("invalid sector range");
    }
    if (sector + count > this.sectors) {
      throw new RangeError("sector range is past the end of the device");
    }
  }

  // Reads count sectors and returns them as a Uint8Array.
  read(sector, count = 1) {
    this.#check(sector, count);
    return this.readSectors(sector, count);
  }

  // Writes whole sectors, data must be a multiple of 512 bytes.
  write(sector, data) {
    if (data.length === 0 || data.length % SECTOR !== 0) {
      throw new RangeError("data must be a whole number of sectors");
    }
    this.#check(sector, data.length / SECTOR);
    this.writeSectors(sector, data);
  }

  readSectors() {
    throw new Error("this device cannot be read");
  }

  writeSectors() {
    throw new Error("this device cannot be written");
  }
}

// A window over a part of another device.
export class Partition extends BlockDevice {
  constructor(name, parent, first, sectors) {
    super(name, sectors);
    this.parent = parent;
    this.first = first;
  }

  readSectors(sector, count) {
    return this.parent.read(this.first + sector, count);
  }

  writeSectors(sector, data) {
    this.parent.write(this.first + sector, data);
  }
}

const VENDOR = 0x1af4;
const DEVICE_MODERN = 0x1042;
const QUEUE = 8;

// Offsets inside the memory the driver gives the device.
const AVAIL = 0x100;
const USED = 0x200;
const HEADER = 0x400;
const STATUS = 0x410;
const DATA = 0x1000;
const MAX_SECTORS = 8;
// How long one sleep for an answer of the disk may last, in milliseconds.
const WAIT_MS = 50;
const WAITS = 100;

// A disk of virtual machines and many servers, reached through the PCI bus.
// Requests are synchronous for now, the driver polls the used ring until the
// device answers.
// The vectors of Kernel.msi, every disk with interrupts takes one.
class VectorPool {
  constructor() {
    this.next = 0;
  }

  take() {
    this.next++;
  }
}

export const vectors = new VectorPool();

export class VirtioDisk extends BlockDevice {
  constructor(name, pci) {
    super(name, 0);
    this.kind = "virtio";
    this.pci = pci;
    this.availIndex = 0;
    this.usedIndex = 0;
  }

  static matches(pci) {
    return pci.vendor === VENDOR && pci.id === DEVICE_MODERN;
  }

  static name(index) {
    return "vd" + String.fromCharCode(97 + index);
  }

  // The disks of a device, here one when it starts.
  static probe(pci, index) {
    const disk = new VirtioDisk(VirtioDisk.name(index), pci);
    return disk.initialize() ? [disk] : [];
  }

  static write64(address, value) {
    Kernel.device.write32(address, value >>> 0);
    Kernel.device.write32(address + 4, Math.floor(value / 4294967296));
  }

  // Maps the registers the device describes in its capabilities.
  #locate() {
    const found = { common: null, notify: null, multiplier: 0, config: null };
    for (const cap of this.pci.capabilities()) {
      if (cap.id !== 0x09) {
        continue;
      }
      const type = this.pci.read8(cap.offset + 3);
      const base = this.pci.bar(this.pci.read8(cap.offset + 4));
      const offset = this.pci.read32(cap.offset + 8);
      const length = this.pci.read32(cap.offset + 12);
      if (base === 0) {
        continue;
      }
      if (!Kernel.device.mapRegisters(base + offset, length)) {
        return null;
      }
      if (type === 1) {
        found.common = base + offset;
      } else if (type === 2) {
        found.notify = base + offset;
        found.multiplier = this.pci.read32(cap.offset + 16);
      } else if (type === 4) {
        found.config = base + offset;
      }
    }
    return found.common !== null && found.notify !== null && found.config !== null ? found : null;
  }

  // Runs the start up steps of the device. Returns false when it cannot be used.
  initialize() {
    const regs = this.#locate();
    if (!regs) {
      return false;
    }
    this.pci.enable();
    // The answers of the disk raise an interrupt when the machine allows it.
    this.vector = vectors.next;
    this.interrupts = this.pci.enableMsix(1, this.vector) === 1;
    const common = regs.common;
    const w8 = (o, v) => Kernel.device.write8(common + o, v);
    const w16 = (o, v) => Kernel.device.write16(common + o, v);
    const w32 = (o, v) => Kernel.device.write32(common + o, v);

    w8(20, 0);
    w8(20, 1);
    w8(20, 3);
    // Only the version 1 feature, bit 32, is accepted.
    w32(8, 1);
    w32(12, 1);
    w32(8, 0);
    w32(12, 0);
    w8(20, 11);
    if ((Kernel.device.read8(common + 20) & 8) === 0) {
      return false;
    }

    w16(22, 0);
    this.size = Math.min(Kernel.device.read16(common + 24), QUEUE);
    if (this.size === 0) {
      return false;
    }
    w16(24, this.size);
    this.memory = Kernel.device.dmaAlloc(1 + MAX_SECTORS / 8);
    if (this.memory === null) {
      return false;
    }
    VirtioDisk.write64(common + 32, this.memory);
    VirtioDisk.write64(common + 40, this.memory + AVAIL);
    VirtioDisk.write64(common + 48, this.memory + USED);
    if (this.interrupts) {
      // No vector for changes of the configuration, vector 0 of the table for the queue.
      w16(16, 0xffff);
      w16(26, 0);
      this.interrupts = Kernel.device.read16(common + 26) === 0;
    }
    if (this.interrupts) {
      vectors.take();
    }
    w16(28, 1);
    this.notifyAt = regs.notify + Kernel.device.read16(common + 30) * regs.multiplier;
    w8(20, 15);

    const low = Kernel.device.read32(regs.config);
    const high = Kernel.device.read32(regs.config + 4);
    this.sectors = high * 4294967296 + low;
    return true;
  }

  // Sends one request and waits for the answer. type 0 reads, 1 writes.
  #request(type, sector, count) {
    const m = this.memory;
    const w32 = Kernel.device.write32;
    const w16 = Kernel.device.write16;
    // The request header.
    w32(m + HEADER, type);
    w32(m + HEADER + 4, 0);
    VirtioDisk.write64(m + HEADER + 8, sector);
    Kernel.device.write8(m + STATUS, 0xff);
    // Three descriptors, header, data and status.
    const desc = (index, address, length, flags, next) => {
      const at = m + index * 16;
      VirtioDisk.write64(at, address);
      w32(at + 8, length);
      w16(at + 12, flags);
      w16(at + 14, next);
    };
    desc(0, m + HEADER, 16, 1, 1);
    desc(1, m + DATA, count * SECTOR, type === 0 ? 3 : 1, 2);
    desc(2, m + STATUS, 1, 2, 0);
    w16(m + AVAIL + 4 + (this.availIndex % this.size) * 2, 0);
    this.availIndex = (this.availIndex + 1) & 0xffff;
    w16(m + AVAIL + 2, this.availIndex);
    // The count is read before the notification so an answer cannot be missed.
    let seen = this.interrupts ? Kernel.msi.count(this.vector) : 0;
    w16(this.notifyAt, 0);
    const limit = this.interrupts ? WAITS : 2000000;
    for (let spin = 0; spin < limit; spin++) {
      if (Kernel.device.read16(m + USED + 2) !== this.usedIndex) {
        this.usedIndex = (this.usedIndex + 1) & 0xffff;
        const status = Kernel.device.read8(m + STATUS);
        if (status !== 0) {
          throw new Error("storage request failed with status " + status);
        }
        return;
      }
      if (this.interrupts) {
        // Sleeps until the disk answers, or up to 50 ms in case an answer got lost.
        seen = Kernel.msi.wait(this.vector, seen, WAIT_MS);
      }
    }
    throw new Error("storage request timed out");
  }

  readSectors(sector, count) {
    const out = new Uint8Array(count * SECTOR);
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      this.#request(0, sector + done, n);
      out.set(Kernel.device.copyOut(this.memory + DATA, n * SECTOR), done * SECTOR);
    }
    return out;
  }

  writeSectors(sector, data) {
    const count = data.length / SECTOR;
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      Kernel.device.copyIn(this.memory + DATA, data.slice(done * SECTOR, (done + n) * SECTOR));
      this.#request(1, sector + done, n);
    }
  }
}

// A cache of sectors in front of a device. It writes through, so the device
// always holds the truth and the cache can be dropped at any time. A read that
// misses also fetches a few sectors after it, and the oldest sectors are
// dropped when the cache is full. Long reads go straight to the device
// because a file that is read once would only push out the useful sectors.
export class BlockCache extends BlockDevice {
  static LIMIT = 2048;
  static READAHEAD = 8;
  static STREAM = 64;

  constructor(device) {
    super(device.name, device.sectors);
    this.device = device;
    this.entries = new Map();
    this.hits = 0;
    this.misses = 0;
  }

  // Keeps a sector, the most recently used ones are last in the map.
  #keep(sector, bytes) {
    this.entries.delete(sector);
    this.entries.set(sector, bytes);
    if (this.entries.size > BlockCache.LIMIT) {
      this.entries.delete(this.entries.keys().next().value);
    }
  }

  readSectors(sector, count) {
    if (count > BlockCache.STREAM) {
      this.misses += count;
      return this.device.read(sector, count);
    }
    const out = new Uint8Array(count * SECTOR);
    let at = 0;
    while (at < count) {
      const wanted = sector + at;
      const known = this.entries.get(wanted);
      if (known) {
        out.set(known, at * SECTOR);
        this.#keep(wanted, known);
        this.hits++;
        at++;
        continue;
      }
      // The run of missing sectors, and a little more when the run is short.
      let run = 1;
      while (at + run < count && !this.entries.has(wanted + run)) {
        run++;
      }
      const fetch = Math.min(Math.max(run, BlockCache.READAHEAD), this.sectors - wanted);
      const data = this.device.read(wanted, fetch);
      for (let i = 0; i < fetch; i++) {
        this.#keep(wanted + i, data.slice(i * SECTOR, (i + 1) * SECTOR));
      }
      out.set(data.subarray(0, run * SECTOR), at * SECTOR);
      this.misses += run;
      at += run;
    }
    return out;
  }

  writeSectors(sector, data) {
    this.device.write(sector, data);
    const count = data.length / SECTOR;
    for (let i = 0; i < count; i++) {
      if (count > BlockCache.STREAM) {
        this.entries.delete(sector + i);
      } else {
        this.#keep(sector + i, data.slice(i * SECTOR, (i + 1) * SECTOR));
      }
    }
  }

  // Forgets everything it holds.
  drop() {
    this.entries.clear();
  }
}

// The list of disks of the machine. Drivers register themselves with the
// class that finds their devices, a class has static matches(pci), name(index)
// and probe(pci, index), see VirtioDisk.
export class StorageManager {
  constructor() {
    this.drivers = [];
    this.devices = [];
    this.partitions = [];
  }

  register(driver) {
    if (!this.drivers.includes(driver)) {
      this.drivers.push(driver);
    }
  }

  // Looks for disks on the PCI bus and returns how many were found.
  probe() {
    this.devices.length = 0;
    const counts = new Map();
    for (const device of pci.scan()) {
      for (const driver of this.drivers) {
        if (!driver.matches(device)) {
          continue;
        }
        const first = counts.get(driver) || 0;
        const disks = driver.probe(device, first);
        counts.set(driver, first + disks.length);
        for (const disk of disks) {
          this.devices.push(new BlockCache(disk));
        }
      }
    }
    return this.devices.length;
  }
}

export const storage = new StorageManager();
storage.register(VirtioDisk);
