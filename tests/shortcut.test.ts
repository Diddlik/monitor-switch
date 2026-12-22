import assert from "node:assert/strict";
import { test } from "node:test";
import { shortcutFrom, shortcutLabel } from "../src/shortcut.ts";

const press = (code: string, keyCode: number, mods = "") => ({
  code,
  keyCode,
  ctrlKey: mods.includes("c"),
  altKey: mods.includes("a"),
  shiftKey: mods.includes("s"),
  metaKey: mods.includes("w"),
});

test("builds combinations in a fixed order", () => {
  assert.equal(shortcutFrom(press("KeyM", 77, "ac")), "Ctrl+Alt+KeyM");
  assert.equal(shortcutFrom(press("Digit1", 49, "ws")), "Shift+Super+Digit1");
});

test("uses the letter and not the position on German keyboards", () => {
  assert.equal(shortcutFrom(press("KeyY", 90, "c")), "Ctrl+KeyZ");
});

test("rejects what would get in the way of typing", () => {
  assert.equal(shortcutFrom(press("KeyM", 77)), null);
  assert.equal(shortcutFrom(press("KeyM", 77, "s")), null);
  assert.equal(shortcutFrom(press("F5", 116)), null);
  assert.equal(shortcutFrom(press("ControlLeft", 17, "c")), null);
  assert.equal(shortcutFrom(press("F13", 124)), "F13");
});

test("shows readable names", () => {
  assert.equal(shortcutLabel("Ctrl+Alt+KeyM", true), "Strg + Alt + M");
  assert.equal(shortcutLabel("Shift+Super+Digit1", false), "Shift + Win + 1");
});
