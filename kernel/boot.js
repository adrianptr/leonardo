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
// Drivers register themselves in this table, keyed by interrupt vector.
const handlers = new Map();
Kernel.dispatch = (vector, data) => {
  const handler = handlers.get(vector);
  if (handler) {
    handler(data);
  }
};

function onInterrupt(irq, handler) {
  handlers.set(0x20 + irq, handler);
  Kernel.irq.enable(irq);
}

// A small keyboard driver for the PS/2 controller, scancode set 1.
const keymap = "\0\x1b1234567890-=\b\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const typed = [];
onInterrupt(1, (scancode) => {
  if (scancode & 0x80) {
    return;
  }
  const key = keymap[scancode];
  if (key && key !== "\0") {
    typed.push(key);
    console.log("key", JSON.stringify(key));
  }
});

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
