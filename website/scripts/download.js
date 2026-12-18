for (const block of document.querySelectorAll("#download pre")) {
  const button = document.createElement("button");
  button.textContent = "复制";
  button.addEventListener("click", async () => {
    const code = block.querySelector("code");
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = "已复制";
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = "请手动复制";
    }
    setTimeout(() => { button.textContent = "复制"; }, 2200);
  });
  block.append(button);
}
