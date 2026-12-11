// The virtual file system. File system drivers register themselves, volumes
// are mounted on paths and every other part of the system goes through the
// functions here, so it never needs to know which format a volume has.
//
// A driver extends FileSystemDriver and turns a block device into a Volume,
// or returns null when the device is not in its format. A volume extends
// Volume. Paths inside a volume are lists of names.

import { Utf8 } from "./bytes.js";

// The interface every mounted volume offers. A read only format implements
// stat, list and read, the changes are refused here unless it overrides them.
export class Volume {
  constructor(device) {
    this.device = device;
    this.info = { type: "unknown", label: "", readOnly: true };
  }

  // Returns { name, type, size, modified } or null when nothing is there.
  stat() {
    throw new Error("this volume cannot be looked at");
  }

  list() {
    throw new Error("this volume cannot list folders");
  }

  read() {
    throw new Error("this volume cannot be read");
  }

  write() {
    throw new Error("the " + this.info.type + " driver is read only");
  }

  mkdir() {
    throw new Error("the " + this.info.type + " driver is read only");
  }

  remove() {
    throw new Error("the " + this.info.type + " driver is read only");
  }

  rename() {
    throw new Error("the " + this.info.type + " driver is read only");
  }

  // Writes whatever is still waiting in memory.
  flush() {}
}

export class FileSystemDriver {
  constructor(name) {
    this.name = name;
  }

  // Returns a Volume for the device, or null when it is not in this format.
  mount() {
    return null;
  }
}

// Paths are texts that start with a slash.
export class Path {
  // Turns a path into a list of names, resolving "." and "..".
  static split(path) {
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

  static join(parts) {
    return "/" + parts.join("/");
  }
}

export class VirtualFileSystem {
  constructor() {
    this.mounts = [];
    this.drivers = [];
  }

  register(driver) {
    this.drivers.push(driver);
  }

  // Finds the volume with the longest mount path that is a prefix of the path.
  #resolve(path) {
    const parts = Path.split(path);
    let best = null;
    for (const mount of this.mounts) {
      const prefix = mount.parts;
      if (prefix.length > parts.length || (best && prefix.length <= best.parts.length)) {
        continue;
      }
      if (prefix.every((name, i) => name === parts[i])) {
        best = mount;
      }
    }
    if (!best) {
      throw new Error("nothing is mounted for " + path);
    }
    return { volume: best.volume, rest: parts.slice(best.parts.length) };
  }

  // Mounts the volume found on a device, returns it.
  mount(path, device) {
    const parts = Path.split(path);
    if (this.mounts.some((m) => m.path === Path.join(parts))) {
      throw new Error(path + " is already a mount point");
    }
    for (const driver of this.drivers) {
      const volume = driver.mount(device);
      if (volume) {
        this.mounts.push({ parts, path: Path.join(parts), volume, device, driver: driver.name });
        return volume;
      }
    }
    throw new Error("no file system driver knows the format of " + device.name);
  }

  unmount(path) {
    const at = Path.join(Path.split(path));
    const index = this.mounts.findIndex((m) => m.path === at);
    if (index < 0) {
      throw new Error(path + " is not a mount point");
    }
    this.mounts[index].volume.flush();
    this.mounts.splice(index, 1);
  }

  // Writes the pending changes of every mounted volume to the device.
  flush() {
    for (const mount of this.mounts) {
      mount.volume.flush();
    }
  }

  stat(path) {
    const { volume, rest } = this.#resolve(path);
    return volume.stat(rest);
  }

  list(path) {
    const { volume, rest } = this.#resolve(path);
    return volume.list(rest);
  }

  readFile(path) {
    const { volume, rest } = this.#resolve(path);
    return volume.read(rest);
  }

  // Data is a Uint8Array or a text, text is stored as UTF-8.
  writeFile(path, data) {
    const { volume, rest } = this.#resolve(path);
    volume.write(rest, typeof data === "string" ? Utf8.encode(data) : data);
  }

  mkdir(path) {
    const { volume, rest } = this.#resolve(path);
    volume.mkdir(rest);
  }

  remove(path) {
    const { volume, rest } = this.#resolve(path);
    volume.remove(rest);
  }

  rename(from, to) {
    const a = this.#resolve(from);
    const b = this.#resolve(to);
    if (a.volume !== b.volume) {
      throw new Error("cannot move files between volumes yet");
    }
    a.volume.rename(a.rest, b.rest);
  }

  exists(path) {
    return this.stat(path) !== null;
  }
}


export const vfs = new VirtualFileSystem();
