// The entry point of the kernel. It loads the parts of the system in order,
// then the demonstrations and checks that the smoke test relies on.

import "./boot.js";
import { input, layouts } from "./input.js";
import { scan } from "./disks.js";
import "./tests/filesystems.js";
import "./tests/storage-devices.js";
import "./tests/scheduler.js";
import "./tests/process-files.js";
import "./tests/process-modules.js";
import "./tests/swap.js";
import "./tests/layouts.js";

// The keyboard layouts that come with the system, more can be installed later.
for (const name of Kernel.resources()) {
  if (name.startsWith("system/layouts/")) {
    layouts.load(Kernel.resource(name));
  }
}
input.useLayout(layouts.fallback);

scan.run();
