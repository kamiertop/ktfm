const isEn = document.documentElement.lang.startsWith("en");
const labels = isEn
  ? { copy: "Copy", copied: "Copied", manual: "Copy manually" }
  : { copy: "复制", copied: "已复制", manual: "请手动复制" };

for (const block of document.querySelectorAll("#download pre")) {
  const button = document.createElement("button");
  button.textContent = labels.copy;
  button.addEventListener("click", async () => {
    const code = block.querySelector("code");
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = labels.copied;
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = labels.manual;
    }
    setTimeout(() => { button.textContent = labels.copy; }, 2200);
  });
  block.append(button);
}
