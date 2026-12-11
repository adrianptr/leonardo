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

`pci.scan()` walks the buses and returns a list of `PciDevice` objects with `bus`, `device`, `fn`, `vendor`, `id`, `class`, `subclass` and `interface`. A device has `capabilities()`, `bar(index)`, `barSize(index)`, `enableMsix(count, first)`, `enableMsi(vector)`, `enable()` and the `read8`, `read16`, `read32`, `write16` and `write32` helpers. The firmware is expected to have assigned the base addresses.

## Block devices

`BlockDevice` is the base class of everything made of 512 byte sectors. It has `name`, `sectors` and `sectorSize`, and two methods that check their arguments and call the driver.

- `device.read(sector, count)` returns a Uint8Array.
- `device.write(sector, data)` writes a whole number of sectors.

A driver extends the class and implements `readSectors` and `writeSectors`. `VirtioDisk` is the first one. Longer requests are split into pieces of 8 sectors and the driver sleeps until the disk raises its interrupt (MSI-X, entry 0 of the table of the device, `Kernel.msi`) and goes back to polling when the machine has no such interrupts. The caller still waits for the answer, a request that lets other work run in the meantime needs an asynchronous file system and is left for later. `NvmeDisk` (kernel/nvme.js) and `AhciDisk` (kernel/ahci.js) work the same way. NVMe uses one admin queue and one queue for reads and writes, 16 entries each, and AHCI runs commands on slot 0 of every port that has a disk. Each driver is a class with `matches(pci)`, `name(index)` and `probe(pci, index)` that registers itself with `storage.register()`, so a new controller only needs a new module. Interrupt vectors of `Kernel.msi` come from `vectors` in kernel/storage.js. `storage.probe()` finds the disks and fills `storage.devices`.

## Block cache

`BlockCache` wraps a device and `storage.devices` holds the cached disks, the raw driver is `cache.device`. It keeps up to 2048 sectors (1 MiB), writes through so the disk always holds the truth, fetches 8 sectors on a miss and forgets the oldest sectors first. Reads of more than 64 sectors skip the cache because a file read once would only push out useful sectors. `cache.hits` and `cache.misses` count sectors, `cache.drop()` forgets everything. The file system drivers keep their own caches of what they decoded.

## Partitions

`PartitionTable.read(disk)` reads the primary GUID partition table, checks both checksums and returns `Partition` objects. A `Partition` is a `BlockDevice` that works on a window of its `parent` and also has `first`, `type`, `kind` (system, swap, efi, data, linux or unknown), `guid` and `label`. The Leonardo types use the GUIDs `4c454f4e-4152-444f-0000-000000000001` for system and `...0002` for swap. The backup table at the end of the disk is not used yet. `kernel/disks.js (the scan, its checks live in kernel/tests/filesystems.js)` runs the probe, the scan and the mounts at boot and keeps the partitions in `storage.partitions`.

## Helpers

`kernel/bytes.js` has the `Bytes` class (little endian numbers, text and hexadecimal from byte arrays) and the `Utf8` class, shared by all drivers.

## Testing

`cargo xtask smoke` attaches a 1 MiB disk whose first sector starts with `LEONARDO-TEST`. Only a disk with that marker is written to at boot, the driver writes two sectors of the first partition, reads them back and checks the offset on the whole disk. The test disk has a system and a swap partition made by the task runner.
