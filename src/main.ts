import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { showPopup } from "./popup";
import { showSettings } from "./settings";
import { type Language, texts } from "./texts";

async function detectLanguage(): Promise<Language> {
  try {
    const language = await invoke<string>("get_ui_language");
    return language === "de" ? "de" : "en";
  } catch {
    return navigator.language.toLowerCase().startsWith("de") ? "de" : "en";
  }
}

async function main(): Promise<void> {
  const app = document.getElementById("app");
  if (!app) return;
  const language = await detectLanguage();
  document.documentElement.lang = language;
  const settings = getCurrentWindow().label === "settings";
  document.body.className = settings ? "settings" : "popup";
  await (settings ? showSettings : showPopup)(app, texts[language], language);
}

void main();
