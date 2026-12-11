// FAT32 volumes with long names, read and write. The sector size must be 512
// bytes. FAT12 and FAT16 are not supported yet.

const SECTOR = 512;
const END = 0x0ffffff8;
const ENTRY = 32;
const SHORT_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$~!#%&'()@^`{}-";
const BAD_CHARS = '\\/:*?"<>|';

function u16(b, o) {
  return b[o] | (b[o + 1] << 8);
}

function u32(b, o) {
  return (b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24)) >>> 0;
}

function put16(b, o, v) {
  b[o] = v & 0xff;
  b[o + 1] = (v >>> 8) & 0xff;
}

function put32(b, o, v) {
  b[o] = v & 0xff;
  b[o + 1] = (v >>> 8) & 0xff;
  b[o + 2] = (v >>> 16) & 0xff;
  b[o + 3] = (v >>> 24) & 0xff;
}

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

class Fat {
  constructor(device, boot) {
    this.device = device;
    this.sectorsPerCluster = boot[13];
    this.clusterBytes = this.sectorsPerCluster * SECTOR;
    this.reserved = u16(boot, 14);
    this.fats = boot[16];
    this.fatSize = u32(boot, 36);
    this.rootCluster = u32(boot, 44);
    const total = u16(boot, 19) || u32(boot, 32);
    this.dataStart = this.reserved + this.fats * this.fatSize;
    this.clusters = Math.floor((total - this.dataStart) / this.sectorsPerCluster);
    this.cache = new Map();
    this.dirty = new Set();
    // Folders that were read, dropped as soon as anything is written.
    this.folders = new Map();
    this.hint = 2;
    // The free cluster count of the information sector, kept up to date.
    this.infoSector = u16(boot, 48);
    this.free = null;
    this.freeChanged = false;
    this.info = { type: "fat32", label: "", sectors: total };
  }

  // The File Allocation Table, kept in memory by sector.
  fatSector(index) {
    let sector = this.cache.get(index);
    if (!sector) {
      if (this.cache.size > 256 && this.dirty.size === 0) {
        this.cache.clear();
      }
      sector = Storage.read(this.device, this.reserved + index, 1);
      this.cache.set(index, sector);
    }
    return sector;
  }

  getFat(cluster) {
    return u32(this.fatSector(Math.floor(cluster / 128)), (cluster % 128) * 4) & 0x0fffffff;
  }

  setFat(cluster, value) {
    this.folders.clear();
    const index = Math.floor(cluster / 128);
    const sector = this.fatSector(index);
    const at = (cluster % 128) * 4;
    put32(sector, at, (u32(sector, at) & 0xf0000000) | (value & 0x0fffffff));
    this.dirty.add(index);
  }

  // Writes the changed parts of the table to every copy.
  commit() {
    for (const index of this.dirty) {
      const sector = this.cache.get(index);
      for (let k = 0; k < this.fats; k++) {
        Storage.write(this.device, this.reserved + k * this.fatSize + index, sector);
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
    const sector = Storage.read(this.device, this.infoSector, 1);
    if (u32(sector, 0) === 0x41615252 && u32(sector, 484) === 0x61417272) {
      const free = u32(sector, 488);
      this.free = free === 0xffffffff ? null : free;
    }
  }

  saveFree() {
    if (this.free === null || !this.freeChanged) {
      return;
    }
    const sector = Storage.read(this.device, this.infoSector, 1);
    put32(sector, 488, this.free);
    put32(sector, 492, this.hint);
    Storage.write(this.device, this.infoSector, sector);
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
      if (c >= END) {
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
      out.set(Storage.read(this.device, this.clusterSector(run.first), run.count * this.sectorsPerCluster), at);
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
      Storage.write(this.device, this.clusterSector(run.first), padded.slice(at, at + bytes));
      at += bytes;
    }
  }

  // Changes bytes of a directory, writing only the sectors they touch.
  patchChain(chain, offset, bytes) {
    this.folders.clear();
    let pos = offset;
    const end = offset + bytes.length;
    while (pos < end) {
      const cluster = chain[Math.floor(pos / this.clusterBytes)];
      const within = pos % this.clusterBytes;
      const sector = this.clusterSector(cluster) + Math.floor(within / SECTOR);
      const from = pos % SECTOR;
      const n = Math.min(SECTOR - from, end - pos);
      const data = Storage.read(this.device, sector, 1);
      data.set(bytes.slice(pos - offset, pos - offset + n), from);
      Storage.write(this.device, sector, data);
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
      this.setFat(found[i], i + 1 < found.length ? found[i + 1] : 0x0fffffff);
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
    const chain = this.chain(first);
    const data = this.readChain(chain);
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

const driver = {
  name: "fat32",

  mount(device) {
    const boot = Storage.read(device, 0, 1);
    if (boot[510] !== 0x55 || boot[511] !== 0xaa || u16(boot, 11) !== SECTOR) {
      return null;
    }
    if (u16(boot, 17) !== 0 || u16(boot, 22) !== 0 || String.fromCharCode(...boot.slice(82, 87)) !== "FAT32") {
      return null;
    }
    const volume = new Fat(device, boot);
    if (volume.clusters < 65525) {
      return null;
    }
    volume.loadFree();
    volume.info.label = volume.readDir(volume.rootCluster).label || "";
    return volume;
  },
};

Vfs.register(driver);
