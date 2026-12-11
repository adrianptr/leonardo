// GUID partition tables. A partition is a window over a disk that works like
// any other block device, so a file system never sees the whole disk.
// Only the primary table is read, the backup copy at the end is not used yet.

const SECTOR = 512;
const ENTRY_SIZE = 128;

class PartitionTable {
  // Leonardo partition types, the text is the usual form of a GUID.
  static types = {
    "4c454f4e-4152-444f-0000-000000000001": "system",
    "4c454f4e-4152-444f-0000-000000000002": "swap",
    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b": "efi",
    "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7": "data",
    "0fc63daf-8483-4772-8e79-3d69d8477de4": "linux",
  };

  static #table = null;

  static crc32(bytes, from, to) {
    if (PartitionTable.#table === null) {
      const table = [];
      for (let n = 0; n < 256; n++) {
        let c = n;
        for (let k = 0; k < 8; k++) {
          c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
        }
        table.push(c >>> 0);
      }
      PartitionTable.#table = table;
    }
    const table = PartitionTable.#table;
    let crc = 0xffffffff;
    for (let i = from; i < to; i++) {
      crc = table[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
    }
    return (crc ^ 0xffffffff) >>> 0;
  }

  // The first three fields of a GUID are stored little endian on the disk.
  static guid(bytes, at) {
    const part = (from, length) => {
      let text = "";
      for (let i = length - 1; i >= 0; i--) {
        text += Bytes.hex(bytes, at + from + i, 1);
      }
      return text;
    };
    return part(0, 4) + "-" + part(4, 2) + "-" + part(6, 2) + "-" +
      Bytes.hex(bytes, at + 8, 2) + "-" + Bytes.hex(bytes, at + 10, 6);
  }

  static label(bytes, at) {
    let text = "";
    for (let i = 0; i < 36; i++) {
      const code = Bytes.u16(bytes, at + i * 2);
      if (code === 0) {
        break;
      }
      text += String.fromCharCode(code);
    }
    return text;
  }

  // Reads the table of a disk and returns its partitions as devices, or an
  // empty list when the disk has no valid table.
  static read(disk) {
    const header = disk.read(1, 1);
    if (Bytes.hex(header, 0, 8) !== "4546492050415254") {
      return [];
    }
    const size = Bytes.u32(header, 12);
    if (size < 92 || size > SECTOR) {
      return [];
    }
    const copy = new Uint8Array(header);
    copy[16] = copy[17] = copy[18] = copy[19] = 0;
    if (PartitionTable.crc32(copy, 0, size) !== Bytes.u32(header, 16)) {
      return [];
    }
    const start = Bytes.u64(header, 72);
    const count = Bytes.u32(header, 80);
    const entrySize = Bytes.u32(header, 84);
    if (entrySize !== ENTRY_SIZE || count === 0 || count > 128) {
      return [];
    }
    const sectors = Math.ceil((count * entrySize) / SECTOR);
    const entries = disk.read(start, sectors);
    if (PartitionTable.crc32(entries, 0, count * entrySize) !== Bytes.u32(header, 88)) {
      return [];
    }
    const found = [];
    for (let i = 0; i < count; i++) {
      const at = i * entrySize;
      const type = PartitionTable.guid(entries, at);
      if (type === "00000000-0000-0000-0000-000000000000") {
        continue;
      }
      const first = Bytes.u64(entries, at + 32);
      const last = Bytes.u64(entries, at + 40);
      if (last < first || last >= disk.sectors) {
        continue;
      }
      const partition = new Partition(disk.name + (found.length + 1), disk, first, last - first + 1);
      partition.type = type;
      partition.kind = PartitionTable.types[type] || "unknown";
      partition.guid = PartitionTable.guid(entries, at + 16);
      partition.label = PartitionTable.label(entries, at + 56);
      found.push(partition);
    }
    return found;
  }
}

globalThis.PartitionTable = PartitionTable;
