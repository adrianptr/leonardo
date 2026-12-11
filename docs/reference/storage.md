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

Longer reads and writes are split into requests of 8 sectors, and the driver waits for the answer by polling. Interrupts and a request queue come with the file system.

## Partitions

`Partitions.scan(disk)` reads the primary GUID partition table, checks both checksums and returns the partitions as devices with `name`, `first`, `sectors`, `type`, `kind` (system, swap, efi or unknown), `guid` and `label`. A partition works with `Storage.read` and `Storage.write` and its sectors start at 0. The Leonardo types use the GUIDs `4c454f4e-4152-444f-0000-000000000001` for system and `...0002` for swap. The backup table at the end of the disk is not used yet. `kernel/disks.js` runs the probe and the scan at boot and keeps the result in `Storage.partitions`.

## Testing

`cargo xtask smoke` attaches a 1 MiB disk whose first sector starts with `LEONARDO-TEST`. Only a disk with that marker is written to at boot, the driver writes two sectors of the first partition, reads them back and checks the offset on the whole disk. The test disk has a system and a swap partition made by the task runner.
