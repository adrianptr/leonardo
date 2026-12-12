// The rest of the system, loaded from the system partition once it is mounted.
// It adds the file system drivers, the scheduler and the demonstrations and
// checks that the smoke test relies on, and loads the layouts that are installed.

import "./filesystems-extra.js";
import { layouts } from "./input.js";
import { vfs } from "./vfs.js";
import { Utf8 } from "./bytes.js";
import "./tests/filesystems.js";
import "./tests/storage-devices.js";
import "./tests/scheduler.js";
import "./tests/process-files.js";
import "./tests/process-modules.js";
import "./tests/swap.js";
import "./tests/layouts.js";

const LAYOUTS = "/system/layouts";

// Every file of the layouts folder is a layout pack.
if (vfs.exists(LAYOUTS)) {
  for (const entry of vfs.list(LAYOUTS)) {
    if (entry.type === "file" && entry.name.endsWith(".json")) {
      try {
        layouts.load(Utf8.decode(vfs.readFile(LAYOUTS + "/" + entry.name)));
      } catch (e) {
        console.log("Layout failed", entry.name, e.message || e);
      }
    }
  }
}

console.log("System start up ok");
