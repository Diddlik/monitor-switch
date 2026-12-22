import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { button, el, replaceKeepingFocus, toggle } from "./dom";
import type { Language, Texts } from "./texts";
import { updateHint } from "./update";
import { MonitorWriter } from "./writer";

type InputOption = { code: number; name: string; isPc?: boolean };

type MonitorInfo = {
  id: string;
  name: string;
  reachable: boolean;
  desktopActive: boolean | null;
  input: InputOption | null;
  inputs: InputOption[];
  brightness: number | null;
  contrast: number | null;
  volume: number | null;
  refreshRateHz: number | null;
  colorPreset: string | null;
  usageHours: number | null;
};

type CommandError = { code: string; message: string };

/** Alles, was die Steuerelemente eines Monitors gemeinsam nutzen. */
type ControlContext = {
  monitorId: string;
  t: Texts;
  writer: MonitorWriter;
  started: (key: string) => void;
  settled: (key: string) => void;
  showError: (message: string) => void;
  reload: () => void;
};

export async function showPopup(
  app: HTMLElement,
  t: Texts,
  language: Language,
): Promise<void> {
  const header = el("header", "header");
  const refreshButton = iconButton("\uE72C", t.refresh, () => void load());
  header.append(
    el("h1", undefined, "Monitor Switch"),
    refreshButton,
    iconButton("\uE713", t.settings, () => void invoke("open_settings")),
  );
  const status = el("p", "status", t.loading);
  status.setAttribute("role", "status");
  const list = el("section", "list");
  const footer = el("footer", "footer");
  app.append(header, await updateHint(t), status, list, footer);

  // Das Fenster ist immer so hoch wie sein Inhalt.
  new ResizeObserver(() => {
    void invoke("fit_popup", { height: app.offsetHeight });
  }).observe(app);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") void invoke("hide_popup");
  });

  // Steuerelemente, die gerade einen Schreibbefehl ausführen. Ein Neuladen
  // darf einen gerade gezogenen Regler nicht zurücksetzen und wartet deshalb.
  const activeControls = new Set<string>();
  let loading = false;
  let reloadPending = false;
  const started = (key: string): void => {
    activeControls.add(key);
  };
  const settled = (key: string): void => {
    activeControls.delete(key);
    if (activeControls.size === 0 && reloadPending) void load();
  };

  async function load(): Promise<void> {
    if (loading || activeControls.size > 0) {
      reloadPending = true;
      return;
    }
    loading = true;
    reloadPending = false;
    refreshButton.disabled = true;
    try {
      const [monitors, paused] = await Promise.all([
        invoke<MonitorInfo[]>("get_monitors"),
        invoke<boolean>("get_paused"),
      ]);
      // Während des Lesens hat jemand etwas verstellt: Der Stand ist veraltet.
      if (activeControls.size > 0) {
        reloadPending = true;
        return;
      }
      status.textContent = monitors.length === 0 ? t.noMonitors : "";
      const reload = (): void => void load();
      replaceKeepingFocus(
        list,
        ...monitors.map((monitor) =>
          renderMonitor(monitor, t, language, started, settled, reload),
        ),
      );
      replaceKeepingFocus(
        footer,
        toggle("automation", t.automation, !paused, (on) => {
          void invoke("set_paused", { paused: !on });
        }),
      );
    } catch (error) {
      list.replaceChildren();
      status.textContent =
        (error as Partial<CommandError> | null)?.code === "no_nvidia"
          ? t.noNvidia
          : t.error;
    } finally {
      loading = false;
      refreshButton.disabled = false;
      if (reloadPending && activeControls.size === 0) void load();
    }
  }

  // Jedes Zeigen des Fensters und jede Änderung von außen lädt neu.
  await listen("reload", () => void load());
  await load();
}

/** Knopf mit einem Zeichen aus der Symbolschrift von Windows. */
function iconButton(
  icon: string,
  label: string,
  onClick: () => void,
): HTMLButtonElement {
  const node = button(icon, onClick, "icon-button");
  node.title = label;
  node.setAttribute("aria-label", label);
  return node;
}

function errorText(error: unknown, t: Texts, fallback: string): string {
  switch ((error as Partial<CommandError> | null)?.code) {
    case "input_not_confirmed":
      return t.inputNotConfirmed;
    case "last_active_monitor":
      return t.lastActiveMonitor;
    case "not_supported":
      return t.notSupported;
    case "monitor_unreachable":
    case "not_found":
      return t.monitorUnreachable;
    default:
      return fallback;
  }
}

function sliderControl(
  { monitorId, t, writer, started, settled, showError }: ControlContext,
  command: "set_brightness" | "set_contrast" | "set_volume",
  label: string,
  initial: number,
): HTMLElement {
  const key = `${monitorId}:${command}`;
  const row = el("div", "control");
  const caption = el("label", undefined, label);
  const slider = el("input");
  slider.type = "range";
  slider.min = "0";
  slider.max = "100";
  slider.id = key;
  caption.htmlFor = key;
  const output = el("output");
  output.htmlFor.add(key);
  row.append(caption, slider, output);

  // Zuletzt vom Monitor gelesener Wert. Bei Fehlern springt der Regler dorthin zurück.
  let confirmed = initial;
  let dragging = false;
  const show = (value: number): void => {
    slider.value = String(value);
    output.textContent = String(value);
  };
  const settle = (): void => {
    if (dragging || writer.busy(key)) return;
    show(confirmed);
    settled(key);
  };
  const release = (): void => {
    if (!dragging) return;
    dragging = false;
    settle();
  };
  show(initial);

  slider.addEventListener("pointerdown", () => {
    dragging = true;
    started(key);
  });
  for (const event of ["pointerup", "pointercancel", "blur"])
    slider.addEventListener(event, release);
  slider.addEventListener("input", () => {
    const value = slider.valueAsNumber;
    output.textContent = String(value);
    started(key);
    writer.submit(
      key,
      async () => {
        try {
          confirmed = await invoke<number>(command, { monitorId, value });
          showError(confirmed === value ? "" : t.notApplied);
        } catch (error) {
          showError(errorText(error, t, t.setFailed));
        }
      },
      settle,
    );
  });
  return row;
}

function inputControl(
  { monitorId, t, writer, started, settled, showError, reload }: ControlContext,
  current: InputOption,
  inputs: InputOption[],
): HTMLElement {
  const key = `${monitorId}:set_input`;
  const group = el("div", "inputs");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", t.input);
  let confirmed = current.code;
  const buttons = inputs.map((input) => {
    const node = button(input.name, () => choose(input.code), "input");
    node.id = `${key}:${input.code}`;
    node.title = input.name;
    group.append(node);
    return { code: input.code, node };
  });
  const show = (selected: number, busy: boolean): void => {
    group.classList.toggle("busy", busy);
    for (const { code, node } of buttons)
      node.setAttribute("aria-pressed", String(code === selected));
  };
  const choose = (inputCode: number): void => {
    if (inputCode === confirmed || writer.busy(key)) return;
    let done = false;
    show(inputCode, true);
    started(key);
    writer.submit(
      key,
      async () => {
        try {
          const input = await invoke<InputOption>("set_input", {
            monitorId,
            inputCode,
          });
          confirmed = input.code;
          done = true;
          showError("");
        } catch (error) {
          showError(errorText(error, t, t.inputFailed));
        }
      },
      () => {
        show(confirmed, false);
        settled(key);
        // Die Automatik kann den Monitor in Windows geschaltet haben.
        if (done) reload();
      },
    );
  };
  show(confirmed, false);
  return group;
}

function desktopControl(
  { monitorId, t, writer, started, settled, showError, reload }: ControlContext,
  active: boolean,
): HTMLElement {
  const key = `${monitorId}:desktop`;
  return toggle(key, t.desktopActive, active, (wanted, box) => {
    if (writer.busy(key)) {
      box.checked = !wanted;
      return;
    }
    let done = false;
    started(key);
    writer.submit(
      key,
      async () => {
        try {
          await invoke("set_desktop_active", { monitorId, active: wanted });
          done = true;
          showError("");
        } catch (error) {
          showError(errorText(error, t, t.desktopFailed));
        }
      },
      () => {
        box.checked = done ? wanted : active;
        settled(key);
        // Die Bildfrequenz gibt es nur für aktive Monitore.
        if (done) reload();
      },
    );
  });
}

function badges(monitor: MonitorInfo, t: Texts): HTMLElement {
  const box = el("div", "badges");
  const { input } = monitor;
  if (!monitor.reachable) box.append(el("span", "badge off", t.unreachable));
  else if (input) {
    const isPc = monitor.inputs.some((i) => i.code === input.code && i.isPc);
    box.append(
      isPc
        ? el("span", "badge pc", t.showsPc)
        : el("span", "badge", `${t.shows} ${input.name}`),
    );
  }
  if (monitor.desktopActive === false)
    box.append(el("span", "badge detached", t.detached));
  return box;
}

function renderMonitor(
  monitor: MonitorInfo,
  t: Texts,
  language: Language,
  started: (key: string) => void,
  settled: (key: string) => void,
  reload: () => void,
): HTMLElement {
  const card = el("article", "card");
  const heading = el("div", "card-header");
  const name = el("h2", undefined, monitor.name);
  name.title = monitor.id;
  heading.append(name, badges(monitor, t));
  card.append(heading);

  const errorLine = el("p", "error");
  errorLine.setAttribute("role", "alert");
  const context: ControlContext = {
    monitorId: monitor.id,
    t,
    writer: new MonitorWriter(),
    started,
    settled,
    reload,
    showError: (message) => {
      errorLine.textContent = message;
    },
  };

  // Werte, die ein Monitor nicht liefert (null), werden ausgeblendet.
  if (monitor.input && monitor.inputs.length > 1)
    card.append(inputControl(context, monitor.input, monitor.inputs));
  for (const [command, label, value] of [
    ["set_brightness", t.brightness, monitor.brightness],
    ["set_contrast", t.contrast, monitor.contrast],
    ["set_volume", t.volume, monitor.volume],
  ] as const)
    if (value !== null)
      card.append(sliderControl(context, command, label, value));
  if (monitor.desktopActive !== null)
    card.append(desktopControl(context, monitor.desktopActive));
  card.append(errorLine);

  const details: string[] = [];
  const locale = language === "de" ? "de-DE" : "en-US";
  if (monitor.refreshRateHz !== null) {
    const rate = monitor.refreshRateHz.toLocaleString(locale, {
      maximumFractionDigits: 2,
    });
    details.push(`${rate} Hz`);
  }
  if (monitor.colorPreset) details.push(monitor.colorPreset);
  if (monitor.usageHours !== null)
    details.push(`${monitor.usageHours.toLocaleString(locale)} ${t.hours}`);
  if (details.length > 0)
    card.append(el("p", "details", details.join("  ·  ")));
  return card;
}
