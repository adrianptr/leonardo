// Demonstration of files in processes, run at boot so the smoke test can check it.

import { scheduler } from "../scheduler.js";

// A process that may use only one folder, it writes, reads and lists files and
// is refused outside the folder.
scheduler.spawn("files", `
  (async () => {
    await fs.mkdir("/data/proc");
    await fs.writeFile("/data/proc/note.txt", "hello from a process");
    await fs.writeFile("/data/proc/bytes.bin", new Uint8Array([1, 2, 3, 250]));
    const text = await fs.readTextFile("/data/proc/note.txt");
    const bytes = await fs.readFile("/data/proc/bytes.bin");
    const names = (await fs.list("/data/proc")).map((e) => e.name).sort().join(",");
    const info = await fs.stat("/data/proc/note.txt");
    if (text === "hello from a process" && bytes.length === 4 && bytes[3] === 250 && info.size === 20) {
      console.log("Process files ok", names);
    } else {
      console.log("Process files wrong", text, bytes, names, info);
    }
    try {
      await fs.readFile("/data/other.txt");
      console.log("Process file access allowed");
    } catch (e) {
      console.log("Process file access denied");
    }
  })().catch((e) => console.log("Process files failed", e.message));
`, { fs: { read: ["/data/proc"], write: ["/data/proc"] } });
