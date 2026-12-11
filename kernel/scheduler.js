// The scheduler decides which process runs next and for how long.
// The kernel only provides the mechanism, Kernel.process, and every policy
// choice lives here so it can change without touching native code.

// A process runs for at most this many milliseconds each time, then the
// timer takes the processor from it wherever it is, even inside a native call.
const SLICE = 4;
const TICK = 5;

class ProcessScheduler {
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
    return pid;
  }

  setPriority(pid, priority) {
    this.#statsOf(pid).priority = priority;
  }

  // One round, highest priority first and the least recently run first among equals.
  round() {
    const ready = Kernel.process.list().filter((p) => p.state === "ready");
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

const Scheduler = new ProcessScheduler(SLICE);
globalThis.Scheduler = Scheduler;

setInterval(() => Scheduler.round(), TICK);

// Demonstration, two processes talk, a long computation and a runaway loop
// share the processor with them, and one process finishes after a timer.
const pong = Scheduler.spawn("pong", `
  process.onmessage = (from, m) => {
    console.log("pong got", m.n);
    if (m.n >= 7) { process.exit(0); return; }
    process.send(from, { n: m.n + 1 });
  };
`);
const ping = Scheduler.spawn("ping", `
  let count = 0;
  let peer = 0;
  process.onmessage = (from, m) => {
    count++;
    if (m.peer) peer = m.peer;
    if (count >= 4) { console.log("ping done after", count, "messages"); process.exit(0); return; }
    process.send(peer, { n: m.n + 1 });
  };
`);
Kernel.process.send(ping, { n: 0, peer: pong });
// Both of these are interrupted at the end of every slice and go on at the next one.
const worker = Scheduler.spawn("worker", `
  let total = 0;
  for (let i = 0; i < 400000; i++) total += i;
  console.log("worker total", total);
`);
const spinner = Scheduler.spawn("spinner", "while (true) {}", { cpuLimit: 40 });
// One long call that never goes back to the script, and a process that keeps
// its heart beating meanwhile. The beats show that the timer interrupts it.
const deep = Scheduler.spawn("deep", `
  function f(n) { return n === 0 ? 0 : [1].map(() => f(n - 1))[0] + 1; }
  let depth = 0;
  try { depth = f(10000); } catch (e) { depth = String(e.message); }
  const nested = JSON.parse("[".repeat(190) + "]".repeat(190));
  JSON.stringify(nested);
  const re = new RegExp("(".repeat(150) + "a" + ")".repeat(150));
  re.test("a");
  console.log("deep done", depth);
  process.onmessage = () => {};
`);
// Runs off the end of its stack, the guard page stops it and nothing else.
const overflow = Scheduler.spawn("overflow", "process.onmessage = () => process.overflowStack();");
Kernel.process.send(overflow, "go");
// Tries an instruction that only the kernel may run, ring 3 stops it.
const intruder = Scheduler.spawn("intruder", "process.onmessage = () => process.breakIn();");
Kernel.process.send(intruder, "go");
// Tries to read memory of the kernel, which ring 3 cannot see.
const snoop = Scheduler.spawn("snoop", "process.onmessage = () => process.peekKernel();");
Kernel.process.send(snoop, "go");
Scheduler.spawn("native", `
  try { /(a+)+$/.test("a".repeat(17) + "b"); } catch (e) { console.log("native call gave up"); }
  console.log("native call done");
`);
Scheduler.spawn("heartbeat", `
  let beats = 0;
  const id = setInterval(() => {
    beats++;
    console.log("beat", beats);
    if (beats === 6) { clearInterval(id); }
  }, 10);
`);
Scheduler.spawn("sleeper", `setTimeout(() => console.log("sleeper woke up"), 60);`);

// Processes that come and go must give all their memory back to the machine.
// The first round warms up tables that the kernel keeps, only the later ones count.
let before = 0;
for (let i = 0; i < 11; i++) {
  if (i === 1) before = Kernel.memory.stats().freePages;
  const temp = Scheduler.spawn("temp", "const data = []; for (let i = 0; i < 2000; i++) data.push('x' + i); process.onmessage = () => {};");
  Kernel.process.kill(temp);
}
const after = Kernel.memory.stats().freePages;
console.log("Memory returned", after === before ? "all" : "not all, " + (before - after) + " pages missing");

const wait = setInterval(() => {
  const live = Kernel.process.list().filter((p) => p.state === "ready" || p.state === "waiting");
  if (live.length === 0 || Kernel.ticks() > 2000) {
    clearInterval(wait);
    const spun = Kernel.process.list().find((p) => p.pid === spinner);
    const done = Kernel.process.list().find((p) => p.pid === worker);
    console.log("Runaway process", spun.state === "crashed" ? "stopped" : "still " + spun.state);
    console.log("Worker used", done.cpu, "ms in", Scheduler.stats(worker).runs, "turns");
    console.log("Deepest stack", Kernel.process.stackUsed(deep), "bytes");
    const ticking = Kernel.cpu.list().filter((c) => c.ticks > 0).length;
    console.log("Cores ticking", ticking);
    console.log("Cores that ran processes", Kernel.cpu.list().filter((c) => c.turns > 0).length);
    console.log("Scheduler OK");
    console.log("Leonardo ready");
  }
}, 20);
