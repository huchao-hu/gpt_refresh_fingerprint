// 总览只查询当前地址和一页候选项，不创建邮箱管理页或加载邮件列表。
(() => {
  "use strict";
  const { ico, esc } = window.MailUI;
  const { addressKey } = window.MailModel;
  const tasks = window.MailReceive;
  const root = () => document.getElementById("overviewMail");
  const el = id => document.getElementById("om" + id);
  const pageSize = 50;
  const provider = (service, direct) => ({
    DUCK: direct ? "QQ" : "Duck", QQ: "QQ", ICLOUD: "iCloud", NETEASE163: "网易 163",
  })[service] || "邮箱";
  const display = a => a.email || (a.receiverRegisteredEmail ? "登记邮箱 " + a.receiverRegisteredEmail : a.label || "收件地址待配置");
  const route = a => a.direct ? provider(a.service, true) + " · 主邮箱直收" :
    `${provider(a.service, false)} 隐私地址 → ${provider(a.receiverService, true)} ${a.receiverEmail || "收件地址待配置"}`;

  // 只跨页面保留手选 ID 与账号切换标记。地址、计时器和列表均属于当前可见会话。
  let account, transition, manual, view, maskedJobId;
  let actionVersion = 0;
  function olderTransition(id) {
    if (!transition) return false;
    const [session, seq] = id.split(":");
    const [lastSession, lastSeq] = transition.split(":");
    return session === lastSession && Number(seq) < Number(lastSeq);
  }
  function latest(read) {
    let next, inFlight;
    async function drain() {
      try {
        while (next) {
          const request = next;
          next = null;
          await read(request);
        }
      } finally {
        inFlight = null;
      }
    }
    return request => {
      next = request;
      return inFlight ||= drain();
    };
  }
  const readSummary = latest(loadSummary), readPage = latest(loadPage);
  const isCurrent = v => view === v && !!v;
  const active = v => v.data?.activeJob || (v.masked && tasks.running(v.data?.trackedJob) ? v.data.trackedJob : null)
    || tasks.pending.get(v.data?.selected?.receiverId) || (v.masked && tasks.pending.get(v.pendingReceiver));
  const readOnly = v => v.conflict || v.data?.readOnly;
  function notice(v, text, error = false) {
    if (!isCurrent(v)) return;
    clearTimeout(v.noticeTimer);
    el("Notice").innerHTML = text ? `<div class="om-message${error ? " om-error" : ""}">
      ${ico(error ? "info" : "ok")}<span role="status">${esc(text)}</span>
      <button data-ov="dismiss" aria-label="关闭收件提示">${ico("x")}</button></div>` : "";
    if (text && !error) v.noticeTimer = setTimeout(() => notice(v, ""), 5000);
  }
  function stopClock(v) {
    clearTimeout(v.clock);
    clearTimeout(v.check);
  }
  function paintClock(v, job) {
    const clock = el("Clock");
    if (!clock) return;
    const ms = tasks.remainingMs(job);
    clock.textContent = Math.ceil(ms / 1000) + " 秒";
    el("Bar").style.width = ms / 600 + "%";
    if (ms) v.clock = setTimeout(() => paintClock(v, job), ms % 1000 || 1000);
  }
  function actions(v, a, job) {
    if (job) {
      const stopping = v.stopping === job.id && !!job.id;
      const other = !v.masked && job.aliasId !== a?.id;
      const text = job.wait ? (other ? "原地址等待中" : "等待中") : other ? "原地址收取中" : "正在收件";
      const label = job.wait ? (other ? "停止原等待" : "停止等待") : other ? "停止原收件" : "停止收件";
      const checked = job.progress?.checked;
      return `<div class="om-running"><div>${text}${job.wait ? '<b role="timer" id="omClock"></b>' : ""}</div>
        ${job.wait ? '<div class="om-track"><div id="omBar"></div></div>' :
          `<small id="omProgress">${checked ? "已检查 " + esc(checked) + " 封" : "正在检查新邮件…"}</small>`}</div>
        <button class="om-btn om-stop" data-ov="stop" ${!job.id || readOnly(v) || stopping ? "disabled" : ""}>
          ${ico("stop", 14)}${stopping ? "正在停止" : label}</button>`;
    }
    if (v.failed || v.data?.availability === "unavailable")
      return '<button class="om-btn" data-ov="retry">重新加载</button>';
    if (a?.blockedReason && !readOnly(v))
      return `<button class="om-btn" data-ov="configure">管理收件邮箱${ico("next")}</button>`;
    if (v.data?.availability === "empty" && !v.masked)
      return '<button class="om-btn" data-ov="manage">管理主邮箱</button>';
    const disabled = !a || readOnly(v) || v.masked ? "disabled" : "";
    return `<button class="om-btn" data-ov="wait" ${disabled}>${ico("timer")}等待新邮件</button>
      <button class="om-btn om-primary" data-ov="receive" ${disabled}>${ico("receive")}收取新邮件</button>`;
  }
  function explain(v, a) {
    if (v.changing) return "正在同步账号信息…";
    if (v.masked) return "隐私打码已开启，关闭后可选择地址和收件。";
    if (v.failed || v.data?.availability === "unavailable") return "邮箱数据暂不可用，请稍后重试。";
    if (v.data?.availability === "busy") return "邮箱正在初始化或被占用，请稍后重试。";
    if (!v.data) return "正在读取本地邮箱…";
    if (v.data.availability === "empty") return "尚未添加主邮箱";
    if (readOnly(v)) return "当前窗口只读，请在主窗口收件。";
    if (a) return a.blockedReason || route(a);
    if (manual === null) return "原收件地址已不可用，请重新选择。";
    if (v.data.match === "ambiguous") return "存在多个匹配项，请手动选择。";
    return v.email ? "未匹配当前账号，可手动选择其他地址。" : "当前没有可匹配的登录邮箱，可手动选择。";
  }
  function render(v) {
    if (!isCurrent(v)) return;
    stopClock(v);
    const a = v.data?.selected, job = active(v);
    const canPick = !v.masked && !v.changing && v.data?.availability === "ready";
    const mode = manual ? "手动选择" : a ? "跟随当前账号" : "未选择";
    const counts = v.data?.availability === "unavailable" ? null : v.data?.counts;
    const focused = document.activeElement;
    const keep = el("Summary").contains(focused) && focused?.dataset.ov;
    el("Summary").innerHTML = `<div class="om-nav">
      <span class="om-icon">${ico("letter", 21)}</span><div>
        <button data-ov="manage" class="om-title">邮箱管理${ico("next")}</button>
        <div class="om-counts">主邮箱 <b>${esc(counts?.masters ?? "—")}</b><span>隐私邮箱 <b>${esc(counts?.aliases ?? "—")}</b></span></div>
      </div></div>
      <div class="om-target"><div class="om-line">收件地址
        ${canPick ? `<span class="om-mode${manual || !a ? " om-manual" : ""}">${mode}</span>` : ""}
        ${canPick && manual !== undefined ? '<button data-ov="follow">' + (v.email ? "恢复跟随" : "清除选择") + '</button>' : ""}
        ${a ? `<span class="om-unread">未读 ${esc(a.unread)} 封</span><button data-ov="inbox">查看邮件${ico("next", 13)}</button>` : ""}
      </div>
      <button class="om-change" data-ov="pick" aria-expanded="${!!v.picker}" aria-controls="omPicker" ${canPick ? "" : "disabled"}>
        <strong>${esc(a ? display(a) : v.masked ? "••••••@••••.•••" : v.changing || (!v.data && !v.failed) ? "正在加载…" : "请选择收件地址")}</strong>
        <span>切换邮箱${ico("next", 14)}</span>
      </button><div class="om-route">${esc(explain(v, a))}</div></div>
      <div class="om-actions">${actions(v, a, job)}</div>`;
    if (keep) el("Summary").querySelector(`[data-ov="${keep}"]`)?.focus({ preventScroll: true });
    if (v.restoreFocus && canPick) {
      if (document.activeElement === document.body) el("Summary").querySelector('[data-ov="pick"]')?.focus();
      v.restoreFocus = false;
    }
    if (job?.wait) paintClock(v, job);
    if (job?.id && !tasks.pending.has(job.accountId)) {
      const delay = job.wait && job.wait.deadline > Date.now() ? job.wait.deadline - Date.now() + 300 : 10000;
      v.check = setTimeout(() => refreshSummary(v), v.stopping ? 1500 : delay);
    }
  }

  function refreshSummary(v) {
    if (!isCurrent(v) || v.changing || !v.ready) return;
    clearTimeout(v.retry);
    return readSummary({ v, version: ++v.version });
  }
  async function loadSummary({ v, version }) {
    const valid = () => isCurrent(v) && version === v.version;
    if (!valid()) return;
    const args = v.masked ? { masked: true } : manual ? { aliasId: manual } :
      manual !== null && v.email ? { email: v.email } : {};
    if (v.tracked) args.jobId = v.tracked;
    let data;
    try {
      data = await tasks.invoke("dashboardSummary", args);
    } catch {
      if (!valid()) return;
      v.failed = true;
      v.data = null;
      closePicker(v);
      render(v);
      return;
    }
    if (!valid()) return;
    v.failed = false;
    if (data.availability === "busy") {
      if (v.attempts < 3) v.retry = setTimeout(() => refreshSummary(v), [250, 750, 1800][v.attempts++]);
      else v.failed = true;
      v.data = null;
      closePicker(v);
      render(v);
      return;
    }
    v.attempts = 0;
    if (data.availability !== "ready") closePicker(v);
    if (!v.masked && data.match === "missing") manual = null;
    const tracked = data.trackedJob;
    if (data.activeJob?.id === v.data?.activeJob?.id && data.activeJob &&
        v.data?.activeJob?.progress?.checked > (data.activeJob.progress?.checked || 0)) {
      data.activeJob.progress = v.data.activeJob.progress;
    }
    v.data = data;
    if (data.activeJob) v.tracked = data.activeJob.id;
    else if (tracked && !tasks.running(tracked)) v.tracked = null;
    if (v.stopping && v.stopping !== active(v)?.id) v.stopping = null;
    render(v);
    if (tracked && !tasks.running(tracked) && !data.activeJob && !v.masked && tracked.id === args.jobId &&
        tracked.id !== v.lastReceipt && tracked.aliasId === data.selected?.id && tracked.accountId === data.selected.receiverId) {
      v.lastReceipt = tracked.id;
      await result(v, tracked);
    }
  }
  async function result(v, job) {
    const action = actionVersion;
    if (job.state === "TIMED_OUT") return notice(v, "已等满 60 秒，暂未收到新邮件。");
    if (job.state === "CANCELLED") return notice(v, "已停止，已收邮件和进度均已保留。");
    if (job.state !== "SUCCEEDED") {
      const title = job.state === "PARTIAL" ? "部分邮件已收取" : "收件已中断";
      return notice(v, title + "，" + (job.summary || "请在邮箱管理中查看任务记录。"), true);
    }
    if (job.wait) return notice(v, `收到 ${job.wait.matched} 封新邮件，已结束等待。`);
    try {
      const { count } = await tasks.invoke("jobDetail", { jobId: job.id, aliasId: job.aliasId });
      if (action === actionVersion) notice(v, count ? `此地址新增 ${count} 封邮件。` : "此地址暂无新邮件。");
    } catch {
      if (action === actionVersion) notice(v, "收件已结束，可在邮箱管理中查看结果。");
    }
  }

  function closePicker(v, focus = false) {
    if (!v.picker) return;
    clearTimeout(v.picker.timer);
    v.picker = null;
    el("Picker").replaceChildren();
    el("Picker").hidden = true;
    const trigger = root().querySelector('[data-ov="pick"]');
    trigger?.setAttribute("aria-expanded", "false");
    if (focus) trigger?.focus();
  }
  function togglePicker(v) {
    if (v.picker) return closePicker(v, true);
    if (v.masked || v.data?.availability !== "ready") return;
    v.picker = { kind: "all", query: "", page: 0, version: 0 };
    const panel = el("Picker");
    panel.hidden = false;
    panel.innerHTML = `<div class="om-toolbar">
      <label>${ico("search")}<input id="omSearch" type="search" autocomplete="off" spellcheck="false" maxlength="160"
        placeholder="搜索邮箱地址或标签" aria-label="搜索邮箱地址或标签"></label>
      <div class="om-filters" role="group" aria-label="地址类型">
        <button data-ov="kind" data-kind="all" aria-pressed="true">全部</button>
        <button data-ov="kind" data-kind="main" aria-pressed="false">主邮箱直收</button>
        <button data-ov="kind" data-kind="alias" aria-pressed="false">隐私地址</button></div>
      <button data-ov="pick" aria-label="收起地址选择">${ico("x", 18)}</button></div>
      <div id="omItems" class="om-items"></div>
      <div class="om-pages"><span id="omTotal" role="status"></span>
        <button data-ov="prev" aria-label="上一页" disabled>${ico("prev")}</button>
        <span id="omNumber"></span><button data-ov="next" aria-label="下一页" disabled>${ico("next")}</button>
      </div>`;
    root().querySelector('[data-ov="pick"]').setAttribute("aria-expanded", "true");
    el("Search").focus();
    queryPage(v, 0);
  }
  function queryPage(v, page, delay = 0, background = false) {
    const p = v.picker;
    if (background && p.version !== p.shown) return;
    clearTimeout(p.timer);
    p.page = Math.max(0, page);
    const version = ++p.version;
    el("Items").setAttribute("aria-busy", "true");
    const request = () => readPage({ v, p, version, background });
    if (delay) p.timer = setTimeout(request, delay);
    else request();
  }
  const option = (a, v) => {
    const selected = a.id === v.data?.selected?.id;
    const current = v.email && addressKey(a.email) === v.email;
    return `<button data-ov="select" data-id="${esc(a.id)}" aria-pressed="${selected}">
      <span class="om-item-title"><strong>${esc(display(a))}</strong>
        ${current ? '<span class="om-mode">当前账号</span>' : ""}
        ${selected ? '<b>已选</b>' : ""}</span>
      <span>${esc([a.label, route(a)].filter(Boolean).join(" · "))}</span>
      ${a.blockedReason ? `<small>${esc(a.blockedReason)}</small>` : ""}</button>`;
  };
  async function loadPage({ v, p, version, background }) {
    const valid = () => isCurrent(v) && v.picker === p && p.version === version;
    if (!valid()) return;
    let result;
    try {
      result = await tasks.invoke("dashboardAddresses", {
        kind: p.kind, query: p.query, offset: p.page * pageSize, limit: pageSize,
        selectedId: v.data.selected?.id,
      });
    } catch { /* 不将底层异常或库路径写入界面 */ }
    if (!valid()) return;
    const list = el("Items"), panel = el("Picker");
    const ok = result?.availability === "ready" || result?.availability === "empty";
    const pages = ok ? Math.max(1, Math.ceil(result.total / pageSize)) : 1;
    if (p.page >= pages && ok) return queryPage(v, pages - 1);
    p.pages = pages;
    p.shown = version;
    const scroll = background ? list.scrollTop : 0;
    const focus = background && list.contains(document.activeElement) && document.activeElement?.dataset.id;
    list.innerHTML = !ok ? '<button data-ov="reload">暂时无法读取地址，点击重试</button>' :
      result.items.map(a => option(a, v)).join("") || "<span>没有符合条件的收件地址</span>";
    list.setAttribute("aria-busy", "false");
    list.scrollTop = scroll;
    if (focus) Array.from(list.querySelectorAll("[data-id]")).find(btn => btn.dataset.id === focus)?.focus({ preventScroll: true });
    el("Total").textContent = ok ? `共 ${result.total} 个地址` : "";
    el("Number").textContent = ok ? `${p.page + 1} / ${pages}` : "";
    panel.querySelector('[data-ov="prev"]').disabled = !ok || !p.page;
    panel.querySelector('[data-ov="next"]').disabled = !ok || p.page + 1 >= pages;
  }
  function input(event) {
    const p = view?.picker;
    if (!p || event.target.id !== "omSearch") return;
    if (event.isComposing) {
      clearTimeout(p.timer);
      p.version++;
      return;
    }
    p.query = event.target.value.trim();
    queryPage(view, 0, 130);
  }
  async function receive(v, wait) {
    const a = v.data?.selected;
    if (!a || v.masked || readOnly(v) || a.blockedReason || active(v)) return;
    const entry = tasks.submit(a.receiverId, a.id, wait, true);
    if (!entry) return;
    const action = ++actionVersion;
    const current = () => isCurrent(v) && action === actionVersion &&
      v.data?.selected?.id === a.id && v.data.selected.receiverId === a.receiverId;
    notice(v, "");
    closePicker(v);
    v.tracked = entry.id;
    render(v);
    try {
      const reservation = await entry.submitted;
      if (current()) v.tracked = reservation.jobId;
    } catch (e) {
      const message = String(e?.message || e);
      if (current()) notice(v, message.includes("收件主邮箱已更改") ?
        "收件主邮箱已更改，请核对新的收件地址后重新点击。" : "未能确认本次提交，请在邮箱管理中核对任务状态。", true);
    } finally {
      try {
        await refreshSummary(v);
      } finally {
        tasks.release(entry, !isCurrent(v));
        if (isCurrent(v)) render(v);
      }
    }
  }
  async function stop(v) {
    const job = active(v);
    if (!job?.id || readOnly(v) || v.stopping === job.id) return;
    const action = actionVersion;
    v.stopping = job.id;
    render(v);
    try {
      await tasks.cancel(job.id, job.accountId || v.pendingReceiver);
    } catch {
      if (action === actionVersion && v.stopping === job.id) {
        v.stopping = null;
        notice(v, "停止请求未确认，请查看任务状态。", true);
      }
    }
    await refreshSummary(v);
  }
  function click(event) {
    const v = view, button = event.target.closest("[data-ov]");
    if (!v || !button || button.disabled) return;
    const a = v.data?.selected, p = v.picker, action = button.dataset.ov;
    if (action === "manage") return v.openMail();
    if (action === "retry") return refreshSummary(v);
    if (action === "stop") return stop(v);
    if (action === "dismiss") return notice(v, "");
    if (v.masked || v.changing) return;
    switch (action) {
      case "pick": return togglePicker(v);
      case "select":
      case "follow":
        if (action === "select" && (!p || p.shown !== p.version || !button.dataset.id)) return;
        manual = action === "select" ? button.dataset.id : undefined;
        v.restoreFocus = true;
        closePicker(v);
        actionVersion++;
        notice(v, "");
        v.data = null;
        v.tracked = null;
        v.stopping = null;
        render(v);
        return refreshSummary(v);
      case "kind":
        p.kind = button.dataset.kind;
        for (const btn of el("Picker").querySelectorAll("[data-kind]"))
          btn.setAttribute("aria-pressed", String(btn === button));
        return queryPage(v, 0);
      case "prev": return queryPage(v, p.page - 1);
      case "next": return queryPage(v, Math.min(p.pages - 1, p.page + 1));
      case "reload": return queryPage(v, p.page);
      case "inbox": if (a) v.openMail({ aliasId: a.id }); break;
      case "configure":
        if (a && !readOnly(v)) v.openMail({ accountId: a.manageId || a.receiverId });
        break;
      case "receive": case "wait": return receive(v, action === "wait");
    }
  }
  function changed(v, event) {
    if (!isCurrent(v) || !event) return;
    const job = active(v);
    if (event.kind === "RECEIVE_PROGRESS") {
      if (!job || job.id !== event.jobId || job.wait || !event.progress ||
          event.sequence <= (job.progress?.checked ?? -1)) return;
      job.progress = event.progress;
      const progress = el("Progress");
      if (progress) progress.textContent = `已检查 ${event.progress.checked} 封`;
      if (v.check) {
        clearTimeout(v.check);
        v.check = setTimeout(() => refreshSummary(v), 10000);
      }
      return;
    }
    if (event.kind === "RECEIVE" && event.jobId !== v.tracked &&
        event.accountId !== v.data?.selected?.receiverId) return;
    clearTimeout(v.changeTimer);
    v.changeTimer = setTimeout(() => {
      refreshSummary(v);
      if (v.picker) queryPage(v, v.picker.page, 0, true);
    }, 70);
  }
  async function listen(v) {
    const events = window.__TAURI__?.event;
    if (events?.listen) {
      try {
        const unsubscribe = await events.listen("mail-job-changed", ({ payload }) => changed(v, payload));
        if (!isCurrent(v)) return unsubscribe();
        v.unsubscribe = unsubscribe;
      } catch {
        notice(v, "任务通知不可用，请手动刷新查看最新状态。", true);
      }
    }
    if (!isCurrent(v)) return;
    v.ready = true;
    refreshSummary(v);
  }
  function dispose() {
    const v = view;
    if (!v) return;
    view = null;
    stopClock(v);
    clearTimeout(v.retry);
    clearTimeout(v.noticeTimer);
    clearTimeout(v.changeTimer);
    clearTimeout(v.picker?.timer);
    v.unsubscribe?.();
    v.release?.();
    const host = root();
    host.onclick = host.oninput = host.oncompositionend = host.onkeydown = null;
    host.replaceChildren();
  }
  function update({ snapshot, identity, privacy, visible, openMail }) {
    const { key, changing } = identity;
    const event = snapshot?.accountTransition;
    const switched = !changing && key && event?.current === key && event.previous && event.previous !== key &&
      event.id && event.id !== transition && !olderTransition(event.id);
    if (!changing) {
      if (account !== key || switched) {
        manual = undefined;
        maskedJobId = undefined;
      }
      account = key;
      if (switched) transition = event.id;
    }
    // 打码时从托盘回来也应能停止原等待，只保留任务编号，不留地址和回执。
    if (!privacy) maskedJobId = undefined;
    else if (view && !switched && view.key === key) maskedJobId = active(view)?.id || view.tracked;
    if (!visible || !snapshot) return dispose();
    const email = !privacy && key ? addressKey(snapshot.currentEmail) : "";
    const masked = !!privacy, conflict = !!snapshot.singletonConflict;
    if (!switched && view && view.key === key && view.changing === changing && view.email === email &&
        view.masked === masked && view.conflict === conflict) return;
    const previous = view && masked && !switched && view.key === key && active(view);
    dispose();
    const v = view = { key, changing, email, masked, conflict, openMail, version: 0, attempts: 0,
      pendingReceiver: previous?.accountId, tracked: maskedJobId };
    const host = root();
    host.innerHTML = `<section class="ov-card om-card" aria-label="邮箱概览">
       <div id="omSummary"></div><div id="omNotice"></div>
       <section id="omPicker" aria-label="切换收件地址" hidden></section></section>`;
    host.onclick = click;
    host.oninput = host.oncompositionend = input;
    host.onkeydown = e => {
      if (e.key === "Escape" && !e.isComposing && view?.picker) {
        e.preventDefault();
        closePicker(view, true);
      }
    };
    render(v);
    if (changing) return;
    v.release = tasks.subscribe(() => refreshSummary(v));
    listen(v);
  }
  function refresh() {
    if (!view) return;
    refreshSummary(view);
    if (view.picker) queryPage(view, view.picker.page, 0, true);
  }
  window.OverviewMail = Object.freeze({ update, refresh });
})();
