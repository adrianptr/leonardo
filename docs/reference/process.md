# Processes

A process is an isolated Mantis machine with its own heap, timers and mailbox. It never touches hardware and shares nothing with other processes. Messages are copied as JSON text.

Every process runs in a kernel thread of its own, with its own stack. The timer takes the processor from it when its time slice is over, at any instruction and even in the middle of a built in function such as a regular expression or a sort, and the process goes on from the same place at its next turn. One long call in one process never stops the others.

The kernel thread, which runs the scheduler, waits while a process runs and gets the processor back when the process parks, because its turn is done, or when the slice ends.

The native side lives in `kernel/native/src/process.rs`. The policy about who runs and when belongs to the scheduler, see [scheduler.md](scheduler.md).

## States

| State | Meaning |
| --- | --- |
| ready | Has work now, an interrupted script, messages, promise jobs or a timer that is due |
| waiting | Only waits for a timer |
| idle | Has a message handler and nothing to do until mail arrives |
| exited | Ended on its own or with `process.exit` or `Kernel.process.kill` |
| crashed | Threw an error, reached its cpu limit or overflowed its stack |

A process whose script finishes with no timers, no jobs and no message handler exits.

## Kernel side, Kernel.process

Available in the main machine only.

### Kernel.process.spawn(name, source, options)

Creates a process and runs its script at once. Returns the process number, starting at 1. Throws when the script fails to start.

Options, all optional.

| Option | Default | Meaning |
| --- | --- | --- |
| memoryLimit | 16 MiB | Heap limit in bytes |
| slice | 4 | Milliseconds the first run of the script may take, a script that needs more goes on at the next turn |
| cpuLimit | none | Milliseconds of processor time the process may use in all, it is ended when it reaches the limit |

### Kernel.process.run(pid, ms)

Runs one turn for at most `ms` milliseconds (default 4, at least 1). Delivers waiting messages, runs promise jobs and due timers. Returns `{ pid, state, error, wake }`. `error` is set when the process ended badly and `wake` is the milliseconds until the next timer when there is one. Throws a `RangeError` for an unknown process.

A process that uses its whole slice is interrupted where it is and reports `ready`. It keeps running at the next turn until it finishes or reaches its `cpuLimit`. The time resolution is one millisecond, the tick of the timer.

While a process runs the kernel thread does not, so a call to `run` returns after at most `ms` plus the time of the section that the process was in when the slice ended. Short sections of kernel code (the allocator, the process table and the console) hold the kernel lock with interrupts off on their processor, so the switch waits until they end.

### Kernel.process.runAll(jobs)

Runs turns of several processes at the same time, one on each processor, and returns when all of them are done. `jobs` is a text of `pid:ms` entries separated by commas, for example `"3:4,5:4"`. The first job runs on the processor that calls and the others on the processors that were started, so more jobs than processors run in groups. Returns an array of results shaped like those of `run`, in the order of the jobs, with null for a process that does not exist. All the rules of `run` hold for every turn.

### Kernel.process.send(pid, value)

Puts a message in the mailbox. The sender shows up as process 0. The value must have a JSON form. Throws when the process does not exist, has ended or its mailbox is full (1024 messages).

### Kernel.process.takeMessages()

Takes the messages that processes sent to process 0, the kernel, oldest first, as an array of `[pid, text]` entries where the text is JSON. Every new message also raises the event vector 0x40, so a service can use `interrupts.onVector(0x40, handler)` instead of polling. A message may be up to 8 MiB.

### Kernel.process.setPrelude(text)

Sets a script that runs in every process spawned from now on, before the source of the process. The file service uses it to give processes the `fs` object.

### Swapping, Kernel.process.swapKinds, swapPage, swapOut, swapIn and swapWrite

The mechanism behind swapping, see [swap.md](swap.md). `swapKinds(pid)` gives a Uint8Array with a byte per page of the memory of the process, 0 for a page of zeros, 1 for untouched stack and 2 for data, or null when the process cannot be swapped. `swapPage(pid, index)` copies out one page, `swapOut(pid)` gives the memory back to the machine, `swapIn(pid, kinds)` takes memory again at the same addresses and returns false when the machine has none, `swapWrite(pid, index, bytes)` fills one page. A swapped process does not run, a turn asked for it answers `ready` with the error "the process is swapped out" and changes nothing.

### Kernel.process.kill(pid)

Ends a process, also when it is interrupted in the middle of a built in function. Returns true when it was ended, false when it did not exist or had already ended. Its stack and heap are returned to the machine. What the interrupted native code held on its own stack, a few small blocks, is lost until memory management for processes is finished.

### Kernel.process.stackUsed(pid)

Returns how many bytes of its stack a process has used at most, or null when it has no thread. Each stack is 512 KiB. The deepest case that the demo builds, 100 nested built in calls with a deep JSON document and regular expression, uses about 120 KiB.

### Kernel.process.list()

Returns an array with one entry per process, including the ones that ended.

| Field | Meaning |
| --- | --- |
| pid | Process number |
| name | Name given at spawn |
| state | One of the states above |
| mail | Messages waiting |
| heapBytes | Heap size after its last turn |
| cpu | Milliseconds of processor time used so far |
| wake | Milliseconds until the next timer, when set |
| swapped | True while the memory of the process is out on the swap area |
| pages | Pages of memory the process holds now, 0 while swapped |

## Inside a process, the process object

Every process has a global `process` object and the standard library of the engine. It has no `Kernel` object.

| Member | Meaning |
| --- | --- |
| process.pid | Number of this process |
| process.name | Name given at spawn |
| process.send(pid, value) | Sends a message to another process, process 0 is the kernel, its services answer with a message |
| process.exit(code) | Ends the process at once, it cannot be caught |
| process.breakIn() | Debug aid. Runs an instruction that only the kernel may run, so the process ends as crashed with "the process caused an exception" and the kernel reports the exception |
| process.peekKernel() | Debug aid. Reads a byte of kernel memory, which ring 3 cannot see, so the process ends as crashed with "the process caused an exception" |
| process.overflowStack() | Debug aid. Recurses natively until the stack guard stops the process, which ends as crashed with "the stack of the process overflowed" |
| process.onmessage | Set it to `(from, data) => {...}` to receive messages |

Output of `console.log` is prefixed with `[pid name]`.

An error thrown by `process.onmessage` is printed and the process goes on.

## Programs made of modules

`scheduler.spawnModule(name, path, options)` starts a process from an ES module on a volume. The kernel reads the file, follows its imports (relative names such as `./lib/math.js` or absolute ones such as `/data/app/util.js`, bare names are refused), reads every module and starts the process with all of them, so the process needs no file access to load its own code. Modules run in dependency order and a long module is paused like any script. Options are the same as for `spawn`. The loader is in `kernel/modules.js` and `Kernel.module.imports(source)` gives the names a source imports. Inside the program `await` works at the top level of a module and `import("./other.js")` loads a module later on. The kernel reads that file for the process, and only when the grant of the process allows reading it and everything it imports, otherwise the promise is rejected with "access denied". The same holds for files read with `fs`.

A set of modules can be sent to `Kernel.process.spawn` directly, it is a text that starts with `//@@leonardo-modules@@ ` and the entry name, followed by one `\n//@@leonardo-module@@ ` line and the source for each module.

## Files in a process

Every process has a global `fs` object whose calls return promises. It sends requests to the kernel and the file service in kernel/services.js answers them. A process has no access at all unless the spawn options say `fs: { read: [paths], write: [paths] }`, and every path covers the folders and files under it. A call outside the grant is rejected with "access denied". Binary data crosses the message as base64.

| Call | Result |
| --- | --- |
| fs.readFile(path) | Uint8Array |
| fs.readTextFile(path) | Text, read as UTF-8 |
| fs.writeFile(path, data) | Writes a text or a Uint8Array |
| fs.mkdir(path), fs.remove(path), fs.rename(from, to) | Change the volume, both paths of a rename need write access |
| fs.stat(path) | `{ name, type, size, modified }` or null |
| fs.list(path) | Array of the same entries |
| fs.exists(path) | Boolean |

A process that is waiting for an answer stays alive even without a message handler.

## Example

```js
const pid = Kernel.process.spawn("echo", `
  process.onmessage = (from, m) => process.send(from, { n: m.n + 1 });
`);
Kernel.process.send(pid, { n: 1 });
Kernel.process.run(pid, 20000);
```
