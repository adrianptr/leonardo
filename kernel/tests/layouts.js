// Checks that keyboard layouts are packs outside the driver. The system packs
// work, a pack that is not installed falls back, and a pack written to the
// data volume can be installed and used.

import { scan } from "../disks.js";
import { input, layouts } from "../input.js";
import { vfs } from "../vfs.js";

const FOLDER = "/data/layouts";

const PACK = `
export default {
  name: "test",
  label: "Test",
  base: "it",
  keys: { 0x10: ["ä", "Ä"] },
};
`;

// Presses and releases a key and returns the text it printed.
function type(code) {
  let text = "";
  const listener = (event) => {
    text = event.text;
  };
  input.on("keydown", listener);
  input.keyboard.handle(code);
  input.keyboard.handle(code | 0x80);
  input.off("keydown", listener);
  return text;
}

scan.onDone.push(() => {
  const echo = input.echo;
  input.echo = false;
  const before = input.layout;
  const failed = (why) => console.log("Layouts failed", why);
  input.setLayout("us");
  const us = type(0x10) + type(0x28);
  input.setLayout("it");
  const it = type(0x10) + type(0x28);
  const missing = layouts.pick("zz").name;
  if (us !== "q'" || it !== "qà" || missing !== layouts.fallback) {
    failed(us + " " + it + " " + missing);
    return;
  }
  if (!vfs.exists("/data")) {
    input.layout = before;
    input.echo = echo;
    return;
  }
  vfs.mkdir(FOLDER);
  vfs.writeFile(FOLDER + "/test.js", PACK);
  layouts
    .install(FOLDER + "/test.js")
    .then(() => {
      input.setLayout("test");
      const installed = type(0x10) + type(0x28);
      input.layout = before;
      input.echo = echo;
      if (installed !== "äà") {
        failed("installed " + installed);
        return;
      }
      console.log("Layouts ok", layouts.names().join(" "));
    })
    .catch((e) => failed(e.message));
});
