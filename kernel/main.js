// The entry point of the kernel. It loads the parts of the system in order,
// then the demonstrations and checks that the smoke test relies on.

import "./boot.js";
import "./input.js";
import { scan } from "./disks.js";
import "./tests/filesystems.js";
import "./tests/scheduler.js";
import "./tests/process-files.js";
import "./tests/process-modules.js";
import "./tests/swap.js";

scan.run();
