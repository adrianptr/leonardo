# System Calls

Process code runs in ring 3. It reaches the kernel only with `int 0x80`. Scripts never make these calls, the engine does on their behalf, for example when `console.log` or `process.send` runs. This page is for people working on the native layer.

## Convention

The call number goes in rax, up to three arguments in rdi, rsi and rdx, and the result comes back in rax. All other registers are kept. The vector is `syscall::VECTOR` (0x80). The kernel side is `process::syscall`.

## Calls

| Name | Number | Arguments | Result |
| --- | --- | --- | --- |
| PRINT | 1 | address, length | 0 |
| SEND | 2 | target, address, length | 0, or 1 no such process, 2 ended, 3 mailbox full |
| MAIL_COUNT | 3 | process | messages waiting |
| MAIL_TAKE | 4 | process | boxed pair of sender and text, or 0 |
| EXIT | 5 | process, take | with take 0 asks for the end, with 1 returns and clears the request |
| REPORT | 6 | process, boxed result | 0 |
| BEGIN | 7 | process | the machine of the process, or 0 |
| SOURCE | 8 | process | boxed option of the script for the turn |
| CLOCK | 9 | none | wall clock in milliseconds, as float bits |

Giving the processor back (`int 0x81`) is also open to ring 3.

## Exceptions in ring 3

An exception raised by process code (invalid instruction, privileged instruction, bad address, divide error) ends only that process with the error "the process caused an exception", and the kernel prints a report. A page fault on a guard page ends it with "the stack of the process overflowed". The same exception inside the kernel halts the machine.

## Limits today

Processes still share one set of page tables with the kernel, so pointers in the arguments are used as they are and ring 3 can still reach kernel memory. The next step gives every process its own tables and makes the kernel supervisor only, then the calls copy data in and out and check pointers.
