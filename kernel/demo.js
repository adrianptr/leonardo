// A demonstration of the scheduler, run at boot so the smoke test can check it.

import { scheduler, startScheduler } from "./scheduler.js";

startScheduler();

// Demonstration, two processes talk, a long computation and a runaway loop
// share the processor with them, and one process finishes after a timer.
const pong = scheduler.spawn("pong", `
  process.onmessage = (from, m) => {
    console.log("pong got", m.n);
    if (m.n >= 7) { process.exit(0); return; }
    process.send(from, { n: m.n + 1 });
  };
`);
const ping = scheduler.spawn("ping", `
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
const worker = scheduler.spawn("worker", `
  let total = 0;
  for (let i = 0; i < 400000; i++) total += i;
  console.log("worker total", total);
`);
const spinner = scheduler.spawn("spinner", "while (true) {}", { cpuLimit: 40 });
// One long call that never goes back to the script, and a process that keeps
// its heart beating meanwhile. The beats show that the timer interrupts it.
const deep = scheduler.spawn("deep", `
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
const overflow = scheduler.spawn("overflow", "process.onmessage = () => process.overflowStack();");
Kernel.process.send(overflow, "go");
// Tries an instruction that only the kernel may run, ring 3 stops it.
const intruder = scheduler.spawn("intruder", "process.onmessage = () => process.breakIn();");
Kernel.process.send(intruder, "go");
// Tries to read memory of the kernel, which ring 3 cannot see.
const snoop = scheduler.spawn("snoop", "process.onmessage = () => process.peekKernel();");
Kernel.process.send(snoop, "go");
scheduler.spawn("native", `
  try { /(a+)+$/.test("a".repeat(17) + "b"); } catch (e) { console.log("native call gave up"); }
  console.log("native call done");
`);
scheduler.spawn("heartbeat", `
  let beats = 0;
  const id = setInterval(() => {
    beats++;
    console.log("beat", beats);
    if (beats === 6) { clearInterval(id); }
  }, 10);
`);
scheduler.spawn("sleeper", `setTimeout(() => console.log("sleeper woke up"), 60);`);

// Processes that come and go must give all their memory back to the machine.
// The first round warms up tables that the kernel keeps, only the later ones count.
let before = 0;
for (let i = 0; i < 11; i++) {
  if (i === 1) before = Kernel.memory.stats().freePages;
  const temp = scheduler.spawn("temp", "const data = []; for (let i = 0; i < 2000; i++) data.push('x' + i); process.onmessage = () => {};");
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
    console.log("Worker used", done.cpu, "ms in", scheduler.stats(worker).runs, "turns");
    console.log("Deepest stack", Kernel.process.stackUsed(deep), "bytes");
    const ticking = Kernel.cpu.list().filter((c) => c.ticks > 0).length;
    console.log("Cores ticking", ticking);
    console.log("Cores that ran processes", Kernel.cpu.list().filter((c) => c.turns > 0).length);
    console.log("Scheduler OK");
    console.log("Leonardo ready");
  }
}, 20);

// A process that may use only one folder, it writes, reads and lists files and
// is refused outside the folder.
scheduler.spawn("files", `
  (async () => {
    await fs.mkdir("/data/proc");
    await fs.writeFile("/data/proc/note.txt", "hello from a process");
    await fs.writeFile("/data/proc/bytes.bin", new Uint8Array([1, 2, 3, 250]));
    const text = await fs.readTextFile("/data/proc/note.txt");
    const bytes = await fs.readFile("/data/proc/bytes.bin");
    const names = (await fs.list("/data/proc")).map((e) => e.name).sort().join(",");
    const info = await fs.stat("/data/proc/note.txt");
    if (text === "hello from a process" && bytes.length === 4 && bytes[3] === 250 && info.size === 20) {
      console.log("Process files ok", names);
    } else {
      console.log("Process files wrong", text, bytes, names, info);
    }
    try {
      await fs.readFile("/data/other.txt");
      console.log("Process file access allowed");
    } catch (e) {
      console.log("Process file access denied");
    }
  })().catch((e) => console.log("Process files failed", e.message));
`, { fs: { read: ["/data/proc"], write: ["/data/proc"] } });
