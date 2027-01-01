// 关闭提示是显示偏好。只记录手动关闭过的账号和尝试标记，不保存错误正文或账号摘要。
window.createGptNotices = function (state) {
  "use strict";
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
  function save() {
    if (state.readOnly) return;
    const values = [];
    for (const [name,{stamp,temporary}] of saved) {
      if (stamp && !temporary) values.push([name,stamp]);
    }
    saveDisplayPref(key,JSON.stringify(values));
  }
  function remember(name,stamp,taskId,pending = false) {
    records().set(name,{stamp,taskId,pending,temporary:state.readOnly});
    if (stamp) save();
  }
  function dismissReceipt(report) {
    const row = report.rows[0];
    if (report.kind === "login" || M.blocked(row) || row.local) return;
    remember(report.kind+":"+row.id,row.recordedAt,report.taskId,true);
  }
  function dismissCheck(a,context,issue) {
    const {kind} = issue, h = a[kind];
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
  function confirm(accounts) {
    if (!saved?.size) return;
    let changed = false;
    for (const a of accounts) {
      if (a.damaged) continue;
      for (const kind of ["token","trial"]) {
        const name = kind+":"+a.id, mark = saved.get(name);
        if (!mark) continue;
        const {issueReport} = M.resultContext(a,state);
        const h = a[kind];
        if (issueReport?.kind === kind && issueReport.taskId !== mark.taskId) {
          // 清掉同秒内上一批的标记，避免收起新一批的报告后又把新错误隐藏。
          saved.delete(name);
          changed = true;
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
    if (issue.kind === "login") return a.dismissedIssue?.kind === "login";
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
