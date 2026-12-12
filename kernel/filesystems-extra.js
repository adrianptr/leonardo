// Registers the file system drivers that are not needed to start, in the order
// they are tried when a device is mounted. exFAT and FAT are told apart by
// their signatures, so the order does not matter between them.

import { ExFatDriver } from "./exfat.js";
import { FatDriver } from "./fat.js";
import { NtfsDriver } from "./ntfs.js";
import { vfs } from "./vfs.js";

export const DRIVERS = [FatDriver, ExFatDriver, NtfsDriver];

for (const Driver of DRIVERS) {
  vfs.register(new Driver());
}
