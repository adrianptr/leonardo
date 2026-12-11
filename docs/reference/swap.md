# Swap

An idle process can leave its memory on the swap partition and get it back when it has work, so memory goes to the processes that run. The whole memory of a process moves at once, there is no paging on faults. The code is in `kernel/swap.js`, the mechanism is `Kernel.process.swapKinds` and the calls after it, see [process.md](process.md).

## The swap area

`SwapSpace` divides a partition into slots of one page (4096 bytes). The first partition of the Leonardo swap type found by the disk scan becomes the swap area, which is empty at every boot. Without such a partition `swap.available` is false and nothing is swapped.

## The manager

`swap` is an instance of `SwapManager`, exported by `kernel/swap.js`.

| Member | Meaning |
| --- | --- |
| swap.available | True when a swap area is attached |
| swap.out(pid) | Writes the data pages of the process to the area and gives its memory back, false when it cannot be swapped or the area is full |
| swap.in(pid) | Takes memory again and reads the pages back, false when the machine has no memory for it |
| swap.reclaim(wanted) | Swaps out idle and waiting processes, the biggest first, until `wanted` pages are free |
| swap.sweep() | Forgets what ended processes left in the area |
| swap.pagesOut, swap.pagesIn | Pages written and read since boot |

Pages that are all zero and stack pages that were never touched are not written, a new process of 257 pages needs about 65 slots.

## Policy

`startScheduler()` looks at memory every 100 ms and, when less than a tenth of the pages are free, reclaims until a fifth is free. Only processes that are idle or waiting for a timer are chosen. The scheduler brings a swapped process back before it runs, and when there is no memory for it the process waits for a later round.

## Limits

- A busy process is never swapped, because its memory may be in use by a turn that was cut short in the middle of a native function.
- The swap area is not kept across boots and is not encrypted.
- Memory of processes is swapped as a whole, so a big idle process pays its full cost when it wakes up.
