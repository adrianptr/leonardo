// PCI bus enumeration through the legacy configuration ports.
//
// Drivers find their devices here and read the base address registers.
// Only the first 256 bytes of the configuration space are used, which is
// enough for capabilities and base addresses.

const ADDRESS = 0xcf8;
const DATA = 0xcfc;

// One function of one device on the bus.
export class PciDevice {
  constructor(bus, device, fn) {
    this.bus = bus;
    this.device = device;
    this.fn = fn;
    const id = this.read32(0);
    const classes = this.read32(8);
    this.vendor = id & 0xffff;
    this.id = id >>> 16;
    this.class = classes >>> 24;
    this.subclass = (classes >>> 16) & 0xff;
    this.interface = (classes >>> 8) & 0xff;
  }

  // Whether something answers at this place of the bus.
  static present(bus, device, fn) {
    PciDevice.select(bus, device, fn, 0);
    return (Kernel.io.inl(DATA) & 0xffff) !== 0xffff;
  }

  static select(bus, device, fn, offset) {
    Kernel.io.outl(ADDRESS, (0x80000000 | (bus << 16) | (device << 11) | (fn << 8) | (offset & 0xfc)) >>> 0);
  }

  read32(offset) {
    PciDevice.select(this.bus, this.device, this.fn, offset);
    return Kernel.io.inl(DATA) >>> 0;
  }

  read16(offset) {
    return (this.read32(offset) >>> ((offset & 2) * 8)) & 0xffff;
  }

  read8(offset) {
    return (this.read32(offset) >>> ((offset & 3) * 8)) & 0xff;
  }

  write32(offset, value) {
    PciDevice.select(this.bus, this.device, this.fn, offset);
    Kernel.io.outl(DATA, value >>> 0);
  }

  write16(offset, value) {
    const shift = (offset & 2) * 8;
    const old = this.read32(offset);
    this.write32(offset, ((old & ~(0xffff << shift)) | ((value & 0xffff) << shift)) >>> 0);
  }

  // The capabilities in the list of the device, with the offset of each one.
  capabilities() {
    const list = [];
    if ((this.read16(6) & 0x10) === 0) {
      return list;
    }
    let at = this.read8(0x34) & 0xfc;
    for (let guard = 0; at !== 0 && guard < 48; guard++) {
      list.push({ id: this.read8(at), offset: at });
      at = this.read8(at + 1) & 0xfc;
    }
    return list;
  }

  // Sets up message signaled interrupts with the table of the device. Entry i
  // of the table raises vector first + i of Kernel.msi. Returns how many entries
  // were set up, 0 when the device or the machine does not offer them.
  enableMsix(count, first) {
    const address = Kernel.msi.address();
    const cap = this.capabilities().find((c) => c.id === 0x11);
    if (address === null || !cap) {
      return 0;
    }
    const control = this.read16(cap.offset + 2);
    const size = (control & 0x7ff) + 1;
    const table = this.read32(cap.offset + 4);
    const base = this.bar(table & 7) + ((table & 0xfffffff8) >>> 0);
    if (!Kernel.device.mapRegisters(base, size * 16)) {
      return 0;
    }
    const used = Math.min(size, count);
    for (let i = 0; i < size; i++) {
      const at = base + i * 16;
      Kernel.device.write32(at, address);
      Kernel.device.write32(at + 4, 0);
      Kernel.device.write32(at + 8, i < used ? Kernel.msi.data(first + i) : 0);
      // Bit 0 of the control word masks the entry.
      Kernel.device.write32(at + 12, i < used ? 0 : 1);
    }
    // Enable the table and leave the function unmasked.
    this.write16(cap.offset + 2, (control | 0x8000) & ~0x4000);
    return used;
  }

  // The size of the area a memory base address register covers, 0 when it is empty.
  // It is found by writing ones to the register, the area is switched off meanwhile.
  barSize(index) {
    const at = 0x10 + index * 4;
    const command = this.read16(4);
    const old = this.read32(at);
    this.write16(4, command & ~0x3);
    this.write32(at, 0xffffffff);
    const mask = this.read32(at);
    this.write32(at, old);
    this.write16(4, command);
    if (mask === 0 || mask === 0xffffffff || (old & 1) !== 0) {
      return 0;
    }
    return ((~(mask & 0xfffffff0) >>> 0) + 1) >>> 0;
  }

  // Sets up one message signaled interrupt, the older kind with a single
  // address and data word. Vector is the number of Kernel.msi. Returns false
  // when the device or the machine does not offer it.
  enableMsi(vector) {
    const address = Kernel.msi.address();
    const cap = this.capabilities().find((c) => c.id === 0x05);
    if (address === null || !cap) {
      return false;
    }
    const control = this.read16(cap.offset + 2);
    this.write32(cap.offset + 4, address);
    if (control & 0x80) {
      this.write32(cap.offset + 8, 0);
      this.write16(cap.offset + 12, Kernel.msi.data(vector));
    } else {
      this.write16(cap.offset + 8, Kernel.msi.data(vector));
    }
    // Enable it with a single message.
    this.write16(cap.offset + 2, (control | 1) & ~0x70);
    return true;
  }

  // The address a base address register points at, or 0 when the firmware
  // left it empty. Input and output ranges are not supported.
  bar(index) {
    const low = this.read32(0x10 + index * 4);
    if (low & 1) {
      return 0;
    }
    let address = (low & 0xfffffff0) >>> 0;
    if (((low >>> 1) & 3) === 2) {
      address += this.read32(0x14 + index * 4) * 4294967296;
    }
    return address;
  }

  // Turns on memory space decoding and bus mastering, which drivers need.
  enable() {
    this.write16(4, this.read16(4) | 0x06);
  }
}

// The whole bus, found by walking from the root through the bridges.
export class PciBus {
  scan() {
    const found = [];
    const seen = new Set();
    const walk = (bus) => {
      if (seen.has(bus)) {
        return;
      }
      seen.add(bus);
      for (let device = 0; device < 32; device++) {
        for (let fn = 0; fn < 8; fn++) {
          if (!PciDevice.present(bus, device, fn)) {
            if (fn === 0) {
              break;
            }
            continue;
          }
          const d = new PciDevice(bus, device, fn);
          found.push(d);
          const header = d.read8(0x0e);
          if ((header & 0x7f) === 1) {
            walk((d.read32(0x18) >>> 8) & 0xff);
          }
          if (fn === 0 && (header & 0x80) === 0) {
            break;
          }
        }
      }
    };
    walk(0);
    return found;
  }
}


export const pci = new PciBus();
