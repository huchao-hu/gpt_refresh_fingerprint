// 分页、搜索、勾选和本地限制。后端确认之前，进度事件中的限制也必须立即生效。
window.createGptPage = function (core) {
  "use strict";
  const {state, find, draw, message, pageSize} = core;
  const M = window.GptModel;
  const notices = state.notices = window.createGptNotices(core);
  const searchDelay = 100;
  let readVersion = 0, pendingRead, searchTimer, recheckQueued = false;
  // 从事件到列表确认之间的临时保护，与可关闭的报告分开。
  const unsaved = new Map(), isolated = new Set();
  const pendingEdits = new Map();
  // 本地报告仅向页面提供当页。普通列表上的单项操作按需确认一次，迟到的答复不能覆盖新结果。
  function supersede(id,recovery) {
    const batch = state.batchReport;
    if (!batch) return;
    if (!batch.scope || batch.history.has(id) || batch.historyEdits.has(id)) {
      pendingEdits.delete(id);
      return M.supersedeResult(batch,id,recovery);
    }
    if (batch.counts.failed <= Math.max(batch.history.size,batch.historyEdits.size)) return;
    const {taskId} = batch;
    const pending = pendingEdits.get(id);
    if (pending?.taskId === taskId) {
      pending.recovery = recovery;
      return;
    }
    const edit = {taskId,recovery};
    pendingEdits.set(id,edit);
    core.api("scopeFailureMember",{taskId,id}).then(found => {
      if (!found || pendingEdits.get(id) !== edit || state.batchReport?.taskId !== taskId) return;
      M.supersedeResult(state.batchReport,id,edit.recovery,true);
      if (state.active && state.failureView && find(id)) draw(id);
    }).catch(() => {}).finally(() => {
      if (pendingEdits.get(id) === edit) pendingEdits.delete(id);
    });
  }
  function resetSelection() {
    state.selected.clear();
    state.scope = null;
    state.selectionVersion = (state.selectionVersion || 0) + 1;
  }
  function setScopeTotal(total) {
    const scope = state.scope;
    if (total <= 0) resetSelection();
    else scope.total = total;
  }
  function reconcileScope(report) {
    if (!state.scope) return;
    const {counts,skipped} = report;
    // 每次从原始总数结算，重复通知不多扣。需登录或缺登录资料的账号仍可勾选。
    const removed = counts.invalid + counts.official + counts.skip - skipped.login - (skipped.credentials || 0);
    const total = report.total - removed;
    if (total === state.scope.total) return;
    setScopeTotal(total);
    if (state.active && state.busy) core.selection(state.items,state.matched);
  }
  function invalidateScope() {
    resetSelection();
    core.toast("可选账号名单已变化或无法核对，请重新勾选",true);
  }
  // 本页无法推断其他页还有多少可选项。核对结果和分页来自同一份只读快照。
  function reviewScope(data,request) {
    const scope = state.scope;
    if (!scope || !request.reviewScope || state.busy) return;
    const review = data.scopeReview;
    const limit = request.reviewScope.all ? data.total : data.matched;
    const removed = review?.removed ?? [];
    if (!Number.isSafeInteger(review?.total) || review.total < 0 || review.total > limit ||
        (review.total && (typeof review.roster !== "string" || !review.roster)) ||
        !Array.isArray(removed) || removed.some(id => !scope.excluded.has(id))) return invalidateScope();
    if (review.roster !== scope.roster || review.total !== scope.total || removed.length) {
      // 移出原范围的排除项已不在分母里，此后翻页也不应再扣减。
      for (const id of removed) scope.excluded.delete(id);
      state.selectionVersion++;
      scope.roster = review.roster;
      setScopeTotal(review.total);
    }
  }
  // 临时失败列表有自己的页码。进出时清空选择，避免把另一视图的账号带进来。
  function leaveFailures() {
    if (!state.failureView) return false;
    if (state.batchReport?.scope) state.batchReport.history.clear();
    Object.assign(state,state.failureView);
    state.failureView = null;
    resetSelection();
    return true;
  }
  function toggleFailures() {
    if (!leaveFailures()) {
      if (!M.failureCount(state.batchReport)) return;
      state.failureView = {query:state.query,filter:state.filter,page:state.page};
      resetSelection();
      state.query = state.filter = "";
      state.page = 1;
    }
    return changePage();
  }
  function isolatedSummary(a) {
    const {email,note,method,sms,payment,plan,planAt,token,trial,loginAt,refreshedAt,expiresAt} = a;
    return {damaged:true,email,note,method,sms,payment,plan,planAt,token,trial,loginAt,refreshedAt,expiresAt};
  }
  function dismissIssue(a) {
    const context = M.resultContext(a,state);
    const issue = M.lastIssue(a,context);
    if (issue) notices.dismissCheck(a,context,issue);
  }
  function applyRestriction(a, row) {
    if (M.official(row)) {
      if (a.officialAt && row.officialAt && a.officialAt > row.officialAt) return;
      a.status = "officialDisabled";
      a.retirementUnsaved = false;
      if (row.officialReason) a.officialReason = row.officialReason;
      if (row.officialAt) a.officialAt = row.officialAt;
      a.officialUnsaved = row.reason === "officialUnsaved";
    } else if (a.status !== "officialDisabled" && ["retired","invalidSession","invalidSessionUnsaved"].includes(row?.reason)) {
      a.status = "retired";
      a.retirementUnsaved = row.reason === "invalidSessionUnsaved";
      if (row.reason !== "retired") {
        a.hasSession = a.renewable = false;
        a.expiresAt = 0;
        const stamp = row.invalidAt || (a.token?.value === false && a.token.checkedAt);
        if (stamp) a.token = {value:false,checkedAt:stamp,attemptedAt:stamp};
      }
    }
  }
  // 列表请求尚未返回时也不能使用旧弹窗或旧勾选。
  function restrictActions(row, keepDialog = false) {
    if (row?.reason === "officialUnsaved" || row?.reason === "invalidSessionUnsaved") {
      const {reason,officialReason,officialAt,invalidAt} = row;
      unsaved.set(row.id,{reason,officialReason,officialAt,invalidAt});
    } else if ((M.official(row) && row.outcome !== "skip") ||
               (state.report?.kind === "login" && row?.outcome === "yes")) {
      unsaved.delete(row.id);
    }
    if (!M.blocked(row)) return false;
    const removed = state.selected.delete(row.id);
    const {draft,dismiss} = core.dialogs;
    if (!keepDialog && (draft?.id === row.id || (draft?.batch && draft.ids.includes(row.id)))) dismiss(true);
    const index = state.items.findIndex(a => a.id === row.id);
    if (index < 0) return removed;
    const a = state.items[index];
    if (state.scope && M.isSelected(a,state)) {
      // 已停用的记录已离开可选范围，不能再把它当作手动排除项扣一次。
      setScopeTotal(state.scope.total-1);
    }
    if (row.reason === "isolated") {
      isolated.add(a.id);
      state.items[index] = isolatedSummary(a);
      state.damaged++;
    } else {
      applyRestriction(a,unsaved.get(a.id) || row);
    }
    return true;
  }
  // 仅在手动选择需复核时附带 ID。普通翻页和按筛选范围全选都不传名单。
  function needsReview(request) {
    if (state.busy || state.scope || request.reportIds || !state.selected.size) return false;
    if (request.recheck) return true;
    if (state.syncingBatch) return !!request.filter || !state.report || state.report.scope;
    return !state.loading && !!state.matched;
  }
  function verifyPicks(data, visible) {
    // 只有实际存在页外勾选时才需要附加结果。单页已包含全部匹配项。
    let reviewed;
    for (const id of state.selected.keys()) {
      if (visible.has(id)) continue;
      if (data.pages > 1 && !reviewed) {
        if (!Array.isArray(data.reviewed)) {
          resetSelection();
          core.toast("无法核对跨页选择，已清空，请重新勾选",true);
          return;
        }
        reviewed = new Map();
        for (const a of data.reviewed) if (a) reviewed.set(a.id,a);
      }
      const a = reviewed?.get(id);
      if (!M.selectable(a) || unsaved.has(id) || isolated.has(id)) state.selected.delete(id);
      else state.selected.set(id,M.picked(a));
    }
  }
  function replacePage(data, request, scopeFailures, reviewVersion) {
    const {accounts,total,damaged} = data;
    let {matched,page,pages} = data;
    if (!Array.isArray(accounts) || accounts.length > pageSize ||
        ![total,matched,damaged,page,pages].every(Number.isSafeInteger) ||
        page < 1 || page > pages || matched > total || damaged > total ||
        pages !== Math.max(1,Math.ceil(matched/pageSize)) ||
        accounts.length !== Math.min(pageSize,matched-(page-1)*pageSize)) {
      throw "账号分页数据异常，请重新读取";
    }
    if (request.reportIds) {
      // 跨页过滤只使用本批编号。拒绝其他视图迟到或不匹配的结果。
      const ids = request.reportIds;
      if (page !== 1 || pages !== 1) throw "本批失败记录读取异常，请重试";
      let next = 0;
      for (const a of accounts) {
        const position = a.damaged ? next : ids.indexOf(a.id,next);
        if (position < 0 || position >= ids.length) throw "本批失败记录读取异常，请重试";
        next = position+1;
      }
      matched = Math.max(scopeFailures?.total || 0,M.failureCount(state.batchReport));
      pages = Math.max(1,Math.ceil(matched/pageSize));
      page = scopeFailures?.page ?? Math.min(state.page,pages);
      if (scopeFailures) {
        const report = state.batchReport;
        report.history = new Map(scopeFailures.rows.map(row => {
          const edit = report.historyEdits.get(row.id);
          return [row.id,edit ? {...row,...edit} : row];
        }));
      }
    }
    // 失败列表按固定 ID 读取，普通列表的页外选择由 verifyPicks 核对。
    const before = state.selected.size;
    const visible = new Set(accounts.map(a => a.id));
    const damagedEmails = new Set();
    let unreadable = 0;
    if (!matched && (!total || state.scope?.mode !== "all")) resetSelection();
    else if (request.reviewIds && reviewVersion === state.selectionVersion) verifyPicks(data,visible);
    else if (request.reportIds) {
      for (const id of request.reportIds) if (!visible.has(id)) state.selected.delete(id);
    }
    for (const [index,a] of accounts.entries()) {
      const row = M.reportEntry(a.id,state);
      // 页面查询不解密会话。若本次操作才识别出损坏，把这条摘要降为只读。
      if (!a.damaged && isolated.has(a.id)) {
        accounts[index] = isolatedSummary(a);
        state.selected.delete(a.id);
        unreadable++;
        continue;
      }
      if (a.damaged) {
        if (a.email) damagedEmails.add(a.email);
      } else {
        // 后端已接管未保存状态时释放前端临时记录。同秒内不同原因不能视为已经补存。
        const pending = unsaved.get(a.id) || row;
        const persisted = pending?.reason === "officialUnsaved" && a.status === "officialDisabled" &&
          (a.officialAt > pending.officialAt ||
            (a.officialAt === pending.officialAt && a.officialReason === pending.officialReason));
        if (a.officialUnsaved || a.retirementUnsaved || persisted ||
            (pending?.reason === "invalidSessionUnsaved" && M.loginOnly(a))) unsaved.delete(a.id);
        else applyRestriction(a,pending);
        if (!M.selectable(a)) state.selected.delete(a.id);
        else if (state.selected.has(a.id)) state.selected.set(a.id,M.picked(a));
      }
    }
    // 后端计入隔离数后，原编号可能已被状态筛选移出当前页，不能依赖看到隔离卡才释放。
    if (damaged) {
      for (const id of isolated) if (!visible.has(id)) isolated.delete(id);
    }
    // 隔离摘要没有可操作的编号。每次响应最多遍历一次跨页选择。
    if (damagedEmails.size) {
      for (const [id,item] of state.selected) if (damagedEmails.has(item.email)) state.selected.delete(id);
    }
    if (before !== state.selected.size) state.selectionVersion++;
    notices.confirm(accounts);
    if (reviewVersion === state.selectionVersion) reviewScope(data,request);
    state.logoutCount = data.logoutCount || 0;
    state.subscriptions = data.subscriptions || null;
    Object.assign(state,{items:accounts,total,matched,damaged:damaged+unreadable,page,pages});
  }
  function clearPage() {
    if (state.batchReport?.processed != null) state.batchReport.byId.clear();
    state.items = [];
    state.subscriptions = null;
    state.total = state.matched = state.damaged = 0;
    state.pages = 1;
  }
  function stopReading() {
    clearTimeout(pendingRead?.timer);
    pendingRead = null;
  }
  // 仅为等待中的空列表提供手动恢复。旧命令可能仍在执行，不能用它的结果覆盖新页。
  function retryRead() {
    if (!pendingRead?.slow || !state.loading || !state.active) return;
    const {locate, recheck} = pendingRead.request;
    stopReading();
    draw();
    return refresh(locate,recheck);
  }
  // 切换条件时先让旧请求失效。输入法选字时不发查询，连续输入合并为一次读取。
  function changePage({searching = false, pasted = false, locate} = {}) {
    clearTimeout(searchTimer);
    searchTimer = null;
    // 关键词变化时保留在途读取，让最新条件在它结束后接替。清空搜索或切换隐私模式立即失效。
    if (!searching) stopReading();
    readVersion++;
    // 连续键入期间已是空的加载页，保留输入框和提示，避免反复重建。
    if (!searching || !state.loading) {
      state.loading = true;
      state.error = "";
      clearPage();
      draw();
    }
    // 粘贴已有完整内容，不必等待下一次按键。仍由 refresh 合并在途的读取。
    if (searching && !pasted) {
      searchTimer = setTimeout(() => { searchTimer = null; refresh(); },searchDelay);
      return;
    }
    return refresh(locate);
  }
  function search(input, inputType) {
    if (state.privacy || state.failureView || state.query === input.value) return;
    state.query = input.value;
    state.page = 1;
    resetSelection();
    changePage({searching:!!state.query.trim(), pasted:inputType === "insertFromPaste"});
  }
  function submitSearch() {
    if (searchTimer && !state.privacy) refresh();
  }
  // 进度通知不改变查询条件。慢读先显示有效结果，期间的通知最多合并成一次补读。
  function refreshProgress() {
    if (searchTimer || !state.active) return;
    if (state.failureView && state.batchReport.scope && !state.loading && !state.error) {
      const report = state.batchReport;
      const expected = Math.min(pageSize,report.counts.failed - (state.page-1)*pageSize);
      if (report.history.size >= expected) return;
    }
    if (pendingRead) pendingRead.progress = true;
    else refresh();
  }
  // 翻页、筛选和明确刷新仍须让旧结果失效。
  function refresh(locate, recheck = false) {
    if (!state.active) return Promise.resolve();
    clearTimeout(searchTimer);
    searchTimer = null;
    readVersion++;
    if (state.failureView && !M.failureCount(state.batchReport)) {
      leaveFailures();
      if (!state.loading) {
        state.loading = true;
        clearPage();
        draw();
      }
    }
    const request = {query:state.query,filter:state.filter || null,page:state.page};
    const scopeFailureId = state.failureView && state.batchReport.scope ? state.batchReport.taskId : null;
    if (state.failureView && !scopeFailureId) {
      const visible = M.reportPage(state.batchReport.failures,state.page,pageSize);
      state.page = visible.current;
      request.page = 1;
      request.reportIds = visible.rows;
    }
    if (locate) request.locate = locate;
    // 搜索词可以被替换，手动复核要保留到下一次真正发出请求。
    recheckQueued ||= recheck;
    const current = pendingRead ??= {};
    current.progress = false;
    current.request = request;
    current.scopeFailureId = scopeFailureId;
    // 核对已选范围时锁住勾选和旧确认框，防止回读把本地刚修改的排除项覆盖。
    if ((recheck || (state.scope && !state.busy && !state.loading)) && !current.reviewing) {
      state.selectionVersion++;
      current.reviewing = true;
      core.selection(state.items,state.matched);
      if (core.dialogs.draft?.batch) core.dialogs.sync();
    }
    if (state.loading && !current.timer) {
      current.timer = setTimeout(() => {
        if (pendingRead !== current || !state.loading || !state.active) return;
        current.slow = true;
        draw();
      },1200);
    }
    current.promise ??= readLatest(current);
    return current.promise;
  }
  // 仅开启本机诊断时观察绘制，不延迟页面返回，也不让两帧回调持有整页资料。
  function measurePaint(timing, seq) {
    const drawn = Date.now();
    window.requestAnimationFrame(() => window.requestAnimationFrame(() => {
      if (!state.active || seq !== readVersion) return;
      const end = Date.now();
      if (end - timing.sent < 200) return;
      const {id,entered,returned,dispatch,queue,access,query,subscriptions,release,resume,sent,received} = timing;
      window.console.debug("gpt_slow_list_ms",{
        id,send:entered-sent,dispatch,queue,access,query,subscriptions,release,resume,
        receive:received-returned,draw:drawn-received,paint:end-drawn,total:end-sent
      });
    }));
  }
  async function readLatest(current) {
    try {
      while (pendingRead === current && !searchTimer) {
        const seq = readVersion;
        let timing;
        try {
          if (recheckQueued) {
            current.request.recheck = true;
            recheckQueued = false;
          }
          let request = current.request, scopeFailures;
          if (current.scopeFailureId) {
            scopeFailures = await core.api("scopeFailures",{taskId:current.scopeFailureId,page:request.page});
            if (seq !== readVersion || pendingRead !== current) continue;
            if (!Array.isArray(scopeFailures.rows) || !scopeFailures.rows.length || scopeFailures.rows.length > pageSize ||
                !Number.isSafeInteger(scopeFailures.total) || !Number.isSafeInteger(scopeFailures.page) ||
                scopeFailures.page < 1 || scopeFailures.page > Math.ceil(scopeFailures.total/pageSize)) {
              throw "本批失败记录读取异常，请重试";
            }
            request = {...request,page:1,reportIds:scopeFailures.rows.map(row => row.id)};
          }
          const reviewVersion = state.selectionVersion;
          if (state.scope && !state.busy && !request.reportIds) {
            const {mode,roster,excluded} = state.scope;
            request = {...request,reviewScope:{all:mode==="all",roster,excluded:[...excluded]}};
          }
          if (needsReview(request)) request = {...request,reviewIds:[...state.selected.keys()]};
          const data = await core.dialogs.subscriptions.readList(request);
          if (seq !== readVersion || pendingRead !== current) continue;
          if (data.readOnly && !state.locked) { resetSelection(); core.dialogs.dismiss(true); }
          state.locked = data.readOnly;
          replacePage(data,request,scopeFailures,reviewVersion);
          timing = data.timing;
          state.error = "";
        } catch (err) {
          if (seq !== readVersion || pendingRead !== current) continue;
          state.error = message(err);
          clearPage();
          resetSelection();
          if (!["edit","settings"].includes(core.dialogs.draft?.type) && !core.dialogs.sessions.hasResult) core.dialogs.dismiss(true);
        }
        current.reviewing = false;
        state.loading = false;
        state.syncingBatch = false;
        if (state.report) state.report.syncing = false;
        draw();
        core.dialogs.sync();
        if (timing) measurePaint(timing,seq);
        break;
      }
    } finally {
      if (pendingRead === current) {
        stopReading();
        if (current.progress && state.busy && !state.error) refreshProgress();
      }
    }
  }
  function close() {
    readVersion++;
    state.syncingBatch = false;
    stopReading();
    recheckQueued = false;
    clearTimeout(searchTimer);
    searchTimer = null;
    resetSelection();
    clearPage();
  }
  return {
    changePage, refresh, refreshProgress, retryRead, search, submitSearch, close, resetSelection, reconcileScope, dismissIssue, restrictActions,
    toggleFailures, leaveFailures, supersede, invalidateScope,
    get slow() { return !!pendingRead?.slow; },
    get version() { return readVersion; },
    get pending() { return !!pendingRead || !!searchTimer; },
    get reviewing() { return !!pendingRead?.reviewing; },
  };
};
