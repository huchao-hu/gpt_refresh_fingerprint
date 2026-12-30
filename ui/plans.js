// 套餐只影响卡片上的徽章。计时、读取本地摘要和匹配均在独立的原生线程执行。
(async () => {
  "use strict";
  const store = window.AppPreferences ?? localStorage;
  if (store.ready) {
    await store.ready;
    if (store.boot.recovery) return;
  }
  const cacheKey = "cg_plan_badges_v1";
  const intervalKey = "cg_plan_interval_minutes";
  const labels = new Set([
    "FREE", "GO", "PLUS", "PRO 100", "PRO 200", "PRO 500", "TEAM", "BUSINESS", "ENTERPRISE", "EDU",
  ]);
  const input = document.getElementById("planMinutes");
  input.disabled = !!(store.boot?.readonly || store.boot?.failed);
  const status = document.getElementById("planStatus");
  const error = document.getElementById("planError");
  const cache = new Map();
  const tauri = window.__TAURI__;
  let minutes = 5;
  let cards;
  let revision = 0;

  const validMinutes = n => Number.isInteger(n) && n >= 1 && n <= 4294967295;
  const validTime = t => Number.isSafeInteger(t) && t > 0 && t <= 8640000000000;
  // 同一份摘要中的卡片共用同步时间，滚动复用节点时只格式化一次。
  const clock = new Intl.DateTimeFormat("zh-CN", { hour12: false, dateStyle: "short", timeStyle: "medium" });
  let lastTime, lastText;
  function formatTime(time) {
    if (lastTime !== time) {
      lastText = clock.format(time * 1000);
      lastTime = time;
    }
    return lastText;
  }
  try {
    const saved = Number(store.getItem(intervalKey));
    if (validMinutes(saved)) minutes = saved;
    for (const [key, plan, time] of JSON.parse(store.getItem(cacheKey) || "[]")) {
      if (typeof key === "string" && labels.has(plan) && validTime(time)) {
        cache.set(key, { plan, time });
      }
    }
  } catch { /* 缓存不可用时仍可以显示本次同步结果。 */ }
  input.value = String(minutes);

  function paint(node) {
    const known = cache.get(node.dataset.planKey);
    node.textContent = known?.plan ?? "—";
    node.dataset.plan = known?.plan ?? "";
    node.title = known ? `${known.plan} · 上次同步 ${formatTime(known.time)}` : "套餐未知";
  }

  function onReport({ payload }) {
    if (payload?.revision !== revision || store.frozen) return;
    const { readAt, badges } = payload;
    if (!validTime(readAt)) {
      status.textContent = "本地摘要暂不可用，已保留上次的套餐信息。";
      return;
    }
    let changed = false;
    let matched = 0;
    for (const key in badges) {
      if (!Object.hasOwn(badges, key)) continue;
      const plan = badges[key];
      if (!labels.has(plan)) continue;
      matched++;
      const previous = cache.get(key);
      if (previous?.time === readAt && previous.plan === plan) continue;
      cache.set(key, { plan, time: readAt });
      changed = true;
    }
    status.textContent = `上次读取 ${formatTime(readAt)} · 已匹配 ${matched} 个账号`;
    if (!changed) return;
    // 只持久化本应用的账号标识、套餐和最后一次确认时间。
    try {
      if (!store.boot?.readonly && !store.boot?.failed) {
        store.setItem(cacheKey, JSON.stringify(
          Array.from(cache, ([key, { plan, time }]) => [key, plan, time])
        ))?.catch(() => { status.textContent += " · 无法保存到本机"; });
      }
    } catch {
      status.textContent += " · 无法保存到本机";
    }
    // GPT 账号只复用胶囊样式，房卡刷新不能覆盖它的套餐。
    document.querySelectorAll(".plan-badge[data-plan-key]").forEach(paint);
  }

  const listening = tauri?.event?.listen("plan-badges-updated", onReport)
    .then(() => true, () => false);

  async function configure() {
    if (!cards) return;
    const current = ++revision;
    try {
      if (!await listening) throw new Error();
      if (current !== revision) return;
      await tauri.core.invoke("watch_plan_badges", { revision: current, minutes, cards });
    } catch {
      if (current === revision) status.textContent = "套餐同步暂时不可用。";
    }
  }

  function setCards(accounts = [], retired = []) {
    cards = [...accounts, ...retired].map(({ accountKey, email }) => ({
      accountKey, email: email || "",
    }));
    configure();
  }

  input.addEventListener("change", async () => {
    const next = Number(input.value);
    input.value = String(minutes);
    if (!validMinutes(next)) {
      error.textContent = `请输入正整数，仍按 ${minutes} 分钟同步。`;
      return;
    }
    error.textContent = "";
    if (minutes === next) return;
    try {
      input.disabled = true;
      await store.setItem(intervalKey, String(next));
    } catch {
      error.textContent = "保存失败，仍使用原间隔。";
      return;
    } finally {
      input.disabled = !!(store.boot?.readonly || store.boot?.failed);
    }
    minutes = next;
    input.value = String(next);
    configure();
  });
  input.addEventListener("keydown", event => {
    if (event.key === "Enter") input.blur();
  });
  input.addEventListener("input", () => { error.textContent = ""; });
  // WebView 从托盘恢复时取回最近一次结果，不重启后台计时器。
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) configure();
  });
  window.planBadges = { setCards, paint };
})();
