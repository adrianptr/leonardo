# File systems

Volumes are reached through the virtual file system in `kernel/vfs.js`. A file system driver registers itself with `Vfs.register` and offers `mount(device)`, which returns a volume or null when the device is not in its format. Paths always start with a slash and use slashes between names.

## Vfs

| Function | What it does |
| --- | --- |
| `Vfs.mount(path, device)` | Finds the driver that knows the device and mounts the volume on the path |
| `Vfs.unmount(path)` | Writes pending changes and removes the mount |
| `Vfs.stat(path)` | Returns `{ name, type, size, modified }` or null |
| `Vfs.list(path)` | Returns the entries of a folder |
| `Vfs.readFile(path)` | Returns a Uint8Array |
| `Vfs.writeFile(path, data)` | Creates or replaces a file, data is a Uint8Array or a text stored as UTF-8 |
| `Vfs.mkdir(path)`, `Vfs.remove(path)`, `Vfs.rename(from, to)` | Folder and name changes, a folder must be empty to be removed |
| `Vfs.exists(path)` | True when something is there |
| `Vfs.encode(text)`, `Vfs.decode(bytes)` | UTF-8 conversion |

The volume with the longest matching mount path serves a request. Moving files between volumes is not supported yet.

## FAT32

`kernel/fat.js` reads and writes FAT32 volumes with long names. The sector size must be 512 bytes. FAT12 and FAT16 are not supported yet.

- Names that are not a capital 8.3 name get long name entries and a generated short name.
- A rewritten file goes to new clusters first and the old ones are released after, so a full volume keeps the old file.
- Folders grow when they run out of entries, and the free cluster count of the information sector is kept up to date.
- Time stamps come from the system clock.

## Testing

The smoke test builds a 128 MiB disk with `mkfs.fat` on the data partition, the system mounts it on `/data`, creates, reads, renames and removes files and folders and then the host checks the volume with `fsck.fat` when it is installed.

## Next

exFAT, ext4 and NTFS follow in that order, see the roadmap.
