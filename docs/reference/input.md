# Input

`kernel/input.js` is the PS/2 keyboard and mouse driver, written in JavaScript. It registers its handlers with `interrupts.on(irq, handler)` from `kernel/interrupts.js`. The code is organized in classes, `Ps2Controller`, `Keyboard`, `Mouse`, `KeyboardLayout` and `InputManager`, and `input` is the manager, exported by the module as `import { input } from "./input.js"`.

## Keyboard

The driver decodes scancode set 1, including the 0xE0 prefix, and tracks shift, ctrl, alt and caps lock. Layouts are tables of overrides on top of the US layout. `input.setLayout("it")` selects the Italian one and `input.layout.name` tells which is active.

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
