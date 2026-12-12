// Reads a program made of ES modules from the file system and packs it so a
// process can run it. The process cannot read files while it starts, so the
// kernel follows the imports first and hands over every module at once.

import { Utf8 } from "./bytes.js";
import { Path, vfs } from "./vfs.js";

// These lines tell the engine of the process where each module starts, see process.rs.
const MODULES_MARK = "//@@leonardo-modules@@ ";
const MODULE_MARK = "\n//@@leonardo-module@@ ";
const MAX_MODULES = 256;

export class ModuleLoader {
  // The name an import has once it is resolved, the same rule the engine uses.
  static resolve(importer, specifier) {
    if (specifier.startsWith("/")) {
      return specifier;
    }
    if (!specifier.startsWith("./") && !specifier.startsWith("../")) {
      throw new Error("cannot find module " + specifier + ", only relative and absolute names work");
    }
    const parts = importer.split("/").slice(0, -1);
    for (const part of specifier.split("/")) {
      if (part === "..") {
        parts.pop();
      } else if (part !== "" && part !== ".") {
        parts.push(part);
      }
    }
    return parts.join("/");
  }

  // Reads the entry file and everything it imports, returns a Map of sources by
  // module name. The read function gets a path and gives the bytes of the file.
  // Names the skip function accepts are left out, the engine has them already.
  static collect(entry, read, skip = () => false) {
    const sources = new Map();
    const pending = [entry];
    while (pending.length > 0) {
      const name = pending.pop();
      if (sources.has(name) || skip(name)) {
        continue;
      }
      if (sources.size >= MAX_MODULES) {
        throw new Error("the program has too many modules");
      }
      const text = Utf8.decode(read(Path.join(Path.split(name))));
      sources.set(name, text);
      for (const specifier of Kernel.module.imports(text)) {
        pending.push(ModuleLoader.resolve(name, specifier));
      }
    }
    return sources;
  }

  // The same as collect, as a plain object, which is what import() wants.
  static bundle(entry, read) {
    const bundle = {};
    for (const [name, text] of ModuleLoader.collect(entry, read, (name) => Kernel.module.loaded(name))) {
      bundle[name] = text;
    }
    return bundle;
  }

  // Follows the imports of the entry file and returns the source for a process.
  static pack(entry) {
    let packed = MODULES_MARK + entry;
    for (const [name, text] of ModuleLoader.collect(entry, (path) => vfs.readFile(path))) {
      packed += MODULE_MARK + name + "\n" + text;
    }
    return packed;
  }
}

// import() in the kernel reads the file system.
Object.defineProperty(globalThis, "$moduleLoader", {
  value: (name) => ModuleLoader.bundle(name, (path) => vfs.readFile(path)),
  configurable: true,
});
