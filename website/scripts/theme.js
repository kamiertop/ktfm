const root = document.documentElement;
const systemTheme = matchMedia("(prefers-color-scheme: dark)");
let choice;
try {
  choice = localStorage.getItem("ktfm-theme");
} catch {}

function applyTheme() {
  const dark = choice ? choice === "dark" : systemTheme.matches;
  root.dataset.theme = dark ? "dark" : "light";
  const hero = document.querySelector(".hero-shot img");
  if (hero) hero.src = dark ? "screenshots/night.png" : "screenshots/split.png";
}

applyTheme();
systemTheme.addEventListener("change", applyTheme);
document.addEventListener("DOMContentLoaded", () => {
  applyTheme();
  document.querySelector("#theme").addEventListener("click", () => {
    choice = root.dataset.theme === "dark" ? "light" : "dark";
    applyTheme();
    try {
      localStorage.setItem("ktfm-theme", choice);
    } catch {}
  });
});
