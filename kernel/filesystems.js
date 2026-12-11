// Registers the file system drivers, in the order they are tried when a device is mounted.

import { ExFatDriver } from "./exfat.js";
import { ExtDriver } from "./ext.js";
import { FatDriver } from "./fat.js";
import { NtfsDriver } from "./ntfs.js";
import { vfs } from "./vfs.js";

// exFAT and FAT32 are told apart by their signatures, so the order does not matter between them.
export const DRIVERS = [FatDriver, ExFatDriver, ExtDriver, NtfsDriver];

for (const Driver of DRIVERS) {
  vfs.register(new Driver());
}
