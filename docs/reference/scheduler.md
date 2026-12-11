# Scheduler

The scheduler is written in JavaScript, in `kernel/scheduler.js`. The kernel only gives it the mechanism, `Kernel.process`, see [process.md](process.md). Changing the policy never needs native code.

## How it works

- Every 5 ms the scheduler lists the processes that are ready.
- They are sorted by priority, highest first, and among equals the one that ran least recently goes first.
- Each one runs for a slice of 4 milliseconds.
- When the slice is over the timer interrupts the process wherever it is, even in the middle of a built in function, and it goes on at its next turn. Busy processes share the processor with the rest, and a process that never stops is ended by its `cpuLimit`, which the spawner sets.

## The scheduler object

`scheduler` is exported by `kernel/scheduler.js` (`import { scheduler } from "./scheduler.js"`), an instance of the class `ProcessScheduler`. `startScheduler()` starts the rounds and the demonstration lives in `kernel/tests/scheduler.js`.

| Member | Meaning |
| --- | --- |
| scheduler.spawn(name, source, options) | Same as `Kernel.process.spawn` with the `memoryLimit`, `slice` and `cpuLimit` options, plus a `priority` option, default 0 |
| scheduler.setPriority(pid, priority) | Changes the priority, higher runs first |
| scheduler.round() | Runs one round now, as many processes at the same time as there are processors. Returns how many processes ran |
| scheduler.stats(pid) | Returns `{ runs, last, priority }` |
| scheduler.slice | The length of one slice in milliseconds |

## Boot demo

After the boot script the scheduler starts two processes that exchange messages, a long computation that takes many turns, a runaway loop that is ended by its cpu limit, a process that sits in one long regular expression while another keeps beating, and a process that sleeps on a timer. It then prints `Scheduler OK` and `Leonardo ready`.
