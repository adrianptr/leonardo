// Keyboard and mouse driver for the PS/2 controller.
//
// The keyboard sends scancodes of set 1 and the mouse sends packets of three
// or four bytes. This file turns them into events that the rest of the system
// listens for through Input.on. It is the only place that knows about the
// controller, a USB driver can later produce the same events.

const DATA = 0x60;
const STATUS = 0x64;
const COMMAND = 0x64;

const listeners = new Map();

const Input = {
  layout: "us",
  // Position of the pointer, kept inside the screen when there is one.
  pointer: { x: 0, y: 0, buttons: 0 },
  // The keys that are down right now, by code.
  down: new Set(),
  modifiers: { shift: false, ctrl: false, alt: false, caps: false },

  on(type, handler) {
    if (!listeners.has(type)) {
      listeners.set(type, new Set());
    }
    listeners.get(type).add(handler);
  },

  off(type, handler) {
    const set = listeners.get(type);
    if (set) {
      set.delete(handler);
    }
  },

  emit(type, event) {
    event.type = type;
    const set = listeners.get(type);
    if (set) {
      for (const handler of [...set]) {
        handler(event);
      }
    }
  },

  setLayout(name) {
    if (!layouts[name]) {
      throw new RangeError("unknown layout " + name);
    }
    Input.layout = name;
  },
};

// Keyboard layouts

// Printable keys by scancode, as the normal and the shifted character.
const us = [];
const row = (first, normal, shifted) => {
  for (let i = 0; i < normal.length; i++) {
    us[first + i] = [normal[i], shifted[i]];
  }
};
row(0x02, "1234567890-=", "!@#$%^&*()_+");
row(0x10, "qwertyuiop[]", "QWERTYUIOP{}");
row(0x1e, "asdfghjkl;'`", "ASDFGHJKL:\"~");
row(0x2b, "\\zxcvbnm,./", "|ZXCVBNM<>?");
us[0x39] = [" ", " "];

const italian = us.slice();
const overrides = {
  0x03: ["2", '"'], 0x04: ["3", "£"], 0x07: ["6", "&"], 0x08: ["7", "/"],
  0x09: ["8", "("], 0x0a: ["9", ")"], 0x0b: ["0", "="], 0x0c: ["'", "?"],
  0x0d: ["ì", "^"], 0x1a: ["è", "é"], 0x1b: ["+", "*"], 0x27: ["ò", "ç"],
  0x28: ["à", "°"], 0x29: ["\\", "|"], 0x2b: ["ù", "§"], 0x33: [",", ";"],
  0x34: [".", ":"], 0x35: ["-", "_"], 0x56: ["<", ">"],
};
for (const code of Object.keys(overrides)) {
  italian[Number(code)] = overrides[code];
}

const layouts = { us, it: italian };

// Keys that print nothing, by scancode, and the extended ones that follow 0xe0.
const named = {
  0x01: "Escape", 0x0e: "Backspace", 0x0f: "Tab", 0x1c: "Enter", 0x1d: "Control",
  0x2a: "Shift", 0x36: "Shift", 0x38: "Alt", 0x3a: "CapsLock",
  0x3b: "F1", 0x3c: "F2", 0x3d: "F3", 0x3e: "F4", 0x3f: "F5",
  0x40: "F6", 0x41: "F7", 0x42: "F8", 0x43: "F9", 0x44: "F10",
  0x57: "F11", 0x58: "F12",
};
const extended = {
  0x1c: "Enter", 0x1d: "Control", 0x38: "Alt", 0x47: "Home", 0x48: "ArrowUp",
  0x49: "PageUp", 0x4b: "ArrowLeft", 0x4d: "ArrowRight", 0x4f: "End",
  0x50: "ArrowDown", 0x51: "PageDown", 0x52: "Insert", 0x53: "Delete",
};

let prefix = false;

function keyboard(scancode) {
  if (scancode === 0xe0) {
    prefix = true;
    return;
  }
  const isExtended = prefix;
  prefix = false;
  const released = (scancode & 0x80) !== 0;
  const code = scancode & 0x7f;
  const name = isExtended ? extended[code] : named[code];
  const mods = Input.modifiers;
  let key = name;
  let text = "";
  if (!key) {
    const pair = layouts[Input.layout][code];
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
  if (released) {
    Input.down.delete(id);
    if (key === "Shift") mods.shift = false;
    if (key === "Control") mods.ctrl = false;
    if (key === "Alt") mods.alt = false;
  } else {
    const repeat = Input.down.has(id);
    Input.down.add(id);
    if (key === "Shift") mods.shift = true;
    if (key === "Control") mods.ctrl = true;
    if (key === "Alt") mods.alt = true;
    if (key === "CapsLock" && !repeat) mods.caps = !mods.caps;
  }
  Input.emit(released ? "keyup" : "keydown", {
    key, text, code: id, shift: mods.shift, ctrl: mods.ctrl, alt: mods.alt, caps: mods.caps,
  });
}

// The controller

function waitInput() {
  for (let i = 0; i < 100000; i++) {
    if ((Kernel.io.inb(STATUS) & 2) === 0) return true;
  }
  return false;
}

function waitOutput() {
  for (let i = 0; i < 100000; i++) {
    if (Kernel.io.inb(STATUS) & 1) return true;
  }
  return false;
}

function read() {
  return waitOutput() ? Kernel.io.inb(DATA) : -1;
}

function command(value) {
  waitInput();
  Kernel.io.outb(COMMAND, value);
}

function toMouse(value) {
  command(0xd4);
  waitInput();
  Kernel.io.outb(DATA, value);
  return read();
}

let wheel = false;

function startMouse() {
  command(0xa8);
  command(0x20);
  let config = read();
  if (config < 0) return false;
  config = (config | 0x03) & ~0x30;
  command(0x60);
  waitInput();
  Kernel.io.outb(DATA, config);
  if (toMouse(0xf6) !== 0xfa) return false;
  // Sampling at 200, 100 and 80 per second in this order asks a mouse with a wheel to say so.
  for (const rate of [200, 100, 80]) {
    toMouse(0xf3);
    toMouse(rate);
  }
  toMouse(0xf2);
  wheel = read() === 3;
  return toMouse(0xf4) === 0xfa;
}

const packet = [];

function mouse(byte) {
  const size = wheel ? 4 : 3;
  if (packet.length === 0 && (byte & 8) === 0) {
    return; // out of step, wait for the first byte of a packet
  }
  packet.push(byte);
  if (packet.length < size) return;
  const [flags, rx, ry, rz] = packet.splice(0, size);
  if (flags & 0xc0) return; // overflow, the movement is not reliable
  const dx = flags & 0x10 ? rx - 256 : rx;
  const dy = flags & 0x20 ? ry - 256 : ry;
  const buttons = flags & 7;
  const pointer = Input.pointer;
  pointer.x += dx;
  pointer.y -= dy;
  if (screen) {
    pointer.x = Math.max(0, Math.min(screen.width - 1, pointer.x));
    pointer.y = Math.max(0, Math.min(screen.height - 1, pointer.y));
  }
  if (dx || dy) {
    Input.emit("mousemove", { x: pointer.x, y: pointer.y, dx, dy: -dy, buttons });
  }
  const changed = buttons ^ pointer.buttons;
  pointer.buttons = buttons;
  for (let bit = 0; bit < 3; bit++) {
    if (changed & (1 << bit)) {
      Input.emit(buttons & (1 << bit) ? "mousedown" : "mouseup", {
        x: pointer.x, y: pointer.y, button: bit, buttons,
      });
    }
  }
  if (wheel) {
    const z = rz & 0x08 ? (rz & 0x0f) - 16 : rz & 0x0f;
    if (z) Input.emit("wheel", { x: pointer.x, y: pointer.y, delta: z });
  }
}

const screen = Kernel.display.info();
if (screen) {
  Input.pointer.x = screen.width >> 1;
  Input.pointer.y = screen.height >> 1;
}

// Throw away what the firmware left in the buffer, then start both devices.
for (let i = 0; i < 16 && Kernel.io.inb(STATUS) & 1; i++) {
  Kernel.io.inb(DATA);
}
Input.mouse = startMouse();
onInterrupt(1, keyboard);
if (Input.mouse) {
  onInterrupt(12, mouse);
}

// While there is no shell the events are echoed, so a person at the machine sees that input works.
Input.echo = true;
Input.on("keydown", (e) => {
  if (Input.echo && e.text) console.log("key", JSON.stringify(e.text));
});
Input.on("mousedown", (e) => {
  if (Input.echo) console.log("mouse button", e.button, "at", e.x, e.y);
});
Input.on("mousemove", (e) => {
  if (Input.echo && !Input.moved) {
    Input.moved = true;
    console.log("mouse moved to", e.x, e.y);
  }
});

globalThis.Input = Input;
