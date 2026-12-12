// The entry point of the kernel, the only part the boot image has to run. It
// starts the drivers that read disks, mounts the system partition on the root
// and hands over to the rest of the system, which lives on that partition.

import "./boot.js";
import { input, layouts } from "./input.js";
import { scan } from "./disks.js";
import "./modules.js";

// The one keyboard layout the boot image carries, the others come from the system partition.
for (const name of Kernel.resources()) {
  if (name.startsWith("system/layouts/")) {
    layouts.load(Kernel.resource(name));
  }
}
input.useLayout(layouts.fallback);

if (scan.discover()) {
  try {
    await import("/kernel/startup.js");
  } catch (e) {
    console.log("Start up failed", e.message || e);
  }
} else {
  console.log("The system partition was not found, only the boot image runs");
}
scan.complete();
