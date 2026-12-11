# Processes

A process is an isolated Mantis machine with its own heap, timers and mailbox. It never touches hardware and shares nothing with other processes. Messages are copied as JSON text.

A process is preemptible. When it uses up the instructions of a turn it is paused in the middle of its script and goes on from the same place at its next turn, with its variables and calls intact.

The native side lives in `kernel/native/src/process.rs`. The policy about who runs and when belongs to the scheduler, see [scheduler.md](scheduler.md).

## States

| State | Meaning |
| --- | --- |
| ready | Has work now, a paused script, messages, promise jobs or a timer that is due |
| waiting | Only waits for a timer |
| idle | Has a message handler and nothing to do until mail arrives |
| exited | Ended on its own or with `process.exit` or `Kernel.process.kill` |
| crashed | Threw an error, reached its cpu limit or a native call ran for too long |

A process whose script finishes with no timers, no jobs and no message handler exits.

## Kernel side, Kernel.process

Available in the main machine only.

### Kernel.process.spawn(name, source, options)

Creates a process and runs its script at once. Returns the process number, starting at 1. Throws when the script fails to start.

Options, all optional.

| Option | Default | Meaning |
| --- | --- | --- |
| memoryLimit | 16 MiB | Heap limit in bytes |
| fuel | 20000 | Instruction budget of the first run, a script that needs more is paused |
| cpuLimit | none | Total instructions the process may use, it is ended when it reaches the limit |

### Kernel.process.run(pid, fuel)

Runs one turn. Delivers waiting messages, runs promise jobs and due timers, within `fuel` instructions (default 20000). Returns `{ pid, state, error, wake }`. `error` is set when the process ended badly and `wake` is the milliseconds until the next timer when there is one. Throws a `RangeError` for an unknown process.

A process that spends all its fuel in one turn is paused and reports `ready`. It keeps running at the next turn until it finishes or reaches its `cpuLimit`.

Only code that no built in function is in the middle of can be paused. A callback given to a built in such as `array.map` may borrow up to 8 more slices, and a process that still has not returned is ended as crashed.

### Kernel.process.send(pid, value)

Puts a message in the mailbox. The sender shows up as process 0. The value must have a JSON form. Throws when the process does not exist, has ended or its mailbox is full (1024 messages).

### Kernel.process.kill(pid)

Ends a process. Returns true when it was ended, false when it did not exist or had already ended.

### Kernel.process.list()

Returns an array with one entry per process, including the ones that ended.

| Field | Meaning |
| --- | --- |
| pid | Process number |
| name | Name given at spawn |
| state | One of the states above |
| mail | Messages waiting |
| heapBytes | Heap size after its last turn |
| cpu | Instructions used so far |
| wake | Milliseconds until the next timer, when set |

## Inside a process, the process object

Every process has a global `process` object and the standard library of the engine. It has no `Kernel` object.

| Member | Meaning |
| --- | --- |
| process.pid | Number of this process |
| process.name | Name given at spawn |
| process.send(pid, value) | Sends a message to another process, sending to process 0 is not supported yet |
| process.exit(code) | Ends the process at once, it cannot be caught |
| process.onmessage | Set it to `(from, data) => {...}` to receive messages |

Output of `console.log` is prefixed with `[pid name]`.

An error thrown by `process.onmessage` is printed and the process goes on.

## Example

```js
const pid = Kernel.process.spawn("echo", `
  process.onmessage = (from, m) => process.send(from, { n: m.n + 1 });
`);
Kernel.process.send(pid, { n: 1 });
Kernel.process.run(pid, 20000);
```
