// The US keyboard layout. A layout pack is a plain object that gives, for the
// keys of a scancode set 1 keyboard, the normal and the shifted character.
// The driver in kernel/input.js knows nothing about any layout, packs are
// registered with layouts.register and can be installed later with
// layouts.install(path).
//
// rows lists runs of keys as the first scancode, the normal characters and the
// shifted ones. keys sets single keys by scancode. base names a pack to start
// from, whatever this pack sets wins over it.

export default {
  name: "us",
  label: "English (US)",
  rows: [
    [0x02, "1234567890-=", "!@#$%^&*()_+"],
    [0x10, "qwertyuiop[]", "QWERTYUIOP{}"],
    [0x1e, "asdfghjkl;'`", 'ASDFGHJKL:"~'],
    [0x2b, "\\zxcvbnm,./", "|ZXCVBNM<>?"],
  ],
  keys: {
    0x39: [" ", " "],
  },
};
