// 两个页面共用提交中的收件请求。已登记的任务始终以后端为准。
(() => {
  "use strict";
  const pending = new Map(), cancelling = new Map(), listeners = new Set();
  const invoke = async (action, args = {}) =>
    window.__TAURI__.core.invoke("mail_command", { request: { action, ...args } });
  const running = job => job?.state === "RUNNING" || job?.state === "QUEUED";
  const remainingMs = job => Math.max(0, Math.min(60000, job.wait.deadline - Date.now()));
  const subscribe = fn => {
    listeners.add(fn);
    return () => listeners.delete(fn);
  };
  function submit(accountId, aliasId, wait, checkRoute = false) {
    if (pending.has(accountId)) return;
    const requestId = crypto.randomUUID(), startedAt = Date.now();
    const args = { aliasId, requestId };
    if (checkRoute) args.expectedReceiverId = accountId;
    const entry = { aliasId, accountId };
    if (wait) {
      args.startedAt = startedAt;
      entry.id = "wait-" + requestId;
      entry.wait = { mode: "CONNECTING", deadline: startedAt + 60000 };
    }
    pending.set(accountId, entry);
    entry.submitted = invoke(wait ? "waitForMail" : "receive", args);
    return entry;
  }
  function release(entry, changedPage) {
    if (pending.get(entry.accountId) !== entry) return;
    pending.delete(entry.accountId);
    if (changedPage) for (const fn of listeners) fn(entry.accountId);
  }
  function cancel(jobId, accountId) {
    if (cancelling.has(jobId)) return cancelling.get(jobId);
    const entry = pending.get(accountId);
    const request = invoke("cancel", { jobId }).catch(async error => {
      // 点击停止时原提交可能尚未登记。只重试停止本次创建的等待，不能误停加入的任务。
      if (entry?.id !== jobId) throw error;
      const registered = await entry.submitted;
      if (!registered.joined && registered.jobId === jobId) await invoke("cancel", { jobId });
    }).finally(() => cancelling.delete(jobId));
    cancelling.set(jobId, request);
    return request;
  }
  window.MailReceive = Object.freeze({ invoke, pending, running, remainingMs, submit, release, cancel, subscribe });
})();
