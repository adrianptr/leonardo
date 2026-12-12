// Demonstration of swapping. An idle process leaves its memory on the swap
// partition, the memory goes back to the machine, and a message brings the
// process back with its data intact.

import { scan } from "../disks.js";
import { scheduler } from "../scheduler.js";
import { swap } from "../swap.js";

const SOURCE = `
  const data = [];
  for (let i = 0; i < 20000; i++) data.push("item " + i);
  let sum = 0;
  for (const text of data) sum += text.length;
  process.onmessage = (from, m) => console.log("Swap process answered", sum, data.length, m.n);
`;

scan.onDone.push(() => {
  if (!swap.available) {
    console.log("Swap area missing");
    return;
  }
  const pid = scheduler.spawn("swapper", SOURCE);
  // The kernel heap may take pages while the process is written out, they count as not freed.
  const used = () => {
    const stats = Kernel.memory.stats();
    return stats.freePages + Math.floor(stats.heapBytes / stats.pageSize);
  };
  const before = used();
  const info = () => Kernel.process.list().find((p) => p.pid === pid);
  const pages = info().pages;
  if (!swap.out(pid)) {
    console.log("Swap out failed");
    return;
  }
  const freed = used() - before;
  console.log(info().swapped && freed > 0 ? "Swap out ok" : "Swap out wrong", "pages", pages, "freed", freed, "written", swap.pagesOut);
  // The message makes the process ready, the scheduler brings it back and runs it.
  Kernel.process.send(pid, { n: 7 });
  const wait = setInterval(() => {
    if (!info().swapped) {
      clearInterval(wait);
      console.log("Swap in ok", "read", swap.pagesIn, "free slots", swap.space.free);
    }
  }, 20);
});
