/**
 * Codex Guard · 仿 Cockpit Tools 风格桌面端交互脚本（零依赖纯原生 ES6）
 * 职责：封装 Tauri v2 IPC 调用、监听后台守护实时事件、渲染总览/房卡柜/作废库/审计日志
 */

const tauriCore = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;

const TAB_META = {
  overview: {
    title: "总览仪表盘",
    subtitle: "双通道自动隔离：兼容 Cockpit 切号与 Codex App 原生退出换号，点关闭自动缩进系统托盘",
    showSearch: false,
    showViewMode: false,
  },
  accounts: {
    title: "账号房卡柜",
    subtitle: "每号 1:1 专属持久化指纹，正常号永不过期；确认降智时一键定点作废，零误伤其他账号",
    showSearch: true,
    showViewMode: true,
  },
  retired: {
    title: "作废档案库",
    subtitle: "已隔离封存在 _retired/ 的降智旧指纹历史，对应账号冷静恢复后重登自动分配全新指纹",
    showSearch: true,
    showViewMode: false,
  },
  logs: {
    title: "实时审计日志",
    subtitle: "本地落盘记录每次切号归档、指纹初始化与定点作废行为（不含任何 Token 或密码）",
    showSearch: true,
    showViewMode: false,
  },
};

const uiState = {
  tab: "overview",
  viewMode: localStorage.getItem("cg_view_mode") || "grid",
  privacyMode: localStorage.getItem("cg_privacy") === "1",
  theme: localStorage.getItem("cg_theme") || "dark",
  search: "",
  snapshot: null,
  confirmAction: null,
};

const $ = (id) => document.getElementById(id);

function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function showToast(message, kind = "ok") {
  const stack = $("toastStack");
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = message;
  stack.appendChild(el);
  setTimeout(() => {
    el.style.opacity = "0";
    setTimeout(() => el.remove(), 200);
  }, 2800);
}

async function copyText(text) {
  if (!text || text === "-" || text.startsWith("<")) return;
  try {
    await navigator.clipboard.writeText(text);
    showToast("已复制到剪贴板");
  } catch {
    showToast("复制失败，请手动选中复制", "err");
  }
}

function pickDisplayEmail(email, masked) {
  if (uiState.privacyMode) {
    return masked || email || "未知邮箱";
  }
  return email || masked || "未知邮箱";
}

function applyThemeAndPrefs() {
  document.documentElement.setAttribute("data-theme", uiState.theme);
  $("themeLabel").textContent = uiState.theme === "dark" ? "暗黑" : "浅色";

  $("btnTogglePrivacy").classList.toggle("active", uiState.privacyMode);
  $("privacyLabel").textContent = uiState.privacyMode ? "隐私打码" : "完整邮箱";

  document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.view === uiState.viewMode);
  });
  const container = $("accountsContainer");
  if (container) {
    container.className = `accounts-container ${uiState.viewMode}`;
  }
}

function switchTab(tabName) {
  if (!TAB_META[tabName]) return;
  // 保留数据，离开列表时释放不再可见的卡片和日志节点。
  if (uiState.tab !== tabName) {
    clearCards();
    if (uiState.tab === "logs") $("logTerminal").replaceChildren();
    const scroller = document.querySelector(".content-scroll");
    scroller.scrollTop = 0;
    // 只对可见滚动区做进场动画，避免把整张长列表提升为合成层。
    scroller.getAnimations().forEach((animation) => animation.cancel());
    if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
      scroller.animate(
        [{ opacity: 0, transform: "translateY(4px)" }, { opacity: 1, transform: "translateY(0)" }],
        { duration: 180, easing: "ease-out" }
      );
    }
  }
  uiState.tab = tabName;

  document.querySelectorAll(".nav-item").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.tab === tabName);
  });
  document.querySelectorAll(".tab-panel").forEach((p) => {
    p.classList.toggle("active", p.id === `panel-${tabName}`);
  });

  const meta = TAB_META[tabName];
  $("pageTitle").textContent = meta.title;
  $("pageSubtitle").textContent = meta.subtitle;
  $("searchBox").style.display = meta.showSearch ? "flex" : "none";
  $("viewModeGroup").style.display = meta.showViewMode ? "flex" : "none";

  renderSnapshot();
}

function openConfirmModal(title, body, onConfirm) {
  $("modalTitle").textContent = title;
  $("modalBody").textContent = body;
  uiState.confirmAction = onConfirm;
  $("confirmModal").style.display = "grid";
}

function closeConfirmModal() {
  $("confirmModal").style.display = "none";
  uiState.confirmAction = null;
}

function renderSnapshot(previous) {
  const snap = uiState.snapshot;
  if (!snap) return;

  $("appVersionBadge").textContent = `v${snap.appVersion} · 指纹隔离`;
  $("badgeAccounts").textContent = String(snap.accounts.length);
  $("badgeRetired").textContent = String(snap.retired.length);

  // 侧边栏守护按钮状态
  const pill = $("btnToggleWatcher");
  pill.classList.toggle("paused", !snap.watcherRunning);
  $("guardPillText").textContent = snap.watcherRunning ? "守护运行中" : "守护已暂停";

  // 单实例互斥冲突横幅
  const banner = $("conflictBanner");
  if (snap.singletonConflict) {
    banner.style.display = "flex";
    $("conflictDesc").textContent = snap.legacyPythonPid
      ? `检测到旧版 Python 守护（PID=${snap.legacyPythonPid}）持有互斥锁。点击右侧可安全停止旧守护并由本桌面端接管。`
      : "检测到另一个守护实例持有互斥锁，点击右侧尝试停止旧版守护并接管，或关闭另一个同名程序。";
  } else {
    banner.style.display = "none";
  }

  renderTab(previous);
}

function renderTab(previous) {
  const snap = uiState.snapshot;
  if (!snap) return;
  if (uiState.tab === "accounts") {
    if (snap.accounts !== previous?.accounts) renderAccounts(snap.accounts);
    return;
  }
  if (uiState.tab === "retired") {
    if (snap.retired !== previous?.retired) renderRetired(snap.retired);
    return;
  }
  if (uiState.tab === "logs") {
    if (snap.recentLogs !== previous?.recentLogs || snap.codexDirDisplay !== previous?.codexDirDisplay) {
      renderLogs(snap.recentLogs, snap.codexDirDisplay);
    }
    return;
  }

  // 4 联指标卡
  $("mGuardState").textContent = snap.watcherRunning ? "运行中" : "已暂停";
  $("mGuardChip").textContent = snap.watcherRunning ? "双通道监听" : "未拦截";
  $("mGuardChip").className = `status-chip ${snap.watcherRunning ? "ok" : "muted"}`;

  $("mCodexState").textContent = snap.codexRunning ? "运行中" : "未运行";
  $("mCodexChip").textContent = snap.codexRunning ? "在线" : "待机";
  $("mCodexChip").className = `status-chip ${snap.codexRunning ? "ok" : "muted"}`;

  $("mAccountCount").textContent = String(snap.accounts.length);
  $("mRetiredCount").textContent = String(snap.retired.length);

  // 当前活跃槽位卡
  const isPending = snap.activeSlot === "fresh_pending" || !snap.activeSlot;
  $("ovSlotBadge").textContent = isPending ? "全新空白就绪" : "已绑定在线账号";
  $("ovSlotBadge").className = `status-chip ${isPending ? "info" : "ok"}`;
  $("ovEmail").textContent = isPending
    ? "暂无在线账号（已就绪全新空白指纹，可直接切号或登录）"
    : pickDisplayEmail(snap.currentEmail, snap.currentMaskedEmail);
  $("ovAccountKey").textContent = snap.activeSlot || "fresh_pending";
  $("ovInstallId").textContent = snap.currentInstallationId || "-";
  $("ovStatsigId").textContent = snap.currentStatsigId || "-";
  $("btnRetireOnlineQuick").style.display = isPending ? "none" : "inline-flex";

  // 环境自检列表
  if (snap.envChecks === previous?.envChecks) return;
  const checkList = $("envCheckList");
  checkList.innerHTML = snap.envChecks
    .map((item) => {
      const chipCls = item.status === "ok" ? "ok" : "warn";
      const chipText = item.status === "ok" ? "正常" : "需处理";
      const fixBtn = item.fixable
        ? `<button class="btn btn-amber" style="height:28px;padding:0 10px;font-size:11.5px;" data-fix-id="${escapeHtml(item.id)}">一键修复</button>`
        : `<span class="status-chip ${chipCls}">${chipText}</span>`;
      return `
        <div class="check-row">
          <div>
            <div class="check-title">${escapeHtml(item.title)}</div>
            <div class="check-detail">${escapeHtml(item.detail)}</div>
          </div>
          ${fixBtn}
        </div>
      `;
    })
    .join("");
}

// 把首尾未挂载的整行换成等高留白。上下各预留一行，键盘也能移到下一行。
function cardRange(count, columns, pitch, offset, height) {
  const rows = Math.ceil(count / columns);
  const visible = Math.ceil(height / pitch);
  // 筛选或改变列数后，滚动条可能还在旧列表的末尾。
  const first = Math.max(0, Math.min(Math.floor(offset / pitch) - 1, rows - visible - 1));
  const end = Math.min(rows, Math.max(first + 1, Math.ceil((offset + height) / pitch) + 1));
  return {
    start: first * columns,
    end: Math.min(count, end * columns),
    before: first * pitch,
    after: (rows - end) * pitch,
  };
}

let activeList = null;

class CardList {
  constructor(box, markup) {
    this.box = box;
    this.markup = markup;
    this.scroller = box.closest(".content-scroll");
    this.nodes = new Map();
    this.wrapper = document.createElement("div");
    this.paint = this.paint.bind(this);
    this.resize = new ResizeObserver(this.paint);
    this.resize.observe(this.scroller);
    this.resize.observe(box);
    this.scroller.addEventListener("scroll", this.paint, { passive: true });
    box.replaceChildren();
  }

  destroy() {
    this.resize.disconnect();
    this.scroller.removeEventListener("scroll", this.paint);
    this.box.replaceChildren();
    this.box.style.paddingBlock = "";
  }

  update(items) {
    this.items = items;
    this.range = null;
    this.paint();
  }

  paint() {
    const count = this.items.length;
    let range = { start: 0, end: count, before: 0, after: 0 };
    // 小列表直接更新，避免为了几个节点强制计算布局。
    if (count > 12) {
      if (!this.nodes.size) this.reconcile(0, 1);
      // 用布局高度，避免动画位移和大滚动偏移带来的浮点误差逐行累积。
      const height = parseFloat(getComputedStyle(this.box.firstElementChild).height);
      if (!height) return;
      const style = getComputedStyle(this.box);
      const columns = style.display === "grid" ? style.gridTemplateColumns.split(" ").length : 1;
      const offset = this.scroller.getBoundingClientRect().top - this.box.getBoundingClientRect().top;
      range = cardRange(count, columns, height + parseFloat(style.rowGap), offset, this.scroller.clientHeight);
    }
    const old = this.range;
    if (old?.before !== range.before || old?.after !== range.after) {
      this.box.style.paddingBlock = range.before + "px " + range.after + "px";
    }
    this.range = range;
    if (old?.start === range.start && old.end === range.end) return;
    this.reconcile(range.start, range.end);
  }

  reconcile(start, end) {
    for (const [i, entry] of this.nodes) {
      if (i < start || i >= end) {
        entry.node.remove();
        this.nodes.delete(i);
      }
    }
    const privacy = uiState.privacyMode;
    let cursor = this.box.firstElementChild;
    for (let i = start; i < end; i++) {
      const item = this.items[i];
      const old = this.nodes.get(i);
      if (old && old.privacy === privacy && sameSnapshot(old.item, item)) {
        old.item = item;
        cursor = old.node.nextElementSibling;
        continue;
      }
      this.wrapper.innerHTML = this.markup(item);
      const node = this.wrapper.firstElementChild;
      if (old) old.node.replaceWith(node);
      else this.box.insertBefore(node, cursor);
      this.nodes.set(i, { item, node, privacy });
      cursor = node.nextElementSibling;
    }
  }
}

function clearCards() {
  activeList?.destroy();
  activeList = null;
}

function renderCards(items, box, markup, empty) {
  const q = uiState.search.trim().toLowerCase();
  const filtered = q ? items.filter((item) =>
    (item.email || "").toLowerCase().includes(q) ||
    (item.accountKey || "").toLowerCase().includes(q) ||
    (item.installationId || "").toLowerCase().includes(q)
  ) : items;
  if (!filtered.length) {
    clearCards();
    box.innerHTML = empty;
    return;
  }
  if (!activeList) activeList = new CardList(box, markup);
  activeList.update(filtered);
}

function renderAccounts(accounts) {
  renderCards(accounts, $("accountsContainer"), accountsMarkup, `
      <div class="empty-state">
        <h3>${accounts.length === 0 ? "房卡柜当前为空" : "未找到匹配的账号档案"}</h3>
        <p>${accounts.length === 0 ? "在 Cockpit Tools 切号或 Codex App 登录后，系统会自动为每个账号建立独立指纹卡片。" : "请尝试更换搜索关键词。"}</p>
      </div>
    `);
}

function accountsMarkup(acc) {
  const emailDisplay = pickDisplayEmail(acc.email, acc.maskedEmail);
  const badge = acc.isOnline
    ? `<span class="status-chip ok">● 当前在线</span>`
    : `<span class="status-chip info">● 已归档 · 永不过期</span>`;
  return `
    <div class="account-card ${acc.isOnline ? "online" : ""}">
      <div class="account-top">
        <div class="account-email" title="${escapeHtml(emailDisplay)}">${escapeHtml(emailDisplay)}</div>
        <div class="account-subrow">
          <span class="account-key-pill">${escapeHtml(acc.accountKey)}</span>
          ${badge}
        </div>
      </div>

      <div class="account-meta">
        <div class="meta-line">
          <span class="meta-k">installation_id</span>
          <div class="kv-copy-wrap">
            <span class="meta-v mono">${escapeHtml(acc.installationId)}</span>
            <button class="copy-btn" data-copy-raw="${escapeHtml(acc.installationId)}">复制</button>
          </div>
        </div>
        <div class="meta-line">
          <span class="meta-k">statsig-id</span>
          <span class="meta-v mono">${escapeHtml(acc.statsigStableId)}</span>
        </div>
      </div>

      <div class="account-foot">
        <span class="account-time">${acc.isOnline ? "正在 Codex App 中使用" : `归档于 ${escapeHtml(acc.archivedAt)}`}</span>
        <button class="btn btn-danger-ghost" data-retire-key="${escapeHtml(acc.accountKey)}" data-retire-email="${escapeHtml(emailDisplay)}" data-retire-online="${acc.isOnline ? "1" : "0"}">
          作废旧指纹
        </button>
      </div>
    </div>
  `;
}

function renderRetired(retired) {
  renderCards(retired, $("retiredContainer"), retiredMarkup, `
      <div class="empty-state">
        <h3>暂无已作废指纹记录</h3>
        <p>当你通过「作废旧指纹」标记某个降智账号后，其旧指纹会被安全移入此处封存留底。</p>
      </div>
    `);
}

function retiredMarkup(r) {
  const emailDisplay = pickDisplayEmail(r.email, r.maskedEmail);
  return `
    <div class="account-card">
      <div class="account-top">
        <div class="account-email" title="${escapeHtml(emailDisplay)}">${escapeHtml(emailDisplay)}</div>
        <div class="account-subrow">
          <span class="account-key-pill">${escapeHtml(r.accountKey)} · ${escapeHtml(r.reason)}</span>
          <span class="status-chip danger-soft">已作废</span>
        </div>
      </div>
      <div class="account-meta">
        <div class="meta-line">
          <span class="meta-k">原 installation_id</span>
          <span class="meta-v mono">${escapeHtml(r.installationId)}</span>
        </div>
        <div class="meta-line">
          <span class="meta-k">封存目录</span>
          <span class="meta-v mono">${escapeHtml(r.folderName)}</span>
        </div>
      </div>
      <div class="account-foot">
        <span class="account-time">作废于 ${escapeHtml(r.retiredAt)}</span>
        <button class="btn btn-ghost-sm" data-delete-retired="${escapeHtml(r.folderName)}">彻底删除备份</button>
      </div>
    </div>
  `;
}

function renderLogs(lines, codexDirDisplay) {
  $("logPathHint").textContent = `${codexDirDisplay}\\fingerprint_guard.log（最近 ${lines.length} 条）`;
  const q = uiState.search.trim().toLowerCase();
  const filtered = q ? lines.filter((l) => l.toLowerCase().includes(q)) : lines;
  const term = $("logTerminal");

  if (filtered.length === 0) {
    term.innerHTML = `<div class="log-line">（暂无匹配日志）</div>`;
    return;
  }

  while (term.childElementCount > filtered.length) term.lastElementChild.remove();
  filtered.forEach((ln, i) => {
    const line = term.children[i] || term.appendChild(document.createElement("div"));
    const cls = ln.includes("[ERROR]") ? "error" : ln.includes("[WARN]") ? "warn" : "info";
    if (line.className !== `log-line ${cls}`) line.className = `log-line ${cls}`;
    if (line.textContent !== ln) line.textContent = ln;
  });
  term.scrollTop = term.scrollHeight;
}

// 快照由标量和扁平列表组成。逐项比较，避免为整个快照生成额外的 JSON 字符串。
function sameSnapshot(a, b) {
  if (a === b) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((v, i) => sameSnapshot(v, b[i]));
  }
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((k) => sameSnapshot(a[k], b[k]));
}

let revision = 0;
let snapshotVersion = null;
let pendingFetch = null;
let pollTimer = null;

function applySnapshot(snapshot, version = null) {
  revision++;
  // 操作结果和主动推送不带版本，下一次轮询必须重新校准。
  snapshotVersion = version;
  const previous = uiState.snapshot;
  if (previous) {
    // 一次比较同时复用未变化的数组，避免为不同页面重复扫描整份快照。
    const keys = Object.keys(snapshot);
    let changed = keys.length !== Object.keys(previous).length;
    for (const key of keys) {
      if (!sameSnapshot(previous[key], snapshot[key])) changed = true;
      else if (Array.isArray(snapshot[key])) snapshot[key] = previous[key];
    }
    if (!changed) return;
  }
  uiState.snapshot = snapshot;
  renderSnapshot(previous);
}

async function fetchSnapshot(silent = true) {
  if (!tauriCore) return;
  if (!pendingFetch) {
    const startedAt = revision;
    pendingFetch = tauriCore.invoke("get_dashboard_snapshot", { knownVersion: silent ? snapshotVersion : null })
      .then((reply) => {
        // 等待期间收到的推送或操作结果比旧请求更新。
        if (startedAt !== revision || !reply) return;
        const { snapshotVersion: version, ...snapshot } = reply;
        applySnapshot(snapshot, version);
      })
      .finally(() => { pendingFetch = null; });
  }
  try {
    await pendingFetch;
    if (!silent) showToast("状态已刷新");
  } catch (err) {
    showToast(`获取状态失败: ${err}`, "err");
  }
}

function bindEvents() {
  // 侧边栏导航与折叠
  document.querySelectorAll(".nav-item").forEach((btn) => {
    btn.addEventListener("click", () => switchTab(btn.dataset.tab));
  });
  $("btnToggleSidebar").addEventListener("click", () => {
    $("appShell").classList.toggle("collapsed");
  });

  // 主题与隐私切换
  $("btnToggleTheme").addEventListener("click", () => {
    uiState.theme = uiState.theme === "dark" ? "light" : "dark";
    localStorage.setItem("cg_theme", uiState.theme);
    applyThemeAndPrefs();
  });
  $("btnTogglePrivacy").addEventListener("click", () => {
    uiState.privacyMode = !uiState.privacyMode;
    localStorage.setItem("cg_privacy", uiState.privacyMode ? "1" : "0");
    applyThemeAndPrefs();
    if (uiState.tab !== "logs") renderTab();
  });

  // 网格 / 列表视图切换
  document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      uiState.viewMode = btn.dataset.view;
      localStorage.setItem("cg_view_mode", uiState.viewMode);
      applyThemeAndPrefs();
      renderTab();
    });
  });

  // 搜索框
  $("searchInput").addEventListener("input", (e) => {
    uiState.search = e.target.value;
    document.querySelector(".content-scroll").scrollTop = 0;
    renderTab();
  });

  // 守护启停
  $("btnToggleWatcher").addEventListener("click", async () => {
    try {
      applySnapshot(await tauriCore.invoke("toggle_guard_watcher"));
      showToast(uiState.snapshot.watcherRunning ? "后台指纹隔离守护已开启" : "后台守护已暂停");
    } catch (err) {
      showToast(String(err), "err");
    }
  });

  // 接管旧版 Python 守护
  $("btnTakeover").addEventListener("click", async () => {
    try {
      applySnapshot(await tauriCore.invoke("takeover_legacy_guard"));
      showToast("已安全停止旧版守护并完成接管！");
    } catch (err) {
      showToast(String(err), "err");
    }
  });

  // 刷新 / 启动 Codex / 强制全新指纹
  $("btnRefresh").addEventListener("click", () => fetchSnapshot(false));
  $("btnLaunchCodex").addEventListener("click", async () => {
    try {
      await tauriCore.invoke("launch_codex_app_cmd");
      showToast("已启动最新版 Codex App");
    } catch (err) {
      showToast(`启动失败: ${err}`, "err");
    }
  });
  $("btnForceFresh").addEventListener("click", () => {
    openConfirmModal(
      "强制初始化全新空白指纹？",
      "此操作会先将当前健康账号的指纹【正常保存归档】，随后关闭 Codex App、生成一套 100% 全新空白指纹并打开干净的登录页。\n\n适用于直接在 Codex App 内登录全新账号。",
      async () => {
        try {
          const newId = await tauriCore.invoke("force_fresh_fingerprint");
          showToast(`已生成全新指纹 (${newId.slice(0, 8)}...) 并打开登录页`);
          await fetchSnapshot(true);
        } catch (err) {
          showToast(`操作失败: ${err}`, "err");
        }
      }
    );
  });

  // 快捷作废当前在线号
  $("btnRetireOnlineQuick").addEventListener("click", () => {
    const snap = uiState.snapshot;
    if (!snap || !snap.activeSlot || snap.activeSlot === "fresh_pending") return;
    const displayEmail = pickDisplayEmail(snap.currentEmail, snap.currentMaskedEmail);
    triggerRetireModal(snap.activeSlot, displayEmail, true);
  });

  // 打开目录与复制日志
  $("btnOpenCodexDir").addEventListener("click", () => tauriCore.invoke("open_codex_folder_cmd", { target: "root" }));
  $("btnOpenLogDir").addEventListener("click", () => tauriCore.invoke("open_codex_folder_cmd", { target: "root" }));
  $("btnOpenRetiredDir").addEventListener("click", () => tauriCore.invoke("open_codex_folder_cmd", { target: "retired" }));
  $("btnCopyLogs").addEventListener("click", () => {
    const text = (uiState.snapshot?.recentLogs || []).join("\n");
    copyText(text);
  });

  // 事件委托：复制按钮、作废按钮、删除作废记录、一键修复
  document.addEventListener("click", async (e) => {
    const copyTargetBtn = e.target.closest("[data-copy-target]");
    if (copyTargetBtn) {
      const targetEl = $(copyTargetBtn.dataset.copyTarget);
      if (targetEl) copyText(targetEl.textContent);
      return;
    }
    const copyRawBtn = e.target.closest("[data-copy-raw]");
    if (copyRawBtn) {
      copyText(copyRawBtn.dataset.copyRaw);
      return;
    }
    const retireBtn = e.target.closest("[data-retire-key]");
    if (retireBtn) {
      triggerRetireModal(
        retireBtn.dataset.retireKey,
        retireBtn.dataset.retireEmail,
        retireBtn.dataset.retireOnline === "1"
      );
      return;
    }
    const delRetiredBtn = e.target.closest("[data-delete-retired]");
    if (delRetiredBtn) {
      const folder = delRetiredBtn.dataset.deleteRetired;
      openConfirmModal(
        "彻底删除已作废指纹备份？",
        `确认永久删除 _retired/${folder} 吗？\n删除后不可恢复，不影响当前任何正常账号。`,
        async () => {
          try {
            await tauriCore.invoke("delete_retired_entry", { folderName: folder });
            showToast("已彻底删除该作废备份");
            await fetchSnapshot(true);
          } catch (err) {
            showToast(`删除失败: ${err}`, "err");
          }
        }
      );
      return;
    }
    const fixBtn = e.target.closest("[data-fix-id]");
    if (fixBtn && fixBtn.dataset.fixId === "cockpit_switch") {
      try {
        await tauriCore.invoke("fix_cockpit_switch_cmd");
        showToast("已将 Cockpit codex_launch_on_switch 设为 false");
        await fetchSnapshot(true);
      } catch (err) {
        showToast(`修复失败: ${err}`, "err");
      }
    }
  });

  // 模态框确认与取消
  $("btnModalCancel").addEventListener("click", closeConfirmModal);
  $("confirmModal").addEventListener("click", (e) => {
    if (e.target === $("confirmModal")) closeConfirmModal();
  });
  $("btnModalConfirm").addEventListener("click", async () => {
    const fn = uiState.confirmAction;
    closeConfirmModal();
    if (fn) await fn();
  });
}

function triggerRetireModal(accountKey, displayEmail, isOnline) {
  const detail = isOnline
    ? `目标账号：【当前在线】${displayEmail} (${accountKey})\n\n确认后将关闭 Codex App，把该账号当前降智指纹直接移入 _retired/ 作废（绝不存回房卡柜），并清空登录态重置为全新空白指纹。\n该号几天后恢复重登时将自动分配全新指纹，其他正常账号完全不受影响。`
    : `目标账号：【已归档】${displayEmail} (${accountKey})\n\n确认后仅将该账号的旧指纹档案移入 _retired/ 作废，【不会关闭当前 Codex App】，也绝不影响其他任何正常账号。\n该号几天后恢复重登时将自动分配全新指纹。`;

  openConfirmModal("确认作废该降智账号的旧指纹？", detail, async () => {
    try {
      const msg = await tauriCore.invoke("retire_account_fingerprint", { accountKey });
      showToast(msg);
      await fetchSnapshot(true);
    } catch (err) {
      showToast(`作废失败: ${err}`, "err");
    }
  });
}

function syncVisibility() {
  clearInterval(pollTimer);
  pollTimer = null;
  document.documentElement.classList.toggle("in-tray", document.hidden);
  if (document.hidden) return;
  pollTimer = setInterval(() => fetchSnapshot(), 5000);
  return fetchSnapshot();
}

async function initApp() {
  applyThemeAndPrefs();
  bindEvents();
  document.addEventListener("visibilitychange", syncVisibility);
  // 静默启动也准备好首屏，之后仅在可见时轮询。
  const preload = syncVisibility() ?? fetchSnapshot();

  // 订阅 Rust 后台守护线程的实时状态变更推送
  if (tauriEvent) {
    await tauriEvent.listen("guard-state-changed", (event) => {
      if (event.payload) applySnapshot(event.payload);
    });
    await preload;
    requestAnimationFrame(() => requestAnimationFrame(() => tauriEvent.emit("dashboard-ready")));
  }
}

document.addEventListener("DOMContentLoaded", initApp);
