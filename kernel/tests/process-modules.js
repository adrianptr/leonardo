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
  vfs.writeFile(APP + "/lib/math.js", MATH);
  scheduler.spawnModule("modules", APP + "/main.js");
});
