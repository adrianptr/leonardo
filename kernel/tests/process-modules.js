// Demonstration of a program made of ES modules that a process runs from the
// data volume. The files are written first, then the process is started.

import { scan } from "../disks.js";
import { scheduler } from "../scheduler.js";
import { vfs } from "../vfs.js";

const APP = "/data/app";

const MAIN = `
import greet from "./greet.js";
import { BASE, Counter, square } from "./lib/math.js";

const counter = new Counter();
for (let i = 1; i <= 3; i++) {
  counter.add(square(i));
}
console.log("Process modules ok", greet("modules"), counter.total, BASE);

// A module that waits at its top level, and one that is loaded later on.
const note = await fs.readTextFile("/data/app/note.txt");
const extra = await import("./extra.js");
console.log("Process dynamic ok", note, extra.ANSWER);
try {
  await import("/data/secret/hidden.js");
  console.log("Process import allowed");
} catch (e) {
  console.log("Process import denied");
}
`;

const EXTRA = `
export const ANSWER = await Promise.resolve(42);
`;

const GREET = `
export default function greet(name) {
  return "hello " + name;
}
`;

// The loop runs while the module loads, so the process pauses inside a module.
const MATH = `
export const BASE = (() => {
  let total = 0;
  for (let i = 0; i < 300000; i++) {
    total += i;
  }
  return total;
})();

export function square(n) {
  return n * n;
}

export class Counter {
  total = 0;

  add(n) {
    this.total += n;
  }
}
`;

scan.onDone.push(() => {
  if (!vfs.exists("/data")) {
    return;
  }
  vfs.mkdir(APP);
  vfs.mkdir(APP + "/lib");
  vfs.writeFile(APP + "/main.js", MAIN);
  vfs.writeFile(APP + "/greet.js", GREET);
  vfs.writeFile(APP + "/extra.js", EXTRA);
  vfs.writeFile(APP + "/note.txt", "read at the top");
  vfs.mkdir("/data/secret");
  vfs.writeFile("/data/secret/hidden.js", "export const SECRET = 1;");
  vfs.writeFile(APP + "/lib/math.js", MATH);
  scheduler.spawnModule("modules", APP + "/main.js", { fs: { read: [APP] } });
});
