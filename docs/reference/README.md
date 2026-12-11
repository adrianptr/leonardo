# Developer Reference

Reference for the objects and functions that scripts can use on Leonardo. Start here and follow the links.

| Page | What it covers |
| --- | --- |
| [kernel.md](kernel.md) | The `Kernel` object, ticks, memory, port I/O, interrupts and events |
| [input.md](input.md) | The keyboard and mouse driver and its events |
| [storage.md](storage.md) | Device access for drivers, PCI and the block storage driver |
| [filesystem.md](filesystem.md) | The virtual file system and the FAT32, exFAT, ext and NTFS drivers |
| [process.md](process.md) | `Kernel.process` for the kernel side and the `process` object inside a process |
| [system-calls.md](system-calls.md) | How process code reaches the kernel, the call numbers and the exceptions of ring 3 |
| [swap.md](swap.md) | Swapping idle processes out to the swap partition |
| [scheduler.md](scheduler.md) | The JavaScript scheduler and how to start and control processes |
| [mantis-modules.md](mantis-modules.md) | `Mantis.require`, the `memory` module and the `debug` module |
| [mantis-language.md](mantis-language.md) | Language features, globals and what is not supported yet |

## Conventions

- Names and examples are valid JavaScript for the Mantis engine.
- Sizes are in bytes and times are in milliseconds unless a page says otherwise.
- A function that fails throws an error, it never stops the kernel.
- Each page lists the version of the API as it is today. The project is at version 0.0.0 so any of it can still change.

## Keeping this reference current

Every change that adds, renames or removes a kernel object, a module or a global must update the matching page in the same commit. Add a new page for a new area and list it in the table above.
