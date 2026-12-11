// exFAT volumes, read and write. The sector size must be 512 bytes and the
// volume must have a single File Allocation Table. Files are always written
// with a FAT chain, which every exFAT reader understands.

const SECTOR = 512;
const ENTRY = 32;
const LAST = 0xfffffff8;
const BAD_CHARS = '\\/:*?"<>|';

function u16(b, o) {
  return b[o] | (b[o + 1] << 8);
}

function u32(b, o) {
  return (b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24)) >>> 0;
}

function u64(b, o) {
  return u32(b, o + 4) * 4294967296 + u32(b, o);
}

function put16(b, o, v) {
  b[o] = v & 0xff;
  b[o + 1] = (v >>> 8) & 0xff;
}

function put32(b, o, v) {
  put16(b, o, v & 0xffff);
  put16(b, o + 2, (v >>> 16) & 0xffff);
}

function put64(b, o, v) {
  put32(b, o, v >>> 0);
  put32(b, o + 4, Math.floor(v / 4294967296));
}

// Time stamps are a date in the high half and a time in the low half.
function stamp(date) {
  const year = Math.max(date.getFullYear(), 1980);
  const d = ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate();
  const t = (date.getHours() << 11) | (date.getMinutes() << 5) | (date.getSeconds() >> 1);
  return ((d << 16) | t) >>> 0;
}

function fromStamp(value) {
  if (value === 0) {
    return null;
  }
  const d = value >>> 16;
  const t = value & 0xffff;
  return new Date(1980 + (d >> 9), ((d >> 5) & 15) - 1, d & 31, t >> 11, (t >> 5) & 63, (t & 31) * 2);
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
}

class ExFat {
  constructor(device, boot) {
    this.device = device;
    this.fatOffset = u32(boot, 80);
    this.heapOffset = u32(boot, 88);
    this.clusters = u32(boot, 92);
    this.rootCluster = u32(boot, 96);
    this.sectorsPerCluster = 1 << boot[109];
    this.clusterBytes = this.sectorsPerCluster * SECTOR;
    this.cache = new Map();
    this.dirty = new Set();
    this.folders = new Map();
    this.bitmapCache = new Map();
    this.bitmapDirty = new Set();
    this.hint = 0;
    this.info = { type: "exfat", label: "", sectors: u64(boot, 72) };
  }

  // Looks in the root folder for the bitmap, the upcase table and the label.
  setUp() {
    const root = this.readDir({ cluster: this.rootCluster, size: 0, root: true });
    for (let i = 0; i + ENTRY <= root.data.length; i += ENTRY) {
      const type = root.data[i];
      if (type === 0) {
        break;
      }
      if (type === 0x81) {
        this.bitmapCluster = u32(root.data, i + 20);
        this.bitmapSize = u64(root.data, i + 24);
      } else if (type === 0x82) {
        this.upcaseCluster = u32(root.data, i + 20);
        this.upcaseSize = u64(root.data, i + 24);
      } else if (type === 0x83) {
        let label = "";
        for (let k = 0; k < root.data[i + 1]; k++) {
          label += String.fromCharCode(u16(root.data, i + 2 + k * 2));
        }
        this.info.label = label;
      }
    }
    if (this.bitmapCluster === undefined || this.upcaseCluster === undefined) {
      return false;
    }
    this.loadUpcase();
    return true;
  }

  loadUpcase() {
    const raw = this.readChain(this.chain(this.upcaseCluster, this.upcaseSize, false)).slice(0, this.upcaseSize);
    const table = new Uint16Array(65536);
    for (let i = 0; i < 65536; i++) {
      table[i] = i;
    }
    let at = 0;
    for (let i = 0; i + 1 < raw.length; i += 2) {
      const value = u16(raw, i);
      if (value === 0xffff && i + 3 < raw.length) {
        at += u16(raw, i + 2);
        i += 2;
      } else if (at < 65536) {
        table[at++] = value;
      }
    }
    this.upcase = table;
  }

  upper(text) {
    let out = "";
    for (let i = 0; i < text.length; i++) {
      out += String.fromCharCode(this.upcase[text.charCodeAt(i)]);
    }
    return out;
  }

  hash(name) {
    const up = this.upper(name);
    let hash = 0;
    for (let i = 0; i < up.length; i++) {
      const code = up.charCodeAt(i);
      for (const byte of [code & 0xff, code >> 8]) {
        hash = (((hash << 15) | (hash >>> 1)) + byte) & 0xffff;
      }
    }
    return hash;
  }

  fatSector(index) {
    let sector = this.cache.get(index);
    if (!sector) {
      if (this.cache.size > 256 && this.dirty.size === 0) {
        this.cache.clear();
      }
      sector = Storage.read(this.device, this.fatOffset + index, 1);
      this.cache.set(index, sector);
    }
    return sector;
  }

  getFat(cluster) {
    return u32(this.fatSector(Math.floor(cluster / 128)), (cluster % 128) * 4);
  }

  setFat(cluster, value) {
    this.folders.clear();
    const index = Math.floor(cluster / 128);
    put32(this.fatSector(index), (cluster % 128) * 4, value);
    this.dirty.add(index);
  }

  bitmapSector(index) {
    let sector = this.bitmapCache.get(index);
    if (!sector) {
      if (this.bitmapCache.size > 256 && this.bitmapDirty.size === 0) {
        this.bitmapCache.clear();
      }
      const first = this.clusterSector(this.bitmapCluster) + index;
      sector = Storage.read(this.device, first, 1);
      this.bitmapCache.set(index, sector);
    }
    return sector;
  }

  // A cluster is in use when its bit in the allocation bitmap is set.
  used(cluster) {
    const bit = cluster - 2;
    const sector = this.bitmapSector(Math.floor(bit / 4096));
    return (sector[Math.floor((bit % 4096) / 8)] & (1 << (bit % 8))) !== 0;
  }

  setUsed(cluster, on) {
    const bit = cluster - 2;
    const index = Math.floor(bit / 4096);
    const sector = this.bitmapSector(index);
    const at = Math.floor((bit % 4096) / 8);
    sector[at] = on ? sector[at] | (1 << (bit % 8)) : sector[at] & ~(1 << (bit % 8)) & 0xff;
    this.bitmapDirty.add(index);
  }

  commit() {
    for (const index of this.dirty) {
      Storage.write(this.device, this.fatOffset + index, this.cache.get(index));
    }
    this.dirty.clear();
    for (const index of this.bitmapDirty) {
      Storage.write(this.device, this.clusterSector(this.bitmapCluster) + index, this.bitmapCache.get(index));
    }
    this.bitmapDirty.clear();
  }

  flush() {
    this.commit();
  }

  clusterSector(cluster) {
    return this.heapOffset + (cluster - 2) * this.sectorsPerCluster;
  }

  // The clusters of a file or folder. A chain without the FAT is contiguous.
  chain(first, size, contiguous) {
    const list = [];
    if (first < 2) {
      return list;
    }
    if (contiguous) {
      const count = Math.ceil(size / this.clusterBytes);
      for (let i = 0; i < count; i++) {
        list.push(first + i);
      }
      return list;
    }
    let c = first;
    while (c >= 2 && c < this.clusters + 2 && list.length <= this.clusters) {
      list.push(c);
      c = this.getFat(c);
      if (c >= LAST) {
        break;
      }
    }
    return list;
  }

  entryChain(entry) {
    return this.chain(entry.cluster, entry.size, entry.contiguous);
  }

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
      out.set(Storage.read(this.device, this.clusterSector(run.first), run.count * this.sectorsPerCluster), at);
      at += run.count * this.clusterBytes;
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

  patchChain(chain, offset, bytes) {
    this.folders.clear();
    let pos = offset;
    const end = offset + bytes.length;
    while (pos < end) {
      const cluster = chain[Math.floor(pos / this.clusterBytes)];
      const sector = this.clusterSector(cluster) + Math.floor((pos % this.clusterBytes) / SECTOR);
      const from = pos % SECTOR;
      const n = Math.min(SECTOR - from, end - pos);
      const data = Storage.read(this.device, sector, 1);
      data.set(bytes.slice(pos - offset, pos - offset + n), from);
      Storage.write(this.device, sector, data);
      pos += n;
    }
  }

  // Takes free clusters, linked in the FAT, and marks them used.
  allocate(count) {
    const found = [];
    let c = Math.max(this.hint, 2);
    let scanned = 0;
    while (found.length < count && scanned < this.clusters) {
      if (c >= this.clusters + 2) {
        c = 2;
      }
      if (!this.used(c)) {
        found.push(c);
      }
      c++;
      scanned++;
    }
    if (found.length < count) {
      throw new Error("the volume is full");
    }
    for (let i = 0; i < found.length; i++) {
      this.setUsed(found[i], true);
      this.setFat(found[i], i + 1 < found.length ? found[i + 1] : 0xffffffff);
    }
    this.hint = found.length > 0 ? found[found.length - 1] + 1 : this.hint;
    return found;
  }

  release(chain) {
    for (const c of chain) {
      this.setUsed(c, false);
      this.setFat(c, 0);
      if (c < this.hint) {
        this.hint = c;
      }
    }
  }

  // Reads the entry sets of a folder.
  readDir(dir) {
    const known = this.folders.get(dir.cluster);
    if (known) {
      return known;
    }
    const chain = dir.root ? this.chain(dir.cluster, 0, false) : this.entryChain(dir);
    const data = this.readChain(chain);
    const entries = [];
    for (let i = 0; i + ENTRY <= data.length; i += ENTRY) {
      const type = data[i];
      if (type === 0) {
        break;
      }
      if (type !== 0x85) {
        continue;
      }
      const count = data[i + 1];
      const stream = i + ENTRY;
      if (count < 2 || stream + ENTRY > data.length || data[stream] !== 0xc0) {
        continue;
      }
      const length = data[stream + 3];
      let name = "";
      for (let k = 0; k < count - 1 && name.length < length; k++) {
        const at = stream + (k + 1) * ENTRY;
        if (data[at] !== 0xc1) {
          break;
        }
        for (let j = 0; j < 15 && name.length < length; j++) {
          name += String.fromCharCode(u16(data, at + 2 + j * 2));
        }
      }
      const attrs = u16(data, i + 4);
      entries.push({
        name,
        dir: (attrs & 0x10) !== 0,
        attrs,
        cluster: u32(data, stream + 20),
        size: u64(data, stream + 24),
        contiguous: (data[stream + 1] & 2) !== 0,
        modified: fromStamp(u32(data, i + 12)),
        at: i,
        count: count + 1,
      });
      i += count * ENTRY;
    }
    const result = { chain, data, entries };
    if (this.folders.size > 16) {
      this.folders.clear();
    }
    this.folders.set(dir.cluster, result);
    return result;
  }

  find(parts) {
    let entry = { name: "", dir: true, cluster: this.rootCluster, size: 0, root: true };
    for (const part of parts) {
      if (!entry.dir) {
        return null;
      }
      const wanted = this.upper(part);
      const next = this.readDir(entry).entries.find((e) => this.upper(e.name) === wanted);
      if (!next) {
        return null;
      }
      next.parent = entry;
      entry = next;
    }
    return entry;
  }

  describe(e) {
    return { name: e.name, type: e.dir ? "directory" : "file", size: e.size, modified: e.modified || null };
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
    return this.readDir(e).entries.map((x) => this.describe(x));
  }

  read(parts) {
    const e = this.find(parts);
    if (!e || e.dir) {
      throw new Error("no such file");
    }
    if (e.size === 0) {
      return new Uint8Array(0);
    }
    return this.readChain(this.entryChain(e)).slice(0, e.size);
  }

  // The set of directory entries that describes one file or folder.
  buildSet(name, attrs, cluster, size) {
    const units = [];
    for (let i = 0; i < name.length; i++) {
      units.push(name.charCodeAt(i));
    }
    const names = Math.ceil(units.length / 15);
    const set = new Uint8Array((2 + names) * ENTRY);
    const now = stamp(new Date());
    set[0] = 0x85;
    set[1] = 1 + names;
    put16(set, 4, attrs);
    put32(set, 8, now);
    put32(set, 12, now);
    put32(set, 16, now);
    set[ENTRY] = 0xc0;
    set[ENTRY + 1] = 1;
    set[ENTRY + 3] = units.length;
    put16(set, ENTRY + 4, this.hash(name));
    put64(set, ENTRY + 8, size);
    put32(set, ENTRY + 20, cluster);
    put64(set, ENTRY + 24, size);
    for (let n = 0; n < names; n++) {
      const at = (2 + n) * ENTRY;
      set[at] = 0xc1;
      for (let j = 0; j < 15; j++) {
        const index = n * 15 + j;
        put16(set, at + 2 + j * 2, index < units.length ? units[index] : 0);
      }
    }
    this.seal(set);
    return set;
  }

  // Stores the checksum of a set in its first entry.
  seal(set) {
    let sum = 0;
    for (let i = 0; i < set.length; i++) {
      if (i === 2 || i === 3) {
        continue;
      }
      sum = ((((sum << 15) | (sum >>> 1)) & 0xffff) + set[i]) & 0xffff;
    }
    put16(set, 2, sum);
  }

  // Makes sure a folder is chained in the FAT, so it can grow.
  chainOf(dir) {
    if (dir.root || !dir.contiguous) {
      return this.entryChainOrRoot(dir);
    }
    const chain = this.entryChain(dir);
    for (let i = 0; i < chain.length; i++) {
      this.setFat(chain[i], i + 1 < chain.length ? chain[i + 1] : 0xffffffff);
    }
    return chain;
  }

  entryChainOrRoot(dir) {
    return dir.root ? this.chain(dir.cluster, 0, false) : this.entryChain(dir);
  }

  addSet(dir, set) {
    const listing = this.readDir(dir);
    const need = set.length / ENTRY;
    let run = 0;
    let at = -1;
    const slots = listing.data.length / ENTRY;
    for (let s = 0; s < slots; s++) {
      if (listing.data[s * ENTRY] < 0x80) {
        run++;
        if (run === need) {
          at = (s - need + 1) * ENTRY;
          break;
        }
      } else {
        run = 0;
      }
    }
    let chain = listing.chain;
    if (at < 0) {
      const extra = Math.ceil((need - run) / (this.clusterBytes / ENTRY));
      chain = this.chainOf(dir);
      const fresh = this.allocate(extra);
      this.setFat(chain[chain.length - 1], fresh[0]);
      this.writeChain(fresh, new Uint8Array(0));
      at = (slots - run) * ENTRY;
      chain = chain.concat(fresh);
      this.growDir(dir, chain.length * this.clusterBytes);
    }
    this.patchChain(chain, at, set);
  }

  // A folder that gets a cluster longer records its new length and chain flag.
  growDir(dir, size) {
    if (dir.root) {
      return;
    }
    const parent = this.readDir(dir.parent);
    const e = parent.entries.find((x) => x.at === dir.at);
    const set = parent.data.slice(e.at, e.at + e.count * ENTRY);
    put64(set, ENTRY + 8, size);
    put64(set, ENTRY + 24, size);
    set[ENTRY + 1] = 1;
    this.seal(set);
    this.patchChain(parent.chain, e.at, set);
    dir.size = size;
    dir.contiguous = false;
  }

  dropSet(parent, entry) {
    const listing = this.readDir(parent);
    for (let k = 0; k < entry.count; k++) {
      const one = new Uint8Array(1);
      one[0] = listing.data[entry.at + k * ENTRY] & 0x7f;
      this.patchChain(listing.chain, entry.at + k * ENTRY, one);
    }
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
    const count = Math.ceil(data.length / this.clusterBytes);
    const chain = count > 0 ? this.allocate(count) : [];
    if (chain.length > 0) {
      this.writeChain(chain, data);
    }
    const first = chain.length > 0 ? chain[0] : 0;
    const old = existing ? this.entryChain(existing) : [];
    if (existing) {
      this.dropSet(parent, existing);
    }
    this.addSet(parent, this.buildSet(name, existing ? existing.attrs : 0x20, first, data.length));
    this.release(old);
    this.commit();
  }

  mkdir(parts) {
    const { parent, name } = this.parentOf(parts);
    checkName(name);
    if (this.find(parts)) {
      throw new Error(name + " already exists");
    }
    const [cluster] = this.allocate(1);
    this.writeChain([cluster], new Uint8Array(0));
    this.addSet(parent, this.buildSet(name, 0x10, cluster, this.clusterBytes));
    this.commit();
  }

  remove(parts) {
    const entry = this.find(parts);
    if (!entry || entry.root) {
      throw new Error("no such file or folder");
    }
    if (entry.dir && this.readDir(entry).entries.length > 0) {
      throw new Error("the folder is not empty");
    }
    this.dropSet(entry.parent, entry);
    this.release(this.entryChain(entry));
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
    checkName(name);
    const set = this.buildSet(name, entry.attrs, entry.cluster, entry.size);
    if (entry.contiguous) {
      set[ENTRY + 1] = 3;
    }
    this.seal(set);
    this.addSet(parent, set);
    // The old set is found again by place, the folder may have grown.
    this.dropSet(entry.parent, entry);
    this.commit();
  }
}

Vfs.register({
  name: "exfat",

  mount(device) {
    const boot = Storage.read(device, 0, 1);
    if (boot[510] !== 0x55 || boot[511] !== 0xaa || String.fromCharCode(...boot.slice(3, 11)) !== "EXFAT   ") {
      return null;
    }
    if (boot[108] !== 9 || boot[110] !== 1) {
      return null;
    }
    const volume = new ExFat(device, boot);
    return volume.setUp() ? volume : null;
  },
});
