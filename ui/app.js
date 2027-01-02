/**
 * Codex Aegis · 仿 Cockpit Tools 风格桌面端交互脚本（零依赖纯原生 ES6）
 * 职责：封装 Tauri v2 IPC 调用、监听后台守护实时事件、渲染总览/房卡柜/作废库/审计日志
 */

const tauriCore = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;
const displayStore = window.AppPreferences ?? localStorage;

const TAB_META = {
  overview: {
    title: "总览仪表盘",
    subtitle: "",
    showSearch: false,
  },
  accounts: {
    title: "账号房卡柜",
    subtitle: "每号 1:1 专属持久化指纹，正常号永不过期；确认降智时一键定点作废，零误伤其他账号",
    showSearch: true,
  },
  gpt: {
    title: "GPT 账号管理",
    subtitle: "管理账号资料、登录授权和试用资格",
    showSearch: false,
  },
  mail: {
    title: "邮箱管理",
    subtitle: "按隐私地址查看本地邮件，手动收取新邮件",
    showSearch: false,
  },
  retired: {
    title: "作废档案库",
    subtitle: "已隔离封存在 _retired/ 的降智旧指纹历史，对应账号冷静恢复后重登自动分配全新指纹",
    showSearch: true,
  },
  logs: {
    title: "实时审计日志",
    subtitle: "本地落盘记录每次切号归档、指纹初始化与定点作废行为（不含任何 Token 或密码）",
    showSearch: true,
  },
  settings: {
    title: "设置",
    subtitle: "通用",
    showSearch: false,
  },
};

const uiState = {
  tab: "overview",
  privacyMode: true,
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

const copyResets = new WeakMap();

async function copyText(text, button) {
  if (!text || text === "-" || text.startsWith("<")) return;
  // 每个按钮独立计时，连续点击时只响应最后一次写入的结果。
  let timer;
  function reset() {
    clearTimeout(timer);
    button.classList.remove("copied");
    button.setAttribute("aria-label", "复制");
    copyResets.delete(button);
  }
  if (button) {
    copyResets.get(button)?.();
    copyResets.set(button, reset);
  }

  try {
    await navigator.clipboard.writeText(text);
  } catch {
    if (button && copyResets.get(button) !== reset) return;
    if (button) reset();
    showToast("复制失败，请手动选中复制", "err");
    return;
  }
  if (!button) return showToast("已复制到剪贴板");
  if (copyResets.get(button) !== reset) return;
  button.classList.add("copied");
  button.setAttribute("aria-label", "已复制");
  timer = setTimeout(reset, 2000);
}

function pickDisplayEmail(email, masked) {
  if (uiState.privacyMode) {
    return masked || "未知邮箱";
  }
  return email || masked || "未知邮箱";
}

function applyDisplayPrefs() {
  $("btnTogglePrivacy").classList.toggle("active", uiState.privacyMode);
  $("privacyLabel").textContent = uiState.privacyMode ? "隐私打码" : "完整邮箱";
}

function switchTab(tabName, mailTarget) {
  if (!TAB_META[tabName]) return;
  const enteringMail = tabName === "mail" && uiState.tab !== "mail";
  const enteringGpt = tabName === "gpt" && uiState.tab !== "gpt";
  const leavingGpt = uiState.tab === "gpt" && tabName !== "gpt";
  if (leavingGpt) window.GptUI?.close();
  if (uiState.tab === "mail" && tabName !== "mail") {
    window.MailUI?.close();
    masterCards.visible = false;
  }
  // 保留数据，离开列表时释放不再可见的卡片和日志节点。
  if (uiState.tab !== tabName) {
    clearCards();
    if (uiState.tab === "logs") $("logTerminal").replaceChildren();
    const scroller = document.querySelector(".content-scroll");
    scroller.scrollTop = 0;
    // 只对可见滚动区做进场动画，避免把整张长列表提升为合成层。
    scroller.getAnimations().forEach((animation) => animation.cancel());
    // GPT 页切换时同时挂载或释放整页控件，跳过滚动区淡入，查询完成即可直接阅读。
    if (!enteringGpt && !leavingGpt && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
      scroller.animate(
        [{ opacity: 0, transform: "translateY(4px)" }, { opacity: 1, transform: "translateY(0)" }],
        { duration: 180, easing: "ease-out" }
      );
    }
  }
  uiState.tab = tabName;

  document.querySelectorAll(".sidebar [data-tab]").forEach((btn) => {
    const active = btn.dataset.tab === tabName;
    btn.classList.toggle("active", active);
    if (active) btn.setAttribute("aria-current", "page");
    else btn.removeAttribute("aria-current");
  });
  document.querySelectorAll(".tab-panel").forEach((p) => {
    p.classList.toggle("active", p.id === `panel-${tabName}`);
  });

  const meta = TAB_META[tabName];
  $("pageTitle").textContent = meta.title;
  $("ovRuntime").hidden = tabName !== "overview";
  $("btnLaunchCodex").classList.toggle("on-overview", tabName === "overview");
  $("pageSubtitle").hidden = tabName === "overview";
  $("pageSubtitle").textContent = meta.subtitle;
  $("searchBox").style.display = meta.showSearch ? "flex" : "none";
  applyCardView();

  if (enteringMail) window.MailUI?.open({ ...mailContext(), target: mailTarget });
  if (enteringGpt) window.GptUI?.open(gptContext());
  window.StoragePanel?.visible(tabName === "settings" && !$("generalSettings").hidden);
  // open 已消费当前快照。以它为比较基准，避免立即再构建一次房卡摘要和邮箱索引。
  renderSnapshot(enteringGpt ? uiState.snapshot : undefined);
}

// 登录态写入和守护更新档案可能相差一帧。两者明确一致前不显示旧账号，不触发新账号操作。
function overviewIdentity(snapshot) {
  if (!snapshot) return { key: "", changing: true };
  const { activeSlot, observedAuth } = snapshot;
  if (observedAuth === "signed_out") return { key: "", changing: false };
  const key = activeSlot && activeSlot !== "fresh_pending" && activeSlot !== "fresh_forced" ? activeSlot : "";
  if (observedAuth && observedAuth !== key) return { key: "", changing: true };
  return { key, changing: false };
}

function syncOverviewMail() {
  window.OverviewMail?.update({
    snapshot: uiState.snapshot,
    identity: overviewIdentity(uiState.snapshot),
    privacy: uiState.privacyMode,
    visible: uiState.tab === "overview" && !document.hidden,
    openMail: target => switchTab("mail", target),
  });
}

let gptCardsUnavailable = false;
function gptContext() {
  return {
    privacy: uiState.privacyMode, readOnly: !!uiState.snapshot?.singletonConflict,
    cards: gptCardsUnavailable ? null : uiState.snapshot?.accounts?.map(({ accountKey, email }) => ({ accountKey, email })) ?? null,
  };
}

function mailContext() {
  // 邮箱页只读关联地址，不传指纹、安装 ID 或其他账号资料。
  const accounts = (uiState.snapshot?.accounts || []).map(({ email }) => ({ email }));
  return { privacy: uiState.privacyMode, accounts, masterView: masterCards.view,
    masterOrder: masterCards.order, onMasterVisible, onMasterPage };
}

function openConfirmModal(title, body, onConfirm) {
  activeList?.drag?.cancel();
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
  syncOverviewMail();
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
  if (uiState.tab === "gpt") {
    if (!previous || snap?.accounts !== previous.accounts || snap?.singletonConflict !== previous.singletonConflict)
      window.GptUI?.context(gptContext());
    return;
  }
  if (uiState.tab === "mail") {
    if (!previous || snap?.accounts !== previous.accounts) window.MailUI?.context(mailContext());
    return;
  }
  if (!snap || uiState.tab === "settings") return;
  if (uiState.tab === "accounts") {
    if (!previous || !sameSnapshot(snap.switchSummary, previous.switchSummary)) {
      renderSwitchSummary(snap.switchSummary);
    }
    if (snap.accounts !== previous?.accounts || !sameSnapshot(snap.accountTransition, previous?.accountTransition)) {
      renderAccounts(cardPages.accounts.order.items ?? snap.accounts);
    }
    return;
  }
  if (uiState.tab === "retired") {
    if (snap.retired !== previous?.retired) renderRetired(cardPages.retired.order.items ?? snap.retired);
    return;
  }
  if (uiState.tab === "logs") {
    if (snap.recentLogs !== previous?.recentLogs || snap.codexDirDisplay !== previous?.codexDirDisplay) {
      renderLogs(snap.recentLogs, displayStore.boot?.logPath || `${snap.codexDirDisplay}\\fingerprint_guard.log`);
    }
    return;
  }

  if (snap.watcherRunning !== previous?.watcherRunning || snap.singletonConflict !== previous?.singletonConflict) {
    const guard = $("mGuardState");
    guard.textContent = snap.singletonConflict ? "守护只读" : snap.watcherRunning ? "守护运行中" : "守护已暂停";
    guard.className = snap.watcherRunning && !snap.singletonConflict ? "ok" : "warn";
  }
  if (snap.codexRunning !== previous?.codexRunning) {
    $("mCodexState").textContent = snap.codexRunning ? "Codex 运行中" : "Codex 未运行";
    $("mCodexState").className = snap.codexRunning ? "ok" : "";
  }
  if (snap.accounts.length !== previous?.accounts?.length) $("mAccountCount").textContent = String(snap.accounts.length);
  if (snap.retired.length !== previous?.retired?.length) $("mRetiredCount").textContent = String(snap.retired.length);
  if (!previous || !sameSnapshot(snap.switchSummary, previous.switchSummary)) {
    renderSwitchSummary(snap.switchSummary, "ovSwitch");
  }
  if (!previous || snap.envChecks !== previous.envChecks) renderEnvironment(snap.envChecks);
  // 日志等无关更新不打断设备标识的文本选择或复制反馈。
  if (!previous || snap.activeSlot !== previous.activeSlot || snap.observedAuth !== previous.observedAuth ||
      snap.currentEmail !== previous.currentEmail || snap.currentMaskedEmail !== previous.currentMaskedEmail ||
      snap.currentInstallationId !== previous.currentInstallationId || snap.currentStatsigId !== previous.currentStatsigId) {
    renderOverviewAccount(snap);
  }
}

function renderOverviewAccount(snap) {
  const { key: slot, changing: syncing } = overviewIdentity(snap);
  const forced = snap.activeSlot === "fresh_forced" && !syncing;
  const bound = !!slot;
  const badge = $("ovSlotBadge");
  badge.textContent = bound ? "已绑定" : syncing ? "同步中" : forced ? "强制全新就绪"
    : snap.activeSlot === "fresh_pending" ? "待绑定" : "已退出";
  badge.className = bound ? "ov-pill ok" : "ov-pill";
  $("ovEmail").textContent = bound ? pickDisplayEmail(snap.currentEmail, snap.currentMaskedEmail)
    : syncing ? "正在确认当前账号…" : "尚未绑定账号";
  $("ovAccountKey").textContent = bound ? slot : "";
  $("ovIdentifiers").hidden = !bound;
  $("btnRetireOnlineQuick").hidden = !bound;
  const notice = $("ovAccountNotice");
  notice.hidden = bound;
  notice.textContent = bound ? "" : forced ? "已启用强制全新指纹，下次登录将跳过 Cockpit 对齐。"
    : syncing ? "同步完成后显示账号和设备标识。" : "完成 Codex 登录后，这里会显示账号和设备标识。";

  const plan = $("ovPlan");
  plan.hidden = !bound;
  plan.dataset.planKey = bound ? slot : "";
  // 沿用房卡柜的套餐缓存与更新事件，不额外发起同步。
  if (bound && window.planBadges) window.planBadges.paint(plan);
  else {
    plan.dataset.plan = "";
    plan.textContent = bound ? "—" : "";
    plan.title = bound ? "套餐未知" : "";
  }
  for (const [id, value] of [["ovInstallId", snap.currentInstallationId], ["ovStatsigId", snap.currentStatsigId]]) {
    const node = $(id);
    const actual = bound && value && value !== "-" && !value.startsWith("<");
    const text = !bound ? "" : actual ? value : value === "<pending-init>" ? "待初始化" : "暂无";
    if (node.textContent !== text) {
      const button = $(id + "Copy");
      copyResets.get(button)?.();
      button.disabled = !actual;
      node.textContent = text;
    }
  }
}

function renderEnvironment(checks = []) {
  const list = $("envCheckList");
  const summary = $("ovCheckSummary");
  const issues = checks.filter(item => item.status !== "ok").length;
  summary.textContent = !checks.length ? "暂无结果" : issues ? `${issues} 项需处理` : `${checks.length} 项正常`;
  summary.className = !checks.length ? "ov-pill" : issues ? "ov-pill warn" : "ov-pill ok";
  // 自检变化时保留已展开的条目，新出现的异常自动展开。
  const existing = new Map(Array.from(list.querySelectorAll("details"), el => [el.dataset.check, el]));
  list.innerHTML = checks.map(({ id, status, title, detail, fixable }) => {
    const ok = status === "ok";
    const previous = existing.get(id);
    const open = previous?.open || (!ok && previous?.className !== "warn");
    let label = title, line = ok ? "正常" : "需处理";
    let icon = '<rect x="2" y="4" width="20" height="14" rx="2"/><path d="M8 21h8m-4-3v3"/>';
    if (id === "cockpit_switch") {
      label = "Cockpit 切号设置";
      line = !ok ? "重复启动风险 · 可修复" : detail.includes("codex_launch_on_switch") ? "由守护程序接管启动" : "使用原生 Codex 模式";
      icon = '<path d="M3 7h17l-4-4m5 14H4l4 4M20 7l-4 4M4 17l4-4"/>';
    } else if (id === "config_toml") {
      label = "Codex 配置文件";
      line = ok ? "config.toml 未发现异常" : "检测到已废弃的配置项";
      icon = '<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zm0 0v6h6M8 13h8m-8 4h6"/>';
    } else if (id === "remote_control") {
      label = "远程控制记录";
      line = ok ? "未发现其他账号残留" : "发现多账号注册记录";
    }
    const mark = ok ? '<circle cx="12" cy="12" r="9"/><path d="m8 12 2.6 2.6L16 9"/>'
      : '<path d="M10.5 4a1.7 1.7 0 0 1 3 0L22 19a1.5 1.5 0 0 1-1.4 2H3.4A1.5 1.5 0 0 1 2 19zM12 10v4m0 3v.1"/>';
    const repair = !ok && fixable && id === "cockpit_switch"
      ? '<button type="button" class="btn btn-amber" data-fix-id="cockpit_switch">一键修复</button>' : "";
    return `<details data-check="${escapeHtml(id)}" class="${ok ? "ok" : "warn"}"${open ? " open" : ""}>
      <summary>
        <svg viewBox="0 0 24 24" aria-hidden="true">${icon}</svg>
        <span><strong>${escapeHtml(label)}</strong>${escapeHtml(line)}</span>
        <svg class="ov-mark" viewBox="0 0 24 24" role="img" aria-label="${ok ? "正常" : "需处理"}">${mark}</svg>
        <svg class="ov-arrow" viewBox="0 0 24 24" aria-hidden="true"><path d="m9 6 6 6-6 6"/></svg>
      </summary>
      <div>${escapeHtml(detail)}${repair}</div>
    </details>`;
  }).join("");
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
  constructor(box, markup, order) {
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
    this.order = order;
    this.drag = window.CardDrag?.attach(box, {
      scroller: this.scroller, virtual: true,
      getIds: () => order.valid ? this.pageIds : [],
      locked: () => order.locked,
      commit: (from, to) => {
        if (activeList === this && order.move(this.pageIds, from, to)) renderTab();
      },
    });
  }

  destroy() {
    this.drag?.destroy();
    this.resize.disconnect();
    this.scroller.removeEventListener("scroll", this.paint);
    this.box.replaceChildren();
    this.box.style.paddingBlock = "";
  }

  update(items) {
    this.drag?.cancel();
    this.items = items;
    this.pageIds = items.map(item => item[this.order.field]);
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
    this.drag?.paint();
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
      node.dataset.sortId = this.pageIds[i];
      window.planBadges?.paint(node.querySelector(".plan-badge"));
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
  $("cardPagination").hidden = true;
}

// 三个列表共用底部分页栏，各自保存视图、页码和每页条数。
const PAGE_SIZES = [20, 50, 100];
const cardPages = {};
const masterCards = {
  viewKey: "cg_mail_master_view_mode", view: "grid", visible: false,
  sizeKey: "cg_mail_master_page_size", page: 1, size: 50,
};
function loadDisplayPrefs() {
  const read = key => {
    try { return displayStore.getItem(key); }
    catch { return key === "cg_privacy" ? "1" : null; }
  };
  uiState.privacyMode = read("cg_privacy") === "1";
  const view = key => read(key) === "list" ? "list" : "grid";
  const pageSize = (key, fallback) => {
    const saved = Number(read(key));
    return PAGE_SIZES.includes(saved) ? saved : fallback;
  };
  masterCards.view = view(masterCards.viewKey);
  masterCards.size = pageSize(masterCards.sizeKey, 50);
  masterCards.order = new window.CardOrder("mail_master", read, saveDisplayPref);
  for (const tab of ["accounts", "retired"]) {
    const sizeKey = "cg_" + tab + "_page_size";
    const viewKey = tab === "accounts" ? "cg_view_mode" : "cg_retired_view_mode";
    cardPages[tab] = {
      sizeKey, viewKey, page: 1,
      order: new window.CardOrder(tab, read, saveDisplayPref),
      size: pageSize(sizeKey, PAGE_SIZES[0]),
      view: view(viewKey),
    };
  }
}
if (!displayStore.ready) loadDisplayPrefs();

async function saveDisplayPref(key, value) {
  if (displayStore.boot?.readonly) {
    showToast("当前为只读窗口，显示偏好仅在本次打开期间生效。");
    return;
  }
  if (displayStore.frozen && key === "cg_accounts_order_v1") {
    displayStore.deferAccountOrder(() => saveDisplayPref(key, value));
    return;
  }
  try {
    if (typeof value === "function") await displayStore.setLatest(key,value);
    else await displayStore.setItem(key,value);
  }
  catch { showToast("界面已更新，但偏好未保存，请重试。", "err"); }
}

function onMasterVisible(visible) {
  if (uiState.tab !== "mail" || masterCards.visible === visible) return;
  masterCards.visible = visible;
  if (!visible) $("cardPagination").hidden = true;
  applyCardView();
}

function onMasterPage(total, reset) {
  if (uiState.tab !== "mail" || !masterCards.visible) return;
  if (reset) masterCards.page = 1;
  return updateCardPagination(masterCards, total);
}

function activeCardView() {
  return uiState.tab === "mail" && masterCards.visible ? masterCards : cardPages[uiState.tab];
}

function applyCardView() {
  const state = activeCardView();
  $("viewModeGroup").style.display = state ? "flex" : "none";
  if (!state) return;

  const containerId = state === masterCards ? "mailMasterList" : uiState.tab + "Container";
  if (state !== masterCards) $(containerId).className = `accounts-container ${state.view}`;
  document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
    btn.setAttribute("aria-controls", containerId);
    btn.setAttribute("aria-pressed", String(btn.dataset.view === state.view));
  });
}

function changeCardView(view) {
  const state = activeCardView();
  if (!state || state.view === view || (view !== "grid" && view !== "list")) return;
  state.view = view;
  saveDisplayPref(state.viewKey, view);
  applyCardView();
  if (state === masterCards) window.MailUI.setMasterView(view);
  else renderTab();
}

function pageBounds(total, requested, size) {
  const pages = Math.max(1, Math.ceil(total / size));
  const page = Math.min(pages, Math.max(1, requested));
  const start = (page - 1) * size;
  return { page, pages, start, end: Math.min(start + size, total) };
}

function changeCardPage(delta, size) {
  const state = activeCardView();
  if (!state) return;
  if (size !== undefined) {
    if (!PAGE_SIZES.includes(size)) return;
    // 让原来页首的记录留在新的一页中。
    state.page = Math.floor((state.page - 1) * state.size / size) + 1;
    state.size = size;
    saveDisplayPref(state.sizeKey, String(size));
  } else {
    state.page += delta;
  }
  if (state === masterCards) return window.MailUI.renderMasterPage();
  document.querySelector(".content-scroll").scrollTop = 0;
  renderTab();
}

function updateCardPagination(state, total) {
  const bounds = pageBounds(total, state.page, state.size);
  const { page, pages, start, end } = bounds;
  // 后台刷新使末页消失时，直接显示最后一个有效页。
  if (page !== state.page) {
    const scroller = state === masterCards ? $("mailMasterList") : document.querySelector(".content-scroll");
    if (scroller) scroller.scrollTop = 0;
  }
  state.page = page;
  $("cardPagination").hidden = !total;
  if (!total) return bounds;

  const range = `显示 ${start + 1} - ${end} 条，共 ${total} 条`;
  const number = `第 ${page} / ${pages} 页`;
  if ($("pageRange").textContent !== range) $("pageRange").textContent = $("pageRange").title = range;
  if ($("pageNumber").textContent !== number) $("pageNumber").textContent = number;
  $("pageSize").value = String(state.size);
  $("prevPage").disabled = page === 1;
  $("nextPage").disabled = page === pages;
  return bounds;
}

function paginateCards(items) {
  const { start, end } = updateCardPagination(cardPages[uiState.tab], items.length);
  return items.slice(start, end);
}

function renderCards(items, box, markup, empty) {
  const q = uiState.search.trim().toLowerCase();
  const filtered = q ? items.filter((item) =>
    (item.email || "").toLowerCase().includes(q) ||
    (item.accountKey || "").toLowerCase().includes(q) ||
    (item.installationId || "").toLowerCase().includes(q)
  ) : items;
  const pageItems = paginateCards(filtered);
  if (!pageItems.length) {
    clearCards();
    box.innerHTML = empty;
    return;
  }
  if (!activeList) activeList = new CardList(box, markup, cardPages[uiState.tab].order);
  activeList.update(pageItems);
}

function renderSwitchSummary(summary, prefix = "switch") {
  // 旧版快照缺少统计时不能当作零次。搜索、翻页时也不重复播报相同的数字。
  const ready = summary?.status === "ready" &&
    [summary.accounts, summary.switches].every(n => Number.isSafeInteger(n) && n >= 0);
  const notice = summary?.status === "incomplete" ? "记录不全，暂不统计" : "统计暂不可用";
  const setText = (id, text) => {
    const node = $(id);
    if (node.textContent !== text) node.textContent = text;
  };
  setText(prefix + "Accounts", ready ? String(summary.accounts) : "");
  setText(prefix + "Count", ready ? String(summary.switches) : "");
  setText(prefix + "Notice", ready ? "" : notice);
  $(prefix + "Numbers").hidden = !ready;
  $(prefix + "Notice").hidden = ready;
}

function renderAccounts(accounts) {
  renderCards(accounts, $("accountsContainer"), accountsMarkup, `
      <div class="empty-state">
        <h3>${accounts.length === 0 ? "房卡柜当前为空" : "未找到匹配的账号档案"}</h3>
        <p>${accounts.length === 0 ? "在 Cockpit Tools 切号或 Codex App 登录后，系统会自动为每个账号建立独立指纹卡片。" : "请尝试更换搜索关键词。"}</p>
      </div>
    `);
}

const retiredFingerprintIcon = `
  <svg class="retired-fingerprint" viewBox="0 0 24 24" fill="none" stroke="currentColor"
       stroke-width="1.8" stroke-linecap="round" aria-hidden="true">
    <path d="M3 13.8v-2.3a9 9 0 0 1 18 0M20.8 14.6l-.5 2.5"/>
    <path d="M4.6 17.6c1.6-2.1 1.5-4.1 1.5-6.1a5.9 5.9 0 0 1 11.8 0c0 3.1-.5 6-1.5 8.6"/>
    <path d="M7.2 20.3c1.5-2.4 2-5.2 2-8.8a2.8 2.8 0 0 1 5.6 0c0 3.7-.6 7.1-1.9 10"/>
    <path d="M12 11.5c0 3.8-.7 7-2.1 10.1"/>
  </svg>`;

const trashIcon = `
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
       stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M3 6h18M9 6V4a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v2M5 6v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V6M10 10v8M14 10v8"/>
  </svg>`;

function cardHeading(emailDisplay, accountKey) {
  const email = escapeHtml(emailDisplay);
  return `<div class="account-heading">
    <div class="account-email" title="${email}">${email}</div>
    <span class="plan-badge" data-plan-key="${escapeHtml(accountKey)}" title="套餐未知">—</span>
  </div>`;
}

function accountsMarkup(acc) {
  const emailDisplay = pickDisplayEmail(acc.email, acc.maskedEmail);
  const badge = acc.isOnline
    ? `<span class="status-chip ok">● 当前在线</span>`
    : `<span class="status-chip info">● 已归档 · 永不过期</span>`;
  return `
    <div class="account-card ${acc.isOnline ? "online" : ""}">
      <div class="account-top">
        ${cardHeading(emailDisplay, acc.accountKey)}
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
            <button type="button" class="copy-btn" aria-label="复制" data-copy-raw="${escapeHtml(acc.installationId)}"></button>
          </div>
        </div>
        <div class="meta-line">
          <span class="meta-k">statsig-id</span>
          <span class="meta-v mono">${escapeHtml(acc.statsigStableId)}</span>
        </div>
      </div>

      <div class="account-foot">
        <span class="account-time">${acc.isOnline ? "正在 Codex App 中使用" : `归档于 ${escapeHtml(acc.archivedAt)}`}</span>
        <button type="button" class="btn card-remove" aria-label="作废旧指纹"
          data-retire-key="${escapeHtml(acc.accountKey)}" data-retire-email="${escapeHtml(emailDisplay)}" data-retire-online="${acc.isOnline ? "1" : "0"}">
          ${retiredFingerprintIcon}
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
  const archiveLabel = `${escapeHtml(r.accountKey)} · ${escapeHtml(r.reason)}`;
  const installationId = escapeHtml(r.installationId);
  const folderName = escapeHtml(r.folderName);
  return `
    <div class="account-card">
      <div class="account-top">
        ${cardHeading(emailDisplay, r.accountKey)}
        <div class="account-subrow">
          <span class="account-key-pill" title="${archiveLabel}">${archiveLabel}</span>
          <span class="status-chip danger-soft">已作废</span>
        </div>
      </div>
      <div class="account-meta">
        <div class="meta-line">
          <span class="meta-k">原 installation_id</span>
          <span class="meta-v mono" title="${installationId}">${installationId}</span>
        </div>
        <div class="meta-line">
          <span class="meta-k">封存目录</span>
          <span class="meta-v mono" title="${folderName}">${folderName}</span>
        </div>
      </div>
      <div class="account-foot">
        <span class="account-time">作废于 ${escapeHtml(r.retiredAt)}</span>
        <button type="button" class="btn card-remove" aria-label="彻底删除备份" data-delete-retired="${folderName}">
          ${trashIcon}
        </button>
      </div>
    </div>
  `;
}

function renderLogs(lines, path) {
  $("logPathHint").textContent = `${path}（最近 ${lines.length} 条）`;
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
  if (cardPages.accounts.order.isOlder(snapshot.accountTransition?.id)) return;
  revision++;
  // 操作结果和主动推送不带版本，下一次轮询必须重新校准。
  snapshotVersion = version;
  const previous = uiState.snapshot;
  const restoredCards = gptCardsUnavailable;
  gptCardsUnavailable = false;
  if (previous) {
    // 一次比较同时复用未变化的数组，避免为不同页面重复扫描整份快照。
    const keys = Object.keys(snapshot);
    let changed = keys.length !== Object.keys(previous).length;
    for (const key of keys) {
      if (!sameSnapshot(previous[key], snapshot[key])) changed = true;
      else if (Array.isArray(snapshot[key])) snapshot[key] = previous[key];
    }
    // 房卡或只读状态发生变化时，交给下方 renderTab 用新快照通知，避免先发旧权限。
    if (restoredCards && uiState.tab === "gpt" && snapshot.accounts === previous.accounts &&
        snapshot.singletonConflict === previous.singletonConflict)
      window.GptUI?.context(gptContext());
    if (!changed) return;
  }
  // 切号可能发生在后台或其他页。即使账号列表看起来没变，也要处理新的切换序号。
  if (snapshot.accounts && (snapshot.accounts !== previous?.accounts ||
      !sameSnapshot(snapshot.accountTransition, previous?.accountTransition))) {
    cardPages.accounts.order.update(snapshot.accounts, snapshot.accountTransition);
  }
  if (snapshot.retired && snapshot.retired !== previous?.retired) cardPages.retired.order.update(snapshot.retired);
  uiState.snapshot = snapshot;
  renderSnapshot(previous);
  if (snapshot.accounts !== previous?.accounts || snapshot.retired !== previous?.retired) {
    window.planBadges?.setCards(snapshot.accounts, snapshot.retired);
  }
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
      }, err => {
        if (startedAt !== revision) return;
        // 失败后不能沿用旧窗口的数字。清掉版本，恢复时即使内容没变也重新取数。
        if (uiState.snapshot) {
          applySnapshot({ ...uiState.snapshot, switchSummary: { status: "unavailable" } });
          gptCardsUnavailable = true;
          if (uiState.tab === "gpt") window.GptUI?.context(gptContext());
        } else {
          renderSwitchSummary(null);
          renderSwitchSummary(null, "ovSwitch");
          $("mGuardState").textContent = "守护状态未知";
          $("mCodexState").textContent = "Codex 状态未知";
          $("ovSlotBadge").textContent = "暂不可用";
          $("ovCheckSummary").textContent = "暂无结果";
          $("ovEmail").textContent = "无法读取账号，请刷新重试";
        }
        throw err;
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

async function openCodexApp({ currentTarget: button }) {
  if (button.disabled) return;
  button.disabled = true;
  button.setAttribute("aria-busy", "true");
  try {
    const result = await tauriCore.invoke("launch_codex_app_cmd");
    switch (result) {
      case "foreground":
        showToast("已打开 Codex App");
        break;
      case "background":
        showToast("Codex 已在运行，请从任务栏打开窗口。", "info");
        break;
      case "noWindow":
        showToast("Codex 正在运行，暂未找到可显示的窗口。", "info");
        break;
      default:
        showToast("尚未确认 Codex App 已打开，请稍后查看。", "info");
    }
  } catch (err) {
    showToast(String(err), "err");
  } finally {
    button.removeAttribute("aria-busy");
    button.disabled = false;
  }
}

function bindEvents() {
  // 侧边栏导航与折叠
  document.querySelectorAll(".sidebar [data-tab]").forEach((btn) => {
    btn.addEventListener("click", () => switchTab(btn.dataset.tab));
  });
  $("btnToggleSidebar").addEventListener("click", () => {
    $("appShell").classList.toggle("collapsed");
  });

  $("btnSwitchHelp").addEventListener("click", ({ currentTarget: button }) => {
    const help = $("switchHelp");
    help.hidden = !help.hidden;
    button.setAttribute("aria-expanded", String(!help.hidden));
    button.querySelector("span").textContent = help.hidden ? "查看说明" : "收起说明";
    // 收放说明会改变列表起点，容器本身的尺寸可能不变。
    activeList?.paint();
  });

  // 隐私切换
  $("btnTogglePrivacy").addEventListener("click", () => {
    uiState.privacyMode = !uiState.privacyMode;
    saveDisplayPref("cg_privacy", uiState.privacyMode ? "1" : "0");
    applyDisplayPrefs();
    syncOverviewMail();
    if (uiState.tab !== "logs") renderTab();
  });

  // 网格 / 列表视图切换
  document.querySelectorAll("#viewModeGroup .seg-btn").forEach((btn) => {
    btn.addEventListener("click", () => changeCardView(btn.dataset.view));
  });

  // 搜索框
  $("searchInput").addEventListener("input", (e) => {
    uiState.search = e.target.value;
    for (const state of Object.values(cardPages)) state.page = 1;
    document.querySelector(".content-scroll").scrollTop = 0;
    renderTab();
  });

  for (const size of PAGE_SIZES) $("pageSize").add(new Option(size + " 条/页", String(size)));
  $("pageSize").addEventListener("change", e => changeCardPage(0, Number(e.target.value)));
  $("prevPage").addEventListener("click", () => changeCardPage(-1));
  $("nextPage").addEventListener("click", () => changeCardPage(1));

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
      if (displayStore.boot?.readonly && !uiState.snapshot.singletonConflict) {
        // 接管后重新按主实例读取最新偏好，避免以只读窗口的旧状态覆盖主实例设置。
        window.location.reload();
        return;
      }
      showToast("已安全停止旧版守护并完成接管！");
    } catch (err) {
      showToast(String(err), "err");
    }
  });

  // 刷新 / 启动 Codex / 强制全新指纹
  $("btnRefresh").addEventListener("click", () => {
    if (uiState.tab === "mail") window.MailUI?.refresh();
    if (uiState.tab === "gpt") window.GptUI?.refresh();
    if (uiState.tab === "overview") window.OverviewMail?.refresh();
    fetchSnapshot(false);
  });
  $("btnLaunchCodex").addEventListener("click", openCodexApp);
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
    if (!overviewIdentity(snap).key) return;
    const displayEmail = pickDisplayEmail(snap.currentEmail, snap.currentMaskedEmail);
    triggerRetireModal(snap.activeSlot, displayEmail, true);
  });

  // 打开目录与复制日志
  $("btnOpenCodexDir").addEventListener("click", () => tauriCore.invoke("open_codex_folder_cmd", { target: "root" }));
  $("btnOpenLogDir").addEventListener("click", () => tauriCore.invoke("open_codex_folder_cmd", { target: "logs" }));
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
      if (targetEl) copyText(targetEl.textContent, copyTargetBtn);
      return;
    }
    const copyRawBtn = e.target.closest("[data-copy-raw]");
    if (copyRawBtn) {
      copyText(copyRawBtn.dataset.copyRaw, copyRawBtn);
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
  const fromOverview = uiState.tab === "overview";
  const detail = isOnline
    ? `目标账号：【当前在线】${displayEmail} (${accountKey})\n\n确认后将关闭 Codex App，把该账号当前降智指纹直接移入 _retired/ 作废（绝不存回房卡柜），并清空登录态重置为全新空白指纹。\n该号几天后恢复重登时将自动分配全新指纹，其他正常账号完全不受影响。`
    : `目标账号：【已归档】${displayEmail} (${accountKey})\n\n确认后仅将该账号的旧指纹档案移入 _retired/ 作废，【不会关闭当前 Codex App】，也绝不影响其他任何正常账号。\n该号几天后恢复重登时将自动分配全新指纹。`;

  openConfirmModal("确认作废该降智账号的旧指纹？", detail, async () => {
    if (fromOverview && overviewIdentity(uiState.snapshot).key !== accountKey) {
      showToast("当前账号已变化，请重新确认要作废的指纹。", "err");
      return;
    }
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
  syncOverviewMail();
  if (document.hidden) return;
  pollTimer = setInterval(() => fetchSnapshot(), 5000);
  return fetchSnapshot();
}

async function initApp() {
  if (displayStore.ready) {
    await displayStore.ready;
    if (displayStore.boot.recovery) return;
    loadDisplayPrefs();
    const root = displayStore.boot.profilesPath;
    if (root) $("retiredPath").textContent = root + "\\_retired";
    if (displayStore.boot.failed) showToast("读取设置失败，已开启隐私打码。请重启应用后重试。", "err");
  }
  applyDisplayPrefs();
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
