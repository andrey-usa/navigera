// Copy buttons, and the video's pause control. Everything else on the page works without this file.
document.documentElement.classList.add("js");
const said = document.getElementById("said");
for (const button of document.querySelectorAll(".copy button")) {
  button.addEventListener("click", async () => {
    const source = button.parentElement.querySelector("pre");
    let label = "Copied";
    try {
      await navigator.clipboard.writeText(source.textContent.trim());
    } catch {
      getSelection().selectAllChildren(source);
      label = "Selected";
    }
    button.textContent = label;
    said.textContent = label === "Copied" ? "Copied to the clipboard" : "Text selected: copy it with your keyboard";
    setTimeout(() => { button.textContent = "Copy"; said.textContent = ""; }, 2000);
  });
}
const video = document.querySelector(".stage video[src]");
if (video) {
  const pause = document.querySelector(".pause");
  const label = () => { pause.textContent = video.paused ? "Play" : "Pause"; };
  video.addEventListener("play", label);
  video.addEventListener("pause", label);
  pause.addEventListener("click", () => (video.paused ? video.play() : video.pause()));
  if (!matchMedia("(prefers-reduced-motion: reduce)").matches) video.play().catch(() => {});
  label();
}
