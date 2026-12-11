# Input

`kernel/input.js` is the PS/2 keyboard and mouse driver, written in JavaScript. It is loaded after `kernel/boot.js` and registers its handlers with `Interrupts.on(irq, handler)`. The code is organized in classes, `Ps2Controller`, `Keyboard`, `Mouse`, `KeyboardLayout` and `InputManager`, and `Input` is the manager.

## Keyboard

The driver decodes scancode set 1, including the 0xE0 prefix, and tracks shift, ctrl, alt and caps lock. Layouts are tables of overrides on top of the US layout. `Input.setLayout("it")` selects the Italian one and `Input.layout.name` tells which is active.

## Mouse

The driver starts the controller, enables the second port and its interrupt, detects the scroll wheel and reads 3 or 4 byte packets. The pointer position is kept inside the screen size reported by `Kernel.display.info()`.

## Events

`Input.on(type, handler)` and `Input.off(type, handler)` manage listeners.

| Type | Payload |
| --- | --- |
| keydown, keyup | `{ key, text, code, shift, ctrl, alt, caps }` |
| mousemove | `{ x, y, dx, dy }` |
| mousedown, mouseup | `{ button, x, y }` |
| wheel | `{ delta, x, y }` |

`Input.pointer`, `Input.down` and `Input.modifiers` hold the current state.
