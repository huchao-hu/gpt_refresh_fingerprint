// 分页、搜索、勾选和本地限制。后端确认之前，进度事件中的限制也必须立即生效。
window.createGptPage = function (core) {
  "use strict";
  const {state, find, draw, message, pageSize} = core;
  const M = window.GptModel;
  const searchDelay = 100;
  let readVersion = 0, pendingRead, searchTimer, recheckQueued = false;
  // 从事件到列表确认之间的临时保护，与可关闭的报告分开。
  const unsaved = new Map(), isolated = new Set();
  function resetSelection() {
    state.selected.clear();
  }
  function isolatedSummary(a) {
    const {email,note,method,sms,payment,plan,planAt,token,trial,loginAt,refreshedAt,expiresAt} = a;
    return {damaged:true,email,note,method,sms,payment,plan,planAt,token,trial,loginAt,refreshedAt,expiresAt};
  }
  // 关闭只影响本页的同一次尝试，不存错误原文。刷新晚于关闭时再绑定实际发生时间。
  function dismissIssue(a) {
    const context = M.resultContext(a,state);
    const issue = M.lastIssue(a,context);
    if (issue) a.dismissedIssue = {kind:issue.kind,stamp:issue.stamp,pending:!!context.report?.syncing};
  }
  function keepDismissed(a) {
    const previous = find(a.id)?.dismissedIssue;
    if (!previous) return;
    const issue = M.lastIssue(a,{});
    if (issue?.kind === previous.kind && (previous.pending || previous.stamp === issue.stamp)) {
      a.dismissedIssue = {kind:issue.kind,stamp:issue.stamp};
    }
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
    state.selected.delete(row.id);
    const {draft,dismiss} = core.dialogs;
    if (!keepDialog && (draft?.id === row.id || (draft?.batch && draft.ids.includes(row.id)))) dismiss(true);
    const index = state.items.findIndex(a => a.id === row.id);
    if (index < 0) return false;
    const a = state.items[index];
    if (row.reason === "isolated") {
      isolated.add(a.id);
      state.items[index] = isolatedSummary(a);
      state.damaged++;
    } else {
      applyRestriction(a,unsaved.get(a.id) || row);
    }
    return true;
  }
  function replacePage(data) {
    const {accounts,total,matched,damaged,page,pages} = data;
    if (!Array.isArray(accounts) || accounts.length > pageSize ||
        ![total,matched,damaged,page,pages].every(Number.isSafeInteger) ||
        page < 1 || page > pages || matched > total || damaged > total ||
        pages !== Math.max(1,Math.ceil(matched/pageSize)) ||
        accounts.length !== Math.min(pageSize,matched-(page-1)*pageSize)) {
      throw "账号分页数据异常，请重新读取";
    }
    // 同一页刷新时剔除不再命中的选择。页码变化不应清掉其他页的选择。
    const visible = new Set(accounts.map(a => a.id));
    const damagedEmails = new Set();
    let unreadable = 0;
    if (!matched) resetSelection();
    else if (state.total === total && matched < state.matched) {
      for (const a of state.items) if (!visible.has(a.id)) state.selected.delete(a.id);
    }
    for (const [index,a] of accounts.entries()) {
      const row = state.report?.superseded?.has(a.id) ? null : state.report?.byId.get(a.id);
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
        keepDismissed(a);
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
    state.logoutCount = data.logoutCount || 0;
    state.subscriptions = data.subscriptions || null;
    Object.assign(state,{items:accounts,total,matched,damaged:damaged+unreadable,page,pages});
  }
  function clearPage() {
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
    if (state.privacy || state.query === input.value) return;
    state.query = input.value;
    state.page = 1;
    resetSelection();
    changePage({searching:!!state.query.trim(), pasted:inputType === "insertFromPaste"});
  }
  function submitSearch() {
    if (searchTimer && !state.privacy) refresh();
  }
  // 同一条件下并发的刷新合并为一次读取和一次最终核对。
  function refresh(locate, recheck = false) {
    if (!state.active) return Promise.resolve();
    clearTimeout(searchTimer);
    searchTimer = null;
    readVersion++;
    const request = {query:state.query,filter:state.filter || null,page:state.page};
    if (locate) request.locate = locate;
    // 搜索词可以被替换，手动复核要保留到下一次真正发出请求。
    recheckQueued ||= recheck;
    const current = pendingRead ??= {};
    current.request = request;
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
          const data = await core.dialogs.subscriptions.readList(current.request);
          if (seq !== readVersion || pendingRead !== current) continue;
          if (data.readOnly && !state.locked) { resetSelection(); core.dialogs.dismiss(true); }
          state.locked = data.readOnly;
          replacePage(data);
          timing = data.timing;
          state.error = "";
        } catch (err) {
          if (seq !== readVersion || pendingRead !== current) continue;
          state.error = message(err);
          clearPage();
          resetSelection();
          if (!["edit","settings"].includes(core.dialogs.draft?.type) && !core.dialogs.sessions.hasResult) core.dialogs.dismiss(true);
        }
        state.loading = false;
        if (state.report) state.report.syncing = false;
        draw();
        core.dialogs.sync();
        if (timing) measurePaint(timing,seq);
        break;
      }
    } finally {
      if (pendingRead === current) stopReading();
    }
  }
  function close() {
    readVersion++;
    stopReading();
    recheckQueued = false;
    clearTimeout(searchTimer);
    searchTimer = null;
    resetSelection();
    clearPage();
  }
  return {
    changePage, refresh, retryRead, search, submitSearch, close, resetSelection, dismissIssue, restrictActions,
    get slow() { return !!pendingRead?.slow; },
    get version() { return readVersion; },
    get pending() { return !!pendingRead || !!searchTimer; },
  };
};
