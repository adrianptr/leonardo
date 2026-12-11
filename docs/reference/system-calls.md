# System Calls

Process code runs in ring 3. It reaches the kernel only with `int 0x80`. Scripts never make these calls, the engine does on their behalf, for example when `console.log` or `process.send` runs. This page is for people working on the native layer.

## Convention

The call number goes in rax, up to three arguments in rdi, rsi and rdx, and the result comes back in rax. All other registers are kept. The vector is `syscall::VECTOR` (0x80). The kernel side is `process::syscall`, and it always works on the process that made the call, so a process cannot read the mail or the script of another one.

Pointers in the arguments must lie in memory the process owns (its stack or its heap). The kernel checks this before it touches them and the call fails with all ones when the check does not hold. Data is copied in and out, the kernel never keeps a pointer into a process.

## Calls

| Name | Number | Arguments | Result |
| --- | --- | --- | --- |
| PRINT | 1 | address, length | 0 |
| SEND | 2 | target, address, length | 0, or 1 no such process, 2 ended, 3 mailbox full, 4 message too long (8 MiB). Target 0 is the kernel |
| MAIL_COUNT | 3 | none | messages waiting |
| MAIL_PEEK | 4 | none | sender in the high half and text length in the low half, or all ones |
| MAIL_TAKE | 5 | address, length | 0, copies the oldest message |
| EXIT | 6 | take | with 0 asks for the end, with 1 returns and clears the request |
| REPORT | 7 | address of a `Wire` | 0 |
| SOURCE_LENGTH | 8 | none | length plus one of the script of the turn, 0 for none |
| SOURCE_TAKE | 9 | address, length | 0, copies the script |
| CLOCK | 10 | none | wall clock in milliseconds, as float bits |
| MONOTONIC | 11 | none | milliseconds since the kernel started, as float bits |
| GROW | 12 | bytes | where the new heap memory starts, or 0 |
| INFO | 13 | address of a `Start` | 0, memory limit and name of the process |
| PARK | 14 | none | gives the processor back until the next turn |

Giving the processor back with `int 0x81` is also open to ring 3.

## Memory of a process

Every process has page tables of its own. The kernel part is shared by all of them but closed to ring 3, except the code and the read only data of the image, because the engine that processes run lives there. What the process owns sits from `paging::PRIVATE_BASE` up.

| Where | What |
| --- | --- |
| PRIVATE_BASE | A guard page that is never mapped |
| PRIVATE_BASE plus 4 KiB | The user stack, 512 KiB |
| HEAP_BASE (1 GiB above) | State of the heap allocator and the process number |
| HEAP_BASE plus 4 KiB | Memory of the heap, grows with GROW up to twice the memory limit plus 8 MiB |

The allocator of the image looks at the privilege level of the caller. Code in ring 3 allocates from the heap of its process, which needs no locking since nothing else shares it, and kernel code uses the kernel heap. A block goes back to the heap its address says it came from. When a process ends, every page it owns goes back to the machine.

## Exceptions in ring 3

An exception raised by process code (invalid instruction, privileged instruction, bad address, reading kernel memory, divide error) ends only that process with the error "the process caused an exception", and the kernel prints a report. A page fault on a guard page ends it with "the stack of the process overflowed". The same exception inside the kernel halts the machine.
