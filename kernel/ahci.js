// AHCI disk driver, the common interface of SATA controllers. The controller
// has up to 32 ports and a disk may sit on each one. A port reads a command
// list from memory by DMA, every command has a table with the register frame
// sent to the disk and the buffer for the data.

import { BlockDevice, storage, vectors } from "./storage.js";

const CLASS = 0x01;
const SUBCLASS = 0x06;
const INTERFACE = 0x01;

const SECTOR = 512;
const PAGE = 4096;
// A request moves at most one page, 8 sectors.
const MAX_SECTORS = 8;
const WAIT_MS = 50;
const WAITS = 100;
const SPINS = 2000000;

// Registers of the controller.
const GHC = 0x04;
const IS = 0x08;
const PI = 0x0c;
const PORTS = 0x100;
const PORT_SIZE = 0x80;
const GHC_ENABLE = 1 << 31;
const GHC_INTERRUPTS = 1 << 1;

// Registers of a port, offsets from its base.
const CLB = 0x00;
const FB = 0x08;
const PORT_IS = 0x10;
const PORT_IE = 0x14;
const PORT_CMD = 0x18;
const TFD = 0x20;
const SIG = 0x24;
const SSTS = 0x28;
const SERR = 0x30;
const CI = 0x38;
const CMD_START = 1 << 0;
const CMD_FIS_RECEIVE = 1 << 4;
const CMD_FIS_RUNNING = 1 << 14;
const CMD_LIST_RUNNING = 1 << 15;
const IS_ERRORS = 0x78000000;
const SIGNATURE_DISK = 0x101;

// Places inside the memory of a port. The first page holds the structures and
// the second one the data.
const FIS_AT = 0x400;
const TABLE_AT = 0x800;
const PRDT_AT = TABLE_AT + 0x80;
const DATA_AT = PAGE;

// ATA commands.
const READ_DMA_EXT = 0x25;
const WRITE_DMA_EXT = 0x35;
const IDENTIFY = 0xec;

// What the disks of one controller share, the registers and the interrupt.
class Controller {
  constructor(pci, base) {
    this.pci = pci;
    this.base = base;
    this.interrupts = false;
    this.vector = 0;
  }
}

export class AhciDisk extends BlockDevice {
  static matches(pci) {
    return pci.class === CLASS && pci.subclass === SUBCLASS && pci.interface === INTERFACE;
  }

  static name(index) {
    return "sd" + String.fromCharCode(97 + index);
  }

  // Starts the controller and returns a disk for every port that has one.
  static probe(pci, index) {
    const bar = pci.bar(5);
    const size = pci.barSize(5);
    if (bar === 0 || size === 0 || !Kernel.device.mapRegisters(bar, Math.min(size, 0x2000))) {
      return [];
    }
    pci.enable();
    const controller = new Controller(pci, bar);
    controller.vector = vectors.next;
    controller.interrupts = pci.enableMsix(1, controller.vector) === 1 || pci.enableMsi(controller.vector);
    if (controller.interrupts) {
      vectors.take();
    }
    const enable = GHC_ENABLE | (controller.interrupts ? GHC_INTERRUPTS : 0);
    Kernel.device.write32(bar + GHC, enable >>> 0);
    const present = Kernel.device.read32(bar + PI);
    const disks = [];
    for (let port = 0; port < 32; port++) {
      if ((present & (1 << port)) === 0) {
        continue;
      }
      const disk = new AhciDisk(AhciDisk.name(index + disks.length), controller, port);
      if (disk.initialize()) {
        disks.push(disk);
      }
    }
    return disks;
  }

  constructor(name, controller, port) {
    super(name, 0);
    this.kind = "ahci";
    this.controller = controller;
    this.interrupts = controller.interrupts;
    this.vector = controller.vector;
    this.port = controller.base + PORTS + port * PORT_SIZE;
    this.memory = 0;
  }

  #read(offset) {
    return Kernel.device.read32(this.port + offset);
  }

  #write(offset, value) {
    Kernel.device.write32(this.port + offset, value >>> 0);
  }

  #waitClear(offset, mask) {
    for (let i = 0; i < SPINS; i++) {
      if ((this.#read(offset) & mask) === 0) {
        return true;
      }
    }
    return false;
  }

  // Stops the command engine of the port.
  #stop() {
    this.#write(PORT_CMD, this.#read(PORT_CMD) & ~(CMD_START | CMD_FIS_RECEIVE));
    return this.#waitClear(PORT_CMD, CMD_LIST_RUNNING | CMD_FIS_RUNNING);
  }

  // Sets the port up and asks the disk who it is. False when there is no usable disk.
  initialize() {
    const status = this.#read(SSTS);
    if ((status & 0xf) !== 3 || ((status >>> 8) & 0xf) !== 1 || this.#read(SIG) !== SIGNATURE_DISK) {
      return false;
    }
    if (!this.#stop()) {
      return false;
    }
    this.memory = Kernel.device.dmaAlloc(2);
    if (this.memory === null) {
      return false;
    }
    for (let i = 0; i < PAGE; i += 4) {
      Kernel.device.write32(this.memory + i, 0);
    }
    this.#write(CLB, this.memory);
    this.#write(CLB + 4, 0);
    this.#write(FB, this.memory + FIS_AT);
    this.#write(FB + 4, 0);
    this.#write(SERR, 0xffffffff);
    this.#write(PORT_IS, 0xffffffff);
    this.#write(PORT_IE, this.controller.interrupts ? 1 | IS_ERRORS : 0);
    this.#write(PORT_CMD, this.#read(PORT_CMD) | CMD_FIS_RECEIVE);
    this.#write(PORT_CMD, this.#read(PORT_CMD) | CMD_START);
    if (!this.#waitClear(TFD, 0x88)) {
      return false;
    }

    try {
      this.#command(IDENTIFY, 0, 0, false);
    } catch (error) {
      return false;
    }
    const identity = Kernel.device.copyOut(this.memory + DATA_AT, SECTOR);
    const view = new DataView(identity.buffer, identity.byteOffset, SECTOR);
    // Words 100 to 103 hold the size with 48 bit addresses.
    this.sectors = view.getUint32(200, true) + view.getUint32(204, true) * 4294967296;
    // Word 106 says when the logical sectors are not 512 bytes.
    const layout = view.getUint16(212, true);
    if (this.sectors === 0 || ((layout & 0xc000) === 0x4000 && (layout & 0x1000) !== 0)) {
    }
    return true;
  }

  // Runs one command on slot 0 and waits for the end of it.
  #command(command, sector, count, write) {
    const m = this.memory;
    const bytes = command === IDENTIFY ? SECTOR : count * SECTOR;
    const w32 = Kernel.device.write32;
    // The command header, 5 words for the frame, one table entry.
    w32(m, 5 | (write ? 0x40 : 0) | (1 << 16));
    w32(m + 4, 0);
    w32(m + 8, m + TABLE_AT);
    w32(m + 12, 0);
    // The frame sent to the disk, type 0x27 from the host with the command bit set.
    w32(m + TABLE_AT, 0x27 | (0x80 << 8) | (command << 16) | (0 << 24));
    w32(m + TABLE_AT + 4, (sector & 0xffffff) | (0x40 << 24));
    w32(m + TABLE_AT + 8, Math.floor(sector / 16777216) & 0xffffff);
    w32(m + TABLE_AT + 12, count);
    w32(m + TABLE_AT + 16, 0);
    // The buffer, with the bit that asks for an interrupt at the end.
    w32(m + PRDT_AT, m + DATA_AT);
    w32(m + PRDT_AT + 4, 0);
    w32(m + PRDT_AT + 8, 0);
    w32(m + PRDT_AT + 12, ((bytes - 1) | (1 << 31)) >>> 0);

    this.#write(PORT_IS, 0xffffffff);
    let seen = this.controller.interrupts ? Kernel.msi.count(this.controller.vector) : 0;
    this.#write(CI, 1);
    const limit = this.controller.interrupts ? WAITS : SPINS;
    for (let spin = 0; spin < limit; spin++) {
      const issued = this.#read(CI) & 1;
      const failed = this.#read(PORT_IS) & IS_ERRORS;
      if (failed !== 0 || issued === 0) {
        this.#finish();
        if (failed !== 0 || (this.#read(TFD) & 1) !== 0) {
          throw new Error("ahci command failed");
        }
        return;
      }
      if (this.controller.interrupts) {
        seen = Kernel.msi.wait(this.controller.vector, seen, WAIT_MS);
      }
    }
    throw new Error("ahci command timed out");
  }

  // Clears the interrupt flags of the port and of the controller.
  #finish() {
    this.#write(PORT_IS, this.#read(PORT_IS));
    const bit = ((this.port - this.controller.base - PORTS) / PORT_SIZE) | 0;
    Kernel.device.write32(this.controller.base + IS, (1 << bit) >>> 0);
  }

  readSectors(sector, count) {
    const out = new Uint8Array(count * SECTOR);
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      this.#command(READ_DMA_EXT, sector + done, n, false);
      out.set(Kernel.device.copyOut(this.memory + DATA_AT, n * SECTOR), done * SECTOR);
    }
    return out;
  }

  writeSectors(sector, data) {
    const count = data.length / SECTOR;
    for (let done = 0; done < count; done += MAX_SECTORS) {
      const n = Math.min(MAX_SECTORS, count - done);
      Kernel.device.copyIn(this.memory + DATA_AT, data.slice(done * SECTOR, (done + n) * SECTOR));
      this.#command(WRITE_DMA_EXT, sector + done, n, true);
    }
  }
}

storage.register(AhciDisk);
