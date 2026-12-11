// The Leonardo boot script. It runs inside Mantis as soon as the kernel is up.

console.log("Hello from JavaScript");
const machine = Kernel.cpu.info();
console.log(machine ? "Processors " + machine.enabled + " of " + machine.cpus : "No processor tables");
console.log("Other processors started", machine ? machine.started : 0);
console.log("Interrupt controller", machine && machine.apic ? "apic" : "legacy");

// Errors carry stack traces once the debug module is loaded.
Mantis.require("debug");
function traceDemo() {
  return new Error("trace check").stack;
}
console.log(traceDemo());

// Hardware events reach the system through Kernel.dispatch(vector, data).
// Drivers register their handlers in this table, keyed by interrupt line.
class InterruptTable {
  constructor() {
    this.handlers = new Map();
  }

  // Calls handler(data) for every interrupt of the line and enables the line.
  on(irq, handler) {
    this.handlers.set(0x20 + irq, handler);
    Kernel.irq.enable(irq);
  }

  dispatch(vector, data) {
    const handler = this.handlers.get(vector);
    if (handler) {
      handler(data);
    }
  }
}

const interrupts = new InterruptTable();
Kernel.dispatch = (vector, data) => interrupts.dispatch(vector, data);
globalThis.Interrupts = interrupts;

// Interrupts and the exception table work.
const before = Kernel.breakpointsHandled();
Kernel.breakpoint();
console.log("Breakpoints handled", Kernel.breakpointsHandled() - before);

// Physical memory is managed by the kernel, scripts can look at the counters.
const memory = Kernel.memory.stats();
console.log("Memory", Math.round((memory.freePages * memory.pageSize) / 1048576), "MiB free of",
  Math.round((memory.totalPages * memory.pageSize) / 1048576), "MiB");

// Timers follow the hardware tick.
const started = Kernel.ticks();
let count = 0;
const id = setInterval(() => {
  count++;
  console.log("Tick", count, "after", Math.round(Kernel.ticks() - started), "ms");
  if (count === 3) {
    clearInterval(id);
    setTimeout(() => {
      console.log("Timers OK");
    }, 50);
  }
}, 100);

async function main() {
  await null;
  console.log("The job queue works");
}

main();
