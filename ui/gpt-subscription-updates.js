// 列表与局部刷新只共享当前页数据，离开页面即释放。不在这里执行网络查询。
window.createGptSubscriptionUpdates = function (core, updated) {
  "use strict";
  const {state, api, find, toast, pageSize} = core;
  const affected = (items,changes,all = changes.has("")) => items.filter(a =>
    !a.damaged && (all || changes.has(a.id))).map(a => a.id);
  const enabled = () => state.active && !state.readOnly;
  const globalsChanged = (old, next) => !!old?.proxyBlocked !== !!next.proxyBlocked ||
    !!old?.proxySet !== !!next.proxySet || (old?.minutes ?? 60) !== (next.minutes ?? 60);
  let reading, batch;

  function merge(previous, panel, ids) {
    const items = {...previous?.items};
    for (const id of ids) {
      if (panel.items[id]) items[id] = panel.items[id];
      else delete items[id];
    }
    return {...panel, items};
  }

  // 只合并套餐摘要，保留账号状态、授权、勾选和任务回执。
  function mergePlans(accounts, ids, source) {
    const changed = new Set();
    for (const a of accounts) {
      if (a.damaged || !ids.includes(a.id)) continue;
      const next = source(a.id);
      if (!next || !Number.isSafeInteger(next.planAt) || next.planAt < (a.planAt || 0)) continue;
      const {plan,planAt,planSource,planError} = next;
      if (a.plan===plan && a.planAt===planAt && a.planSource===planSource && a.planError===planError) continue;
      Object.assign(a,{plan,planAt,planSource,planError});
      changed.add(a.id);
    }
    return changed;
  }

  // 新结果先于较早的列表返回时，先合并已核对的摘要。翻到新页只补读剩余的变更。
  async function readList(request) {
    const snapshot = reading = {changes:new Set(), ready:new Set()};
    try {
      const sent = Date.now();
      const data = await api("list",request);
      if (data.timing) {
        data.timing.sent = sent;
        data.timing.received = Date.now();
      }
      while (reading === snapshot && snapshot.changes.size && enabled() && !data.readOnly) {
        if (batch) await batch.done;
        if (reading !== snapshot || !enabled()) break;
        const changed = affected(data.accounts,snapshot.changes);
        snapshot.changes.clear();
        const ready = changed.filter(id => snapshot.ready.has(id));
        if (ready.length) {
          data.subscriptions = merge(data.subscriptions,state.subscriptions,ready);
          mergePlans(data.accounts,ready,find);
        }
        const ids = changed.filter(id => !snapshot.ready.has(id));
        if (!ids.length) break;
        try {
          const {plans,...panel} = await api("subscriptionRows",{ids});
          data.subscriptions = merge(data.subscriptions,panel,ids);
          if (plans) mergePlans(data.accounts,ids,id=>plans[id]);
        } catch {
          data.subscriptions = {unavailable:true,items:{}};
          break;
        }
      }
      return data;
    } finally {
      if (reading === snapshot) reading = null;
    }
  }

  // 同一轮事件合并编号。读取期间后到的变更留给下一次读取，不让旧响应覆盖新值。
  async function flush(work) {
    const current = () => batch === work && enabled() && state.items === work.items;
    try {
      while (current() && work.changes.size) {
        const all = work.changes.has("") || state.subscriptions?.unavailable;
        const ids = affected(work.items,work.changes,all);
        work.changes.clear();
        const {plans,...panel} = await api("subscriptionRows",{ids});
        if (!current()) return;
        if (work.changes.has("")) continue;
        if (!all && globalsChanged(state.subscriptions,panel) && ids.length < work.items.length) {
          work.changes.add("");
          if (reading) { reading.changes.add(""); reading.ready.clear(); }
          continue;
        }
        const fresh = ids.filter(id => !work.changes.has(id));
        if (all && work.changes.size) {
          work.changes.add("");
          continue;
        }
        state.subscriptions = all ? panel : merge(state.subscriptions,panel,fresh);
        const changed = plans && mergePlans(work.items,fresh,id=>plans[id]);
        for (const id of fresh) reading?.ready.add(id);
        updated(all ? null : fresh,changed);
      }
    } catch {
      if (current()) {
        updated(null);
        toast("订阅信息读取失败，请刷新账号列表",true);
        return false;
      }
    } finally {
      if (batch === work) batch = null;
    }
  }

  // 同一帧的后台通知只补读一次。手动完成、切页或离开时不能被隐藏窗口中的动画帧挂住。
  function startBatch(background) {
    batch?.start();
    const work = batch = {items:state.items,changes:new Set()};
    let frame, timer;
    work.done = new Promise(resolve => {
      work.start = () => {
        if (frame != null) window.cancelAnimationFrame(frame);
        clearTimeout(timer);
        work.start = () => {};
        resolve();
      };
      if (background && window.requestAnimationFrame && !document.hidden) {
        frame = window.requestAnimationFrame(work.start);
        timer = setTimeout(work.start,80);
      } else work.start();
    }).then(() => flush(work));
  }

  function reload(id = "", background = false) {
    if (!enabled()) return;
    if (reading) {
      // 新页尚未返回，不知道哪些编号会显示。只保留两页的变更，超出后只核对新页。
      const {changes,ready}=reading;
      if (!id || (changes.size>=2*pageSize && !changes.has(id))) {
        changes.clear();
        changes.add("");
        ready.clear();
      } else {
        if (!changes.has("")) changes.add(id);
        ready.delete(id);
      }
    }
    if (id && !find(id)) return;
    if (!batch || batch.items!==state.items) startBatch(background);
    if (!background) batch.start();
    batch.changes.add(id);
    return batch.done;
  }

  return {readList, reload, close() { batch?.start(); batch = reading = null; }};
};
