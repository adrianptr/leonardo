// Keyboard and mouse driver for the PS/2 controller.
//
// The keyboard sends scancodes of set 1 and the mouse sends packets of three
// or four bytes. This file turns them into events that the rest of the system
// listens for through Input.on. It is the only place that knows about the
// controller, a USB driver can later produce the same events.

import { interrupts } from "./interrupts.js";

const DATA = 0x60;
const STATUS = 0x64;
const COMMAND = 0x64;

export class EventEmitter {
  #listeners = new Map();

  on(type, handler) {
    if (!this.#listeners.has(type)) {
      this.#listeners.set(type, new Set());
    }
    this.#listeners.get(type).add(handler);
  }

  off(type, handler) {
    const set = this.#listeners.get(type);
    if (set) {
      set.delete(handler);
    }
  }

  emit(type, event) {
    event.type = type;
    const set = this.#listeners.get(type);
    if (set) {
      for (const handler of [...set]) {
        handler(event);
      }
    }
  }
}

// The printable keys of a keyboard by scancode, as the normal and the shifted
// character. The tables come from layout packs, see the LayoutRegistry.
export class KeyboardLayout {
  constructor(name, label, keys) {
    this.name = name;
    this.label = label;
    this.keys = keys;
  }
}

// The layout packs that are installed. A pack is a plain object, see
// system/layouts/us.js for the format. The driver ships none, packs are
// registered by the system at boot and more can be installed later.
export class LayoutRegistry {
  #packs = new Map();
  #built = new Map();

  constructor() {
    // The layout to use when a wanted one is missing. Setup will set it to the
    // layout chosen at install, until then it is the US one.
    this.fallback = "us";
  }

  // Adds a pack, or replaces the pack of the same name.
  register(pack) {
    if (!pack || typeof pack.name !== "string" || pack.name === "") {
      throw new TypeError("a layout pack needs a name");
    }
    if (pack.rows === undefined && pack.keys === undefined) {
      throw new TypeError("a layout pack needs rows or keys");
    }
    this.#packs.set(pack.name, pack);
    this.#built.clear();
  }

  // Loads a pack from a module on a volume, such as /system/layouts/de.js, and
  // registers its default export. Returns a promise for the name of the layout.
  async install(path) {
    const module = await import(path);
    this.register(module.default);
    return module.default.name;
  }

  has(name) {
    return this.#packs.has(name);
  }

  names() {
    return [...this.#packs.keys()];
  }

  // The layout of a pack, or null when there is no such pack.
  get(name) {
    return this.#build(name, []);
  }

  // The layout wanted, or the fallback when it is not installed.
  pick(name) {
    return this.get(name) || this.get(this.fallback);
  }

  #build(name, chain) {
    const built = this.#built.get(name);
    if (built) {
      return built;
    }
    const pack = this.#packs.get(name);
    if (!pack) {
      return null;
    }
    if (chain.includes(name)) {
      throw new RangeError("layout " + name + " is its own base");
    }
    let keys = [];
    if (pack.base !== undefined) {
      const base = this.#build(pack.base, [...chain, name]);
      if (!base) {
        throw new RangeError("layout " + name + " needs the missing layout " + pack.base);
      }
      keys = base.keys.slice();
    }
    for (const [first, normal, shifted] of pack.rows || []) {
      for (let i = 0; i < normal.length; i++) {
        keys[first + i] = [normal[i], shifted[i]];
      }
    }
    for (const code of Object.keys(pack.keys || {})) {
      keys[Number(code)] = pack.keys[code];
    }
    const layout = new KeyboardLayout(name, pack.label || name, keys);
    this.#built.set(name, layout);
    return layout;
  }
}

export const layouts = new LayoutRegistry();

// The controller chip that both devices sit behind.
export class Ps2Controller {
  static waitInput() {
    for (let i = 0; i < 100000; i++) {
      if ((Kernel.io.inb(STATUS) & 2) === 0) return true;
    }
    return false;
  }

  static waitOutput() {
    for (let i = 0; i < 100000; i++) {
      if (Kernel.io.inb(STATUS) & 1) return true;
    }
    return false;
  }

  static read() {
    return Ps2Controller.waitOutput() ? Kernel.io.inb(DATA) : -1;
  }

  static command(value) {
    Ps2Controller.waitInput();
    Kernel.io.outb(COMMAND, value);
  }

  static write(value) {
    Ps2Controller.waitInput();
    Kernel.io.outb(DATA, value);
  }

  // Sends a byte to the mouse, which sits on the second port, and returns its answer.
  static toMouse(value) {
    Ps2Controller.command(0xd4);
    Ps2Controller.write(value);
    return Ps2Controller.read();
  }

  // Throws away what the firmware left in the buffer.
  static flush() {
    for (let i = 0; i < 16 && Kernel.io.inb(STATUS) & 1; i++) {
      Kernel.io.inb(DATA);
    }
  }
}

export class Keyboard {
  // Keys that print nothing, by scancode, and the extended ones that follow 0xe0.
  static NAMED = {
    0x01: "Escape", 0x0e: "Backspace", 0x0f: "Tab", 0x1c: "Enter", 0x1d: "Control",
    0x2a: "Shift", 0x36: "Shift", 0x38: "Alt", 0x3a: "CapsLock",
    0x3b: "F1", 0x3c: "F2", 0x3d: "F3", 0x3e: "F4", 0x3f: "F5",
    0x40: "F6", 0x41: "F7", 0x42: "F8", 0x43: "F9", 0x44: "F10",
    0x57: "F11", 0x58: "F12",
  };

  static EXTENDED = {
    0x1c: "Enter", 0x1d: "Control", 0x38: "Alt", 0x47: "Home", 0x48: "ArrowUp",
    0x49: "PageUp", 0x4b: "ArrowLeft", 0x4d: "ArrowRight", 0x4f: "End",
    0x50: "ArrowDown", 0x51: "PageDown", 0x52: "Insert", 0x53: "Delete",
  };

  #prefix = false;

  constructor(input) {
    this.input = input;
  }

  handle(scancode) {
    if (scancode === 0xe0) {
      this.#prefix = true;
      return;
    }
    const isExtended = this.#prefix;
    this.#prefix = false;
    const released = (scancode & 0x80) !== 0;
    const code = scancode & 0x7f;
    const name = isExtended ? Keyboard.EXTENDED[code] : Keyboard.NAMED[code];
    const input = this.input;
    const mods = input.modifiers;
    let key = name;
    let text = "";
    if (!key) {
      const pair = input.layout && input.layout.keys[code];
      if (!pair) {
        return;
      }
      const letter = pair[0] !== pair[1] && pair[0].toUpperCase() === pair[1] && pair[0] !== pair[0].toUpperCase();
      const upper = letter ? mods.shift !== mods.caps : mods.shift;
      key = upper ? pair[1] : pair[0];
      text = key;
    } else if (key === "Enter") {
      text = "\n";
    } else if (key === "Tab") {
      text = "\t";
    }
    const id = (isExtended ? "E" : "") + code;
    const flag = { Shift: "shift", Control: "ctrl", Alt: "alt" }[key];
    if (released) {
      input.down.delete(id);
      if (flag) mods[flag] = false;
    } else {
      const repeat = input.down.has(id);
      input.down.add(id);
      if (flag) mods[flag] = true;
      if (key === "CapsLock" && !repeat) mods.caps = !mods.caps;
    }
    input.emit(released ? "keyup" : "keydown", {
      key, text, code: id, shift: mods.shift, ctrl: mods.ctrl, alt: mods.alt, caps: mods.caps,
    });
  }
}

export class Mouse {
  #packet = [];
  #wheel = false;

  constructor(input, screen) {
    this.input = input;
    this.screen = screen;
  }

  // Enables the second port and the mouse. Returns false when there is none.
  start() {
    Ps2Controller.command(0xa8);
    Ps2Controller.command(0x20);
    let config = Ps2Controller.read();
    if (config < 0) return false;
    config = (config | 0x03) & ~0x30;
    Ps2Controller.command(0x60);
    Ps2Controller.write(config);
    if (Ps2Controller.toMouse(0xf6) !== 0xfa) return false;
    // Sampling at 200, 100 and 80 per second in this order asks a mouse with a wheel to say so.
    for (const rate of [200, 100, 80]) {
      Ps2Controller.toMouse(0xf3);
      Ps2Controller.toMouse(rate);
    }
    Ps2Controller.toMouse(0xf2);
    this.#wheel = Ps2Controller.read() === 3;
    return Ps2Controller.toMouse(0xf4) === 0xfa;
  }

  handle(byte) {
    const size = this.#wheel ? 4 : 3;
    if (this.#packet.length === 0 && (byte & 8) === 0) {
      return; // out of step, wait for the first byte of a packet
    }
    this.#packet.push(byte);
    if (this.#packet.length < size) return;
    const [flags, rx, ry, rz] = this.#packet.splice(0, size);
    if (flags & 0xc0) return; // overflow, the movement is not reliable
    const dx = flags & 0x10 ? rx - 256 : rx;
    const dy = flags & 0x20 ? ry - 256 : ry;
    const buttons = flags & 7;
    const input = this.input;
    const pointer = input.pointer;
    pointer.x += dx;
    pointer.y -= dy;
    if (this.screen) {
      pointer.x = Math.max(0, Math.min(this.screen.width - 1, pointer.x));
      pointer.y = Math.max(0, Math.min(this.screen.height - 1, pointer.y));
    }
    if (dx || dy) {
      input.emit("mousemove", { x: pointer.x, y: pointer.y, dx, dy: -dy, buttons });
    }
    const changed = buttons ^ pointer.buttons;
    pointer.buttons = buttons;
    for (let bit = 0; bit < 3; bit++) {
      if (changed & (1 << bit)) {
        input.emit(buttons & (1 << bit) ? "mousedown" : "mouseup", {
          x: pointer.x, y: pointer.y, button: bit, buttons,
        });
      }
    }
    if (this.#wheel) {
      const z = rz & 0x08 ? (rz & 0x0f) - 16 : rz & 0x0f;
      if (z) input.emit("wheel", { x: pointer.x, y: pointer.y, delta: z });
    }
  }
}

// What the rest of the system sees, the state of both devices and their events.
export class InputManager extends EventEmitter {
  constructor() {
    super();
    // No layout until a pack is registered, keys that print wait for one.
    this.layout = null;
    // Position of the pointer, kept inside the screen when there is one.
    this.pointer = { x: 0, y: 0, buttons: 0 };
    // The keys that are down right now, by code.
    this.down = new Set();
    this.modifiers = { shift: false, ctrl: false, alt: false, caps: false };
    this.echo = false;
    this.moved = false;
    const screen = Kernel.display.info();
    if (screen) {
      this.pointer.x = screen.width >> 1;
      this.pointer.y = screen.height >> 1;
    }
    this.keyboard = new Keyboard(this);
    this.mouse = new Mouse(this, screen);
    this.hasMouse = false;
  }

  // Uses an installed layout, throws when there is no such pack.
  setLayout(name) {
    const layout = layouts.get(name);
    if (!layout) {
      throw new RangeError("unknown layout " + name);
    }
    this.layout = layout;
  }

  // Uses the layout wanted, or the fallback of the registry when it is not installed.
  useLayout(name) {
    this.layout = layouts.pick(name);
    return this.layout;
  }

  start() {
    Ps2Controller.flush();
    this.hasMouse = this.mouse.start();
    interrupts.on(1, (code) => this.keyboard.handle(code));
    if (this.hasMouse) {
      interrupts.on(12, (byte) => this.mouse.handle(byte));
    }
    // While there is no shell the events are echoed, so a person at the machine sees that input works.
    this.echo = true;
    this.on("keydown", (e) => {
      if (this.echo && e.text) console.log("key", JSON.stringify(e.text));
    });
    this.on("mousedown", (e) => {
      if (this.echo) console.log("mouse button", e.button, "at", e.x, e.y);
    });
    this.on("mousemove", (e) => {
      if (this.echo && !this.moved) {
        this.moved = true;
        console.log("mouse moved to", e.x, e.y);
      }
    });
  }
}

export const input = new InputManager();
input.start();
