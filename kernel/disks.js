// Finds the disks and their partitions at boot, mounts the data partitions and
// reports what was found. A disk that starts with the test marker is the one
// the smoke test attaches, only that one is written to.

import { Bytes, Utf8 } from "./bytes.js";
import "./filesystems.js";
import { PartitionTable } from "./partitions.js";
import { storage } from "./storage.js";
import { vfs } from "./vfs.js";

const MARKER = "LEONARDO-TEST";

// The checks that run on the volumes of the test disk.
class FileSystemTests {
  static pattern(length, seed) {
    const data = new Uint8Array(length);
    for (let i = 0; i < length; i++) {
      data[i] = (i * 31 + seed) & 0xff;
    }
    return data;
  }

  // Writes, reads, renames and removes on a volume that can be written.
  static exercise(path) {
    vfs.writeFile(path + "/hello.txt", "Hello Leonardo");
    if (Utf8.decode(vfs.readFile(path + "/hello.txt")) !== "Hello Leonardo") {
      throw new Error("small file mismatch");
    }
    vfs.mkdir(path + "/Documents");
    const big = FileSystemTests.pattern(70000, 5);
    const name = path + "/Documents/A long file name for testing.txt";
    vfs.writeFile(name, big);
    if (!Bytes.equal(vfs.readFile(name), big)) {
      throw new Error("large file mismatch");
    }
    // Overwrite with something smaller, then rename and remove.
    const small = FileSystemTests.pattern(900, 9);
    vfs.writeFile(name, small);
    if (!Bytes.equal(vfs.readFile(name), small)) {
      throw new Error("overwrite mismatch");
    }
    vfs.writeFile(path + "/temp.bin", FileSystemTests.pattern(5000, 1));
    vfs.rename(path + "/temp.bin", path + "/Documents/moved.bin");
    if (vfs.exists(path + "/temp.bin") || !vfs.exists(path + "/documents/MOVED.BIN")) {
      throw new Error("rename failed");
    }
    vfs.remove(path + "/Documents/moved.bin");
    for (let i = 0; i < 40; i++) {
      vfs.writeFile(path + "/Documents/file number " + i + ".txt", "entry " + i);
    }
    const names = vfs.list(path + "/Documents").map((e) => e.name);
    if (names.length !== 41 || !names.includes("file number 39.txt")) {
      throw new Error("directory listing wrong, " + names.length);
    }
    for (let i = 0; i < 40; i++) {
      vfs.remove(path + "/Documents/file number " + i + ".txt");
    }
    let refused = false;
    try {
      vfs.remove(path + "/Documents");
    } catch (e) {
      refused = true;
    }
    if (!refused) {
      throw new Error("a folder with files was removed");
    }
  }

  // Reads a volume the host filled, ext4 here.
  static checkExt(path) {
    const hello = Utf8.decode(vfs.readFile(path + "/hello.txt"));
    if (hello !== "Hello from ext4\n") {
      throw new Error("hello.txt reads " + hello);
    }
    const big = vfs.readFile(path + "/big.bin");
    if (big.length !== 300000 || !Bytes.equal(big, FileSystemTests.pattern(300000, 7))) {
      throw new Error("big.bin is wrong");
    }
    if (vfs.readFile(path + "/empty.txt").length !== 0) {
      throw new Error("empty.txt is not empty");
    }
    if (Utf8.decode(vfs.readFile(path + "/docs/link.txt")) !== hello) {
      throw new Error("the symbolic link does not lead to hello.txt");
    }
    const nested = vfs.readFile(path + "/docs/long name with spaces.txt");
    if (Utf8.decode(nested) !== "nested\n") {
      throw new Error("the nested file is wrong");
    }
    const many = vfs.list(path + "/many");
    if (many.length !== 600) {
      throw new Error("the big folder lists " + many.length + " entries");
    }
    if (Utf8.decode(vfs.readFile(path + "/many/f599.txt")) !== "599\n") {
      throw new Error("a file of the big folder is wrong");
    }
    let refused = false;
    try {
      vfs.writeFile(path + "/new.txt", "x");
    } catch (e) {
      refused = true;
    }
    if (!refused) {
      throw new Error("the read only volume accepted a write");
    }
  }

  // Reads a volume the host filled, NTFS here.
  static checkNtfs(path) {
    if (Utf8.decode(vfs.readFile(path + "/hello.txt")) !== "Hello from NTFS\n") {
      throw new Error("hello.txt is wrong");
    }
    if (!Bytes.equal(vfs.readFile(path + "/big.bin"), FileSystemTests.pattern(300000, 7))) {
      throw new Error("big.bin is wrong");
    }
    if (Utf8.decode(vfs.readFile(path + "/Long Name With Spaces.txt")) !== "long\n") {
      throw new Error("the long name file is wrong");
    }
    const names = vfs.list(path).map((e) => e.name);
    for (const wanted of ["$MFT", "hello.txt", "f79.txt"]) {
      if (!names.includes(wanted)) {
        throw new Error("the root folder does not list " + wanted);
      }
    }
    if (Utf8.decode(vfs.readFile(path + "/F79.TXT")) !== "79\n") {
      throw new Error("a file of the big folder is wrong");
    }
    const stat = vfs.stat(path + "/big.bin");
    if (stat.size !== 300000 || stat.type !== "file") {
      throw new Error("stat is wrong");
    }
  }

  static BY_TYPE = {
    fat32: "exercise",
    exfat: "exercise",
    ext4: "checkExt",
    ntfs: "checkNtfs",
  };
}

class DiskScan {
  static DEMO_PATH = "/data";

  constructor() {
    this.partitions = [];
  }

  static isTestDisk(disk) {
    const first = disk.read(0, 1);
    for (let i = 0; i < MARKER.length; i++) {
      if (first[i] !== MARKER.charCodeAt(i)) {
        return false;
      }
    }
    return true;
  }

  // Reads and writes sectors of the test disk, through a partition and through the whole disk.
  checkDevices(disk, list) {
    console.log("Storage read ok");
    const data = new Uint8Array(1024);
    for (let i = 0; i < data.length; i++) {
      data[i] = (i * 7 + 3) & 0xff;
    }
    // Sector 2 is inside the table, so the test writes to the first partition.
    const target = list.length > 0 ? list[0] : disk;
    target.write(0, data);
    console.log(Bytes.equal(target.read(0, 2), data) ? "Storage write ok" : "Storage write mismatch");
    if (list.length > 0) {
      const raw = disk.read(list[0].first, 1);
      console.log(raw[0] === data[0] && raw[5] === data[5] ? "Partition offset ok" : "Partition offset wrong");
    }
  }

  // Every data partition is mounted on a path named after it. The volumes on
  // the test disk are exercised, others are only mounted and never written to.
  mountAll() {
    for (const p of this.partitions) {
      if (p.kind !== "data" && p.kind !== "linux") {
        continue;
      }
      const path = "/" + p.name;
      try {
        const volume = vfs.mount(path, p);
        console.log("Mounted", p.name, "as", volume.info.type, "on", path + ", label", volume.info.label);
        const test = FileSystemTests.BY_TYPE[volume.info.type];
        if (test && DiskScan.isTestDisk(p.parent)) {
          FileSystemTests[test](path);
          vfs.unmount(path);
          console.log("Filesystem", volume.info.type, "ok", Math.round(Kernel.ticks()), "ms");
          if (volume.info.type === "fat32") {
            // This volume stays mounted for the demonstration of files in processes.
            vfs.mount(DiskScan.DEMO_PATH, p);
          }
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
      if (DiskScan.isTestDisk(disk)) {
        this.checkDevices(disk, list);
      }
    }
    this.mountAll();
    storage.partitions = this.partitions;
  }
}

export const scan = new DiskScan();
scan.run();
