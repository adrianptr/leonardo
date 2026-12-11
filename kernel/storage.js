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
  if (count > MAX_SECTORS) {
    throw new RangeError("at most " + MAX_SECTORS + " sectors at a time");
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

  // Reads count sectors from a disk and returns them as a Uint8Array.
  read(disk, sector, count = 1) {
    check(disk, sector, count);
    request(disk, 0, sector, count);
    return Kernel.device.copyOut(disk.memory + DATA, count * SECTOR);
  },

  // Writes whole sectors, data must be a multiple of 512 bytes.
  write(disk, sector, data) {
    if (data.length === 0 || data.length % SECTOR !== 0) {
      throw new RangeError("data must be a whole number of sectors");
    }
    const count = data.length / SECTOR;
    check(disk, sector, count);
    Kernel.device.copyIn(disk.memory + DATA, data);
    request(disk, 1, sector, count);
  },
};

globalThis.Storage = Storage;

// Report what was found. A disk that starts with the test marker is the one
// the smoke test attaches, only that one is written to.
const found = Storage.probe();
console.log("Storage disks", found);
for (const disk of Storage.devices) {
  console.log("Storage", disk.name, disk.sectors, "sectors of", disk.sectorSize, "bytes");
  const first = Storage.read(disk, 0, 1);
  const marker = "LEONARDO-TEST";
  let same = true;
  for (let i = 0; i < marker.length; i++) {
    if (first[i] !== marker.charCodeAt(i)) {
      same = false;
    }
  }
  if (same) {
    console.log("Storage read ok");
    const data = new Uint8Array(1024);
    for (let i = 0; i < data.length; i++) {
      data[i] = (i * 7 + 3) & 0xff;
    }
    Storage.write(disk, 2, data);
    const back = Storage.read(disk, 2, 2);
    let equal = back.length === data.length;
    for (let i = 0; i < data.length && equal; i++) {
      equal = back[i] === data[i];
    }
    console.log(equal ? "Storage write ok" : "Storage write mismatch");
  }
}
