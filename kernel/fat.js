// FAT12, FAT16 and FAT32 volumes with long names, read and write. The sector size must be 512
// bytes. FAT12 and FAT16 are not supported yet.

import { Bytes } from "./bytes.js";
import { FileSystemDriver, Volume } from "./vfs.js";

const SECTOR = 512;
const ENTRY = 32;
const SHORT_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$~!#%&'()@^`{}-";
const BAD_CHARS = '\\/:*?"<>|';

const { u16, u32, put16, put32 } = Bytes;
function checksum(short) {
  let sum = 0;
  for (let i = 0; i < 11; i++) {
    sum = (((sum & 1) << 7) + (sum >> 1) + short[i]) & 0xff;
  }
  return sum;
}

function dosTime(date) {
  return (date.getHours() << 11) | (date.getMinutes() << 5) | (date.getSeconds() >> 1);
}

function dosDate(date) {
  const year = date.getFullYear();
  if (year < 1980) {
    return (1 << 5) | 1;
  }
  return ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate();
}

function fromDos(date, time) {
  if (date === 0) {
    return null;
  }
  return new Date(1980 + (date >> 9), ((date >> 5) & 15) - 1, date & 31, time >> 11, (time >> 5) & 63, (time & 31) * 2);
}

function checkName(name) {
  if (name.length === 0 || name.length > 255 || name === "." || name === "..") {
    throw new Error("invalid file name");
  }
  for (const ch of name) {
    if (BAD_CHARS.includes(ch) || ch.charCodeAt(0) < 32) {
      throw new Error("invalid character in the file name " + name);
    }
  }
  if (name.endsWith(" ") || name.endsWith(".")) {
    throw new Error("a name cannot end with a space or a dot");
  }
}

// Whether the name fits the 8.3 form exactly, in capitals.
function fitsShort(name) {
  const dot = name.lastIndexOf(".");
  const base = dot < 0 ? name : name.slice(0, dot);
  const ext = dot < 0 ? "" : name.slice(dot + 1);
  if (base.length === 0 || base.length > 8 || ext.length > 3 || base.includes(".")) {
    return false;
  }
  for (const ch of base + ext) {
    if (!SHORT_CHARS.includes(ch)) {
      return false;
    }
  }
  return true;
}

function shortBytes(base, ext) {
  const out = new Uint8Array(11);
  for (let i = 0; i < 11; i++) {
    const ch = i < 8 ? base[i] : ext[i - 8];
    out[i] = ch === undefined ? 0x20 : ch.charCodeAt(0);
  }
  return out;
}

export class Fat extends Volume {
  constructor(device, boot) {
    super(device);
    this.sectorsPerCluster = boot[13];
    this.clusterBytes = this.sectorsPerCluster * SECTOR;
    this.reserved = u16(boot, 14);
    this.fats = boot[16];
    // FAT12 and FAT16 keep the root folder in a fixed area before the data, FAT32 in a chain.
    const small = u16(boot, 22) !== 0;
    this.fatSize = small ? u16(boot, 22) : u32(boot, 36);
    this.rootEntries = small ? u16(boot, 17) : 0;
    this.rootStart = this.reserved + this.fats * this.fatSize;
    this.rootSectors = Math.ceil((this.rootEntries * ENTRY) / SECTOR);
    const total = u16(boot, 19) || u32(boot, 32);
    this.dataStart = this.rootStart + this.rootSectors;
    this.clusters = Math.floor((total - this.dataStart) / this.sectorsPerCluster);
    // The kind follows from the number of clusters, as the format says.
    this.bits = this.clusters < 4085 ? 12 : this.clusters < 65525 ? 16 : 32;
    this.mask = this.bits === 12 ? 0xfff : this.bits === 16 ? 0xffff : 0x0fffffff;
    this.end = this.mask - 7;
    this.rootCluster = small ? 0 : u32(boot, 44);
    this.cache = new Map();
    this.dirty = new Set();
    // Folders that were read, dropped as soon as anything is written.
    this.folders = new Map();
    this.hint = 2;
    // The free cluster count of the information sector, kept up to date.
    this.infoSector = small ? 0 : u16(boot, 48);
    this.free = null;
    this.freeChanged = false;
    this.info = { type: "fat" + this.bits, label: "", readOnly: false, sectors: total };
  }

  // The File Allocation Table, kept in memory by sector.
  fatSector(index) {
    let sector = this.cache.get(index);
    if (!sector) {
      if (this.cache.size > 256 && this.dirty.size === 0) {
        this.cache.clear();
      }
      sector = this.device.read(this.reserved + index, 1);
      this.cache.set(index, sector);
    }
    return sector;
  }

  // One byte of the table, which may sit in any sector.
  tableByte(offset) {
    return this.fatSector(Math.floor(offset / SECTOR))[offset % SECTOR];
  }

  getFat(cluster) {
    if (this.bits === 32) {
      return u32(this.fatSector(Math.floor(cluster / 128)), (cluster % 128) * 4) & this.mask;
    }
    if (this.bits === 16) {
      return u16(this.fatSector(Math.floor(cluster / 256)), (cluster % 256) * 2);
    }
    // Two entries share three bytes.
    const at = cluster + (cluster >> 1);
    const word = this.tableByte(at) | (this.tableByte(at + 1) << 8);
    return cluster & 1 ? word >> 4 : word & 0xfff;
  }

  setFat(cluster, value) {
    this.folders.clear();
    if (this.bits === 12) {
      const at = cluster + (cluster >> 1);
      const word = this.tableByte(at) | (this.tableByte(at + 1) << 8);
      const next = cluster & 1 ? (word & 0x000f) | ((value & 0xfff) << 4) : (word & 0xf000) | (value & 0xfff);
      this.setTableByte(at, next & 0xff);
      this.setTableByte(at + 1, next >> 8);
      return;
    }
    const per = this.bits === 32 ? 128 : 256;
    const index = Math.floor(cluster / per);
    const sector = this.fatSector(index);
    const at = (cluster % per) * (this.bits / 8);
    if (this.bits === 32) {
      put32(sector, at, (u32(sector, at) & 0xf0000000) | (value & this.mask));
    } else {
      put16(sector, at, value & this.mask);
    }
    this.dirty.add(index);
  }

  setTableByte(offset, value) {
    const index = Math.floor(offset / SECTOR);
    this.fatSector(index)[offset % SECTOR] = value;
    this.dirty.add(index);
  }

  // Writes the changed parts of the table to every copy.
  commit() {
    for (const index of this.dirty) {
      const sector = this.cache.get(index);
      for (let k = 0; k < this.fats; k++) {
        this.device.write(this.reserved + k * this.fatSize + index, sector);
      }
    }
    this.dirty.clear();
    this.saveFree();
  }

  flush() {
    this.commit();
  }

  // Reads the free cluster count, when the volume has an information sector.
  loadFree() {
    if (this.infoSector === 0 || this.infoSector >= this.reserved) {
      return;
    }
    const sector = this.device.read(this.infoSector, 1);
    if (u32(sector, 0) === 0x41615252 && u32(sector, 484) === 0x61417272) {
      const free = u32(sector, 488);
      this.free = free === 0xffffffff ? null : free;
    }
  }

  saveFree() {
    if (this.free === null || !this.freeChanged) {
      return;
    }
    const sector = this.device.read(this.infoSector, 1);
    put32(sector, 488, this.free);
    put32(sector, 492, this.hint);
    this.device.write(this.infoSector, sector);
    this.freeChanged = false;
  }

  clusterSector(cluster) {
    return this.dataStart + (cluster - 2) * this.sectorsPerCluster;
  }

  chain(first) {
    const list = [];
    let c = first;
    while (c >= 2 && c < this.clusters + 2 && list.length <= this.clusters) {
      list.push(c);
      c = this.getFat(c);
      if (c >= this.end) {
        break;
      }
    }
    return list;
  }

  // Groups the clusters of a chain into runs that follow each other on the disk.
  runs(chain) {
    const runs = [];
    for (let i = 0; i < chain.length; i++) {
      const last = runs[runs.length - 1];
      if (last && chain[i] === last.first + last.count) {
        last.count++;
      } else {
        runs.push({ first: chain[i], count: 1 });
      }
    }
    return runs;
  }

  readChain(chain) {
    const out = new Uint8Array(chain.length * this.clusterBytes);
    let at = 0;
    for (const run of this.runs(chain)) {
      const bytes = run.count * this.clusterBytes;
      out.set(this.device.read(this.clusterSector(run.first), run.count * this.sectorsPerCluster), at);
      at += bytes;
    }
    return out;
  }

  writeChain(chain, data) {
    this.folders.clear();
    const padded = new Uint8Array(chain.length * this.clusterBytes);
    padded.set(data);
    let at = 0;
    for (const run of this.runs(chain)) {
      const bytes = run.count * this.clusterBytes;
      this.device.write(this.clusterSector(run.first), padded.slice(at, at + bytes));
      at += bytes;
    }
  }

  // Changes bytes of a directory, writing only the sectors they touch.
  patchChain(chain, offset, bytes) {
    this.folders.clear();
    let pos = offset;
    const end = offset + bytes.length;
    while (pos < end) {
      let sector;
      if (chain === null) {
        sector = this.rootStart + Math.floor(pos / SECTOR);
      } else {
        const cluster = chain[Math.floor(pos / this.clusterBytes)];
        const within = pos % this.clusterBytes;
        sector = this.clusterSector(cluster) + Math.floor(within / SECTOR);
      }
      const from = pos % SECTOR;
      const n = Math.min(SECTOR - from, end - pos);
      const data = this.device.read(sector, 1);
      data.set(bytes.slice(pos - offset, pos - offset + n), from);
      this.device.write(sector, data);
      pos += n;
    }
  }

  allocate(count) {
    const found = [];
    let c = this.hint;
    let scanned = 0;
    while (found.length < count && scanned < this.clusters) {
      if (c >= this.clusters + 2) {
        c = 2;
      }
      if (this.getFat(c) === 0) {
        found.push(c);
      }
      c++;
      scanned++;
    }
    if (found.length < count) {
      throw new Error("the volume is full");
    }
    for (let i = 0; i < found.length; i++) {
      this.setFat(found[i], i + 1 < found.length ? found[i + 1] : this.mask);
    }
    this.hint = found.length > 0 ? found[found.length - 1] + 1 : this.hint;
    if (this.free !== null) {
      this.free -= found.length;
      this.freeChanged = true;
    }
    return found;
  }

  release(chain) {
    if (this.free !== null) {
      this.free += chain.length;
      this.freeChanged = true;
    }
    for (const c of chain) {
      this.setFat(c, 0);
      if (c < this.hint) {
        this.hint = c;
      }
    }
  }

  // Reads a directory and returns its entries with their place in it.
  readDir(first) {
    const known = this.folders.get(first);
    if (known) {
      return known;
    }
    // The fixed root folder has no chain, it is a run of sectors.
    const fixed = first === 0 && this.rootEntries > 0;
    const chain = fixed ? null : this.chain(first);
    const data = fixed ? this.device.read(this.rootStart, this.rootSectors) : this.readChain(chain);
    const entries = [];
    const shorts = [];
    let name = [];
    let lfnStart = -1;
    let lfnSum = -1;
    let label = null;
    for (let i = 0; i + ENTRY <= data.length; i += ENTRY) {
      const first = data[i];
      if (first === 0) {
        break;
      }
      if (first === 0xe5) {
        lfnStart = -1;
        continue;
      }
      const attr = data[i + 11];
      if (attr === 0x0f) {
        const seq = first & 0x1f;
        if (first & 0x40) {
          name = [];
          lfnStart = i;
          lfnSum = data[i + 13];
        }
        const at = (seq - 1) * 13;
        for (const [k, o] of [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].entries()) {
          name[at + k] = u16(data, i + o);
        }
        continue;
      }
      const short = data.slice(i, i + 11);
      shorts.push(i);
      if (attr & 0x08) {
        label = String.fromCharCode(...short).trim();
        lfnStart = -1;
        continue;
      }
      let text = null;
      let start = i;
      if (lfnStart >= 0 && lfnSum === checksum(short)) {
        text = "";
        for (const code of name) {
          if (code === 0 || code === undefined) {
            break;
          }
          text += String.fromCharCode(code);
        }
        start = lfnStart;
      }
      if (text === null) {
        const body = short.slice(0, 8);
        if (body[0] === 5) {
          body[0] = 0xe5;
        }
        let base = String.fromCharCode(...body).trimEnd();
        let ext = String.fromCharCode(...short.slice(8, 11)).trimEnd();
        if (data[i + 12] & 0x08) {
          base = base.toLowerCase();
        }
        if (data[i + 12] & 0x10) {
          ext = ext.toLowerCase();
        }
        text = ext ? base + "." + ext : base;
      }
      lfnStart = -1;
      name = [];
      entries.push({
        name: text,
        dir: (attr & 0x10) !== 0,
        cluster: (u16(data, i + 20) << 16) | u16(data, i + 26),
        size: u32(data, i + 28),
        modified: fromDos(u16(data, i + 24), u16(data, i + 22)),
        start,
        at: i,
      });
    }
    const result = {
      first,
      chain,
      data,
      entries,
      label,
      // The short names in use, worked out only when a new long name needs one.
      get used() {
        const set = new Set();
        for (const at of shorts) {
          set.add(Array.from(data.slice(at, at + 11)).join(","));
        }
        return set;
      },
    };
    if (this.folders.size > 16) {
      this.folders.clear();
    }
    this.folders.set(first, result);
    return result;
  }

  // The directory entry of a path, or null. The root has no entry of its own.
  find(parts) {
    let entry = { name: "", dir: true, cluster: this.rootCluster, size: 0, root: true };
    for (const part of parts) {
      if (!entry.dir) {
        return null;
      }
      const dir = this.readDir(entry.cluster);
      const wanted = part.toLowerCase();
      const next = dir.entries.find((e) => e.name.toLowerCase() === wanted && e.name !== "." && e.name !== "..");
      if (!next) {
        return null;
      }
      next.parent = entry.cluster;
      entry = next;
    }
    return entry;
  }

  stat(parts) {
    const e = this.find(parts);
    if (!e) {
      return null;
    }
    return { name: e.name, type: e.dir ? "directory" : "file", size: e.size, modified: e.modified || null };
  }

  list(parts) {
    const e = this.find(parts);
    if (!e || !e.dir) {
      throw new Error("not a directory");
    }
    return this.readDir(e.cluster)
      .entries.filter((x) => x.name !== "." && x.name !== "..")
      .map((x) => ({ name: x.name, type: x.dir ? "directory" : "file", size: x.size, modified: x.modified || null }));
  }

  read(parts) {
    const e = this.find(parts);
    if (!e || e.dir) {
      throw new Error("no such file");
    }
    if (e.size === 0) {
      return new Uint8Array(0);
    }
    return this.readChain(this.chain(e.cluster)).slice(0, e.size);
  }

  // Builds the directory entries for a new name, long entries first.
  buildEntries(name, dir, attr, cluster, size) {
    let short;
    let longName = false;
    if (fitsShort(name)) {
      const dot = name.lastIndexOf(".");
      short = shortBytes(dot < 0 ? name : name.slice(0, dot), dot < 0 ? "" : name.slice(dot + 1));
    } else {
      longName = true;
      const dot = name.lastIndexOf(".");
      const clean = (text) => {
        let out = "";
        for (const ch of text.toUpperCase()) {
          if (SHORT_CHARS.includes(ch)) {
            out += ch;
          }
        }
        return out;
      };
      const base = clean(dot <= 0 ? name : name.slice(0, dot));
      const ext = clean(dot <= 0 ? "" : name.slice(dot + 1)).slice(0, 3);
      const taken = dir.used;
      for (let n = 1; ; n++) {
        const tail = "~" + n;
        const candidate = shortBytes(base.slice(0, 8 - tail.length) + tail, ext);
        if (!taken.has(Array.from(candidate).join(","))) {
          short = candidate;
          break;
        }
      }
    }
    const now = new Date();
    const entry = new Uint8Array(ENTRY);
    entry.set(short, 0);
    entry[11] = attr;
    put16(entry, 14, dosTime(now));
    put16(entry, 16, dosDate(now));
    put16(entry, 18, dosDate(now));
    put16(entry, 20, cluster >>> 16);
    put16(entry, 22, dosTime(now));
    put16(entry, 24, dosDate(now));
    put16(entry, 26, cluster & 0xffff);
    put32(entry, 28, size);
    if (!longName) {
      return [entry];
    }
    const units = [];
    for (let i = 0; i < name.length; i++) {
      units.push(name.charCodeAt(i));
    }
    const count = Math.ceil(units.length / 13);
    const list = [];
    const sum = checksum(short);
    for (let seq = count; seq >= 1; seq--) {
      const e = new Uint8Array(ENTRY);
      e[0] = seq === count ? 0x40 | seq : seq;
      e[11] = 0x0f;
      e[13] = sum;
      const base = (seq - 1) * 13;
      for (const [k, o] of [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].entries()) {
        const at = base + k;
        const code = at < units.length ? units[at] : at === units.length ? 0 : 0xffff;
        put16(e, o, code);
      }
      list.push(e);
    }
    list.push(entry);
    return list;
  }

  // Adds an entry to a directory and writes it.
  addEntry(parentCluster, name, attr, cluster, size) {
    checkName(name);
    const dir = this.readDir(parentCluster);
    const entries = this.buildEntries(name, dir, attr, cluster, size);
    const need = entries.length;
    // Find a run of free slots, the space after the last entry counts as free.
    let run = 0;
    let at = -1;
    const slots = dir.data.length / ENTRY;
    for (let s = 0; s < slots; s++) {
      const first = dir.data[s * ENTRY];
      if (first === 0 || first === 0xe5) {
        run++;
        if (run === need) {
          at = (s - need + 1) * ENTRY;
          break;
        }
      } else {
        run = 0;
      }
    }
    let chain = dir.chain;
    if (at < 0 && chain === null) {
      throw new Error("the root folder is full");
    }
    if (at < 0) {
      const perCluster = this.clusterBytes / ENTRY;
      const extra = Math.ceil((need - run) / perCluster);
      const fresh = this.allocate(extra);
      this.setFat(chain[chain.length - 1], fresh[0]);
      this.writeChain(fresh, new Uint8Array(0));
      at = (slots - run) * ENTRY;
      chain = chain.concat(fresh);
    }
    const bytes = new Uint8Array(need * ENTRY);
    entries.forEach((e, i) => bytes.set(e, i * ENTRY));
    this.patchChain(chain, at, bytes);
  }

  // Marks the entries of a name as deleted.
  dropEntry(parentCluster, entry) {
    const dir = this.readDir(parentCluster);
    const bytes = new Uint8Array(1);
    bytes[0] = 0xe5;
    for (let at = entry.start; at <= entry.at; at += ENTRY) {
      this.patchChain(dir.chain, at, bytes);
    }
  }

  // Writes the size and the first cluster of an entry.
  updateEntry(parentCluster, entry, cluster, size) {
    const dir = this.readDir(parentCluster);
    const bytes = new Uint8Array(ENTRY);
    bytes.set(dir.data.slice(entry.at, entry.at + ENTRY));
    const now = new Date();
    put16(bytes, 18, dosDate(now));
    put16(bytes, 20, cluster >>> 16);
    put16(bytes, 22, dosTime(now));
    put16(bytes, 24, dosDate(now));
    put16(bytes, 26, cluster & 0xffff);
    put32(bytes, 28, size);
    this.patchChain(dir.chain, entry.at, bytes);
  }

  parentOf(parts) {
    if (parts.length === 0) {
      throw new Error("the root has no name");
    }
    const parent = this.find(parts.slice(0, -1));
    if (!parent || !parent.dir) {
      throw new Error("the folder does not exist");
    }
    return { parent, name: parts[parts.length - 1] };
  }

  write(parts, data) {
    const { parent, name } = this.parentOf(parts);
    checkName(name);
    const existing = this.find(parts);
    if (existing && existing.dir) {
      throw new Error(name + " is a folder");
    }
    const clusters = Math.ceil(data.length / this.clusterBytes);
    // The new data goes to new clusters first, so a full volume keeps the old file.
    const chain = clusters > 0 ? this.allocate(clusters) : [];
    if (chain.length > 0) {
      this.writeChain(chain, data);
    }
    const first = chain.length > 0 ? chain[0] : 0;
    if (existing) {
      this.updateEntry(parent.cluster, existing, first, data.length);
      if (existing.cluster >= 2) {
        this.release(this.chain(existing.cluster));
      }
    } else {
      this.addEntry(parent.cluster, name, 0x20, first, data.length);
    }
    this.commit();
  }

  mkdir(parts) {
    const { parent, name } = this.parentOf(parts);
    checkName(name);
    if (this.find(parts)) {
      throw new Error(name + " already exists");
    }
    const [cluster] = this.allocate(1);
    const block = new Uint8Array(this.clusterBytes);
    const now = new Date();
    // The two special entries have no long names, they are written by hand.
    [cluster, parent.root ? 0 : parent.cluster].forEach((target, i) => {
      const text = i === 0 ? "." : "..";
      const at = i * ENTRY;
      for (let k = 0; k < 11; k++) {
        block[at + k] = k < text.length ? text.charCodeAt(k) : 0x20;
      }
      block[at + 11] = 0x10;
      put16(block, at + 16, dosDate(now));
      put16(block, at + 22, dosTime(now));
      put16(block, at + 24, dosDate(now));
      put16(block, at + 20, target >>> 16);
      put16(block, at + 26, target & 0xffff);
    });
    this.writeChain([cluster], block);
    this.addEntry(parent.cluster, name, 0x10, cluster, 0);
    this.commit();
  }

  remove(parts) {
    const entry = this.find(parts);
    if (!entry || entry.root) {
      throw new Error("no such file or folder");
    }
    if (entry.dir && this.readDir(entry.cluster).entries.some((e) => e.name !== "." && e.name !== "..")) {
      throw new Error("the folder is not empty");
    }
    this.dropEntry(entry.parent, entry);
    if (entry.cluster >= 2) {
      this.release(this.chain(entry.cluster));
    }
    this.commit();
  }

  rename(from, to) {
    const entry = this.find(from);
    if (!entry || entry.root) {
      throw new Error("no such file or folder");
    }
    if (this.find(to)) {
      throw new Error("the target already exists");
    }
    const { parent, name } = this.parentOf(to);
    this.addEntry(parent.cluster, name, entry.dir ? 0x10 : 0x20, entry.cluster, entry.size);
    this.dropEntry(entry.parent, entry);
    if (entry.dir && entry.parent !== parent.cluster) {
      const bytes = new Uint8Array(4);
      const target = parent.root ? 0 : parent.cluster;
      put16(bytes, 0, target >>> 16);
      put16(bytes, 2, target & 0xffff);
      const chain = this.chain(entry.cluster);
      this.patchChain(chain, ENTRY + 20, bytes.slice(0, 2));
      this.patchChain(chain, ENTRY + 26, bytes.slice(2, 4));
    }
    this.commit();
  }
}

export class FatDriver extends FileSystemDriver {
  constructor() {
    super("fat");
  }

  mount(device) {
    const boot = device.read(0, 1);
    if (boot[510] !== 0x55 || boot[511] !== 0xaa || u16(boot, 11) !== SECTOR) {
      return null;
    }
    const sectorsPerCluster = boot[13];
    if (sectorsPerCluster === 0 || (sectorsPerCluster & (sectorsPerCluster - 1)) !== 0 || boot[16] === 0) {
      return null;
    }
    // FAT32 has no fixed root and a 32 bit table size, the others have both.
    const small = u16(boot, 22) !== 0;
    if (small !== (u16(boot, 17) !== 0)) {
      return null;
    }
    const volume = new Fat(device, boot);
    if (small === (volume.bits === 32) || volume.clusters < 1) {
      return null;
    }
    volume.loadFree();
    volume.info.label = volume.readDir(volume.rootCluster).label || "";
    return volume;
  }
}
