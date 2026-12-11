// Checks the NVMe and AHCI drivers on spare test disks. Each one has the
// marker in its first sector and no partitions, the test writes a pattern
// further in, reads it back from the device itself and checks the marker.

import { scan } from "../disks.js";
import { Bytes } from "../bytes.js";
import { DiskTests } from "./filesystems.js";

class DeviceTests {
  static SECTORS = 16;
  static AT = 16;

  static disk(disk, list) {
    const raw = disk.device;
    if (list.length > 0 || (raw.kind !== "nvme" && raw.kind !== "ahci") || !DiskTests.isTestDisk(disk)) {
      return;
    }
    const data = new Uint8Array(DeviceTests.SECTORS * 512);
    for (let i = 0; i < data.length; i++) {
      data[i] = (i * 13 + 5 + raw.sectors) & 0xff;
    }
    // The raw device is used so the cache cannot hide a driver that fails.
    raw.write(DeviceTests.AT, data);
    const same = Bytes.equal(raw.read(DeviceTests.AT, DeviceTests.SECTORS), data);
    const marker = raw.read(0, 1);
    const kept = marker[0] === "L".charCodeAt(0) && marker[12] === "T".charCodeAt(0);
    if (!same || !kept) {
      console.log("Storage", raw.kind, "failed", same, kept);
      return;
    }
    const mode = raw.interrupts ? "msi " + Kernel.msi.count(raw.vector) : "polling";
    console.log("Storage", raw.kind, "ok", raw.name, raw.sectors, "sectors", mode);
  }
}

scan.onDisk.push(DeviceTests.disk);
