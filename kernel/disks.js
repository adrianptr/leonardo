// Finds the disks and their partitions at boot and mounts them. It happens in
// two steps. discover() finds the disks and mounts the system partition on the
// root, which is all the boot image needs to load the rest of the system from
// it. complete() mounts the data partitions once their drivers are loaded and
// tells the listeners. Other code can listen to the scan, the checks in
// tests/filesystems.js do.

import "./ahci.js";
import "./filesystems.js";
import "./nvme.js";
import { PartitionTable } from "./partitions.js";
import { storage } from "./storage.js";
import { vfs } from "./vfs.js";

class DiskScan {
  constructor() {
    this.partitions = [];
    this.found = [];
    this.system = null;
    this.completed = false;
    // Called with (disk, partitions) for every disk and (partition, volume, path) for every mount.
    this.onDisk = [];
    this.onVolume = [];
    // Called without arguments when the scan is over and the volumes are mounted.
    this.onDone = [];
  }

  // Every data partition is mounted on a path named after it.
  mountAll() {
    for (const p of this.partitions) {
      if (p.kind !== "data" && p.kind !== "linux") {
        continue;
      }
      const path = "/" + p.name;
      try {
        const volume = vfs.mount(path, p);
        console.log("Mounted", p.name, "as", volume.info.type, "on", path + ", label", volume.info.label);
        for (const listener of this.onVolume) {
          listener(p, volume, path);
        }
      } catch (e) {
        console.log("Filesystem failed", p.name, e.message || e);
      }
    }
  }

  // Finds the disks and partitions and mounts the system partition on the root.
  // Returns true when the system partition could be mounted.
  discover() {
    console.log("Storage disks", storage.probe());
    for (const disk of storage.devices) {
      console.log("Storage", disk.name, disk.sectors, "sectors of", disk.sectorSize, "bytes");
      const list = PartitionTable.read(disk);
      for (const p of list) {
        this.partitions.push(p);
        console.log("Partition", p.name, p.kind, p.label, p.sectors, "sectors from", p.first);
      }
      this.found.push({ disk, list });
    }
    storage.partitions = this.partitions;
    const system = this.partitions.find((p) => p.kind === "system");
    if (!system) {
      return false;
    }
    try {
      const volume = vfs.mount("/", system);
      console.log("Mounted", system.name, "as", volume.info.type, "on /, label", volume.info.label);
      this.system = system;
      return true;
    } catch (e) {
      console.log("System partition failed", e.message || e);
      return false;
    }
  }

  // Tells the listeners about the disks, mounts the data partitions and reports the end.
  complete() {
    if (this.completed) {
      return;
    }
    this.completed = true;
    for (const { disk, list } of this.found) {
      for (const listener of this.onDisk) {
        listener(disk, list);
      }
    }
    this.mountAll();
    for (const listener of this.onDone) {
      listener();
    }
  }
}

export const scan = new DiskScan();
