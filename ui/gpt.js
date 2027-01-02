(() => {
  "use strict";
  const root = document.getElementById("panel-gpt");
  const M = window.GptModel;
  const {esc, icon, btn, fields, actions, safeText, card, receipt} = window.GptView;
  const api = (action, data = {}) => window.__TAURI__.core.invoke("gpt_command", { request: { action, ...data } });
  const find = id => id && state.items.find(a => a.id === id && !a.damaged);
  const $ = selector => root.querySelector(selector);
  const pageSize = 20;
  const state = {
    generation: 0, items: [], total: 0, matched: 0, damaged: 0, selected: new Map(), query: "", filter: "",
    scope: null, selectionVersion: 0,
    page: 1, pages: 1, view: "grid", busy: false, syncingBatch: false, sessionBusy: "", logoutCount: 0,
    stage: "", stageId: "", report: null, batchReport: null, failureView: null,
    active: false, privacy: true, links: null,
    error: "", loading: false, conflict: false, locked: false,
    get readOnly() { return this.conflict || this.locked; },
  };
  const revealed = new Map();
  let copyVersion = 0, composing = false;
  const message = err => typeof err === "string" ? err : "操作未完成，请重试";
  const toast = (text, bad = false) => { if (state.active) showToast(text, bad ? "err" : "ok"); };
  const core = {root, $, state, api, find, draw, selection, batchLocked, previewSelection, syncFailureCount, conceal, message, toast, pageSize,
    scheduleIdleRelease, listen: () => tasks.listen(), get dialogs() { return dialogs; }};
  const page = window.createGptPage(core);
  const tasks = window.createGptTasks(core,page);
  const dialogs = window.createGptDialogs(core,page,tasks.run);
  const {changePage, refresh, search, resetSelection, dismissIssue} = page;
  const {dismiss, editor, showDetails, connection, matchEmail, error, subscriptions} = dialogs;

  function hideField(field) {
    const { el, mask, button, timer } = revealed.get(field);
    revealed.delete(field);
    if (!el) return; // 正在读取，迟到的结果将被丢弃。
    clearTimeout(timer);
    el.textContent = mask;
    el.classList.remove("gp-shown");
    button.innerHTML = icon("eye");
    button.setAttribute("aria-label",button.title = "查看"+fields[field]);
  }
  function conceal() {
    copyVersion++;
    for (const field of revealed.keys()) hideField(field);
  }
  function maskAll() { conceal(); dialogs.mask(); }
  window.addEventListener("blur", maskAll);
  document.addEventListener("visibilitychange", () => {
    subscriptions.progress.visibility();
    if (document.hidden) maskAll();
    else subscriptions.tick();
  });
  // 只复用固定标记，不保留离页后的控件、账号和输入内容。
  let shellHTML;
  function shell() {
    shellHTML ??= `<div class="gp-toolbar">
      <label class="gp-search">${icon("search")}<input type="search" aria-label="搜索账号" placeholder="搜索邮箱或备注"></label>
      <select aria-label="筛选账号状态"><option value="">全部状态</option>
        ${Object.entries(M.labels).map(([v,k]) => `<option value="${v}">${k}</option>`).join("")}
      </select>
      <div class="gp-switch" role="group" aria-label="显示方式">
        ${btn("grid","卡片","grid","",false,'title="卡片" aria-label="卡片"')}${btn("list","列表","list","",false,'title="列表" aria-label="列表"')}</div>
      <div id="gp-actions" role="group" aria-label="批量操作">
        ${btn("batch-login","批量登录","login","gp-task",true)}
        ${btn("batch-token","批量检查 Token","safe","gp-task",true)}
        ${btn("batch-trial","批量检查试用","gift","gp-task",true)}
      </div>
      <div class="gs-toolbar">
        ${btn("add","添加账号","add","gp-primary")}
        ${btn("subscription-settings","","gear","gs-gear",false,'title="GPT 账号设置" aria-label="GPT 账号设置" aria-haspopup="dialog"')}
      </div>
    </div>
    <div id="gp-session-notice" role="status"></div>
    <div id="gs-notice" role="status"></div>
    <div id="gp-task-notice"></div>
    <div id="gp-report"></div>
    <div class="gp-selection">
      <span id="gp-scope" hidden></span>
      <label><input type="checkbox" id="gp-all"><span id="gp-all-label">全选本页</span></label><span id="gp-count"></span>
      ${btn("scope-menu","跨页全选","down","",false,'aria-haspopup="dialog" aria-controls="gp-scope-menu" aria-expanded="false"')}
      <div class="gs-menu" id="gp-scope-menu" role="dialog" aria-label="跨页全选" popover="auto">
        <button type="button" class="gs-choice" data-act="scope-filtered">${icon("search")}全选当前筛选结果
          <small id="gp-scope-matched"></small></button>
        <button type="button" class="gs-choice" data-act="scope-all">${icon("layers")}全选全部账号
          <small id="gp-scope-outside">含筛选外</small></button>
      </div>
      ${btn("batch-back","返回原列表","prev","gp-link",false,"hidden")}
    </div>
    <div id="gp-records"></div><div id="gp-pager"></div>
    <dialog class="gp-dialog" aria-labelledby="gp-heading"></dialog>`;
    root.innerHTML = shellHTML;
    $("#gp-scope-menu").addEventListener("beforetoggle",e => {
      $(".gp-selection [data-act=scope-menu]").setAttribute("aria-expanded",String(e.newState === "open"));
    });
    dialogs.mount();
    $(".gp-search input").value = state.query;
    $(".gp-toolbar select").value = state.filter;
    applyView();
  }
  // 卡片和列表共用相同的账号内容，切换布局时不重建整页控件。
  function applyView() {
    $("#gp-records").className = state.view === "grid" ? "gp-grid" : "gp-list";
    root.querySelectorAll(".gp-switch button").forEach(b => b.setAttribute("aria-pressed",String(b.dataset.act === state.view)));
  }
  function selectedCount() {
    return state.scope?.total ?? state.selected.size;
  }
  function selectionLocked() {
    return M.actionsLocked(state) || page.reviewing || state.loading || !!state.error;
  }
  let previewVersion;
  function batchLocked() {
    return selectionLocked() || previewVersion === state.selectionVersion;
  }
  // 全选统计和确认框共用同一个预览。允许手动改选，失效的成功或失败都不能影响新名单。
  async function previewSelection(kind,scope,rosterOnly = false) {
    if (batchLocked()) return;
    const version = previewVersion = state.selectionVersion;
    selection(state.items,state.matched);
    try {
      const result = await api("batchPreview",{kind,scope,rosterOnly});
      if (state.active && version === state.selectionVersion && !selectionLocked()) return result;
    } catch (err) {
      if (state.active && version === state.selectionVersion) throw err;
    } finally {
      if (previewVersion === version) {
        previewVersion = undefined;
        if (state.active && version === state.selectionVersion) selection(state.items,state.matched);
      }
    }
  }
  function selection(rows, total) {
    rows = rows.filter(M.selectable);
    const all = $("#gp-all"), count = selectedCount(), across = state.scope;
    const here = rows.filter(a => M.isSelected(a,state)).length;
    const locked = selectionLocked();
    all.disabled = (!across && !rows.length) || locked;
    all.checked = !!count && (!!across || (rows.length > 0 && here === rows.length));
    all.indeterminate = !across && !!here && here < rows.length;
    $("#gp-all-label").textContent = across ? (across.mode === "all" ? "全选全部账号" : "全选当前筛选结果") : "全选本页";
    const filtered = !!state.failureView;
    const scope = $("#gp-scope");
    scope.hidden = !filtered;
    if (filtered) scope.textContent = "本批失败 " + (state.batchReport.scope ? total :
      state.batchReport.counts.failed).toLocaleString("zh-CN");
    $(".gp-selection [data-act=batch-back]").hidden = !filtered;
    $("#gp-count").textContent = state.error ? "账号数量暂不可用" : state.loading ? "正在读取账号…" :
      state.readOnly ? "只读窗口" : across ? `已选 ${count.toLocaleString("zh-CN")} 个可选账号` : filtered ?
      `本页可选 ${rows.length} · 已选 ${count}${count > here ? "（含其他页 " + (count-here) + " 个）" : ""}` : count ?
      `已选 ${count} 个${count > here ? "（含其他页 " + (count - here) + " 个）" : ""}` :
      (state.query.trim() || state.filter ? `匹配 ${total} / ` : "") + `共 ${state.total} 个账号`;
    if (!filtered && state.damaged) $("#gp-count").textContent += ` · 已隔离 ${state.damaged} 个`;
    const range = $(".gp-selection [data-act=scope-menu]");
    range.hidden = filtered || !state.total;
    range.disabled = batchLocked();
    const disabled = !count || range.disabled;
    for (const action of ["batch-login","batch-token","batch-trial"]) $("#gp-actions [data-act="+action+"]").disabled = disabled;
    root.querySelectorAll("[data-pick]").forEach(el => {
      const a = find(el.dataset.pick);
      el.checked = M.isSelected(a,state);
      el.disabled = locked || !M.selectable(a);
    });
  }
  function openScopeMenu(button) {
    if (batchLocked() || state.failureView) return;
    const menu = $("#gp-scope-menu");
    if (menu.matches(":popover-open")) { menu.hidePopover(); return; }
    const filtered = !!(state.query.trim() || state.filter);
    const option = menu.querySelector("[data-act=scope-filtered]");
    option.hidden = !filtered;
    $("#gp-scope-matched").textContent = `${state.matched.toLocaleString("zh-CN")} 个匹配`;
    $("#gp-scope-outside").hidden = !filtered;
    option.setAttribute("aria-pressed",String(state.scope?.mode === "filtered"));
    const all = menu.querySelector("[data-act=scope-all]");
    all.setAttribute("aria-pressed",String(state.scope?.mode === "all"));
    menu.showPopover();
    const anchor = button.getBoundingClientRect();
    menu.style.left = Math.max(8,Math.min(anchor.left,window.innerWidth-menu.offsetWidth-8))+"px";
    menu.style.top = (anchor.bottom + menu.offsetHeight + 6 <= window.innerHeight ?
      anchor.bottom+6 : Math.max(8,anchor.top-menu.offsetHeight-6))+"px";
    (filtered ? option : all).focus();
  }
  async function selectScope(mode) {
    if (batchLocked() || state.failureView || !state.total) return;
    const version = ++state.selectionVersion;
    const request = mode === "all" ? {} : {query:state.query,filter:state.filter || null};
    const menu = $("#gp-scope-menu");
    menu.hidePopover();
    $(".gp-selection [data-act=scope-menu]").focus();
    const preview = await previewSelection("token",request,true);
    if (!preview || version !== state.selectionVersion || !state.active || batchLocked()) return;
    if (preview.total === 0) {
      resetSelection();
      selection(state.items,state.matched);
      toast("这个范围内没有可勾选的账号");
      return;
    }
    if (typeof preview.roster !== "string" || !preview.roster ||
        !Number.isSafeInteger(preview.total) || preview.total < 0 ||
        preview.total > (mode === "all" ? state.total : state.matched)) {
      page.invalidateScope();
      selection(state.items,state.matched);
      return;
    }
    resetSelection();
    state.scope = {mode,request,total:preview.total,roster:preview.roster,excluded:new Set()};
    conceal();
    selection(state.items,state.matched);
  }
  function drawPager() {
    const {matched:total,page:current,pages} = state;
    $("#gp-pager").innerHTML = pages <= 1 ? "" : `<span>共 ${total} 条</span>${btn("prev","上一页","prev","",current===1)}
      ${current} / ${pages} ${btn("next","下一页","next","",current===pages)}`;
  }
  // 本批失败增加时只更新页数和总数，不重绘已读到的卡片。
  function syncFailureCount() {
    if (!state.failureView || state.loading || state.error) return;
    const total = M.failureCount(state.batchReport);
    if (state.matched === total || (state.batchReport.scope && state.matched > total)) return;
    state.matched = total;
    $("#gp-scope").textContent = "本批失败 " + total.toLocaleString("zh-CN");
    const pages = Math.max(1,Math.ceil(total/pageSize));
    if (pages !== state.pages) {
      state.pages = pages;
      drawPager();
    } else if (pages > 1) $("#gp-pager span").textContent = "共 "+total+" 条";
  }
  function draw(changedId) {
    if (!state.active) return;
    conceal();
    const { items:rows, matched:total, page:current, pages } = state;
    const q = $(".gp-search input");
    q.disabled = state.privacy || !!state.failureView;
    q.placeholder = state.privacy ? "隐私模式已开启" : state.failureView ? "正在查看本批失败账号" : "搜索邮箱或备注";
    if ((!composing || state.privacy) && q.value !== state.query) q.value = state.query;
    $(".gp-toolbar select").value = state.filter;
    $(".gp-toolbar select").disabled = !!state.failureView;
    $(".gp-toolbar [data-act=add]").disabled = state.readOnly || !!state.error || state.loading;
    subscriptions.sync();
    selection(rows,total);
    dialogs.sessions.banner();
    tasks.batchProgress();
    tasks.singleNotice(rows);
    const grid = $("#gp-records");
    // 状态变化移出当前筛选时，原位显示结果，账号本身不再参与计数或勾选。
    const anchor = state.report?.anchor;
    const moved = anchor && state.report.rows[0]?.reason !== "isolated" &&
      anchor.filter === state.filter && Math.min(anchor.page,pages) === current &&
      anchor.query === state.query && !find(state.report.ids[0]) && state.report.person;
    const notice = !state.busy && !state.loading && !state.error && moved ? receipt(moved,state) : "";
    if (state.loading || state.error || !rows.length) {
      const empty = !state.total;
      const slow = state.loading && page.slow;
      const title = state.error ? safeText(state.error,state.privacy,"账号列表读取失败") :
        slow ? "读取时间较长，可以继续等待或重新读取" :
        state.loading ? "正在读取账号…" : state.failureView ? "本页账号已不可用，本批统计已保留" :
        empty ? "还没有 GPT 账号" : "没有匹配的账号";
      const action = state.error ? btn("refresh","重试","refresh") :
        slow ? btn("reload-page","重新读取","refresh") : state.loading || state.failureView ? "" :
        !empty ? btn("all","清除筛选") : state.readOnly ? "" :
        `<p>只需填写邮箱，登录密码和 2FA 密钥可稍后补填。</p>${btn("add","添加账号","add","gp-primary")}`;
      grid.innerHTML = notice + `<div class="gp-empty">${icon(state.error ? "refresh" : "person")}<h3>${esc(title)}</h3>${action}</div>`;
    } else if (!notice && changedId && grid.children?.length === rows.length &&
        rows.every((a,i) => !a.damaged && grid.children[i].dataset.id === a.id)) {
      const index = rows.findIndex(a => a.id === changedId);
      if (index !== -1) grid.children[index].outerHTML = card(rows[index],state);
    } else {
      const cards = rows.map(a => card(a,state));
      if (notice) cards.splice(anchor.index,0,notice);
      grid.innerHTML = cards.join("");
    }
    drawPager();
  }
  function sameLinks(links) {
    if (links === state.links) return true;
    if (!links || links.size !== state.links?.size) return false;
    for (const [email,card] of links) if (state.links.get(email) !== card) return false;
    return true;
  }
  function context(ctx, opening = false) {
    if (!state.active) return;
    const changed = state.privacy !== ctx.privacy || state.conflict !== ctx.readOnly;
    const reload = changed && (state.query || state.page !== 1 || page.pending);
    if (changed) {
      state.generation++;
      composing = false;
      resetSelection(); dismiss(true); state.query = ""; state.page = 1;
      if (state.failureView) { state.failureView.query = ""; state.failureView.page = 1; }
      if (state.report?.anchor) state.report.anchor = null;
    }
    state.privacy = ctx.privacy;
    state.conflict = ctx.readOnly;
    // 先发起读取，等待桌面端返回时再创建静态控件和房卡关联。
    if (opening) {
      refresh();
      shell();
    }
    const links = M.associations(ctx.cards);
    if (!opening && !changed && sameLinks(links)) return;
    state.links = links;
    if (!opening && reload) { changePage(); return; }
    draw();
    if (dialogs.draft?.type === "edit") matchEmail();
    else if (dialogs.draft?.type === "details") dialogs.sync();
  }
  const copyTimers = new WeakMap();
  function resetCopy(button,label) {
    if (!copyTimers.has(button)) return;
    clearTimeout(copyTimers.get(button));
    copyTimers.delete(button);
    delete button.dataset.copied;
    button.innerHTML = icon("copy");
    button.setAttribute("aria-label",button.title = "复制"+label);
  }
  function copied(button, label) {
    button.dataset.copied = "true";
    button.innerHTML = icon("check");
    button.setAttribute("aria-label",button.title = label+"已复制");
    copyTimers.set(button,setTimeout(() => resetCopy(button,label),2000));
  }
  // 同一时间只准备一个字段。离页、打码、失焦或点击另一项时，取消尚未提交的写入。
  let copying = Promise.resolve();
  function copyField(button, a) {
    const field = button.dataset.act === "email" ? "email" : button.closest("[data-field]")?.dataset.field;
    if (!M.canCopy(a,field,state)) return;
    conceal();
    const seq = copyVersion, label = field === "email" ? "邮箱" : fields[field];
    const current = () => seq === copyVersion && state.active && button.isConnected && !document.hidden &&
      M.canCopy(find(a.id),field,state);
    const card = button.closest(".gp-card");
    resetCopy(button,label);
    card.querySelector(".gp-copy-error")?.remove();
    copying = copying.then(async () => {
      if (!current()) return;
      if (field === "email") {
        await navigator.clipboard.writeText(a.email);
      } else {
        const ticket = await api("prepareCopy",{id:a.id,field});
        const commit = current();
        await api("finishCopy",{ticket,commit});
        if (!commit) return;
      }
      if (current()) copied(button,label);
    }).catch(() => {
      if (!current()) return;
      const hint = document.createElement("div");
      hint.className = "gp-copy-error";
      hint.setAttribute("role","alert");
      hint.textContent = label+"复制失败，请重试。";
      card.querySelector(".gp-credentials").append(hint);
    });
    return copying;
  }
  async function revealField(button, a) {
    const entry = button.closest("[data-field]"), field = entry.dataset.field;
    if (state.privacy || state.readOnly || document.hidden || !Object.hasOwn(fields,field)) return;
    // 只允许同一账号的两项同时展开。每个字段独立处理异步读取和隐藏倒计时。
    copyVersion++;
    for (const [key, item] of revealed) if (item.id !== a.id) hideField(key);
    if (revealed.has(field)) return hideField(field);
    const item = {id:a.id, button};
    revealed.set(field,item);
    let text;
    try {
      text = await api("reveal",{id:a.id,field});
    } catch (err) {
      if (revealed.get(field) !== item) return;
      revealed.delete(field);
      throw err;
    }
    if (revealed.get(field) !== item) return;
    if (!state.active || state.privacy || state.readOnly || !M.selectable(find(a.id)) ||
        !button.isConnected || document.hidden) return hideField(field);
    const el = entry.querySelector("code");
    item.el = el;
    item.mask = el.textContent;
    el.textContent = text; el.classList.add("gp-shown");
    button.innerHTML = icon("hide");
    button.setAttribute("aria-label",button.title = "隐藏"+fields[field]);
    item.timer = setTimeout(() => hideField(field),8000);
  }
  async function click(b) {
    const cmd = b.dataset.act;
    const {draft} = dialogs;
    const a = find(b.closest("[data-id]")?.dataset.id || draft?.id);
    if (["details","edit","retire","reveal"].includes(cmd) && !M.selectable(a)) return;
    if (Object.hasOwn(actions,cmd) && !a) return;
    if (cmd === "close") { dismiss(); return; }
    if (cmd === "dismiss-batch") return tasks.dismissBatch();
    if (cmd === "batch-failures" || cmd === "batch-back") return page.toggleFailures();
    if (cmd.startsWith("subscription-")) return subscriptions.click(cmd,a,b);
    if (cmd === "sessions") return dialogs.sessions.open(a);
    if (cmd === "session-review") return dialogs.sessions.review();
    if ((state.sessionBusy || state.syncingBatch) && (Object.hasOwn(actions,cmd) || cmd.startsWith("batch-") ||
        (a?.id === state.sessionBusy && ["edit","retire"].includes(cmd)))) return;
    if (cmd.startsWith("session-")) return dialogs.sessions.click(cmd,b);
    if (cmd === "add") { editor(); return; }
    if (cmd === "refresh") { await refresh(null,true); return; }
    if (cmd === "reload-page") return page.retryRead();
    if (cmd === "locate") {
      const id = state.report?.ids[0];
      if (!id) return;
      page.leaveFailures();
      if (state.query || state.filter) {
        state.query = state.filter = "";
        resetSelection();
      }
      await changePage({locate:id});
      if (!state.active) return;
      for (const el of root.querySelectorAll(".gp-card[data-id]")) {
        if (el.dataset.id === id) el.scrollIntoView({block:"nearest"});
      }
      return;
    }
    if (cmd === "details") { showDetails(a); return; }
    if (cmd === "edit") { editor(a,b.closest("[data-field]")?.dataset.field); return; }
    if (cmd === "retire") {
      if (state.readOnly || state.privacy) return;
      await api("retire",{id:a.id,retired:true});
      state.selected.delete(a.id);
      if (state.report && !state.busy && !state.report.batch && state.report.ids[0] === a.id) state.report = null;
      if (draft === dialogs.draft) dismiss();
      await refresh();
      toast("账号已停用");
      return;
    }
    if (cmd === "peek") return dialogs.peek(b);
    if (cmd === "email" || cmd === "copy") return copyField(b,a);
    if (cmd === "reveal") return revealField(b,a);
    if (Object.hasOwn(actions,cmd)) { connection(cmd,[a.id]); return; }
    if (cmd === "scope-menu") return openScopeMenu(b);
    if (cmd === "scope-filtered" || cmd === "scope-all") return selectScope(cmd.slice(6));
    if (cmd === "batch-login" || cmd === "batch-token" || cmd === "batch-trial") {
      if (batchLocked() || !selectedCount()) return;
      const kind = cmd.slice(6);
      return state.scope || kind === "login" ? dialogs.connectionScope(kind,state.scope) :
        connection(kind,[...state.selected.keys()],true);
    }
    if (cmd === "cancel") return tasks.cancel();
    if (cmd === "dismiss-recovery" && a) {
      const history = state.batchReport?.history.get(a.id);
      if (history) {
        history.dismissed = true;
        const edit = state.batchReport.historyEdits?.get(a.id);
        if (edit) edit.dismissed = true;
      }
      if (!state.report?.batch && state.report?.ids[0] === a.id) state.report = null;
      draw(a.id);
      return;
    }
    if (cmd === "dismiss-issue" && a) {
      dismissIssue(a);
      draw(a.id);
      return;
    }
    if (cmd === "dismiss-report") {
      const r = state.report;
      if (r && !r.batch && M.issueRow(r.rows[0])) {
        const target = find(r.ids[0]);
        if (target) dismissIssue(target);
        else state.notices.dismissReceipt(r);
      }
      state.report = null;
    }
    if (cmd === "grid" || cmd === "list") {
      conceal();
      if (state.view === cmd) return;
      state.view = cmd;
      if (!state.readOnly) saveDisplayPref("cg_gpt_view_mode",cmd);
      return applyView();
    }
    if (cmd === "all") { resetSelection(); state.query = state.filter = ""; state.page = 1; return changePage(); }
    if (cmd === "prev" || cmd === "next") {
      state.page += cmd === "prev" ? -1 : 1;
      root.closest(".content-scroll").scrollTop = 0;
      return changePage();
    }
    draw();
  }
  root.addEventListener("click",e => {
    const b = e.target.closest("button[data-act]"), ctx = dialogs.draft;
    if (b && !b.disabled) click(b).catch(err => {
      if (ctx === dialogs.draft && dialogs.open) error(safeText(message(err),state.privacy,"操作未完成，请重试"));
      else toast("操作未完成，请重试",true);
    });
  });
  root.addEventListener("submit",e => {
    e.preventDefault();
    dialogs.onSubmit(e.target);
  });
  root.addEventListener("compositionstart",e => {
    if (e.target.type === "search") composing = true;
  });
  root.addEventListener("compositionend",e => {
    if (e.target.type === "search") { composing = false; search(e.target); }
  });
  root.addEventListener("keydown",e => {
    if (dialogs.draft?.type === "settings" || e.target.dataset?.schedule) return subscriptions.keydown(e);
    if (e.key === "Enter" && e.target.type === "search" && !composing && !e.isComposing) page.submitSearch();
  });
  root.addEventListener("input",e => {
    if (dialogs.draft?.type === "settings") return subscriptions.input(e.target);
    if (e.target.id === "gp-email") matchEmail(true);
    if (e.target.id === "gp-proxy") { error(""); e.target.removeAttribute("aria-invalid"); }
    if (e.target.type === "search" && !composing && !e.isComposing) search(e.target,e.inputType);
  });
  root.addEventListener("change",e => {
    const t = e.target;
    if (dialogs.draft?.type === "settings") return subscriptions.change(t);
    if (t.id === "gp-after") { $("button[type=submit]").textContent = t.checked ? "保存并登录" : "保存账号"; return; }
    if (t.matches(".gp-toolbar select")) {
      if (state.failureView) return;
      state.filter = t.value; state.page = 1; resetSelection(); changePage(); return;
    }
    if (selectionLocked() || !(t.id === "gp-all" || t.dataset.pick)) return;
    state.selectionVersion++;
    if (t.id === "gp-all" && !t.checked && state.scope) {
      resetSelection();
    } else {
      for (const a of state.items) {
        if (!M.selectable(a) || (t.id !== "gp-all" && a.id !== t.dataset.pick)) continue;
        if (state.scope) {
          const {excluded} = state.scope;
          if (t.checked) {
            if (excluded.delete(a.id)) state.scope.total++;
          } else if (!excluded.has(a.id)) {
            excluded.add(a.id);
            state.scope.total--;
          }
        } else if (t.checked) state.selected.set(a.id,M.picked(a));
        else state.selected.delete(a.id);
      }
    }
    if (state.scope && !selectedCount()) resetSelection();
    conceal(); selection(state.items,state.matched);
  });

  // 快速重进时只跳过进页这一帧的导航过渡。离开仍保持正常动画。
  const rapidGap = 2000, rapidThreshold = 5;
  let cancelIdleRelease, restoreTransition, lastLeave = -Infinity, recentLeaves = 0;
  function skipNavigationTransition() {
    const classes = document.documentElement.classList;
    const restore = () => {
      if (restoreTransition !== restore) return;
      classes.remove("gp-quick-tabs");
      restoreTransition = null;
    };
    restoreTransition = restore;
    classes.add("gp-quick-tabs");
    window.requestAnimationFrame(() => window.requestAnimationFrame(restore));
  }
  // 频繁重建卡片后，等切页停止再提前释放。普通访问和在别处继续操作仍等一分钟。
  function scheduleIdleRelease() {
    cancelIdleRelease?.();
    if (state.busy || state.sessionBusy || document.visibilityState !== "visible") {
      recentLeaves = 0;
      return;
    }
    const normalIdle = 60_000;
    let lastUse = performance.now();
    recentLeaves = lastUse - lastLeave <= rapidGap ? recentLeaves + 1 : 1;
    lastLeave = lastUse;
    let idleMs = recentLeaves >= rapidThreshold ? 12_000 : normalIdle;
    const controller = new AbortController();
    const options = { capture:true, passive:true, signal:controller.signal };
    const activity = () => { lastUse = performance.now(); idleMs = normalIdle; };
    // 保留窗口隐藏时的即时取消。在别处停留一秒后才需要观察输入活动。
    let timer = setTimeout(() => {
      if (controller.signal.aborted) return;
      for (const event of ["pointermove","pointerdown","wheel","keydown","input"]) {
        document.addEventListener(event,activity,options);
      }
      check();
    },1000);
    function cancel() {
      clearTimeout(timer);
      controller.abort();
      cancelIdleRelease = null;
    }
    function check() {
      if (controller.signal.aborted) return;
      const remaining = idleMs - (performance.now() - lastUse);
      if (remaining > 0) {
        timer = setTimeout(check,Math.ceil(remaining));
        return;
      }
      cancel();
      if (state.active || state.busy || state.sessionBusy || document.hidden) return;
      if (document.querySelector('dialog[open], [aria-busy="true"]') ||
          document.getElementById("confirmModal")?.offsetHeight) return;
      window.__TAURI__?.core?.invoke("release_idle_gpt_view").catch(() => {});
    }
    document.addEventListener("visibilitychange",cancel,options);
    cancelIdleRelease = cancel;
  }

  window.GptUI = {
    open(ctx) {
      cancelIdleRelease?.();
      if (recentLeaves >= rapidThreshold && performance.now() - lastLeave <= rapidGap) skipNavigationTransition();
      state.active = state.loading = true;
      try { state.view = displayStore.getItem("cg_gpt_view_mode") === "list" ? "list" : "grid"; } catch { state.view = "grid"; }
      context(ctx,true);
    },
    close() {
      restoreTransition?.();
      state.active = false;
      state.generation++;
      composing = false;
      tasks.pauseRefresh();
      page.close();
      dialogs.unmount();
      conceal();
      state.links = null;
      root.replaceChildren();
      scheduleIdleRelease();
    },
    context, refresh: () => refresh(null,true)
  };
})();
