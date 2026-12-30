// 任务进度、停止和报告。离页后仍接收正在执行的任务结果。
window.createGptTasks = function (core, page) {
  "use strict";
  const {state, root, $, api, find, draw, message, pageSize} = core;
  const M = window.GptModel;
  const {esc, tool, btn, stageText, address, safeText, rowText, taskNotice, card} = window.GptView;
  const {restrictActions, refresh, changePage, resetSelection} = page;
  let listening;
  let taskSequence = Date.now() * 1000;
  function reportDetails(r) {
    const {rows, current, pages} = M.reportPage(r.rows,r.detailPage,pageSize);
    r.detailPage = current;
    const lines = rows.map(x => {
      const a = x.email ? x : r.people.get(x.id);
      return `<div class="gp-line"><span>${a ? esc(address(a,state.privacy)) : "账号"}</span>
        <strong>${esc(rowText(r.kind,x,state.privacy))}</strong></div>`;
    }).join("");
    return lines + (pages <= 1 ? "" : `<nav class="gp-run gp-report-pager" aria-label="报告明细分页">
      <span>共 ${r.rows.length} 条明细</span>${btn("report-prev","上一页","prev","",current===1)}
      ${current} / ${pages} ${btn("report-next","下一页","next","",current===pages)}</nav>`);
  }
  function batchProgress() {
    const box = $("#gp-report"), r = state.report;
    if (!r?.batch) { box.replaceChildren(); return; }
    const trial = r.kind === "trial", {counts:n,cancelled,pending} = M.reportState(r);
    const current = state.busy && r.people.get(state.stageId);
    const currentStage = stageText[state.stage];
    const title = state.busy ? r.stopping ? "正在停止" : currentStage || "正在准备" :
      cancelled ? "已取消" : pending ? "任务中断" : "已完成";
    const who = current && r.total > 1 ? `<span class="gp-current">${esc(address(current,state.privacy))}</span>` : "";
    const {retired,officialDisabled,isolated} = r.skipped;
    const result = r.rows.length ? [
      `${trial ? "有资格" : "有效"} ${n.yes}`, `${trial ? "无资格" : "失效"} ${n.no}`,
      `需登录 ${n.skip-retired-officialDisabled-isolated}`, retired && "已停用 "+retired,
      officialDisabled && "官方禁用 "+officialDisabled, isolated && "已隔离 "+isolated,
      "失败 "+n.failed
    ].filter(Boolean).join("　") : "";
    const extra = state.busy ? "" : [
      n.skip && `已执行 ${n.yes+n.no+n.failed}　跳过 ${n.skip}`,
      n.cancelled && "已取消 " + n.cancelled,
      pending && (cancelled ? "未开始 " : "待确认 ") + pending,
    ].filter(Boolean).join("　");
    box.innerHTML = `<div class="gp-run"><b>${title}　${r.rows.length}/${r.total}</b>${who}<span>${result}</span>
      ${extra ? `<span>${extra}</span>` : ""}
      ${state.busy ? btn("cancel","取消任务","","",r.stopping) : (r.retryable ? btn("retry","选中失败项") : "") +
        (r.rows.length ? btn("expand",r.expanded ? "收起明细" : "查看明细") : "") + tool("dismiss-report","关闭结果","close")}</div>
      ${r.error ? `<div class="gp-run-error">${esc(safeText(r.error,state.privacy,"未能获取完整报告"))}</div>` : ""}
      ${state.busy && r.stopError ? `<div class="gp-run-error">${esc(r.stopError)}</div>` : ""}
      ${!trial && n.yes ? `<div class="gp-plan-count">${M.planSummary(r)}</div>` : ""}
      ${state.busy ? `<progress value="${r.rows.length}" max="${r.total}"></progress>` : ""}
      ${r.expanded ? reportDetails(r) : ""}`;
  }
  function singleNotice(rows) {
    const r = state.report, box = $("#gp-task-notice");
    if (!r || r.batch || (!state.busy && !state.error) || rows.some(a => a.id === r.ids[0])) {
      box.replaceChildren();
      return;
    }
    box.innerHTML = taskNotice(r.people.get(r.ids[0]),state);
  }
  async function run(kind, ids, proxy, batch) {
    if (state.busy || state.sessionBusy || state.readOnly) return;
    const taskId = ++taskSequence;
    const index = !batch && state.filter ? state.items.findIndex(a => a.id === ids[0]) : -1;
    const anchor = index < 0 ? null : { index, query:state.query, filter:state.filter, page:state.page };
    const people = new Map();
    for (const id of ids) {
      // 选中项只会整体替换，可与报告共享其轻量快照。
      const saved = state.selected.get(id);
      if (saved) people.set(id,saved);
      else {
        const item = find(id);
        if (item) people.set(id,M.picked(item));
      }
    }
    for (const a of state.items) if (people.has(a.id)) delete a.dismissedIssue;
    const report = { kind, taskId, ids, total:ids.length, batch, anchor, people, remaining:new Set(ids),
      ...M.reportData(), expanded:false, detailPage:1 };
    state.report = report;
    state.busy = true;
    state.stage = kind;
    state.stageId = ids[0];
    draw();
    try {
      // 只浏览列表时无需向桌面端注册任务事件。首次派发仍要等监听就绪。
      await listen();
      if (report.stopping) { report.cancelled = true; return; }
      report.dispatched = true;
      const task = api("run",{kind,ids,proxy,taskId});
      proxy = "";
      const result = await task;
      M.finishReport(report,result.rows);
      report.cancelled = result.cancelled;
      report.expanded = batch && ids.length === 1 && result.rows[0]?.outcome === "failed";
    } catch (e) {
      if (batch) {
        report.error = message(e);
      } else if (!report.rows.length) {
        M.addResult(report,{id:ids[0],outcome:"failed",text:message(e),local:true});
      }
    } finally {
      M.compactReport(report);
      let changed = false;
      for (const row of report.rows) {
        if (restrictActions(row)) changed = true;
      }
      clearTimeout(report.refreshTimer);
      report.refreshTimer = null;
      state.busy = false;
      state.stage = state.stageId = "";
      // 任务已经终止，先提交提示。账号字段由随后独立返回的列表确认。
      if (state.active) {
        report.syncing = true;
        if (!batch) draw(ids[0]);
        else if (changed) draw();
        else batchProgress();
      }
      await refresh();
    }
  }
  function onProgress({payload}) {
    if (payload.stage === "sessionCheck") return core.dialogs.sessions.checking(payload);
    const r = state.report;
    if (!state.busy || !r || r.taskId !== payload.taskId || !r.remaining.has(payload.id)) return;
    // 单账号等待最终列表统一刷新，避免完成事件与结果返回之间闪回准备状态。
    if (!r.batch && payload.stage === "done") {
      r.remaining.delete(payload.id);
      M.addResult(r,payload.result);
      if (restrictActions(payload.result)) draw(payload.id);
      return;
    }
    const previous = state.stageId;
    let restricted = false;
    state.stageId = payload.id;
    state.stage = payload.stage;
    if (payload.stage === "done") {
      r.remaining.delete(payload.id);
      M.addResult(r,payload.result);
      state.stage = "";
      restricted = restrictActions(payload.result);
    }
    if (!state.active) return;
    if (restricted) draw();
    else if (r.batch) batchProgress();
    else singleNotice(state.items);
    // 无状态筛选时，其他页的检查不会改变本页。已有新读取时不再重复刷新。
    if (payload.stage === "done" && payload.result.outcome !== "skip" && r.remaining.size &&
        !r.refreshTimer && (state.filter || find(payload.id))) {
      const requestedAt = page.version;
      r.refreshTimer = setTimeout(() => {
        r.refreshTimer = null;
        if (r === state.report && state.busy && r.remaining.size && requestedAt === page.version) refresh();
      },250);
    }
    if (restricted) return;
    const {draft} = core.dialogs;
    if ((draft?.type === "details" || draft?.type === "edit") && draft.id &&
        (draft.id === previous || draft.id === payload.id)) core.dialogs.sync();
    // 普通进度变化只更新相应的卡片，最终结果由 run 统一核对。
    for (const el of root.querySelectorAll(".gp-card[data-id]")) {
      const id = el.dataset.id;
      if (id !== previous && id !== payload.id) continue;
      const account = find(id);
      if (account) el.outerHTML = card(account,state);
    }
  }
  async function cancel() {
    const r = state.report;
    if (!state.busy || !r || r.stopping) return;
    r.stopping = true;
    r.stopError = "";
    if (r.batch) batchProgress(); else draw(r.ids[0]);
    if (!r.dispatched) return;
    try { await api("cancel",{taskId:r.taskId}); }
    catch {
      if (r !== state.report || !state.busy) return;
      r.stopping = false;
      r.stopError = "停止失败，可重新取消";
      if (r.batch && state.active) batchProgress(); else draw(r.ids[0]);
    }
  }
  async function selectFailures() {
    resetSelection();
    for (const row of state.report.rows) {
      const a = find(row.id) || state.report.people.get(row.id);
      if (!state.report.superseded?.has(row.id) && row.outcome === "failed" && !M.blocked(row) && M.selectable(a)) state.selected.set(row.id,M.picked(a));
    }
    state.query = state.filter = ""; state.page = 1;
    await changePage();
  }
  function showReport(cmd) {
    const report = state.report;
    if (!report?.batch) return;
    if (cmd === "expand") report.expanded = !report.expanded;
    else report.detailPage += cmd === "report-prev" ? -1 : 1;
    batchProgress();
    if (cmd !== "expand") $("#gp-report").scrollIntoView?.({block:"start"});
  }
  function listen() {
    if (!listening && window.__TAURI__?.event) {
      listening = window.__TAURI__.event.listen("gpt-progress",onProgress).catch(() => { listening = null; });
    }
    return listening;
  }
  function pauseRefresh() {
    if (state.report) {
      clearTimeout(state.report.refreshTimer);
      state.report.refreshTimer = null;
    }
  }
  return {run, cancel, listen, pauseRefresh, selectFailures, showReport, batchProgress, singleNotice};
};
