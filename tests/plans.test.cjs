// node --test tests/dashboard.test.cjs tests/plans.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = readFileSync(join(__dirname, "../ui/plans.js"), "utf8");
const flush = () => new Promise(resolve => setImmediate(resolve));
const account = { accountKey: "A", email: "a@example.org", installationId: "unrelated" };
const other = { accountKey: "B", email: "b@example.org" };
const retired = { ...account, reason: "example", folderName: "old", retiredAt: "earlier" };

function open(saved = new Map()) {
  const calls = [];
  const nodes = [];
  const controls = {};
  const document = {
    getElementById: id => controls[id] ??= {
      addEventListener(name, callback) { this[name] = callback; },
    },
    addEventListener(name, callback) { this[name] = callback; },
    querySelectorAll(selector) {
      assert.equal(selector, ".plan-badge[data-plan-key]");
      return nodes.filter(node => "planKey" in node.dataset);
    },
  };
  let publish;
  const window = { __TAURI__: {
    event: { async listen(name, listener) {
      assert.equal(name, "plan-badges-updated");
      publish = listener;
    } },
    core: { async invoke(name, args) {
      assert.equal(name, "watch_plan_badges");
      calls.push(args);
    } },
  } };
  vm.runInNewContext(source, { window, document, localStorage: {
    getItem: key => saved.get(key) ?? null,
    setItem: (key, value) => saved.set(key, value),
  } });
  const { paint, setCards } = window.planBadges;
  function mount(key) {
    const node = { dataset: { planKey: key } };
    nodes.push(node);
    paint(node);
    return node;
  }
  function report(badges, readAt, revision = calls.at(-1).revision) {
    publish({ payload: { badges, readAt, revision } });
  }
  function change(value) {
    controls.planMinutes.value = value;
    controls.planMinutes.change();
  }
  return { calls, controls, document, mount, nodes, report, setCards, change };
}

test("房卡刷新只更新带房卡标识的胶囊，保留 GPT 套餐及确认时间", async () => {
  const page = open();
  const card = page.mount("A");
  const gpt = { dataset: {plan:"FREE"}, textContent:"FREE", title:"12/20 10:00" };
  page.nodes.push(gpt);
  page.setCards([account]);
  await flush();
  page.report({ A:"PLUS" }, 1800000000);
  assert.equal(card.textContent,"PLUS");
  assert.deepEqual(gpt, { dataset: {plan:"FREE"}, textContent:"FREE", title:"12/20 10:00" });
});

test("两页共用账号的套餐，切号后只更新确认升级的 A，保留 B 和档案原文", async () => {
  const saved = new Map();
  const page = open(saved);
  const a = page.mount("A"), b = page.mount("B"), old = page.mount("A");
  const original = JSON.stringify(retired);
  page.setCards([account, other], [retired]);
  await flush();
  assert.equal(page.calls[0].minutes, 5);
  for (const card of page.calls[0].cards) {
    assert.deepEqual(Object.keys(card).sort(), ["accountKey", "email"]);
  }
  page.report({ A: "PLUS", B: "TEAM" }, 1800000000);
  assert.deepEqual([a.textContent, b.textContent, old.textContent], ["PLUS", "TEAM", "PLUS"]);
  const initialB = b.title;
  page.setCards([other, account], [retired]);
  await flush();
  page.report({ A: "PRO 100" }, 1800000300);
  page.report({ A: "FREE" }, 1800000000, 1);
  assert.deepEqual([a.textContent, b.textContent, old.textContent], ["PRO 100", "TEAM", "PRO 100"]);
  assert.equal(page.mount("A").title, a.title);
  assert.equal(b.title, initialB);
  assert.equal(JSON.stringify(retired), original);
  assert.doesNotMatch([...saved.values()].join(), /@|unrelated|earlier/);
});

test("切换后新卡片从未知更新为 BUSINESS，旧的同步结果不会覆盖新卡片", async () => {
  const page = open();
  page.setCards([account]);
  await flush();
  page.report({ A: "PLUS" }, 1800000000);
  const a = page.mount("A");
  page.setCards([other, account]);
  await flush();
  const b = page.mount("B");
  assert.equal(b.textContent, "—");
  page.report({ A: "PLUS", B: "BUSINESS" }, 1800000005);
  page.report({ B: "PRO 100" }, 1800000000, page.calls[0].revision);
  assert.equal(a.textContent, "PLUS");
  assert.equal(b.textContent, "BUSINESS");
  assert.equal(b.dataset.plan, "BUSINESS");
  assert.equal(page.mount("B").textContent, "BUSINESS");
});

test("不可用、未确认、未知档位和重启都不会丢失最后一次可靠结果", async () => {
  const saved = new Map();
  const first = open(saved);
  first.setCards([account, other]);
  await flush();
  first.report({ A: "TEAM" }, 1800000000);
  const title = first.mount("A").title;
  assert.match(title, /上次同步/);
  const next = open(saved);
  next.setCards([account, other]);
  await flush();
  next.report({}, null);
  next.report({ A: "bogus", B: "PRO 999" }, 1800000300);
  assert.equal(next.mount("A").title, title);
  assert.equal(next.mount("B").textContent, "—");
  assert.equal(next.mount("B").title, "套餐未知");
});

test("同步间隔需为正整数，切换到托盘不启动前端定时器，重开后沿用", async () => {
  const saved = new Map();
  const page = open(saved);
  page.setCards([account]);
  await flush();
  for (const value of ["", "0", "-2", "0.1", "4294967296"]) {
    page.change(value);
    assert.equal(page.controls.planMinutes.value, "5");
    assert.ok(page.controls.planError.textContent);
  }
  page.change("12");
  await flush();
  page.change("12");
  page.document.hidden = true;
  page.document.visibilitychange();
  await flush();
  assert.deepEqual(page.calls.map(c => c.minutes), [5, 12]);
  page.document.hidden = false;
  page.document.visibilitychange();
  await flush();
  assert.deepEqual(page.calls.map(c => c.minutes), [5, 12, 12]);
  const reopened = open(saved);
  reopened.setCards([account]);
  await flush();
  assert.equal(reopened.calls[0].minutes, 12);
});
