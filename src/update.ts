import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type Available = { version: string; installable: boolean };

type UpdateTexts = {
  updateAvailable: string;
  updateInstall: string;
  updateOpen: string;
  updateFailed: string;
};

/** Hinweis auf eine neue Version, versteckt, bis eine gefunden ist. */
export async function updateHint(t: UpdateTexts): Promise<HTMLElement> {
  const hint = document.createElement("div");
  hint.className = "update";
  hint.hidden = true;
  hint.setAttribute("role", "status");
  const text = document.createElement("span");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "button";
  hint.append(text, button);

  const show = (update: Available | null): void => {
    if (!update) return;
    text.textContent = `${t.updateAvailable}: ${update.version}`;
    button.textContent = update.installable ? t.updateInstall : t.updateOpen;
    button.disabled = false;
    hint.hidden = false;
    // Beim Installieren kein zweiter Klick, die App startet danach neu.
    button.onclick = () => {
      button.disabled = update.installable;
      void invoke("run_update");
    };
  };
  await listen<Available | null>("update-available", (e) => show(e.payload));
  await listen<string>("update-error", (e) => {
    console.error(e.payload);
    text.textContent = t.updateFailed;
    button.disabled = false;
  });
  show(await invoke<Available | null>("get_update"));
  return hint;
}
