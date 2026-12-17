(() => {
  "use strict";

  // ==================== 实机截图切换与灯箱放大 ====================
  const SHOTS = {
    light: {
      src: "screenshots/ktfm-light-split.png",
      alt: "ktfm 浅色主题双窗格分栏实机截图：左侧列表浏览项目代码，右侧网格显示图片缩略图",
      title: "浅色主题 · 双窗格混合视图",
      desc: "左侧列表视图浏览代码目录，右侧网格视图实时展示图片缩略图；顶部统一管理多个标签页，侧栏呈现书签与各磁盘空间占用条。",
    },
    dark: {
      src: "screenshots/ktfm-dark-multi.png",
      alt: "ktfm 深色主题三窗格不对称分栏实机截图：左侧代码目录，右侧上下双栏分别浏览文档与下载归档",
      title: "深色主题 · 三窗格不对称分栏",
      desc: "同一标签页内自由组合左右与上下分栏（最多 6 窗格），每个窗格独立维护视图模式、路径、排序与隐藏文件开关。",
    },
    ripgrep: {
      src: "screenshots/ktfm-ripgrep.png",
      alt: "ktfm 内置 ripgrep 内容检索实机截图：支持扩展名过滤、目录排除、gitignore 规则及底部匹配行高亮预览",
      title: "内置 ripgrep · 全文内容检索与匹配行预览",
      desc: "直接集成 ripgrep Rust 库，支持大小写、正则、扩展名与目录排除及 .gitignore 开关；单选结果在底部高亮前 3 条匹配行，点击直达外部编辑器对应行。",
    },
    terminal: {
      src: "screenshots/ktfm-terminal.png",
      alt: "ktfm 嵌入式终端实机截图：深色多窗格下在当前活动窗格底部打开终端并运行命令",
      title: "嵌入式终端 · 跟随活动窗格目录",
      desc: "按 Ctrl+` 即可在当前目录展开内嵌终端，无需切换窗口；关闭含运行中终端的窗格或切换工作区前自动提示确认。",
    },
  };

  let activeShotKey = "light";
  const shotMainImg = document.getElementById("shot-main-img");
  const shotTitle = document.getElementById("shot-title");
  const shotDesc = document.getElementById("shot-desc");
  const shotZoomBtn = document.getElementById("shot-zoom-btn");
  const lightbox = document.getElementById("lightbox");
  const lightboxImg = document.getElementById("lightbox-img");
  const lightboxCaption = document.getElementById("lightbox-caption");
  const lightboxClose = document.getElementById("lightbox-close");

  function selectShot(key) {
    const item = SHOTS[key];
    if (!item || !shotMainImg) return;
    activeShotKey = key;
    shotMainImg.src = item.src;
    shotMainImg.alt = item.alt;
    if (shotTitle) shotTitle.textContent = item.title;
    if (shotDesc) shotDesc.textContent = item.desc;

    document.querySelectorAll(".shot-tab").forEach((tab) => {
      const matched = tab.dataset.shot === key;
      tab.classList.toggle("active", matched);
      tab.setAttribute("aria-selected", String(matched));
    });
    document.querySelectorAll(".shot-thumb").forEach((thumb) => {
      thumb.classList.toggle("active", thumb.dataset.shot === key);
    });
  }

  document.querySelectorAll("[data-shot]").forEach((btn) => {
    btn.addEventListener("click", () => selectShot(btn.dataset.shot));
  });

  function closeLightbox() {
    if (!lightbox) return;
    lightbox.hidden = true;
    document.body.style.overflow = "";
  }

  if (shotZoomBtn && lightbox && lightboxImg) {
    shotZoomBtn.addEventListener("click", () => {
      const item = SHOTS[activeShotKey];
      if (!item) return;
      lightboxImg.src = item.src;
      lightboxImg.alt = item.alt;
      if (lightboxCaption) lightboxCaption.textContent = `${item.title} — ${item.desc}`;
      lightbox.hidden = false;
      document.body.style.overflow = "hidden";
    });
    lightbox.querySelectorAll("[data-lightbox-close]").forEach((el) => {
      el.addEventListener("click", closeLightbox);
    });
    if (lightboxClose) lightboxClose.addEventListener("click", closeLightbox);
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !lightbox.hidden) closeLightbox();
    });
  }

  // ==================== 主题切换 ====================
  const themeToggle = document.getElementById("theme-toggle");
  if (themeToggle) {
    themeToggle.addEventListener("click", () => {
      const root = document.documentElement;
      const next = root.dataset.theme === "dark" ? "light" : "dark";
      if (next === "dark") {
        root.dataset.theme = "dark";
      } else {
        delete root.dataset.theme;
      }
      try {
        localStorage.setItem("ktfm-theme", next);
      } catch (_) {}
    });
  }

  // ==================== 示例文件系统数据 ====================
  const FS = {
    home: [
      { name: "Projects", dir: true, size: "5 项", date: "今天 19:30", tags: ["Rust"] },
      { name: "Documents", dir: true, size: "4 项", date: "昨天 16:40", tags: ["重要"] },
      { name: "Downloads", dir: true, size: "4 项", date: "12月15日", tags: ["归档"] },
      { name: "Pictures", dir: true, size: "3 项", date: "12月12日", tags: [] },
      { name: "Music", dir: true, size: "3 项", date: "11月28日", tags: [] },
      { name: "Videos", dir: true, size: "2 项", date: "11月19日", tags: [] },
      {
        name: ".config",
        dir: true,
        hidden: true,
        size: "2 项",
        date: "今天 14:20",
        tags: [],
      },
      {
        name: ".zshrc",
        dir: false,
        hidden: true,
        ext: "toml",
        size: "2.4 KiB",
        date: "12月01日",
        tags: [],
        lines: [
          { ln: 1, text: 'export XDG_CONFIG_HOME="$HOME/.config"' },
          { ln: 8, text: 'alias fm="ktfm"' },
        ],
      },
    ],
    Projects: [
      {
        name: "Cargo.toml",
        dir: false,
        ext: "toml",
        size: "3.6 KiB",
        date: "今天 19:30",
        tags: ["Rust"],
        lines: [
          { ln: 1, text: "[workspace]" },
          { ln: 3, text: 'members = ["crates/gui", "crates/daemon", "crates/vfs"]' },
          { ln: 30, text: "[profile.fast] # lto = fat, codegen-units = 1" },
        ],
      },
      {
        name: "keymap.rs",
        dir: false,
        ext: "rs",
        size: "28.4 KiB",
        date: "今天 18:12",
        tags: ["Rust", "重要"],
        lines: [
          { ln: 1, text: "//! 快捷键的唯一事实来源，统一驱动绑定与偏好设置。" },
          { ln: 138, text: 'KeyBinding::new("tab", ToggleRipgrep, Some("SearchField > Input"))' },
          { ln: 238, text: "pub(super) const SHORTCUTS: &[ShortcutEntry] = &[" },
        ],
      },
      {
        name: "ripgrep.rs",
        dir: false,
        ext: "rs",
        size: "14.2 KiB",
        date: "今天 17:45",
        tags: ["Rust"],
        lines: [
          { ln: 12, text: "use grep_regex::RegexMatcherBuilder;" },
          { ln: 42, text: "pub fn search_content(pattern: &str, respect_gitignore: bool)" },
          { ln: 89, text: "// 每个搜索线程行缓冲区上限 16 MiB，命中后预览前 3 行" },
        ],
      },
      {
        name: "README.md",
        dir: false,
        ext: "md",
        size: "11.2 KiB",
        date: "今天 19:38",
        tags: ["重要"],
        lines: [
          { ln: 4, text: "每个标签页可独立左右、上下分栏，最多六个窗格。" },
          { ln: 83, text: "内容搜索直接使用 ripgrep 的 Rust 库，无需安装 rg 命令。" },
          { ln: 137, text: "cargo build -p gui --profile fast" },
        ],
      },
      {
        name: ".gitignore",
        dir: false,
        hidden: true,
        ext: "toml",
        size: "60 B",
        date: "11月19日",
        tags: [],
        lines: [
          { ln: 1, text: "/target" },
          { ln: 2, text: "website/dist/" },
        ],
      },
    ],
    Documents: [
      {
        name: "发布清单.md",
        dir: false,
        ext: "md",
        size: "4.8 KiB",
        date: "今天 16:40",
        tags: ["重要"],
        lines: [
          { ln: 3, text: "- [x] 验证六窗格分栏与 Ctrl+Shift+T 恢复标签页" },
          { ln: 7, text: "- [x] 验证 ripgrep 内容搜索与跳转 VS Code / Zed" },
          { ln: 11, text: "- [x] 使用 fast profile 构建 Linux 原生发布包" },
        ],
      },
      {
        name: "架构笔记.md",
        dir: false,
        ext: "md",
        size: "9.1 KiB",
        date: "昨天 11:20",
        tags: ["Rust"],
        lines: [
          { ln: 5, text: "六个 Crate 分层：gui / daemon / vfs / sys / archive / settings" },
          { ln: 18, text: "所有配置写入使用同目录临时文件 + sync_all + atomic rename。" },
        ],
      },
      {
        name: "季度总结.pdf",
        dir: false,
        ext: "pdf",
        size: "1.8 MiB",
        date: "12月10日",
        tags: ["归档"],
        lines: [],
      },
      {
        name: "预算明细.csv",
        dir: false,
        ext: "toml",
        size: "16.4 KiB",
        date: "12月04日",
        tags: [],
        lines: [
          { ln: 1, text: "category,item,amount" },
          { ln: 2, text: "hardware,NVMe SSD,699" },
        ],
      },
    ],
    Downloads: [
      {
        name: "ktfm-linux-x86_64.tar.zst",
        dir: false,
        ext: "zst",
        size: "14.6 MiB",
        date: "今天 10:05",
        tags: ["归档"],
        lines: [],
      },
      {
        name: "design-assets.zip",
        dir: false,
        ext: "zip",
        size: "42.1 MiB",
        date: "12月15日",
        tags: ["归档"],
        lines: [],
      },
      {
        name: "install-deps.sh",
        dir: false,
        ext: "md",
        size: "1.2 KiB",
        date: "12月14日",
        tags: [],
        lines: [
          { ln: 1, text: "#!/usr/bin/env bash" },
          { ln: 2, text: "sudo dnf install -y glib2-devel libarchive-devel" },
        ],
      },
      {
        name: "manual.pdf",
        dir: false,
        ext: "pdf",
        size: "3.2 MiB",
        date: "12月08日",
        tags: [],
        lines: [],
      },
    ],
    Pictures: [
      { name: "旅行_001.jpg", dir: false, ext: "img", size: "4.2 MiB", date: "12月12日", tags: [] },
      { name: "旅行_002.jpg", dir: false, ext: "img", size: "3.9 MiB", date: "12月12日", tags: [] },
      { name: "桌面截图.png", dir: false, ext: "img", size: "820 KiB", date: "今天 15:10", tags: ["重要"] },
    ],
    Music: [
      { name: "Dawn.flac", dir: false, ext: "img", size: "32.4 MiB", date: "11月28日", tags: [] },
      { name: "Rain.mp3", dir: false, ext: "img", size: "8.6 MiB", date: "11月20日", tags: [] },
      { name: "Night.wav", dir: false, ext: "img", size: "41.0 MiB", date: "11月12日", tags: [] },
    ],
    Videos: [
      { name: "ktfm-overview.mp4", dir: false, ext: "img", size: "24.8 MiB", date: "11月19日", tags: ["重要"] },
      { name: "split-pane-demo.webm", dir: false, ext: "img", size: "9.4 MiB", date: "11月18日", tags: [] },
    ],
    ".config": [
      {
        name: "config.toml",
        dir: false,
        ext: "toml",
        size: "2.1 KiB",
        date: "今天 14:20",
        tags: ["Rust"],
        lines: [
          { ln: 1, text: "[view]" },
          { ln: 2, text: "remember_recent = true" },
          { ln: 5, text: '[[custom_actions]] # name = "用 VS Code 打开目录"' },
        ],
      },
      {
        name: "workspace.toml",
        dir: false,
        ext: "toml",
        size: "1.4 KiB",
        date: "今天 19:25",
        tags: [],
        lines: [
          { ln: 1, text: 'name = "日常开发"' },
          { ln: 2, text: "split_panes = 2" },
        ],
      },
    ],
  };

  const RECENT_LIST = [
    { ...FS.Projects[3], origin: "Projects" },
    { ...FS.Projects[1], origin: "Projects" },
    { ...FS.Documents[0], origin: "Documents" },
    { ...FS.Downloads[0], origin: "Downloads" },
    { ...FS.Pictures[2], origin: "Pictures" },
  ];

  // ==================== 交互式窗口状态 ====================
  let nextPaneId = 1;
  let nextTabId = 1;

  function createPane(path, view = "grid") {
    return {
      id: nextPaneId++,
      path,
      history: [],
      view,
      showHidden: false,
      selected: null,
    };
  }

  function createTab(title, panes) {
    return {
      id: nextTabId++,
      title,
      panes,
      activePaneId: panes[0].id,
      cols: panes.length > 1 ? 2 : 1,
    };
  }

  const state = {
    tabs: [
      createTab("项目工作区", [createPane("home", "grid"), createPane("Projects", "list")]),
      createTab("文档与归档", [createPane("Documents", "list"), createPane("Downloads", "grid")]),
    ],
    activeTabId: 1,
    query: "",
    rgMode: false,
    terminalOpen: false,
    terminalLines: [
      '<span class="term-dim"># 嵌入式终端已就绪，工作目录会自动跟随当前活动窗格</span>',
      '<span class="term-prompt">/demo/Projects</span> $ cargo build -p gui --profile fast',
      '<span class="term-dim">   Finished `fast` profile [optimized] target(s) in 12.4s</span>',
    ],
  };

  const elTabs = document.getElementById("demo-tabs");
  const elPanes = document.getElementById("demo-panes");
  const elSearch = document.getElementById("demo-search");
  const elRg = document.getElementById("demo-rg");
  const elBack = document.getElementById("demo-back");
  const elUp = document.getElementById("demo-up");
  const elHome = document.getElementById("demo-home");
  const elSplitH = document.getElementById("demo-split-h");
  const elSplitV = document.getElementById("demo-split-v");
  const elViewGrid = document.getElementById("demo-view-grid");
  const elViewList = document.getElementById("demo-view-list");
  const elHidden = document.getElementById("demo-hidden");
  const elTermBtn = document.getElementById("demo-terminal-btn");
  const elTerm = document.getElementById("demo-terminal");
  const elTermCwd = document.getElementById("term-cwd");
  const elTermOut = document.getElementById("term-output");
  const elTermClose = document.getElementById("demo-terminal-close");
  const elNewTab = document.getElementById("demo-new-tab");
  const elStatusLeft = document.getElementById("status-left");
  const elStatusRight = document.getElementById("status-right");

  function currentTab() {
    return state.tabs.find((t) => t.id === state.activeTabId) || state.tabs[0];
  }

  function currentPane() {
    const tab = currentTab();
    return tab.panes.find((p) => p.id === tab.activePaneId) || tab.panes[0];
  }

  function formatPath(path) {
    if (path === "home") return "/demo";
    if (path === "recent") return "最近访问";
    if (path.startsWith("tag:")) return "标签 / " + path.slice(4);
    return "/demo/" + path;
  }

  function getAllFiles(includeHidden) {
    const all = [];
    for (const [folder, entries] of Object.entries(FS)) {
      if (!includeHidden && folder.startsWith(".")) continue;
      for (const item of entries) {
        if (item.dir) continue;
        if (!includeHidden && item.hidden) continue;
        all.push({ ...item, origin: folder === "home" ? "~" : folder });
      }
    }
    return all;
  }

  function getEntriesForPane(pane) {
    const q = state.query.trim().toLowerCase();
    const isActive = pane.id === currentPane().id;

    // 活动窗格启用 ripgrep 内容搜索时递归检索文件内容
    if (isActive && state.rgMode && q) {
      const results = [];
      for (const file of getAllFiles(pane.showHidden)) {
        const matches = (file.lines || []).filter((line) =>
          line.text.toLowerCase().includes(q)
        );
        if (matches.length > 0) {
          results.push({ ...file, matches });
        }
      }
      return results;
    }

    let base = [];
    if (pane.path === "recent") {
      base = RECENT_LIST.slice();
    } else if (pane.path.startsWith("tag:")) {
      const tag = pane.path.slice(4);
      base = getAllFiles(true).filter((item) => item.tags && item.tags.includes(tag));
    } else {
      base = (FS[pane.path] || []).slice();
    }

    base = base.filter((item) => pane.showHidden || !item.hidden);
    if (isActive && q && !state.rgMode) {
      base = base.filter((item) => item.name.toLowerCase().includes(q));
    }
    return base;
  }

  function navigatePane(pane, nextPath, pushHistory = true) {
    if (pane.path === nextPath) return;
    if (pushHistory) {
      pane.history.push(pane.path);
    }
    pane.path = nextPath;
    pane.selected = null;
    renderAll();
  }

  function escapeHtml(text) {
    return text
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;");
  }

  function highlightMatch(text, query) {
    const safe = escapeHtml(text);
    if (!query) return safe;
    const idx = text.toLowerCase().indexOf(query.toLowerCase());
    if (idx === -1) return safe;
    const before = escapeHtml(text.slice(0, idx));
    const hit = escapeHtml(text.slice(idx, idx + query.length));
    const after = escapeHtml(text.slice(idx + query.length));
    return `${before}<mark>${hit}</mark>${after}`;
  }

  function renderTabs() {
    elTabs.replaceChildren();
    for (const tab of state.tabs) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.setAttribute("role", "tab");
      btn.className = "demo-tab" + (tab.id === state.activeTabId ? " active" : "");
      btn.setAttribute("aria-selected", String(tab.id === state.activeTabId));

      const label = document.createElement("span");
      label.textContent = `${tab.title} (${tab.panes.length})`;
      btn.append(label);

      if (state.tabs.length > 1) {
        const close = document.createElement("span");
        close.className = "tab-close";
        close.textContent = "×";
        close.title = "关闭标签页 (Ctrl+W)";
        close.addEventListener("click", (e) => {
          e.stopPropagation();
          if (state.tabs.length <= 1) return;
          const idx = state.tabs.findIndex((t) => t.id === tab.id);
          state.tabs.splice(idx, 1);
          if (state.activeTabId === tab.id) {
            state.activeTabId = state.tabs[Math.max(0, idx - 1)].id;
          }
          renderAll();
        });
        btn.append(close);
      }

      btn.addEventListener("click", () => {
        state.activeTabId = tab.id;
        renderAll();
      });
      elTabs.append(btn);
    }
  }

  function renderSidebar() {
    const active = currentPane();
    document.querySelectorAll(".sb-item").forEach((item) => {
      const nav = item.dataset.nav;
      const tag = item.dataset.tag;
      const isActive =
        (nav && active.path === nav) || (tag && active.path === "tag:" + tag);
      item.classList.toggle("active", Boolean(isActive));
    });
  }

  function renderToolbar() {
    const tab = currentTab();
    const pane = currentPane();

    elBack.disabled = pane.history.length === 0;
    elUp.disabled = pane.path === "home";
    elHome.disabled = pane.path === "home";

    elViewGrid.classList.toggle("active", pane.view === "grid");
    elViewList.classList.toggle("active", pane.view === "list");

    elHidden.setAttribute("aria-pressed", String(pane.showHidden));
    elHidden.classList.toggle("active", pane.showHidden);

    elRg.setAttribute("aria-pressed", String(state.rgMode));
    elSearch.placeholder = state.rgMode
      ? "ripgrep 全文搜索，例如：ripgrep、fast、workspace…"
      : "筛选当前目录，或按 Tab / 点 rg 搜索文件内容…";

    elSplitH.disabled = tab.panes.length >= 6;
    elSplitV.disabled = tab.panes.length >= 6;

    elTermBtn.setAttribute("aria-pressed", String(state.terminalOpen));
    elTermBtn.classList.toggle("active", state.terminalOpen);
    elTerm.hidden = !state.terminalOpen;
    elTermCwd.textContent = formatPath(pane.path);
  }

  function buildBreadcrumb(pane) {
    const nav = document.createElement("div");
    nav.className = "pane-breadcrumb";

    const homeBtn = document.createElement("button");
    homeBtn.type = "button";
    homeBtn.className = "crumb-btn" + (pane.path === "home" ? " current" : "");
    homeBtn.textContent = "demo";
    homeBtn.addEventListener("click", (e) => {
      e.stopPropagation();
      currentTab().activePaneId = pane.id;
      navigatePane(pane, "home");
    });
    nav.append(homeBtn);

    if (pane.path !== "home") {
      const sep = document.createElement("span");
      sep.className = "crumb-sep";
      sep.textContent = "/";
      const cur = document.createElement("span");
      cur.className = "crumb-btn current";
      cur.textContent = pane.path === "recent"
        ? "最近访问"
        : pane.path.startsWith("tag:")
          ? "标签：" + pane.path.slice(4)
          : pane.path;
      nav.append(sep, cur);
    }
    return nav;
  }

  function renderPanes() {
    const tab = currentTab();
    const active = currentPane();
    elPanes.replaceChildren();
    const cols = tab.panes.length === 1 ? 1 : Math.min(tab.cols, tab.panes.length);
    elPanes.classList.toggle("cols-1", cols === 1);
    elPanes.classList.toggle("cols-3", cols >= 3);

    for (const pane of tab.panes) {
      const isActive = pane.id === active.id;
      const entries = getEntriesForPane(pane);

      const section = document.createElement("section");
      section.className = "demo-pane" + (isActive ? " active" : "");
      section.addEventListener("click", () => {
        if (tab.activePaneId !== pane.id) {
          tab.activePaneId = pane.id;
          renderAll();
        }
      });

      // 窗格头部
      const head = document.createElement("div");
      head.className = "pane-head";
      head.append(buildBreadcrumb(pane));

      const actions = document.createElement("div");
      actions.className = "pane-actions";
      if (pane.showHidden) {
        const badge = document.createElement("span");
        badge.className = "pane-badge";
        badge.textContent = ".*";
        badge.title = "此窗格已显示隐藏文件";
        actions.append(badge);
      }
      if (tab.panes.length > 1) {
        const closeBtn = document.createElement("button");
        closeBtn.type = "button";
        closeBtn.className = "pane-close-btn";
        closeBtn.textContent = "×";
        closeBtn.title = "关闭当前窗格 (Ctrl+Shift+W)";
        closeBtn.addEventListener("click", (e) => {
          e.stopPropagation();
          const idx = tab.panes.findIndex((p) => p.id === pane.id);
          tab.panes.splice(idx, 1);
          if (tab.activePaneId === pane.id) {
            tab.activePaneId = tab.panes[Math.max(0, idx - 1)].id;
          }
          renderAll();
        });
        actions.append(closeBtn);
      }
      head.append(actions);
      section.append(head);

      // 窗格内容区
      const content = document.createElement("div");
      content.className = "pane-content";

      if (entries.length === 0) {
        const empty = document.createElement("div");
        empty.className = "pane-empty";
        empty.innerHTML = state.rgMode && state.query.trim()
          ? `<span>未在示例文件中找到包含 “${escapeHtml(state.query.trim())}” 的行</span><small>试试搜索 ripgrep、fast、workspace 或 Rust</small>`
          : `<span>当前筛选条件下没有匹配项目</span>`;
        content.append(empty);
      } else if (pane.view === "list") {
        const list = document.createElement("div");
        list.className = "items-list";

        const header = document.createElement("div");
        header.className = "list-header";
        header.innerHTML = "<span>名称</span><span>标签</span><span>大小</span><span>修改时间</span>";
        list.append(header);

        for (const item of entries) {
          const row = document.createElement("button");
          row.type = "button";
          row.className =
            "list-row" +
            (pane.selected === item.name ? " selected" : "") +
            (item.hidden ? " entry-hidden" : "");

          const nameCell = document.createElement("span");
          nameCell.className = "list-name-cell";
          const miniIcon = document.createElement("span");
          miniIcon.className = "list-mini-icon " + (item.dir ? "is-dir" : "is-file");
          miniIcon.textContent = item.dir ? "▸" : "·";
          const label = document.createElement("span");
          label.className = "entry-name";
          label.textContent =
            item.origin && (pane.path === "recent" || pane.path.startsWith("tag:") || (isActive && state.rgMode))
              ? `${item.origin}/${item.name}`
              : item.name;
          nameCell.append(miniIcon, label);

          const tagCell = document.createElement("span");
          if (item.tags && item.tags.length > 0) {
            const chip = document.createElement("span");
            chip.className = `tag-chip tag-chip-${item.tags[0]}`;
            chip.textContent = item.tags.length > 1 ? `${item.tags[0]} +${item.tags.length - 1}` : item.tags[0];
            tagCell.append(chip);
          }

          const sizeCell = document.createElement("span");
          sizeCell.className = "list-size";
          sizeCell.textContent = item.size;

          const dateCell = document.createElement("span");
          dateCell.className = "list-date";
          dateCell.textContent = item.date;

          row.append(nameCell, tagCell, sizeCell, dateCell);
          row.addEventListener("click", (e) => {
            e.stopPropagation();
            tab.activePaneId = pane.id;
            if (item.dir) {
              navigatePane(pane, item.name);
            } else {
              pane.selected = item.name;
              renderAll();
            }
          });
          list.append(row);
        }
        content.append(list);
      } else {
        const grid = document.createElement("div");
        grid.className = "items-grid";

        for (const item of entries) {
          const btn = document.createElement("button");
          btn.type = "button";
          btn.className =
            "grid-entry" +
            (pane.selected === item.name ? " selected" : "") +
            (item.hidden ? " entry-hidden" : "");

          const glyph = document.createElement("div");
          glyph.className = "entry-glyph";
          if (item.dir) {
            const folder = document.createElement("div");
            folder.className = "folder-glyph";
            glyph.append(folder);
          } else {
            const file = document.createElement("div");
            const ext = item.ext || "file";
            file.className = `file-glyph ext-${ext}`;
            file.textContent = (item.name.split(".").pop() || "FILE").slice(0, 4);
            glyph.append(file);
          }

          const name = document.createElement("span");
          name.className = "entry-name";
          name.textContent = item.name;
          btn.append(glyph, name);

          btn.addEventListener("click", (e) => {
            e.stopPropagation();
            tab.activePaneId = pane.id;
            if (item.dir) {
              navigatePane(pane, item.name);
            } else {
              pane.selected = item.name;
              renderAll();
            }
          });
          grid.append(btn);
        }
        content.append(grid);
      }

      section.append(content);

      // 如果在 ripgrep 模式下，底部展示前 3 条匹配行预览
      if (isActive && state.rgMode && state.query.trim() && entries.length > 0) {
        const matched =
          entries.find((item) => item.name === pane.selected) || entries[0];
        if (matched && matched.matches && matched.matches.length > 0) {
          const preview = document.createElement("div");
          preview.className = "rg-preview";
          const headBar = document.createElement("div");
          headBar.className = "rg-preview-head";
          headBar.innerHTML = `<strong>${escapeHtml(matched.origin)}/${escapeHtml(matched.name)}</strong><span>前 ${Math.min(3, matched.matches.length)} 条匹配行</span>`;
          preview.append(headBar);

          for (const hit of matched.matches.slice(0, 3)) {
            const line = document.createElement("div");
            line.className = "rg-match-line";
            line.innerHTML = `<span class="rg-ln">L${hit.ln}</span><span>${highlightMatch(hit.text, state.query.trim())}</span>`;
            preview.append(line);
          }
          section.append(preview);
        }
      }

      elPanes.append(section);
    }

    // 状态栏更新
    const activeEntries = getEntriesForPane(active);
    elStatusLeft.textContent = `${tab.panes.length} / 6 窗格 · 当前 ${formatPath(active.path)}（${activeEntries.length} 项）`;
    elStatusRight.textContent = state.rgMode
      ? "ripgrep 内容搜索模式 · 按 Tab 返回文件名筛选"
      : active.selected
        ? `已选中：${active.selected}`
        : "示例目录交互演示 · 点击文件夹进入";
  }

  function renderTerminal() {
    elTermOut.innerHTML = state.terminalLines.join("\n");
    elTermOut.scrollTop = elTermOut.scrollHeight;
  }

  function renderAll() {
    renderTabs();
    renderSidebar();
    renderToolbar();
    renderPanes();
    renderTerminal();
  }

  // ==================== 交互事件绑定 ====================
  elBack.addEventListener("click", () => {
    const pane = currentPane();
    if (pane.history.length > 0) {
      const prev = pane.history.pop();
      navigatePane(pane, prev, false);
    }
  });

  elUp.addEventListener("click", () => {
    navigatePane(currentPane(), "home");
  });

  elHome.addEventListener("click", () => {
    navigatePane(currentPane(), "home");
  });

  elViewGrid.addEventListener("click", () => {
    currentPane().view = "grid";
    renderAll();
  });

  elViewList.addEventListener("click", () => {
    currentPane().view = "list";
    renderAll();
  });

  elHidden.addEventListener("click", () => {
    const pane = currentPane();
    pane.showHidden = !pane.showHidden;
    renderAll();
  });

  function addSplitPane(direction) {
    const tab = currentTab();
    if (tab.panes.length >= 6) return;
    const samplePaths = ["Projects", "Documents", "Downloads", "Pictures", "Music", "home"];
    const nextPath = samplePaths[tab.panes.length % samplePaths.length];
    const defaultView = direction === "h" ? "list" : "grid";
    const pane = createPane(nextPath, defaultView);
    tab.panes.push(pane);
    if (direction === "h") {
      tab.cols = Math.min(3, Math.max(2, tab.cols + (tab.panes.length <= 3 ? 1 : 0)));
    } else if (tab.panes.length === 2) {
      tab.cols = 1;
    }
    tab.activePaneId = pane.id;
    renderAll();
  }

  elSplitH.addEventListener("click", () => addSplitPane("h"));
  elSplitV.addEventListener("click", () => addSplitPane("v"));

  elNewTab.addEventListener("click", () => {
    if (state.tabs.length >= 5) return;
    const tab = createTab(`新建标签 ${state.tabs.length + 1}`, [createPane("home", "grid")]);
    state.tabs.push(tab);
    state.activeTabId = tab.id;
    renderAll();
  });

  elSearch.addEventListener("input", () => {
    state.query = elSearch.value;
    renderAll();
  });

  elSearch.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      e.preventDefault();
      state.rgMode = !state.rgMode;
      if (state.rgMode && !state.query.trim()) {
        state.query = "ripgrep";
        elSearch.value = "ripgrep";
      }
      renderAll();
    } else if (e.key === "Escape") {
      state.query = "";
      elSearch.value = "";
      renderAll();
    }
  });

  elRg.addEventListener("click", () => {
    state.rgMode = !state.rgMode;
    if (state.rgMode && !state.query.trim()) {
      state.query = "ripgrep";
      elSearch.value = "ripgrep";
    }
    elSearch.focus();
    renderAll();
  });

  document.querySelectorAll(".sb-item").forEach((btn) => {
    btn.addEventListener("click", () => {
      const pane = currentPane();
      if (btn.dataset.nav) {
        navigatePane(pane, btn.dataset.nav);
      } else if (btn.dataset.tag) {
        navigatePane(pane, "tag:" + btn.dataset.tag);
      }
    });
  });

  elTermBtn.addEventListener("click", () => {
    state.terminalOpen = !state.terminalOpen;
    renderAll();
  });

  elTermClose.addEventListener("click", () => {
    state.terminalOpen = false;
    renderAll();
  });

  document.querySelectorAll(".term-quick-cmds button").forEach((btn) => {
    btn.addEventListener("click", () => {
      const cmd = btn.dataset.cmd;
      const pane = currentPane();
      const cwd = formatPath(pane.path);
      let reply = "";
      if (cmd === "ls -la") {
        const names = getEntriesForPane(pane).map((e) => (e.dir ? e.name + "/" : e.name));
        reply = names.length ? names.join("   ") : "(空目录)";
      } else if (cmd === "git status -s") {
        reply = " M crates/gui/src/app/view.rs\n M crates/daemon/src/browse/ripgrep.rs";
      } else if (cmd === "cargo check") {
        reply = "Checking ktfm workspace (gui, daemon, vfs, sys, archive, settings)...\nFinished `dev` profile in 0.84s";
      }
      state.terminalLines.push(`<span class="term-prompt">${escapeHtml(cwd)}</span> $ ${escapeHtml(cmd)}`);
      state.terminalLines.push(`<span class="term-dim">${escapeHtml(reply)}</span>`);
      if (state.terminalLines.length > 14) {
        state.terminalLines = state.terminalLines.slice(-14);
      }
      renderTerminal();
    });
  });

  // ==================== 快捷键分组展示 ====================
  const SHORTCUT_DATA = {
    tabs: [
      { title: "新建 / 关闭标签页", desc: "关闭时自动保留最后一个标签页", keys: ["Ctrl", "T"], alt: ["Ctrl", "W"] },
      { title: "恢复最近关闭的标签页", desc: "按顺序恢复最近 10 个标签及分栏布局", keys: ["Ctrl", "Shift", "T"] },
      { title: "左右 / 上下分栏", desc: "单标签页最多可拆分为六个独立窗格", keys: ["Ctrl", "→ / ↓"] },
      { title: "在相邻窗格间切换焦点", desc: "使用 Alt 加方向键快速移动焦点", keys: ["Alt", "← ↑ ↓ →"] },
      { title: "仅关闭当前窗格", desc: "保留同一标签内的其余分栏", keys: ["Ctrl", "Shift", "W"] },
      { title: "切换上一个 / 下一个标签页", desc: "在顶部标签栏中循环切换", keys: ["Ctrl", "Tab"] },
    ],
    search: [
      { title: "聚焦搜索框", desc: "打开当前窗格的目录筛选栏", keys: ["Ctrl", "F"] },
      { title: "切换 ripgrep 内容搜索", desc: "搜索框聚焦时在文件名与全文检索间切换", keys: ["Tab"] },
      { title: "按通配符批量选择", desc: "支持 *.jpg、report-??.pdf、*.{rs,toml}", keys: ["Ctrl", "G"] },
      { title: "反选当前可见项目", desc: "遵循搜索过滤与当前窗格隐藏文件状态", keys: ["Ctrl", "I"] },
      { title: "复制绝对路径", desc: "多选时按显示顺序逐行复制", keys: ["Ctrl", "Alt", "C"] },
      { title: "导航后退 / 前进", desc: "同时支持鼠标侧键导航", keys: ["Alt", "Shift", "← / →"] },
    ],
    files: [
      { title: "重命名 / 批量重命名", desc: "多选时呼出模板、正则与分页预览界面", keys: ["F2"] },
      { title: "快速创建副本", desc: "保留剪贴板内容，自动避开重名", keys: ["Ctrl", "D"] },
      { title: "撤销文件操作", desc: "支持批量重命名、移动、复制与删除撤销", keys: ["Ctrl", "Z"] },
      { title: "快速预览（GNOME Sushi）", desc: "选中文件预览内容，选中目录查看属性", keys: ["Space"] },
      { title: "打开方式选择器", desc: "通过 GIO 查询并启动已安装的桌面应用", keys: ["Ctrl", "Enter"] },
      { title: "文件属性 / 永久删除", desc: "查看详情或跳过回收站直接删除", keys: ["Alt", "Enter"], alt: ["Ctrl", "Del"] },
    ],
    view: [
      { title: "打开 / 收起内置终端", desc: "在文件管理器内任意焦点均可触发", keys: ["Ctrl", "`"] },
      { title: "切换到网格视图", desc: "支持 GNOME 缩略图工厂与 FFmpeg 回退", keys: ["Alt", "1"] },
      { title: "切换到列表视图", desc: "支持自定义列顺序、列宽与彩色标签列", keys: ["Alt", "2"] },
      { title: "放大 / 缩小视图", desc: "也可配合 Ctrl + 鼠标滚轮缩放", keys: ["Ctrl", "= / -"] },
      { title: "打开偏好设置", desc: "修改快捷键、主题、脚本与操作策略", keys: ["Ctrl", "P"] },
      { title: "取消剪切 / 关闭搜索", desc: "统一通过 Escape 退出当前临时态", keys: ["Esc"] },
    ],
  };

  const scGrid = document.getElementById("shortcut-grid");
  const scTabs = document.querySelectorAll(".sc-tab");

  function renderShortcuts(group) {
    if (!scGrid) return;
    scGrid.replaceChildren();
    for (const item of SHORTCUT_DATA[group] || []) {
      const row = document.createElement("div");
      row.className = "sc-item";

      const label = document.createElement("div");
      label.className = "sc-label";
      label.innerHTML = `<strong>${escapeHtml(item.title)}</strong><span>${escapeHtml(item.desc)}</span>`;

      const keys = document.createElement("div");
      keys.className = "sc-keys";
      const appendCombo = (combo) => {
        combo.forEach((k, idx) => {
          if (idx > 0) {
            const plus = document.createElement("span");
            plus.className = "sc-plus";
            plus.textContent = "+";
            keys.append(plus);
          }
          const kbd = document.createElement("kbd");
          kbd.textContent = k;
          keys.append(kbd);
        });
      };
      appendCombo(item.keys);
      if (item.alt) {
        const sep = document.createElement("span");
        sep.className = "sc-plus";
        sep.textContent = "/";
        keys.append(sep);
        appendCombo(item.alt);
      }

      row.append(label, keys);
      scGrid.append(row);
    }
  }

  scTabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      scTabs.forEach((t) => {
        t.classList.remove("active");
        t.setAttribute("aria-selected", "false");
      });
      tab.classList.add("active");
      tab.setAttribute("aria-selected", "true");
      renderShortcuts(tab.dataset.scGroup);
    });
  });

  // ==================== 代码块复制按钮 ====================
  document.querySelectorAll(".copy-btn").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const target = document.getElementById(btn.dataset.copyTarget);
      if (!target) return;
      const text = target.textContent.trim();
      try {
        await navigator.clipboard.writeText(text);
      } catch (_) {
        const area = document.createElement("textarea");
        area.value = text;
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.append(area);
        area.select();
        document.execCommand("copy");
        area.remove();
      }
      btn.textContent = "已复制";
      btn.classList.add("copied");
      setTimeout(() => {
        btn.textContent = "复制";
        btn.classList.remove("copied");
      }, 1600);
    });
  });

  renderAll();
  renderShortcuts("tabs");
})();
