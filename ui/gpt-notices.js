// 关闭提示是显示偏好。只记录手动关闭过的账号和尝试标记，不保存错误正文或账号摘要。
window.createGptNotices = function (core) {
  "use strict";
  const {state,api,find,draw} = core;
  const key = "cg_gpt_dismissed_v1";
  const M = window.GptModel;
  let saved;
  function records() {
    if (saved) return saved;
    saved = new Map();
    try {
      for (const [name,stamp] of JSON.parse(displayStore.getItem(key) || "[]")) {
        if (typeof name === "string" && (M.validStamp(stamp) || typeof stamp === "string")) {
          saved.set(name,{stamp});
        }
      }
    } catch { /* 偏好不可用时，本次打开期间仍能关闭提示。 */ }
    return saved;
  }
  function snapshot() {
    const values = [];
    for (const [name,mark] of saved) {
      const stamp = mark.temporary ? mark.savedStamp : mark.stamp;
      if (stamp) values.push([name,stamp]);
    }
    return JSON.stringify(values);
  }
  function save() {
    if (state.readOnly) return;
    saveDisplayPref(key,displayStore.setLatest ? snapshot : snapshot());
  }
  function remember(name,stamp,taskId,pending = false) {
    const previous = records().get(name);
    const mark = {stamp,taskId,pending,temporary:state.readOnly};
    // 只读期间的同名提示只影响当前窗口，排队中的快照仍须保留原来可写的标记。
    if (mark.temporary) mark.savedStamp = previous?.temporary ? previous.savedStamp : previous?.stamp;
    saved.set(name,mark);
    // 任务编号只在当前窗口使用。同一时间标记无需再次序列化全部偏好。
    if (stamp && (previous?.stamp !== stamp || previous.temporary)) save();
  }
  function dismissReceipt(report) {
    const row = report.rows[0];
    if (M.blocked(row) || row.local) return;
    remember(report.kind+":"+row.id,row.recordedAt,report.taskId,true);
  }
  // 登录摘要与两项检查的字段布局不同，关闭标记统一按账号、操作和当次事件区分。
  function attempt(a,kind) {
    return kind === "login" ? {error:a.loginError,attemptedAt:a.loginAttemptedAt,interrupted:a.loginInterrupted} : a[kind];
  }
  function dismissCheck(a,context,issue) {
    const {kind} = issue, h = attempt(a,kind);
    const report = context.issueReport;
    // 回执和列表可能先后到达，且两者的时间可能相差一秒。列表确认后以实际尝试时间为准。
    const pending = !context.entry?.local && !!(report?.syncing || (report?.batch && report === state.report && state.busy));
    const stamp = !pending && h.error ? h.attemptedAt : issue.stamp;
    // 跨页批量的普通列表只有检查摘要，进入失败筛选后才有同一批的报告行。
    const batch = state.batchReport;
    const scope = !state.busy && batch?.scope && batch.kind === kind ? batch : null;
    remember(kind+":"+a.id,stamp,(report || scope)?.taskId,pending);
    if (pending) a.dismissedIssue = {kind,pending:true};
  }
  // 普通列表没有跨页报告行。仅在关闭时间与新批次重叠时查询本机失败记录，跳过项不重弹。
  function checkCollision(name,mark,id,taskId) {
    if (mark.checkedTask === taskId) return;
    mark.checkedTask = taskId;
    api("scopeFailureMember",{taskId,id}).then(found => {
      if (!found || saved.get(name) !== mark || mark.checkedTask !== taskId ||
          (state.batchReport && state.batchReport.taskId !== taskId)) return;
      saved.delete(name);
      save();
      if (state.active && find(id)) draw(id);
    }).catch(() => {
      if (mark.checkedTask === taskId) delete mark.checkedTask;
    });
  }
  function confirm(accounts) {
    if (!saved?.size) return;
    const batch = state.batchReport;
    let changed = false;
    for (const a of accounts) {
      if (a.damaged) continue;
      let context;
      for (const kind of ["login","token","trial"]) {
        const name = kind+":"+a.id, mark = saved.get(name);
        if (!mark) continue;
        const {issueReport} = context ??= M.resultContext(a,state);
        const h = attempt(a,kind);
        // 只回收已经被较新结果取代的关闭标记。仍可查看的原始报告需要保留关闭状态。
        const retained = batch && batch.taskId === mark.taskId && batch.kind === kind;
        const superseded = !retained && !mark.pending && !h.interrupted && h.attemptedAt > mark.stamp;
        if (superseded || (issueReport?.kind === kind && issueReport.taskId !== mark.taskId)) {
          // 清掉同秒内上一批的标记，避免收起新一批的报告后又把新错误隐藏。
          saved.delete(name);
          changed = true;
        } else if (!issueReport && !mark.pending && h.error && h.attemptedAt === mark.stamp &&
                   batch?.scope && batch === state.report && !state.busy && batch.kind === kind &&
                   batch.counts.failed && batch.taskId !== mark.taskId && mark.stamp >= batch.startedAt) {
          checkCollision(name,mark,a.id,batch.taskId);
        } else if (mark.pending && !h.interrupted) {
          mark.pending = false;
          if (h.error && h.attemptedAt && mark.stamp !== h.attemptedAt) {
            mark.stamp = h.attemptedAt;
            changed = true;
          }
        }
      }
    }
    if (changed) save();
  }
  function hidden(a,context,issue) {
    const mark = records().get(issue.kind+":"+a.id);
    if (!mark) return false;
    // 新任务即便在同一秒返回相同报错，也要再次提示。保留报告时按任务编号识别同一行。
    if (context.issueReport) return mark.taskId === context.issueReport.taskId;
    return mark.pending || mark.stamp === issue.stamp;
  }
  function historyHidden(id,batch) {
    return !!batch.taskId && records().get(batch.kind+":"+id)?.taskId === batch.taskId;
  }
  function dismissSubscription(id,stamp) {
    remember("subscription:"+id,stamp);
  }
  function subscriptionHidden(id,stamp) {
    return records().get("subscription:"+id)?.stamp === stamp;
  }
  function subscriptionFinished(id) {
    if (records().delete("subscription:"+id)) save();
  }
  return {dismissCheck,dismissReceipt,confirm,hidden,historyHidden,dismissSubscription,subscriptionHidden,subscriptionFinished};
};
