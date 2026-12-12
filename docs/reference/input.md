# Input

`kernel/input.js` is the PS/2 keyboard and mouse driver, written in JavaScript. It registers its handlers with `interrupts.on(irq, handler)` from `kernel/interrupts.js`. The code is organized in classes, `Ps2Controller`, `Keyboard`, `Mouse`, `KeyboardLayout` and `InputManager`, and `input` is the manager, exported by the module as `import { input } from "./input.js"`.

## Keyboard

The driver decodes scancode set 1, including the 0xE0 prefix, and tracks shift, ctrl, alt and caps lock. The driver has no layouts of its own, they are packs, see below. `input.setLayout("it")` selects an installed layout and throws when it is missing, `input.useLayout("it")` falls back to `layouts.fallback` instead, and `input.layout.name` tells which is active. Until a layout is set, keys that print do nothing.

## Layout packs

A layout pack is a JSON file outside the driver, it only describes keys and runs no code. Every pack stands on its own and does not build on another one. The packs are in `system/layouts`. The boot image carries only `us.json`, the fallback, which `kernel/main.js` registers through `Kernel.resources()` and `Kernel.resource(name)`. `kernel/startup.js` loads every other file of `/system/layouts` on the system partition once it is mounted, so adding a layout is copying a file there. Scancodes are written in decimal because JSON has no hexadecimal.

| Field | Meaning |
| --- | --- |
| name | The short name, such as `us` |
| label | The name shown to people, such as `Italiano` |
| rows | Optional, a list of `[first scancode, normal characters, shifted characters]` runs |
| keys | Optional, single keys by scancode as `[normal, shifted]` |

`layouts` is the `LayoutRegistry` exported by `kernel/input.js`.

| Member | Meaning |
| --- | --- |
| layouts.register(pack) | Adds or replaces a pack |
| layouts.load(text) | Registers a pack from the text of a JSON file, returns its name |
| layouts.install(path) | Reads a JSON pack from a volume and registers it, returns its name |
| layouts.get(name), layouts.has(name), layouts.names() | Look at what is installed |
| layouts.pick(name) | The layout wanted, or the fallback when it is not installed |
| layouts.fallback | The layout to use when a wanted one is missing, `us` until the setup chooses the one of the install language |

## Mouse

The driver starts the controller, enables the second port and its interrupt, detects the scroll wheel and reads 3 or 4 byte packets. The pointer position is kept inside the screen size reported by `Kernel.display.info()`.

## Events

`input.on(type, handler)` and `input.off(type, handler)` manage listeners.

| Type | Payload |
| --- | --- |
| keydown, keyup | `{ key, text, code, shift, ctrl, alt, caps }` |
| mousemove | `{ x, y, dx, dy }` |
| mousedown, mouseup | `{ button, x, y }` |
| wheel | `{ delta, x, y }` |

`input.pointer`, `input.down` and `input.modifiers` hold the current state.
