# Processes

A process is an isolated Mantis machine with its own heap, timers and mailbox. It never touches hardware and shares nothing with other processes. Messages are copied as JSON text.

The native side lives in `kernel/native/src/process.rs`. The policy about who runs and when belongs to the scheduler, see [scheduler.md](scheduler.md).

## States

| State | Meaning |
| --- | --- |
| ready | Has work now, messages, promise jobs or a timer that is due |
| waiting | Only waits for a timer |
| idle | Has a message handler and nothing to do until mail arrives |
| exited | Ended on its own or with `process.exit` or `Kernel.process.kill` |
| crashed | Threw an error or ran out of its instruction budget |

A process whose script finishes with no timers, no jobs and no message handler exits.

## Kernel side, Kernel.process

Available in the main machine only.

### Kernel.process.spawn(name, source, options)

Creates a process and runs its script at once. Returns the process number, starting at 1. Throws when the script fails to start.

Options, all optional.

| Option | Default | Meaning |
| --- | --- | --- |
| memoryLimit | 16 MiB | Heap limit in bytes |
| fuel | 5000000 | Instruction budget of the first run |

### Kernel.process.run(pid, fuel)

Runs one turn. Delivers waiting messages, runs promise jobs and due timers, within `fuel` instructions (default 20000). Returns `{ pid, state, error, wake }`. `error` is set when the process ended badly and `wake` is the milliseconds until the next timer when there is one. Throws a `RangeError` for an unknown process.

A process that spends all its fuel in one turn is ended and reported as crashed.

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
