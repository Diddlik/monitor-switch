import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { button, el, replaceKeepingFocus, toggle } from "./dom";
import { shortcutFrom, shortcutLabel } from "./shortcut";
import type { Language, Texts } from "./texts";

type MonitorSettings = {
  pcInput: number | null;
  otherInput: number | null;
  rule: boolean;
  inputNames: Record<string, string>;
};

type MonitorView = {
  id: string;
  name: string;
  inputs: { code: number; name: string }[];
  settings: MonitorSettings;
};

type SettingsView = {
  monitors: MonitorView[];
  hotkey: string | null;
  hotkeyMonitor: string;
  autostart: boolean;
  apiEnabled: boolean;
  apiPort: number;
  apiKey: string;
  apiError: string | null;
  version: string;
};

export async function showSettings(
  app: HTMLElement,
  t: Texts,
  language: Language,
): Promise<void> {
  let view: SettingsView;
  let keyVisible = false;
  let recording = false;
  /** Beim Neuzeichnen verlieren alte Elemente den Fokus, das ist keine Eingabe. */
  let rendering = false;
  /** Aufgeklappte Eingangsnamen, damit sie beim Neuzeichnen offen bleiben. */
  const openNames = new Set<string>();
  /** Fehler je Bereich, bis zur nächsten gelungenen Änderung dort. */
  const errors = new Map<string, string>();

  async function change(
    section: string,
    command: string,
    args: Record<string, unknown>,
  ): Promise<void> {
    try {
      view = await invoke<SettingsView>(command, args);
      errors.delete(section);
    } catch (error) {
      const code = (error as { code?: string } | null)?.code;
      const known: Record<string, string> = {
        hotkey_in_use: t.hotkeyInUse,
        hotkey_invalid: t.hotkeyInvalid,
      };
      errors.set(section, known[code ?? ""] ?? t.saveFailed);
    }
    render();
  }

  function fail(section: string, message: string): void {
    errors.set(section, message);
    render();
  }

  function errorLine(section: string): HTMLElement {
    const line = el("p", "error", errors.get(section) ?? "");
    line.setAttribute("role", "alert");
    return line;
  }

  function field(label: string, control: HTMLElement): HTMLElement {
    const row = el("label", "field");
    row.append(el("span", undefined, label), control);
    return row;
  }

  function select(
    id: string,
    options: [string, string][],
    value: string,
    onChange: (value: string) => void,
  ): HTMLSelectElement {
    const node = el("select");
    node.id = id;
    for (const [key, label] of options) {
      const option = el("option", undefined, label);
      option.value = key;
      node.append(option);
    }
    node.value = value;
    node.addEventListener("change", () => onChange(node.value));
    return node;
  }

  /** Übernimmt eine Eingabe beim Verlassen des Feldes und mit der Eingabetaste. */
  function onCommit(
    box: HTMLInputElement,
    saved: string,
    save: (value: string) => void,
  ): void {
    const commit = (): void => {
      if (!rendering && box.value !== saved) save(box.value);
    };
    box.addEventListener("blur", commit);
    box.addEventListener("keydown", (event) => {
      if (event.key === "Enter") commit();
    });
  }

  function monitorCard(monitor: MonitorView): HTMLElement {
    const { id, settings } = monitor;
    const card = el("article", "card");
    const heading = el("h3", undefined, monitor.name);
    heading.title = id;
    card.append(heading);

    const save = (part: Partial<MonitorSettings>): void => {
      const next = { ...settings, ...part };
      if (next.rule && next.pcInput === null) return fail(id, t.ruleNeedsPc);
      if (next.pcInput !== null && next.pcInput === next.otherInput)
        return fail(id, t.sameInput);
      void change(id, "save_monitor", { monitorId: id, settings: next });
    };
    const options: [string, string][] = [
      ["", t.none],
      ...monitor.inputs.map(({ code, name }): [string, string] => {
        const own = settings.inputNames[code];
        return [String(code), own ? `${own} (${name})` : name];
      }),
    ];
    const inputSelect = (part: "pcInput" | "otherInput"): HTMLElement =>
      select(
        `${id}:${part}`,
        options,
        settings[part] === null ? "" : String(settings[part]),
        (value) => save({ [part]: value === "" ? null : Number(value) }),
      );
    card.append(
      field(t.pcInput, inputSelect("pcInput")),
      field(t.otherInput, inputSelect("otherInput")),
      toggle(`${id}:rule`, t.rule, settings.rule, (rule) => save({ rule })),
    );

    const names = el("details");
    names.open = openNames.has(id);
    names.addEventListener("toggle", () => {
      if (names.open) openNames.add(id);
      else openNames.delete(id);
    });
    const summary = el("summary", undefined, t.inputNames);
    summary.id = `${id}:names`;
    names.append(summary);
    for (const { code, name } of monitor.inputs) {
      const box = el("input");
      box.type = "text";
      box.id = `${id}:name:${code}`;
      box.maxLength = 40;
      box.placeholder = name;
      box.value = settings.inputNames[code] ?? "";
      onCommit(box, box.value, (own) =>
        save({ inputNames: { ...settings.inputNames, [code]: own } }),
      );
      names.append(field(name, box));
    }
    card.append(names, errorLine(id));
    return card;
  }

  function hotkeyCard(): HTMLElement {
    const card = el("article", "card");
    card.append(el("p", "hint", t.hotkeyHint));
    const save = (keys: string | null, monitor = view.hotkeyMonitor): void =>
      void change("hotkey", "set_hotkey", { keys, monitor });

    const row = el("div", "row");
    const label = recording
      ? t.hotkeyPress
      : view.hotkey
        ? shortcutLabel(view.hotkey, language === "de")
        : t.hotkeyNone;
    const record = button(t.hotkeyRecord, () => setRecording(true));
    record.id = "hotkey:record";
    record.addEventListener("blur", () => {
      if (!rendering) setRecording(false);
    });
    record.addEventListener("keydown", (event) => {
      if (!recording) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") return setRecording(false);
      const keys = shortcutFrom(event);
      if (!keys) return;
      setRecording(false);
      save(keys);
    });
    row.append(el("output", recording ? "keys recording" : "keys", label), record);
    if (view.hotkey && !recording) {
      const clear = button(t.hotkeyClear, () => save(null));
      clear.id = "hotkey:clear";
      row.append(clear);
    }
    card.append(row);
    // Nur Monitore, bei denen beide Eingänge bekannt sind, lassen sich umschalten.
    const usable = view.monitors.filter(
      ({ id, settings }) =>
        id === view.hotkeyMonitor ||
        (settings.pcInput !== null && settings.otherInput !== null),
    );
    if (usable.length > 1)
      card.append(
        field(
          t.hotkeyMonitor,
          select(
            "hotkey:monitor",
            usable.map(({ id, name }) => [id, name]),
            view.hotkeyMonitor,
            (monitor) => save(view.hotkey, monitor),
          ),
        ),
      );
    card.append(errorLine("hotkey"));
    return card;
  }

  function setRecording(active: boolean): void {
    if (recording === active) return;
    recording = active;
    void invoke("capture_hotkey", { active });
    render();
    if (active) document.getElementById("hotkey:record")?.focus();
  }

  function apiCard(): HTMLElement {
    const card = el("article", "card");
    card.append(
      el("p", "hint", t.apiHint),
      toggle("api:enabled", t.apiEnabled, view.apiEnabled, (enabled) => {
        void change("api", "set_api", { enabled, port: view.apiPort });
      }),
    );
    if (view.apiEnabled) {
      const port = el("input");
      port.type = "number";
      port.id = "api:port";
      port.min = "1024";
      port.max = "65535";
      port.value = String(view.apiPort);
      onCommit(port, port.value, (text) => {
        const value = Number(text);
        if (!Number.isInteger(value) || value < 1024 || value > 65535)
          return fail("api", t.portInvalid);
        void change("api", "set_api", { enabled: true, port: value });
      });
      const key = el("input", "secret");
      key.id = "api:key";
      key.type = keyVisible ? "text" : "password";
      key.readOnly = true;
      key.value = view.apiKey;
      card.append(field(t.port, port), field(t.key, key));

      const row = el("div", "row end");
      const visible = button(keyVisible ? t.hide : t.show, () => {
        keyVisible = !keyVisible;
        render();
      });
      visible.id = "api:show";
      const copy = button(t.copy, () => {
        void navigator.clipboard.writeText(view.apiKey).then(
          () => (copy.textContent = t.copied),
          () => fail("api", t.saveFailed),
        );
      });
      copy.id = "api:copy";
      // Erst der zweite Klick erneuert, weil danach alle Skripte den neuen Schlüssel brauchen.
      const renew = button(t.renew, () => {
        if (renew.textContent === t.renewConfirm)
          void change("api", "renew_api_key", {});
        else renew.textContent = t.renewConfirm;
      });
      renew.id = "api:renew";
      renew.title = t.renewHint;
      renew.addEventListener("blur", () => (renew.textContent = t.renew));
      row.append(visible, copy, renew);
      card.append(row);
    }
    if (view.apiError && !errors.has("api"))
      card.append(el("p", "error", t.apiFailed));
    card.append(errorLine("api"));
    return card;
  }

  function render(): void {
    rendering = true;
    try {
      draw();
    } finally {
      rendering = false;
    }
  }

  function draw(): void {
    const general = el("article", "card");
    general.append(
      toggle("autostart", t.autostart, view.autostart, (enabled) => {
        void change("general", "set_autostart", { enabled });
      }),
      errorLine("general"),
    );
    replaceKeepingFocus(
      app,
      el("h1", undefined, t.settings),
      el("h2", undefined, t.monitors),
      ...(view.monitors.length > 0
        ? view.monitors.map(monitorCard)
        : [el("p", "status", t.noMonitors)]),
      el("h2", undefined, t.hotkey),
      hotkeyCard(),
      el("h2", undefined, t.general),
      general,
      el("h2", undefined, t.api),
      apiCard(),
      el("p", "status", `${t.version} ${view.version}`),
    );
  }

  view = await invoke<SettingsView>("get_settings");
  render();
  await listen("reload", async () => {
    const next = await invoke<SettingsView>("get_settings");
    if (JSON.stringify(next) === JSON.stringify(view)) return;
    view = next;
    render();
  });
}
