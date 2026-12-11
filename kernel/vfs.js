// The virtual file system. File system drivers register themselves, volumes
// are mounted on paths and every other part of the system goes through the
// functions here, so it never needs to know which format a volume has.
//
// A driver has a name and a mount(device) function that returns a volume or
// null when the device is not in its format. A volume offers
//   stat(parts), list(parts), read(parts), write(parts, data), mkdir(parts),
//   remove(parts), rename(from, to) and info
// where parts is the path as a list of names.

const drivers = [];
const mounts = [];

// Turns a path into a list of names, resolving "." and "..".
function split(path) {
  if (typeof path !== "string" || path[0] !== "/") {
    throw new TypeError("a path must be a text that starts with a slash");
  }
  const parts = [];
  for (const name of path.split("/")) {
    if (name === "" || name === ".") {
      continue;
    }
    if (name === "..") {
      parts.pop();
    } else {
      parts.push(name);
    }
  }
  return parts;
}

function join(parts) {
  return "/" + parts.join("/");
}

// Finds the volume with the longest mount path that is a prefix of the path.
function resolve(path) {
  const parts = split(path);
  let best = null;
  for (const mount of mounts) {
    const prefix = mount.parts;
    if (prefix.length > parts.length || (best && prefix.length <= best.parts.length)) {
      continue;
    }
    let same = true;
    for (let i = 0; i < prefix.length; i++) {
      if (prefix[i] !== parts[i]) {
        same = false;
        break;
      }
    }
    if (same) {
      best = mount;
    }
  }
  if (!best) {
    throw new Error("nothing is mounted for " + path);
  }
  return { volume: best.volume, rest: parts.slice(best.parts.length) };
}

const Vfs = {
  mounts,
  drivers,

  register(driver) {
    drivers.push(driver);
  },

  // Mounts the volume found on a device, returns it.
  mount(path, device) {
    const parts = split(path);
    for (const mount of mounts) {
      if (join(mount.parts) === join(parts)) {
        throw new Error(path + " is already a mount point");
      }
    }
    for (const driver of drivers) {
      const volume = driver.mount(device);
      if (volume) {
        mounts.push({ parts, path: join(parts), volume, device, driver: driver.name });
        return volume;
      }
    }
    throw new Error("no file system driver knows the format of " + device.name);
  },

  unmount(path) {
    const at = join(split(path));
    const index = mounts.findIndex((m) => m.path === at);
    if (index < 0) {
      throw new Error(path + " is not a mount point");
    }
    mounts[index].volume.flush();
    mounts.splice(index, 1);
  },

  // Returns { name, type, size } or null when nothing is there.
  stat(path) {
    const { volume, rest } = resolve(path);
    return volume.stat(rest);
  },

  list(path) {
    const { volume, rest } = resolve(path);
    return volume.list(rest);
  },

  readFile(path) {
    const { volume, rest } = resolve(path);
    return volume.read(rest);
  },

  // Data is a Uint8Array or a text, text is stored as UTF-8.
  writeFile(path, data) {
    const { volume, rest } = resolve(path);
    volume.write(rest, typeof data === "string" ? Vfs.encode(data) : data);
  },

  mkdir(path) {
    const { volume, rest } = resolve(path);
    volume.mkdir(rest);
  },

  remove(path) {
    const { volume, rest } = resolve(path);
    volume.remove(rest);
  },

  rename(from, to) {
    const a = resolve(from);
    const b = resolve(to);
    if (a.volume !== b.volume) {
      throw new Error("cannot move files between volumes yet");
    }
    a.volume.rename(a.rest, b.rest);
  },

  exists(path) {
    return Vfs.stat(path) !== null;
  },

  encode(text) {
    const bytes = [];
    for (const ch of text) {
      let c = ch.codePointAt(0);
      if (c < 0x80) {
        bytes.push(c);
      } else if (c < 0x800) {
        bytes.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      } else if (c < 0x10000) {
        bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      } else {
        bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      }
    }
    return new Uint8Array(bytes);
  },

  decode(bytes) {
    let text = "";
    for (let i = 0; i < bytes.length; ) {
      const b = bytes[i];
      let c;
      let n;
      if (b < 0x80) {
        c = b;
        n = 1;
      } else if (b >= 0xf0) {
        c = ((b & 7) << 18) | ((bytes[i + 1] & 63) << 12) | ((bytes[i + 2] & 63) << 6) | (bytes[i + 3] & 63);
        n = 4;
      } else if (b >= 0xe0) {
        c = ((b & 15) << 12) | ((bytes[i + 1] & 63) << 6) | (bytes[i + 2] & 63);
        n = 3;
      } else if (b >= 0xc0) {
        c = ((b & 31) << 6) | (bytes[i + 1] & 63);
        n = 2;
      } else {
        c = 0xfffd;
        n = 1;
      }
      text += String.fromCodePoint(c);
      i += n;
    }
    return text;
  },
};

globalThis.Vfs = Vfs;
