/** The splash in index.html, shown until the first window has its tabs. */

type Step = "boot" | "places" | "tabs";

const STEPS: Record<"ko" | "en", Record<Step, string>> = {
  ko: { boot: "설정을 불러오는 중…", places: "드라이브와 즐겨찾기를 확인하는 중…", tabs: "폴더를 여는 중…" },
  en: { boot: "Loading settings…", places: "Checking drives and favorites…", tabs: "Opening folders…" },
};

const splash = () => document.getElementById("splash");

/** Before the settings are read the page language is only a guess, which they correct. */
function language(): "ko" | "en" {
  const lang = document.documentElement.lang || navigator.language;
  return lang.toLowerCase().startsWith("ko") ? "ko" : "en";
}

export function splashStep(step: Step) {
  const text = splash()?.querySelector(".step");
  if (text) text.textContent = STEPS[language()][step];
}

export function hideSplash() {
  const el = splash();
  if (!el) return;
  el.classList.add("gone");
  // The fade may not run at all, for example in a hidden window.
  const remove = () => el.remove();
  el.addEventListener("transitionend", remove, { once: true });
  window.setTimeout(remove, 400);
}

/** At once, while the window is still hidden. */
export function removeSplash() {
  splash()?.remove();
}

/** Startup failed, so the splash says why instead of going away. */
export function splashError(text: string) {
  const el = splash();
  if (!el) return false;
  el.classList.add("error");
  el.removeAttribute("data-tauri-drag-region");
  el.setAttribute("role", "alert");
  const step = el.querySelector(".step");
  if (step) step.textContent = text;
  return true;
}
