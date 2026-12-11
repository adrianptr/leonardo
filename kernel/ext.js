// The ext family, read only for now. It reads ext2, ext3 and ext4 volumes with
// extents or block maps, 32 or 64 bit group descriptors and any block size.
// Journals are not replayed and checksums are not verified, so a volume that
// was not shut down cleanly may show data from before the last changes.

const MAGIC = 0xef53;
const SECTOR = 512;
const ROOT = 2;

// Incompatible features this reader handles, a volume with any other one is
// not mounted. The rest of the feature bits do not matter for reading.
const SUPPORTED_INCOMPAT =
  0x0002 | // directory entries carry the file type
  0x0004 | // the journal needs recovery, see the note above
  0x0040 | // extents
  0x0080 | // 64 bit block numbers
  0x0100 | // multiple mount protection
  0x0200 | // flexible block groups
  0x0400 | // large extended attributes in separate inodes
  0x2000 | // checksum seed
  0x4000; // large directories

function u16(b, o) {
  return b[o] | (b[o + 1] << 8);
}

function u32(b, o) {
  return (b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24)) >>> 0;
}

function u64(b, o) {
  return u32(b, o + 4) * 4294967296 + u32(b, o);
}

function text(bytes, from, to) {
  let out = "";
  for (let i = from; i < to && bytes[i] !== 0; i++) {
    out += String.fromCharCode(bytes[i]);
  }
  return out;
}

const TYPES = { 0x4000: "directory", 0x8000: "file", 0xa000: "symlink" };

class Ext {
  constructor(device, sb) {
    this.device = device;
    this.blockSize = 1024 << u32(sb, 24);
    this.sectorsPerBlock = this.blockSize / SECTOR;
    this.blocksPerGroup = u32(sb, 32);
    this.inodesPerGroup = u32(sb, 40);
    this.inodeSize = u16(sb, 88) || 128;
    this.incompat = u32(sb, 96);
    this.is64 = (this.incompat & 0x80) !== 0;
    this.descSize = this.is64 ? u16(sb, 254) || 64 : 32;
    this.firstBlock = u32(sb, 20);
    const blocks = u32(sb, 4) + (this.is64 ? u32(sb, 336) * 4294967296 : 0);
    this.groups = Math.ceil((blocks - this.firstBlock) / this.blocksPerGroup);
    this.cache = new Map();
    this.groupCache = new Map();
    this.info = {
      type: "ext" + (this.incompat & 0x40 ? "4" : "2"),
      label: text(sb, 120, 136),
      readOnly: true,
      blocks,
      needsRecovery: (this.incompat & 0x4) !== 0,
    };
  }

  // One block, kept in a small cache because tables and folders are read often.
  block(number) {
    let data = this.cache.get(number);
    if (!data) {
      if (this.cache.size >= 256) {
        this.cache.clear();
      }
      data = Storage.read(this.device, number * this.sectorsPerBlock, this.sectorsPerBlock);
      this.cache.set(number, data);
    }
    return data;
  }

  group(index) {
    let g = this.groupCache.get(index);
    if (!g) {
      // The table follows the block with the first superblock.
      const perBlock = this.blockSize / this.descSize;
      const block = this.block(this.firstBlock + 1 + Math.floor(index / perBlock));
      const at = (index % perBlock) * this.descSize;
      g = {
        inodeTable: u32(block, at + 8) + (this.is64 ? u32(block, at + 40) * 4294967296 : 0),
      };
      this.groupCache.set(index, g);
    }
    return g;
  }

  inode(number) {
    if (number < 1) {
      throw new Error("invalid inode");
    }
    const index = number - 1;
    const group = this.group(Math.floor(index / this.inodesPerGroup));
    const offset = (index % this.inodesPerGroup) * this.inodeSize;
    const block = this.block(group.inodeTable + Math.floor(offset / this.blockSize));
    const at = offset % this.blockSize;
    const raw = block.slice(at, at + this.inodeSize);
    const mode = u16(raw, 0);
    const flags = u32(raw, 32);
    return {
      number,
      mode,
      type: TYPES[mode & 0xf000] || "other",
      size: u32(raw, 4) + ((mode & 0xf000) === 0x8000 ? u32(raw, 108) * 4294967296 : 0),
      modified: new Date(u32(raw, 16) * 1000),
      flags,
      blocks: u32(raw, 28),
      map: raw.slice(40, 100),
    };
  }

  // The extents of an inode as { first, start, length } in blocks.
  extents(node) {
    const list = [];
    if (node.flags & 0x80000) {
      this.walkExtents(node.map, list, 0);
    } else {
      this.walkMap(node.map, list);
    }
    list.sort((a, b) => a.first - b.first);
    return list;
  }

  walkExtents(data, list, depth) {
    if (u16(data, 0) !== 0xf30a || depth > 5) {
      throw new Error("damaged extent tree");
    }
    const entries = u16(data, 2);
    const level = u16(data, 6);
    for (let i = 0; i < entries; i++) {
      const at = 12 + i * 12;
      if (level === 0) {
        const length = u16(data, at + 4);
        if (length > 32768) {
          // An extent that was never written reads as zeros, so it counts as a hole.
          continue;
        }
        list.push({ first: u32(data, at), length, start: u32(data, at + 8) + u16(data, at + 6) * 4294967296 });
      } else {
        const child = u32(data, at + 4) + u16(data, at + 8) * 4294967296;
        this.walkExtents(this.block(child), list, depth + 1);
      }
    }
  }

  // Old style block maps, twelve direct blocks and three levels of indirection.
  walkMap(map, list) {
    let logical = 0;
    const add = (block) => {
      if (block !== 0) {
        const last = list[list.length - 1];
        if (last && last.first + last.length === logical && last.start + last.length === block) {
          last.length++;
        } else {
          list.push({ first: logical, length: 1, start: block });
        }
      }
      logical++;
    };
    for (let i = 0; i < 12; i++) {
      add(u32(map, i * 4));
    }
    const perBlock = this.blockSize / 4;
    const indirect = (block, level) => {
      if (block === 0) {
        logical += Math.pow(perBlock, level);
        return;
      }
      const data = this.block(block);
      for (let i = 0; i < perBlock; i++) {
        const next = u32(data, i * 4);
        if (level === 1) {
          add(next);
        } else {
          indirect(next, level - 1);
        }
      }
    };
    for (let level = 1; level <= 3; level++) {
      indirect(u32(map, 48 + (level - 1) * 4), level);
    }
  }

  // The content of a regular file or a long symbolic link.
  content(node) {
    if (node.flags & 0x10000000) {
      throw new Error("files stored inside the inode are not supported yet");
    }
    const out = new Uint8Array(node.size);
    const total = Math.ceil(node.size / this.blockSize);
    for (const e of this.extents(node)) {
      if (e.first >= total) {
        continue;
      }
      const length = Math.min(e.length, total - e.first);
      const data = Storage.read(this.device, e.start * this.sectorsPerBlock, length * this.sectorsPerBlock);
      const at = e.first * this.blockSize;
      out.set(data.slice(0, Math.min(data.length, node.size - at)), at);
    }
    return out;
  }

  entries(node) {
    const data = this.content(node);
    const list = [];
    for (let at = 0; at + 8 <= data.length; ) {
      const inode = u32(data, at);
      const length = u16(data, at + 4);
      if (length < 8 || at + length > data.length) {
        break;
      }
      const nameLength = data[at + 6];
      if (inode !== 0 && nameLength > 0) {
        const name = this.decode(data.slice(at + 8, at + 8 + nameLength));
        if (name !== "." && name !== "..") {
          list.push({ name, inode });
        }
      }
      at += length;
    }
    return list;
  }

  decode(bytes) {
    return Vfs.decode(bytes);
  }

  link(node) {
    if (node.flags & 0x80000 || node.blocks > 0) {
      return this.decode(this.content(node));
    }
    return this.decode(node.map.slice(0, node.size));
  }

  // Follows a path from the root, symbolic links included. Returns the inode or null.
  lookup(parts, followLast = true, depth = 0) {
    if (depth > 8) {
      throw new Error("too many symbolic links");
    }
    let node = this.inode(ROOT);
    for (let i = 0; i < parts.length; i++) {
      if (node.type !== "directory") {
        return null;
      }
      const entry = this.entries(node).find((e) => e.name === parts[i]);
      if (!entry) {
        return null;
      }
      node = this.inode(entry.inode);
      node.name = parts[i];
      if (node.type === "symlink" && (i < parts.length - 1 || followLast)) {
        const target = this.link(node);
        const base = target[0] === "/" ? [] : parts.slice(0, i);
        const next = [];
        for (const name of base.concat(target.split("/"))) {
          if (name === "" || name === ".") {
            continue;
          }
          if (name === "..") {
            next.pop();
          } else {
            next.push(name);
          }
        }
        return this.lookup(next.concat(parts.slice(i + 1)), followLast, depth + 1);
      }
    }
    node.name = parts.length > 0 ? parts[parts.length - 1] : "";
    return node;
  }

  describe(node) {
    return { name: node.name, type: node.type, size: node.size, modified: node.modified };
  }

  stat(parts) {
    const node = this.lookup(parts);
    return node ? this.describe(node) : null;
  }

  list(parts) {
    const node = this.lookup(parts);
    if (!node || node.type !== "directory") {
      throw new Error("not a directory");
    }
    return this.entries(node).map((e) => {
      const child = this.inode(e.inode);
      child.name = e.name;
      return this.describe(child);
    });
  }

  read(parts) {
    const node = this.lookup(parts);
    if (!node || node.type !== "file") {
      throw new Error("no such file");
    }
    return this.content(node);
  }

  readlink(parts) {
    const node = this.lookup(parts, false);
    if (!node || node.type !== "symlink") {
      throw new Error("not a symbolic link");
    }
    return this.link(node);
  }

  write() {
    throw new Error("the ext driver is read only");
  }

  mkdir() {
    throw new Error("the ext driver is read only");
  }

  remove() {
    throw new Error("the ext driver is read only");
  }

  rename() {
    throw new Error("the ext driver is read only");
  }

  flush() {}
}

Vfs.register({
  name: "ext",

  mount(device) {
    if (device.sectors < 4) {
      return null;
    }
    const sb = Storage.read(device, 2, 2);
    if (u16(sb, 56) !== MAGIC) {
      return null;
    }
    if (u32(sb, 96) & ~SUPPORTED_INCOMPAT) {
      return null;
    }
    const size = 1024 << u32(sb, 24);
    if (size > 65536) {
      return null;
    }
    return new Ext(device, sb);
  },
});
