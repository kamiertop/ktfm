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

// 自动拉取 GitHub Releases 最新版本，免去每次发版手动更新下载链接。
async function syncLatestRelease() {
  const section = document.querySelector("#download");
  if (!section) return;
  try {
    const response = await fetch("https://api.github.com/repos/kamiertop/ktfm/releases/latest", {
      headers: { Accept: "application/vnd.github+json" },
    });
    if (!response.ok) return;
    const data = await response.json();
    const tag = typeof data.tag_name === "string" ? data.tag_name.trim() : "";
    if (!/^v\d+\.\d+\.\d+(?:[-+][\w.]+)?$/.test(tag)) return;
    const version = tag.slice(1);
    const base = `https://github.com/kamiertop/ktfm/releases/download/${tag}`;

    const eyebrow = section.querySelector(".eyebrow");
    if (eyebrow) eyebrow.textContent = `LINUX · ${tag}`;

    const replacements = {
      deb_amd64: `${base}/ktfm_${version}-1_amd64.deb`,
      deb_arm64: `${base}/ktfm_${version}-1_arm64.deb`,
      rpm_amd64: `${base}/ktfm-${version}-1.x86_64.rpm`,
      rpm_arm64: `${base}/ktfm-${version}-1.aarch64.rpm`,
      arch_amd64: `${base}/ktfm-${version}-1-x86_64.pkg.tar.zst`,
      arch_arm64: `${base}/ktfm-${version}-1-aarch64.pkg.tar.zst`,
      checksums: `${base}/SHA256SUMS`,
    };
    for (const [key, url] of Object.entries(replacements)) {
      const link = section.querySelector(`[data-asset="${key}"]`);
      if (link) link.href = url;
    }

    for (const code of section.querySelectorAll("details pre code")) {
      code.textContent = code.textContent
        .replace(/ktfm_\d+\.\d+\.\d+(?:[-+][\w.]+)?-1_/g, `ktfm_${version}-1_`)
        .replace(/ktfm-\d+\.\d+\.\d+(?:[-+][\w.]+)?-1([.-])/g, `ktfm-${version}-1$1`);
    }
  } catch {
    // 离线或受限环境下静默保留页面内的静态兜底链接。
  }
}

syncLatestRelease();
