// Finds the disks and their partitions at boot, mounts the data partitions and
// reports what was found. Other code can listen to the scan, the checks in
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

  run() {
    console.log("Storage disks", storage.probe());
    for (const disk of storage.devices) {
      console.log("Storage", disk.name, disk.sectors, "sectors of", disk.sectorSize, "bytes");
      const list = PartitionTable.read(disk);
      for (const p of list) {
        this.partitions.push(p);
        console.log("Partition", p.name, p.kind, p.label, p.sectors, "sectors from", p.first);
      }
      for (const listener of this.onDisk) {
        listener(disk, list);
      }
    }
    this.mountAll();
    storage.partitions = this.partitions;
    for (const listener of this.onDone) {
      listener();
    }
  }
}

export const scan = new DiskScan();
