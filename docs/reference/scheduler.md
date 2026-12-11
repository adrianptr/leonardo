# Scheduler

The scheduler is written in JavaScript, in `kernel/scheduler.js`. The kernel only gives it the mechanism, `Kernel.process`, see [process.md](process.md). Changing the policy never needs native code.

## How it works

- Every 5 ms the scheduler lists the processes that are ready.
- They are sorted by priority, highest first, and among equals the one that ran least recently goes first.
- Each one runs for a slice of 20000 instructions.
- A process that spends a whole slice is paused where it is and goes on at its next turn, so busy processes share the processor with the rest. A process that never stops is ended by its `cpuLimit`, which the spawner sets.

## Scheduler object

`globalThis.Scheduler` is available in the main machine.

| Member | Meaning |
| --- | --- |
| Scheduler.spawn(name, source, options) | Same as `Kernel.process.spawn` with the `memoryLimit`, `fuel` and `cpuLimit` options, plus a `priority` option, default 0 |
| Scheduler.setPriority(pid, priority) | Changes the priority, higher runs first |
| Scheduler.round() | Runs one round now. Returns how many processes ran |
| Scheduler.stats(pid) | Returns `{ runs, last, priority }` |
| Scheduler.slice | The instruction budget of one slice |

## Boot demo

After the boot script the scheduler starts two processes that exchange messages, a long computation that takes ten turns, a runaway loop that is ended by its cpu limit, and a process that sleeps on a timer. It then prints `Scheduler OK` and `Leonardo ready`.
