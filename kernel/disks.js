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
