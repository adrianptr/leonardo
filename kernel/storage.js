// Block storage through virtio-blk, the disk of virtual machines and of
// many phones and servers. Requests are synchronous for now, the driver
// polls the used ring until the device answers.

const VENDOR = 0x1af4;
const DEVICE_MODERN = 0x1042;
const SECTOR = 512;
const QUEUE = 8;

// Offsets inside the memory the driver gives the device.
const AVAIL = 0x100;
const USED = 0x200;
const HEADER = 0x400;
const STATUS = 0x410;
const DATA = 0x1000;
const MAX_SECTORS = 8;

const devices = [];

function write64(address, value) {
  Kernel.device.write32(address, value >>> 0);
  Kernel.device.write32(address + 4, Math.floor(value / 4294967296));
}

function setUp(d) {
  let common = null;
  let notify = null;
  let multiplier = 0;
  let config = null;
  for (const cap of Pci.capabilities(d)) {
    if (cap.id !== 0x09) {
      continue;
    }
    const type = Pci.read8(d, cap.offset + 3);
    const bar = Pci.read8(d, cap.offset + 4);
    const offset = Pci.read32(d, cap.offset + 8);
    const length = Pci.read32(d, cap.offset + 12);
    const base = Pci.bar(d, bar);
    if (base === 0) {
      continue;
    }
    if (!Kernel.device.mapRegisters(base + offset, length)) {
      return null;
    }
    if (type === 1) {
      common = base + offset;
    } else if (type === 2) {
      notify = base + offset;
      multiplier = Pci.read32(d, cap.offset + 16);
    } else if (type === 4) {
      config = base + offset;
    }
  }
  if (common === null || notify === null || config === null) {
    return null;
  }
  Pci.enable(d);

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
    return null;
  }

  w16(22, 0);
  const size = Math.min(Kernel.device.read16(common + 24), QUEUE);
  if (size === 0) {
    return null;
  }
  w16(24, size);
  const memory = Kernel.device.dmaAlloc(1 + MAX_SECTORS / 8);
  if (memory === null) {
    return null;
  }
  write64(common + 32, memory);
  write64(common + 40, memory + AVAIL);
  write64(common + 48, memory + USED);
  w16(28, 1);
  const notifyAt = notify + Kernel.device.read16(common + 30) * multiplier;
  w8(20, 15);

  const low = Kernel.device.read32(config);
  const high = Kernel.device.read32(config + 4);
  return {
    name: "vda",
    pci: d,
    sectors: high * 4294967296 + low,
    sectorSize: SECTOR,
    memory,
    size,
    notifyAt,
    availIndex: 0,
    usedIndex: 0,
  };
}

// Sends one request and waits for the answer. type 0 reads, 1 writes.
function request(disk, type, sector, count) {
  const m = disk.memory;
  const w32 = Kernel.device.write32;
  const w16 = Kernel.device.write16;
  const bytes = count * SECTOR;
  // The request header.
  w32(m + HEADER, type);
  w32(m + HEADER + 4, 0);
  write64(m + HEADER + 8, sector);
  Kernel.device.write8(m + STATUS, 0xff);
  // Three descriptors: header, data and status.
  const desc = (index, address, length, flags, next) => {
    const at = m + index * 16;
    write64(at, address);
    w32(at + 8, length);
    w16(at + 12, flags);
    w16(at + 14, next);
  };
  desc(0, m + HEADER, 16, 1, 1);
  desc(1, m + DATA, bytes, type === 0 ? 3 : 1, 2);
  desc(2, m + STATUS, 1, 2, 0);
  w16(m + AVAIL + 4 + (disk.availIndex % disk.size) * 2, 0);
  disk.availIndex = (disk.availIndex + 1) & 0xffff;
  w16(m + AVAIL + 2, disk.availIndex);
  w16(disk.notifyAt, 0);
  for (let spin = 0; spin < 2000000; spin++) {
    if (Kernel.device.read16(m + USED + 2) !== disk.usedIndex) {
      disk.usedIndex = (disk.usedIndex + 1) & 0xffff;
      const status = Kernel.device.read8(m + STATUS);
      if (status !== 0) {
        throw new Error("storage request failed with status " + status);
      }
      return;
    }
  }
  throw new Error("storage request timed out");
}

function check(disk, sector, count) {
  if (!Number.isInteger(sector) || !Number.isInteger(count) || sector < 0 || count < 1) {
    throw new RangeError("invalid sector range");
  }
  if (sector + count > disk.sectors) {
    throw new RangeError("sector range is past the end of the disk");
  }
}

const Storage = {
  devices,

  // Looks for disks on the PCI bus and returns how many were found.
  probe() {
    devices.length = 0;
    for (const d of Pci.scan()) {
      if (d.vendor === VENDOR && d.id === DEVICE_MODERN) {
        const disk = setUp(d);
        if (disk) {
          disk.name = "vd" + String.fromCharCode(97 + devices.length);
          devices.push(disk);
        }
      }
    }
    return devices.length;
  },

  // Reads count sectors from a disk or a partition and returns them as a Uint8Array.
  read(disk, sector, count = 1) {
    check(disk, sector, count);
    const raw = disk.parent || disk;
    const base = disk.first || 0;
    if (count <= MAX_SECTORS) {
      request(raw, 0, base + sector, count);
      return Kernel.device.copyOut(raw.memory + DATA, count * SECTOR);
    }
    const out = new Uint8Array(count * SECTOR);
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      request(raw, 0, base + sector + done, n);
      out.set(Kernel.device.copyOut(raw.memory + DATA, n * SECTOR), done * SECTOR);
    }
    return out;
  },

  // Writes whole sectors, data must be a multiple of 512 bytes.
  write(disk, sector, data) {
    if (data.length === 0 || data.length % SECTOR !== 0) {
      throw new RangeError("data must be a whole number of sectors");
    }
    const count = data.length / SECTOR;
    check(disk, sector, count);
    const raw = disk.parent || disk;
    const base = disk.first || 0;
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      Kernel.device.copyIn(raw.memory + DATA, data.slice(done * SECTOR, (done + n) * SECTOR));
      request(raw, 1, base + sector + done, n);
    }
  },
};

globalThis.Storage = Storage;
