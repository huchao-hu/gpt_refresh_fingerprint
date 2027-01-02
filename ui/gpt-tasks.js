// 任务进度、停止和报告。离页后仍接收正在执行的任务结果。
window.createGptTasks = function (core, page) {
  "use strict";
  const {state, root, $, api, find, draw, message} = core;
  const M = window.GptModel;
  const {taskNotice, card} = window.GptView;
  const {restrictActions, refresh} = page;
  let listening, pendingFrame;
  let taskSequence = Date.now() * 1000;
  function cancelFrame() {
    if (!pendingFrame) return;
    window.cancelAnimationFrame?.(pendingFrame.id);
    pendingFrame = null;
  }
  function batchProgress() {
    cancelFrame();
    window.GptBatchView.draw($("#gp-report"),state);
  }
  // 每条进度先计入报告，仅合并同一帧的汇总绘制。终态和取消提示立即显示。
  function queueProgress() {
    if (pendingFrame) return;
    if (!window.requestAnimationFrame) return batchProgress();
    const frame = pendingFrame = {};
    frame.id = window.requestAnimationFrame(() => {
      if (pendingFrame !== frame) return;
      pendingFrame = null;
      if (state.active && state.busy) batchProgress();
    });
  }
  function singleNotice(rows) {
    const r = state.report, box = $("#gp-task-notice");
    if (!r || r.batch || (!state.busy && !state.error) || rows.some(a => a.id === r.ids[0])) {
      box.replaceChildren();
      return;
    }
    box.innerHTML = taskNotice(r.person,state);
  }
  // 单个操作不改本批顺序和统计。只有同一检查有了明确结论，才标记恢复。
  function updateHistory(report) {
    const batch = state.batchReport, row = report.rows[0];
    if (!batch || report.batch || !row) return;
    if (batch.kind !== report.kind && !M.blocked(row) && report.kind !== "login") return;
    const passed = row.outcome === "yes" || (report.kind === "trial" && row.outcome === "no");
    page.supersede(row.id,passed && batch.kind === report.kind ?
      {recoveredAt:Math.floor(Date.now()/1000),ineligible:row.outcome === "no"} : undefined);
  }
  function applySummary(report,summary) {
    if (!summary || summary.processed < report.processed) return false;
    // 首个汇总意味着后端已接受新范围并替换旧明细，前端也可以释放上批报告。
    report.previous = null;
    Object.assign(report,summary);
    page.reconcileScope(report);
    return true;
  }
  function releaseScope(report) {
    if (report?.scope) api("dismissScopeReport",{taskId:report.taskId}).catch(() => {});
  }
  async function run(kind, ids, proxy, batch, scope) {
    if (M.actionsLocked(state)) return;
    const taskId = ++taskSequence;
    const index = !batch && state.filter ? state.items.findIndex(a => a.id === ids[0]) : -1;
    const anchor = index < 0 ? null : { index, query:state.query, filter:state.filter, page:state.page };
    const account = !batch && (state.selected.get(ids[0]) || find(ids[0]));
    const person = account ? M.picked(account) : null;
    const report = { kind, taskId, ids, total:scope?.preview.total ?? ids.length, batch, anchor, person,
      scope:!!scope, startedAt:Math.floor(Date.now()/1000), ...M.reportData([],ids) };
    if (scope) {
      report.processed = 0;
      report.historyEdits = new Map();
      report.previous = {report:state.report,batchReport:state.batchReport};
    } else if (batch) releaseScope(state.batchReport);
    for (const a of state.items) {
      if (scope ? M.isSelected(a,state) : M.awaitingResult(report,a.id)) delete a.dismissedIssue;
    }
    // 范围被拒绝时，恢复的是原失败页的选择，不能把失败页的 ID 套到普通列表上。
    if (scope && state.failureView) {
      report.previous.view = {failureView:state.failureView,page:state.page,selected:state.selected};
      state.selected = new Map();
    }
    const restore = batch && page.leaveFailures();
    const selectionVersion = state.selectionVersion;
    if (batch) state.batchReport = report;
    state.report = report;
    state.busy = true;
    state.stage = batch ? "" : kind;
    state.stageId = batch ? "" : ids[0];
    let scopeChanged = false;
    if (restore) page.changePage();
    else draw();
    try {
      // 只浏览列表时无需向桌面端注册任务事件。首次派发仍要等监听就绪。
      await listen();
      if (report.stopping) { report.cancelled = true; return; }
      report.dispatched = true;
      const task = scope ?
        api("runScope",{kind,scope:scope.request,revision:scope.preview.revision,proxy,taskId}) :
        api("run",{kind,ids,proxy,taskId});
      proxy = "";
      const result = await task;
      if (scope) {
        applySummary(report,result.summary);
      } else {
        const firstNew = M.finishReport(report,result.rows);
        // 进度中已即时处理过的限制无需再应用，最终回复有更正时则从头核对。
        for (let i = firstNew; i < report.rows.length; i++) {
          const row = report.rows[i];
          if (kind === "login" || M.blocked(row)) restrictActions(row);
        }
      }
      report.cancelled = result.cancelled;
    } catch (e) {
      if (scope && report.previous && e === "batch_scope_changed") {
        scopeChanged = true;
      } else if (batch) {
        report.error = message(e);
      } else if (!report.rows.length) {
        M.addResult(report,{id:ids[0],outcome:"failed",text:message(e),local:true});
      }
    } finally {
      if (scopeChanged) {
        const {report:previous,batchReport,view} = report.previous;
        Object.assign(state,{report:previous,batchReport});
        if (view && state.active && state.selectionVersion === selectionVersion) {
          Object.assign(state,view,{filter:"",query:""});
          state.selectionVersion++;
        }
      } else {
        updateHistory(report);
        if (!scope) M.compactReport(report,state.items);
        if (report.previous) releaseScope(report.previous.batchReport);
      }
      report.previous = null;
      cancelFrame();
      clearTimeout(report.refreshTimer);
      report.refreshTimer = null;
      state.busy = false;
      state.stage = state.stageId = "";
      // 即使名单被拒绝，原勾选也要等列表核对后才能再次确认。
      if (state.active) state.syncingBatch = batch;
      if (state.active && !scopeChanged) {
        report.syncing = true;
        if (!batch) draw(ids[0]);
        else draw();
      }
      if (state.active && scopeChanged && restore && state.failureView) await page.changePage();
      else if (state.active) await refresh();
      else core.scheduleIdleRelease?.();
    }
    return scopeChanged && state.active && !state.error;
  }
  function refreshProgress(report) {
    if (report.refreshTimer && report.refreshVersion === page.version) return;
    const requestedAt = page.version;
    clearTimeout(report.refreshTimer);
    report.refreshVersion = requestedAt;
    report.refreshTimer = setTimeout(() => {
      report.refreshTimer = null;
      if (report === state.report && state.busy && requestedAt === page.version &&
          (report.scope || report.rows.length < report.total)) page.refreshProgress();
    },report.scope && !state.failureView ? 1000 : 250);
  }
  function mayChangePage(delta,ids) {
    // 状态改变可能使其他页的记录进入当前筛选。缺失通知也按原逻辑重新核对。
    if (state.filter || state.loading || state.error || page.pending) return true;
    if (!state.matched && state.query.trim()) return false;
    if (!Array.isArray(ids) || ids.length !== delta || ids.length > core.pageSize) return true;
    return ids.some(id => !id || find(id));
  }
  function onProgress({payload}) {
    if (payload.stage === "sessionCheck") return core.dialogs.sessions.checking(payload);
    const r = state.report;
    if (!state.busy || !r || r.taskId !== payload.taskId) return;
    if (r.scope) {
      const previousFailures = r.counts.failed, processed = r.processed;
      if (payload.stage !== "summary" || !applySummary(r,payload.summary) || !state.active) return;
      queueProgress();
      if (state.failureView) {
        core.syncFailureCount();
        // 范围报告只会向末尾追加。其他页增长时只改页码和计数。
        if (r.counts.failed > previousFailures && previousFailures < state.page * core.pageSize) refreshProgress(r);
      } else if (r.processed > r.counts.skip && mayChangePage(r.processed-processed,payload.changedIds)) {
        refreshProgress(r);
      }
      return;
    }
    const previous = state.stageId;
    let restricted = false;
    if (payload.stage === "done") {
      if (!payload.result || payload.result.id !== payload.id || !M.addProgress(r,payload.result)) return;
      restricted = restrictActions(payload.result);
      // 单账号等待最终列表统一刷新，避免完成事件与最终回复之间闪回准备状态。
      if (!r.batch) {
        if (restricted) draw(payload.id);
        return;
      }
      state.stage = "";
    } else {
      if (r.batch || !M.awaitingResult(r,payload.id)) return;
      state.stageId = payload.id;
      state.stage = payload.stage;
    }
    if (!state.active) return;
    if (r.batch && state.failureView && payload.stage === "done") core.syncFailureCount();
    if (restricted) draw(previous === payload.id || !find(previous) ? payload.id : undefined);
    else if (r.batch) queueProgress();
    else singleNotice(state.items);
    // 无状态筛选时，其他页的检查不会改变本页。已有新读取时不再重复刷新。
    const appendedHere = state.failureView && r.failures.length <= state.page * core.pageSize &&
      r.failures.at(-1) === payload.id;
    if (payload.stage === "done" && payload.result.outcome !== "skip" && r.rows.length < r.total &&
        (state.filter || find(payload.id) || appendedHere)) refreshProgress(r);
    if (restricted || (!find(previous) && !find(payload.id))) return;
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
  function dismissBatch() {
    const report = state.batchReport;
    if (!report || (state.busy && state.report===report)) return;
    if (state.report===report) state.report = null;
    state.batchReport = null;
    releaseScope(report);
    if (page.leaveFailures()) return page.changePage();
    draw();
  }
  function listen() {
    if (!listening && window.__TAURI__?.event) {
      listening = window.__TAURI__.event.listen("gpt-progress",onProgress).catch(() => { listening = null; });
    }
    return listening;
  }
  function pauseRefresh() {
    cancelFrame();
    if (state.report) {
      clearTimeout(state.report.refreshTimer);
      state.report.refreshTimer = null;
    }
  }
  return {run, cancel, listen, pauseRefresh, dismissBatch, batchProgress, singleNotice};
};
