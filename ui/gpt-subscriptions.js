// 页面只持有当前页的订阅摘要。定时查询由主实例负责，页面计时器只更新本地倒计时。
window.createGptSubscriptions = function (core, modal) {
  "use strict";
  const {state,root,$,api,find} = core;
  const V = window.GptSubscriptionView;
  const {btn,icon,esc} = window.GptView;
  const submitting = new Set(), busy = new Map(), errors = new Map(), completed = new Map();
  const reconciled = new Map();
  let tail = Promise.resolve(), revision = 0, statusTimer, statusRead, dirty = false;
  state.subscriptionBusy = busy;
  state.subscriptionErrors = errors;
  let timer, timerAt, listener, releaseTimer, currentPage;
  const now = () => Math.floor(Date.now()/1000);

  function banner() {
    const panel = state.subscriptions;
    const text = panel?.proxyBlocked ? "无法读取订阅代理，订阅刷新已暂停。请重新设置或清除代理。" :
      panel?.unavailable ? esc(panel.issue || "订阅信息暂时无法读取，请刷新账号列表。") : "";
    $("#gs-notice").innerHTML = text ? icon("warn")+text+
      (!state.readOnly && panel.proxyBlocked ? btn("subscription-settings","打开设置","","gp-link"):"") : "";
  }
  function patch(id, {since,starting,plans} = {}) {
    const at = now();
    const changed = Array.isArray(id) ? new Set(id) : null;
    for (const card of root.querySelectorAll(".gp-card[data-id]")) {
      const key = card.dataset.id;
      if (changed ? !changed.has(key) : id && key !== id) continue;
      const a = find(key), el = card.querySelector(".gs-row");
      const recheck = state.subscriptionRechecks?.[key];
      if (!a || !el || (since && !(recheck>since && recheck<=at) &&
          !V.changedAt(a,state.subscriptions?.items?.[key],since,at))) continue;
      if (plans?.has(key)) {
        const badge = card.querySelector(".gp-meta .plan-badge");
        if (badge && badge.dataset.plan !== a.plan) badge.outerHTML = window.GptView.plan(a);
        if (!a.planError) card.querySelector(".gp-plan-note")?.remove();
      }
      if (settings.deferRow(key)) continue;
      if (starting) {
        V.showBusy(el);
        continue;
      }
      const focused = el.contains(document.activeElement) ? document.activeElement.dataset.act : "";
      el.outerHTML = V.row(a,state,at);
      if (focused) card.querySelector(".gs-row [data-act="+focused+"]")?.focus({preventScroll:true});
    }
  }
  let lastTick;
  function deadline(id) {
    const due = state.subscriptions?.items?.[id]?.nextAt;
    return due && Math.max(due,state.subscriptionRechecks?.[id] || 0);
  }
  function dueOnPage(at) {
    return state.items.some(a => {
      const due = deadline(a.id);
      return due > 0 && due <= at && !busy.has(a.id);
    });
  }
  function tick() {
    if (!state.active || document.hidden) return;
    const at = now();
    if (busy.size || modal.draft?.type==="settings" || dueOnPage(at)) inspectSoon();
    patch(null,{since:lastTick});
    lastTick = at;
    countdown();
  }
  function countdown() {
    const items = state.subscriptions?.items;
    if (!state.active || !state.items.some(a => a.expiresAt || items?.[a.id]?.until || items?.[a.id]?.nextAt)) {
      clearTimeout(timer);
      timer = null;
      return;
    }
    // 本页只设一个计时器。到最近一次计划或整分钟再更新文案，不按秒轮询。
    const time = Date.now();
    let next = time + 60010 - time%60000;
    for (const a of state.items) {
      const due = deadline(a.id) * 1000;
      if (due > time && due < next) next = due;
    }
    if (timer && timerAt === next) return;
    clearTimeout(timer);
    timerAt = next;
    timer = setTimeout(() => {
      timer = null;
      tick();
    },next - time);
    timer.unref?.();
  }
  const updates = window.createGptSubscriptionUpdates(core,(ids,plans) => {
    sync();
    patch(ids,{plans});
    const draft = modal.draft;
    if ((draft?.type==="details" && (!ids || ids.includes(draft.id))) ||
        (draft?.type==="edit" && plans?.has(draft.id))) core.dialogs.sync();
  });
  const {readList,reload} = updates;

  // 只补读本地摘要。读失败不算完成，读到旧值后也允许在队列有新进展时再核对。
  function readResult(id, all = false) {
    const due = state.subscriptions?.items?.[id]?.nextAt;
    const key = all ? "" : id;
    if (!due || due > now()) return reload(key,true);
    const attempt = {due,revision,pending:true};
    reconciled.set(id,attempt);
    reload(key,true)?.then(ok => {
      attempt.pending = false;
      if (ok === false && reconciled.get(id) === attempt) reconciled.delete(id);
    });
  }

  // 分页统计可能需要扫描名单。实时排队只读内存快照，合并同一批任务的通知。
  function accept(snapshot, ids, partial = false) {
    if (!state.active || state.readOnly || !(snapshot?.revision>=revision)) return;
    revision = snapshot.revision;
    settings.progress.accept(snapshot);
    const changed = [], at = now(), previous = state.subscriptionRechecks;
    // 手动入队回执只有一个编号，不能用它覆盖其他卡片的等待原因和核对时间。
    const waitChanged = !partial && state.subscriptionWait !== snapshot.automaticWait;
    if (!partial) {
      state.subscriptionWait = snapshot.automaticWait;
      state.subscriptionRechecks = snapshot.recheckAt;
    }
    let retime = false;
    for (const id of ids) {
      if (!find(id)) continue;
      const item = snapshot.items[id], old = busy.get(id);
      const retry = state.subscriptionRechecks?.[id], wasRetry = previous?.[id];
      const due = state.subscriptions?.items?.[id]?.nextAt;
      const overdue = due > 0 && due <= at;
      if (retry !== wasRetry) {
        retime = true;
        reconciled.delete(id);
        if (!retry) errors.delete(id);
      }
      if (!item && submitting.has(id)) continue;
      // 列表返回到注册监听之间可能错过整次任务，也可能只错过完成通知。
      if (!item && !(retry > at) && !errors.has(id)) {
        const last = reconciled.get(id);
        const stale = overdue && revision > 0 && !state.subscriptionWait &&
          !last?.pending && (last?.due !== due || last.revision !== revision);
        if (old || stale) readResult(id);
      }
      if (item?.phase===old?.phase && item?.owner===old?.owner && item?.position===old?.position) {
        if ((waitChanged || retry !== wasRetry) &&
            (item ? item.phase==="queued" && item.owner==="automatic" : overdue)) changed.push(id);
        continue;
      }
      if (item) {
        busy.set(id,item);
        reconciled.delete(id);
        errors.delete(id);
      } else {
        busy.delete(id);
      }
      changed.push(id);
    }
    if (changed.length) patch(changed);
    if (retime) countdown();
  }

  let fallback=false;
  function inspectSoon(delay=90) {
    if (!state.active || state.readOnly || document.hidden) return;
    if (statusTimer && delay>=90 && !fallback) return;
    clearTimeout(statusTimer);
    if (statusRead) { dirty=true; return; }
    fallback=delay>90;
    statusTimer=setTimeout(inspect,delay);
    statusTimer.unref?.();
  }
  async function inspect() {
    clearTimeout(statusTimer);
    statusTimer=null;
    if (!state.active || state.readOnly || document.hidden) return;
    if (statusRead) { dirty=true; return; }
    const page=state.items, ids=page.filter(a=>!a.damaged).map(a=>a.id);
    const token=statusRead={};
    try {
      const snapshot=await api("subscriptionActivity",{ids});
      if (statusRead===token && page===state.items) accept(snapshot,ids);
    } catch {
      if (statusRead===token) settings.progress.unavailable();
    } finally {
      if (statusRead===token) {
        statusRead=null;
        // 丢失窗口通知或排队中间没有进度事件时，也能恢复当前页实际位置。
        if (dirty) inspectSoon();
        else if (busy.size || (state.subscriptionWait && dueOnPage(now()))) inspectSoon(2000);
        dirty=false;
      }
    }
  }
  const issues = {
    storage:"本次订阅刷新未完成，存储恢复后会重新核对。",
    missing:"账号已删除，已跳过本次刷新。",
    authorization:"账号已停用或授权不可用，已跳过本次刷新。",
    skipped:"无法完成订阅刷新，请核对授权和设置。"
  };
  function progress({payload}) {
    if (!state.active || state.readOnly || !payload) return;
    const {id,running,owner,result,issue,manual} = payload;
    const visible = !!find(id);
    const fresh = !payload.revision || payload.revision>=revision;
    if (fresh && payload.revision) revision=payload.revision;
    if (running) {
      if (visible && fresh) {
        const old=busy.get(id);
        reconciled.delete(id);
        busy.set(id,{phase:"querying",owner});
        errors.delete(id);
        patch(id,{starting:!old});
      }
    } else {
      const {operation,change}=result || {};
      if (operation && operation<=(completed.get(id) || 0)) return;
      if (change==="plan" || change==="page") settings.plansChanged();
      const message=issues[issue];
      if (visible) {
        if (operation) completed.set(id,operation);
        // 翻页后补到的旧完成通知只需核对摘要。看到新任务确实执行过才需要区分同秒的两次失败。
        if (fresh && busy.has(id) && operation && change !== "skipped") state.notices.subscriptionFinished(id);
        if (fresh) busy.delete(id);
        if (message) errors.set(id,{message});
        else errors.delete(id);
      } else if (message && manual) core.toast(message,true);
      if (change==="skipped") {
        if (visible) patch(id);
      } else readResult(id,change==="page");
    }
    if (busy.size || visible || modal.draft?.type==="settings") inspectSoon();
  }
  function listen() {
    clearTimeout(releaseTimer);
    releaseTimer = null;
    if (!listener && !state.readOnly && window.__TAURI__?.event) {
      const pending = window.__TAURI__.event.listen("gpt-subscription",event => {
        if (listener === pending) progress(event);
      }).catch(() => {
        if (listener === pending) listener = null;
      });
      listener = pending;
    }
    return listener;
  }
  function stopListening() {
    releaseTimer = null;
    const previous = listener;
    listener = null;
    previous?.then(stop => stop?.()).catch(() => {});
  }
  function sync() {
    settings.sync();
    if (currentPage !== state.items) {
      currentPage = state.items;
      reconciled.clear();
      for (const id of completed.keys()) if (!find(id)) completed.delete(id);
      lastTick = now();
      for (const id of errors.keys()) if (!find(id)) errors.delete(id);
      for (const id of busy.keys()) if (!find(id)) busy.delete(id);
      if (!state.readOnly && state.items.length && (state.subscriptions || state.items.some(a=>a.hasSession))) {
        const page=state.items;
        Promise.resolve(listen()).then(()=>{ if (currentPage===page) inspect(); });
      }
    }
    banner();
    countdown();
    if (state.subscriptions && !state.readOnly) listen();
  }
  function close() {
    updates.close();
    clearTimeout(timer);
    timer = null;
    // 立即丢弃页面数据并忽略离页事件。快速返回时复用通道，省下一对桌面注册和注销。
    if (listener && !releaseTimer) {
      releaseTimer = setTimeout(stopListening,1000);
      releaseTimer.unref?.();
    }
    currentPage = null;
    // 队列由主实例持有，离页无须在渲染进程保存账号或执行记录。
    clearTimeout(statusTimer);
    statusTimer=statusRead=null;
    dirty=false;
    busy.clear();
    state.subscriptionWait = undefined;
    state.subscriptionRechecks = undefined;
    reconciled.clear();
    errors.clear(); completed.clear();
    settings.close();
  }
  function refresh(a) {
    if (!a || !V.canRefresh(a,state) || submitting.has(a.id)) return;
    const {id}=a;
    submitting.add(id);
    busy.set(id,{phase:"sending"});
    errors.delete(id);
    patch(id);
    // 仅串行提交轻量编号，确保快速点击也按顺序入队。查询在 Rust 中独立并发。
    const ready=listen();
    tail=tail.then(async()=>{
      try {
        await ready;
        // 窗口监听暂不可用或用户刚切换页面，仍然提交这次点击。状态快照可以恢复显示。
        const receipt=await api("refreshSubscription",{id});
        accept(receipt,[id],true);
      } catch {
        if (state.active && find(id)) {
          busy.delete(id);
          errors.set(id,{message:issues.skipped});
          patch(id);
        }
      } finally {
        submitting.delete(id);
        inspectSoon();
      }
    });
    return tail;
  }
  async function cancel(a,button) {
    const task = a && busy.get(a.id);
    if (state.readOnly || task?.phase!=="queued" || task.owner!=="manual") return;
    button.disabled=true;
    try {
      const cancelled=await api("cancelSubscriptionRefresh",{id:a.id});
      if (cancelled) {
        busy.delete(a.id);
        if (state.active) patch(a.id);
      }
    } catch {
      core.toast("未能取消排队，请重试",true);
    } finally {
      button.disabled=false;
      await inspect();
    }
  }

  const settings = window.createGptSubscriptionSettings(core,modal,{listen,reload,patch});
  function click(cmd,a,button) {
    if (cmd==="subscription-dismiss") {
      if (!a || !button.dataset.issue || busy.has(a.id)) return;
      const stamp = V.subscriptionIssue(state.subscriptions?.items[a.id]);
      if (button.dataset.issue === "local") {
        const error = errors.get(a.id);
        if (!error) return;
        error.dismissed = true;
      } else if (button.dataset.issue !== stamp) return;
      if (stamp) state.notices.dismissSubscription(a.id,stamp);
      if (document.activeElement===button) button.closest(".gs-row").querySelector(".gs-schedule:enabled")?.focus({preventScroll:true});
      button.closest(".gs-message").remove();
      return;
    }
    if (cmd==="subscription-cancel") return cancel(a,button);
    return cmd === "subscription-refresh" ? refresh(a) : settings.click(cmd,a,button);
  }
  const {input,change,keydown,submit} = settings;
  return {sync,close,tick,readList,click,input,change,keydown,submit,progress:settings.progress,closeSettings:settings.close};
};
