// The scheduler decides which process runs next and for how long.
// The kernel only provides the mechanism, Kernel.process, and every policy
// choice lives here so it can change without touching native code.

import { interrupts } from "./interrupts.js";
import { Path } from "./vfs.js";
import { ModuleLoader } from "./modules.js";
import { files, installServices } from "./services.js";
import { swap } from "./swap.js";

installServices(interrupts);

// A process runs for at most this many milliseconds each time, then the
// timer takes the processor from it wherever it is, even inside a native call.
const SLICE = 4;
const TICK = 5;

export class ProcessScheduler {
  #stats = new Map();

  constructor(slice) {
    this.slice = slice;
  }

  #statsOf(pid) {
    let s = this.#stats.get(pid);
    if (!s) {
      s = { runs: 0, last: 0, priority: 0 };
      this.#stats.set(pid, s);
    }
    return s;
  }

  spawn(name, source, options = {}) {
    const pid = Kernel.process.spawn(name, source, options);
    this.#statsOf(pid).priority = options.priority || 0;
    if (options.fs) {
      files.grant(pid, options.fs);
    }
    return pid;
  }

  // Starts a program made of ES modules, entry is the path of the first file
  // and the others are found through its imports.
  spawnModule(name, entry, options = {}) {
    return this.spawn(name, ModuleLoader.pack(Path.join(Path.split(entry))), options);
  }

  setPriority(pid, priority) {
    this.#statsOf(pid).priority = priority;
  }

  // One round, highest priority first and the least recently run first among equals.
  round() {
    const ready = Kernel.process
      .list()
      .filter((p) => p.state === "ready")
      // A process that is out on the swap area comes back first, or waits for memory.
      .filter((p) => !p.swapped || swap.in(p.pid));
    ready.sort((a, b) => {
      const x = this.#statsOf(a.pid);
      const y = this.#statsOf(b.pid);
      return y.priority - x.priority || x.last - y.last;
    });
    // One process per processor at the same time, in groups the size of the machine.
    const info = Kernel.cpu.info();
    const width = info ? info.started + 1 : 1;
    for (let i = 0; i < ready.length; i += width) {
      const group = ready.slice(i, i + width);
      for (const p of group) {
        const s = this.#statsOf(p.pid);
        s.runs++;
        s.last = Kernel.ticks();
      }
      const results = Kernel.process.runAll(group.map((p) => p.pid + ":" + this.slice).join(","));
      results.forEach((result, k) => {
        if (result && result.state === "crashed") {
          console.log("Process", group[k].pid, group[k].name, "crashed,", result.error);
        }
      });
    }
    return ready.length;
  }

  stats(pid) {
    return this.#statsOf(pid);
  }
}

export const scheduler = new ProcessScheduler(SLICE);

// Memory is reclaimed from idle processes when less than this part of it is
// free, until this part is free again.
const LOW_WATER = 0.1;
const HIGH_WATER = 0.2;
const BALANCE = 100;

// Starts the rounds, one every few milliseconds, and the balance of memory.
export function startScheduler() {
  setInterval(() => scheduler.round(), TICK);
  setInterval(() => {
    if (!swap.available) {
      return;
    }
    swap.sweep();
    const memory = Kernel.memory.stats();
    if (memory.freePages < memory.totalPages * LOW_WATER) {
      swap.reclaim(Math.floor(memory.totalPages * HIGH_WATER));
    }
  }, BALANCE);
}
