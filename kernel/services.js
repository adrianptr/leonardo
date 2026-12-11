// Services that the kernel offers to processes through messages.
// A process sends a request to process 0, the kernel, and gets a reply
// message back. The process side of the conversation is the prelude, a script
// that runs in every new process before its own source.

import { ModuleLoader } from "./modules.js";
import { Path, vfs } from "./vfs.js";

const KERNEL_MAIL_VECTOR = 0x40;

// The file API of a process. It sends requests to the kernel and turns the
// replies into promises. It is written as text because it runs in the
// process, not in the kernel. It must not use back quotes or dollar braces.
const PROCESS_PRELUDE = `
(function () {
  const waiting = new Map();
  let nextId = 1;
  let handler = null;
  function dispatch(from, data) {
    if (from === 0 && data !== null && typeof data === "object" && data.reply !== undefined) {
      const entry = waiting.get(data.reply);
      if (entry) {
        waiting.delete(data.reply);
        if (data.ok) {
          entry.resolve(data.result);
        } else {
          entry.reject(new Error(data.error));
        }
      }
      return;
    }
    if (handler) {
      handler.call(process, from, data);
    }
  }
  Object.defineProperty(process, "onmessage", {
    get() {
      return handler || waiting.size > 0 ? dispatch : undefined;
    },
    set(value) {
      handler = value;
    },
    configurable: true,
  });
  function request(op, path, extra) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      waiting.set(id, { resolve, reject });
      process.send(0, Object.assign({ id, service: "fs", op, path }, extra));
    });
  }
  // Reads UTF-8 text, bad sequences become the replacement character.
  const decoder = (bytes) => {
    let text = "";
    let i = 0;
    while (i < bytes.length) {
      const b = bytes[i++];
      let code = b;
      let extra = 0;
      if (b >= 0xf0) {
        code = b & 7;
        extra = 3;
      } else if (b >= 0xe0) {
        code = b & 15;
        extra = 2;
      } else if (b >= 0xc0) {
        code = b & 31;
        extra = 1;
      } else if (b >= 0x80) {
        code = 0xfffd;
      }
      for (; extra > 0; extra--) {
        const next = i < bytes.length ? bytes[i] : 0;
        if ((next & 0xc0) !== 0x80) {
          code = 0xfffd;
          break;
        }
        code = (code << 6) | (next & 63);
        i++;
      }
      text += String.fromCodePoint(code);
    }
    return text;
  };
  const api = {
    readFile: (path) => request("read", path).then((r) => Uint8Array.fromBase64(r)),
    readTextFile: (path) => request("read", path).then((r) => decoder(Uint8Array.fromBase64(r))),
    writeFile: (path, data) =>
      typeof data === "string" ? request("write", path, { text: data }) : request("write", path, { base64: data.toBase64() }),
    mkdir: (path) => request("mkdir", path),
    remove: (path) => request("remove", path),
    rename: (from, to) => request("rename", from, { to }),
    stat: (path) => request("stat", path),
    list: (path) => request("list", path),
    exists: (path) => request("stat", path).then((r) => r !== null),
  };
  // import() in a process asks the kernel for the sources of a module it does not have.
  Object.defineProperty(globalThis, "$moduleLoader", {
    value: (name) => request("modules", name),
    configurable: true,
  });
  // Processes get the API as a global, the only way for a plain script to see it.
  Object.defineProperty(globalThis, "fs", { value: api, configurable: true });
})();
`;

// Answers the file requests of processes. A process can only touch the paths
// that it was granted when it was started, nothing by default.
export class FileService {
  #grants = new Map();

  // The grant is { read: [paths], write: [paths] }, a path covers everything under it.
  grant(pid, grant) {
    this.#grants.set(pid, {
      read: (grant.read || []).map((p) => Path.split(p)),
      write: (grant.write || []).map((p) => Path.split(p)),
    });
  }

  static covers(prefix, parts) {
    return prefix.length <= parts.length && prefix.every((name, i) => name === parts[i]);
  }

  #allowed(pid, mode, path) {
    const parts = Path.split(path);
    const grant = this.#grants.get(pid);
    if (!grant || !grant[mode].some((prefix) => FileService.covers(prefix, parts))) {
      throw new Error("access denied");
    }
    return Path.join(parts);
  }

  // Runs one request and returns its result.
  perform(pid, request) {
    switch (request.op) {
      case "read":
        return vfs.readFile(this.#allowed(pid, "read", request.path)).toBase64();
      case "modules":
        // The files of a module, and the ones it imports, must all be readable.
        return ModuleLoader.bundle(Path.join(Path.split(request.path)), (path) =>
          vfs.readFile(this.#allowed(pid, "read", path)),
        );
      case "stat":
        return vfs.stat(this.#allowed(pid, "read", request.path));
      case "list":
        return vfs.list(this.#allowed(pid, "read", request.path));
      case "write": {
        const path = this.#allowed(pid, "write", request.path);
        vfs.writeFile(path, request.base64 !== undefined ? Uint8Array.fromBase64(request.base64) : request.text);
        vfs.flush();
        return null;
      }
      case "mkdir":
        vfs.mkdir(this.#allowed(pid, "write", request.path));
        vfs.flush();
        return null;
      case "remove":
        vfs.remove(this.#allowed(pid, "write", request.path));
        vfs.flush();
        return null;
      case "rename":
        vfs.rename(this.#allowed(pid, "write", request.path), this.#allowed(pid, "write", request.to));
        vfs.flush();
        return null;
      default:
        throw new Error("unknown file operation");
    }
  }

  handle(pid, text) {
    let request;
    try {
      request = JSON.parse(text);
    } catch (e) {
      return;
    }
    if (!request || request.service !== "fs") {
      return;
    }
    let reply;
    try {
      reply = { reply: request.id, ok: true, result: this.perform(pid, request) };
    } catch (e) {
      reply = { reply: request.id, ok: false, error: String((e && e.message) || e) };
    }
    try {
      Kernel.process.send(pid, reply);
    } catch (e) {
      // The process ended meanwhile.
    }
  }
}

export const files = new FileService();

// Takes the messages that processes sent to the kernel and gives them to the services.
export function installServices(interrupts) {
  Kernel.process.setPrelude(PROCESS_PRELUDE);
  interrupts.onVector(KERNEL_MAIL_VECTOR, () => {
    for (const [pid, text] of Kernel.process.takeMessages()) {
      files.handle(pid, text);
    }
  });
}
