// The scheduler decides which process runs next and for how long.
// The kernel only provides the mechanism, Kernel.process, and every policy
// choice lives here so it can change without touching native code.

const SLICE = 20000;
const TICK = 5;

const stats = new Map();

function statsOf(pid) {
  let s = stats.get(pid);
  if (!s) {
    s = { runs: 0, last: 0, priority: 0 };
    stats.set(pid, s);
  }
  return s;
}

const Scheduler = {
  slice: SLICE,

  spawn(name, source, options = {}) {
    const pid = Kernel.process.spawn(name, source, options);
    statsOf(pid).priority = options.priority || 0;
    return pid;
  },

  setPriority(pid, priority) {
    statsOf(pid).priority = priority;
  },

  // One round, highest priority first and the least recently run first among equals.
  round() {
    const ready = Kernel.process.list().filter((p) => p.state === "ready");
    ready.sort((a, b) => {
      const x = statsOf(a.pid);
      const y = statsOf(b.pid);
      return y.priority - x.priority || x.last - y.last;
    });
    for (const p of ready) {
      const s = statsOf(p.pid);
      s.runs++;
      s.last = Kernel.ticks();
      const result = Kernel.process.run(p.pid, SLICE);
      if (result.state === "crashed") {
        console.log("Process", p.pid, p.name, "crashed,", result.error);
      }
    }
    return ready.length;
  },

  stats(pid) {
    return statsOf(pid);
  },
};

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
// Both of these are paused at the end of every slice and go on at the next one.
const worker = Scheduler.spawn("worker", `
  let total = 0;
  for (let i = 0; i < 200000; i++) total += i;
  console.log("worker total", total);
`);
const spinner = Scheduler.spawn("spinner", "while (true) {}", { cpuLimit: 300000 });
Scheduler.spawn("sleeper", `setTimeout(() => console.log("sleeper woke up"), 60);`);

const wait = setInterval(() => {
  const live = Kernel.process.list().filter((p) => p.state === "ready" || p.state === "waiting");
  if (live.length === 0 || Kernel.ticks() > 2000) {
    clearInterval(wait);
    const spun = Kernel.process.list().find((p) => p.pid === spinner);
    const done = Kernel.process.list().find((p) => p.pid === worker);
    console.log("Runaway process", spun.state === "crashed" ? "stopped" : "still " + spun.state);
    console.log("Worker used", done.cpu, "instructions in", Scheduler.stats(worker).runs, "turns");
    console.log("Scheduler OK");
    console.log("Leonardo ready");
  }
}, 20);
