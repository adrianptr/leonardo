// PCI bus enumeration through the legacy configuration ports.
//
// Drivers find their devices here and read the base address registers.
// Only the first 256 bytes of the configuration space are used, which is
// enough for capabilities and base addresses.

const ADDRESS = 0xcf8;
const DATA = 0xcfc;

function location(bus, device, fn, offset) {
  return (0x80000000 | (bus << 16) | (device << 11) | (fn << 8) | (offset & 0xfc)) >>> 0;
}

const Pci = {
  read32(d, offset) {
    Kernel.io.outl(ADDRESS, location(d.bus, d.device, d.fn, offset));
    return Kernel.io.inl(DATA) >>> 0;
  },

  read16(d, offset) {
    return (Pci.read32(d, offset) >>> ((offset & 2) * 8)) & 0xffff;
  },

  read8(d, offset) {
    return (Pci.read32(d, offset) >>> ((offset & 3) * 8)) & 0xff;
  },

  write32(d, offset, value) {
    Kernel.io.outl(ADDRESS, location(d.bus, d.device, d.fn, offset));
    Kernel.io.outl(DATA, value >>> 0);
  },

  write16(d, offset, value) {
    const shift = (offset & 2) * 8;
    const old = Pci.read32(d, offset);
    Pci.write32(d, offset, ((old & ~(0xffff << shift)) | ((value & 0xffff) << shift)) >>> 0);
  },

  // Walks the buses from the root and returns every function found.
  scan() {
    const found = [];
    const seen = new Set();
    function walk(bus) {
      if (seen.has(bus)) {
        return;
      }
      seen.add(bus);
      for (let device = 0; device < 32; device++) {
        for (let fn = 0; fn < 8; fn++) {
          const d = { bus, device, fn };
          const id = Pci.read32(d, 0);
          if ((id & 0xffff) === 0xffff) {
            if (fn === 0) {
              break;
            }
            continue;
          }
          const classes = Pci.read32(d, 8);
          const header = Pci.read8(d, 0x0e);
          d.vendor = id & 0xffff;
          d.id = id >>> 16;
          d.class = classes >>> 24;
          d.subclass = (classes >>> 16) & 0xff;
          d.interface = (classes >>> 8) & 0xff;
          found.push(d);
          if ((header & 0x7f) === 1) {
            walk((Pci.read32(d, 0x18) >>> 8) & 0xff);
          }
          if (fn === 0 && (header & 0x80) === 0) {
            break;
          }
        }
      }
    }
    walk(0);
    return found;
  },

  // The vendor specific capabilities, with the offset of each one.
  capabilities(d) {
    const list = [];
    if ((Pci.read16(d, 6) & 0x10) === 0) {
      return list;
    }
    let at = Pci.read8(d, 0x34) & 0xfc;
    for (let guard = 0; at !== 0 && guard < 48; guard++) {
      list.push({ id: Pci.read8(d, at), offset: at });
      at = Pci.read8(d, at + 1) & 0xfc;
    }
    return list;
  },

  // The address a base address register points at, or 0 when the firmware
  // left it empty. Input and output ranges are not supported.
  bar(d, index) {
    const low = Pci.read32(d, 0x10 + index * 4);
    if (low & 1) {
      return 0;
    }
    let address = low & 0xfffffff0;
    if (((low >>> 1) & 3) === 2) {
      address += Pci.read32(d, 0x14 + index * 4) * 4294967296;
    }
    return address;
  },

  // Turns on memory space decoding and bus mastering, which drivers need.
  enable(d) {
    Pci.write16(d, 4, Pci.read16(d, 4) | 0x06);
  },
};

globalThis.Pci = Pci;
