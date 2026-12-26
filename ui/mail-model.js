// 邮箱页的本地索引和刷新队列。模块本身不保存用户数据，不访问磁盘或网络。
(() => {
  "use strict";

  function addressKey(input) {
    const value = String(input || "").trim().toLowerCase();
    return /^[^\s@*•…<>]+@[^\s@*•…<>]+\.[^\s@*•…<>]+$/.test(value) && !value.includes("...") ? value : "";
  }

  function uniqueKeys(keys) {
    const found = new Set(), duplicates = new Set();
    for (const key of keys) {
      if (!key) continue;
      if (found.has(key)) duplicates.add(key);
      found.add(key);
    }
    for (const key of duplicates) found.delete(key);
    return found;
  }

  function indexAddresses(rows) {
    const aliases = new Map(), aliasCounts = new Map(), keys = [];
    for (const row of rows) {
      aliases.set(row.id, row);
      if (row.deletedAt) continue;
      aliasCounts.set(row.accountId, (aliasCounts.get(row.accountId) || 0) + 1);
      keys.push(addressKey(row.email));
    }
    return { aliases, aliasCounts, aliasCount: keys.length, aliasKeys: uniqueKeys(keys) };
  }

  // 直收地址与主邮箱共用同一个 ID。QQ 的服务标识与其 Duck 子地址相同。
  const isDirect = a => !!a && (a.direct === true || (!!a.accountId && a.id === a.accountId));
  const addressService = a => isDirect(a) && a.service === "DUCK" ? "QQ" : a.service;

  // 只查管理主邮箱自己设置的收件目标。直收不转移，其他来源的整组也不跟随二次转移。
  function receiveId(a, accounts) {
    if (!a || isDirect(a)) return a?.accountId;
    return accounts.get(a.accountId)?.receiveAccountId || a.accountId;
  }

  // 复用地址索引中的归属数，摘要刷新只遍历主邮箱，不遍历全部隐私地址。
  function receiveGroups(accounts, aliases, aliasCounts) {
    const groups = new Map();
    for (const { id } of accounts) {
      const direct = aliases.get(id);
      const count = isDirect(direct) && !direct.deletedAt ? 1 : 0;
      groups.set(id, { direct: count, owned: (aliasCounts.get(id) || 0) - count, count, sources: [] });
    }
    for (const { id, receiveAccountId } of accounts) {
      const { owned } = groups.get(id);
      const target = groups.get(receiveAccountId || id);
      if (owned && target) {
        target.count += owned;
        target.sources.push({ id, count: owned });
      }
    }
    return groups;
  }

  function filterAddresses(rows, filters, matched, accounts) {
    const { owner, service, status, term, match } = filters;
    const query = term.trim().toLowerCase();
    return rows.filter(a =>
      (status === "removed" ? !!a.deletedAt : !a.deletedAt && (status === "normal" || a.state === status)) &&
      (!owner || receiveId(a, accounts) === owner) &&
      (!service || addressService(a) === service) &&
      (!match || matched(a) === (match === "linked")) &&
      (!query || a.email.toLowerCase().includes(query) || (a.label || "").toLowerCase().includes(query) ||
        addressService(a).toLowerCase().includes(query))
    );
  }

  // 同一轮通知合并。请求执行中如有新的变化，只追加一次覆盖所需范围的读取。
  function refreshQueue(run) {
    let queued, running;
    async function drain() {
      try {
        while (queued) {
          const next = queued;
          queued = null;
          await run(next);
        }
      } finally {
        running = null;
      }
    }
    return (load, summaryOnly, accounts) => {
      queued ??= { load: false, summaryOnly: true, accounts: new Set() };
      queued.load ||= load;
      queued.summaryOnly &&= summaryOnly;
      // 一轮内多主邮箱可能同时完成收件。手动刷新没有范围限制，始终优先。
      if (load && !accounts) queued.accounts = null;
      else if (load && queued.accounts) for (const id of accounts) queued.accounts.add(id);
      running ??= Promise.resolve().then(drain);
      return running;
    };
  }

  window.MailModel = Object.freeze({
    addressKey, uniqueKeys, indexAddresses, isDirect, addressService, receiveId, receiveGroups, filterAddresses, refreshQueue,
  });
})();
