type KeyPress = Pick<
  KeyboardEvent,
  "ctrlKey" | "altKey" | "shiftKey" | "metaKey" | "code" | "keyCode"
>;

const OTHER_KEYS =
  /^(F([1-9]|1\d|2[0-4])|Arrow(Up|Down|Left|Right)|Numpad\d|Space|Home|End|PageUp|PageDown|Insert|Delete)$/;

/**
 * Taste in der Schreibweise der App. Buchstaben und Ziffern kommen aus `keyCode`:
 * Windows belegt Hotkeys nach dem Zeichen und nicht nach der Lage der Taste, auf
 * deutschen Tastaturen wären Y und Z sonst vertauscht.
 */
function keyName(press: KeyPress): string | null {
  const { keyCode, code } = press;
  if (keyCode >= 65 && keyCode <= 90)
    return `Key${String.fromCharCode(keyCode)}`;
  if (keyCode >= 48 && keyCode <= 57)
    return `Digit${String.fromCharCode(keyCode)}`;
  return OTHER_KEYS.test(code) ? code : null;
}

/** Kombination oder `null`, solange sie unvollständig oder ungeeignet ist. */
export function shortcutFrom(press: KeyPress): string | null {
  const key = keyName(press);
  if (!key) return null;
  // Ohne Strg, Alt oder Win würde der Hotkey normales Tippen abfangen.
  const strong = press.ctrlKey || press.altKey || press.metaKey;
  if (!strong && !/^F(1[3-9]|2[0-4])$/.test(key)) return null;
  const parts: string[] = [];
  if (press.ctrlKey) parts.push("Ctrl");
  if (press.altKey) parts.push("Alt");
  if (press.shiftKey) parts.push("Shift");
  if (press.metaKey) parts.push("Super");
  return [...parts, key].join("+");
}

/** Lesbare Fassung, z. B. `Strg + Alt + M`. */
export function shortcutLabel(keys: string, german: boolean): string {
  const names: Record<string, string> = {
    Ctrl: german ? "Strg" : "Ctrl",
    Shift: german ? "Umschalt" : "Shift",
    Super: "Win",
    ArrowUp: "↑",
    ArrowDown: "↓",
    ArrowLeft: "←",
    ArrowRight: "→",
  };
  return keys
    .split("+")
    .map(
      (part) =>
        names[part] ??
        part.replace(/^(Key|Digit)/, "").replace(/^Numpad/, "Num "),
    )
    .join(" + ");
}
