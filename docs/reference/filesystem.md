# File systems

Volumes are reached through the virtual file system in `kernel/vfs.js`. A file system driver extends `FileSystemDriver`, registers an instance with `vfs.register` and implements `mount(device)`, which returns a volume or null when the device is not in its format. A volume extends `Volume`, which refuses every change by default, so a read only format only needs `stat`, `list` and `read`. UTF-8 conversion is in the `Utf8` class. Paths always start with a slash and use slashes between names.

## vfs

| Function | What it does |
| --- | --- |
| `vfs.mount(path, device)` | Finds the driver that knows the device and mounts the volume on the path |
| `vfs.unmount(path)` | Writes pending changes and removes the mount |
| `vfs.stat(path)` | Returns `{ name, type, size, modified }` or null |
| `vfs.list(path)` | Returns the entries of a folder |
| `vfs.readFile(path)` | Returns a Uint8Array |
| `vfs.writeFile(path, data)` | Creates or replaces a file, data is a Uint8Array or a text stored as UTF-8 |
| `vfs.mkdir(path)`, `vfs.remove(path)`, `vfs.rename(from, to)` | Folder and name changes, a folder must be empty to be removed |
| `vfs.exists(path)` | True when something is there |

The volume with the longest matching mount path serves a request. Moving files between volumes is not supported yet.

## FAT12, FAT16 and FAT32

`kernel/fat.js` reads and writes FAT12, FAT16 and FAT32 volumes with long names. The sector size must be 512 bytes. The kind follows from the number of clusters, as the format says, and shows as `fat12`, `fat16` or `fat32` in `volume.info.type`. FAT12 packs two table entries in three bytes. FAT12 and FAT16 keep the root folder in a fixed area, so it cannot grow and a full root refuses new entries.

- Names that are not a capital 8.3 name get long name entries and a generated short name.
- A rewritten file goes to new clusters first and the old ones are released after, so a full volume keeps the old file.
- Folders grow when they run out of entries, and the free cluster count of the information sector is kept up to date.
- Time stamps come from the system clock.

## exFAT

`kernel/exfat.js` reads and writes exFAT volumes, 512 byte sectors and a single allocation table. Names are matched with the upcase table of the volume, so lookups ignore case like other systems do. New and rewritten files always get a FAT chain, folders that were stored without one are converted when they need to grow. The volume is not marked dirty while it is written, so a power cut during a write can leave lost clusters that a checker repairs.

## NTFS

`kernel/ntfs.js` reads NTFS volumes with 512 byte sectors. It follows data runs, sparse parts, attribute lists and index trees, so large folders work. Compressed and encrypted files are refused, reparse points show as plain files, names are compared ignoring case with the usual lowercase mapping and writing is refused.

## ext2, ext3 and ext4

`kernel/ext.js` reads volumes of the ext family, any block size, extents or block maps, 32 and 64 bit descriptors, large folders and symbolic links (followed in paths, `readlink` on the volume gives the target). Writing is refused. The journal is not replayed and checksums are not verified, so a volume that was not shut down cleanly can show older data. Volumes with compression, inline data, encryption, case folding or meta block groups are not mounted.

## Files in processes

Processes reach the virtual file system through the `fs` object, see the process reference. The service checks every path against the grant of the process before it calls the virtual file system, and flushes the volumes after every change.

## Testing

The smoke test builds a 176 MiB disk in the system temporary folder, a mounted project folder can be very slow for the emulator. Set `LEONARDO_KVM=1` to use hardware virtualization when the host allows it, the timing checks of the scheduler are tuned for the default emulation. The data partition gets `mkfs.fat`, the system mounts it on `/vda3`, creates, reads, renames and removes files and folders and then the host checks the volume with `fsck.fat` when it is installed. The exFAT partition is formatted by `mkfs.exfat`, exercised the same way and checked by `fsck.exfat`. The NTFS partition is formatted by `mkntfs` and filled with `ntfscp`, including a large file and 80 names in the root folder. The Linux partition is made by `mke2fs -d` from a folder with a large file, a folder of 600 files and a symbolic link, and the system reads it back from its mount point. Every data partition is mounted on a path named after it, for example `/vda3`.

## Next

ext4 writing and NTFS writing follow, see the roadmap.
