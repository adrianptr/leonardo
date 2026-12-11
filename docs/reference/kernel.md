# Kernel

`Kernel` is the global object that the native layer installs in the main machine. It is the only way for scripts to reach hardware. Processes do not see it, see [process.md](process.md).

The native side lives in `kernel/native/src/runtime.rs`.

## Functions

### Kernel.ticks()

Returns the milliseconds since the kernel started, as a number with a fraction.

### Kernel.breakpoint()

Triggers a breakpoint exception on purpose. The handler counts it and goes on.

### Kernel.breakpointsHandled()

Returns how many breakpoint exceptions were handled.

### Kernel.halt()

Stops the processor for ever. It never returns.

## Kernel.cpu

What the firmware tables say about the processors. Nothing here starts a core, it only describes the machine.

### Kernel.cpu.info()

Returns an object with `started` (other processors that were brought up, they run their own timer and wait for work), `apic` (true when the interrupt controllers of the board run in place of the legacy controller and timer), `cpus` (processors listed), `enabled` (the ones the firmware allows), `localApic` (address of the local interrupt controllers), `ioApics` and `overrides` (remapped legacy interrupts). Returns null when the firmware gave no tables.

### Kernel.cpu.list()

Returns an array with one object per processor, with `apicId`, `enabled`, `ticks` (ticks of its own timer since it started, above 0 when the processor runs) and `turns` (turns of processes it ran).

## Kernel.memory

### Kernel.memory.stats()

Returns an object with the physical memory and the kernel heap.

| Field | Meaning |
| --- | --- |
| pageSize | Bytes in a page |
| totalPages | Pages the kernel manages |
| freePages | Pages not in use |
| regions | Memory regions reported by the firmware |
| heapBytes | Bytes the kernel heap manages |
| heapFreeBytes | Bytes of the heap never handed out |

For the memory of the script engine itself use the `memory` module, see [mantis-modules.md](mantis-modules.md).

## Kernel.io

Port input and output. Ports are numbers from 0 to 65535, otherwise a `RangeError` is thrown.

| Function | Does |
| --- | --- |
| inb(port) | Reads 8 bits |
| inw(port) | Reads 16 bits |
| inl(port) | Reads 32 bits |
| outb(port, value) | Writes 8 bits |
| outw(port, value) | Writes 16 bits |
| outl(port, value) | Writes 32 bits |

## Kernel.irq

Hardware interrupt lines of the legacy controller, numbered 0 to 15, otherwise a `RangeError` is thrown.

| Function | Does |
| --- | --- |
| enable(irq) | Lets the line interrupt the processor |
| disable(irq) | Masks the line |

## Kernel.msi

Message signaled interrupts, for devices on the PCI bus. A device writes a data word to an address and the processor raises the vector that the word names, on the processor that runs the kernel JavaScript. There are 16 vectors, numbered 0 to 15, and they need the interrupt controllers of the board (otherwise `address()` gives null).

| Function | Does |
| --- | --- |
| address() | The address a device writes to, or null |
| data(index) | The data word of one vector |
| count(index) | How many times the vector was raised |
| wait(index, seen, ms) | Sleeps the processor until the count passes `seen` or `ms` milliseconds go by, returns the count |

`PciDevice.enableMsix(count, first)` fills the table of a device, entry i raises vector first plus i.

## Events

When an interrupt happens the native handler only queues an event. The main loop then calls `Kernel.dispatch(vector, data)` if the system defined it.

- `vector` is the interrupt vector. Hardware lines start at 0x20, so line `n` arrives as `0x20 + n`.
- `data` is a number the handler captured, for example a keyboard scancode.

The queue holds a limited number of events and drops the newest when it is full. An error thrown by `Kernel.dispatch` is printed and the loop goes on.

`kernel/interrupts.js` defines `Kernel.dispatch` with a table of handlers, drivers register with `interrupts.on(irq, handler)`. The keyboard and mouse drivers live in `kernel/input.js` (see [input.md](input.md)).

`Kernel.display.info()` returns `{ width, height }` of the framebuffer, or null when there is none.

## Output and timers

`console.log`, `setTimeout`, `setInterval` and their clear functions are standard globals. Output goes to the serial port and the screen. Timers and promise jobs run in the main loop between events.
