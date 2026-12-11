// NTFS, read only. Folders (including large ones stored as index trees),
// files with data runs, sparse parts and attribute lists are read. Compressed
// and encrypted files are refused, and reparse points show as plain files.
// The sector size must be 512 bytes.

const SECTOR = 512;
const ROOT = 5;
const MAX_RECORD = 64 * 1024;

function u16(b, o) {
  return b[o] | (b[o + 1] << 8);
}

function u32(b, o) {
  return (b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24)) >>> 0;
}

function u48(b, o) {
  return u32(b, o) + u16(b, o + 4) * 4294967296;
}

function u64(b, o) {
  return u32(b, o) + u32(b, o + 4) * 4294967296;
}

function utf16(b, from, length) {
  let text = "";
  for (let i = 0; i < length; i++) {
    text += String.fromCharCode(u16(b, from + i * 2));
  }
  return text;
}

// Records and index blocks keep the last two bytes of every sector in a table.
function fixups(buf) {
  const at = u16(buf, 4);
  const count = u16(buf, 6);
  for (let i = 1; i < count; i++) {
    const end = i * SECTOR - 2;
    if (end + 2 > buf.length) {
      break;
    }
    if (buf[end] !== buf[at + i * 2] || buf[end + 1] !== buf[at + i * 2 + 1]) {
      // The sector was not written completely.
      if (buf[end] !== buf[at] || buf[end + 1] !== buf[at + 1]) {
        throw new Error("damaged record");
      }
    }
    buf[end] = buf[at + i * 2];
    buf[end + 1] = buf[at + i * 2 + 1];
  }
}

// Decodes a run list into { vcn, lcn, length } where lcn is null for a hole.
function runList(b, from, to, startVcn) {
  const runs = [];
  let at = from;
  let vcn = startVcn;
  let lcn = 0;
  while (at < to && b[at] !== 0) {
    const lengthBytes = b[at] & 15;
    const offsetBytes = b[at] >> 4;
    at++;
    let length = 0;
    for (let i = lengthBytes - 1; i >= 0; i--) {
      length = length * 256 + b[at + i];
    }
    at += lengthBytes;
    if (offsetBytes === 0) {
      runs.push({ vcn, lcn: null, length });
    } else {
      let delta = 0;
      for (let i = offsetBytes - 1; i >= 0; i--) {
        delta = delta * 256 + b[at + i];
      }
      if (b[at + offsetBytes - 1] & 0x80) {
        delta -= Math.pow(256, offsetBytes);
      }
      at += offsetBytes;
      lcn += delta;
      runs.push({ vcn, lcn, length });
    }
    vcn += length;
  }
  return runs;
}

function fileTime(value) {
  return value === 0 ? null : new Date(value / 10000 - 11644473600000);
}

class Ntfs {
  constructor(device, boot) {
    this.device = device;
    const spc = boot[13];
    this.clusterBytes = SECTOR * (spc > 0x80 ? Math.pow(2, 256 - spc) : spc);
    this.sectorsPerCluster = this.clusterBytes / SECTOR;
    const mftCluster = u64(boot, 48);
    const perRecord = boot[64] > 127 ? boot[64] - 256 : boot[64];
    this.recordSize = perRecord > 0 ? perRecord * this.clusterBytes : Math.pow(2, -perRecord);
    const perIndex = boot[68] > 127 ? boot[68] - 256 : boot[68];
    this.indexSize = perIndex > 0 ? perIndex * this.clusterBytes : Math.pow(2, -perIndex);
    this.mftStart = mftCluster * this.clusterBytes;
    this.records = new Map();
    this.info = { type: "ntfs", label: "", readOnly: true, sectors: u64(boot, 40) };
  }

  // Reads bytes of the volume, from a byte offset, in whole sectors.
  readBytes(offset, length) {
    const first = Math.floor(offset / SECTOR);
    const last = Math.ceil((offset + length) / SECTOR);
    const data = Storage.read(this.device, first, last - first);
    const from = offset - first * SECTOR;
    return data.slice(from, from + length);
  }

  // Copies the data a run list describes, up to size bytes.
  readRuns(runs, size) {
    const out = new Uint8Array(size);
    for (const run of runs) {
      const at = run.vcn * this.clusterBytes;
      if (run.lcn === null || at >= size) {
        continue;
      }
      const length = Math.min(run.length * this.clusterBytes, size - at);
      const sectors = Math.ceil(length / SECTOR);
      const data = Storage.read(this.device, run.lcn * this.sectorsPerCluster, sectors);
      out.set(data.slice(0, length), at);
    }
    return out;
  }

  setUp() {
    // The first record describes the table of records itself.
    const raw = this.readBytes(this.mftStart, this.recordSize);
    if (String.fromCharCode(raw[0], raw[1], raw[2], raw[3]) !== "FILE") {
      return false;
    }
    fixups(raw);
    const attrs = this.parseRecord(raw);
    const data = attrs.find((a) => a.type === 0x80 && a.name === "");
    if (!data || !data.nonResident) {
      return false;
    }
    this.mftRuns = data.runs;
    this.mftSize = data.realSize;
    const volume = this.attributes(3).find((a) => a.type === 0x60);
    if (volume && !volume.nonResident) {
      this.info.label = utf16(volume.content, 0, volume.content.length / 2);
    }
    return true;
  }

  // The bytes of a record from the table, found through its run list.
  record(number) {
    let raw = this.records.get(number);
    if (raw) {
      return raw;
    }
    const offset = number * this.recordSize;
    if (offset + this.recordSize > this.mftSize) {
      throw new Error("record is past the table");
    }
    raw = new Uint8Array(this.recordSize);
    for (let done = 0; done < this.recordSize; ) {
      const at = offset + done;
      const vcn = Math.floor(at / this.clusterBytes);
      const run = this.mftRuns.find((r) => vcn >= r.vcn && vcn < r.vcn + r.length);
      if (!run || run.lcn === null) {
        throw new Error("record is not mapped");
      }
      const within = at - run.vcn * this.clusterBytes;
      const n = Math.min(this.recordSize - done, run.length * this.clusterBytes - within);
      raw.set(this.readBytes(run.lcn * this.clusterBytes + within, n), done);
      done += n;
    }
    if (String.fromCharCode(raw[0], raw[1], raw[2], raw[3]) !== "FILE") {
      throw new Error("record " + number + " is damaged");
    }
    fixups(raw);
    if (this.records.size > 128) {
      this.records.clear();
    }
    this.records.set(number, raw);
    return raw;
  }

  parseRecord(raw) {
    const list = [];
    let at = u16(raw, 20);
    while (at + 8 <= raw.length) {
      const type = u32(raw, at);
      if (type === 0xffffffff) {
        break;
      }
      const length = u32(raw, at + 4);
      if (length < 16 || at + length > raw.length) {
        break;
      }
      const nonResident = raw[at + 8] !== 0;
      const nameLength = raw[at + 9];
      const attr = {
        type,
        id: u16(raw, at + 14),
        flags: u16(raw, at + 12),
        name: utf16(raw, at + u16(raw, at + 10), nameLength),
        nonResident,
      };
      if (nonResident) {
        attr.startVcn = u64(raw, at + 16);
        attr.allocated = u64(raw, at + 40);
        attr.realSize = u64(raw, at + 48);
        attr.runs = runList(raw, at + u16(raw, at + 32), at + length, attr.startVcn);
      } else {
        const size = u32(raw, at + 16);
        const start = at + u16(raw, at + 20);
        attr.content = raw.slice(start, start + size);
        attr.realSize = size;
      }
      list.push(attr);
      at += length;
    }
    return list;
  }

  // All attributes of a file, with the ones in other records of an attribute list.
  attributes(number) {
    const attrs = this.parseRecord(this.record(number));
    const listing = attrs.find((a) => a.type === 0x20);
    if (!listing) {
      return attrs;
    }
    const content = listing.nonResident ? this.readRuns(listing.runs, listing.realSize) : listing.content;
    const result = attrs.filter((a) => a.type !== 0x20);
    const seen = new Set();
    for (let at = 0; at + 26 <= content.length; ) {
      const length = u16(content, at + 4);
      if (length < 26) {
        break;
      }
      const record = u48(content, at + 16);
      const id = u16(content, at + 24);
      if (record !== number && !seen.has(record + ":" + id)) {
        seen.add(record + ":" + id);
        for (const a of this.parseRecord(this.record(record))) {
          if (a.id === id && a.type === u32(content, at)) {
            result.push(a);
          }
        }
      }
      at += length;
    }
    return result;
  }

  // The bytes of a named or unnamed data stream, or an index stream.
  stream(attrs, type, name) {
    const parts = attrs.filter((a) => a.type === type && a.name === name);
    if (parts.length === 0) {
      return null;
    }
    if (parts.some((a) => a.flags & 0x4001)) {
      throw new Error("compressed or encrypted data is not supported");
    }
    if (!parts[0].nonResident) {
      return parts[0].content;
    }
    parts.sort((a, b) => a.startVcn - b.startVcn);
    const runs = [];
    for (const p of parts) {
      for (const r of p.runs) {
        runs.push(r);
      }
    }
    return this.readRuns(runs, parts[0].realSize);
  }

  // The entries of a folder from the index in its record and its index blocks.
  entries(number) {
    const attrs = this.attributes(number);
    const root = attrs.find((a) => a.type === 0x90 && a.name === "$I30");
    if (!root || root.nonResident) {
      throw new Error("not a folder");
    }
    const out = [];
    const blocks = attrs.some((a) => a.type === 0xa0) ? this.stream(attrs, 0xa0, "$I30") : null;
    const walk = (data, start, depth) => {
      if (depth > 16) {
        throw new Error("index is too deep");
      }
      for (let at = start; at + 16 <= data.length; ) {
        const length = u16(data, at + 8);
        const flags = u16(data, at + 12);
        if (length < 16) {
          break;
        }
        if (flags & 1 && blocks) {
          const vcn = u64(data, at + length - 8);
          const offset = vcn * (this.indexSize >= this.clusterBytes ? this.clusterBytes : SECTOR);
          const block = blocks.slice(offset, offset + this.indexSize);
          if (String.fromCharCode(block[0], block[1], block[2], block[3]) !== "INDX") {
            throw new Error("damaged index block");
          }
          fixups(block);
          walk(block, 24 + u32(block, 24), depth + 1);
        }
        if (flags & 2) {
          break;
        }
        const nameLength = data[at + 80];
        const space = data[at + 81];
        if (space !== 2) {
          const attrFlags = u32(data, at + 72);
          out.push({
            name: utf16(data, at + 82, nameLength),
            number: u48(data, at),
            dir: (attrFlags & 0x10000000) !== 0,
            size: u64(data, at + 64),
          });
        }
        at += length;
      }
    };
    const content = root.content;
    walk(content, 16 + u32(content, 16), 0);
    return out;
  }

  find(parts) {
    let current = { name: "", number: ROOT, dir: true, size: 0 };
    for (const part of parts) {
      if (!current.dir) {
        return null;
      }
      const wanted = part.toLowerCase();
      const next = this.entries(current.number).find((e) => e.name.toLowerCase() === wanted);
      if (!next) {
        return null;
      }
      current = next;
    }
    return current;
  }

  modified(number) {
    const info = this.attributes(number).find((a) => a.type === 0x10);
    return info && !info.nonResident && info.content.length >= 16 ? fileTime(u64(info.content, 8)) : null;
  }

  describe(e) {
    return { name: e.name, type: e.dir ? "directory" : "file", size: e.dir ? 0 : e.size, modified: this.modified(e.number) };
  }

  stat(parts) {
    const e = this.find(parts);
    return e ? this.describe(e) : null;
  }

  list(parts) {
    const e = this.find(parts);
    if (!e || !e.dir) {
      throw new Error("not a directory");
    }
    return this.entries(e.number).map((x) => this.describe(x));
  }

  read(parts) {
    const e = this.find(parts);
    if (!e || e.dir) {
      throw new Error("no such file");
    }
    const data = this.stream(this.attributes(e.number), 0x80, "");
    return data === null ? new Uint8Array(0) : data;
  }

  write() {
    throw new Error("the NTFS driver is read only");
  }

  mkdir() {
    throw new Error("the NTFS driver is read only");
  }

  remove() {
    throw new Error("the NTFS driver is read only");
  }

  rename() {
    throw new Error("the NTFS driver is read only");
  }

  flush() {}
}

Vfs.register({
  name: "ntfs",

  mount(device) {
    const boot = Storage.read(device, 0, 1);
    if (boot[510] !== 0x55 || boot[511] !== 0xaa || String.fromCharCode(...boot.slice(3, 11)) !== "NTFS    ") {
      return null;
    }
    if (u16(boot, 11) !== SECTOR || boot[13] === 0) {
      return null;
    }
    const volume = new Ntfs(device, boot);
    if (volume.recordSize > MAX_RECORD || volume.recordSize < SECTOR) {
      return null;
    }
    return volume.setUp() ? volume : null;
  },
});
