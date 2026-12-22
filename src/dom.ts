export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function button(
  text: string,
  onClick: () => void,
  className = "button",
): HTMLButtonElement {
  const node = el("button", className, text);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

/** Schalter im Windows-Stil. Technisch eine Checkbox, also mit Tastatur bedienbar. */
export function toggle(
  id: string,
  label: string,
  checked: boolean,
  onChange: (checked: boolean, box: HTMLInputElement) => void,
): HTMLLabelElement {
  const row = el("label", "toggle");
  const box = el("input");
  box.type = "checkbox";
  box.id = id;
  box.setAttribute("role", "switch");
  box.checked = checked;
  box.addEventListener("change", () => onChange(box.checked, box));
  row.append(el("span", undefined, label), box);
  return row;
}

const isTextBox = (node: Element | null): node is HTMLInputElement =>
  node instanceof HTMLInputElement &&
  ["text", "number"].includes(node.type) &&
  !node.readOnly;

/** Tauscht den Inhalt und lässt Tastaturfokus und angefangene Eingabe stehen. */
export function replaceKeepingFocus(parent: Element, ...nodes: Node[]): void {
  const focused = document.activeElement;
  const id = focused && parent.contains(focused) ? focused.id : "";
  parent.replaceChildren(...nodes);
  if (!id) return;
  const next = document.getElementById(id);
  if (isTextBox(focused) && isTextBox(next)) next.value = focused.value;
  next?.focus({ preventScroll: true });
}
