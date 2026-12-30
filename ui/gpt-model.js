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
  const awaitingLogin = a => a.status === "pending" && !a.hasSession && (a.logoutUnsaved || validStamp(a.loginAt));
  const canManageSessions = (a,state) => canCheck(a,"token") &&
    !state.busy && !state.sessionBusy && !state.readOnly && !state.loading && !state.error;
  // 复制本地资料与账号是否允许检查、编辑无关。隔离和隐私保护始终优先。
  function canCopy(a, field, state) {
    if (!a || a.damaged || state.privacy) return false;
    if (field === "email") return !!a.email;
    return !state.readOnly && (field === "password" ? !!a.hasPassword : field === "mfa" && !!a.hasMfa);
  }
  const official = row => row?.reason === "officialDisabled" || row?.reason === "officialUnsaved";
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
  function resultContext(a, state) {
    const r = state.report?.superseded?.has(a.id) ? null : state.report;
    const stage = state.stageId !== a.id ? "" : state.stage === "trialAuth" ? "trial" : state.stage;
    const report = r && !r.batch && r.ids[0] === a.id ? r : null;
    const entry = r?.byId ? r.byId.get(a.id) :
      r?.batch ? r.rows.find(row => row.id === a.id) : report?.rows[0];
    const confirmed = !state.busy && !r?.syncing && (entry?.outcome === "yes" || entry?.outcome === "no") ? r.kind : "";
    const activeKind = state.busy && state.stageId === a.id && r?.remaining?.has(a.id) ? r.kind : "";
    return {stage,activeKind,report,row:report && entry,entry,kind:entry && r.kind,confirmed,privacy:state.privacy};
  }
  // 两项检查独立保留最近一次明确结论。失败时间只用于下方提示。
  function checkResult(a, kind, {stage,entry,kind:task,confirmed}) {
    const h = a[kind], token = kind === "token";
    const known = result(kind,h.value);
    const failed = entry?.outcome === "failed" || entry?.outcome === "cancelled";
    const loginFailed = a.loginError && validStamp(a.loginAttemptedAt) && a.loginAttemptedAt > (h.checkedAt || 0);
    const earlierTrial = !token && validStamp(a.loginAt) && h.checkedAt < a.loginAt;
    const pending = a.dismissedIssue?.pending && a.dismissedIssue.kind;
    const invalid = token && h.value === false && (a.status === "retired" || invalidSession(a));
    const precheckFailed = token && a.trial.precheckFailed &&
      (h.checkedAt || 0) <= a.trial.attemptedAt && confirmed !== "token" && confirmed !== "login";
    const previous = !invalid && (loginOnly(a) || loginFailed || earlierTrial || precheckFailed ||
      pending === kind || pending === "login" || !!h.error || h.restricted ||
      awaitingLogin(a) ||
      stage === kind || (failed && (task === kind || task === "login")));
    if (!known || !validStamp(h.checkedAt)) {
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
    if (entry?.outcome === "failed" || entry?.outcome === "cancelled") {
      const stamp = kind === "login" ? a.loginAttemptedAt : a[kind].attemptedAt;
      return {kind,stamp:report?.syncing || entry.local ? 0 : stamp,error:entry.text,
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
    const pending = Math.max(0, report.total - report.rows.length);
    const cancelled = !(pending && report.error) && (!!counts.cancelled || (pending > 0 && !!report.cancelled));
    return {counts, pending, cancelled};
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
    return { counts:{yes:0,no:0,skip:0,failed:0}, plans:{token:0,missing:0,renewed:0},
      skipped:{retired:0,officialDisabled:0,isolated:0}, retryable:0 };
  }
  function reportData(rows = []) {
    const data = { rows:[], byId:new Map(), ...emptyTotals() };
    for (const row of rows) addResult(data,row);
    return data;
  }
  // 完成后明细仅需邮箱。可重选的失败项保留按钮条件，其他快照和未开始的编号立即释放。
  function compactReport(report) {
    report.remaining = null;
    if (!report.batch) return;
    report.ids = [];
    if (report.retryable === report.total) return;
    const retry = new Map();
    for (const row of report.rows) {
      const item = report.people.get(row.id);
      if (!item) continue;
      if (row.outcome === "failed" && !blocked(row)) retry.set(row.id,item);
      else row.email = item.email;
    }
    report.people = retry;
  }
  // 完成事件和最终回复通常完全相同。只补缺失的尾部，顺序或内容变化时以最终回复为准。
  function finishReport(data,rows = []) {
    const matched = data.rows.length <= rows.length && data.rows.every((seen,i) => {
      const row = rows[i];
      return row && seen.id === row.id && seen.outcome === row.outcome && seen.text === row.text &&
        seen.planSource === row.planSource && seen.renewed === row.renewed && seen.reason === row.reason &&
        seen.officialReason === row.officialReason && seen.officialAt === row.officialAt && seen.invalidAt === row.invalidAt;
    });
    if (!matched) {
      data.rows.length = 0;
      data.byId.clear();
      Object.assign(data,emptyTotals());
    }
    for (let i = data.rows.length; i < rows.length; i++) addResult(data,rows[i]);
  }
  function addResult(data, row) {
    if (!row || data.byId.has(row.id)) return;
    const {counts, plans} = data;
    data.byId.set(row.id,row);
    data.rows.push(row);
    if (row.outcome === "cancelled" || Object.hasOwn(counts,row.outcome)) {
      counts[row.outcome] = (counts[row.outcome] || 0) + 1;
    }
    if (row.outcome === "skip" && Object.hasOwn(data.skipped,row.reason)) data.skipped[row.reason]++;
    if (row.outcome === "failed" && !blocked(row)) data.retryable++;
    if (row.outcome !== "yes") return;
    if (row.planSource === "token" || row.planSource === "missing") plans[row.planSource]++;
    if (row.renewed) plans.renewed++;
  }
  function planSummary({plans}) {
    return [plans.renewed && "已续期 "+plans.renewed, plans.token && "登录会话返回套餐 "+plans.token,
      plans.missing && "套餐未获取 "+plans.missing].filter(Boolean).join("　");
  }
  window.GptModel = Object.freeze({ key, labels, associations, picked, reportPage, selectable, loginOnly, official,
    officialLabel, blocked, awaitingLogin, canManageSessions, canCheck, canCopy, checkResult, lastIssue, validStamp,
    resultContext, previousFailure, reportState, latest, result, validProxy, reportData, finishReport, compactReport, addResult, planSummary });
})();
