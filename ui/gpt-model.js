// 房卡从完整快照建立索引。GPT 邮箱由 SQLite 唯一约束保证跨页不重复。
(() => {
  "use strict";
  const key = window.MailModel.addressKey;
  const labels = { pending: "待检查", available: "可用", retired: "已停用", officialDisabled: "官方禁用" };
  const validStamp = stamp => Number.isSafeInteger(stamp) && stamp > 0 && stamp <= 8_640_000_000_000;
  function associations(cards, accounts = []) {
    if (!cards) return null;
    const result = new Map(), seen = new Set();
    for (const { email, accountKey } of cards) {
      const k = key(email);
      if (!k) continue;
      result.set(k, result.has(k) ? null : accountKey || null);
    }
    for (const { email, damaged } of accounts) {
      const k = key(email);
      if (!result.has(k)) continue;
      if (damaged || seen.has(k)) result.set(k, null);
      seen.add(k);
    }
    return result;
  }
  // 仅保留勾选行的展示标识和按钮条件。翻页后不持有上一页摘要。
  function picked(a) {
    const {id,email,status,hasSession,renewable,expiresAt} = a;
    return {id,email,status,hasSession,renewable,expiresAt,token:{value:a.token?.value}};
  }
  function reportPage(rows, page, size) {
    const pages = Math.max(1, Math.ceil(rows.length / size));
    const current = Math.max(1, Math.min(page, pages));
    return { rows: rows.slice((current - 1) * size, current * size), pages, current };
  }
  const loginOnly = a => a?.status === "retired" || a?.status === "officialDisabled";
  const invalidSession = a => !!a && (a.retirementUnsaved || (a.hasSession && a.token?.value === false));
  const selectable = a => !!a && !a.damaged && !loginOnly(a) && !invalidSession(a) && !a.logoutUnsaved;
  const isSelected = (a,state) => selectable(a) && (state.scope ?
    !state.scope.excluded.has(a.id) : state.selected.has(a.id));
  const failureCount = report => report?.scope ? report.counts.failed : report?.failures.length || 0;
  const awaitingLogin = a => a.status === "pending" && !a.hasSession && (a.logoutUnsaved || validStamp(a.loginAt));
  // 汇总先于列表返回，旧卡片在状态确认前仍然只读。
  const actionsLocked = state => !!(state.busy || state.syncingBatch || state.sessionBusy || state.readOnly);
  const canManageSessions = (a,state) => canCheck(a,"token") &&
    !actionsLocked(state) && !state.loading && !state.error;
  // 复制本地资料与账号是否允许检查、编辑无关。隔离和隐私保护始终优先。
  function canCopy(a, field, state) {
    if (!a || a.damaged || state.privacy) return false;
    if (field === "email") return !!a.email;
    return !state.readOnly && (field === "password" ? !!a.hasPassword : field === "mfa" && !!a.hasMfa);
  }
  const official = row => row?.reason === "officialDisabled" || row?.reason === "officialUnsaved";
  const issueRow = row => row?.outcome === "failed" || row?.outcome === "cancelled";
  const blocked = row => official(row) || ["retired","isolated","invalidSession","invalidSessionUnsaved"].includes(row?.reason);
  function officialLabel(code) {
    if (code === "account_deleted") return "官方已删除账号";
    if (code === "account_deactivated") return "官方已禁用账号";
    return "官方禁用";
  }
  function canCheck(a, kind) {
    return selectable(a) && !!a.hasSession &&
      (kind !== "trial" || a.renewable || a.expiresAt * 1000 > Date.now());
  }
  function result(kind, value) {
    if (typeof value !== "boolean") return null;
    if (kind === "trial") return value ? "有试用资格" : "无试用资格";
    return value ? "Token 有效" : "Token 失效";
  }
  function reportFor(id,state) {
    const current = state.report;
    if (current && !current.batch && current.ids[0] === id) return current;
    return state.batchReport || (current?.batch ? current : null);
  }
  // 索引的初值是等待中的原始序号。收到结果后就地替换，失败则移到 history。
  const awaitingResult = (report,id) => typeof report?.byId?.get(id) === "number";
  function completedRow(report,id) {
    const value = report.byId.get(id);
    return typeof value === "number" ? undefined : value;
  }
  function entryFor(r,id) {
    const entry = r?.byId ? completedRow(r,id) || r.history?.get(id) : r?.rows.find(row=>row.id===id);
    return entry?.superseded ? undefined : entry;
  }
  function reportEntry(id,state) {
    return entryFor(reportFor(id,state),id);
  }
  function resultContext(a, state) {
    const r = reportFor(a.id,state);
    const stage = state.stageId !== a.id ? "" : state.stage === "trialAuth" ? "trial" : state.stage;
    const report = r && !r.batch ? r : null;
    const entry = entryFor(r,a.id);
    const confirmed = !(state.busy && r===state.report) && !r?.syncing &&
      (entry?.outcome === "yes" || entry?.outcome === "no") ? r.kind : "";
    const pending = state.busy && r?.batch && r === state.report && !entry &&
      (r.scope || awaitingResult(r,a.id));
    const checking = pending && (r.kind === "login" ?
      a.loginInterrupted && a.loginAttemptedAt >= r.startedAt :
      a[r.kind]?.interrupted && a[r.kind].attemptedAt >= r.startedAt);
    const activeKind = state.busy && (checking || (state.stageId === a.id && awaitingResult(r,a.id))) ? r.kind : "";
    return {stage:checking && r.kind !== "login" ? r.kind : stage,activeKind,report,row:report && entry,entry,kind:entry && r.kind,
      issueReport:issueRow(entry) ? r : null,confirmed,privacy:state.privacy};
  }
  // 两项检查独立保留最近一次明确结论。失败时间只用于下方提示。
  function checkResult(a, kind, {stage,entry,kind:task,confirmed}) {
    const h = a[kind], token = kind === "token";
    const known = result(kind,h.value);
    const loginFailed = a.loginError && validStamp(a.loginAttemptedAt) && a.loginAttemptedAt > (h.checkedAt || 0);
    const earlierTrial = !token && validStamp(a.loginAt) && h.checkedAt < a.loginAt;
    const pending = a.dismissedIssue?.pending && a.dismissedIssue.kind;
    const invalid = token && h.value === false && (a.status === "retired" || invalidSession(a));
    const precheckFailed = token && a.trial.precheckFailed &&
      (h.checkedAt || 0) <= a.trial.attemptedAt && confirmed !== "token" && confirmed !== "login";
    const previous = !invalid && (loginOnly(a) || loginFailed || earlierTrial || precheckFailed ||
      pending === kind || pending === "login" || !!h.error || h.restricted ||
      awaitingLogin(a) ||
      stage === kind || (issueRow(entry) && (task === kind || task === "login")));
    if (!known || !validStamp(h.checkedAt)) {
      if (stage === kind && h.interrupted) return latest(a,kind,stage);
      const text = previous || h.checkedAt ? (token ? "Token 未确认" : "试用未确认") : latest(a,kind,"").text;
      return {text,tone:""};
    }
    if (previous) return {text:known,stamp:h.checkedAt,previous:true,tone:""};
    const item = invalid ? {text:known,tone:"bad"} : latest(a,kind,"");
    return {...item,stamp:h.checkedAt,current:confirmed === kind};
  }
  // 报告先于列表返回时，只使用本次报告的结论，不挪用旧的尝试时间。
  function lastIssue(a,{entry,kind,report,activeKind}) {
    if (entry && blocked(entry)) return null;
    if (issueRow(entry)) {
      const stamp = kind === "login" ? a.loginAttemptedAt : a[kind].attemptedAt;
      return {kind,stamp:entry.recordedAt || (report?.syncing || entry.local ? 0 : stamp),error:entry.text,
        cancelled:entry.outcome === "cancelled",restricted:entry.reason === "trialRestricted"};
    }
    // 活动项已预写中断恢复记录。只有任务结束或退出后才能把它作为失败提示。
    if (activeKind) return null;
    const locked = loginOnly(a);
    if (awaitingLogin(a) && !a.loginError) return null;
    if (a.loginError && validStamp(a.loginAttemptedAt) && (!a.officialAt || a.loginAttemptedAt >= a.officialAt) &&
        (locked || a.loginAttemptedAt >= Math.max(a.token.attemptedAt || 0,a.trial.attemptedAt || 0))) {
      return {kind:"login",stamp:a.loginAttemptedAt,error:a.loginError,cancelled:a.loginCancelled};
    }
    if (locked) return null;
    const useTrial = a.trial.error && (!a.token.error || a.trial.attemptedAt > a.token.attemptedAt);
    const h = useTrial ? a.trial : a.token;
    if (!h.error) return null;
    return {kind:useTrial ? "trial" : "token",stamp:h.attemptedAt,error:h.error,
      cancelled:h.cancelled,restricted:h.restricted};
  }
  function previousFailure(a, kind, confirmed) {
    const item = a[kind], other = kind === "token" ? "trial" : "token";
    if (!item.error) return false;
    if (confirmed) return confirmed === other || (kind === "trial" && confirmed === "login");
    const latest = a[other];
    return (latest.attemptedAt || latest.checkedAt || 0) > (item.attemptedAt || item.checkedAt || 0);
  }
  function reportState(report) {
    const {counts} = report;
    const processed = report.processed ?? report.rows.length;
    const pending = Math.max(0, report.total - processed);
    const cancelled = !(pending && report.error) && (!!counts.cancelled || (pending > 0 && !!report.cancelled));
    return {counts, processed, pending, cancelled};
  }
  // 表单已有列名，短文案与卡片使用同一套结果判断。
  function latest(a, kind, stage, compact = false) {
    const h = a[kind], token = kind === "token";
    const prefix = compact ? "" : token ? "Token " : "试用";
    const action = token ? "检查" : "查询";
    if (stage === kind) return { text: prefix+action+"中", tone: "info" };
    if (!token && h.restricted) return { text: prefix+"查询受限", tone: "warn" };
    if (token && !a.hasSession && !h.error && h.value !== false)
      return { text: compact ? "未检查" : "待登录", tone: compact ? "" : "warn" };
    if (h.error) return { text: prefix+action+(h.cancelled ? "已取消" : "失败"), tone: "warn" };
    if (token && h.value === true && a.expiresAt && a.expiresAt * 1000 <= Date.now())
      return a.renewable ? { text: prefix+"待续期", tone: "warn" } : { text: prefix+"已到期", tone: "bad" };
    if (!h.checkedAt) return { text: compact ? "未"+action : token ? "Token 未检查" : "试用未查", tone: token && !compact ? "warn" : "" };
    const text = result(kind, h.value);
    if (!text) return { text: compact ? "未确认" : token ? "Token 未确认" : "试用资格未确认", tone: "warn" };
    const short = token ? (h.value ? "有效" : "失效") : (h.value ? "有资格" : "无资格");
    return { text: compact ? short : text, tone: h.value ? "ok" : token ? "bad" : "" };
  }
  function validProxy(s) {
    if (!s) return true;
    try {
      const u = new URL(s);
      return s.length <= 2048 && !/\s/.test(s) && ["http:", "https:"].includes(u.protocol) &&
        u.hostname && u.port !== "0" && u.pathname === "/" && !u.search && !u.hash && /^https?:\/\//i.test(s);
    } catch { return false; }
  }
  function emptyTotals() {
    return { counts:{yes:0,no:0,invalid:0,official:0,skip:0,failed:0}, plans:{token:0,missing:0,renewed:0},
      skipped:{login:0,retired:0,officialDisabled:0,isolated:0}, failures:[], history:new Map() };
  }
  // 两种检查沿用原始结果。先判断是否实际执行，同一个原因不会重复计入失败。
  function reportBucket(kind,row) {
    if (row.outcome === "skip" || row.outcome === "cancelled") return row.outcome;
    if (official(row)) return "official";
    if (row.reason === "invalidSession" || row.reason === "invalidSessionUnsaved" ||
        (kind === "token" && row.outcome === "no")) return "invalid";
    return row.outcome;
  }
  function reportData(rows = [], expectedIds = []) {
    const data = { rows:[], byId:new Map(), ...emptyTotals() };
    expectedIds.forEach((id,position)=>data.byId.set(id,position));
    for (const row of rows) addResult(data,row);
    return data;
  }
  // 汇总只需统计和失败历史。当前页保留少量结果，防止列表尚未同步时丢失状态。
  function compactReport(report, visible = []) {
    report.positions = null;
    if (!report.batch) return;
    const summary = new Map();
    report.processed = report.rows.length;
    report.ids = [];
    report.rows = [];
    for (const {id} of visible) {
      const row = completedRow(report,id);
      if (row) summary.set(id,blocked(row) ? row : {outcome:row.outcome});
    }
    report.byId = summary;
  }
  function supersedeResult(batch,id,recovery,confirmed = false) {
    batch?.byId.delete(id);
    const history = batch?.history.get(id);
    // 仅原失败名单中的账号需要跨页保留变更。
    if (!history && !(batch?.scope && (confirmed || batch.historyEdits.has(id)))) return;
    const edit = {superseded:true,...recovery};
    if (batch.scope) batch.historyEdits.set(id,edit);
    if (history) {
      delete history.recoveredAt;
      delete history.ineligible;
      delete history.dismissed;
      Object.assign(history,edit);
    }
    return history;
  }
  function sameResult(seen,row) {
    return row && seen.id === row.id && seen.outcome === row.outcome && seen.text === row.text &&
      seen.planSource === row.planSource && seen.renewed === row.renewed && seen.reason === row.reason &&
      seen.officialReason === row.officialReason && seen.officialAt === row.officialAt &&
      seen.invalidAt === row.invalidAt && seen.recordedAt === row.recordedAt;
  }
  // 进度按送达顺序展示，最终回复按原顺序返回。只有真实更正才重建统计。
  function finishReport(data,rows = []) {
    const {positions} = data;
    data.positions = null;
    const matched = data.rows.length <= rows.length && data.rows.every((seen,i) =>
      sameResult(seen,rows[positions?.[i] ? positions[i]-1 : i]));
    if (!matched) {
      data.rows.length = 0;
      data.byId.clear();
      Object.assign(data,emptyTotals());
    }
    const firstNew = data.rows.length;
    // 乱序时漏报的可能是中间一项，按编号去重，只把缺项追加到末尾。
    if (firstNew < rows.length) {
      for (let i = positions ? 0 : firstNew; i < rows.length; i++) addResult(data,rows[i]);
    }
    return firstNew;
  }
  function addProgress(data,row) {
    const next = data.rows.length;
    const position = data.byId.get(row.id);
    if (typeof position !== "number") return false;
    // 顺序一致时零分配。仅发生换位才分配位置表，0 表示原位。
    if (position !== next) {
      data.positions ??= new Uint32Array(data.total);
      data.positions[next] = position + 1;
    }
    // 事件反序列化会重复创建相同的编号和提示。只复用字符串，不修改外部事件。
    if (data.batch && (row.outcome === "yes" || row.outcome === "no")) {
      const last = data.rows[next-1]?.text;
      row = {...row,id:data.ids[position],text:last === row.text ? last : row.text};
    }
    appendResult(data,row);
    return true;
  }
  function addResult(data, row) {
    if (!row || completedRow(data,row.id) || data.history.has(row.id)) return;
    appendResult(data,row);
  }
  function appendResult(data,row) {
    const {counts, plans} = data;
    const bucket = reportBucket(data.kind,row);
    // 本批失败从收到结果时就只存一份必要字段。结束时无需再遍历或复制整批失败记录。
    if (bucket === "failed") {
      const {id,outcome,reason,recordedAt} = row;
      if (!row.local) {
        const last = data.rows.at(-1)?.text;
        const text = last === row.text ? last : row.text;
        row = reason ? {id,outcome,reason,text,recordedAt} : {id,outcome,text,recordedAt};
      }
      data.failures.push(id);
      data.byId.delete(id);
      data.history.set(id,row);
    } else {
      data.byId.set(row.id,row);
    }
    data.rows.push(row);
    if (bucket === "cancelled" || Object.hasOwn(counts,bucket)) {
      counts[bucket] = (counts[bucket] || 0) + 1;
    }
    if (bucket === "skip") {
      const why = row.reason || "login";
      if (Object.hasOwn(data.skipped,why)) data.skipped[why]++;
    }
    if (bucket !== "yes") return;
    if (row.planSource === "token" || row.planSource === "missing") plans[row.planSource]++;
    if (row.renewed) plans.renewed++;
  }
  function planSummary({plans}) {
    return [plans.renewed && "已续期 "+plans.renewed, plans.token && "登录会话返回套餐 "+plans.token,
      plans.missing && "套餐未获取 "+plans.missing].filter(Boolean).join("　");
  }
  window.GptModel = Object.freeze({ key, labels, associations, picked, reportPage, selectable, isSelected, failureCount, loginOnly, official,
    officialLabel, blocked, issueRow, awaitingLogin, actionsLocked, canManageSessions, canCheck, canCopy, checkResult, lastIssue, validStamp,
    resultContext, reportEntry, previousFailure, reportState, latest, result, validProxy, reportData, finishReport, compactReport,
    supersedeResult, awaitingResult, addProgress, addResult, planSummary });
})();
