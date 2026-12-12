// Registers the file system drivers the boot image carries, just enough to
// read the system partition. The others are added by filesystems-extra.js once
// the system partition is mounted.

import { ExtDriver } from "./ext.js";
import { vfs } from "./vfs.js";

vfs.register(new ExtDriver());
