const isEn = document.documentElement.lang.startsWith("en");
const labels = isEn
  ? { play: "Autoplay", pause: "Pause tour" }
  : { play: "连续播放", pause: "暂停导览" };
const assetBase = document.documentElement.dataset.assets || "";

const steps = [...document.querySelectorAll("#steps button")];
const caption = document.querySelector("#tour-caption");
const screenshot = document.querySelector("#preview");
const image = screenshot.querySelector("img");
const video = document.querySelector("#tour-video");
const play = document.querySelector("#play");
let current = steps[0];
let playing = false;
let timer;

function pause() {
  clearTimeout(timer);
  playing = false;
  play.classList.remove("playing");
  play.textContent = labels.play;
}

function advance() {
  showStep(steps[(steps.indexOf(current) + 1) % steps.length]);
}

function showStep(step) {
  clearTimeout(timer);
  video.pause();
  current = step;
  for (const item of steps) item.setAttribute("aria-pressed", item === step);
  const title = step.querySelector("strong").textContent;
  caption.textContent = step.querySelector("span").textContent;
  const isVideo = Boolean(step.dataset.video);
  video.hidden = !isVideo;
  screenshot.hidden = isVideo;

  if (isVideo) {
    video.src = assetBase + "videos/" + step.dataset.video + ".mp4";
    video.removeAttribute("poster");
    video.setAttribute("aria-label", title);
    video.play().catch(error => {
      if (error.name !== "AbortError" && current === step) pause();
    });
  } else {
    image.src = assetBase + "screenshots/" + step.dataset.image + ".png";
    image.alt = title;
    if (playing) timer = setTimeout(advance, 5000);
  }
}

video.addEventListener("ended", () => {
  if (playing) advance();
});
video.addEventListener("error", pause);
play.hidden = false;
play.addEventListener("click", () => {
  if (playing) {
    pause();
    video.pause();
    return;
  }
  playing = true;
  play.classList.add("playing");
  play.textContent = labels.pause;
  showStep(current);
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    pause();
    video.pause();
  }
});
for (const step of steps) {
  step.addEventListener("click", () => {
    pause();
    showStep(step);
  });
}

const viewer = document.querySelector("dialog");
const full = viewer.querySelector("img");
const closeBtn = viewer.querySelector("button");
for (const shot of document.querySelectorAll(".shot")) {
  shot.addEventListener("click", () => {
    pause();
    video.pause();
    const visibleImg = [...shot.querySelectorAll("img")].find(
      el => getComputedStyle(el).display !== "none"
    ) || shot.querySelector("img");
    full.src = visibleImg.src;
    full.alt = visibleImg.alt;
    viewer.showModal();
  });
}
closeBtn.addEventListener("click", () => viewer.close());
viewer.addEventListener("click", event => {
  if (event.target === viewer) viewer.close();
});
