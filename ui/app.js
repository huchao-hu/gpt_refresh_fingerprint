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

function renderSnapshot() {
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

  // 账号房卡柜
  renderAccounts(snap.accounts);

  // 作废档案库
  renderRetired(snap.retired);

  // 实时审计日志
  renderLogs(snap.recentLogs, snap.codexDirDisplay);
}

function renderAccounts(accounts) {
  const q = uiState.search.trim().toLowerCase();
  const filtered = accounts.filter((acc) => {
    if (!q) return true;
    return (
      (acc.email || "").toLowerCase().includes(q) ||
      (acc.accountKey || "").toLowerCase().includes(q) ||
      (acc.installationId || "").toLowerCase().includes(q)
    );
  });

  const box = $("accountsContainer");
  box.className = `accounts-container ${uiState.viewMode}`;

  if (filtered.length === 0) {
    box.innerHTML = `
      <div class="empty-state">
        <h3>${accounts.length === 0 ? "房卡柜当前为空" : "未找到匹配的账号档案"}</h3>
        <p>${accounts.length === 0 ? "在 Cockpit Tools 切号或 Codex App 登录后，系统会自动为每个账号建立独立指纹卡片。" : "请尝试更换搜索关键词。"}</p>
      </div>
    `;
    return;
  }

  box.innerHTML = filtered
    .map((acc) => {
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
    })
    .join("");
}

function renderRetired(retired) {
  const q = uiState.search.trim().toLowerCase();
  const filtered = retired.filter((r) => {
    if (!q) return true;
    return (
      (r.email || "").toLowerCase().includes(q) ||
      (r.accountKey || "").toLowerCase().includes(q) ||
      (r.installationId || "").toLowerCase().includes(q)
    );
  });

  const box = $("retiredContainer");
  if (filtered.length === 0) {
    box.innerHTML = `
      <div class="empty-state">
        <h3>暂无已作废指纹记录</h3>
        <p>当你通过「作废旧指纹」标记某个降智账号后，其旧指纹会被安全移入此处封存留底。</p>
      </div>
    `;
    return;
  }

  box.innerHTML = filtered
    .map((r) => {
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
    })
    .join("");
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

  term.innerHTML = filtered
    .map((ln) => {
      const cls = ln.includes("[ERROR]") ? "error" : ln.includes("[WARN]") ? "warn" : "info";
      return `<div class="log-line ${cls}">${escapeHtml(ln)}</div>`;
    })
    .join("");
  term.scrollTop = term.scrollHeight;
}

async function fetchSnapshot(silent = true) {
  if (!tauriCore) return;
  try {
    uiState.snapshot = await tauriCore.invoke("get_dashboard_snapshot");
    renderSnapshot();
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
    renderSnapshot();
  });

  // 网格 / 列表视图切换
  document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      uiState.viewMode = btn.dataset.view;
      localStorage.setItem("cg_view_mode", uiState.viewMode);
      applyThemeAndPrefs();
      renderSnapshot();
    });
  });

  // 搜索框
  $("searchInput").addEventListener("input", (e) => {
    uiState.search = e.target.value;
    renderSnapshot();
  });

  // 守护启停
  $("btnToggleWatcher").addEventListener("click", async () => {
    try {
      uiState.snapshot = await tauriCore.invoke("toggle_guard_watcher");
      renderSnapshot();
      showToast(uiState.snapshot.watcherRunning ? "后台指纹隔离守护已开启" : "后台守护已暂停");
    } catch (err) {
      showToast(String(err), "err");
    }
  });

  // 接管旧版 Python 守护
  $("btnTakeover").addEventListener("click", async () => {
    try {
      uiState.snapshot = await tauriCore.invoke("takeover_legacy_guard");
      renderSnapshot();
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

async function initApp() {
  applyThemeAndPrefs();
  bindEvents();
  await fetchSnapshot(true);

  // 订阅 Rust 后台守护线程的实时状态变更推送
  if (tauriEvent) {
    await tauriEvent.listen("guard-state-changed", (event) => {
      if (event.payload) {
        uiState.snapshot = event.payload;
        renderSnapshot();
      }
    });
  }

  // 每 5 秒轻量同步一次外部进程状态（如用户手动打开/关闭 Codex App）
  setInterval(() => fetchSnapshot(true), 5000);
}

document.addEventListener("DOMContentLoaded", initApp);
