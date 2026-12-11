// Finds the disks and their partitions at boot and reports them. A disk that
// starts with the test marker is the one the smoke test attaches, only that
// one is written to.

const found = Storage.probe();
console.log("Storage disks", found);
const partitions = [];
for (const disk of Storage.devices) {
  console.log("Storage", disk.name, disk.sectors, "sectors of", disk.sectorSize, "bytes");
  const list = Partitions.scan(disk);
  for (const p of list) {
    partitions.push(p);
    console.log("Partition", p.name, p.kind, p.label, p.sectors, "sectors from", p.first);
  }
  const first = Storage.read(disk, 0, 1);
  const marker = "LEONARDO-TEST";
  let same = true;
  for (let i = 0; i < marker.length; i++) {
    if (first[i] !== marker.charCodeAt(i)) {
      same = false;
    }
  }
  if (same) {
    console.log("Storage read ok");
    const data = new Uint8Array(1024);
    for (let i = 0; i < data.length; i++) {
      data[i] = (i * 7 + 3) & 0xff;
    }
    // Sector 2 is inside the table, so the test writes to the first partition.
    const target = list.length > 0 ? list[0] : disk;
    Storage.write(target, 0, data);
    const back = Storage.read(target, 0, 2);
    let equal = back.length === data.length;
    for (let i = 0; i < data.length && equal; i++) {
      equal = back[i] === data[i];
    }
    console.log(equal ? "Storage write ok" : "Storage write mismatch");
    if (list.length > 0) {
      const raw = Storage.read(disk, list[0].first, 1);
      console.log(raw[0] === data[0] && raw[5] === data[5] ? "Partition offset ok" : "Partition offset wrong");
    }
  }
}
Storage.partitions = partitions;

// Mounts the first data partition and exercises the file system on the test
// disk. Real disks are only mounted, never written to.
function same(a, b) {
  if (a.length !== b.length) {
    return false;
  }
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) {
      return false;
    }
  }
  return true;
}

function pattern(length, seed) {
  const data = new Uint8Array(length);
  for (let i = 0; i < length; i++) {
    data[i] = (i * 31 + seed) & 0xff;
  }
  return data;
}

function exercise(path) {
  Vfs.writeFile(path + "/hello.txt", "Hello Leonardo");
  if (Vfs.decode(Vfs.readFile(path + "/hello.txt")) !== "Hello Leonardo") {
    throw new Error("small file mismatch");
  }
  Vfs.mkdir(path + "/Documents");
  const big = pattern(70000, 5);
  const name = path + "/Documents/A long file name for testing.txt";
  Vfs.writeFile(name, big);
  if (!same(Vfs.readFile(name), big)) {
    throw new Error("large file mismatch");
  }
  // Overwrite with something smaller, then rename and remove.
  const small = pattern(900, 9);
  Vfs.writeFile(name, small);
  if (!same(Vfs.readFile(name), small)) {
    throw new Error("overwrite mismatch");
  }
  Vfs.writeFile(path + "/temp.bin", pattern(5000, 1));
  Vfs.rename(path + "/temp.bin", path + "/Documents/moved.bin");
  if (Vfs.exists(path + "/temp.bin") || !Vfs.exists(path + "/documents/MOVED.BIN")) {
    throw new Error("rename failed");
  }
  Vfs.remove(path + "/Documents/moved.bin");
  for (let i = 0; i < 40; i++) {
    Vfs.writeFile(path + "/Documents/file number " + i + ".txt", "entry " + i);
  }
  const names = Vfs.list(path + "/Documents").map((e) => e.name);
  if (names.length !== 41 || !names.includes("file number 39.txt")) {
    throw new Error("directory listing wrong, " + names.length);
  }
  for (let i = 0; i < 40; i++) {
    Vfs.remove(path + "/Documents/file number " + i + ".txt");
  }
  let refused = false;
  try {
    Vfs.remove(path + "/Documents");
  } catch (e) {
    refused = true;
  }
  if (!refused) {
    throw new Error("a folder with files was removed");
  }
}

// The ext partition of the test disk was filled by the host, the driver reads it.
function checkExt(path) {
  const hello = Vfs.decode(Vfs.readFile(path + "/hello.txt"));
  if (hello !== "Hello from ext4\n") {
    throw new Error("hello.txt reads " + hello);
  }
  const big = Vfs.readFile(path + "/big.bin");
  if (big.length !== 300000 || !same(big, pattern(300000, 7))) {
    throw new Error("big.bin is wrong");
  }
  if (Vfs.readFile(path + "/empty.txt").length !== 0) {
    throw new Error("empty.txt is not empty");
  }
  if (Vfs.decode(Vfs.readFile(path + "/docs/link.txt")) !== hello) {
    throw new Error("the symbolic link does not lead to hello.txt");
  }
  const nested = Vfs.readFile(path + "/docs/long name with spaces.txt");
  if (Vfs.decode(nested) !== "nested\n") {
    throw new Error("the nested file is wrong");
  }
  const many = Vfs.list(path + "/many");
  if (many.length !== 600) {
    throw new Error("the big folder lists " + many.length + " entries");
  }
  if (Vfs.decode(Vfs.readFile(path + "/many/f599.txt")) !== "599\n") {
    throw new Error("a file of the big folder is wrong");
  }
  let refused = false;
  try {
    Vfs.writeFile(path + "/new.txt", "x");
  } catch (e) {
    refused = true;
  }
  if (!refused) {
    throw new Error("the read only volume accepted a write");
  }
}

// Every data partition is mounted on a path named after it. The volumes on
// the test disk are exercised, others are only mounted and never written to.
function checkNtfs(path) {
  if (Vfs.decode(Vfs.readFile(path + "/hello.txt")) !== "Hello from NTFS\n") {
    throw new Error("hello.txt is wrong");
  }
  if (!same(Vfs.readFile(path + "/big.bin"), pattern(300000, 7))) {
    throw new Error("big.bin is wrong");
  }
  if (Vfs.decode(Vfs.readFile(path + "/Long Name With Spaces.txt")) !== "long\n") {
    throw new Error("the long name file is wrong");
  }
  const names = Vfs.list(path).map((e) => e.name);
  for (const wanted of ["$MFT", "hello.txt", "f79.txt"]) {
    if (!names.includes(wanted)) {
      throw new Error("the root folder does not list " + wanted);
    }
  }
  if (Vfs.decode(Vfs.readFile(path + "/F79.TXT")) !== "79\n") {
    throw new Error("a file of the big folder is wrong");
  }
  const stat = Vfs.stat(path + "/big.bin");
  if (stat.size !== 300000 || stat.type !== "file") {
    throw new Error("stat is wrong");
  }
}

const tests = { fat32: exercise, exfat: exercise, ext4: checkExt, ntfs: checkNtfs };

for (const p of partitions) {
  if (p.kind !== "data" && p.kind !== "linux") {
    continue;
  }
  const path = "/" + p.name;
  try {
    const volume = Vfs.mount(path, p);
    console.log("Mounted", p.name, "as", volume.info.type, "on", path + ", label", volume.info.label);
    const marker = Storage.read(p.parent, 0, 1);
    if (marker[0] === 0x4c && marker[1] === 0x45 && tests[volume.info.type]) {
      tests[volume.info.type](path);
      Vfs.unmount(path);
      console.log("Filesystem", volume.info.type, "ok", Math.round(Kernel.ticks()), "ms");
    }
  } catch (e) {
    console.log("Filesystem failed", p.name, e.message || e);
  }
}
