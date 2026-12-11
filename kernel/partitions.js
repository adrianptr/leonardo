// GUID partition tables. A partition is a window over a disk that works with
// Storage.read and Storage.write, so a file system never sees the whole disk.
// Only the primary table is read, the backup copy at the end is not used yet.

const SECTOR = 512;
const ENTRY_SIZE = 128;

// Leonardo partition types, the text is the usual form of a GUID.
const TYPES = {
  "4c454f4e-4152-444f-0000-000000000001": "system",
  "4c454f4e-4152-444f-0000-000000000002": "swap",
  "c12a7328-f81f-11d2-ba4b-00a0c93ec93b": "efi",
  "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7": "data",
  "0fc63daf-8483-4772-8e79-3d69d8477de4": "linux",
};

let table = null;

function crc32(bytes, from, to) {
  if (table === null) {
    table = [];
    for (let n = 0; n < 256; n++) {
      let c = n;
      for (let k = 0; k < 8; k++) {
        c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
      }
      table.push(c >>> 0);
    }
  }
  let crc = 0xffffffff;
  for (let i = from; i < to; i++) {
    crc = table[(crc ^ bytes[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function u32(bytes, at) {
  return (bytes[at] | (bytes[at + 1] << 8) | (bytes[at + 2] << 16) | (bytes[at + 3] << 24)) >>> 0;
}

function u64(bytes, at) {
  return u32(bytes, at + 4) * 4294967296 + u32(bytes, at);
}

function hex(bytes, at, length) {
  let text = "";
  for (let i = 0; i < length; i++) {
    text += (bytes[at + i] < 16 ? "0" : "") + bytes[at + i].toString(16);
  }
  return text;
}

// The first three fields of a GUID are stored little endian on the disk.
function guid(bytes, at) {
  const part = (from, length, reverse) => {
    let text = "";
    for (let i = 0; i < length; i++) {
      const b = bytes[at + (reverse ? from + length - 1 - i : from + i)];
      text += (b < 16 ? "0" : "") + b.toString(16);
    }
    return text;
  };
  return part(0, 4, true) + "-" + part(4, 2, true) + "-" + part(6, 2, true) + "-" +
    hex(bytes, at + 8, 2) + "-" + hex(bytes, at + 10, 6);
}

function label(bytes, at) {
  let text = "";
  for (let i = 0; i < 36; i++) {
    const code = bytes[at + i * 2] | (bytes[at + i * 2 + 1] << 8);
    if (code === 0) {
      break;
    }
    text += String.fromCharCode(code);
  }
  return text;
}

const Partitions = {
  types: TYPES,

  // Reads the table of a disk and returns its partitions as devices, or an
  // empty list when the disk has no valid table.
  scan(disk) {
    const header = Storage.read(disk, 1, 1);
    if (hex(header, 0, 8) !== "4546492050415254") {
      return [];
    }
    const size = u32(header, 12);
    if (size < 92 || size > SECTOR) {
      return [];
    }
    const stored = u32(header, 16);
    const copy = new Uint8Array(header);
    copy[16] = copy[17] = copy[18] = copy[19] = 0;
    if (crc32(copy, 0, size) !== stored) {
      return [];
    }
    const start = u64(header, 72);
    const count = u32(header, 80);
    const entrySize = u32(header, 84);
    if (entrySize !== ENTRY_SIZE || count === 0 || count > 128) {
      return [];
    }
    const sectors = Math.ceil((count * entrySize) / SECTOR);
    let entries = new Uint8Array(sectors * SECTOR);
    for (let done = 0; done < sectors; done += 8) {
      const chunk = Math.min(8, sectors - done);
      entries.set(Storage.read(disk, start + done, chunk), done * SECTOR);
    }
    if (crc32(entries, 0, count * entrySize) !== u32(header, 88)) {
      return [];
    }
    const found = [];
    for (let i = 0; i < count; i++) {
      const at = i * entrySize;
      const type = guid(entries, at);
      if (type === "00000000-0000-0000-0000-000000000000") {
        continue;
      }
      const first = u64(entries, at + 32);
      const last = u64(entries, at + 40);
      if (last < first || last >= disk.sectors) {
        continue;
      }
      found.push({
        name: disk.name + (found.length + 1),
        parent: disk,
        first,
        sectors: last - first + 1,
        sectorSize: SECTOR,
        type,
        kind: TYPES[type] || "unknown",
        guid: guid(entries, at + 16),
        label: label(entries, at + 56),
      });
    }
    return found;
  },
};

globalThis.Partitions = Partitions;
