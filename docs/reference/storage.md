# Storage

Disks are reached by drivers written in JavaScript. The native kernel only offers safe access to registers and memory, the rest lives in `kernel/pci.js` and `kernel/storage.js`.

## Kernel.device

A driver can touch only what it asked for. Any other address throws a RangeError.

| Function | What it does |
| --- | --- |
| `mapRegisters(address, bytes)` | Maps a register area without caching and allows access to it |
| `dmaAlloc(pages)` | Takes zeroed pages the device can read and write, returns the physical address or null |
| `dmaFree(address)` | Gives the pages back |
| `read8`, `read16`, `read32(address)` | Reads from an allowed region |
| `write8`, `write16`, `write32(address, value)` | Writes to an allowed region |
| `copyOut(address, bytes)` | Returns a Uint8Array with a copy of the memory |
| `copyIn(address, array)` | Copies a typed array into the memory |

## Pci

`Pci.scan()` walks the buses and returns every function with `bus`, `device`, `fn`, `vendor`, `id`, `class`, `subclass` and `interface`. `Pci.capabilities(d)`, `Pci.bar(d, index)`, `Pci.enable(d)` and the `read` and `write` helpers cover what drivers need. The firmware is expected to have assigned the base addresses.

## Storage

`Storage.probe()` finds virtio block devices and fills `Storage.devices`. Each disk has `name`, `sectors` and `sectorSize`.

- `Storage.read(disk, sector, count)` returns a Uint8Array.
- `Storage.write(disk, sector, data)` writes a whole number of sectors.

Up to 8 sectors move in one request, and the driver waits for the answer by polling. Interrupts and a request queue come with the file system.

## Testing

`cargo xtask smoke` attaches a 1 MiB disk whose first sector starts with `LEONARDO-TEST`. Only a disk with that marker is written to at boot, the driver writes two sectors and reads them back.
