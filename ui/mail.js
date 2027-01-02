(() => {
  "use strict";

  const receiptTasks = window.MailReceive;
  const iconPaths = {
    lock: '<rect x="4" y="10" width="16" height="12" rx="3"/><path d="M7 10V7a5 5 0 1 1 10 0v3m-5 5v3"/>',
    eye: '<path d="M2 12q10-16 20 0-10 16-20 0"/><circle cx="12" cy="12" r="3"/>',
    hide: '<path d="M3 3l18 18M9 5q7-2 13 7l-3 4M5 8l-3 4q6 9 13 7"/>',
    trash: '<path d="M3 6h18M9 6V4c0-1 .5-1.5 1.5-1.5h3C14.5 2.5 15 3 15 4v2m-9.5 0 1.1 13a2 2 0 0 0 2 2h6.8a2 2 0 0 0 2-2l1.1-13M10 10v7m4-7v7"/>',
    pull: '<path d="M6.7 17.5A4.9 4.9 0 0 1 6 8a6.4 6.4 0 0 1 12.3 1.1 4.4 4.4 0 0 1 .1 8.4M12 11v10m-3.3-3.3L12 21l3.3-3.3"/>',
    letter: '<rect x="2.5" y="4.5" width="19" height="15" rx="3"/><path d="m3.5 6 7.4 5.2q1.1.8 2.2 0L20.5 6"/>',
    receive:
      '<path d="M12 3v10m-4-4 4 4 4-4M6 6H5a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-1M3 15h5l1.5 2h5l1.5-2h5"/>',
    at: '<circle cx="12" cy="12" r="4"/><path d="M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8"/>',
    duck: '<path d="M4.5 13.5Q5 11 9 11c-2-5 1-8.3 4.5-8.3 2.5 0 4.2 1.4 4.6 4L22 8l-4.1 2.1c-.8 1.3-2.1 1.8-3.5 1.8 4.3 1.2 5 6.3.4 8-3.2 1-8.3.6-10.6-2.1C3 16.4 2 14.6 2 12z"/><path d="M7 15.3Q10 17 12.3 15M14 6.5h.4"/>',
    cloud: '<path d="M6.7 18.5a4.9 4.9 0 0 1-.8-9.7 6.4 6.4 0 0 1 12.3 1.1 4.3 4.3 0 0 1-.7 8.6Z"/>',
    tray: '<path d="M5 4h14l3 9v5a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-5zM2 13h5l2 3h6l2-3h5"/>',
    search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m15.5 15.5 5 5"/>',
    filter: '<path d="M3 7h4m4 0h10M3 17h10m4 0h4"/><circle cx="9" cy="7" r="2.3"/><circle cx="15" cy="17" r="2.3"/>',
    plus: '<path d="M5 12h14M12 5v14"/>',
    x: '<path d="M6 6l12 12M18 6 6 18"/>',
    clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
    timer: '<circle cx="12" cy="14" r="8"/><path d="M9 2h6m-3 0v4m6 2 2-2m-8 4v4l2 1.5"/>',
    stop: '<rect x="5" y="5" width="14" height="14" rx="1.6" stroke="none" fill="currentColor"/>',
    route: '<path d="M3 7h17l-4-4M21 17H4l4 4M20 7l-4 4M4 17l4-4"/>',
    bell: '<path d="M5 10a7 7 0 0 1 14 0c0 4 1.5 5.5 1.5 7H3.5C3.5 15.5 5 14 5 10ZM10 21h4M1 9q0-4 3-6m19 6q0-4-3-6"/>',
    history: '<path d="M3 11a9 9 0 1 1 3 8M3 5v6h6M12 7v5l3.5 2"/>',
    prev: '<path d="m15 6-6 6 6 6"/>',
    next: '<path d="m9 6 6 6-6 6"/>',
    chevronDown: '<path d="m6 9 6 6 6-6"/>',
    back: '<path d="M20 12H4m7-7-7 7 7 7"/>',
    edit: '<path d="m4 16 12-12a2.8 2.8 0 0 1 4 4L8 20l-5 1Z M14 6l4 4"/>',
    copy: '<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M15 5V4a1 1 0 0 0-1-1H5a2 2 0 0 0-2 2v9a1 1 0 0 0 1 1h1"/>',
    clip: '<path d="M20 11 11.6 19.4a5.4 5.4 0 0 1-7.6-7.6l9-9a3.8 3.8 0 0 1 5.4 5.4l-9.1 9.1a2.2 2.2 0 0 1-3.1-3.1l8.4-8.4"/>',
    info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5m0-9v.2"/>',
    warn: '<path d="M10.4 4a1.9 1.9 0 0 1 3.2 0l8 14.1a1.9 1.9 0 0 1-1.6 2.9H4a1.9 1.9 0 0 1-1.6-2.9ZM12 9v5m0 3v.2"/>',
    ok: '<circle cx="12" cy="12" r="9"/><path d="m8 12 3 3 5-6"/>',
    shield: '<path d="M12 2 4 5v7q0 6 8 10 8-4 8-10V5zM9 12l2 2 4-5"/>',
    upload: '<path d="M12 16V3m-5 5 5-5 5 5M4 14v5a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-5"/>',
    down: '<path d="M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4"/>',
    layers: '<path d="M12 3 2 8l10 5 10-5ZM2 12l10 5 10-5M2 16l10 5 10-5"/>',
    sync: '<path d="M4 10a8 8 0 0 1 14-4l2 3m0-6v6h-6M20 14a8 8 0 0 1-14 4l-2-3m0 6v-6h6"/>',
    folder: '<path d="M3 18V6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/>',
    calendar:
      '<rect x="3" y="5" width="18" height="16" rx="3"/><path d="M3 10h18M8 3v4m8-4v4M8 14h1m3 0h1m3 0h1M8 17h1m3 0h1"/>',
  };
  const ico = (name, size = 16) =>
    name
      ? `<svg aria-hidden="true" class="glyph" viewBox="0 0 24 24" width="${size}" height="${size}" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" fill="none">${iconPaths[name]}</svg>`
      : "";
  const esc = t =>
    String(t ?? "").replace(
      /[&<>"']/g,
      c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]
    );

  // 只有进入邮箱页才获取本机数据。手动收件和后台创建计划相互独立。
  const pageSize = 50;
  const aliasBatchLimit = 500; // 与移除预览、移除及恢复接口的单批上限一致。
  const {
    addressKey, uniqueKeys, linkedAddressIds, indexAddresses, isDirect, addressService, receiveId, receiveGroups, filterAddresses, refreshQueue, pageReads,
  } = window.MailModel;
  const $ = id => document.getElementById(id);
  const panel = () => $("panel-mail");
  const work = () => $("mailWork");
  const dialog = () => $("mailDialog");
  const providers = {
    DUCK: ["QQ 邮箱", "qq"],
    ICLOUD: ["iCloud", "cloud"],
    NETEASE163: ["网易 163", "netease"],
  };
  const masterProvider = m => Object.hasOwn(providers, m.service) ? providers[m.service] : providers.DUCK;
  const netease = m => m?.service === "NETEASE163";
  const masterName = m => netease(m) ? "网易 163" : m.service === "ICLOUD" ? "iCloud" : "QQ";
  const aliasService = m => m.service === "ICLOUD" ? "iCloud" : "Duck";
  const service = a => ({ QQ: "QQ", NETEASE163: "网易 163", ICLOUD: "iCloud", DUCK: "Duck" })[addressService(a)];
  const logo = (m, master = false) =>
    netease(m) ? "netease" : m.service === "ICLOUD" ? "cloud" : master || isDirect(m) ? "qq" : "duck";
  const enabled = m => !!m && !m.deletedAt && m.state === "ACTIVE";
  const reference = ({ id, revision }) => ({ id, revision });
  // 同页的邮件和任务共享格式化器，避免为每行重复解析区域和时区选项。
  const monthDay = { month: "short", day: "numeric" };
  const time = { hour: "2-digit", minute: "2-digit" };
  const dateOptions = { ...monthDay, ...time, hour12: false };
  const localDateTime = new Intl.DateTimeFormat("zh-CN", dateOptions);
  const localTime = new Intl.DateTimeFormat("zh-CN", time);
  const localDay = new Intl.DateTimeFormat("zh-CN", monthDay);
  const localDate = new Intl.DateTimeFormat("zh-CN", { ...monthDay, year: "numeric" });
  const zonedDates = new Map();
  function fullDate(ts, zone) {
    if (!ts) return "—";
    if (!zone) return localDateTime.format(ts);
    let formatter = zonedDates.get(zone);
    if (!formatter) {
      formatter = new Intl.DateTimeFormat("zh-CN", { ...dateOptions, timeZone: zone });
      if (zonedDates.size >= 8) zonedDates.delete(zonedDates.keys().next().value);
      zonedDates.set(zone, formatter);
    }
    return formatter.format(ts);
  }
  // 每次绘制用同一组本地日期边界。跨年或夏令时切换时仍按日历判断昨天。
  function messageDates() {
    const date = new Date();
    const year = date.getFullYear();
    const today = date.setHours(0, 0, 0, 0);
    const tomorrow = date.setDate(date.getDate() + 1);
    const yesterday = date.setDate(date.getDate() - 2);
    return ts => {
      if (!ts) return "—";
      if (ts >= today && ts < tomorrow) return localTime.format(ts);
      if (ts >= yesterday && ts < today) return "昨天";
      return (new Date(ts).getFullYear() === year ? localDay : localDate).format(ts);
    };
  }
  const bytes = n =>
    n >= 1048576 ? (n / 1048576).toFixed(1) + " MiB" : n >= 1024 ? Math.ceil(n / 1024) + " KB" : (n || 0) + " B";
  const field = (name, id, v = "", attrs = "") =>
    `<label class="field">${name}<input id="${id}" value="${esc(
      v
    )}" autocomplete="off" spellcheck="false" ${attrs}></label>`;
  const select = (name, id, values, v) =>
    `<label class="field">${name}<select id="${id}">${values
      .map(([value, label]) => `<option value="${esc(value)}" ${value === v ? "selected" : ""}>${esc(label)}</option>`)
      .join("")}</select></label>`;
  const check = (label, id, on = false, attrs = "") =>
    `<label class="check"><input type="checkbox" id="${id}" ${on ? "checked" : ""} ${attrs}>${label}</label>`;
  const toggle = (label, id, on) =>
    `<label class="switch"><span>${label}</span><input type="checkbox" role="switch" id="${id}" ${
      on ? "checked" : ""
    }></label>`;
  const btn = (text, act, icon = "", cls = "secondary", off = false) =>
    `<button type="button" class="btn btn-${cls}" data-mail="${esc(act)}" ${off ? "disabled" : ""}>${ico(icon)}${esc(
      text
    )}</button>`;
  const primary = (text, action, off) => btn(text, action, "", "primary", off);
  const link = (text, act, icon = "", off = false) =>
    `<button type="button" class="txtlink" data-mail="${esc(act)}" ${off ? "disabled" : ""}>${ico(icon, 14)}${esc(
      text
    )}</button>`;
  const mini = (icon, act, label, off = false) =>
    `<button type="button" class="icon-btn" data-mail="${esc(act)}" aria-label="${label}" title="${label}" ${
      off ? "disabled" : ""
    }>${ico(icon)}</button>`;
  const pill = (label, color = "") => `<span class="stamp ${color}">${esc(label)}</span>`;
  const badge = (kind, big = false, dim = false) =>
    `<span class="identity ${kind} ${big ? "big" : ""} ${dim ? "dim" : ""}">${
      kind === "netease" ? "<b>163</b>" : ico(kind === "qq" ? "letter" : kind, big ? 23 : 20)
    }</span>`;
  const note = (text, tone = "", action = "") =>
    `<div class="note ${tone}" role="status">${ico(
      tone === "good" ? "ok" : tone ? "warn" : "info"
    )}<span class="grow">${esc(text)}</span>${action}</div>`;
  const blank = (icon, title, body, act = "") =>
    `<div class="blank"><div class="splash">${ico(icon, 30)}</div><h2>${esc(title)}</h2><p>${esc(body)}</p>${
      act ? `<div class="line">${act}</div>` : ""
    }</div>`;
  const pair = (name, html) => `<div class="pair"><span class="muted-t">${name}</span><strong>${html}</strong></div>`;
  const stats = items =>
    `<div class="stats-line">${items.map(([n, v]) => `<span>${n}<b>${esc(v)}</b></span>`).join("")}</div>`;
  const tableCells = row => row.map(c => `<td>${c}</td>`).join("");
  const table = (cols, rows) =>
    `<table class="task-tbl"><thead><tr>${cols.map(n => `<th>${n}</th>`).join("")}</tr></thead><tbody>${rows
      .map(r => `<tr>${tableCells(r)}</tr>`)
      .join("")}</tbody></table>`;
  const cancel = btn("取消", "close", "", "ghost");
  const done = primary("完成", "close");
  const filterDefaults = () => ({ owner: "", service: "", status: "normal", match: "", term: "" });
  const stateName = {
    RUNNING: "进行中",
    SENDING: "发送中",
    QUEUED: "排队中",
    SUCCEEDED: "完成",
    PARTIAL: "部分完成",
    FAILED: "失败",
    SKIPPED: "已跳过",
    UNKNOWN: "待核对",
    CANCELLED: "已停止",
    TIMED_OUT: "已超时",
    INTERRUPTED: "已中断",
    UNSENT: "未发送",
    NOT_SENT: "未发送",
    PENDING: "等待中",
  };
  const resultPill = s =>
    pill(stateName[s] || s, s === "SUCCEEDED" ? "good" : s === "FAILED" ? "bad" : s === "RUNNING" ? "info-b" : "warn");
  const stale = Symbol("stale");
  let ui = null;
  const owner = id => ui.accounts.get(id);
  const receivingId = a => receiveId(a, ui.accounts);
  const receiver = a => owner(receivingId(a));
  const groupTarget = m => owner(m.receiveAccountId || m.id);
  const selected = () => ui.aliases.get(ui.selected);
  const writable = () => !ui.data.readOnly;
  const canChangeAlias = a => !!a && !isDirect(a) && writable() && !ui.mask &&
    (!a.deletedAt || (owner(a.accountId) && !owner(a.accountId).deletedAt));
  // 本次归档在数据库中分页，普通邮箱仍使用本机地址索引分页。
  const aliasPageRows = () => ui.archive ? ui.visible : pageItems(ui.visible, ui.aliasPage);
  const visibleTotal = () => ui.archive?.loading ? 0 : ui.archive?.total ?? ui.visible.length;
  const removedView = () => ui.filters.status === "removed";
  const supports = m => !!m && !!ui.data.capabilities?.[m.service === "ICLOUD" ? "icloud" : "duck"];
  const serviceReady = m => m.serviceStatus === "READY";
  const readyToCreate = m => enabled(m) && supports(m) && serviceReady(m);
  const canPull = m => m?.service === "ICLOUD" && !!ui.data.capabilities?.sync;
  const canLogin = m => m?.service === "ICLOUD" && (supports(m) || canPull(m));
  const redact = t => (ui.mask ? "••••••" : esc(t));
  const addr = t => (ui.mask ? "••••••@••••.•••" : esc(t));
  const masterAddress = (m, email = m?.email) => (m ? masterName(m) + " · " : "") + addr(email);
  const errorText = e => (ui.mask ? "操作未完成。关闭隐私打码后可查看详情。" : String(e?.message || e || "操作失败"));
  const pageItems = (items, page) => items.slice(page * pageSize, (page + 1) * pageSize);
  function pager(action, page, total) {
    if (total <= pageSize) return "";
    const pages = Math.ceil(total / pageSize);
    if (action === "aliasPage") {
      const width = 2 * String(pages).length + 3;
      return `<span class="line mail-pager" id="aliasPager">
        ${mini("prev", action + ":" + (page - 1), "上一页", !page)}
        <span class="page-index" aria-live="polite" style="min-width:${width}ch">${page + 1} / ${pages}</span>
        ${mini("next", action + ":" + (page + 1), "下一页", page + 1 >= pages)}</span>`;
    }
    return `<span class="line mail-pager">${mini("prev", action + ":" + (page - 1), "上一页", !page)}
      ${page + 1} / ${pages}${mini("next", action + ":" + (page + 1), "下一页", page + 1 >= pages)}</span>`;
  }
  const search = (id, ph, v) =>
    `<label class="search-box mail-search grow">${ico(
      "search"
    )}<input type="search" autocomplete="off" spellcheck="false" id="${id}" value="${esc(
      v
    )}" aria-label="${ph}" placeholder="${ph}" ${ui.mask ? "disabled" : ""}></label>`;

  // 只核对双方唯一、未打码的收件地址。直收地址也参与匹配。
  function matched(a) {
    if (ui.mask || !enabled(a) || a.directIssue) return false;
    return ui.linkedIds.has(a.id);
  }
  function resetQuery() {
    ui.query = "";
    ui.unread = false;
    ui.gptOnly = false;
    // 输入时控件由浏览器更新。即使导航重新选中原地址，也要还原实际控件。
    if (ui.panes) ui.panes.shell = "";
  }
  function choose(id, paging = false) {
    if (!paging) ui.pages.reset();
    if (ui.archive && id !== ui.selected) ui.archive.all = false;
    clearTimeout(ui.searchTimer);
    ui.picked.clear();
    ui.selected = id;
    ui.read = null;
    ui.receipt = null;
    resetQuery();
    ui.offset = ui.scroll = 0;
    ui.list = null;
    ui.prefetched = false;
    ui.listVersion++;
    ui.detailVersion++;
  }
  function reconcile() {
    if (ui.archive) return;
    ui.visible = filterAddresses(ui.data.aliases, ui.filters, matched, ui.accounts, ui.aliasCount);
    // 无过滤时复用原数组，不能靠数组引用判断打码、勾选或筛选条件是否已重置。
    if (ui.panes) ui.panes.resetList = true;
    let index = ui.visible.findIndex(a => a.id === ui.selected);
    if (index < 0) {
      index = Math.min(ui.nextAliasIndex ?? 0, ui.visible.length - 1);
      choose(ui.visible[index]?.id);
      ui.detail = false;
    }
    ui.nextAliasIndex = undefined;
    ui.aliasPage = Math.max(0, Math.floor(index / pageSize));
    // 翻页和快照重排都不改变勾选范围。只复核已选 ID，避免为整个地址库另建索引。
    if (ui.aliasPicked.size) {
      const picked = Array.from(ui.aliasPicked, id => ui.aliases.get(id)).filter(canChangeAlias);
      ui.aliasPicked = new Set(filterAddresses(picked, ui.filters, matched, ui.accounts).map(a => a.id));
    }
  }
  function tip(text, failed = false) {
    const el = $("mailTip");
    if (!el) return;
    clearTimeout(ui.tipTimer);
    el.innerHTML = note(text, failed ? "bad" : "good");
    ui.tipTimer = setTimeout(() => el.replaceChildren(), 4400);
  }
  function fail(e) {
    if (e === stale || !ui) return;
    if (dialog().open) $("mailError").innerHTML = note(errorText(e), "bad");
    else tip(errorText(e), true);
  }
  // 一次异步应答只能更新发起它的面板、隐私状态及弹窗。
  async function call(action, args = {}) {
    const current = ui,
      epoch = ui.epoch,
      modal = ui.modal;
    const background = ["snapshot", "messages", "unreadCounts", "receiptAddresses"].includes(action);
    if (ui.data?.readOnly && !background && !["jobDetail", "detail", "savePart", "schedulePreview", "receiveRouteStatus"].includes(action)) {
      throw Error("当前窗口只读，请在主窗口操作。");
    }
    let reply;
    try {
      reply = await receiptTasks.invoke(action, args);
      return reply;
    } finally {
      // 返回时用户可能已经切走，仍需释放这次查询建立的临时统计。
      if (action === "receiptAddresses" && reply?.cached) {
        if (ui?.archive?.jobId === args.jobId) ui.archive.cached = true;
        else releaseJobDetail(args.jobId);
      }
      if (
        current !== ui ||
        epoch !== ui.epoch ||
        (modal && modal !== ui.modal && !background && !(action === "jobDetail" && args.aliasId))
      ) {
        if (action === "importPreview" || action === "syncPreview") discardPreview(reply?.previewId);
        // 写入已提交但原弹窗已离开，仍需让当前页面看到本地新数据。
        if (["importApply", "syncApply", "deleteMessages", "removeAliases", "change", "saveAlias", "addAccount", "saveAccount", "authorize", "resetCursor"].includes(action) && reply && ui) refresh();
        if (["applyReceiveRoute", "resumeRearchive"].includes(action) && ui) refresh(true, true);
        if (ui && (reply?.status === "LOGGED_IN" || reply?.status === "REAUTH" || reply?.lastPullAt)) refresh(false, true);
        if (action === "jobDetail" && reply?.totalAddresses > pageSize && ui?.modal?.id !== args.jobId)
          releaseJobDetail(args.jobId);
        throw stale;
      }
    }
  }
  function refresh(load = true, summaryOnly = false, accounts) {
    return ui?.reload(load, summaryOnly, accounts);
  }
  async function refreshData(current, { load, summaryOnly, accounts }) {
    if (ui !== current) return;
    const { snapshotVersion, cloudVersion } = current;
    try {
      const lightweight = !ui.freshInbox && summaryOnly && !!ui.data && writable();
      const known = ui.data?.aliases;
      const data = await call("snapshot", lightweight ? {
        summaryOnly: true,
        knownAliases: { count: known.length, first: known[0]?.id || "",
          ...(ui.data.addressVersion != null ? { revision: ui.data.addressVersion } : {}) },
      } : {});
      if (current !== ui || snapshotVersion !== ui.snapshotVersion) return;
      // 手动登录或拉取已经更新了主邮箱。重读同一范围，避免旧状态覆盖新会话或漏掉任务结果。
      if (cloudVersion !== ui.cloudVersion) {
        refresh(load, summaryOnly, accounts);
        return;
      }
      const fresh = ui.freshInbox;
      if (!ui.data || fresh) {
        // 旧任务留在任务记录里，避免每次打开都把过去的归档数当作新收取结果。
        for (const j of data.jobs) {
          if (j.kind !== "RECEIVE" || j.state === "RUNNING") continue;
          if (fresh ? !fresh.running.has(j.id) : (j.state === "SUCCEEDED" || j.wait)) ui.dismissed.add(j.id);
        }
      }
      ui.freshInbox = null;
      if (data.newAliases?.length) {
        data.aliases = data.newAliases.concat(known);
        delete data.newAliases;
      }
      const hasAddresses = Array.isArray(data.aliases);
      if (hasAddresses) Object.assign(ui, indexAddresses(data.aliases, ui.accountKeys));
      else data.aliases = ui.data.aliases;
      const finished = reconcileRunning(current, data.jobs);
      if (finished.length) {
        if (!load) accounts = new Set(finished);
        else if (accounts) for (const id of finished) accounts.add(id);
        load = true;
      }
      const routesChanged = !!ui.data && ui.data.routeVersion !== data.routeVersion;
      ui.data = data;
      ui.masterOrder?.update(data.accounts);
      ui.busyAccounts = new Set(data.jobs.filter(j => j.state === "RUNNING" || j.state === "QUEUED").map(j => j.accountId));
      ui.accounts = new Map(data.accounts.map(a => [a.id, a]));
      ui.groups = receiveGroups(data.accounts, ui.aliases, ui.aliasCounts);
      ui.routeTasks = new Map();
      for (const task of data.rearchiveTasks || []) {
        const source = owner(task.sourceId);
        if (source && task.state !== "SUPERSEDED" && groupTarget(source)?.id === task.targetId &&
            (!source.routeId || source.routeId === task.id) && !ui.routeTasks.has(source.id)) {
          ui.routeTasks.set(source.id, task);
        }
      }
      if (ui.filters.owner && !owner(ui.filters.owner)) {
        ui.filters = filterDefaults();
        ui.aliasPicked.clear();
      }
      if (routesChanged) {
        ui.receipt = null;
        ui.aliasPicked.clear();
      }
      // 总览定位只消费一次。在默认选中首项前校验，失效目标不得打开其他邮箱。
      const target = ui.target;
      ui.target = null;
      const address = target?.aliasId && ui.aliases.get(target.aliasId);
      const master = target?.accountId && owner(target.accountId);
      if (address && !address.deletedAt && owner(address.accountId) && !owner(address.accountId).deletedAt) {
        leaveArchive();
        ui.tab = "inbox";
        choose(address.id);
        ui.detail = true;
      }
      if (ui.tab !== "inbox") leaveArchive();
      if (hasAddresses || routesChanged) reconcile();
      // 原邮箱补收和现收件邮箱都可能更新同一隐私地址的本地归档。
      const affected = a => !accounts || accounts.has(a?.accountId) || accounts.has(receivingId(a)) ||
        (!isDirect(a) && owner(a?.accountId)?.previousReceiverIds?.some(id => accounts.has(id)));
      const affectsPage = routesChanged || (load && aliasPageRows().some(affected));
      const finishPage = ui.pages.delayed && (affectsPage || hasAddresses);
      if (affectsPage || hasAddresses) ui.pages.reset();
      if (affectsPage || hasAddresses) ui.countKey = "";
      render();
      if (target && ui.tab === "masters") {
        if (master && !master.deletedAt && writable()) manageDialog(master);
        else tip(master && !writable() ? "当前窗口只读，请在主窗口管理邮箱。" : "目标邮箱已不可用，请重新选择。", true);
      }
      if (ui.modal?.kind === "newAlias") updateAliasForm();
      if (ui.modal?.kind === "route" && !ui.modal.busy) checkRoutePreview(ui.modal);
      if (ui.modal?.kind === "jobs") jobsDialog(ui.modal.filter);
      if (ui.modal?.kind === "routeRecord") {
        const task = data.rearchiveTasks?.find(t => t.id === ui.modal.id);
        if (task) showRouteRecord(task);
      }
      if (ui.modal?.kind === "job" && !ui.modal.finished) jobDialog(ui.modal.id).catch(fail);
      const affectsInbox = routesChanged || (load && affected(selected()));
      if (ui.archive) {
        if (hasAddresses || routesChanged || ui.archive.dirty) return await loadArchive();
        if (ui.archive.all && affectsInbox) await loadMessages();
      } else if (affectsInbox || ((finishPage || hasAddresses) && !ui.list)) await loadMessages(!!fresh);
    } catch (e) {
      if (current !== ui || snapshotVersion !== ui.snapshotVersion) return;
      if (e === stale) {
        // 打码切换使旧快照失效，保留最后一次任务通知的刷新范围。
        refresh(load, summaryOnly, accounts);
        return;
      }
      if (!ui.data || ui.freshInbox) {
        if (ui.freshInbox) ui.freshInbox.failed = true;
        showMailboxLoadError(e);
      } else fail(e);
    }
  }
  function showMailboxLoadError(error) {
    releaseMasterList();
    ui.onMasterVisible?.(false);
    work().innerHTML = blank("warn", "无法读取本机邮箱", errorText(error), btn("重新加载", "reload", "sync"));
  }
  function samePage(previous, next) {
    if (!previous?.items || previous.total !== next.total || previous.unread !== next.unread ||
        previous.items.length !== next.items.length) return false;
    return next.items.every((row, i) => {
      const old = previous.items[i];
      return row.id === old.id && !!row.readAt === !!old.readAt && row.receivedAt === old.receivedAt &&
        row.subject === old.subject && row.sender === old.sender && row.hasAttachment === old.hasAttachment &&
        row.contentState === old.contentState && row.size === old.size && row.gptRelated === old.gptRelated;
    });
  }
  async function loadMessages(prefetch = false) {
    if (!ui?.data || ui.freshInbox || ui.tab !== "inbox" || !selected() || ui.read || (!prefetch && ui.single && !ui.detail)) return;
    if (ui.archive?.legacy && !ui.archive.all) return;
    if (selected().deletedAt && !isDirect(selected())) return;
    clearTimeout(ui.searchTimer);
    const version = ++ui.listVersion;
    const { selected: aliasId, query, unread: unreadOnly, gptOnly, offset } = ui;
    try {
      const scope = ui.archive && !ui.archive.all ? { jobId: ui.archive.jobId } : {};
      const list = await call("messages", { aliasId, ...scope, query: query.trim(), unreadOnly, gptOnly, offset, limit: pageSize });
      if (version !== ui.listVersion) return;
      if (offset && !list.items.length) {
        ui.offset = Math.floor(Math.max(0, list.total - 1) / pageSize) * pageSize;
        return loadMessages();
      }
      // 从详情返回后仍复查本地数据，只有实际变化才替换行和勾选控件。
      const unchanged = samePage(ui.list, list);
      ui.list = list;
      ui.prefetched = prefetch && ui.single && !ui.detail;
      if (!unchanged) renderLetters();
    } catch (e) {
      if (e === stale || version !== ui?.listVersion) return;
      ui.list = { error: errorText(e) };
      renderLetters();
    }
  }
  async function loadSelection() {
    const current = ui;
    current.switching++;
    try {
      await loadMessages();
    } finally {
      current.switching--;
    }
  }
  function context({ privacy, accounts = [] }) {
    if (!ui) return;
    const keys = privacy ? new Set() : uniqueKeys(accounts.map(a => addressKey(a.email)));
    const changed = keys.size !== ui.accountKeys.size || [...keys].some(key => !ui.accountKeys.has(key));
    if (changed) {
      ui.accountKeys = keys;
      if (ui.data) ui.linkedIds = linkedAddressIds(ui.data.aliases, keys);
    }
    if (ui.mask === !!privacy) {
      if (changed && ui.data) {
        if (ui.filters.match) setFilters(ui.filters);
        else render();
      }
      return;
    }
    ui.mask = !!privacy;
    ui.target = null;
    releaseMasterList();
    clearRouteNotices();
    if (ui.masterQuery) resetMasterSearch();
    ui.aliasPicked.clear();
    ui.epoch++;
    cancelAliasSearch();
    ui.countKey = "";
    closeDialog();
    $("mailTip").replaceChildren();
    if (ui.mask) work().replaceChildren();
    const resetPage = !!ui.filters.term.trim() || !!ui.filters.match;
    ui.filters.term = "";
    ui.filters.match = "";
    choose(ui.selected);
    if (ui.archive) {
      ui.archive.error = "";
      ui.panes = null;
      // 移除搜索词或账号匹配条件时回到首页，单纯切换打码应保留所在页。
      if (!resetPage) render();
      loadArchive(resetPage ? 0 : ui.aliasPage, resetPage);
      return;
    }
    // 清空筛选后若刷新失败，不能因隐藏旧错误详情而丢失重试入口。
    if (ui.freshInbox?.failed) {
      showMailboxLoadError();
      return;
    }
    if (ui.data) {
      reconcile();
      render();
      loadMessages();
    } else {
      work().replaceChildren();
      refresh();
    }
  }
  async function open({ privacy = false, accounts = [], masterView = "grid", masterOrder, onMasterVisible, onMasterPage, target } = {}) {
    if (ui) {
      context({ privacy, accounts });
      return refresh();
    }
    const current = (ui = {
      tab: "masters",
      target: privacy ? null : target,
      snapshotVersion: 0,
      cloudVersion: 0,
      single: panel().clientWidth < 800,
      mask: !!privacy,
      accountKeys: new Set(),
      filters: filterDefaults(),
      resetMasterPage: true,
      masterQuery: "",
      masterView: masterView === "list" ? "list" : "grid",
      masterOrder,
      onMasterVisible,
      onMasterPage,
      routeNotices: new Map(),
      epoch: 0,
      listVersion: 0,
      switching: 0,
      pages: pageReads(),
      aliasScroll: 0,
      detailVersion: 0,
      countVersion: 0,
      reload: refreshQueue(options => refreshData(current, options)),
      pending: new Set(),
      picked: new Set(),
      aliasPicked: new Set(),
      stopping: new Set(),
      dismissed: new Set(),
      aliases: new Map(),
      accounts: new Map(),
      detail: false,
    });
    panel().innerHTML = `<div id="mailWork" class="mail-work"></div><div id="mailTip" role="status"></div><dialog id="mailDialog" aria-labelledby="mailDialogTitle"></dialog>`;
    work().innerHTML = blank("tray", "正在读取本机邮箱", "正在加载地址与本地归档…");
    choose();
    context({ privacy, accounts });
    panel().addEventListener("click", clicked);
    panel().addEventListener("input", input);
    panel().addEventListener("compositionend", finishSearchComposition);
    panel().addEventListener("change", change);
    panel().addEventListener("keydown", keydown);
    window.addEventListener("blur", hideCloudPassword);
    dialog().addEventListener("cancel", e => {
      e.preventDefault();
      if (!ui.modal?.busy || ui.modal.pendingPull) requestClose().catch(fail);
    });
    dialog().addEventListener("click", e => {
      if (e.target !== dialog() || ui.modal?.busy) return;
      const rect = dialog().getBoundingClientRect();
      if (e.clientX < rect.left || e.clientX > rect.right || e.clientY < rect.top || e.clientY > rect.bottom)
        requestClose().catch(fail);
    });
    ui.resize = new ResizeObserver(() => {
      if (ui !== current || !panel().clientWidth) return;
      const single = panel().clientWidth < 800;
      if (single !== ui.single) {
        ui.pages.reset();
        ui.single = single;
        if (ui.data) {
          render();
          if (!ui.list) loadMessages();
        }
      }
    });
    ui.resize.observe(panel());
    current.stopSubmissions = receiptTasks.subscribe(id => {
      if (ui === current) refresh(true, true, new Set([id]));
    });
    const events = window.__TAURI__?.event;
    if (events?.listen) {
      events
        .listen("mail-job-changed", ({ payload }) => {
          if (current !== ui) return;
          if (payload?.kind === "RECEIVE_PROGRESS") return receiveProgress(payload);
          if (["ICLOUD_SESSION", "RECEIVE_ROUTE", "REARCHIVE"].includes(payload?.kind)) {
            // 合并同批通知。历史整理会改动直收与隐私地址的本地邮件，会话更新只重读摘要。
            const rearchive = payload.kind === "REARCHIVE";
            const allRoutes = payload.kind === "RECEIVE_ROUTE" || (rearchive && !payload.accountId);
            const batch = current.archive;
            // 历史整理只重分相应主邮箱收到的邮件，无关任务不重读两栏或清空勾选。
            if (batch && (allRoutes || (rearchive && (!batch.accountId || batch.accountId === payload.accountId)))) {
              batch.dirty = true;
            }
            if (allRoutes) {
              current.noticeAccounts = null;
            } else if (rearchive && current.noticeAccounts !== null) {
              (current.noticeAccounts ??= new Set()).add(payload.accountId);
            }
            current.noticeTimer ??= setTimeout(() => {
              if (current !== ui) return;
              current.noticeTimer = null;
              const accounts = current.noticeAccounts;
              current.noticeAccounts = undefined;
              refresh(accounts !== undefined, true, accounts);
            }, 150);
            return;
          }
          if (payload?.kind === "ICLOUD_PULL") {
            const modal = ui.modal;
            if (modal?.kind === "cloudPull" && modal.pendingPull === payload.requestId &&
                modal.accountId === payload.accountId && payload.stage === "READING")
              $("mailCloudStage").textContent = "正在读取地址清单";
            return;
          }
          if (payload?.kind === "VERIFY_ACCOUNT") {
            if (ui.modal?.kind === "verifyAccount" && ui.modal.jobId === payload.jobId) {
              $("mailSteps").innerHTML = verificationSteps(payload.stage);
              if (payload.stage === "SAVE") {
                ui.modal.jobId = null;
                for (const button of dialog().querySelectorAll('[data-mail="close"]')) button.disabled = true;
              }
            }
            return;
          }
          const running = payload?.state === "RUNNING";
          if (running && payload.kind === "RECEIVE" && !payload.waiting && receiptTasks.pending.has(payload.accountId)) return;
          const summaryOnly = payload?.kind === "RECEIVE" || payload?.state === "SKIPPED" ||
            (running && payload.kind === "CREATE_ALIAS");
          const affected = payload?.kind === "RECEIVE" && payload.accountId ? new Set([payload.accountId]) : null;
          refresh(!running && payload?.kind !== "CREATE_ALIAS" && payload?.state !== "SKIPPED", summaryOnly, affected);
        })
        .then(stop => {
          if (current === ui) current.stop = stop;
          else stop();
        })
        .catch(() => {
          if (current === ui) tip("无法接收任务通知，请手动刷新本机列表。", true);
        });
    }
    await refresh();
  }
  function close() {
    if (!ui) return;
    leaveArchive();
    releaseMasterList();
    if (ui.masterOrder) ui.masterOrder.items = null;
    clearRouteNotices();
    ui.onMasterVisible?.(false);
    ui.pages.reset();
    closeDialog();
    cancelAliasSearch();
    clearTimeout(ui.searchTimer);
    clearTimeout(ui.waitTimer);
    clearTimeout(ui.noticeTimer);
    clearTimeout(ui.tipTimer);
    clearTimeout(ui.receiveTimer);
    ui.resize.disconnect();
    ui.stopSubmissions();
    ui.stop?.();
    panel().removeEventListener("click", clicked);
    panel().removeEventListener("input", input);
    panel().removeEventListener("compositionend", finishSearchComposition);
    panel().removeEventListener("change", change);
    panel().removeEventListener("keydown", keydown);
    window.removeEventListener("blur", hideCloudPassword);
    panel().replaceChildren();
    // An outstanding native file dialog or request may keep the session alive.
    ui.data = ui.read = ui.list = ui.visible = ui.panes = ui.masterRender = null;
    ui.aliases.clear();
    ui.linkedIds?.clear();
    ui.accounts.clear();
    ui.groups?.clear();
    ui.routeTasks?.clear();
    ui.accountKeys.clear();
    ui = null;
  }

  function loadAddressPage() {
    const { pages } = ui;
    pages.run(loadUnread).catch(fail);
    if (ui.single || ui.read) return;
    pages.run(loadReceipt).catch(fail);
    return pages.run(loadMessages);
  }
  function turnAddressPage(page) {
    if (ui.tab !== "inbox" || ui.freshInbox || !Number.isInteger(page) ||
        page === ui.aliasPage || page < 0 || page * pageSize >= visibleTotal()) return;
    if (ui.archive) {
      if (ui.aliasDraft != null) return applyAliasSearch();
      return loadArchive(page, true, ui.archive.pageKey);
    }
    // 快速折返时只借用出发地址已有的首屏摘要，停止翻页后仍只读复核最终页。
    const first = !ui.offset && !ui.query && !ui.gptOnly && !ui.unread && !ui.read && ui.list?.items
      ? { id: ui.selected, list: ui.list } : null;
    const origin = ui.pages.turn(first, loadAddressPage);
    ui.countVersion++;
    ui.countKey = "";
    ui.aliasPage = page;
    choose(ui.visible[page * pageSize].id, true);
    if (origin?.id === ui.selected && !ui.single) ui.list = origin.list;
    clearTimeout(ui.waitTimer);
    renderSplit(ui.panes.toolbar, true);
    if (!ui.pages.delayed) return loadAddressPage();
  }
  function updateAddressPage(list) {
    const { aliasPage: page, visible } = ui;
    const pages = Math.ceil(visible.length / pageSize);
    const pager = $("aliasPager");
    const prev = pager.firstElementChild, next = pager.lastElementChild;
    prev.dataset.mail = "aliasPage:" + (page - 1);
    next.dataset.mail = "aliasPage:" + (page + 1);
    prev.disabled = !page;
    next.disabled = page + 1 >= pages;
    pager.querySelector(".page-index").textContent = `${page + 1} / ${pages}`;
    list.innerHTML = aliasPageRows().map(addressRow).join("");
    list.scrollTop = 0;
  }

  // 只记住当前页的位置，单栏进入收件箱后地址节点会被卸载。
  function renderSplit(toolbar, paging = false) {
    const before = ui.panes;
    const { single, selected: aliasId, aliasPage, filters } = ui;
    const showList = !single || !ui.detail, showInbox = !single || ui.detail;
    const reading = showInbox && !ui.mask && !!ui.read;
    const sameLayout = before && before.single === single && before.showList === showList &&
      before.showInbox === showInbox && work().querySelector(".split");
    const keepReader = sameLayout && reading && ui.read.single === single && $("mailReader");
    const list = $("aliasList");
    if (!before || before.aliasPage !== aliasPage || before.filters !== filters) ui.aliasScroll = 0;
    else if (before.showList && list) ui.aliasScroll = list.scrollTop;
    // 缓存的只是空列表外框。正文、图片和邮件行不在此处留副本。
    const shell = showInbox && !reading ? inbox() : "";
    const ownerEmail = owner(ui.archive?.accountId ?? filters.owner)?.email;
    ui.panes = { single, aliasId, aliasPage, filters, showList, showInbox, toolbar, shell, ownerEmail };
    const newList = !sameLayout || before.resetList || before.aliasPage !== aliasPage ||
      before.ownerEmail !== ownerEmail;
    const newInbox = showInbox && !keepReader && (!sameLayout || reading ||
      before.aliasId !== aliasId || before.shell !== shell);
    const reuseInbox = sameLayout && newInbox && !reading && $("letters") && shell.includes('id="letters"') &&
      !!$("mailSelection") === canDeleteMail();
    const keepLetters = reuseInbox && before.shell && before.aliasId === aliasId;
    if (!sameLayout) {
      work().innerHTML = toolbar + `<section class="split ${single ? "single" : ""}">
        ${showList ? addresses() : ""}
        ${reading ? inbox() : shell}</section>`;
    } else {
      if (before.toolbar !== toolbar) work().querySelector(".toolbar").outerHTML = toolbar;
      if (paging && showList && newList) updateAddressPage(list);
      else if (showList && newList) list.parentElement.outerHTML = addresses();
      else if (showList && !single && before.aliasId !== aliasId) {
        const active = list.querySelector(".active");
        active?.classList.remove("active");
        active?.setAttribute("aria-pressed", "false");
        const index = aliasPageRows().findIndex(a => a.id === aliasId);
        const row = list.children[index]?.querySelector(".alias-row");
        row?.classList.add("active");
        row?.setAttribute("aria-pressed", "true");
      }
      if (keepLetters || (paging && reuseInbox)) {
        updateInboxStatus(shell);
        if (keepLetters) {
          // 空信箱提示取决于授权状态、收件起点和上次检查时间。
          if (ui.list?.total === 0) renderLetters();
        } else {
          $("mailQuery").value = "";
          $("mailGptOnly").checked = $("mailUnread").checked = false;
          $("letters").scrollTop = 0;
        }
      } else if (paging && newInbox) {
        const template = document.createElement("template");
        template.innerHTML = shell;
        work().querySelector(".inbox").replaceChildren(...template.content.firstElementChild.childNodes);
      } else if (newInbox) work().querySelector(".inbox").outerHTML = reading ? inbox() : shell;
    }
    if (showList && newList) {
      if (ui.aliasScroll) $("aliasList").scrollTop = ui.aliasScroll;
      updateAliasSelection();
    }
    if (reading && !keepReader) {
      ui.read.single = single;
      mountOriginal();
    } else if (showInbox && !reading && !keepLetters && (newInbox || !ui.list)) renderLetters();
    const autoLoad = !ui.archive && !paging && !ui.pages.delayed;
    if (showList && autoLoad) loadUnread().catch(fail);
    if (showInbox && !ui.read) {
      if (autoLoad) loadReceipt().catch(fail);
      const m = receiver(selected());
      const job = m && activeReceive(m);
      if (job?.wait) countDown(job);
    }
  }

  // 收件进度、授权状态或账号联动变化时，保留搜索框、选择栏及邮件行。
  function updateInboxStatus(shell) {
    const host = work().querySelector(".inbox");
    const template = document.createElement("template");
    template.innerHTML = shell;
    const next = template.content.firstElementChild;
    for (const selector of [".narrow-strip", ".content-head", ".panel-bottom > :last-child"]) {
      host.querySelector(selector)?.replaceWith(next.querySelector(selector));
    }
    host.querySelector(":scope > .note")?.remove();
    const notice = next.querySelector(":scope > .note");
    if (notice) host.querySelector(".find-row").after(notice);
  }

  // 两种视图共用当前页的节点。只在已滚动时测量首张可见卡片，避免切换后跳到别的邮箱。
  function setMasterView(view) {
    if (!ui || ui.masterView === view || !["grid", "list"].includes(view)) return;
    ui.masterDrag?.cancel();
    ui.masterView = view;
    const list = ui.tab === "masters" && $("mailMasterList");
    if (!list) return;
    let anchor, offset;
    if (list.scrollTop) {
      const top = list.getBoundingClientRect().top;
      anchor = Array.from(list.children).find(card => card.getBoundingClientRect().bottom > top);
      if (anchor) offset = Math.max(0, top - anchor.getBoundingClientRect().top);
    }
    list.dataset.layout = view;
    if (anchor) {
      const rect = anchor.getBoundingClientRect();
      list.scrollTop += rect.top - list.getBoundingClientRect().top + Math.min(offset, Math.max(0, rect.height - 48));
    }
  }

  // 后台任务事件可能触发重绘，保留搜索框的焦点、光标及各处独立滚动位置。
  function render() {
    if (ui.freshInbox) return;
    clearTimeout(ui.waitTimer);
    const { accounts, aliases, readOnly } = ui.data;
    const masters = ui.tab === "masters";
    const active = (masters && ui.masterOrder?.items || accounts).filter(m => !m.deletedAt);
    ui.onMasterVisible?.(masters && active.length > 0);
    if (!masters) clearRouteNotices();
    if (!masters || !active.length) releaseMasterList();
    const focus = work().contains(document.activeElement) ? document.activeElement : null;
    const positions = Array.from(work().querySelectorAll(".list-scroll[id]:not(#aliasList)"), el => [el, el.scrollTop]);
    if ($("pageSubtitle"))
      $("pageSubtitle").textContent = masters
        ? "管理收件授权、隐私地址服务与定时创建计划"
        : "按隐私地址查看本地邮件，手动收取新邮件";
    const add =
      btn("导入旧邮箱", "import", "upload", "secondary", readOnly) +
      btn("添加主邮箱", "newMain", "plus", "primary", readOnly);
    if (!accounts.length && !aliases.length) {
      ui.panes = null;
      work().innerHTML = `<section class="paper mail-intro grow">${blank(
        "letter",
        "添加第一个主邮箱",
        readOnly
          ? "当前窗口只读，请在主窗口添加主邮箱或导入旧邮箱。"
          : "支持 QQ、iCloud 和网易 163 邮箱。添加主邮箱或导入已有资料，验证后即可手动收取新邮件。",
        add
      )}</section>`;
      return;
    }
    const tab = (id, icon, title, n) =>
      `<button data-mail="${id}" class="${ui.tab === id ? "current" : ""}" aria-pressed="${ui.tab === id}">${ico(
        icon,
        15
      )}${title}<span>${n}</span></button>`;
    const acts = masters
      ? add
      : btn("任务记录", "jobs", "history", "secondary task") +
        (removedView() ? btn("返回地址列表", "inbox", "back") : btn("已移除 " + (aliases.length - ui.aliasCount), "removed", "history")) +
        btn("新增隐私邮箱", "newAlias", "plus", "primary", readOnly);
    const toolbar = `<div class="toolbar">
      <div class="tabs">${tab("masters", "layers", "主邮箱", active.length)}${tab("inbox", "tray", "隐私邮箱", ui.aliasCount)}</div>
      <div class="line toolbar-actions">${acts}</div>${archiveSummary()}</div>`;
    if (masters) {
      ui.panes = null;
      renderMasters(toolbar, active);
    } else renderSplit(toolbar);
    for (const [el, scroll] of positions) {
      if (scroll && !el.isConnected && $(el.id)) $(el.id).scrollTop = scroll;
    }
    if (focus?.id && !focus.isConnected && $(focus.id)) {
      const input = $(focus.id);
      input.focus({ preventScroll: true });
      if (focus.selectionStart != null) input.setSelectionRange(focus.selectionStart, focus.selectionEnd);
    }
  }
  function addressCounter(a) {
    const status = a.deletedAt ? "已移除" : a.state === "DISABLED" ? "已停用" : "";
    if (ui.archive) return `<span class="archive-count">${status ? status + " · " : ""}本次 ${ui.archive.counts.get(a.id)} 封</span>`;
    if (status) return `<span class="tiny-pill">${status}</span>`;
    if (a.unread) return `<span class="unread">${esc(a.unread)}</span>`;
    return ui.single ? ico("next", 14) : "";
  }
  async function loadUnread() {
    if (ui.archive) return;
    const rows = pageItems(ui.visible, ui.aliasPage);
    const aliasIds = rows.map(a => a.id);
    const key = aliasIds.join(",");
    if (!rows.length || key === ui.countKey) return;
    const version = ++ui.countVersion;
    ui.countKey = key;
    try {
      const counts = await call("unreadCounts", { aliasIds });
      if (ui.countVersion !== version || ui.countKey !== key) return;
      rows.forEach((a, i) => {
        const unread = counts[a.id] || 0;
        if (a.unread === unread) return;
        a.unread = unread;
        const badge = $("mailBadge" + i);
        if (badge) badge.innerHTML = addressCounter(a);
      });
    } catch (e) {
      if (e === stale || ui?.countVersion !== version) return;
      ui.countKey = "";
      throw e;
    }
  }
  function updateAliasSelection() {
    const bar = $("mailAliasSelection");
    if (!bar || ui.mask || !writable()) return;
    const rows = aliasPageRows().filter(canChangeAlias);
    const { size } = ui.aliasPicked;
    const onPage = rows.reduce((count, row) => count + Number(ui.aliasPicked.has(row.id)), 0);
    const restore = removedView();
    const title = (restore ? "恢复所选" : "移除所选") + (size ? ` (${size})` : "");
    bar.setAttribute("data-picked", String(size > 0));
    bar.innerHTML = check("全选本页", "mailAliasPickAll", !!onPage && onPage === rows.length, rows.length ? "" : "disabled") +
      (size > onPage ? `<span class="muted-t">其他页已选 ${size - onPage} 个</span>` : "") +
      (size ? link("取消选择", "clearAliasPicked") : "") +
      btn(title, "changePickedAliases", restore ? "history" : "trash", "secondary compact" + (restore ? "" : " remove"), !size);
    $("mailAliasPickAll").indeterminate = onPage > 0 && onPage < rows.length;
    for (const box of $("aliasList").querySelectorAll("[data-alias-pick]"))
      box.checked = ui.aliasPicked.has(box.dataset.aliasPick);
  }
  const maskedAliasType = a => service(a) + (isDirect(a) ? " · 主邮箱直收" : " · 隐私邮箱");
  // 仅列表和收件标题沿用房卡柜 mask_email_hint 的显示规则，转发目标等仍用 addr 全遮。
  function aliasAddress(a) {
    if (a.directIssue) return "待确认收件地址";
    if (!a.email) return "未知邮箱";
    if (!ui.mask) return esc(a.email);
    const parts = /^([^\s@]+)@([^\s@.]+)((?:\.[^\s@.]+)*)$/.exec(a.email.trim());
    if (!parts) return "未知邮箱";
    // 按 Unicode 码点取字符，与 Rust 的 chars() 一致。
    const local = [...parts[1]], host = [...parts[2]];
    const user = local.length <= 2 ? local[0] + "***" : local[0] + local[1] + "***" + local.at(-1);
    const domain = host[0] + "***" + (host.length <= 2 ? "" : host.at(-1));
    return esc(user + "@" + domain + parts[3]);
  }
  function addressRow(a, i) {
    const active = a.id === ui.selected && (!ui.single || !!ui.archive);
    const locked = isDirect(a);
    const actionable = canChangeAlias(a);
    const box = writable() && !ui.mask
      ? `<label class="check"><input type="checkbox" aria-label="选择 ${addr(a.email)}"
          ${actionable ? `data-alias-pick="${esc(a.id)}"` : "disabled"}></label>`
      : "";
    const action = locked
      ? `<span class="alias-lock" role="img" aria-label="直收主地址受保护" title="直收地址随主邮箱管理，不能单独移除">${ico("lock", 15)}</span>`
      : !actionable ? "" : a.deletedAt
        ? mini("history", "restoreAlias:" + i, "恢复 " + addr(a.email))
        : mini("trash", "removeAlias:" + i, "移除 " + addr(a.email));
    return `<div class="alias-entry" data-address-id="${esc(a.id)}">${box}
      <button class="alias-row ${active ? "active" : ""}" data-mail="alias:${i}" aria-pressed="${active}">
        ${badge(logo(a), false, !!a.deletedAt || a.state === "DISABLED")}<span class="alias-body">
        <span class="line"><span class="alias-name clip">${esc(
          ui.mask ? maskedAliasType(a) : ui.archive && locked ? "主邮箱直收" : a.label || service(a) + (locked ? " 直收" : " 隐私邮箱")
        )}</span><span class="mail-counter" id="mailBadge${i}">${addressCounter(a)}</span></span>
        <span class="alias-address clip">${aliasAddress(a)}</span></span></button>${action}</div>`;
  }
  function addressFilterTags() {
    const { status, service: provider, match } = ui.filters;
    const source = owner(ui.archive?.accountId ?? ui.filters.owner);
    const tags = [];
    if (source) {
      const email = masterAddress(source);
      const action = ui.archive ? "filters" : "dropFilter:owner";
      const title = (ui.archive ? "切换收件主邮箱 " : "取消主邮箱筛选 ") + email;
      tags.push(`<button type="button" class="filter-source" data-mail="${action}" title="${title}" aria-label="${title}">
        ${ico("letter", 14)}<span class="clip">${email}</span>${ico(ui.archive ? "chevronDown" : "x", 13)}</button>`);
    }
    function tag(key, label, title = "取消筛选 " + label) {
      tags.push(`<button type="button" data-mail="dropFilter:${key}" title="${title}" aria-label="${title}">${label}${ico("x", 13)}</button>`);
    }
    if (ui.archive) tag("batch", "本次归档", "退出本次归档，仅保留收件主邮箱");
    if (provider) tag("service", service({ service: provider }));
    if (status !== "normal") tag("status", { ACTIVE: "已启用", DISABLED: "已停用", removed: "已移除" }[status]);
    if (match) tag("match", match === "linked" ? "已匹配账号" : "未匹配账号");
    return tags;
  }
  function addresses() {
    const { term } = ui.filters;
    const tags = addressFilterTags();
    const filtered = tags.length > 0 || !!term.trim();
    const list = ui.visible;
    const total = visibleTotal();
    const showCount = !ui.archive || (!ui.archive.loading && !ui.archive.error && (total || !ui.archive.legacy));
    const count = ui.archive && filteringArchive() ? "匹配" : "共";
    const messages = ui.archive?.matchedMessages;
    const empty = ui.archive ? (ui.single ? archiveEmpty() : "") : removedView() && !term && tags.length === 1
      ? blank("history", "没有已移除的地址", "移除的隐私地址会显示在这里。")
      : ui.data.aliases.length
      ? blank("search", "没有匹配的地址", "请调整上方筛选条件或搜索词。")
      : blank(
          "at",
          "还没有隐私地址",
          "可以创建新地址，或添加已有的转发地址。",
          link("新增隐私邮箱", "newAlias", "plus", !writable())
        );
    return `<div class="paper">
      ${ui.archive?.legacy ? "" : `<div class="line alias-find">${search("aliasQuery", ui.archive ? "搜索本次地址或标签" : "搜索地址或标签", ui.aliasDraft ?? term)}
      <button type="button" class="icon-btn filter${filtered ? " focus" : ""}" data-mail="filters" aria-label="筛选隐私地址" aria-haspopup="dialog">${ico("filter")}</button></div>`}
      ${filtered ? `<div class="filter-chips" role="group" aria-label="已选筛选条件">${tags.join("")}
        <button type="button" data-mail="clearFilters">全部清除</button></div>` : ""}
      ${writable() && !ui.mask ? '<div id="mailAliasSelection" class="alias-selection line" role="group" aria-label="选择隐私地址"></div>' : ""}
      <div class="alias-list list-scroll ${ui.single ? "wide-alias" : ""}" id="aliasList" tabindex="0">
        ${list.length ? aliasPageRows().map(addressRow).join("") : empty}
      </div>
      <div class="panel-bottom"><span>${showCount ? `${count} ${total} 个地址` : ""}</span>
      ${showCount && messages != null ? `<span>当前结果 ${messages} 封</span>` : ""}${pager(
        "aliasPage",
        ui.aliasPage,
        total
      )}${link("管理主邮箱", "masters", "layers")}</div></div>`;
  }
  function activeReceive(m) {
    if (!m) return;
    const active = ui.data.jobs.find(j => j.accountId === m.id && j.kind === "RECEIVE" && receiptTasks.running(j));
    const submitting = receiptTasks.pending.get(m.id);
    if (active || !submitting?.wait || ui.data.jobs.some(j => j.id === submitting.id)) return active;
    return submitting;
  }
  function countDown(job) {
    const current = ui, clock = $("mailCountdown"), bar = $("mailWaitProgress");
    if (!clock || !bar) return;
    function update() {
      if (ui !== current || $("mailCountdown") !== clock) return;
      const ms = receiptTasks.remainingMs(job);
      const seconds = Math.ceil(ms / 1000);
      clock.textContent = seconds === 60 ? "01:00" : "00:" + String(seconds).padStart(2, "0");
      bar.setAttribute("style", `width: ${ms / 600}%`);
      if (ms > 0) ui.waitTimer = setTimeout(update, ms % 1000 || 1000);
      else if (ui.expiredJob !== job.id) {
        // Give the terminal event time to arrive. Only reconcile if it was lost.
        ui.waitTimer = setTimeout(() => {
          if (current !== ui || $("mailCountdown") !== clock) return;
          ui.expiredJob = job.id;
          refresh(true, true);
        }, 250);
      }
    }
    update();
  }
  function waitingNotice(job, alias) {
    const m = receiver(alias);
    const qq = m?.service === "DUCK" && m.folder?.toUpperCase() === "INBOX";
    const hint = {
      PUSH: "已开启推送，收到通知后立即检查",
      POLL: "邮箱不支持推送，已切换为每 5 秒检查",
      CONNECTING: "正在连接并检查新邮件…",
    };
    const title = job.aliasId === alias.id ? "正在等待新邮件" : "正在等待此主邮箱下其他地址的新邮件";
    return `<div class="note wait-note listening">${ico("bell", 18)}
      <div class="grow" role="status"><strong>${title}</strong><div>${hint[job.wait.mode] || hint.CONNECTING}${qq ? " · QQ 可用时通过 POP3 补收" : ""}</div></div>
      <span class="wait-remaining">剩余 <b role="timer" id="mailCountdown"></b></span>
      <i id="mailWaitProgress" aria-hidden="true"></i></div>`;
  }
  function waitResult(job, alias) {
    if (job.aliasId !== alias.id) return "";
    let title, body = "", tone = "neutral", icon = "clock";
    if (job.state === "SUCCEEDED") {
      title = `收到 ${job.wait.matched} 封新邮件，已结束等待。`;
      if (ui.query.trim() || ui.gptOnly || ui.unread || ui.offset) body = "如未看到新邮件，请检查筛选条件或返回第一页。";
      tone = "good";
      icon = "ok";
    } else if (job.state === "TIMED_OUT") title = "已等满 60 秒，暂未收到新邮件。";
    else if (job.state === "CANCELLED") title = "已停止等待，已收取的邮件会保留。";
    else {
      const disconnected = job.summary?.includes("连接中断");
      title = disconnected ? "连接中断，已结束等待。" : "等待已中断。";
      body = ui.mask ? "请在关闭打码后查看任务记录。" : disconnected ? "请检查网络后重试。" : job.summary;
      tone = "bad";
      icon = "info";
    }
    return `<div class="note wait-note ${tone}" role="status">${ico(icon)}
      <div class="grow"><strong>${esc(title)}</strong>${body ? "<div>" + esc(body) + "</div>" : ""}</div>
      ${mini("x", "dismiss", "关闭提示")}</div>`;
  }
  async function loadReceipt() {
    if (ui.archive) return;
    const a = selected();
    if (!a || a.deletedAt) return;
    const job = ui.data.jobs.find(j => j.accountId === receivingId(a) && j.kind === "RECEIVE");
    if (job?.wait || job?.state !== "SUCCEEDED" || ui.dismissed.has(job.id) || ui.receipt?.jobId === job.id) return;
    const receipt = { jobId: job.id, aliasId: a.id };
    ui.receipt = receipt;
    try {
      const result = await call("jobDetail", receipt);
      if (ui?.receipt !== receipt || ui.dismissed.has(job.id)) return;
      receipt.result = result;
      if (ui.tab === "inbox" && !ui.read) render();
    } catch (e) {
      if (ui?.receipt !== receipt) return;
      ui.receipt = null;
      throw e;
    }
  }
  function inboxMessage(a, m) {
    const source = owner(a.accountId);
    if (a.deletedAt && (!source || source.deletedAt))
      return note("原主邮箱已移除，请先在批量管理中恢复主邮箱。", "warn", link("批量管理", "bulk", "layers"));
    if (a.deletedAt) return note("该地址已从本机移除。恢复地址也无法找回已删除的邮件、图片和附件。", "warn");
    if (source !== m && !enabled(source))
      return note("管理此地址的主邮箱已停用或移除，启用后才可收件。", "warn", link("管理主邮箱", "masters"));
    if (!enabled(m))
      return note("主邮箱已停用或移除，已保存的历史邮件仍可查看。", "warn", link("管理主邮箱", "masters"));
    if (!enabled(a) && isDirect(a))
      return note("直收地址随主邮箱管理。", "", link("管理主邮箱", "manage:" + m.id, "", !writable()));
    if (!enabled(a))
      return note("此地址已停用，已保存的历史邮件仍可查看。", "", link("重新启用", "enableAlias", "", !writable()));
    if (!writable())
      return $("conflictBanner")?.offsetHeight ? "" : note("当前窗口只读。收件、创建和修改请在主窗口操作。");
    if (a.directIssue) return note(a.directIssue, "warn", link("管理主邮箱", "manage:" + m.id));
    if (source !== m && !usableDirect(m))
      return note("请先核对目标主邮箱的直收地址。", "warn", link("管理主邮箱", "manage:" + m.id));
    const pending = activeReceive(m);
    if (pending?.wait) return waitingNotice(pending, a);
    if (pending)
      return note(
        netease(m) ? "正在检查默认收件箱，只收取新邮件。" : "正在检查对应主邮箱，来信将按隐私地址分开保存。",
        "",
        link("停止", "stopReceive")
      );
    if (m.tlsEnabled === false)
      return note("此主邮箱尚未启用安全连接。请在管理中确认收件配置。", "warn", link("管理主邮箱", "manage:" + m.id));
    if (needsStart(m))
      return note("收件文件夹编号已变化。请重新测试连接，确认新的收件起点。", "warn", link("确认起点", "inboxAuth", "", imapBlocked(m)));
    if (m.imapStatus !== "READY" || (m.cursorState && m.cursorState !== "READY"))
      return note(
        m.imapStatus === "REAUTH" ? "收件授权失效，请重新验证。" : "请先验证收件授权，确认收件起点。",
        "warn",
        link(imapLabel(m), "inboxAuth", "", imapBlocked(m))
      );
    if (ui.archive) return "";
    const job = ui.data.jobs.find(j => j.accountId === m.id && j.kind === "RECEIVE");
    if (!job || ui.dismissed.has(job.id)) return "";
    if (job.wait) return waitResult(job, a);
    const dismiss = link("关闭", "dismiss");
    if (job.state === "SUCCEEDED") {
      if (ui.receipt?.jobId !== job.id || !ui.receipt.result) return "";
      const { count: n, added, gpt } = ui.receipt.result;
      const other = added - n;
      const gptSummary = gpt ? `，其中 GPT 相关 ${gpt} 封` : "";
      let summary = n ? `此地址新增 ${n} 封${gptSummary}${other ? "，" : "。"}` : "已完成检查，此地址没有新邮件。";
      if (other > 0) summary += `另有 ${other} 封已归档到其他地址。`;
      if (job.unmatched) summary += `${job.unmatched} 封邮件缺少明确收件人，未归档。请到原邮箱核对。`;
      return note(summary, job.unmatched ? "warn" : "good", dismiss);
    }
    const summary = ui.mask ? "上次收取未完成。" : job.summary || "上次收取未完成，历史邮件已保留。";
    if (job.state === "CANCELLED") return note(summary, "", dismiss);
    return note(summary, job.state === "FAILED" ? "bad" : "warn", link("重新收取", "receive") + dismiss);
  }
  function inbox() {
    const a = selected();
    if (ui.archive && !a) return `<article class="inbox paper">
      ${ui.single ? `<div class="narrow-strip">${link("地址列表", "aliases", "back")}</div>` : ""}${archiveEmpty()}</article>`;
    if (!a)
      return `<article class="inbox paper">${blank(
        "tray",
        "请选择隐私邮箱",
        "选择左侧的地址，查看该地址的本地邮件。",
        link("管理主邮箱", "masters", "layers")
      )}</article>`;
    if (ui.read && !ui.mask) return `<article class="inbox paper">${reader()}</article>`;
    const m = receiver(a),
      active = m && activeReceive(m),
      waiting = active?.wait,
      busy = active || receiptTasks.pending.has(m?.id);
    const blocked = !!receiveBlock(m, a);
    const edit = a.deletedAt ? "" : isDirect(a)
      ? mini("edit", "manage:" + a.accountId, "管理" + service(a) + " 邮箱", !writable() || !!a.deletedAt)
      : mini("edit", "editAlias", "编辑隐私地址", !writable() || !!a.deletedAt);
    const strip = ui.single
      ? `<div class="narrow-strip">${link("地址列表", "aliases", "back")}<span class="muted-t clip">${esc(
          ui.mask ? maskedAliasType(a) : a.label
        )}</span>${edit}</div>`
      : "";
    const waitButton = waiting
      ? btn("停止等待", "stopReceive", "stop", "secondary receive stop-wait", !writable())
      : btn("等待新邮件", "waitForMail", "timer", "secondary receive start-wait", blocked || busy);
    const checking = busy && !waiting;
    const receive = a.deletedAt
      ? isDirect(a) ? "" : btn("恢复地址", "restoreAlias", "history", "secondary", !canChangeAlias(a))
      : `<div class="line receive-actions">${waitButton}${btn(
          checking ? "收取中…" : "收取新邮件", "receive", checking ? "sync" : "receive", "primary receive", blocked || busy
        )}</div>`;
    const head = `<article class="inbox paper">${strip}
      <div class="content-head"><div class="line spread">
        <div class="grow"><div class="line"><div class="address${
          !ui.mask && a.email?.length > 50 ? " long" : ""
        }">${aliasAddress(a)}</div>
          ${ui.mask || a.directIssue || !a.email ? "" : mini("copy", "copy", "复制地址")}${!ui.single ? edit : ""}</div>
          <div class="line muted-t"><span class="clip">${service(a)} · ${
            isDirect(a) ? "主邮箱直收" : m?.id === a.accountId ? "转发至 " + addr(receiptAddress(m))
              : "当前由 " + addr(receiptAddress(m)) + " 收件"
          }</span>
          ${matched(a) ? '<span class="tiny-pill">已匹配账号</span>' : ""}</div></div>${receive}
      </div>${ui.archive ? `<div class="archive-switch line spread">
        <span>${ui.archive.all ? "全部邮件 · " : ""}本次归档 ${ui.archive.counts.get(a.id)} 封</span>
        ${link(ui.archive.all ? (ui.archive.legacy ? "返回统计" : "只看本次") : "查看全部邮件", "archiveAll")}
      </div>` : ""}</div>`;
    if (ui.archive?.legacy && !ui.archive.all)
      return head + blank("history", "仅保存了归档数量", "这次收件没有逐封记录，无法只显示当时归档的邮件。") + "</article>";
    if (a.deletedAt && !isDirect(a)) {
      return head + inboxMessage(a, m) + blank("history", "仅可恢复隐私地址",
        "服务器上的原邮件和已另存的文件不受影响。") + "</article>";
    }
    return head + `
      <div class="line find-row">${search("mailQuery", "搜索本地邮件的主题或发件人", ui.query)}
        ${check("GPT 相关", "mailGptOnly", ui.gptOnly, 'title="筛选发件人或主题含 OpenAI、GPT 的本地邮件"')}
        ${check("只看未读", "mailUnread", ui.unread)}</div>
      ${inboxMessage(a, m)}
      ${canDeleteMail() ? '<div class="mail-selection line" id="mailSelection" role="group" aria-label="选择邮件" hidden></div>' : ""}
      <div class="list-scroll" id="letters" tabindex="0"></div>
      <div class="panel-bottom"><span id="mailCount"></span><span id="mailPages" class="line"></span>
        <span class="line">${ico("clock", 13)}${
          m?.lastCheckedAt ? "上次手动收取 · " + fullDate(m.lastCheckedAt) : "尚未手动收取"
        }</span></div></article>`;
  }
  function senderInfo(value) {
    const sender = String(value || "未知发件人").trim();
    const parts = /^([^<>]+)<([^<>]+)>$/.exec(sender);
    return parts ? { name: parts[1].trim(), email: parts[2] } : { name: sender, email: "" };
  }
  function face(sender) {
    if (ui.mask) return '<span class="sender-face">•</span>';
    const first = Array.from(String(sender || "?").trim())[0] || "?";
    const tone = ["op", "li", "gh", "ic", "fi", "ve"][first.codePointAt(0) % 6];
    return `<span class="sender-face ${tone}">${esc(first.toUpperCase())}</span>`;
  }
  function emptyLetters() {
    const a = selected(),
      m = receiver(a);
    if (ui.query || ui.unread || ui.gptOnly)
      return blank("search", "没有匹配的邮件", "试试更换关键词或清除筛选条件。", link("清除查询", "clearQuery"));
    if (ui.archive && !ui.archive.all)
      return blank("tray", "该地址本次暂无可查看的邮件", "邮件可能已删除或合并。", link("重新读取", "archiveRetry"));
    if (!enabled(a) || !enabled(m) || !enabled(owner(a.accountId))) return blank("tray", "没有本地邮件", "此地址当前未启用。");
    if (!m.initializedAt) return blank("tray", "尚未验证收件", "首次连接只记录收件起点，不下载以前的邮件。");
    if (m.lastCheckedAt) return blank("tray", "暂无本地邮件", "点击「收取新邮件」检查新信。");
    return blank(
      "tray",
      "尚未手动收取",
      `收件起点为 ${fullDate(m.initializedAt)}。点击「收取新邮件」查看设置完成后送达的新信。`
    );
  }
  const canDeleteMail = () => writable() && !ui.mask && !!selected() && !selected().deletedAt && !owner(selected().accountId)?.deletedAt;
  function updateSelection() {
    const bar = $("mailSelection"), items = ui.list?.items || [];
    if (!bar || !canDeleteMail()) return;
    // 移除已离开当前页的勾选。新收的邮件不能自动加入已有选择。
    const ids = new Set(items.map(m => m.id));
    for (const id of ui.picked) if (!ids.has(id)) ui.picked.delete(id);
    bar.hidden = !items.length;
    if (bar.hidden) return;
    const n = ui.picked.size;
    bar.setAttribute("data-picked", String(n > 0));
    bar.innerHTML = check("全选本页", "mailPickAll", n === items.length) +
      (n ? `<span class="picked-count" aria-live="polite">已选 ${n} 封</span>${link("清空选择", "clearPicked")}` : "") +
      '<span class="grow"></span>' + btn(n ? `删除所选 (${n})` : "删除所选", "deletePicked", "trash", "secondary compact remove", !n);
    $("mailPickAll").indeterminate = n > 0 && n < items.length;
    for (const box of $("letters").querySelectorAll("[data-pick]")) {
      box.checked = ui.picked.has(box.dataset.pick);
      box.closest(".mail-envelope").classList.toggle("picked", box.checked);
    }
  }
  function deleteDialog(items) {
    if (!items.length || !canDeleteMail() || !selected()) return;
    const n = items.length, attachments = items.filter(m => m.hasAttachment).length;
    const shortDate = messageDates();
    const rows = items.map(m => {
      const from = senderInfo(m.sender).name;
      return `<div class="line deletion-row">${face(from)}<div class="grow"><strong>${esc(m.subject || "（无主题）")}</strong>
        <div class="muted-t">${esc(from)} · ${shortDate(m.receivedAt)}</div></div>${m.hasAttachment ? ico("clip", 15) : ""}</div>`;
    }).join("");
    present({ kind: "deleteMail", aliasId: ui.selected, ids: items.map(m => m.id) },
      n === 1 ? "删除这封邮件？" : `删除所选的 ${n} 封邮件？`, "trash",
      `<div class="line">${badge(logo(selected()))}<div class="grow"><strong>${addr(selected().email)}</strong>
        <div class="muted-t">${n} 封邮件 · ${items.filter(m => !m.readAt).length} 封未读 · ${attachments} 封含附件</div></div></div>
       <div class="mail-deletion-list" tabindex="0">${rows}</div>
       <div class="line deletion-warn">${ico("warn", 17)}<div>仅删除本机邮件及其图片和附件，<b>删除后无法撤销。</b><br>服务器上的原邮件和已另存的文件会保留，收件进度不变。</div></div>`,
      cancel + btn(`删除 ${n} 封`, "confirmMailDelete", "trash", "secondary danger-submit"), "medium delete-mail");
  }
  async function deleteSelected(modal) {
    if (modal?.kind !== "deleteMail" || !canDeleteMail() || ui.selected !== modal.aliasId) return;
    ui.pages.reset();
    const { deleted } = await call("deleteMessages", { aliasId: modal.aliasId, messageIds: modal.ids });
    closeDialog();
    for (const id of modal.ids) ui.picked.delete(id);
    ui.read = null;
    ui.detailVersion++;
    ui.listVersion++;
    ui.list = null;
    ui.countKey = "";
    ui.countVersion++;
    if (ui.archive) await loadArchive();
    else {
      render();
      await loadMessages();
    }
    tip(`已从本机删除 ${deleted} 封邮件`);
  }
  function renderLetters() {
    const el = $("letters");
    if (!el) return;
    const list = ui.list;
    $("mailCount").textContent = "";
    $("mailPages").replaceChildren();
    if (!list || list.error) {
      if ($("mailSelection")) $("mailSelection").hidden = true;
      el.innerHTML = list
        ? blank("warn", "读取本地邮件失败", list.error, link("重试", "reload"))
        : blank("tray", "正在读取本地邮件", "");
      return;
    }
    const unread = list.unread ?? (!ui.archive && !ui.query && !ui.unread && !ui.gptOnly ? selected()?.unread : 0);
    $("mailCount").textContent = `共 ${list.total} 封` + (unread ? ` · ${unread} 封未读` : "");
    if (list.total > pageSize)
      $("mailPages").innerHTML =
        mini("prev", "prevPage", "上一页", !ui.offset) +
        `${1 + ui.offset / pageSize} / ${Math.ceil(list.total / pageSize)}` +
        mini("next", "nextPage", "下一页", ui.offset + pageSize >= list.total);
    const shortDate = messageDates();
    el.innerHTML = list.items.length
      ? list.items
          .map((m, i) => {
            const sender = senderInfo(m.sender);
            const row = `
      <button class="mail-row ${!m.readAt ? "fresh" : ""}" data-mail="read:${i}"><span class="mail-dot"></span>
      ${face(sender.name)}<span class="alias-body">
      <span class="line"><span class="sender grow clip">${redact(sender.name)}</span>
        ${m.hasAttachment && !ui.mask ? ico("clip", 14) : ""}<time>${shortDate(m.receivedAt)}</time></span>
      <span class="subject clip">${
        ui.mask ? "••••••••••••••••" : esc(m.subject || "（无主题）")
      }</span></span></button>`;
            if (!canDeleteMail()) return row;
            return `<div class="mail-envelope"><label class="check"><input type="checkbox" data-pick="${esc(m.id)}"
              aria-label="选择邮件 ${esc(m.subject || "（无主题）")}"></label>${row}
              ${mini("trash","deleteOne:" + i,"删除邮件「" + esc(m.subject || "（无主题）") + "」")}</div>`;
          })
          .join("")
      : emptyLetters();
    updateSelection();
  }
  function mountOriginal() {
    const { html, textOnly, remote, images = [] } = ui.read;
    // 通过图片属性直接引用本地数据，避免大图在收件箱 HTML 中重复转义与拼接。
    for (const image of images) {
      const img = $("mailImage" + image.id);
      if (img && /^data:image\/(?:png|jpe?g|gif|webp|bmp|avif|apng|x-icon);base64,/i.test(image.src)) {
        img.src = image.src;
      }
    }
    // 在惰性模板中设置原文，挂载时只加载一次，避免先创建空白文档。
    const slot = $("mailOriginalMount");
    const frame = slot?.content?.firstElementChild;
    if (!html || textOnly || !frame) return;
    try {
      const resources = images.map(image => ({ ...image, name: ui.read.attachments[image.id]?.name }));
      frame.srcdoc = window.MailView.render(html, resources, remote);
      slot.replaceWith(frame);
    } catch {
      slot.replaceWith(document.createTextNode(ui.read.body || "无法还原此邮件，请保存原邮件查看。"));
    }
  }

  // 邮件详情使用同一时区。原信 Date 含时区，直接解析，无需再手动加八小时。
  const beijingTime = new Intl.DateTimeFormat("zh-CN", {
    timeZone: "Asia/Shanghai", hourCycle: "h23",
    year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
  });
  function messageTimes(receivedAt, originalDate) {
    const sentAt = originalDate ? Date.parse(originalDate) : NaN;
    const validReceipt = receivedAt > 0 && Number.isFinite(new Date(receivedAt).getTime());
    const format = ts => beijingTime.format(ts).replaceAll("/", "-");
    const received = validReceipt ? format(receivedAt) : "—";
    const hasDate = Number.isFinite(sentAt);
    let elapsed = "";
    // 发件方时钟可能有偏差。时间倒挂、缺失或只是用 Date 代替收件时间时不推算耗时。
    if (validReceipt && hasDate && receivedAt - sentAt >= 1000) {
      const seconds = Math.floor((receivedAt - sentAt) / 1000);
      elapsed = [[Math.floor(seconds / 86400), "天"], [Math.floor(seconds / 3600) % 24, "小时"],
        [Math.floor(seconds / 60) % 60, "分"], [seconds % 60, "秒"]]
        .filter(([n]) => n).map(([n, unit]) => n + " " + unit).join(" ");
    }
    return `<div class="mail-times muted-t">
      <div>收件时间　${received} <span>北京时间</span></div>
      ${hasDate ? `<div>发送时间　<time title="${esc(originalDate)}">${format(sentAt)}</time></div>` : ""}
      ${elapsed ? `<div title="根据邮件标注的发送时间和收件时间估算">投递耗时　${elapsed}</div>` : ""}
    </div>`;
  }
  function reader() {
    const { item: m, body, html, headers = {}, attachments = [], images = [], deliveries = [], error, loading, textOnly, remote } = ui.read;
    const sender = senderInfo(headers.from || m.sender);
    const unavailable = m.contentState !== "COMPLETE";
    const disabled = unavailable || loading || !!error;
    let content;
    if (loading) content = note("正在打开本地邮件…");
    else if (m.contentState === "TOO_LARGE")
      content = note(`这封邮件有 ${bytes(m.size)}，超出原件保存上限。已保留摘要，请到原邮箱查看正文和附件。`, "warn");
    else if (unavailable) content = note("本地原件不可用。请到原邮箱查看正文和附件。", "warn");
    else if (error) content = note(error, "bad");
    else if (html && !textOnly) {
      const external = window.MailView.hasExternal(html);
      content = (external ? `<div class="image-warning line"><div class="grow muted-t">${remote
        ? "仅本封邮件已允许加载外部图片。" : "已拦截外部图片。加载可能让发件人知道你已阅读。"}</div>
        ${btn(remote ? "隐藏外部图片" : "加载外部图片", "toggleRemote", "", "secondary compact")}</div>` : "") +
        `<template id="mailOriginalMount"><iframe id="mailOriginal" title="邮件原文" sandbox="" referrerpolicy="no-referrer"></iframe></template>`;
    } else content = `<span>${esc(body || "这封邮件没有可显示的纯文本正文。")}</span>`;
    const thumbnails = new Set(images.map(image => image.id));
    return `<div class="read-nav">${link("返回收件箱", "backInbox", "back")}
      <div class="line">${html ? btn(textOnly ? "查看原文" : "纯文本", "toggleText", "", "secondary compact") : ""}
      ${btn("保存原邮件", "saveRaw", "down", "ghost-sm compact", disabled)}
      ${canDeleteMail() ? btn("删除邮件", "deleteOpen", "trash", "secondary compact remove", loading) : ""}</div></div>
      <div class="read-content list-scroll" id="mailReader">
        <h2>${esc(m.subject || "（无主题）")}${m.gptRelated ? " " + pill("GPT 相关", "info-b") : ""}</h2>
        <div class="byline line">${face(sender.name)}<div class="grow"><strong>${esc(sender.name)}</strong>
        ${sender.email ? `<span class="muted-t"> &lt;${esc(sender.email)}&gt;</span>` : ""}
        <div class="muted-t">收件人　${headers.to ? esc(headers.to) : addr(selected().email)}</div>
        ${headers.cc ? `<div class="muted-t">抄送　${esc(headers.cc)}</div>` : ""}
        ${headers.replyTo ? `<div class="muted-t">回复至　${esc(headers.replyTo)}</div>` : ""}
        ${messageTimes(m.receivedAt, headers.date)}
        ${deliveries.length ? `<div class="muted-t">实际收件来源${deliveries.length > 1 ? "（合并显示）" : ""}　${
          deliveries.map(d => (d.address ? addr(d.address) : addr(receiptAddress(owner(d.accountId))) + "（当前地址）") +
            " · " + fullDate(d.receivedAt)).join("、")
        }</div>` : ""}
        </div></div>
        <div class="letter-content">${content}</div>
        ${
          unavailable
            ? ""
            : (attachments.length ? `<div class="attachment-count">附件（${attachments.length}）</div>` : "") + attachments
                .map(
                  (file, i) => `<div class="file">${thumbnails.has(file.id)
                    ? `<button type="button" id="mailZoom${i}" class="attachment-zoom" data-mail="previewImage:${i}" aria-label="展开或收起图片" aria-expanded="false">
                        <img class="attachment-preview" id="mailImage${i}" loading="lazy" alt="${esc(file.name || "图片")}"></button>`
                    : `<div class="file-stamp">${ico("clip", 17)}</div>`}
          <div class="grow"><div class="strong text-t">${esc(file.name || "未命名附件")}</div>
          <div class="muted-t">附件 · ${bytes(file.size)}</div></div>${btn(
            "另存为",
            "savePart:" + i,
            "down",
            "secondary compact",
            disabled
          )}</div>`
                )
                .join("")
        }
      </div>`;
  }
  async function readMessage(index) {
    const m = ui.list?.items?.[index];
    if (!m || ui.mask) return;
    ui.picked.clear();
    ui.pages.reset();
    const current = ui, aliasId = ui.selected;
    const version = ++ui.detailVersion;
    ui.listVersion++;
    ui.scroll = $("letters").scrollTop;
    ui.read = { item: m, loading: true };
    ui.detail = true;
    render();
    try {
      const result = await call("detail", { aliasId, messageId: m.id });
      if (version !== ui.detailVersion) return;
      ui.read = { item: m, body: result.body, html: result.html?.trim() ? result.html : "",
        headers: result.headers, images: result.images, attachments: result.attachments || [], deliveries: result.deliveries || [] };
      if (writable() && !m.readAt) {
        m.readAt = Date.now();
        ui.countKey = "";
        if (ui.list.unread) ui.list.unread--;
        const a = selected();
        a.unread = Math.max(0, (a.unread || 0) - 1);
        const index = aliasPageRows().indexOf(a);
        const counter = $("mailBadge" + index);
        if (counter) counter.innerHTML = addressCounter(a);
      }
    } catch (e) {
      if (e === stale || version !== ui?.detailVersion) return;
      ui.read = { item: m, error: errorText(e) };
    } finally {
      // 切页后仍可能在后台完成已读写入。只重查本地状态，不恢复旧正文。
      if (current === ui && version !== ui.detailVersion && writable() && !m.readAt) {
        ui.countKey = "";
        if (ui.tab === "inbox" && (!ui.single || !ui.detail)) loadUnread().catch(fail);
        if (ui.selected === aliasId && !ui.read) loadMessages();
      }
    }
    render();
  }
  async function savePart(index) {
    if (ui.mask || !ui.read || ui.read.item.contentState !== "COMPLETE") return;
    const partId = index == null ? "" : ui.read.attachments[index].id;
    const reply = await call("savePart", { aliasId: ui.selected, messageId: ui.read.item.id, partId });
    if (reply.saved) tip(partId ? "附件已保存。" : "原邮件已保存。");
  }

  function authPill(m, imap = false) {
    if (!imap && canLogin(m)) {
      if (m.serviceStatus === "REAUTH") return pill("需重新登录", "warn");
      if (!serviceReady(m)) return pill("未登录", "info-b");
      return m.cloudPending ? pill("待验证", "warn") : pill("已登录", "good");
    }
    if (!imap && !supports(m)) return pill("手动添加");
    const status = imap ? m.imapStatus : m.serviceStatus;
    if (imap && needsStart(m)) return pill("待确认起点", "warn");
    if (status === "READY") return pill(imap ? "连接正常" : "已配置", "good");
    if (status === "FAILED") return pill("验证失败", "bad");
    if (status === "REAUTH") return pill("需重新授权", "warn");
    return pill(imap ? "待配置" : "待授权", "warn");
  }
  function receiptAddress(m) {
    const direct = ui.aliases.get(m?.id);
    if (direct?.directIssue || needsLogin(m)) return "待确认收件地址";
    return direct?.email || m?.email || "未知主邮箱";
  }
  function usableDirect(m) {
    const direct = ui.aliases.get(m?.id);
    return isDirect(direct) && enabled(direct) && !direct.directIssue && !needsLogin(m);
  }
  function receiveBlock(m, a) {
    if (!writable()) return "当前窗口只读，请在主窗口收件。";
    if (!enabled(m)) return "主邮箱已停用，请在管理中启用。";
    if (!enabled(a)) return "收件地址不可用，请在管理中核对。";
    if (a.accountId !== m.id && (!enabled(owner(a.accountId)) || !usableDirect(m)))
      return "请先启用原主邮箱，并核对目标主邮箱的直收地址。";
    if (a.directIssue) return a.directIssue;
    if (m.tlsEnabled === false) return "请在管理中启用 IMAP 安全连接。";
    if (needsStart(m)) return "收件范围已变动，请重新验证并确认收件起点。";
    if (m.imapStatus !== "READY" || (m.cursorState && m.cursorState !== "READY"))
      return "请先验证 IMAP 收件授权并确认收件起点。";
    return "";
  }
  function progressText(p) {
    return p?.checked ? `已检查 ${p.checked} 封 · 新增 ${p.added} 封` : "正在连接并检查新邮件…";
  }
  function receiptBreakdown(p) {
    const fallback = p.fallbackToDirect ? `（含 ${p.fallbackToDirect} 封未匹配转发）` : "";
    const parts = [`直收 ${p.direct} 封${fallback}`, `隐私地址 ${p.added - p.direct} 封`];
    if (p.skippedDisabled) parts.push(`停用 ${p.skippedDisabled} 封`);
    if (p.skippedRemoved) parts.push(`移除 ${p.skippedRemoved} 封`);
    if (p.duplicates) parts.push(`重复 ${p.duplicates} 封`);
    if (p.unmatched) parts.push(`${p.unmatched} 封缺少收件信息，请到原邮箱核对`);
    return parts.join(" · ");
  }
  // 后端最多每 250 毫秒推送一次。只改对应卡片的文本，不重绘列表、不重新查询。
  function receiveProgress({ accountId, jobId, progress }) {
    const job = ui.data?.jobs.find(j => j.id === jobId && j.accountId === accountId &&
      j.kind === "RECEIVE" && j.state === "RUNNING");
    if (!job || !progress || !(progress.checked > (job.progress?.checked || 0))) return;
    job.progress = progress;
    job.lastNotice = Date.now();
    const text = $("mailProgress-" + accountId);
    if (text && !job.wait) {
      // 只在拖动期间检查收件进度换行，防止仍按旧位置落到相邻邮箱。
      const card = ui.masterDrag?.active && text.closest(".master");
      const height = card && card.offsetHeight;
      text.textContent = progressText(progress);
      if (card && card.offsetHeight !== height) ui.masterDrag.cancel();
    }
  }
  function reconcileRunning(current, jobs) {
    clearTimeout(current.receiveTimer);
    const running = jobs.filter(j => j.kind === "RECEIVE" && j.state === "RUNNING");
    const ids = new Set(running.map(j => j.id));
    for (const id of current.stopping) if (!ids.has(id)) current.stopping.delete(id);
    const finished = (current.data?.jobs || []).filter(j =>
      j.kind === "RECEIVE" && j.state === "RUNNING" && !ids.has(j.id)).map(j => j.accountId);
    if (!running.length) return finished;
    const previous = new Map(current.data?.jobs.map(j => [j.id, j.progress]));
    const now = Date.now();
    for (const j of running) {
      const p = previous.get(j.id);
      if (p?.checked > (j.progress?.checked || 0)) j.progress = p;
      j.lastNotice = now;
    }
    // 普通收件长时间无通知时仅核对本机摘要，确认已结束才刷新相关邮件。
    // 等待仍按原倒计时执行，未显示倒计时的卡片也只在到期后核对。
    const due = () => Math.min(...running.map(j => j.wait
      ? (j.wait.deadline || now + 60000) + 500 : j.lastNotice + 10000));
    const check = () => {
      if (current !== ui) return;
      const left = due() - Date.now();
      if (left <= 0) refresh(false, true);
      else current.receiveTimer = setTimeout(check, left);
    };
    current.receiveTimer = setTimeout(check, Math.max(1000, due() - now));
    return finished;
  }
  function masterButton(m, label, action, icon, cls, disabled, hint) {
    const name = masterName(m) + (ui.mask ? "" : " · " + receiptAddress(m));
    return `<button type="button" class="btn btn-${cls} master-button" data-mail="${action}:${esc(m.id)}" ${disabled ? "disabled" : ""}
      aria-label="${esc(label + " · " + name)}" aria-description="${esc(hint)}" title="${esc(hint)}">${ico(icon, 15)}${label}</button>`;
  }
  function masterReceive(m) {
    const active = activeReceive(m);
    const id = m.id;
    if (active) {
      const stopping = ui.stopping.has(active.id);
      const label = stopping ? "正在停止" : active.wait ? "停止等待" : "停止收件";
      const status = active.wait ? "正在等待新邮件，结束后可收取全部新邮件。" : progressText(active.progress);
      return {
        button: masterButton(m, label, "stopReceive", "stop", "secondary stop-wait", !writable() || stopping,
          stopping ? "正在停止，请稍候" : active.wait ? "停止本次等待，保留已收邮件" : "停止本次收件，保留进度"),
        result: `<div class="master-foot master-receipt listening" role="status">${ico("sync", 15)}
          <span class="grow" id="mailProgress-${esc(id)}">${esc(status)}</span></div>`,
      };
    }
    const submitting = receiptTasks.pending.has(id);
    const blocked = receiveBlock(m, ui.aliases.get(id));
    const last = ui.data.jobs.find(j => j.kind === "RECEIVE" && j.accountId === id);
    const job = last && !last.wait && !ui.dismissed.has(last.id) ? last : null;
    const retry = job && ["CANCELLED","PARTIAL","INTERRUPTED","FAILED"].includes(job.state);
    const label = submitting ? "正在提交" : retry ? "继续收件" : "收取邮件";
    const scope = ui.groups.get(id).sources.some(s => s.count) ? "本邮箱和关联隐私地址" : "本邮箱";
    const hint = (retry ? "从上次进度继续收取" : "收取") + scope + "的全部新邮件";
    const button = masterButton(m, label, "receiveAll", "receive", "primary", submitting || !!blocked, hint);
    // 本机已保存的邮件在只读窗口或收件授权失效时仍可查看。
    const added = job?.progress?.added || job?.added || 0;
    const archive = added && !submitting ? link("查看归档结果", "archive:" + job.id, "next") : "";
    let result = "";
    if (blocked) {
      result = `<div class="master-foot master-receipt warn">${ico("info", 15)}<span class="grow">${esc(blocked)}</span>${archive}</div>`;
    } else if (job && !submitting && (retry || job.state === "SUCCEEDED")) {
      const p = job.progress;
      const saved = p?.checked ? progressText(p) : added ? `已归档 ${added} 封` : "";
      const title = retry ? (job.state === "CANCELLED" ? "已停止收件" :
        job.state === "INTERRUPTED" ? "上次收件中断" : (ui.mask ? "收件中断" : job.summary || "收件中断")) :
        saved || "没有新邮件";
      const subtitle = retry ? [saved, "已保留收件进度，可继续收取"].filter(Boolean).join(" · ") : "已更新收件进度";
      result = `<div class="master-foot master-receipt ${retry ? "warn" : "good"}" role="status">
        ${ico(retry ? "info" : "ok", 16)}<div class="grow"><strong>${esc(title)}</strong> · ${esc(subtitle)}
        ${p?.checked ? `<div class="muted-t">${esc(receiptBreakdown(p))}</div>` : ""}</div>
        ${archive}
        ${mini("x", "dismiss:" + id, "关闭收件结果")}</div>`;
    }
    return { button, result };
  }
  const routeBusy = m => !!m && (receiptTasks.pending.has(m.id) || ui.busyAccounts.has(m.id));
  function routeStrip(source, card, count) {
    const target = groupTarget(source);
    const incoming = source !== card, self = target === source;
    const task = target === card && ui.routeTasks.get(source.id);
    const progress = task && task.state !== "DONE" ? routeProgress(task, true) : "";
    if (!count && self) return progress;
    const busy = routeBusy(source) || routeBusy(target);
    const hint = busy ? "请等待相关邮箱的任务结束" : "更改本组全部隐私地址的收件主邮箱";
    const title = incoming
      ? `<span class="route-count">代收 ${count}</span> ${masterName(source)} · ${redact(source.label || "未命名主邮箱")}`
      : `管理 ${count} 个 ${aliasService(source)} 隐私地址`;
    const detail = incoming ? (source.service === "ICLOUD" ? "" : "Duck · ") + addr(source.email)
      : self ? "当前由本邮箱收取" : `由 ${addr(receiptAddress(target))} 收取 · ${masterName(target)}`;
    return `<div class="master-foot route-strip"><div class="grow">
      <strong>${title}</strong><div>${detail}</div></div>
      ${masterButton(source, self ? "转移收件" : "更改收件", incoming ? "routeFrom" : "route", "route",
        "secondary route-button", !writable() || busy || !enabled(source), hint)}</div>${progress}`;
  }
  function sourceBreakdown(m, group) {
    const last = m.lastCheckedAt ? "上次手动收取 · " + fullDate(m.lastCheckedAt) : "尚未手动收取";
    const direct = group.direct ? `<div class="master-foot sources"><div class="line">${
      netease(m) ? "默认收件箱" : ""}<span>直收 1</span></div><span>${last}</span></div>` : "";
    return direct + routeStrip(m, m, group.owned) + group.sources
      .filter(s => s.id !== m.id)
      .map(s => routeStrip(owner(s.id), m, s.count)).join("");
  }
  const routeState = {
    PENDING: "等待整理历史邮件", RUNNING: "正在整理历史邮件", DONE: "历史邮件已整理",
    FAILED: "历史邮件整理中断", SUPERSEDED: "已替代",
  };
  function routeProgress(task, card = false) {
    const { id, state, checked, moved, merged, kept, ambiguous, missing, skipped, error } = task;
    const pending = state === "PENDING" || state === "RUNNING";
    const current = ui.routeTasks.get(task.sourceId)?.id === id;
    const resume = state === "FAILED" && current;
    const retry = resume ? link("继续整理", "resumeRoute:" + id, "history", !writable() || ui.pending.has("resume:" + id)) : "";
    if (card) {
      if (!pending && !resume) return "";
      return `<div class="master-foot master-receipt route-progress ${pending ? "listening" : "warn"}">
        <div class="grow"><strong role="status">${routeState[state]}</strong> · 已检查 ${checked} 封 · 已归档 ${moved} 封
        ${error ? `<div>${redact(error)}</div>` : ""}</div><div class="line">${retry}${link("查看记录", "routeLog:" + id)}</div></div>`;
    }
    const summary = `已检查 ${checked} 封 · ${moved} 封归入隐私邮箱（其中 ${merged} 封合并）· ${kept} 封保留在直收 · 跳过 ${skipped} 封`;
    const reasons = kept ? `<details><summary>查看保留原因</summary>
      普通直收或未匹配本组地址 ${Math.max(0, kept - ambiguous - missing)} 封 · 匹配到多个隐私地址 ${ambiguous} 封 · 缺少可用原件 ${missing} 封</details>` : "";
    const text = `<div>${esc(summary)}</div>${reasons}${error ? `<div>${redact(error)}</div>` : ""}`;
    return text + `<div class="line">${link("刷新进度", "routeStatus:" + id, "sync")}${retry}${
      moved && current ? link("查看归档结果", "of:" + task.targetId, "next") : ""}</div>`;
  }
  function showRouteRecord(task) {
    const { id, sourceId, targetId, state } = task;
    const content = `<div class="details">${pair("管理方", masterAddress(owner(sourceId)))}${
      pair("收件方", masterAddress(owner(targetId), receiptAddress(owner(targetId))))}${pair("更改时间", fullDate(task.createdAt))}</div>
      <strong>${routeState[state]}</strong>${routeProgress(task)}` +
      note("仅整理目标邮箱中能准确匹配的本地直收邮件。历史邮件不计入新邮件。");
    const record = $("mailRouteRecord");
    if (ui.modal?.kind === "routeRecord" && ui.modal.id === id && record) {
      if (ui.modal.content !== content) record.innerHTML = ui.modal.content = content;
      return;
    }
    present({ kind: "routeRecord", id, sourceId, content }, "任务记录 · 历史整理", "history",
      `<div class="stack route-progress" id="mailRouteRecord">${content}</div>`, btn("关闭", "close"));
  }
  async function routeRecord(id) {
    if (!Number.isSafeInteger(id)) return;
    const current = ui;
    const task = ui.data.rearchiveTasks?.find(t => t.id === id) || await call("receiveRouteStatus", { routeId: id });
    if (current === ui && ui.tab === "masters" && !ui.modal && task.id === id) showRouteRecord(task);
  }
  // 仅本窗口提交成功时登记提示，快照只更新内容。计时器按本次变更编号独立清理。
  function dismissRoute(id) {
    const entry = ui.routeNotices.get(id);
    if (!entry) return;
    ui.masterDrag?.cancel();
    clearTimeout(entry.timer);
    ui.routeNotices.delete(id);
    $("mailRouteNotice-" + id)?.remove();
  }
  function clearRouteNotices() {
    for (const id of ui.routeNotices.keys()) dismissRoute(id);
  }
  function routeNoticesFor(card) {
    let content = "";
    for (const [id, item] of ui.routeNotices) {
      if (item.cardId !== card.id) continue;
      const source = owner(item.sourceId), target = owner(item.targetId), previous = owner(item.previousId);
      if (!source || !target || !previous || groupTarget(source) !== target || (source.routeId && source.routeId !== id)) continue;
      const task = ui.routeTasks.get(source.id);
      const result = task?.id === id && task.state === "DONE"
        ? task.checked ? ` · 历史邮件已整理，归档 ${task.moved} 封` : " · 无需整理历史邮件" : "";
      const group = item.count ? `${item.count} 个 ${aliasService(source)} 隐私地址已更改收件` : "已解除空组代收";
      content += `<div class="master-foot master-receipt route-notice good" id="mailRouteNotice-${id}">
        ${ico("ok", 16)}<div class="grow" role="status"><strong>${redact(source.label || masterName(source))} · ${group}</strong>
        <div>${masterAddress(previous, receiptAddress(previous))} → ${masterAddress(target, receiptAddress(target))}${result}</div></div>
        <div class="line">${link("查看记录", "routeLog:" + id)}${link("关闭", "dismissRoute:" + id, "x")}</div></div>`;
    }
    return content;
  }
  function resetMasterSearch(value = "") {
    ui.masterQuery = value;
    ui.resetMasterPage = true;
  }
  function searchMasters(value) {
    if (ui.tab !== "masters" || ui.mask || value === ui.masterQuery) return;
    resetMasterSearch(value);
    render();
    $("mailMasterList").scrollTop = 0;
  }
  function renderMasterPage() {
    if (!ui?.data || ui.tab !== "masters" || ui.freshInbox) return;
    ui.masterDrag?.cancel();
    clearRouteNotices();
    render();
    $("mailMasterList").scrollTop = 0;
  }
  function releaseMasterList() {
    ui.masterDrag?.destroy();
    ui.masterDrag = ui.masterRender = null;
  }
  function attachMasterDrag(list) {
    const current = ui, order = ui.masterOrder;
    if (!order || !window.CardDrag || !list) return;
    ui.masterDrag = window.CardDrag.attach(list, {
      scroller: list, virtual: false,
      getIds: () => order.valid ? current.masterRender?.ids ?? [] : [],
      commit(from, to) {
        if (ui !== current || ui.modal || ui.tab !== "masters" || !ui.masterRender) return;
        // 只移动一个节点，并同步局部渲染缓存。保留收件进度、提示和滚动位置。
        const { ids, rows } = ui.masterRender;
        const a = ids.indexOf(from), b = ids.indexOf(to);
        const source = list.children[a], target = list.children[b];
        if (source?.dataset.sortId !== from || target?.dataset.sortId !== to || !order.move(ids, from, to)) return;
        const next = a < b ? target.nextSibling : target;
        if (list.moveBefore) list.moveBefore(source, next);
        else list.insertBefore(source, next);
        for (const cache of [ids, rows]) cache.splice(b, 0, cache.splice(a, 1)[0]);
      },
    });
  }
  function renderMasters(toolbar, active) {
    if (!active.length) resetMasterSearch();
    const term = ui.masterQuery.trim().toLowerCase();
    const matches = text => text?.toLowerCase().includes(term);
    const filtered = term ? active.filter(m => matches(m.email) || matches(m.label) ||
      matches(masterProvider(m)[0]) || matches(ui.aliases.get(m.id)?.email) ||
      (!needsLogin(m) && matches(m.imapLogin))) : active;
    const { start, end } = ui.onMasterPage?.(filtered.length, ui.resetMasterPage) ?? { start: 0, end: pageSize };
    ui.resetMasterPage = false;
    const meta = term
      ? `<span role="status">找到 ${filtered.length} 个主邮箱</span>${link("清除搜索", "clearMasterQuery")}`
      : `<span class="line master-tip">${ico("shield", 15)}从上次收件位置继续，转发邮件自动归入对应地址</span>`;
    const page = filtered.slice(start, end);
    const rows = page.map(masterCard), ids = page.map(m => m.id);
    const content = () => rows.length ? rows.join("") : term
      ? blank("search", "没有匹配的主邮箱", "请尝试其他邮箱地址、名称或类型。")
      : blank("layers", "主邮箱均已移除", "可在批量管理中恢复已移除的邮箱。", link("批量管理", "bulk", "layers"));
    const list = $("mailMasterList"), old = ui.masterRender;
    // 搜索时保留输入节点和光标，后台进度更新时只替换有变化的卡片。
    if (old?.toolbar === toolbar && old.mask === ui.mask && list?.children) {
      // 整页切换一次更新，避免逐条替换几十张卡片。局部刷新仍复用未变化的节点。
      const replaceAll = rows.length !== old.rows.length || (rows.length > 0 &&
        (rows.length !== list.children.length || ids.every((id, i) => id !== old.ids[i])));
      if (replaceAll || old.query !== ui.masterQuery || rows.some((row, i) => row !== old.rows[i])) {
        ui.masterDrag?.cancel();
      }
      if (old.meta !== meta) $("mailMasterMeta").innerHTML = meta;
      // 后台刷新不能用上次已提交的查询覆盖输入法还在组词的内容。
      if (old.query !== ui.masterQuery) {
        const input = $("masterQuery");
        if (input.value !== ui.masterQuery) input.value = ui.masterQuery;
      }
      if (replaceAll) {
        list.innerHTML = content();
      } else {
        for (let i = 0; i < rows.length; i++) {
          if (rows[i] !== old.rows[i]) list.children[i].outerHTML = rows[i];
        }
      }
    } else {
      releaseMasterList();
      work().innerHTML = toolbar + `<div class="line master-hint">
        ${active.length ? search("masterQuery", "搜索主邮箱地址、名称或类型", ui.masterQuery) : ""}
        <div class="line muted-t" id="mailMasterMeta">${meta}</div>
        <div class="line main-ops">${link("任务记录", "jobs", "history")}${link("批量管理", "bulk", "layers")}</div></div>
        <div class="list-scroll stack" id="mailMasterList" data-layout="${ui.masterView}" tabindex="0">${content()}</div>`;
      if (active.length) attachMasterDrag($("mailMasterList"));
    }
    ui.masterRender = { toolbar, mask: ui.mask, query: ui.masterQuery, meta, rows, ids };
  }
  function masterCard(m) {
    const group = ui.groups.get(m.id);
    const [providerName, providerIcon] = masterProvider(m);
    const cloud = m.service === "ICLOUD", plan = m.schedule;
    const running = plan?.enabled && enabled(m);
    const next = running && plan.nextDueAt
      ? `<span class="muted-t">下次 ${fullDate(plan.nextDueAt, plan.zone)} · ${esc(plan.zone)}</span>` : "";
    const summary = !plan ? "尚未设置定时创建" : running
      ? `${scheduleText(plan)} 创建 ${esc(plan.count)} 个` : "定时创建已暂停";
    const blocked = !enabled(m) || !writable();
    const serviceAction = canLogin(m) ? link(cloudLoginLabel(m), "cloudLogin:" + m.id, "", blocked)
      : supports(m) ? link(serviceReady(m) ? "更新授权" : "去授权", "service:" + m.id, "", blocked) : "";
    const hasDirect = isDirect(ui.aliases.get(m.id));
    const receipt = masterReceive(m);
    return `<article class="paper master" data-sort-id="${esc(m.id)}">
          <div class="line master-line">${badge(providerIcon, true)}
            <div class="grow"><div class="line master-title">
              <span class="name clip">${redact(m.label || "未命名主邮箱")}</span>${enabled(m) ? "" : pill("已停用")}
              <span class="master-provider ${providerIcon}">${providerName}</span></div>
              <div class="mailid clip">${addr(m.email)}</div></div>
              <div class="line master-actions">
              ${btn("新增隐私邮箱", "newAlias:" + m.id, "plus", "secondary compact", !enabled(m) || !writable())}
              ${btn("管理", "manage:" + m.id, "edit", "secondary compact", !writable())}${receipt.button}</div></div>
          <div class="master-data">
            <div class="data-cell"><span class="meta">${ico("tray", 14)}IMAP 收件</span>
              <div class="line">${authPill(m, true)}${link(needsStart(m) ? "确认起点" : imapLabel(m), "directAuth:" + m.id, "", imapBlocked(m))}</div></div>
            <div class="data-cell"><span class="meta">${ico(cloud ? "cloud" : "duck", 15)}${cloud ? "iCloud 登录" : "Duck 别名服务"}</span>
              <div class="line"${cloud ? ` id="cloudStatus-${esc(m.id)}"` : ""}>${authPill(m)}${serviceAction}</div></div>
            <div class="data-cell"><span class="meta">${ico("at", 14)}${hasDirect ? "收件地址" : "本机隐私邮箱"}</span>
              <div class="line"><strong>${group.count} 个</strong>${link("查看地址", "of:" + m.id, "next")}</div></div>
          </div>
          ${sourceBreakdown(m, group)}
          ${canLogin(m) ? `<div class="master-foot cloud-foot"><div class="line">${ico("history", 15)}上次拉取　${
            m.lastPullAt ? fullDate(m.lastPullAt, "Asia/Shanghai") : "暂无记录"}</div>${
              link("拉取隐私邮箱", "sync:" + m.id, "pull", blocked || !serviceReady(m) || !canPull(m))}</div>` : ""}
          ${receipt.result}
          <div class="master-foot master-plan"><div class="line">${ico("calendar", 15)}<span>${summary}</span>${next}</div>
            <div class="line">${plan?.lastResult && !ui.mask ? resultPill(plan.lastResult) : ""}
            ${link("定时创建", "schedule:" + m.id, "clock", !writable() || (!readyToCreate(m) && !plan))}</div></div>
          ${routeNoticesFor(m)}
        </article>`;
  }
  function routeBlock(source, target) {
    if (!writable() || !enabled(source)) return "请在主窗口启用管理本组地址的主邮箱。";
    if (!target) return "请先选择收件主邮箱。";
    const original = groupTarget(source);
    if (target === original) return "收件关系已变化，请重新选择目标。";
    if (routeBusy(source) || routeBusy(original) || routeBusy(target)) return "请等待相关邮箱的任务结束后再转移。";
    if (!ui.groups.get(source.id).owned) return source === target ? "" : "本组已无隐私地址，只能转回原主邮箱。";
    if (!enabled(target)) return "主邮箱已停用，请先启用。";
    if (!usableDirect(target)) return "请先核对目标主邮箱的直收地址。";
    return receiveBlock(target, ui.aliases.get(target.id));
  }
  function routeDialog(source, cardId = source?.id) {
    if (!writable() || !enabled(source)) return;
    const current = groupTarget(source);
    if (cardId !== source.id && cardId !== current.id) throw Error("收件关系已变化，请重新选择本组。");
    if (routeBusy(source) || routeBusy(current)) throw Error("请等待相关邮箱的任务结束。");
    const { owned } = ui.groups.get(source.id);
    if (!owned && source === current) return;
    const options = ui.data.accounts.filter(m => !m.deletedAt && m !== current && (owned || m === source))
      .map(m => ({ m, reason: routeBlock(source, m) }));
    const first = (options.find(o => !o.reason && o.m === source) || options.find(o => !o.reason))?.m;
    const modal = { kind: "route", sourceId: source.id, cardId, previousId: current.id, count: owned,
      destinations: new Map(options.map(({ m }) => [m.id, receiptAddress(m)])),
      version: ui.data.routeVersion, sequence: 0 };
    const title = current === source ? "转移隐私邮箱收件" : "更改收件主邮箱";
    const heading = `<div class="line">${badge(logo(source, true), true)}
      <div class="grow"><h3>${masterName(source)} · ${redact(source.label || "未命名主邮箱")} 管理的全部 ${owned} 个 ${aliasService(source)} 隐私地址</h3>
      <div class="muted-t">${addr(source.email)} · 当前由 ${masterAddress(current, receiptAddress(current))} 收取</div></div></div>`;
    const choices = options.map(({ m, reason }) => `<label class="choice">${badge(logo(m, true))}
        <span class="grow">${m === source ? "转回 " : ""}${masterName(m)} · ${redact(m.label || "未命名主邮箱")}
        <span class="muted-t">${addr(receiptAddress(m))}</span>${reason ? `<small>${esc(reason)}</small>` : ""}</span>
        <input type="radio" name="mailRouteTarget" value="${esc(m.id)}" ${reason ? "disabled" : first === m ? "checked" : ""}></label>`).join("");
    const body = heading + (choices ? `<div><h3 id="mailRouteLabel">选择新的收件主邮箱</h3>
      <div class="route-options" role="radiogroup" aria-labelledby="mailRouteLabel">${choices}</div></div>` : "");
    if (!first) return present(modal, title, "route",
      body + note("暂无可用目标。请先添加或配置其他主邮箱。", "warn"), btn("关闭", "close"), "medium route-dialog");
    present(modal, title, "route", body +
      `<div id="mailRoutePreview" aria-live="polite"></div>` +
      (owned ? note("请先在官方邮箱改好转发。这里只更新本组的本机收件关系，新增地址也会沿用。直收地址、其他组和管理权限不变。") +
        check('<span id="mailForwardLabel"></span>', "mailForwardConfirmed") : ""),
      cancel + '<button type="button" class="btn btn-primary" id="mailRouteConfirm" data-mail="applyRoute" disabled>确认转移</button>',
      "medium route-dialog");
    dialog().querySelector('input[name="mailRouteTarget"]:checked')?.focus();
    return previewRoute(modal, first.id);
  }
  async function previewRoute(modal, targetId) {
    if (ui?.modal !== modal || modal.kind !== "route" || modal.busy || ui.mask || !writable()) return;
    const { sourceId } = modal, sequence = ++modal.sequence;
    modal.targetId = targetId;
    modal.preview = null;
    $("mailRouteConfirm").disabled = true;
    if (modal.count) {
      $("mailForwardConfirmed").checked = false;
      $("mailForwardLabel").textContent = "我已在 " + aliasService(owner(sourceId)) + " 将本组转发到 " + modal.destinations.get(targetId);
    }
    $("mailRoutePreview").innerHTML = note("正在核对本机收件关系…");
    try {
      const preview = await call("previewReceiveRoute", { sourceId, targetId });
      if (modal.sequence !== sequence) return;
      if (preview.sourceId !== sourceId || preview.targetId !== targetId) throw Error("收件关系已变化，请重新预览。");
      modal.preview = preview;
      checkRoutePreview(modal);
    } catch (e) {
      if (e !== stale && ui?.modal === modal && modal.sequence === sequence)
        $("mailRoutePreview").innerHTML = note(errorText(e), "warn", link("重新预览", "retryRoute"));
    }
  }
  function checkRoutePreview(modal) {
    const preview = modal.preview;
    if (!preview) return false;
    const { sourceId, previousId, targetId, previousCount, targetCount, count, token } = preview;
    const source = owner(sourceId), target = owner(targetId), previous = owner(previousId);
    // 用户核对的是对话框打开时的地址数和转发目标。定时创建或修改 IMAP 后须重新预览。
    const changed = ui.data.routeVersion !== modal.version || !source || !previous || !target ||
      count !== modal.count || previousId !== modal.previousId || receiptAddress(target) !== modal.destinations.get(targetId) ||
      groupTarget(source) !== previous || ui.groups.get(sourceId).owned !== count ||
      ui.groups.get(previousId).count !== previousCount || ui.groups.get(targetId).count !== targetCount;
    const reason = changed || !token ? "收件关系或地址已变化，请重新预览。" : preview.blocked || routeBlock(source, target);
    const button = $("mailRouteConfirm");
    const confirm = count && $("mailForwardConfirmed");
    if (confirm) {
      confirm.disabled = !!reason;
      if (reason) confirm.checked = false;
    }
    button.disabled = !!reason || (!!count && !confirm?.checked);
    button.textContent = (targetId === sourceId ? "确认转回" : "确认转移") + (count ? " " + count + " 个" : "");
    const beforeAfter = (m, n, delta) => pair(masterAddress(m, receiptAddress(m)), `${n} → ${n + delta} 个`);
    $("mailRoutePreview").innerHTML = reason ? note(reason, "warn", link("重新预览", "retryRoute"))
      : `<div class="details">${beforeAfter(previous, previousCount, -count)}${beforeAfter(target, targetCount, count)}</div>
        <p class="muted-t">${count ? "转移后自动整理目标邮箱的本地直收邮件，只将能唯一匹配本组地址的邮件重新归档。" :
          "本组已无隐私地址。转回只解除收件关联，历史邮件保持原位。"}</p>`;
    return !button.disabled;
  }
  async function applyRoute(modal) {
    if (modal?.kind !== "route" || !writable() || !checkRoutePreview(modal)) return;
    const { sourceId, targetId, preview: { token } } = modal;
    const requestId = crypto.randomUUID();
    modal.preview = null;
    $("mailRouteConfirm").disabled = true;
    let result;
    try {
      result = await call("applyReceiveRoute", { sourceId, targetId, token, requestId });
    } catch (e) {
      if (e === stale) return;
      // 写入可能已经提交。只按这一次的请求号核对，绝不自动重发。
      try {
        result = await call("receiveRouteStatus", { requestId });
      } catch (statusError) {
        if (statusError === stale) return;
        await refresh(true, true);
        if (ui?.modal !== modal) return;
        return present({ ...modal, kind: "routeCheck", busy: false, requestId }, "核对收件关系", "route",
          note(errorText(e), "warn") + note("未能确认本次结果。请核对当前收件关系和任务记录，再决定是否重新预览。"),
          btn("关闭", "close") + primary("查询本次结果", "checkRoute"));
      }
    }
    return routeResult(modal, result);
  }
  async function routeResult(modal, result) {
    const current = ui, { epoch } = ui;
    const { sourceId, targetId, cardId, previousId, count } = modal;
    const { id } = result;
    closeDialog();
    const valid = Number.isSafeInteger(id) && result.sourceId === sourceId && result.targetId === targetId &&
      result.state !== "SUPERSEDED" && (!result.currentTargetId || result.currentTargetId === targetId);
    if (valid && ui.tab === "masters") {
      for (const [key, entry] of ui.routeNotices) if (entry.sourceId === sourceId) dismissRoute(key);
      const timer = setTimeout(() => { if (ui === current) dismissRoute(id); }, 5000);
      ui.routeNotices.set(id, { sourceId, targetId, cardId, previousId, count, timer });
    }
    await refresh(true, true);
    if (current !== ui || epoch !== ui.epoch || ui.mask || ui.tab !== "masters") return;
    const source = owner(sourceId);
    if (!valid || !source || groupTarget(source)?.id !== targetId || (source.routeId && source.routeId !== id)) {
      dismissRoute(id);
      tip("请核对最新的主邮箱收件关系和任务记录。", true);
    }
  }
  async function routeTaskAction(routeId, resume) {
    const key = "resume:" + routeId;
    if (!Number.isSafeInteger(routeId) || ui.pending.has(key)) return;
    const task = ui.data.rearchiveTasks?.find(t => t.id === routeId);
    if (resume && (!writable() || task?.state !== "FAILED" || ui.routeTasks.get(task.sourceId) !== task)) return;
    const current = ui;
    current.pending.add(key);
    try {
      const result = await call(resume ? "resumeRearchive" : "receiveRouteStatus", { routeId });
      if (ui.modal?.kind === "routeRecord" && ui.modal.id === result.id) showRouteRecord(result);
    } finally {
      current.pending.delete(key);
      if (current === ui) await refresh(true, true);
    }
  }
  async function requestClose() {
    const modal = ui.modal;
    if (modal?.kind === "filters") {
      closeDialog();
      return applyAliasSearch();
    }
    if (modal?.draft) return returnToManage(modal.account, modal.draft);
    if (modal?.kind !== "verifyAccount") return closeDialog();
    if (!modal.jobId || modal.cancelling) return;
    modal.cancelling = true;
    try {
      await call("cancel", { jobId: modal.jobId });
      if (ui?.modal === modal && modal.jobId) closeDialog();
    } catch (e) {
      if (ui?.modal !== modal || !modal.jobId) return;
      modal.cancelling = false;
      throw e;
    }
  }
  function discardPreview(previewId) {
    if (!previewId) return;
    // A late file selection can finish after the whole mail panel was closed.
    window.__TAURI__.core.invoke("mail_command", { request: { action: "importCancel", previewId } }).catch(() => {});
  }
  function releaseJobDetail(jobId) {
    window.__TAURI__.core.invoke("mail_command", { request: { action: "releaseJobDetail", jobId } }).catch(() => {});
  }
  function releaseDialog(modal) {
    if (!modal) return;
    clearTimeout(modal.previewTimer);
    clearTimeout(modal.elapsedTimer);
    if (modal.pendingPull) {
      const request = { action: "cancelSync", requestId: modal.pendingPull };
      window.__TAURI__.core.invoke("mail_command", { request }).catch(() => {});
      dialog().removeAttribute("aria-busy");
    }
    if (modal.kind === "job" && modal.job?.totalAddresses > pageSize) releaseJobDetail(modal.id);
    if (modal.kind === "preview" && !modal.submitting) discardPreview(modal.result.previewId);
  }
  function closeDialog() {
    if (ui.modal?.kind === "verifyAccount" && ui.modal.jobId && !ui.modal.cancelling)
      call("cancel", { jobId: ui.modal.jobId }).catch(() => {});
    releaseDialog(ui.modal);
    ui.modal = null;
    if (dialog().open) dialog().close();
    dialog().replaceChildren();
  }
  function present(modal, title, icon, content, buttons, size = "medium", leading = "") {
    ui.masterDrag?.cancel();
    if (ui.mask && modal.kind !== "mask") return maskDialog();
    const host = dialog();
    const sameTaskView = ui.modal === modal && (modal.kind === "job" || modal.kind === "jobs");
    const scrollTop = sameTaskView && host.querySelector(".dialog-main")?.scrollTop;
    if (ui.modal !== modal) releaseDialog(ui.modal);
    else clearTimeout(modal.previewTimer);
    ui.modal = modal;
    host.className = "dialog " + size;
    host.innerHTML = `<div class="line dialog-top">${ico(icon, 20)}<h2 id="mailDialogTitle" class="grow">${esc(
      title
    )}</h2>${mini("x", "close", "关闭弹窗")}</div>
      <div class="dialog-main" tabindex="0">${content}</div>
      <div id="mailError" aria-live="polite"></div>
      <div class="dialog-foot">${leading ? `<div class="grow">${leading}</div>` : ""}${buttons}</div>`;
    if (!host.open) host.showModal();
    const focus =
      host.querySelector(
        ".dialog-main input:not([readonly],:disabled,[type=checkbox],[type=radio]),.dialog-main select"
      ) || host.querySelector(".dialog-foot button:not(:disabled)");
    focus?.focus({ preventScroll: true });
    if (scrollTop) host.querySelector(".dialog-main").scrollTop = scrollTop;
  }
  function maskDialog() {
    present(
      { kind: "mask" },
      "隐私打码已开启",
      "shield",
      "<p>查看邮件或操作邮箱资料需要显示完整邮箱。请在方便查看敏感信息时解除打码。</p>",
      cancel + primary("显示完整邮箱", "unmask"),
      "short"
    );
  }
  function mainOptions(accounts) {
    return accounts.map(m => [
      m.id,
      m.email + " · " + masterName(m) + (m.deletedAt ? " · 已移除" : enabled(m) ? "" : " · 已停用"),
    ]);
  }
  function filtersDialog() {
    const { service, status, match } = ui.filters;
    const source = ui.archive?.accountId ?? ui.filters.owner;
    const states = [["normal", "未移除"], ["ACTIVE", "已启用"], ["DISABLED", "已停用"]];
    if (!ui.archive) states.push(["removed", "已移除"]);
    const fields = ui.archive?.legacy ? "" :
      select(
        "邮箱服务",
        "mailService",
        [
          ["", "所有服务商"],
          ["QQ", "QQ（主邮箱本身）"],
          ["DUCK", "Duck"],
          ["ICLOUD", "iCloud"],
          ["NETEASE163", "网易 163（主邮箱本身）"],
        ],
        service
      ) +
      select("地址状态", "mailStatus", states, status) +
      select("GPT 账号", "mailMatch", [["", "全部地址"], ["linked", "已匹配账号"], ["other", "未匹配账号"]], match);
    present(
      { kind: "filters", source },
      "筛选隐私邮箱",
      "filter",
      select("收件主邮箱", "mailOwner", [["", "所有主邮箱"], ...mainOptions(ui.data.accounts)], source) +
        fields + (ui.archive ? '<div id="mailFilterScope" class="muted-t" role="status"></div>' : ""),
      cancel + primary("应用筛选", "applyFilters"),
      "short"
    );
    if (ui.archive) updateFilterScope();
  }
  function updateFilterScope() {
    const changed = $("mailOwner").value !== ui.modal.source;
    for (const id of ["mailService", "mailStatus", "mailMatch"]) {
      if ($(id)) $(id).disabled = changed;
    }
    $("mailFilterScope").textContent = changed
      ? "应用后退出本次归档，显示所选范围内的全部未移除地址。"
      : ui.archive.legacy ? "历史任务仅保留收件统计。" : "只筛选本次收到邮件的地址。";
  }
  function applyAddressFilters() {
    const id = $("mailOwner").value;
    if (ui.archive && id !== ui.modal.source) return navigate("inbox", { ...filterDefaults(), owner: id });
    if (ui.archive?.legacy) return closeDialog();
    const filters = {
      ...ui.filters,
      term: ui.aliasDraft ?? ui.filters.term,
      owner: ui.archive ? "" : id,
      service: $("mailService").value,
      status: $("mailStatus").value,
      match: $("mailMatch").value,
    };
    cancelAliasSearch();
    closeDialog();
    if (Object.keys(filters).every(key => filters[key] === ui.filters[key])) return;
    return setFilters(filters);
  }
  const credentials = {
    DUCK: { name: "QQ 邮箱 IMAP 授权码", example: "name@qq.com",
      help: "在 QQ 邮箱设置中开启 IMAP 服务，按提示生成授权码。", hint: "请使用 QQ 邮箱生成的授权码，勿填写 QQ 密码。" },
    ICLOUD: { name: "App 专用密码", example: "name@icloud.com",
      help: "在 Apple 账户的「登录和安全」中生成 App 专用密码。请使用实际收件邮箱对应的 Apple 账户。",
      hint: "请使用 Apple 账户生成的 App 专用密码，勿填写 Apple 账户密码。" },
    NETEASE163: { name: "网易 163 客户端授权码", example: "name@163.com",
      help: "在网易 163 网页邮箱的设置中开启 IMAP 服务，按提示生成客户端授权码。", hint: "请使用网易客户端授权码，勿填写网页登录密码。" },
  };
  function imapSecret(service, update = false) {
    const { name, help, hint } = credentials[service];
    return `<div class="field direct-secret">
        <label for="mailSecret">${update ? "新 " : ""}IMAP 授权码${service === "ICLOUD" ? "（App 专用密码）" : ""}</label>
        <details class="connection-options"><summary>如何获取？</summary><p class="muted-t">${help}</p></details>
        <input type="password" id="mailSecret" maxlength="8192" autocomplete="off" spellcheck="false" placeholder="请输入${name}">
        <span class="muted-t">${hint}</span>
      </div>`;
  }
  const needsLogin = m => m?.imapLoginState === "UNSET" || m?.imapLoginState === "REVIEW";
  const savedLogin = m => needsLogin(m) ? "" : (m.imapLogin || m.email).trim();
  function connectionOptions(m) {
    const fixed = netease(m);
    const pending = needsLogin(m);
    const settings = fixed
      ? `<div class="details">${pair("IMAP 登录名", m.email ? addr(m.email) : "主邮箱地址")}${pair("收件文件夹", "默认收件箱 INBOX")}</div>`
      : `<div class="fields">${field("IMAP 登录名", "mailLogin", pending ? "" : m.imapLogin,
        pending ? 'maxlength="320" placeholder="实际收件邮箱地址"' : 'maxlength="320" placeholder="默认使用主邮箱地址"')}
        ${field("收件文件夹", "mailFolder", m.folder || "INBOX", 'maxlength="255"')}</div>`;
    const hint = pending
      ? note((m.previousImapLogin ? "原登录名 " + m.previousImapLogin + " 仅供核对。" : "") +
          "请填写实际的 iCloud IMAP 登录邮箱并保存，再配置收件授权。", "warn")
      : m.id && !fixed ? note("更改收件设置后需重新授权并确认收件起点。更换实际邮箱请单独添加主邮箱。") : "";
    return `<details class="connection-options" id="mailAdvanced"${pending ? " open" : ""}><summary>高级收件设置</summary>
      ${settings}${hint}</details>`;
  }
  function newMainSettings(service, draft = {}) {
    const hint = service === "ICLOUD" ? "使用完整的 IMAP 登录邮箱直收。收件和 iCloud 登录分别授权。选择「稍后配置」可暂不填登录名。"
      : "自动添加主邮箱直收地址，创建 Duck 地址需另行授权。";
    return imapSecret(service) + `<div class="imap-options muted-t">${connectionOptions({ ...draft, service })}
      <span class="line">${ico("shield", 14)}IMAP · TLS · 993</span></div>` +
      note(hint + "仅手动收取首次验证后的新邮件。稍后配置不会保存授权码，验证前的邮件不会导入。");
  }
  function newMainDialog(provider = "DUCK", draft = {}) {
    present(
      { kind: "newMain", service: provider },
      "添加主邮箱",
      "letter",
      `<div class="stack"><div class="subhead">邮箱服务</div><div class="choices providers" role="radiogroup" aria-label="邮箱服务">
        ${Object.entries(providers).map(([value, [name, icon]]) => `<label class="choice">
              <input type="radio" name="mailProvider" value="${value}" ${value === provider ? "checked" : ""}>
              ${badge(icon)}<strong>${name}</strong></label>`).join("")}</div></div>
        <div class="fields">${field("主邮箱地址", "mailEmail", draft.email,
          `type="email" maxlength="254" placeholder="${credentials[provider].example}" required`)}
          ${field("显示名称（选填）", "mailLabel", draft.label, 'maxlength="100" placeholder="例如 工作邮箱"')}</div>
        <div class="stack" id="mailSettings">${newMainSettings(provider, draft)}</div>`,
      cancel + btn("验证并添加", "saveMain", "shield", "primary", true), "medium", link("稍后配置", "addLater")
    );
  }
  function secretButton() {
    if (ui.modal?.kind === "newMain" || ui.modal?.channel === "IMAP") {
      const button = dialog().querySelector(ui.modal.kind === "newMain" ? '[data-mail="saveMain"]' : '[data-mail="verify"]');
      if (button) button.disabled = !$("mailSecret").value.trim();
    }
  }
  function switchProvider(value) {
    const modal = ui.modal;
    if (modal?.kind !== "newMain" || modal.busy || !providers[value] || value === modal.service) return;
    const previous = !netease(modal) && value !== "NETEASE163"
      ? { imapLogin: $("mailLogin").value, folder: $("mailFolder").value } : {};
    modal.service = value;
    $("mailEmail").placeholder = credentials[value].example;
    $("mailError").replaceChildren();
    $("mailSecret").value = "";
    $("mailSettings").innerHTML = newMainSettings(value, previous);
    dialog().querySelector('[data-mail="saveMain"]').disabled = true;
  }
  function imapBlocked(m) {
    return !writable() || ui.mask || !enabled(m) || m.tlsEnabled === false || routeBusy(m);
  }
  const needsStart = m => m.imapStatus === "READY" && m.cursorState === "RANGE_CHANGED";
  const imapLabel = m => !m.imapStatus || m.imapStatus === "PENDING" ? "配置授权" : "更新授权";
  function manageDialog(m, draft) {
    if (!m) return;
    const blocked = !enabled(m);
    const imap = `<div class="line imap-actions">${btn(needsStart(m) ? "确认起点" : "测试连接", "testImap", "sync",
      "secondary compact", imapBlocked(m) || m.imapStatus !== "READY")}
      ${btn(imapLabel(m), "imap", "shield", "secondary compact", imapBlocked(m))}</div>`;
    const action = canLogin(m)
      ? cloudActions(m)
      : supports(m)
        ? btn(m.serviceStatus === "READY" ? "更新授权" : "前往授权", "authorize", "shield", "secondary compact", blocked)
        : btn("添加地址", "newAlias:" + m.id, "plus", "secondary compact", blocked);
    const info = m.tlsEnabled === false
      ? note("导入的配置未使用默认安全连接。保存后将使用 TLS 端口 993，并重置收件授权。", "warn")
      : blocked ? note("主邮箱已停用，启用并保存后可验证授权。", "warn")
      : imapBlocked(m) ? note("当前任务完成后可测试连接或更新授权。", "warn")
      : note("测试连接使用已保存的收件授权。新授权验证成功后立即生效，取消资料编辑不会撤销授权。");
    const direct = ui.aliases.get(m.id);
    const label = draft?.label ?? m.label;
    present(
      { kind: "manage", account: m },
      "管理主邮箱", "shield",
      `<div class="line">${badge(logo(m, true), true)}<div class="grow"><h3>${addr(m.email)}</h3>
        <p class="muted-t">${masterName(m)} 主邮箱</p></div>${toggle("启用邮箱", "mailActive", enabled(m))}</div>
       ${field("显示名称", "mailLabel", label, 'maxlength="100"')}
       ${connectionOptions(m)}
       <div class="details">
        <div class="pair imap-settings"><div class="grow"><div class="line"><strong>IMAP 收件</strong>${authPill(m, true)}</div>
          <div class="muted-t">${esc(m.folder || "INBOX")} · ${m.tlsEnabled === false ? "待启用 TLS" : "安全连接"} · 手动收取</div></div>${imap}</div>
        <details class="connection-options mail-receive-info"><summary>收件详情</summary>
          ${pair("收件起点", m.initializedAt ? fullDate(m.initializedAt) : "首次验证后记录")}
          ${pair("直收地址", direct?.directIssue || needsLogin(m) ? "待确认" : m.service === "ICLOUD" ? addr(m.imapLogin) : "主邮箱本身")}
          ${pair("GPT 账号", direct && matched(direct) ? pill("已匹配账号", "good") : "未匹配")}
        </details>
        <div class="pair"><div class="grow"><div class="line"><strong>${canLogin(m) ? "iCloud 登录" : aliasService(m) + " 别名服务"}</strong>${authPill(m)}</div>
          <div class="muted-t">${canLogin(m) ? "用于管理隐私地址，拉取需手动操作" : supports(m) ? "用于创建和管理隐私地址" : "本机登记已有隐私地址"}</div></div>${action}</div>
       </div>${info}`,
      cancel + primary("保存", "saveMain"), "medium",
      link("移除主邮箱", netease(m) ? "remove163" : "bulk:" + m.id)
    );
    if (draft) {
      $("mailAdvanced").open = draft.advanced;
      const body = dialog().querySelector(".dialog-main");
      if (body) body.scrollTop = draft.scroll;
    }
  }
  function imapDraft(m) {
    if (ui.modal?.kind !== "manage") return;
    if (ui.modal.conflict) throw Error("资料已变化，请重新打开管理窗口。");
    const { folder, imapLogin } = connectionFields(m, m.email);
    if (state() !== m.state || folder !== (m.folder || "INBOX") || imapLogin !== savedLogin(m))
      throw Error("请先保存或撤销登录名、文件夹或启用状态的修改，再操作收件授权。");
    return { label: $("mailLabel").value, advanced: $("mailAdvanced").open, scroll: dialog().querySelector(".dialog-main")?.scrollTop || 0 };
  }
  function authDialog(m, channel) {
    if (!m) return;
    if (channel === "SERVICE" && m.service === "ICLOUD") return cloudLogin(m);
    const imap = channel === "IMAP";
    if (imap && imapBlocked(m)) throw Error("请在主窗口启用安全收件，并等待当前任务完成。");
    if (imap && needsLogin(m)) {
      if (ui.modal?.kind !== "manage") return manageDialog(m);
      $("mailAdvanced").open = true;
      $("mailLogin").focus?.();
      throw Error("请填写实际的 iCloud IMAP 登录邮箱并保存，再配置收件授权。");
    }
    const draft = imap ? imapDraft(m) : undefined;
    const update = imap && imapLabel(m) === "更新授权";
    present(
      { kind: "auth", account: m, channel, draft },
      imap ? (update ? "更新收件授权" : "配置收件授权") : "配置 Duck 别名授权", "shield",
      `<div class="line">${badge(logo(m, true), true)}<div class="grow"><h3>${addr(imap ? savedLogin(m) : m.email)}</h3>
        <p class="muted-t">${masterName(m)} · ${imap ? "IMAP · TLS · " + esc(m.folder || "INBOX") : "Duck 隐私地址"}</p></div></div>` +
        (imap ? imapSecret(m.service, update) + note(update
          ? "验证成功后立即更新授权。相同收件范围保留收件进度和本地邮件，验证失败保留原授权。"
          : "首次验证仅记录收件起点，不导入历史邮件。收件授权与隐私服务相互独立。")
          : field("Duck 授权令牌", "mailSecret", "", 'type="password" placeholder="输入授权凭据"') +
          note("请核对服务商的转发目标与当前收件邮箱一致。") +
          `<div class="notice-bottom">${ico("shield", 15)}保存时不会创建地址。令牌有效性在实际创建时验证。</div>`),
      cancel + primary(imap ? (update ? "验证并更新" : "验证并保存") : "保存授权", "verify", imap)
    );
  }
  function returnToManage(m, draft, message, failed = false) {
    const current = owner(m.id);
    if (!current || current.deletedAt) {
      closeDialog();
      return tip("主邮箱已变化，请刷新后核对。", true);
    }
    const conflict = current.revision !== m.revision;
    manageDialog(current, draft);
    if (conflict) {
      // 不用刚读到的版本号无条件覆盖其他窗口的编辑。
      ui.modal.conflict = true;
      dialog().querySelector('[data-mail="saveMain"]').disabled = true;
      $("mailError").innerHTML = note("主邮箱资料已变化，已保留草稿。请核对后重新打开管理窗口。", "warn");
    } else if (message) $("mailError").innerHTML = note(message, failed ? "bad" : "good");
  }
  function openImap(m) {
    if (!m) return;
    if (!needsStart(m)) return authDialog(m, "IMAP");
    // 核对期间允许离开，迟到的结果只能更新卡片，不能重开确认窗口。
    present({ kind: "rangeCheck", account: m }, "核对收件起点", "shield",
      note("使用已保存的收件授权核对当前文件夹。确认前不会更改收件起点。"),
      btn("关闭", "close"), "short");
    $("mailError").innerHTML = note("正在核对收件起点…");
    return verify(true);
  }
  async function verify(test = false) {
    const modal = ui.modal;
    const m = modal.account;
    const channel = test ? "IMAP" : modal.channel;
    const imap = channel === "IMAP";
    if (imap && (imapBlocked(m) || (test && m.imapStatus !== "READY"))) throw Error("当前无法验证收件授权，请核对邮箱状态。");
    const draft = test ? imapDraft(m) : modal.draft;
    const input = test ? null : $("mailSecret");
    if (!test && !input.value.trim()) throw Error("请先填写授权凭据。");
    // 测试只引用本机已存凭据。更换授权不允许空值退回到测试模式。
    const pending = call("authorize", { accountId: m.id, channel,
      ...(imap ? { operation: test ? "test" : "update", revision: m.revision } : {}),
      ...(input ? { secret: input.value.trim() } : {}) });
    if (input) input.value = "";
    let result;
    try {
      result = await pending;
    } catch (e) {
      if (e === stale) return;
      await refresh(false, true);
      if (ui?.modal !== modal) return;
      if (test && draft) return returnToManage(m, draft, errorText(e), true);
      throw e;
    }
    await refresh(false, true);
    if (ui?.modal !== modal) return;
    const saved = { ...m, revision: result.revision ?? m.revision };
    if (!imap) {
      manageDialog(owner(m.id));
      $("mailError").innerHTML = note(result.message || "别名服务已配置。", "good");
      return;
    }
    if (result.needsReset) return rangeDialog(saved, result, draft, !test);
    const message = test ? "测试连接成功。" : "收件授权已生效。";
    if (draft) return returnToManage(saved, draft, message + (result.message || ""));
    if (test) {
      closeDialog();
      return tip(message);
    }
    verifiedAccount(owner(m.id) || saved, false, result);
  }
  function rangeDialog(m, result, draft, updated = false) {
    present(
      { kind: "range", account: m, draft, updated, uidValidity: result.uidValidity, nextUid: result.nextUid },
      "确认新的收件起点", "warn",
      `<p>${updated ? "授权已更新，收件起点待确认。" : "收件编号或范围已变化。"}确认前暂停收件，现有本地邮件将保留。</p>
        <div class="details">${pair("主邮箱", masterAddress(m))}${pair("文件夹", esc(m.folder))}
          ${pair("新起点", "UID " + esc(result.nextUid))}</div>` +
        note("确认后，下次手动收取只检查新起点之后的邮件。此前未保存的来信需在原邮箱查看。", "warn"),
      btn("暂不修改", "close", "", "ghost") + primary("确认新起点", "resetCursor")
    );
  }
  function bulkDialog(id, page, previous) {
    const rows = previous?.rows || ui.data.accounts;
    const index = id ? rows.findIndex(m => m.id === id) : -1;
    const selection = previous?.selection || new Set(index >= 0 && !rows[index].deletedAt ? [id] : []);
    page ??= Math.max(0, Math.floor(index / pageSize));
    present(
      { kind: "bulk", rows, selection },
      "批量管理主邮箱",
      "layers",
      `<div class="line spread">${check(
        rows.length > pageSize ? "全选本页主邮箱" : "全选当前主邮箱",
        "mailSelectAll",
        false,
        writable() ? "" : "disabled"
      )}
        ${pager("bulkPage", page, rows.length)}<span class="muted-t" id="mailSelectionCount"></span></div>` +
        table(
          ["主邮箱", "管理地址 / 收件地址", "本机状态", "操作"],
          pageItems(rows, page).map((m, i) => {
            const count = ui.aliasCounts.get(m.id) || 0;
            return [
              m.deletedAt
                ? masterAddress(m)
                : check(
                    masterAddress(m),
                    "mailBulk" + i,
                    selection.has(m.id),
                    `data-bulk="${esc(m.id)}" ${writable() ? "" : "disabled"}`
                  ),
              count + " / " + ui.groups.get(m.id).count + " 个",
              m.deletedAt ? pill("已移除") : enabled(m) ? pill("已启用", "good") : pill("已停用"),
              m.deletedAt
                ? link("恢复", "restoreMain:" + (page * pageSize + i), "", !writable())
                : count
                  ? link("查看地址", "of:" + m.id)
                  : "—",
            ];
          })
        ) +
        note("有独立隐私地址的主邮箱无法移除。直收地址随主邮箱移除或恢复，直收邮件仍可查看。"),
      btn("启用", "bulk:enable") +
        btn("停用", "bulk:disable") +
        btn("从本机移除", "bulk:remove", "", "secondary remove"),
      "large",
      link("取消", "close")
    );
    updateBulk();
  }
  function updateBulk(all) {
    const boxes = Array.from(dialog().querySelectorAll("[data-bulk]"));
    if (all !== undefined) for (const b of boxes) b.checked = all;
    const { selection } = ui.modal;
    for (const b of boxes) {
      if (b.checked) selection.add(b.dataset.bulk);
      else selection.delete(b.dataset.bulk);
    }
    const n = boxes.filter(b => b.checked).length;
    $("mailSelectAll").checked = !!n && n === boxes.length;
    $("mailSelectAll").indeterminate = n > 0 && n < boxes.length;
    $("mailSelectAll").disabled = !writable() || !boxes.length;
    $("mailSelectionCount").textContent = `已选 ${selection.size} 个主邮箱`;
    $("mailError").innerHTML = selection.size > 500 ? note("每批最多处理 500 个主邮箱。", "warn") : "";
    for (const b of dialog().querySelectorAll('[data-mail^="bulk:"]'))
      b.disabled = !selection.size || selection.size > 500 || !writable();
  }
  async function changeAddresses(rows, operation, bulk = false) {
    const { results } = await call("change", { items: rows.map(reference), operation });
    if (bulk) {
      present(
        { kind: "results" },
        "批量操作结果",
        "layers",
        table(
          ["主邮箱", "处理结果", "状态"],
          results.map(r => [
            masterAddress(owner(r.id)),
            esc(r.message),
            r.state === "OK" ? pill("成功", "good") : r.state === "UNCHANGED" ? pill("未变化") : pill("失败", "warn"),
          ])
        ),
        done
      );
    } else {
      if (results[0]?.state === "FAILED") throw Error(results[0].message);
      closeDialog();
      tip(results[0]?.message || "本机状态已更新。");
      ui.aliasPicked.clear();
      if (!ui.archive) {
        if (operation === "restore" || operation === "enable") ui.filters = filterDefaults();
        if (operation === "remove") ui.filters = { ...filterDefaults(), status: "removed" };
      }
    }
    await refresh();
  }
  function bulkConfirm(rows = ui.modal.rows.filter(m => ui.modal.selection.has(m.id))) {
    if (!rows.length) throw Error("请勾选要操作的主邮箱。");
    present(
      { kind: "removeMain", rows },
      "从本机移除主邮箱？",
      "warn",
      `<div class="details">${rows.map((m, i) => pair("主邮箱 " + (i + 1), masterAddress(m))).join("")}</div>` +
        note(
          (rows.some(m => isDirect(ui.aliases.get(m.id))) ? "直收地址会随主邮箱一同移除。" : "") +
            "仍有独立隐私地址的主邮箱将跳过。" +
            "移除后将停止收件，历史邮件保留在本机，可在批量管理中恢复。",
          "warn"
        ),
      cancel + btn("确认移除", "removeMain", "", "danger remove"),
      "short"
    );
  }

  function validEmail(id) {
    const input = $(id);
    if (!input.value.trim() || !input.checkValidity()) throw Error("请填写有效的邮箱地址。");
    return input.value.trim();
  }
  function quantity(id) {
    const n = $(id).valueAsNumber;
    if (!Number.isInteger(n) || n < 1 || n > 100) throw Error("数量应为 1 至 100 的整数。");
    return n;
  }
  const state = () => ($("mailActive").checked ? "ACTIVE" : "DISABLED");
  function verifiedAccount(m, added, result) {
    present(
      { kind: "baseline", account: m },
      added ? "已添加主邮箱" : "收件授权已生效", "ok",
      `<div class="line">${badge(logo(m, true), true)}<div class="grow"><h3>${addr(savedLogin(m))}</h3>
        <span class="muted-t">${masterName(m)} · IMAP 收件</span></div>${pill("连接正常", "good")}</div>
        <div class="details">${pair("收件起点", fullDate(result.initializedAt || m.initializedAt))}
          ${pair("收件范围", esc(m.folder || "INBOX"))}${pair("本次下载", "0 封")}</div>` +
        note(added ? "已记录收件起点。可手动收取之后送达的新邮件。" : result.message || "已有本地邮件会保留。", "good"),
      btn("完成", "close", "", "ghost") + primary("查看隐私邮箱", "of:" + m.id), "short"
    );
  }
  function verificationSteps(stage) {
    const index = ["CONNECT", "AUTH", "INBOX", "SAVE"].indexOf(stage);
    return ["加密连接", "收件授权", "核对收件起点", "保存主邮箱"].map((title, i) =>
      pair(title, i < index ? pill(["已连接", "已验证", "已核对"][i], "good")
        : i === index ? pill(["正在连接", "正在验证", "正在读取", "正在保存"][i], "info-b") : pill("等待中"))
    ).join("");
  }
  function connectionFields(m, email, later = false) {
    if (netease(m)) return { folder: "INBOX", imapLogin: email };
    // 稍后配置或只改显示名称时，空值不能重新占用另一张主卡的收件地址。
    const fallback = needsLogin(m) || (later && m.service === "ICLOUD") ? "" : email;
    return { folder: $("mailFolder").value.trim() || "INBOX", imapLogin: $("mailLogin").value.trim() || fallback };
  }
  async function addMain(later) {
    const { service } = ui.modal;
    const email = addressKey(validEmail("mailEmail"));
    if (!email || (netease(ui.modal) && !email.endsWith("@163.com")))
      throw Error(netease(ui.modal) ? "请填写以 @163.com 结尾的完整邮箱地址。" : "请填写有效的邮箱地址。");
    const same = row => row.email?.trim().toLowerCase() === email;
    const duplicate = ui.data.accounts.find(m => m.service === service && same(m));
    if (duplicate) {
      const removed = duplicate.deletedAt;
      $("mailError").innerHTML = note(`${masterName(duplicate)} 主邮箱已存在。` +
        (removed ? "请先在批量管理中恢复。" : ""), "warn",
        link(removed ? "批量管理" : "管理已有邮箱", (removed ? "bulk:" : "manage:") + duplicate.id));
      return;
    }
    // 直收入口复用主邮箱 ID，不能被当成普通子地址再次拦截。
    const alias = ui.data.aliases.find(a => !isDirect(a) && same(a));
    if (alias) throw Error(alias.deletedAt ? "该地址属于已移除的隐私地址，不能直接添加为主邮箱。" : "该地址已用作隐私地址。");
    const fields = connectionFields(ui.modal, email, later);
    if (service === "ICLOUD" && (fields.imapLogin || !later)) {
      const login = addressKey(fields.imapLogin);
      if (!login) throw Error("请填写完整的 iCloud IMAP 登录邮箱。");
      if (login === email && ui.data.accounts.some(same)) {
        $("mailAdvanced").open = true;
        throw Error("该地址已用于其他主邮箱。请填写实际的 iCloud IMAP 登录邮箱，或留空并选择「稍后配置」。");
      }
    }
    const args = { email, label: $("mailLabel").value.trim(), service, ...fields };
    const input = $("mailSecret");
    if (later) {
      input.value = "";
      await call("addAccount", { ...args, mode: "later" });
      closeDialog();
      ui.tab = "masters";
      resetMasterSearch();
      const current = ui;
      await refresh(false, true);
      if (current === ui) tip("主邮箱已添加，收件授权待配置。首次验证前的邮件不会导入。");
      return;
    }
    if (!input.value.trim()) throw Error("请填写" + credentials[service].name + "。");
    // 验证使用的默认登录名不能写回输入框，否则失败后选择「稍后配置」会占用直收地址。
    const draftLogin = $("mailLogin")?.value;
    const secret = input.value.trim();
    input.value = "";
    const requestId = crypto.randomUUID();
    const modal = { kind: "verifyAccount", jobId: "verifyAccount:" + requestId };
    present(modal, "验证" + providers[service][0] + "收件授权", "shield",
      `<div class="verify-progress">${ico("sync", 24)}<h3>正在验证连接</h3><span>${addr(args.imapLogin)}</span></div>
        <div class="details" id="mailSteps" aria-live="polite">${verificationSteps("CONNECT")}</div>` +
        note("验证完成前不会保存邮箱，也不会下载邮件。"), btn("取消验证", "close"), "short");
    dialog().removeAttribute("aria-busy");
    let result;
    try {
      result = await call("addAccount", { ...args, mode: "verify", requestId, secret });
    } catch (e) {
      if (ui?.modal !== modal) return;
      modal.jobId = null;
      if (modal.cancelling && errorText(e).includes("已取消验证")) return closeDialog();
      newMainDialog(service, { ...args, imapLogin: draftLogin });
      throw e;
    }
    modal.jobId = null;
    ui.tab = "masters";
    resetMasterSearch();
    await refresh(false, true);
    if (ui?.modal !== modal) return;
    const created = owner(result.id);
    if (!created) {
      closeDialog();
      return tip("主邮箱已添加，请刷新邮箱列表。");
    }
    verifiedAccount(created, true, result);
  }
  async function saveMain() {
    if (ui.modal.kind === "newMain") return addMain(false);
    const m = ui.modal.account;
    if (ui.modal.conflict) throw Error("资料已变化，请重新打开管理窗口。");
    await call("saveAccount", { ...reference(m), state: state(), email: m.email,
      label: $("mailLabel").value.trim(), service: m.service, ...connectionFields(m, m.email) });
    closeDialog();
    const current = ui;
    await refresh(false);
    if (current === ui && !ui.modal) tip("已更新主邮箱资料。");
  }
  function aliasDialog(id) {
    const accounts = ui.data.accounts.filter(enabled);
    if (!accounts.length)
      return present(
        { kind: "noAccount" },
        "请先启用主邮箱",
        "letter",
        "<p>启用或恢复 QQ、网易 163 或 iCloud 主邮箱后即可添加隐私地址。</p>",
        cancel + primary("管理主邮箱", "masters"),
        "short"
      );
    const m = accounts.find(a => a.id === (id || selected()?.accountId || ui.filters.owner)) || accounts[0];
    present(
      { kind: "newAlias", requestId: crypto.randomUUID(), existing: false },
      "新增隐私邮箱",
      "at",
      select("主邮箱与服务商", "mailOwner", mainOptions(accounts), m.id) +
        `<div class="tabs alias-modes" role="group" aria-label="新增方式">
          <button type="button" data-mail="aliasMode:create" aria-pressed="true">${ico("plus")}创建新地址</button>
          <button type="button" data-mail="aliasMode:existing" aria-pressed="false">${ico("letter")}添加已有地址</button>
        </div>
        <div id="mailExisting" hidden>${field("已有隐私邮箱地址", "mailEmail", "", 'type="email" required maxlength="254"')}</div>
        <div class="fields">${field("用途标签", "mailLabel", "", 'maxlength="30" placeholder="可选"')}
          <div id="mailAmount">${field("创建数量", "mailCountInput", 1, 'type="number" min="1" max="100" step="1" required')}</div></div>
        <div class="details">${pair("地址服务", '<span id="mailBatchName"></span>')}
          ${pair("收件邮箱", '<span id="mailTarget"></span>')}</div>
        <div id="mailCreateNote"></div>`,
      cancel + primary("创建 1 个", "create")
    );
    updateAliasForm();
  }
  function updateAliasForm() {
    const m = owner($("mailOwner").value);
    const { existing } = ui.modal;
    const amount = $("mailCountInput").valueAsNumber;
    const valid = Number.isInteger(amount) && amount >= 1 && amount <= 100;
    for (const b of dialog().querySelectorAll("[data-mail^='aliasMode:']"))
      b.setAttribute("aria-pressed", String(existing === (b.dataset.mail === "aliasMode:existing")));
    const action = dialog().querySelector('[data-mail="create"]');
    action.textContent = existing ? "添加到本机" : valid ? `创建 ${amount} 个` : "创建";
    action.disabled = !enabled(m) || (!existing && (!readyToCreate(m) || !valid));
    $("mailAmount").hidden = existing;
    $("mailExisting").hidden = !existing;
    $("mailTarget").textContent = m ? receiptAddress(groupTarget(m)) : "主邮箱不可用";
    if (!m) return;
    const cloud = m.service === "ICLOUD";
    $("mailEmail").placeholder = `输入已有的 ${aliasService(m)} 隐私地址`;
    $("mailBatchName").textContent = aliasService(m) + (existing ? " · 本机登记" : cloud ? " · 隐藏邮件地址" : " · @duck.com");
    let info;
    if (existing) info = note("仅在本机登记，请确认已有地址已转发至上方收件邮箱。");
    else if (!supports(m)) info = note("当前版本不支持在线创建，可添加已有地址。", "warn");
    else if (!readyToCreate(m)) info = cloud
      ? note("请先登录 iCloud，再创建隐私地址。", "warn", link(cloudLoginLabel(m), "cloudLogin:" + m.id))
      : note(`请先配置此 ${masterName(m)} 邮箱管理的 Duck 账户。`, "warn", link("前往授权", "service:" + m.id));
    else if (!valid) info = note("创建数量应为 1 至 100 的整数。", "warn");
    else info = note((cloud ? "使用已登录的 iCloud+ 账户创建，转发目标沿用 Apple 账户设置。"
      : "使用此主邮箱管理的 Duck 账户创建。") + "创建后不会自动收件。");
    if (m.receiveAccountId && m.receiveAccountId !== m.id)
      info += note("新增地址沿用本组收件关系，请确认官方转发目标与上方收件邮箱一致。");
    $("mailCreateNote").innerHTML = info + (cloud ? "" :
      `<p class="muted-t alias-hint">${ico("shield", 14)}${masterName(m)} 主地址已自动加入直收列表，无需重复添加。</p>`);
  }
  async function createAlias() {
    const m = owner($("mailOwner").value);
    if (!enabled(m)) throw Error("请先启用主邮箱。");
    const accountId = m.id,
      label = $("mailLabel").value.trim();
    if (ui.modal.existing) {
      const email = validEmail("mailEmail");
      const key = addressKey(email);
      const duplicate = key && ui.data.aliases.find(a => addressKey(a.email) === key);
      if (isDirect(duplicate)) throw Error("该主邮箱已有直收地址，无需重复添加。");
      if (duplicate?.deletedAt) throw Error("此地址已移除，请到「已移除」中恢复原记录。");
      if (duplicate) throw Error("该隐私邮箱已存在，请勿重复添加。");
      const { id } = await call("saveAlias", { accountId, label, email });
      closeDialog();
      leaveArchive();
      cancelAliasSearch();
      ui.aliasPicked.clear();
      ui.filters = filterDefaults();
      ui.tab = "inbox";
      choose(id);
      ui.detail = true;
      await refresh();
      if (ui && selected()?.id === id) tip("已添加到本机，不会自动收件。");
      return;
    }
    if (!readyToCreate(m)) throw Error(m.service === "ICLOUD" ? "请先登录 iCloud。" : "请先配置 Duck 别名服务。");
    const { jobId } = await call("create", {
      accountId,
      label,
      count: quantity("mailCountInput"),
      requestId: ui.modal.requestId,
    });
    await jobDialog(jobId);
    await refresh(false);
  }
  function editAliasDialog(a) {
    if (!canChangeAlias(a) || a.deletedAt) return;
    present(
      { kind: "editAlias", alias: a },
      "编辑隐私邮箱",
      "edit",
      field("隐私邮箱地址", "mailEmail", a.email, "readonly") +
        field("所属主邮箱", "mailParent", receiptAddress(owner(a.accountId)), "readonly") +
        (receivingId(a) !== a.accountId ? field("收件主邮箱", "mailReceiver", receiptAddress(receiver(a)), "readonly") : "") +
        field("用途标签", "mailLabel", a.label, 'maxlength="100"') +
        `<div class="line spread check-line"><div class="grow"><h3>允许手动收件</h3><p class="muted-t">停用后保留本机历史邮件</p></div>
        ${toggle(enabled(a) ? "已启用" : "已停用", "mailActive", enabled(a))}</div>`,
      cancel + primary("保存", "saveAlias", !enabled(owner(a.accountId))),
      "medium",
      btn("从本机移除", "removeAlias", "", "secondary remove compact")
    );
  }
  // 预览以完整地址为单位，独立于右侧邮件的筛选条件、页码和已选邮件。
  async function confirmAliases(candidates, restore) {
    const rows = candidates.filter(a => canChangeAlias(a) && !!a.deletedAt === restore);
    if (!rows.length) return;
    const title = (restore ? "仅恢复 " : "移除 ") + rows.length + " 个隐私地址？";
    let items = rows.map(reference);
    let messages = 0, withAttachments = 0;
    if (!restore) {
      present({ kind: "aliasPreview" }, title, "trash", note("正在核对本机邮件和附件…"), cancel);
      dialog().removeAttribute("aria-busy");
      const preview = await call("aliasRemovalPreview", { items });
      if (preview.items?.length !== rows.length || !preview.items.every((item, i) =>
        item.id === rows[i].id && item.revision === rows[i].revision && typeof item.stamp === "string" && item.stamp &&
        Number.isSafeInteger(item.messages) && item.messages >= 0 && Number.isSafeInteger(item.withAttachments) &&
        item.withAttachments >= 0 && item.withAttachments <= item.messages))
        throw Error("无法核对所选地址的邮件，请刷新后重新选择。");
      items = preview.items;
      for (const item of items) {
        messages += item.messages;
        withAttachments += item.withAttachments;
      }
    }
    const linked = rows.filter(matched).length;
    const targets = rows.map((a, i) => {
      const info = [a.label, owner(a.accountId)?.email, !restore && matched(a) ? "已匹配 GPT 账号" : ""];
      return `<div class="line deletion-row"><div class="grow"><strong>${addr(a.email)}</strong>
        <div class="muted-t">${esc(info.filter(Boolean).join(" · "))}</div></div>
        ${restore ? "" : `<strong>${items[i].messages} 封</strong>`}</div>`;
    }).join("");
    const warning = restore
      ? note("只恢复地址和原启停状态。已删除的邮件、图片和附件无法找回。恢复后不会自动收件，也不保证补收移除期间的邮件。")
      : `<div class="line deletion-warn">${ico("warn", 17)}<div>
          <b>将永久删除 ${messages} 封本地邮件，其中 ${withAttachments} 封含附件。</b><br>
          这些地址的全部本地邮件、正文、内嵌图片和附件都将删除，恢复地址也无法找回。</div></div>`;
    const impact = restore
      ? "恢复后会按地址重新匹配 GPT 账号。请确认服务商的转发设置。"
      : `已匹配 ${linked} 个 GPT 账号。服务器原信、已另存的文件和 GPT 账号不受影响。仅停止本机收件，服务商转发设置不变。` +
        (rows.some(a => a.service === "ICLOUD") ? "iCloud 拉取会跳过已移除的地址。" : "");
    present({ kind: "confirmAliases", rows, items, restore, messages }, title, restore ? "history" : "trash",
      warning + `<div class="mail-deletion-list" tabindex="0">${targets}</div>` + note(impact),
      cancel + (restore ? primary("仅恢复地址", "confirmRestore") :
        btn(messages ? "移除并永久删除邮件" : "移除地址", "confirmRemove", "trash", "secondary danger-submit")),
      restore ? "medium" : "medium delete-mail");
  }
  async function applyAliasChange(modal, restore) {
    if (modal?.kind !== "confirmAliases" || modal.restore !== restore || !writable() || ui.mask) return;
    const { rows, items, messages } = modal;
    let results;
    try {
      ({ results } = await call(restore ? "change" : "removeAliases", restore ? { items, operation: "restore" } : { items }));
    } catch (e) {
      if (e === stale) return;
      // 写入结果不明时丢弃这次预览，不自动重试。
      closeDialog();
      ui.aliasPicked.clear();
      updateAliasSelection();
      tip(errorText(e), true);
      return refresh();
    }
    ui.aliasPicked.clear();
    updateAliasSelection();
    const changed = results.filter(r => r.state === "OK");
    if (changed.length) ui.snapshotVersion++;
    if (changed.some(r => r.id === ui.selected)) {
      if (!ui.archive) ui.nextAliasIndex = ui.visible.findIndex(a => a.id === ui.selected);
      choose();
      ui.detail = false;
      ui.countVersion++;
      // 快照返回前先卸载旧正文、图片以及附件操作。
      render();
    }
    if (changed.length === rows.length) {
      closeDialog();
      tip(restore ? `已恢复 ${changed.length} 个地址，已删除的邮件不会恢复。`
        : `已移除 ${changed.length} 个地址，永久删除 ${messages} 封本地邮件。`);
    } else {
      const byId = new Map(results.map(r => [r.id, r]));
      present({ kind: "results" }, restore ? "地址恢复结果" : "地址移除结果", "layers",
        note("请核对处理结果。如需重试，请重新选择未完成的地址。", "warn") +
        table(["隐私地址", "处理结果", "状态"], rows.map(a => {
          const result = byId.get(a.id);
          return [addr(a.email), esc(result?.message || (result ? "—" : "结果未知，请刷新核对。")),
            result?.state === "OK" ? pill("成功", "good") :
              result?.state === "UNCHANGED" ? pill("未变化") : pill("失败", "warn")];
        })), done);
    }
    await refresh();
  }
  async function saveAlias() {
    const a = ui.modal.alias;
    if (!canChangeAlias(a) || a.deletedAt) return;
    await call("saveAlias", {
      ...reference(a),
      email: a.email,
      accountId: a.accountId,
      label: $("mailLabel").value.trim(),
      state: state(),
    });
    closeDialog();
    tip("已更新本机隐私地址。");
    await refresh();
  }

  // 预览只保留后端分配的预览标识与差异，文件选择、校验和写入均由原生命令执行。
  function importDialog() {
    present(
      { kind: "import" },
      "导入旧邮箱",
      "upload",
      `<div class="file">${badge(
        "folder"
      )}<div class="grow"><h3>选择旧邮箱资料包</h3><span class="muted-t">本机 JSON 文件 · 版本 1</span></div></div>
       <div class="details">${pair("保留资料", "主邮箱、隐私地址、标签与状态")}${pair(
         "不导入",
         "旧邮件、附件、授权信息及任务"
       )}</div>` + note("先预览差异，确认后才写入本机。新增主邮箱需要重新授权。"),
      cancel + primary("选择文件并预览", "preview")
    );
  }
  function cloudSteps(step) {
    return `<div class="cloud-steps" aria-label="第 ${step} 步，共 3 步">${["读取清单", "核对地址", "保存结果"]
      .map((text, i) => `<span class="${i + 1 === step ? "current" : i < step ? "past" : ""}"><i>${
        i + 1 < step ? ico("ok", 19) : i + 1
      }</i>${text}</span>`).join("<hr>")}</div>`;
  }
  function cloudTarget(m) {
    const login = m.appleLogin || m.email;
    return `<div class="line cloud-target">${badge("cloud", true)}<div class="grow">
      <div class="muted-t">${login === m.email ? "Apple 账户 · 目标主邮箱" : "Apple 账户"}</div>
      <h3>${addr(login)}</h3>${login !== m.email ? `<div class="muted-t">保存到 ${addr(m.email)}</div>` : ""}
      </div>${authPill(m)}</div>`;
  }
  const cloudLoginLabel = m => m.serviceStatus === "REAUTH" ? "重新登录" :
    m.serviceStatus === "READY" ? "更新登录" : "登录 iCloud";
  function cloudActions(m) {
    const ready = serviceReady(m);
    const blocked = !enabled(m) || !writable();
    return `<div class="line cloud-actions">${
      btn(cloudLoginLabel(m), "cloudLogin:" + m.id, "shield", ready ? "secondary compact" : "primary compact", blocked)
    }${btn("拉取隐私邮箱", "sync:" + m.id, "pull", "primary compact", blocked || !ready || !canPull(m))}</div>`;
  }
  function setCloudPasswordVisible(visible) {
    const input = $("mailApplePassword"), button = $("mailAppleReveal");
    input.type = visible ? "text" : "password";
    button.innerHTML = ico(visible ? "hide" : "eye");
    button.setAttribute("aria-label", button.title = visible ? "隐藏密码" : "查看密码");
  }
  function hideCloudPassword() {
    if (ui?.modal?.kind === "cloudLogin" && $("mailApplePassword").type === "text")
      setCloudPasswordVisible(false);
  }
  function cloudLogin(m) {
    if (!canLogin(m) || !enabled(m) || !writable()) return;
    // 仅从同一账户的验证码页返回时恢复本次选择，关闭弹窗后不再沿用。
    const previous = ui.modal;
    const options = previous?.kind === "cloudVerify" && previous.account.id === m.id ? previous.loginOptions : null;
    const cn = options?.china ?? (m.region === "CN" || m.region === "CHINA");
    const region = (value, title, host, checked) =>
      `<label><input type="radio" name="cloudRegion" id="mailCloud${value}" ${checked ? "checked" : ""}>
        <span>${title}<small>${host}</small></span></label>`;
    present({ kind: "cloudLogin", account: m }, m.serviceStatus === "READY" ? "更新 iCloud 登录" :
      m.serviceStatus === "REAUTH" ? "重新登录 iCloud" : "登录 iCloud", "cloud",
      cloudTarget(m) +
      `<div>账户地区<div class="cloud-regions">${region("Global","国际","icloud.com",!cn)}${region("China","中国大陆","icloud.com.cn",cn)}</div></div>` +
      `<div class="cloud-password">
        <div class="field"><label for="mailApplePassword">Apple 账户密码</label>
          <div class="cloud-password-input">
            <input id="mailApplePassword" type="password" autocomplete="off" spellcheck="false" maxlength="1024" placeholder="请输入 Apple 账户密码">
            <button type="button" id="mailAppleReveal" class="icon-btn" data-mail="toggleApplePassword"
              aria-controls="mailApplePassword" aria-label="查看密码" title="查看密码">${ico("eye")}</button>
          </div>
        </div>` +
      check('<span id="mailCloudKeepLabel">保持登录状态</span><small id="mailCloudKeepHelp">减少重复登录，仍可能需要验证。</small>',
        "mailCloudKeepSignedIn", options?.keepSignedIn, 'aria-labelledby="mailCloudKeepLabel" aria-describedby="mailCloudKeepHelp"') +
      '</div>' +
      note("登录只在本机加密保存会话，不保存密码。需要更新地址时，请单独点击「拉取隐私邮箱」。"),
      cancel + btn("登录", "loginIcloud", "shield", "primary"), "medium pull-cloud");
  }
  function cloudVerify(modal, result) {
    modal.kind = "cloudVerify";
    modal.challenge = result.challengeId;
    const label = result.verificationMethod === "sms" ? "短信中的六位验证码" : "受信任设备上的六位验证码";
    present(modal, "iCloud 双重认证", "shield", cloudTarget(modal.account) +
      field(label, "mailAppleCode", "", 'inputmode="numeric" maxlength="6" autocomplete="one-time-code" placeholder="000000"') +
      note(result.retry ? "验证码无效，请核对后重新输入。" : "验证成功后回到当前邮箱页。密码和验证码不会保存在本机。",
        result.retry ? "warn" : ""),
      btn("上一步", "cloudLogin:" + modal.account.id, "back", "ghost") + btn("验证并登录", "loginIcloud", "ok", "primary"),
      "medium pull-cloud");
  }
  async function submitCloudLogin(modal) {
    const m = owner(modal.account.id);
    if (!canLogin(m) || !enabled(m) || !writable()) return closeDialog();
    let login;
    if (modal.kind === "cloudLogin") {
      const password = $("mailApplePassword").value;
      if (!password) throw Error("请填写 Apple 账户密码");
      $("mailApplePassword").value = "";
      hideCloudPassword();
      const china = $("mailCloudChina").checked;
      const keepSignedIn = $("mailCloudKeepSignedIn").checked;
      modal.loginOptions = { china, keepSignedIn };
      login = { mode: "signIn", password, china };
      if (keepSignedIn) login.keepSignedIn = true;
    } else if (modal.kind === "cloudVerify") {
      const code = $("mailAppleCode").value.trim();
      if (!/^\d{6}$/.test(code)) throw Error("请输入六位验证码");
      $("mailAppleCode").value = "";
      login = { mode: "verify", challengeId: modal.challenge, code };
    } else return;
    const requestId = modal.pendingPull ||= crypto.randomUUID();
    let result;
    try {
      result = await call("icloudLogin", { accountId: m.id, requestId, login });
    } catch (e) {
      if (e !== stale && ui?.modal === modal && modal.kind === "cloudVerify") cloudLogin(m);
      throw e;
    } finally {
      delete login.password;
      delete login.code;
    }
    if (result.status === "OTP_REQUIRED") return cloudVerify(modal, result);
    modal.pendingPull = null;
    if (result.status !== "LOGGED_IN") throw Error("未能保存 iCloud 登录状态，请重新登录。");
    ui.cloudVersion++;
    closeDialog();
    tip("iCloud 已登录，登录状态已保存在本机。本次未拉取地址。");
    return refresh(false, true);
  }
  function cloudPullError(m, message) {
    const expired = m.serviceStatus === "REAUTH";
    present({ kind: "cloudError" }, expired ? "需重新登录" : "未能拉取隐私邮箱", "cloud",
      cloudTarget(m) + note(expired ? "请重新登录 iCloud。登录后需手动拉取。" : message, "warn") +
      (expired ? "" : '<p class="muted-t">已保留登录状态和本机地址，请稍后手动重试。</p>'),
      btn("关闭", "close", "", "ghost") + (expired
        ? btn("重新登录", "cloudLogin:" + m.id, "shield", "primary")
        : btn("拉取隐私邮箱", "sync:" + m.id, "pull", "primary")), "medium pull-cloud");
  }
  async function pullDialog(m) {
    if (!canPull(m) || !enabled(m) || !writable() || !serviceReady(m) || ui.modal?.pendingPull) return;
    const requestId = crypto.randomUUID();
    const modal = { kind: "cloudPull", accountId: m.id, pendingPull: requestId, busy: true };
    present(modal, "拉取隐私邮箱", "pull", cloudSteps(1) + cloudTarget(m) +
      `<div class="cloud-status cloud-busy">${ico("sync", 30)}<h3 id="mailCloudStage" role="status">正在验证登录状态</h3>
        <p class="muted-t" id="mailCloudElapsed">已等待 0 秒</p></div>`,
      btn("取消拉取", "close", "", "ghost"), "medium pull-cloud");
    const start = Date.now();
    function updateElapsed() {
      if (ui?.modal !== modal) return;
      $("mailCloudElapsed").textContent = `已等待 ${Math.max(0, Math.floor((Date.now() - start) / 1000))} 秒`;
      modal.elapsedTimer = setTimeout(updateElapsed, 1000);
    }
    modal.elapsedTimer = setTimeout(updateElapsed, 1000);
    let result;
    try {
      result = await call("syncPreview", { accountId: m.id, requestId });
    } catch (e) {
      if (e === stale || ui?.modal !== modal) return;
      result = { status: "LIST_ERROR", message: errorText(e) };
    }
    modal.pendingPull = null;
    const current = owner(m.id);
    if (result.cancelled || !enabled(current)) {
      discardPreview(result.previewId);
      return closeDialog();
    }
    if (result.status === "REAUTH") {
      ui.cloudVersion++;
      await refresh(false, true);
      if (ui?.modal !== modal) return;
      return cloudPullError(owner(m.id) || current, "会话状态已变化，请重新核对。");
    }
    if (result.status === "LIST_ERROR") return cloudPullError(current, result.message);
    ui.cloudVersion++;
    current.lastPullAt = result.lastPullAt;
    render();
    previewDialog({ kind: "preview", sync: true, result, accountId: m.id, pageVersion: 0 });
  }
  async function preview() {
    const result = await call("importPreview");
    if (result.cancelled) return;
    if (result.alreadyImported) return importDone(result);
    previewDialog({ kind: "preview", result, pageVersion: 0, requestId: crypto.randomUUID() });
  }
  async function previewPage(modal, page, filter) {
    if (modal.submitting) return;
    const version = ++modal.pageVersion;
    const { result } = modal;
    const rows = await call("importPage", { previewId: result.previewId, filter, offset: page * pageSize });
    if (version !== modal.pageVersion || modal.submitting) return;
    result.rows = rows;
    previewDialog(modal, page, filter);
  }
  function previewDialog(modal, page = 0, filter = "") {
    const { sync, result, accountId } = modal;
    modal.filter = filter;
    const n = result.added;
    const rowCount = result.rowCount ?? result.rows.length;
    const totals = { NEW: n, DUPLICATE: result.duplicates, CONFLICT: result.conflicts,
      APPLE_RELAY: result.appleRelay ?? 0, INVALID: result.invalid };
    const rows = result.rows;
    if (sync) {
      const labels = { NEW: "可新增", DUPLICATE: "已存在", CONFLICT: "冲突",
        ...(totals.APPLE_RELAY ? { APPLE_RELAY: "Apple 登录专用" } : {}), INVALID: "无效" };
      const filters = Object.entries({ "": "全部", ...labels }).map(([key, title]) =>
        `<button type="button" data-mail="cloudFilter:${key}" aria-pressed="${key === filter}">${title} ${key ? totals[key] : rowCount}</button>`
      ).join("");
      const mailboxes = rows.map(r => `<div class="line deletion-row"><div class="grow">
        <strong>${addr(r.email)}</strong><div class="muted-t">${esc([r.label, r.addressState === "DISABLED" ? "已停用" : "",
          r.state !== "NEW" ? r.message : ""].filter(Boolean).join(" · ") || "隐私邮箱")}</div></div>
        ${pill(labels[r.state], ({ NEW: "good", CONFLICT: "warn", APPLE_RELAY: "info-b", INVALID: "bad" })[r.state])}</div>`).join("");
      const m = owner(accountId);
      return present(modal, "核对 iCloud 隐私邮箱", "pull",
        cloudSteps(2) + `<div class="line">${badge("cloud")}<div class="grow"><h3>${addr(m?.email)}</h3>
        <p class="muted-t">已登录 · ${m?.region === "CN" ? "icloud.com.cn" : "icloud.com"} · ${rowCount} 个地址</p></div></div>
        <div class="cloud-filter line">${filters}</div>
        <div class="mail-deletion-list cloud-list" tabindex="0">${mailboxes || '<div class="deletion-row muted-t">没有符合条件的地址。</div>'}</div>` +
        pager("previewPage", page, filter ? totals[filter] : rowCount) +
        (n ? check(`已核对 Apple 账户和目标主邮箱，同意保存全部 ${n} 个新地址。`, "mailConfirm", modal.confirmed)
          : note(rowCount ? "没有可新增的地址，本机记录保持不变。" : "此 Apple 账户暂时没有隐私邮箱。本机记录保持不变。")),
        n ? cancel + btn(`保存 ${n} 个新地址`, "applyPreview", "down", "primary", !modal.confirmed) : done,
        "large cloud-review", totals.APPLE_RELAY
          ? `<span class="muted-t">跳过 ${totals.APPLE_RELAY} 个 Apple 登录专用地址</span>`
          : '<span class="muted-t">仅新增，跳过本机已移除地址</span>');
    }
    const controls =
      rowCount > pageSize
        ? `<div class="line spread">
      ${select(
        "处理方式",
        "mailPreviewFilter",
        [
          ["", "全部资料"],
          ["NEW", "可新增"],
          ["DUPLICATE", "重复"],
          ["CONFLICT", "冲突"],
          ...(totals.APPLE_RELAY ? [["APPLE_RELAY", "Apple 登录专用"]] : []),
          ["INVALID", "无效"],
        ],
        filter
      )}
      ${pager("previewPage", page, totals[filter] ?? rowCount)}</div>`
        : "";
    const statePill = s =>
      s === "APPLE_RELAY" ? pill("Apple 登录专用", "info-b") : s === "NEW"
        ? pill("新增", "good")
        : s === "DUPLICATE"
          ? pill("跳过重复")
          : s === "CONFLICT"
            ? pill("跳过冲突", "warn")
            : s === "INVALID"
              ? pill("无效", "bad")
              : pill("待核对", "warn");
    present(
      modal,
      "核对导入资料",
      "upload",
        stats([
          ["可新增", n],
          ["重复", result.duplicates],
          ["冲突", result.conflicts],
          ["无效", result.invalid],
        ]) +
        controls +
        table(
          ["邮箱资料", "所属主邮箱", "处理方式"],
          rows.map(r => [
            addr(r.email) +
              `<small>${Object.hasOwn(providers, r.service) ? masterName(r) + " " : ""}${r.kind === "ACCOUNT" ? "主邮箱" : "隐私地址"}${
                r.deletedAt ? " · 已移除" : r.addressState === "DISABLED" ? " · 已停用" : ""
              }</small>`,
            r.localAccount && r.localAccount !== r.account
              ? `本机　${addr(r.localAccount)}<small>来源　${addr(r.account)}</small>`
              : addr(r.account),
            statePill(r.state) + `<small>${esc(r.message)}</small>`,
          ])
        ) +
        (n
          ? check(`仅导入全部 ${n} 条无冲突的新资料，保留本机已有归属`, "mailConfirm")
          : note("没有可新增的资料，本机记录保持不变。")),
      btn("上一步", "import", "", "ghost") +
        (n ? primary(`确认导入 ${n} 条`, "applyPreview", true) : done),
      "large"
    );
  }
  async function applyPreview() {
    if (!$("mailConfirm").checked) return;
    const modal = ui.modal;
    const { sync, result, requestId } = modal;
    modal.submitting = true;
    let summary;
    try {
      summary = await call(sync ? "syncApply" : "importApply", { previewId: result.previewId, requestId });
    } catch (e) {
      if (e !== stale) {
        if (sync) closeDialog();
        else importDialog();
      }
      throw e;
    }
    if (sync) {
      const { accountId } = ui.modal;
      const m = owner(accountId);
      present({ kind: "cloudDone", accountId, aliasId: summary.firstAliasId }, "拉取 iCloud 隐私邮箱", "pull", cloudSteps(3) +
        `<div class="cloud-status">${ico("ok", 38)}<h3>已新增 ${summary.added} 个隐私邮箱</h3>
          <p>保存至 ${addr(m?.email)}</p></div>` +
        stats([["跳过重复", summary.duplicates], ["跳过冲突", summary.conflicts], ["无效地址", summary.invalid]]) +
        note((summary.appleRelay ? `已跳过 ${summary.appleRelay} 个 Apple 登录专用地址。` : "") +
          "已保留原有标签、归属与启停状态。"), btn("完成", "close", "", "ghost") +
          btn("查看新增地址", "showCloudAliases", "tray", "primary"), "medium");
      return refresh(false);
    }
    ui.tab = "masters";
    resetMasterSearch();
    await refresh(false);
    if (ui?.modal === modal) importDone(summary);
  }
  function importDone(summary) {
    const { added, duplicates = 0, invalid = 0, conflicts = 0, alreadyImported } = summary;
    // 预览地址可能同时属于多个服务，只有提交结果的新增主卡 ID 可以用于配置。
    const first = !alreadyImported && owner(summary.firstAccountId);
    const configure = enabled(first);
    const info = alreadyImported
      ? "此资料包已经导入过，以下为原批次结果。本次没有重复写入。"
      : "资料已保存在本机。请验证收件授权并按需重新设置定时创建。";
    present(
      { kind: "importDone", accountId: configure ? first.id : null },
      alreadyImported ? "此资料包已导入" : "邮箱资料已导入",
      "ok",
      stats([
        ["已新增", added],
        ["已跳过", duplicates + invalid + conflicts],
        ["待授权主邮箱", summary.pendingAuth || 0],
      ]) +
        `<div class="details">${configure ? pair("首个新增主邮箱", masterAddress(first)) : ""}
      ${pair("跳过项目", `${duplicates} 条重复，${conflicts} 条冲突，${invalid} 条无效`)}</div>` +
        note(info, "good"),
      configure ? btn("稍后设置", "masters", "", "ghost") + primary("去配置", "configureImport") : done
    );
  }

  // 时间预览与保存共用后端的 Cron 解释器，前端只负责简单模式和字段之间的转换。
  const weekDays = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
  function timeFields(time) {
    const [hour, minute] = time.split(":");
    const part = (id, label, size, current) =>
      `<select id="${id}" aria-label="${label}">${Array.from({ length: size }, (_, i) => {
        const value = String(i).padStart(2, "0");
        return `<option value="${value}"${value === current ? " selected" : ""}>${value}</option>`;
      }).join("")}</select>`;
    return `<div class="field" id="mailTimeField" role="group" aria-label="执行时间">执行时间
      <div class="schedule-clock">${ico("clock", 16)}
        ${part("mailHour", "小时", 24, hour)}<span aria-hidden="true">:</span>${part("mailMinute", "分钟", 60, minute)}
      </div></div>`;
  }
  function scheduleFields(cron = "0 0 9 * * *") {
    const match = /^0 (\d{1,2}) (\d{1,2}) \* \* (\*|SUN|MON|TUE|WED|THU|FRI|SAT)$/.exec(cron);
    if (!match) return { frequency: "advanced", time: "09:00" };
    return { frequency: match[3], time: match[2].padStart(2, "0") + ":" + match[1].padStart(2, "0") };
  }
  function scheduleText(plan) {
    const { frequency, time } = scheduleFields(plan.cron);
    if (frequency === "advanced") return esc(plan.cron);
    return (frequency === "*" ? "每天" : "每周" + "日一二三四五六"[weekDays.indexOf(frequency)]) + " " + time;
  }
  function scheduleDialog(m) {
    const p = m.schedule;
    const { frequency, time } = scheduleFields(p?.cron);
    const running = p?.enabled !== false;
    const frequencies = [
      ["*", "每天"],
      ...weekDays.map((d, i) => [d, "每周" + "日一二三四五六"[i]]),
      ["advanced", "高级表达式"],
    ];
    const zone = p?.zone || "Asia/Shanghai";
    const zones = [
      ["Asia/Shanghai", "上海 (UTC+8)"],
      ["UTC", "UTC (UTC+0)"],
    ];
    if (!zones.some(([key]) => key === zone)) zones.push([zone, zone]);
    const leading = p ? link("删除计划", "deletePlan") : link("查看记录", "jobs", "history");
    present(
      { kind: "schedule", account: m, sequence: 0 },
      "定时创建隐私邮箱",
      "calendar",
      `<div class="schedule-summary"><div class="line">${badge(m.service === "ICLOUD" ? "cloud" : "duck", true)}
        <div><h3>${addr(m.email)}</h3><p class="muted-t">${m.service === "ICLOUD" ? "iCloud" : masterName(m) + " · Duck"} 别名服务</p></div></div>
        ${toggle(running ? "已启用" : "已暂停", "mailPlanSwitch", running)}</div>
      <div id="mailScheduleFields" class="stack">
        <div class="fields">${select("重复频率", "mailFrequency", frequencies, frequency)}
          ${timeFields(time)}
        <div id="mailAdvanced">${field(
          "Cron 表达式 · 六段",
          "mailCron",
          p?.cron || "0 0 9 * * *",
          'maxlength="120"'
        )}</div></div>
        <div class="fields">${select("计划时区", "mailZone", zones, zone)}
          ${field("每次创建数量", "mailPlanCount", p?.count || 1, 'type="number" min="1" max="100"')}</div>
        <div class="stack"><div class="line spread"><h3>接下来三次执行</h3><span class="muted-t">按计划时区显示</span></div>
          <div id="mailTimes" aria-live="polite">正在计算…</div></div>
      </div><div id="mailPlanInfo"></div>`,
      cancel + primary("保存计划", "saveSchedule", true),
      "medium",
      leading
    );
    updateSchedule();
  }
  function readSchedule() {
    const m = ui.modal.account,
      p = m.schedule;
    const on = $("mailPlanSwitch").checked;
    if (!on && p)
      return { accountId: m.id, revision: p.revision, enabled: false, cron: p.cron, zone: p.zone, count: p.count };
    const freq = $("mailFrequency").value;
    const hour = $("mailHour").value;
    const minute = $("mailMinute").value;
    const cron = freq === "advanced" ? $("mailCron").value.trim() : `0 ${Number(minute)} ${Number(hour)} * * ${freq}`;
    return {
      accountId: m.id,
      revision: p?.revision || 0,
      enabled: on,
      cron,
      zone: $("mailZone").value,
      count: quantity("mailPlanCount"),
    };
  }
  function updateSchedule(delay = 0) {
    const modal = ui.modal;
    const sequence = ++modal.sequence;
    clearTimeout(modal.previewTimer);
    const enabled = $("mailPlanSwitch").checked;
    $("mailPlanSwitch").previousElementSibling.textContent = enabled ? "已启用" : "已暂停";
    $("mailScheduleFields").hidden = !enabled;
    $("mailTimeField").hidden = $("mailFrequency").value === "advanced";
    $("mailAdvanced").hidden = !$("mailTimeField").hidden;
    $("mailPlanInfo").innerHTML = enabled
      ? note("仅在程序运行期间执行。错过不补做，创建后不会自动收件。")
      : note("计划已暂停。重新启用时，从下一个未来时间开始。");
    const save = dialog().querySelector('[data-mail="saveSchedule"]');
    save.disabled = true;
    if (!enabled) {
      save.disabled = !modal.account.schedule;
      if (save.disabled) $("mailPlanInfo").innerHTML = note("新计划需启用后才能保存。");
      return;
    }
    if (!readyToCreate(owner(modal.account.id))) {
      $("mailPlanInfo").innerHTML = note(modal.account.service === "ICLOUD" ?
        "请先登录 iCloud 后再启用计划。" : "请先启用主邮箱并配置 Duck 授权。", "warn");
      $("mailTimes").textContent = "暂无可用计划";
      return;
    }
    $("mailTimes").setAttribute("aria-busy", "true");
    modal.previewTimer = setTimeout(async () => {
      try {
        const { cron, zone } = readSchedule();
        const { times } = await call("schedulePreview", { cron, zone });
        if (modal !== ui?.modal || sequence !== modal.sequence) return;
        const day = new Intl.DateTimeFormat("zh-CN", {
          timeZone: zone,
          month: "short",
          day: "numeric",
          weekday: "short",
        });
        const clock = new Intl.DateTimeFormat("zh-CN", {
          timeZone: zone,
          hour: "2-digit",
          minute: "2-digit",
          second: cron.startsWith("0 ") ? undefined : "2-digit",
          hour12: false,
        });
        $("mailTimes").innerHTML = `<div class="schedule-times">${times
          .map(ts => `<div>${day.format(ts)}<b>${clock.format(ts)}</b></div>`)
          .join("")}</div>`;
        save.disabled = times.length !== 3;
      } catch (e) {
        if (e === stale || ui?.modal !== modal || sequence !== modal.sequence) return;
        $("mailTimes").innerHTML = note(errorText(e), "bad");
      } finally {
        if (ui?.modal === modal && sequence === modal.sequence) $("mailTimes").removeAttribute("aria-busy");
      }
    }, delay);
  }
  async function saveSchedule(remove = false) {
    const m = ui.modal.account;
    if (remove) await call("deleteSchedule", { accountId: m.id, revision: m.schedule.revision });
    else {
      const plan = readSchedule();
      if (plan.enabled && !readyToCreate(owner(m.id))) throw Error("请先启用主邮箱并完成别名服务授权。");
      await call("saveSchedule", plan);
    }
    closeDialog();
    tip(remove ? "定时计划已删除。" : "定时计划已保存。");
    await refresh(false);
  }
  function jobAddress(job) {
    const m = owner(job.accountId);
    if (job.wait) {
      const target = ui.aliases.get(job.aliasId);
      return masterAddress(m, target?.directIssue ? "待确认收件地址" : target?.email || "已移除地址");
    }
    return masterAddress(m, job.kind === "RECEIVE" ? receiptAddress(m) : m?.email);
  }
  function jobName(j) {
    if (j.kind === "RECEIVE") return j.wait ? "等待新邮件" : "手动收件";
    if (j.kind === "SYNC_ALIAS") return "同步隐私地址";
    return j.origin === "SCHEDULE" ? "定时创建" : "手动创建";
  }
  function jobsDialog(filter = "") {
    const modal = ui.modal?.kind === "jobs" && ui.modal.filter === filter ? ui.modal : { kind: "jobs", filter };
    const jobs = ui.data.jobs.filter(j => !filter || filter === j.kind);
    if (!filter || filter === "REARCHIVE") {
      for (const task of ui.data.rearchiveTasks || []) jobs.push({ ...task, kind: "REARCHIVE" });
      jobs.sort((a, b) => b.createdAt - a.createdAt);
    }
    const tabs = [
      ["", "全部"],
      ["CREATE_ALIAS", "创建隐私邮箱"],
      ["RECEIVE", "收件"],
      ["REARCHIVE", "历史整理"],
    ];
    const toolbar = `<div class="line spread"><div class="tabs">${tabs
      .map(
        ([id, text]) => `<button data-mail="jobFilter:${id}" class="${filter === id ? "current" : ""}">${text}</button>`
      )
      .join("")}</div>
      <span class="muted-t">最近 100 条 · 按时间倒序</span></div>`;
    const rows = jobs.slice(0, 100).map(j => j.kind === "REARCHIVE" ? [
      fullDate(j.createdAt),
      `整理历史邮件<small>${masterAddress(owner(j.sourceId))} → ${masterAddress(owner(j.targetId), receiptAddress(owner(j.targetId)))}</small>`,
      routeProgress(j),
      pill(routeState[j.state], j.state === "DONE" ? "good" : j.state === "FAILED" ? "bad" : ""),
    ] : [
      fullDate(j.createdAt),
      jobName(j) + `<small>${jobAddress(j)}</small>`,
      esc(j.summary) + `<div>${link("查看详情", "job:" + j.id)}</div>`,
      resultPill(j.state),
    ]);
    // 任务通知也可能来自别的筛选项。保留未变化的表格、焦点和滚动位置。
    if (modal.rows?.length === rows.length) {
      const changed = rows.map((row, i) => i).filter(i => rows[i].some((cell, col) => cell !== modal.rows[i][col]));
      if (!changed.length) return;
      const mounted = dialog().querySelector(".task-tbl tbody")?.rows;
      if (mounted?.length === rows.length) {
        for (const i of changed) mounted[i].innerHTML = tableCells(rows[i]);
        modal.rows = rows;
        return;
      }
    }
    modal.rows = rows;
    const body = rows.length
      ? table(["任务时间", "任务来源", "处理情况", "结果"], rows)
      : blank("history", "暂无任务记录", "手动收件、创建与定时计划的结果会显示在这里。");
    present(
      modal,
      "任务记录",
      "history",
      toolbar + body + note("错过的定时创建不会补做。结果未知时，请先到服务商处核对，不要重复提交。"),
      btn("关闭", "close"),
      "large mail-jobs",
      link("管理定时计划", "masters", "calendar")
    );
  }
  async function jobDialog(id, targetPage) {
    if (ui.mask) return maskDialog();
    const summary = ui.data.jobs.find(j => j.id === id);
    const modal = ui.modal?.kind === "job" && ui.modal.id === id ? ui.modal : { kind: "job", id };
    if (!summary)
      return present(
        modal,
        "任务记录",
        "history",
        note("任务已提交，请刷新查看最新记录。"),
        btn("刷新", "reload") + done,
        "short"
      );
    if (ui.modal !== modal) present(modal, "任务记录", "history", note("正在读取任务详情…"), done, "short");
    const page = targetPage ?? modal.page ?? 0;
    const ticket = (modal.ticket || 0) + 1;
    modal.ticket = ticket;
    const detail = await call("jobDetail", page ? { jobId: id, offset: page * pageSize } : { jobId: id });
    if (ui.modal !== modal || modal.ticket !== ticket) return;
    if (targetPage != null && page !== modal.page) {
      const body = dialog().querySelector(".dialog-main");
      if (body) body.scrollTop = 0;
    }
    modal.job = { ...summary, ...detail };
    modal.page = page;
    showJobPage(modal);
  }
  function showJobPage(modal) {
    const { job } = modal;
    const items = job.items || [];
    const running = ["RUNNING", "QUEUED"].includes(job.state);
    modal.finished = !running;
    const pending = items.filter(v => v.state === "UNKNOWN").length;
    const ok = items.filter(v => v.state === "SUCCEEDED").length;
    const unsent = items.filter(v => ["NOT_SENT", "UNSENT", "SKIPPED"].includes(v.state)).length;
    const rows = items.map(v => [
      String(Number(v.ordinal)).padStart(2, "0"),
      esc(v.email || v.error || "—") + (v.email && v.error ? `<small>${esc(v.error)}</small>` : ""),
      resultPill(v.state),
    ]);
    const counts = Object.keys(job.counts || {}).map(key => [
      addr(ui.aliases.get(key)?.directIssue ? "待确认收件地址" : ui.aliases.get(key)?.email || "已移除地址"),
      esc(job.counts[key]) + " 封",
      job.gptCounts?.[key] == null ? "—" : esc(job.gptCounts[key]) + " 封",
    ]);
    const intro = `<div class="line spread"><span>${jobAddress(job)}　·　${fullDate(job.createdAt)}</span>${resultPill(
      job.state
    )}</div>`;
    let content = intro + (job.summary ? `<p>${esc(job.summary)}</p>` : "");
    if (rows.length)
      content +=
        stats([
          ["成功", ok],
          ["待核对", pending],
          ["未发送", unsent],
        ]) + table(["序号", "结果明细", "状态"], rows);
    if (job.progress?.checked) content += `<p class="muted-t">${esc(receiptBreakdown(job.progress))}</p>`;
    if (counts.length) content += table(["收件地址", "归档数量", "其中 GPT 相关"], counts);
    if (job.unmatched) content += note(`${job.unmatched} 封邮件缺少明确收件人，未归档。请到原邮箱核对。`, "warn");
    if (job.kind === "RECEIVE" && job.state === "INTERRUPTED")
      content += note("已保留完成部分的收件进度，可以从主邮箱继续收件。", "warn");
    else if (pending || ["INTERRUPTED", "UNKNOWN"].includes(job.state))
      content += note("请到服务商处核对待确认的结果。已发出的请求不会自动重发。", "warn");
    const stop = running
      ? btn("刷新", "reload", "sync", "ghost") + btn("停止", "stopJob", "", "secondary", !writable())
      : "";
    const title =
      job.kind === "CREATE_ALIAS" ? (items.length > 1 ? "批量创建结果" : "创建隐私邮箱结果") : jobName(job) + "详情";
    const pages = pager("jobPage", modal.page, job.totalAddresses || 0);
    present(modal, title, "layers", content, pages + stop + done, "large", link("任务记录", "jobs", "history"));
  }
  async function receive(wait = false, a = selected()) {
    if (!a) return;
    const accountId = receivingId(a), m = owner(accountId);
    if (receiveBlock(m, a) || activeReceive(m)) return;
    const current = ui, epoch = ui.epoch, start = receiptTasks.submit(accountId, a.id, wait);
    if (!start) return;
    render();
    let reservation;
    try {
      reservation = await start.submitted;
    } catch (e) {
      if (current === ui && epoch === current.epoch) throw e;
    } finally {
      // 提交返回和读到任务状态之间也要防重，避免按钮暂时恢复可点击。
      try {
        if (current === ui) await refresh(true, true, new Set([accountId]));
      } finally {
        receiptTasks.release(start, current !== ui);
        if (current === ui) {
          render();
          const job = reservation?.joined && ui.data.jobs.find(j =>
            j.id === reservation.jobId && j.accountId === accountId && j.state === "RUNNING");
          if (job) tip(job.wait ? "该主邮箱已有等待任务，结束后可收取全部新邮件。" : "该主邮箱正在收件，已合并到当前任务。");
        }
      }
    }
  }

  // 固定点击时的任务。选中地址只影响右栏，不能沿用随新通知变化的 ui.receipt。
  function leaveArchive() {
    if (!ui.archive) return;
    const { jobId, cached, legacy, total } = ui.archive;
    if (cached || (legacy && total > pageSize)) releaseJobDetail(jobId);
    ui.archive = null;
    ui.nextAliasIndex = undefined;
    ui.countKey = "";
    ui.countVersion++;
    ui.panes = null;
  }
  function openArchive(jobId) {
    const job = ui.data.jobs.find(j => j.id === jobId && j.kind === "RECEIVE");
    closeDialog();
    cancelAliasSearch();
    leaveArchive();
    ui.tab = "inbox";
    ui.filters = filterDefaults();
    ui.nextAliasIndex = undefined;
    ui.aliasPicked.clear();
    ui.countVersion++;
    ui.countKey = "";
    ui.archive = {
      jobId, accountId: job?.accountId, original: job?.progress?.added ?? job?.added, createdAt: job?.createdAt,
      ticket: 0, total: 0, counts: new Map(), all: false,
    };
    ui.detail = true;
    return loadArchive(0, true);
  }
  // 主邮箱由收件任务确定。其余条件与搜索词一起交给本机查询，先筛选再分页。
  function archiveFilters() {
    const { service, status, match } = ui.filters;
    const filters = {};
    if (service) filters.service = service;
    if (status !== "normal") filters.status = status;
    if (match && !ui.mask) {
      const linked = match === "linked";
      // 本批全部地址能放进一页时，优先发送较小的集合，由后端校验覆盖范围。
      const known = ui.archive.knownIds;
      filters.match = known && known.length * 2 < ui.linkedIds.size
        ? { linked, known, ids: known.filter(id => ui.linkedIds.has(id)) }
        : { linked, ids: [...ui.linkedIds] };
    }
    return filters;
  }
  async function loadArchive(page = ui.aliasPage, reset = false, pageKey) {
    const batch = ui.archive;
    if (!batch) return;
    const ticket = ++batch.ticket;
    const current = () => ui?.archive === batch && batch.ticket === ticket;
    const { jobId } = batch, offset = page * pageSize;
    batch.dirty = false;
    batch.error = "";
    batch.missingAddress = false;
    batch.pageKey = null;
    if (!reset) ui.aliasPicked.clear();
    if (reset) {
      choose();
      ui.aliasPage = page;
      ui.aliasScroll = 0;
      ui.visible = [];
      batch.loading = true;
      if (ui.panes) ui.panes.resetList = true;
      render();
    }
    try {
      // 仅在即将打开新地址的邮件栏时预取，窄屏停在地址列表时无需读取邮件。
      const includeFirstPage = reset && (!ui.single || ui.detail);
      // 只有同条件翻页才传页标识。数据变化后带完整条件重查一次，不能悄悄去掉筛选。
      const lookup = key => call("receiptAddresses", {
        jobId, offset, limit: pageSize, includeFirstPage,
        query: key ? "" : ui.filters.term.trim(), filters: key ? { pageKey: key } : archiveFilters(),
      });
      let result = batch.legacy ? null : await lookup(pageKey);
      if (!current()) return;
      if (result?.scope === "expired") {
        batch.knownIds = null;
        result = await lookup();
        if (!current()) return;
        if (result.scope === "expired") throw Error("归档资料已变化，请重新读取本机记录。");
      }
      batch.accountId = result?.accountId ?? batch.accountId;
      // 旧任务只能按已有回执显示数量，绝不拿最近几封邮件补齐。
      if (batch.legacy || result.scope === "legacy") {
        batch.legacy = true;
        cancelAliasSearch();
        ui.filters = filterDefaults();
        const detail = await call("jobDetail", { jobId, offset });
        if (!current()) {
          if (detail.totalAddresses > pageSize && ui?.archive !== batch) releaseJobDetail(jobId);
          return;
        }
        result = { totalAddresses: detail.totalAddresses,
          items: Object.entries(detail.counts).map(([aliasId, count]) => ({ aliasId, count })) };
      }
      if (page && !result.items.length) {
        if (result.totalAddresses) return loadArchive(0, true, result.pageKey);
        page = 0;
      }
      const rows = result.items.map(item => ui.aliases.get(item.aliasId));
      batch.missingAddress = rows.some(a => !a);
      if (batch.missingAddress) throw Error("地址资料已变化，请重新读取本机记录。");
      batch.total = result.totalAddresses;
      batch.pageKey = result.pageKey;
      batch.batchAddresses = result.batchAddresses ?? result.totalAddresses;
      batch.matchedMessages = result.matchedMessages;
      batch.available = result.available;
      batch.counts = new Map(result.items.map(item => [item.aliasId, item.count]));
      if (result.batchAddresses === rows.length) batch.knownIds = [...batch.counts.keys()];
      // 结果缩至一页时能核实全部勾选；多页时不能根据当前页删除其他页的选择。
      if (batch.total === rows.length && ui.aliasPicked.size) {
        for (const id of ui.aliasPicked) if (!batch.counts.has(id)) ui.aliasPicked.delete(id);
      }
      batch.loading = false;
      ui.visible = rows;
      ui.aliasPage = page;
      if (!batch.counts.has(ui.selected)) {
        if (!reset && page && ui.selected) return loadArchive(0, true, result.pageKey);
        choose(rows[0]?.id);
      }
      if (!rows.length) ui.detail = false;
      const firstPage = includeFirstPage && result.firstPage;
      const loaded = firstPage && firstPage.aliasId === ui.selected && !batch.all;
      if (loaded) {
        ui.list = firstPage.error ? { error: errorText(firstPage.error) } : firstPage;
        ui.prefetched = ui.single && !ui.detail;
      }
      if (ui.panes) ui.panes.resetList = true;
      render();
      if (!loaded) await loadMessages();
    } catch (e) {
      if (!current() || e === stale) return;
      batch.loading = false;
      batch.error = errorText(e);
      batch.total = 0;
      batch.counts.clear();
      ui.aliasPicked.clear();
      ui.visible = [];
      ui.detail = false;
      choose();
      if (ui.panes) ui.panes.resetList = true;
      render();
    }
  }
  function filteringArchive() {
    const { term, service, status, match } = ui.filters;
    return !!(term.trim() || service || status !== "normal" || match);
  }
  function archiveSummary() {
    const batch = ui.archive;
    if (!batch) return "";
    const { original, available, batchAddresses, legacy, createdAt } = batch;
    const count = original != null && original !== available && !legacy
      ? `本次归档 ${original} 封 · 当前可查看 ${available} 封`
      : `${legacy ? original ?? 0 : available} 封`;
    let text = `${batchAddresses} 个地址 · ${count}`;
    if (batchAddresses == null) text = batch.error ? "读取失败" : "正在读取本机记录…";
    else if (legacy && !batchAddresses) text = count;
    return `<div class="archive-summary line" role="status">${ico("tray", 16)}
      <strong>${legacy ? "历史收件统计" : "本次收件"}</strong><span class="grow">${esc(text)}</span>
      ${createdAt ? `<time>${fullDate(createdAt)}</time>` : ""}</div>`;
  }
  function archiveEmpty() {
    const batch = ui.archive;
    if (batch.loading) return blank("tray", "正在读取本次归档", "");
    if (batch.error) return blank("warn", "无法读取本次归档", batch.error, link("重试", "archiveRetry"));
    if (batch.legacy) return blank("history", "仅保存了归档总数", "这次收件没有地址明细，无法定位当时归档的邮件。");
    if (filteringArchive() && batch.available) return blank("search", "没有匹配的地址", "请调整上方筛选条件或搜索词。");
    return blank("tray", "本次暂无可查看的邮件", "本次归档的邮件可能已删除或合并。");
  }
  function navigate(tab, filters) {
    const fromArchive = !!ui.archive;
    closeDialog();
    leaveArchive();
    cancelAliasSearch();
    ui.aliasPicked.clear();
    ui.tab = tab;
    if (filters) ui.filters = filters;
    choose();
    reconcile();
    ui.detail = !fromArchive && !!filters?.owner && ui.visible.length === 1 && isDirect(selected());
    render();
    return loadMessages();
  }
  function dropFilter(key) {
    if (key === "batch" && ui.archive) {
      return navigate("inbox", { ...filterDefaults(), owner: ui.archive.accountId || "" });
    }
    if (!["owner", "service", "status", "match"].includes(key)) return;
    const term = ui.aliasDraft ?? ui.filters.term;
    cancelAliasSearch();
    return setFilters({ ...ui.filters, term, [key]: filterDefaults()[key] });
  }
  function clearFilters() {
    closeDialog();
    leaveArchive();
    cancelAliasSearch();
    clearTimeout(ui.waitTimer);
    clearTimeout(ui.tipTimer);
    $("mailTip").replaceChildren();
    // 重置只作废旧的本机读取。收件和等待任务继续运行，完成时仍可提示。
    ui.snapshotVersion++;
    ui.countVersion++;
    ui.countKey = "";
    ui.aliasPicked.clear();
    ui.dismissed.clear();
    ui.freshInbox = { running: new Set(ui.data.jobs.filter(j => j.state === "RUNNING").map(j => j.id)) };
    ui.tab = "inbox";
    ui.filters = filterDefaults();
    ui.detail = false;
    ui.panes = null;
    ui.nextAliasIndex = undefined;
    ui.resetMasterPage = true;
    ui.aliasPage = ui.aliasScroll = 0;
    choose();
    work().innerHTML = blank("tray", "正在重新加载本机地址和邮件", "");
    return refresh();
  }
  function setFilters(filters) {
    ui.pages.reset();
    ui.aliasPicked.clear();
    ui.filters = filters;
    if (ui.archive) {
      ui.archive.all = false;
      return loadArchive(0, true);
    }
    const previous = ui.selected;
    reconcile();
    render();
    if (previous !== ui.selected || !ui.list) loadMessages();
  }
  function cancelAliasSearch() {
    clearTimeout(ui.aliasTimer);
    ui.aliasDraft = null;
  }
  function applyAliasSearch() {
    if (ui.aliasDraft == null) return;
    const term = ui.aliasDraft;
    cancelAliasSearch();
    return setFilters({ ...ui.filters, term });
  }
  function searchMessages(offset = 0, delay = 0) {
    const delayed = ui.pages.delayed;
    ui.pages.reset();
    if (delayed) {
      loadUnread().catch(fail);
      loadReceipt().catch(fail);
    }
    ui.picked.clear();
    ui.offset = offset;
    ui.list = null;
    ui.listVersion++;
    clearTimeout(ui.searchTimer);
    renderLetters();
    ui.searchTimer = setTimeout(loadMessages, delay);
  }
  function finishSearchComposition(e) {
    // Edge 提交中文词组时最后一次 input 可能仍处于组词状态。
    if (e.target.id === "masterQuery" || e.target.id === "aliasQuery") input(e);
  }
  function input(e) {
    const { id, value, checked } = e.target;
    if (id === "aliasQuery") cancelAliasSearch();
    if (e.isComposing || (ui.mask && id !== "mailUnread" && id !== "mailGptOnly")) return;
    if (id === "masterQuery") return searchMasters(value);
    if (id === "aliasQuery") {
      if (value === ui.filters.term) return;
      ui.aliasDraft = value;
      if (value) ui.aliasTimer = setTimeout(applyAliasSearch, 130);
      else applyAliasSearch();
    }
    if (id === "mailQuery") {
      ui.query = value;
      searchMessages(0, 180);
    }
    if (id === "mailUnread" || id === "mailGptOnly") {
      if (id === "mailUnread") ui.unread = checked;
      else ui.gptOnly = checked;
      searchMessages();
    }
    if (id === "mailSecret") secretButton();
    if (id === "mailCountInput") updateAliasForm();
    if (["mailPlanCount", "mailCron"].includes(id)) updateSchedule(180);
  }
  function change(e) {
    const { id, name, value, checked } = e.target;
    if (writable() && !ui.mask && (id === "mailAliasPickAll" || e.target.hasAttribute("data-alias-pick"))) {
      const all = id === "mailAliasPickAll";
      const rows = aliasPageRows().filter(a => canChangeAlias(a) && (all || a.id === e.target.dataset.aliasPick));
      const added = checked ? rows.filter(a => !ui.aliasPicked.has(a.id)).length : 0;
      if (ui.aliasPicked.size + added > aliasBatchLimit) {
        tip(`每批最多选择 ${aliasBatchLimit} 个隐私地址。已保留原选择，请分批操作。`, true);
      } else {
        for (const a of rows) checked ? ui.aliasPicked.add(a.id) : ui.aliasPicked.delete(a.id);
      }
      updateAliasSelection();
      if (all) $("mailAliasPickAll").focus?.({ preventScroll: true });
      return;
    }
    if (canDeleteMail() && (id === "mailPickAll" || e.target.hasAttribute("data-pick"))) {
      const ids = id === "mailPickAll" ? (ui.list?.items || []).map(m => m.id) : [e.target.dataset.pick];
      for (const key of ids) checked ? ui.picked.add(key) : ui.picked.delete(key);
      updateSelection();
      if (id === "mailPickAll") $("mailPickAll").focus?.({ preventScroll: true });
      return;
    }
    if (name === "mailProvider") switchProvider(value);
    if (name === "mailRouteTarget" && checked && ui.modal?.kind === "route") previewRoute(ui.modal, value).catch(fail);
    if (id === "mailForwardConfirmed" && ui.modal?.kind === "route") checkRoutePreview(ui.modal);
    if (id === "mailSelectAll") updateBulk(checked);
    if (e.target.hasAttribute("data-bulk")) updateBulk();
    if (id === "mailOwner" && ui.modal.kind === "newAlias") updateAliasForm();
    if (id === "mailOwner" && ui.modal.kind === "filters" && ui.archive) updateFilterScope();
    if (id === "mailActive" && ui.modal.kind === "editAlias")
      e.target.previousElementSibling.textContent = checked ? "已启用" : "已停用";
    if (id === "mailConfirm") {
      ui.modal.confirmed = checked;
      dialog().querySelector('[data-mail="applyPreview"]').disabled = !checked;
    }
    if (id === "mailPreviewFilter") previewPage(ui.modal, 0, value).catch(fail);
    if (["mailPlanSwitch", "mailFrequency", "mailZone", "mailHour", "mailMinute"].includes(id)) updateSchedule();
  }
  function keydown(e) {
    if (e.isComposing) return;
    if (e.key === "Enter" && e.target.id === "aliasQuery") return applyAliasSearch();
    if (e.key === "Escape" && !dialog().open) {
      if (ui.picked.size) {
        ui.picked.clear();
        return updateSelection();
      }
      if (ui.aliasPicked.size) {
        ui.aliasPicked.clear();
        return updateAliasSelection();
      }
      if (ui.read) backInbox();
      else if (ui.single && ui.detail && !e.target.matches("input")) dispatch("aliases");
    }
    if (e.key === "Enter" && ["mailApplePassword", "mailAppleCode"].includes(e.target.id)) {
      e.preventDefault();
      if (!e.repeat) dialog().querySelector('[data-mail="loginIcloud"]').click();
    }
    if (e.key === "Enter" && e.target.id === "mailSecret") {
      // 提交后焦点会转到验证弹窗，阻止本次回车再次触发新弹窗的取消按钮。
      e.preventDefault();
      if (!e.repeat) dialog().querySelector('[data-mail="verify"], [data-mail="saveMain"]').click();
    }
  }
  function backInbox() {
    ui.read = null;
    ui.detailVersion++;
    render();
    $("letters").scrollTop = ui.scroll;
    loadMessages();
  }
  async function dispatch(action, param) {
    const modal = ui.modal;
    const a = selected();
    const m = modal?.account;
    switch (action) {
      case "reload":
        if (ui.archive && ui.list?.error) return loadMessages();
        return refresh();
      case "unmask":
        closeDialog();
        $("btnTogglePrivacy").click();
        return;
      case "close":
        return requestClose();
      case "inbox":
        return navigate("inbox", filterDefaults());
      case "masters":
        return navigate("masters");
      case "clearMasterQuery":
        searchMasters("");
        $("masterQuery")?.focus?.({ preventScroll: true });
        return;
      case "of":
        return navigate("inbox", { ...filterDefaults(), owner: param });
      case "archive":
        return openArchive(param);
      case "archiveRetry":
        if (ui.archive) {
          ui.detail = true;
          return ui.archive.missingAddress ? refresh() : loadArchive(ui.aliasPage, !!ui.archive.error);
        }
        return;
      case "archiveAll":
        if (!ui.archive || !a) return;
        ui.archive.all = !ui.archive.all;
        choose(a.id);
        render();
        return loadMessages();
      case "removed":
        return navigate("inbox", { ...filterDefaults(), status: "removed" });
      case "aliasPage":
        return turnAddressPage(Number(param));
      case "alias": {
        const target = aliasPageRows()[Number(param)];
        if (!target) return;
        if (ui.aliasDraft != null) {
          cancelAliasSearch();
          $("aliasQuery").value = ui.filters.term;
        }
        if (ui.single && target.id === ui.selected && ui.prefetched && ui.list?.items) {
          ui.prefetched = false;
          ui.detail = true;
          return render();
        }
        if (!ui.single && target.id === ui.selected) {
          if (ui.pages.delayed) {
            ui.pages.reset();
            return loadAddressPage();
          }
          if (ui.read) return backInbox();
          if (ui.list?.error) return loadMessages();
          return;
        }
        choose(target.id);
        ui.detail = true;
        render();
        if ($("letters")) $("letters").scrollTop = 0;
        // 普通切换立即查询。旧地址还在加载时只保留最后一次选择，不等待旧请求完成。
        if (!ui.switching) return loadSelection();
        ui.searchTimer = setTimeout(loadSelection, 40);
        return;
      }
      case "aliases":
        ui.detail = false;
        ui.read = null;
        ui.detailVersion++;
        return render();
      case "filters":
        // 暂停本次归档的搜索，应用时合并查询，取消弹窗时只提交已输入的搜索词。
        if (ui.archive) clearTimeout(ui.aliasTimer);
        else applyAliasSearch();
        return filtersDialog();
      case "applyFilters":
        return applyAddressFilters();
      case "dropFilter":
        return dropFilter(param);
      case "clearFilters":
        return clearFilters();
      case "clearQuery":
        resetQuery();
        render();
        return searchMessages();
      case "nextPage":
        return searchMessages(ui.offset + pageSize);
      case "prevPage":
        return searchMessages(Math.max(0, ui.offset - pageSize));
      case "read":
        return readMessage(Number(param));
      case "deletePicked":
        return deleteDialog((ui.list?.items || []).filter(m => ui.picked.has(m.id)));
      case "deleteOne":
        return deleteDialog([ui.list?.items?.[Number(param)]].filter(Boolean));
      case "deleteOpen":
        return deleteDialog(ui.read && !ui.read.loading ? [ui.read.item] : []);
      case "clearPicked":
        ui.picked.clear();
        return updateSelection();
      case "confirmMailDelete":
        return deleteSelected(modal);
      case "backInbox":
        return backInbox();
      case "toggleText":
      case "toggleRemote": {
        if (!ui.read?.html || ui.mask) return;
        const field = action === "toggleText" ? "textOnly" : "remote";
        ui.read[field] = !ui.read[field];
        ui.read.single = undefined;
        return render();
      }
      case "saveRaw":
        return savePart();
      case "previewImage": {
        if (!ui.read || ui.mask) return;
        const button = $("mailZoom" + param);
        if (button) button.setAttribute("aria-expanded", String(button.getAttribute("aria-expanded") !== "true"));
        return;
      }
      case "savePart":
        return savePart(Number(param));
      case "copy": {
        if (!a?.email || a.directIssue) return;
        const current = ui;
        try {
          await navigator.clipboard.writeText(a.email);
          if (ui === current) tip("地址已复制。");
        } catch {
          if (ui === current) tip("复制失败，请手动选中地址复制。", true);
        }
        return;
      }
      case "receiveAll": {
        const direct = ui.aliases.get(param);
        if (isDirect(direct)) return receive(false, direct);
        return;
      }
      case "route":
        return routeDialog(owner(param));
      case "routeFrom":
        return routeDialog(owner(param), owner(param)?.receiveAccountId);
      case "routeLog":
        return routeRecord(Number(param));
      case "dismissRoute":
        return dismissRoute(Number(param));
      case "retryRoute":
        if (modal?.kind !== "route") return;
        await refresh(false, true);
        if (ui?.modal === modal) return routeDialog(owner(modal.sourceId), modal.cardId);
        return;
      case "applyRoute":
        return applyRoute(modal);
      case "checkRoute":
        return routeResult(modal, await call("receiveRouteStatus", { requestId: modal.requestId }));
      case "routeStatus":
      case "resumeRoute":
        return routeTaskAction(Number(param), action === "resumeRoute");
      case "receive":
        return receive();
      case "waitForMail":
        return receive(true);
      case "stopReceive":
      case "stopJob": {
        const accountId = action === "stopJob" ? modal.job?.accountId : param || receivingId(a);
        const jobId = action === "stopJob" ? modal.id : activeReceive(owner(accountId))?.id;
        if (!jobId || !writable() || ui.stopping.has(jobId)) return;
        const current = ui;
        current.stopping.add(jobId);
        render();
        try {
          await receiptTasks.cancel(jobId, accountId);
        } catch (e) {
          current.stopping.delete(jobId);
          if (current !== ui) return;
          render();
          throw e;
        }
        if (current === ui) return refresh(true, action === "stopReceive", accountId ? new Set([accountId]) : null);
        return;
      }
      case "dismiss": {
        const job = ui.data.jobs.find(j => j.accountId === (param || receivingId(a)) && j.kind === "RECEIVE");
        if (job) ui.dismissed.add(job.id);
        return render();
      }
      case "newMain":
        return newMainDialog();
      case "manage":
        return manageDialog(owner(param));
      case "directAuth":
        return openImap(owner(param));
      case "remove163":
        return bulkConfirm([m]);
      case "saveMain":
        return saveMain();
      case "addLater":
        return addMain(true);
      case "testImap":
        return verify(true);
      case "inboxAuth":
        return openImap(receiver(a));
      case "imap":
        return authDialog(m, "IMAP");
      case "service":
        return authDialog(owner(param), "SERVICE");
      case "authorize":
        return authDialog(m, "SERVICE");
      case "verify":
        return verify();
      case "resetCursor": {
        let result;
        try {
          result = await call("resetCursor", {
            accountId: m.id, revision: m.revision, uidValidity: modal.uidValidity, nextUid: modal.nextUid,
          });
        } finally {
          if (ui?.modal === modal) await refresh(false, true);
        }
        if (ui?.modal !== modal) return;
        const saved = { ...m, revision: result.revision ?? m.revision };
        if (result.needsReset) return rangeDialog(saved, result, modal.draft, modal.updated);
        if (modal.draft) return returnToManage(saved, modal.draft, "已确认起点，下次手动收取时生效。");
        closeDialog();
        return tip("已确认起点，下次手动收取时生效。");
      }
      case "bulkPage":
        return bulkDialog(null, Number(param), modal);
      case "bulk":
        if (!modal || modal.kind !== "bulk") return bulkDialog(param);
        if (param === "remove") return bulkConfirm();
        return changeAddresses(
          modal.rows.filter(v => modal.selection.has(v.id)),
          param,
          true
        );
      case "removeMain":
        return changeAddresses(modal.rows, "remove", true);
      case "restoreMain":
        return changeAddresses([modal.rows[Number(param)]], "restore");
      case "newAlias":
        return aliasDialog(param);
      case "aliasMode":
        modal.existing = param === "existing";
        return updateAliasForm();
      case "create":
        return createAlias();
      case "editAlias":
        return editAliasDialog(a);
      case "saveAlias":
        return saveAlias();
      case "clearAliasPicked":
        ui.aliasPicked.clear();
        return updateAliasSelection();
      case "changePickedAliases":
        applyAliasSearch();
        // 批次地址由后端分页，当前页不包含其他页已手动勾选的地址。
        if (ui.archive) return confirmAliases(Array.from(ui.aliasPicked, id => ui.aliases.get(id)), false);
        return confirmAliases(ui.visible.filter(row => ui.aliasPicked.has(row.id)), removedView());
      case "removeAlias":
        return confirmAliases([param == null ? modal?.alias : aliasPageRows()[Number(param)]], false);
      case "restoreAlias":
        return confirmAliases([param == null ? a : aliasPageRows()[Number(param)]], true);
      case "confirmRemove":
      case "confirmRestore":
        return applyAliasChange(modal, action === "confirmRestore");
      case "enableAlias":
        if (canChangeAlias(a) && !a.deletedAt) return changeAddresses([a], "enable");
        return;
      case "schedule":
        return scheduleDialog(owner(param));
      case "saveSchedule":
        return saveSchedule();
      case "deletePlan":
        return present(
          { kind: "deleteSchedule", account: m },
          "删除定时计划？",
          "warn",
          note("删除后将停止定时创建，已有地址和任务记录会保留。", "warn"),
          cancel + btn("确认删除", "deleteSchedule", "", "danger remove"),
          "short"
        );
      case "deleteSchedule":
        return saveSchedule(true);
      case "jobs":
        return jobsDialog();
      case "jobFilter":
        return jobsDialog(param);
      case "job":
        return jobDialog(param);
      case "jobPage":
        return jobDialog(modal.id, Number(param));
      case "import":
        return importDialog();
      case "preview":
        return preview();
      case "previewPage":
        return previewPage(modal, Number(param), modal.filter);
      case "sync":
        return pullDialog(owner(param));
      case "cloudLogin":
        return cloudLogin(owner(param));
      case "cloudFilter":
        return previewPage(modal, 0, param);
      case "showCloudAliases": {
        if (modal.kind !== "cloudDone") return;
        if (!ui.aliases.has(modal.aliasId)) await refresh(false);
        if (ui?.modal !== modal) return;
        closeDialog();
        leaveArchive();
        ui.tab = "inbox";
        ui.aliasPicked.clear();
        ui.filters = { ...filterDefaults(), owner: receivingId(ui.aliases.get(modal.aliasId)) || modal.accountId };
        choose(modal.aliasId);
        reconcile();
        ui.detail = false;
        render();
        return loadMessages();
      }
      case "loginIcloud":
        return submitCloudLogin(modal);
      case "applyPreview":
        return applyPreview();
      case "configureImport": {
        const account = owner(modal.accountId);
        return enabled(account) ? manageDialog(account) : navigate("masters");
      }
    }
  }
  async function clicked(e) {
    const button = e.target.closest("[data-mail]");
    if (!button || button.disabled) return;
    if (ui.modal?.busy) {
      if (ui.modal.pendingPull && button.dataset.mail === "close") closeDialog();
      return;
    }
    const [action, param] = button.dataset.mail.split(":");
    if (param != null && (action === "alias" || action === "removeAlias" || action === "restoreAlias")) {
      const row = button.closest?.(".alias-entry");
      if (row && (!button.isConnected || row.dataset.addressId !== aliasPageRows()[Number(param)]?.id)) return;
    }
    if (ui.modal?.kind === "verifyAccount" && action !== "close") return;
    if (
      ui.mask &&
      ![
        "close",
        "unmask",
        "inbox",
        "masters",
        "aliases",
        "alias",
        "aliasPage",
        "of",
        "archive",
        "archiveAll",
        "archiveRetry",
        "removed",
        "dropFilter",
        "clearFilters",
        "clearQuery",
        "nextPage",
        "prevPage",
        "reload",
        "dismiss",
        "stopReceive",
      ].includes(action)
    ) {
      maskDialog();
      return;
    }
    // 切换显隐只更新当前输入框，保留登录提示和键盘焦点。
    if (action === "toggleApplePassword") {
      if (ui.modal?.kind !== "cloudLogin") return;
      const input = $("mailApplePassword");
      setCloudPasswordVisible(input.type === "password");
      if (e.detail) input.focus({ preventScroll: true });
      return;
    }
    // 只读翻页仅禁用被点击的按钮，保留关闭弹窗与返回任务列表的操作。
    const modal = action === "jobPage" ? null : ui.modal,
      current = ui;
    const form = modal && ["saveMain", "addLater", "testImap", "verify", "loginIcloud", "applyRoute"].includes(action) && dialog().querySelector(".dialog-main");
    let waiting;
    if (modal) {
      modal.busy = true;
      if (form) form.inert = true;
      $("mailError").replaceChildren();
      dialog().setAttribute("aria-busy", "true");
      waiting = setTimeout(() => {
        if (current === ui && ui.modal === modal) {
          const status = {
            saveMain: "正在保存主邮箱…",
            addLater: "正在保存主邮箱…",
            testImap: "正在使用已保存的授权测试连接…",
            verify: "正在验证授权…",
            resetCursor: "正在核对新的收件起点…",
            preview: "请选择资料包，正在等待预览…",
            loginIcloud: "正在验证 Apple 账户…",
            confirmMailDelete: "正在删除本机邮件…",
            confirmRemove: "正在移除地址和本机邮件…",
            confirmRestore: "正在恢复地址…",
            applyPreview: "正在保存本机资料…",
            applyRoute: "正在更新本机收件关系…",
          };
          $("mailError").innerHTML = note(status[action] || "正在处理，请稍候…");
        }
      }, 300);
    }
    // 地址行会被复用。即使前一次查询仍在途，也可立即切回此行。
    const disable = action !== "alias" && action !== "aliasPage";
    if (disable) button.disabled = true;
    try {
      await dispatch(action, param);
    } catch (e) {
      if (current === ui) fail(e);
    } finally {
      clearTimeout(waiting);
      if (disable && action !== "applyRoute" && button.isConnected) button.disabled = false;
      if (current === ui && modal) {
        modal.busy = false;
        if (form) form.inert = false;
        if (modal === ui.modal) secretButton();
        if (modal === ui.modal || !ui.modal?.busy) dialog().removeAttribute("aria-busy");
        if (modal === ui.modal && $("mailError").querySelector(".note:not(.bad,.warn,.good)"))
          $("mailError").replaceChildren();
      }
    }
  }

  function manualRefresh(...args) {
    if (!args.length && ui) clearRouteNotices();
    return refresh(...args);
  }
  window.MailUI = Object.freeze({ open, close, refresh: manualRefresh, context, setMasterView, renderMasterPage, ico, esc });
})();
