// node --test tests/mail_ui.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = ["card-order.js", "mail-model.js", "mail-view.js", "mail-receive.js", "mail.js", "overview-mail.js"].map(file => readFileSync(join(__dirname, "../ui", file), "utf8")).join("\n");
const tick = () => new Promise(resolve => setImmediate(resolve));
const account = {
  id: "owner",
  email: "owner@example.test",
  label: "本机主邮箱",
  service: "DUCK",
  state: "ACTIVE",
  revision: 3,
  imapStatus: "READY",
  serviceStatus: "READY",
  folder: "INBOX",
};
const aliases = [
  { id: "alias-a", label: "开发", email: "first@example.test", unread: 1 },
  { id: "alias-b", label: "", email: "second@example.test", unread: 0 },
].map(a => ({ ...a, state: "ACTIVE", revision: 4, accountId: account.id, service: "DUCK" }));
const message = {
  id: "message",
  sender: "有人 <sender@example.test>",
  subject: '报价单 <script>alert("x")</script>',
  contentState: "COMPLETE",
  readAt: 0,
  hasAttachment: true,
  receivedAt: 1,
};

function fixture({ data = {}, handle = {}, randomUUID = () => "test-request-id" } = {}) {
  const dom = new Map();
  const timers = new Map();
  let now = Date.now();
  let nextTimer = 0;
  // 只提供页面使用的节点接口。保留委托事件路径，测试不依赖 WebView 或本机应用。
  class Element {
    constructor(id) {
      this.id = id;
      this.events = new Map();
      this.clientWidth = 884;
      this.scrollTop = 0;
      this.dataset = {};
      this.style = {};
      this.html = "";
      this.open = false;
      this.value = "";
      if (id === "mailPlanSwitch") {
        this.checked = true;
        this.previousElementSibling = {};
      }
    }
    set innerHTML(markup) {
      this.writes = (this.writes || 0) + 1;
      this.html = markup;
      for (const [, id] of markup.matchAll(/\bid="([\w-]+)"/g)) dom.set(id, new Element(id));
      const applePassword = markup.match(/<input [^>]*id="mailApplePassword"[^>]*>/);
      if (applePassword) dom.get("mailApplePassword").type = applePassword[0].match(/type="(\w+)"/)?.[1];
      for (const [, id, value] of markup.matchAll(/<input id="(mailLogin|mailFolder|mailLabel|mailEmail)" value="([^"]*)"/g))
        dom.get(id).value = value;
      if (markup.includes('id="mailActive"')) dom.get("mailActive").checked = /id="mailActive" checked/.test(markup);
      if (markup.includes('id="mailAliasPickAll"')) dom.get("mailAliasPickAll").checked = /id="mailAliasPickAll" checked/.test(markup);
      for (const [, id, attrs] of markup.matchAll(/<input [^>]*id="(mailCloudChina|mailCloudGlobal|mailCloudKeepSignedIn)"([^>]*)>/g))
        dom.get(id).checked = /\bchecked\b/.test(attrs);
      if (markup.includes('id="aliasList"')) dom.get("aliasList").boxes = Array.from(
        markup.matchAll(/data-alias-pick="([^"]+)"/g), ([, aliasPick]) => ({ dataset: { aliasPick } }));
      for (const [, id, options] of markup.matchAll(/<select id="([\w-]+)"[^>]*>(.*?)<\/select>/gs)) {
        const option = options.match(/value="([^"]*)" selected/) || options.match(/value="([^"]*)"/);
        if (option) dom.get(id).value = option[1];
      }
      for (const [, id, value] of markup.matchAll(/<input id="([\w-]+)" value="(\d+)"[^>]*type="number"/g)) {
        dom.get(id).valueAsNumber = Number(value);
      }
    }
    get innerHTML() {
      return this.html;
    }
    addEventListener(type, fn) {
      this.events.set(type, fn);
    }
    removeEventListener(type) {
      this.events.delete(type);
    }
    replaceChildren() {
      this.html = "";
    }
    remove() {
      dom.delete(this.id);
    }
    querySelectorAll(selector) {
      if (selector === "[data-alias-pick]") return this.boxes || [];
      return [];
    }
    querySelector(selector) {
      if (this.id === "overviewMail" || this.id === "omPicker")
        return new Element(selector);
      if (selector === '[data-mail="saveMain"]') return dom.get("saveMain");
      if (selector === '[data-mail="saveSchedule"]') return dom.get("saveSchedule");
      if (selector === '[data-mail="create"]') return dom.get("create");
      return null;
    }
    checkValidity() {
      return this.value.includes("@");
    }
    contains() {
      return false;
    }
    setAttribute() {}
    focus() {}
    removeAttribute() {}
    showModal() {
      this.open = true;
    }
    close() {
      this.open = false;
    }
  }

  const el = id => dom.get(id);
  const root = new Element("panel-mail");
  dom.set(root.id, root);
  dom.set("overviewMail", new Element("overviewMail"));
  dom.set("saveMain", new Element("saveMain"));
  dom.set("saveSchedule", new Element("saveSchedule"));
  dom.set("create", new Element("create"));
  const store = {
    accounts: [account],
    aliases,
    jobs: [],
    capabilities: { duck: true, icloud: false, sync: false },
    readOnly: false,
    ...data,
  };
  const calls = [];
  const listeners = new Set();
  const core = {
    async invoke(command, { request }) {
      assert.equal(command, "mail_command");
      calls.push(structuredClone(request));
      if (handle[request.action]) return handle[request.action](request);
      if (request.action === "snapshot") {
        const data = structuredClone(store);
        for (const address of data.aliases) delete address.unread;
        if (request.summaryOnly) {
          const known = request.knownAliases;
          const added = data.aliases.length - known?.count;
          if (added > 0 && data.aliases[added]?.id === known.first) data.newAliases = data.aliases.slice(0, added);
          if (!known || !added || data.newAliases) delete data.aliases;
        }
        data.jobs = data.jobs.map(({ counts, gptCounts, items, ...job }) => job);
        return data;
      }
      if (request.action === "unreadCounts") {
        assert.ok(request.aliasIds.length <= 50);
        return Object.fromEntries(store.aliases.filter(a => request.aliasIds.includes(a.id)).map(a => [a.id, a.unread]));
      }
      if (request.action === "jobDetail") {
        const { counts = {}, gptCounts = {}, items = [] } = store.jobs.find(j => j.id === request.jobId);
        const ids = Object.keys(counts);
        const offset = request.offset || 0;
        const page = ids.slice(offset, offset + 50);
        return request.aliasId ? {
          count: counts[request.aliasId] || 0, gpt: gptCounts[request.aliasId],
          added: Object.values(counts).reduce((a, b) => a + b, 0),
        } : {
          counts: Object.fromEntries(page.map(id => [id, counts[id]])),
          gptCounts: Object.fromEntries(page.filter(id => id in gptCounts).map(id => [id, gptCounts[id]])),
          totalAddresses: ids.length, items,
        };
      }
      if (request.action === "releaseJobDetail") return null;
      if (request.action === "messages") return { total: 1, items: [{ ...message }] };
      throw Error("未预期的命令 " + request.action);
    },
  };
  const event = {
    async listen(type, fn) {
      assert.equal(type, "mail-job-changed");
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
  };
  const appWindow = new Element("window");
  const page = vm.createContext({
    Date: class extends Date { static now() { return now; } },
    window: Object.assign(appWindow, { __TAURI__: { core, event } }),
    document: { getElementById: el },
    crypto: { randomUUID },
    setTimeout(fn, ms) {
      timers.set(++nextTimer, { fn, ms });
      return nextTimer;
    },
    clearTimeout: id => timers.delete(id),
    ResizeObserver: class {
      constructor(fn) {
        this.fn = fn;
      }
      observe(node) {
        node.resize = this.fn;
      }
      disconnect() {
        root.resize = null;
      }
    },
  });
  vm.runInContext(source, page);
  const click = mail => {
    const button = { dataset: { mail }, isConnected: false };
    return root.events.get("click")({ target: { closest: () => button } });
  };
  return {
    api: page.window.MailUI,
    appWindow,
    async openInbox(options) {
      await page.window.MailUI.open(options);
      await click("inbox");
    },
    timers,
    resumeAfter(ms) {
      now += ms;
      appWindow.events.get("focus")?.();
    },
    advance(ms) {
      now += ms;
      for (const [id,timer] of [...timers]) {
        timers.delete(id);
        timer.fn();
      }
    },
    root,
    store,
    listeners,
    calls,
    click,
    pickAlias: (aliasPick, checked) => root.events.get("change")({
      target: { dataset: { aliasPick }, checked, hasAttribute: attr => attr === "data-alias-pick" },
    }),
    change: id => root.events.get("change")({ target: { ...el(id), hasAttribute: () => false } }),
    input: (id, value) => root.events.get("input")({ target: { id, value, checked: value } }),
    provider: value => root.events.get("change")({ target: { name: "mailProvider", value, hasAttribute: () => false } }),
    route: value => root.events.get("change")({ target: { name: "mailRouteTarget", value, checked: true, hasAttribute: () => false } }),
    confirmForward(checked = true) {
      el("mailForwardConfirmed").checked = checked;
      this.change("mailForwardConfirmed");
    },
    flushSearch: async () => {
      for (const [id, { fn, ms }] of timers) {
        if (ms > 180) continue;
        timers.delete(id);
        await fn();
      }
    },
    el,
    body: () => el("mailWork").html,
    letters: () => el("letters").html,
    notify: (state, kind) => listeners.forEach(fn => fn({ payload: { accountId: account.id, jobId: "job", state, kind } })),
  };
}


// 同时加载两个页面，注入实际的摘要、分页和收件事件契约。
function dashboardMail(handlers = {}) {
  const rows = aliases.map(a => ({
    ...a, direct: false, receiverId: account.id, receiverEmail: account.email, receiverService: account.service, blockedReason: "",
  }));
  const f = fixture({ handle: {
    dashboardSummary({ email, aliasId, jobId, masked }) {
      const selected = masked ? null : rows.find(row => aliasId ? row.id === aliasId : row.email === email);
      const jobs = f.store.jobs;
      const activeJob = jobs.find(j => j.state === "RUNNING" && j.accountId === selected?.receiverId);
      const trackedJob = jobs.find(j => j.id === jobId);
      return structuredClone({
        counts: { masters: 1, aliases: rows.length }, availability: "ready", readOnly: f.store.readOnly,
        selected, match: masked ? "masked" : selected ? "matched" : aliasId ? "missing" : "none",
        activeJob, trackedJob,
      });
    },
    dashboardAddresses: () => ({ availability: "ready", total: 120, items: rows }),
    ...handlers,
  } });
  let target;
  const host = f.el("overviewMail");
  const update = (key = "A", options = {}) => f.appWindow.OverviewMail.update({
    snapshot: { currentEmail: key === "A" ? " FIRST@EXAMPLE.TEST " : key === "B" ? aliases[1].email : "", ...options.snapshot },
    visible: options.visible ?? true, privacy: options.privacy,
    identity: { key, changing: !!options.changing }, openMail: value => { target = value; },
  });
  const click = (ov, extra) => host.onclick({ target: { closest: () => ({ dataset: { ov, ...extra } }) } });
  return Object.assign(f, { update, rows, host, ov: click, target: () => target, summary: () => f.el("omSummary").html,
    notice: () => f.el("omNotice").html, refresh: () => f.appWindow.OverviewMail.refresh() });
}

test("总览只读摘要匹配完整登录邮箱，守护刷新不重查，手选跨页有效，切号与 A→B→A 清空", async () => {
  const v = dashboardMail();
  v.update();
  await tick();
  assert.deepEqual(v.calls, [{ action: "dashboardSummary", email: aliases[0].email }]);
  assert.match(v.summary(), /跟随当前账号.*未读 1 封/s);
  assert.match(v.summary(), /Duck 隐私地址 → QQ owner@example.test/);
  v.update();
  assert.equal(v.calls.length, 1);
  await v.ov("pick");
  await tick();
  await v.ov("select", { id: "alias-b" });
  assert.match(v.summary(), /手动选择.*second@example.test/s);
  v.ov("inbox");
  assert.equal(v.target().aliasId, "alias-b");
  v.update("A", { visible: false });
  assert.equal(v.host.html, "");
  assert.equal(v.listeners.size, 0);
  v.update();
  await tick();
  assert.equal(v.calls.at(-1).aliasId, "alias-b");
  v.update("", { changing: true });
  assert.doesNotMatch(v.summary(), /second@example.test/);
  v.update();
  await tick();
  assert.match(v.summary(), /手动选择/);
  const snapshot = { accountTransition: { id: "new", current: "A", previous: "B" } };
  v.update("A", { snapshot });
  await tick();
  assert.equal(v.calls.at(-1).email, aliases[0].email);
  v.ov("pick");
  await tick();
  await v.ov("select", { id: "alias-b" });
  v.update("A", { snapshot });
  assert.match(v.summary(), /手动选择/);
  v.update("B");
  await tick();
  assert.match(v.summary(), /跟随当前账号.*second@example.test/s);
  v.update("");
  await tick();
  assert.deepEqual(v.calls.at(-1), { action: "dashboardSummary" });
  assert.match(v.summary(), /请选择收件地址/);
});

test("总览切号丢弃旧摘要，仅补查最后目标，打码清空选择器且不传明文", async () => {
  let resolve;
  const v = dashboardMail({ dashboardSummary: request => {
    if (request.email === aliases[0].email) return new Promise(done => { resolve = done; });
    return { availability: "ready", counts: { masters: 1, aliases: 2 }, selected: request.masked ? null : v.rows[1] };
  } });
  v.update();
  await tick();
  for (const key of ["B", "A", "B"]) {
    v.update(key);
    await tick();
  }
  assert.equal(v.calls.length, 1);
  resolve({ availability: "ready", selected: v.rows[0] });
  await tick();
  assert.equal(v.calls.length, 2);
  assert.match(v.summary(), /second@example.test/);
  v.ov("pick");
  await tick();
  assert.match(v.el("omItems").html, /当前账号/);
  v.update("B", { privacy: true });
  await tick();
  assert.deepEqual(v.calls.at(-1), { action: "dashboardSummary", masked: true });
  assert.doesNotMatch(v.summary(), /example.test|未读|开发/);
  assert.equal(v.el("omPicker").html, "");
  v.ov("wait");
  v.ov("receive");
  v.ov("pick");
  assert.equal(v.calls.length, 4);
  v.update("B", { visible: false });
  assert.equal(v.timers.size, 0);
});

test("选择器每次读取 50 行，处理中文组词、筛选、深页越界和 Esc，不沿用失效选择", async () => {
  let total = 120;
  const v = dashboardMail({ dashboardAddresses: () => ({ availability: "ready", items: v.rows, total }) });
  v.update();
  await tick();
  v.ov("pick");
  await tick();
  assert.equal(v.calls.at(-1).limit, 50);
  assert.equal(v.calls.at(-1).selectedId, "alias-a");
  const search = v.el("omSearch");
  search.value = "开";
  v.host.oninput({ target: search, isComposing: true });
  await v.flushSearch();
  assert.equal(v.calls.length, 2);
  search.value = "开发%";
  v.host.oncompositionend({ target: search });
  await v.flushSearch();
  assert.equal(v.calls.at(-1).query, "开发%");
  v.ov("kind", { kind: "alias" });
  await tick();
  assert.equal(v.calls.at(-1).kind, "alias");
  v.ov("next");
  await tick();
  assert.equal(v.calls.at(-1).offset, 50);
  total = 1;
  v.ov("next");
  await tick();
  assert.equal(v.calls.at(-1).offset, 0);
  v.host.onkeydown({ key: "Escape", preventDefault() {} });
  assert.equal(v.el("omPicker").html, "");
  v.ov("pick");
  await tick();
  await v.ov("select", { id: "removed" });
  assert.match(v.summary(), /原收件地址已不可用/);
  v.refresh();
  await tick();
  assert.doesNotMatch(v.summary(), /first@example.test/);
  await v.ov("follow");
  assert.match(v.summary(), /first@example.test/);
});

test("从总览定位第二页及窄屏邮件列表，绝不展开正文或更改已读，失效地址不跳到首封", async () => {
  const rows = Array.from({ length: 78 }, (_, i) => ({ ...aliases[0], id: "a" + i, email: i + "@example.test" }));
  for (const width of [680, 1080]) {
    const v = fixture({ data: { aliases: rows } });
    v.root.clientWidth = width;
    await v.api.open({ target: { aliasId: "a65" } });
    assert.deepEqual(v.calls.filter(c => c.action === "messages").map(c => c.aliasId), ["a65"]);
    assert.equal(v.calls.some(c => ["detail", "receive", "waitForMail", "markRead"].includes(c.action)), false);
    assert.match(v.body(), /65@example.test/);
    v.api.close();
    v.calls.length = 0;
    await v.api.open({ target: { aliasId: "gone" } });
    assert.match(v.el("mailTip").html, /目标邮箱已不可用/);
    assert.deepEqual(v.calls.map(c => c.action), ["snapshot"]);
    v.api.close();
    await v.api.open({ target: { accountId: account.id } });
    assert.match(v.el("mailDialog").html, /管理主邮箱/);
    v.api.close();
  }
});


test("等待中切号不重开计时，共用同一主邮箱时能停止原等待，原地址的成功不能计给新地址", async () => {
  const v = dashboardMail({ waitForMail: ({ requestId, startedAt, aliasId, expectedReceiverId }) => {
    assert.equal(expectedReceiverId, account.id);
    const job = { id: "wait-" + requestId, state: "RUNNING", aliasId, accountId: account.id,
      kind: "RECEIVE", wait: { mode: "IDLE", deadline: startedAt + 60000 } };
    v.store.jobs = [job];
    return { jobId: job.id, joined: false };
  }, cancel({ jobId }) {
    assert.equal(jobId, v.store.jobs[0].id);
    v.store.jobs[0].state = "SUCCEEDED";
    v.store.jobs[0].wait.matched = 2;
  } });
  v.update();
  await tick();
  await Promise.all([v.ov("wait"), v.ov("wait"), v.ov("receive")]);
  assert.equal(v.calls.filter(c => ["waitForMail", "receive"].includes(c.action)).length, 1);
  v.resumeAfter(22000);
  v.update("B");
  await tick();
  assert.match(v.summary(), /原地址等待中.*停止原等待/s);
  assert.equal(v.el("omClock").textContent, "38 秒");
  await v.ov("stop");
  assert.equal(v.calls.filter(c => c.action === "cancel").length, 1);
  assert.equal(v.notice(), "");
  assert.doesNotMatch(v.summary(), /原地址等待中/);
  v.update("B", { visible: false });
  assert.equal(v.listeners.size + v.timers.size, 0);
});

test("提交中跨页仍防重，停止先于登记时只取消原请求，不误停已加入的任务", async () => {
  for (const joined of [true, false]) {
    let resolve;
    const v = dashboardMail({
      waitForMail: () => new Promise(done => { resolve = done; }),
      cancel: () => { if (!v.store.jobs.length) throw Error("未登记"); },
    });
    v.update();
    await tick();
    const start = v.ov("wait");
    v.update("A", { visible: false });
    await v.api.open({ target: { aliasId: "alias-a" } });
    assert.equal(v.listeners.size, 1);
    await v.click("receive");
    assert.equal(v.calls.some(c => c.action === "receive"), false);
    const cancel = v.click("stopReceive");
    await tick();
    const id = joined ? "wait-other" : "wait-test-request-id";
    v.store.jobs.push({ id, kind: "RECEIVE", state: "RUNNING", accountId: account.id, aliasId: "alias-a",
      wait: { mode: "CONNECTING", deadline: Date.now() + 60000 } });
    resolve({ jobId: id, joined });
    await Promise.all([start, cancel]);
    const requests = v.calls.filter(c => c.action === "cancel");
    assert.equal(requests.length, joined ? 1 : 2);
    assert.ok(requests.every(c => c.jobId === "wait-test-request-id"));
    v.api.close();
    assert.equal(v.listeners.size, 0);
    assert.equal(v.appWindow.MailReceive.pending.size, 0);
  }
});

test("手动收件回执按当前地址统计，终态回放不重复，打码可停止且不显示原地址", async () => {
  const v = dashboardMail({ receive: request => {
    assert.equal(request.expectedReceiverId, account.id);
    v.store.jobs = [{ id: "job", aliasId: request.aliasId, accountId: account.id, kind: "RECEIVE",
      state: "SUCCEEDED", counts: { "alias-a": 2, "alias-b": 10 } }];
    return { jobId: "job", joined: false };
  }, cancel: () => { v.store.jobs[0].state = "CANCELLED"; } });
  v.update();
  await tick();
  await v.ov("receive");
  assert.match(v.notice(), /此地址新增 2 封/);
  assert.ok([...v.timers.values()].some(t => t.ms === 5000));
  v.ov("dismiss");
  v.notify("SUCCEEDED", "RECEIVE");
  await v.flushSearch();
  await tick();
  assert.equal(v.notice(), "");
  assert.equal(v.calls.filter(c => c.action === "jobDetail").length, 1);
  v.store.jobs = [{ id: "wait-id", state: "RUNNING", accountId: account.id, aliasId: "alias-a",
    kind: "RECEIVE", wait: { deadline: Date.now() + 30000 } }];
  v.refresh();
  await tick();
  v.update("A", { privacy: true });
  await tick();
  assert.deepEqual(v.calls.at(-1), { action: "dashboardSummary", masked: true, jobId: "wait-id" });
  assert.match(v.summary(), /停止等待/);
  assert.doesNotMatch(v.summary(), /example\.test|未读/);
  v.update("A", { privacy: true, visible: false });
  assert.equal(v.timers.size, 0);
  v.update("A", { privacy: true });
  await tick();
  assert.deepEqual(v.calls.at(-1), { action: "dashboardSummary", masked: true, jobId: "wait-id" });
  assert.match(v.summary(), /停止等待/);
  await v.ov("stop");
  assert.equal(v.calls.filter(c => c.action === "cancel").at(-1).jobId, "wait-id");
  assert.doesNotMatch(v.summary() + v.notice(), /example\.test|停止等待/);
});

test("慢搜索期间禁止点击旧行，换址后的迟到错误不覆盖新地址，转组竞态只提示重新点击", async () => {
  let reject;
  const v = dashboardMail({ receive: () => new Promise((_, fail) => { reject = fail; }) });
  v.update();
  await tick();
  const start = v.ov("receive");
  v.ov("pick");
  await tick();
  v.host.oninput({ target: v.el("omSearch") });
  await v.ov("select", { id: "alias-b" });
  assert.match(v.summary(), /first@example.test/);
  await v.flushSearch();
  await v.ov("select", { id: "alias-b" });
  reject(Error("包含原地址 first@example.test 的迟到错误"));
  await start;
  assert.match(v.summary(), /second@example.test/);
  assert.equal(v.notice(), "");
  const retry = v.ov("receive");
  reject(Error("收件主邮箱已更改，请刷新后重试"));
  await retry;
  assert.match(v.notice(), /收件主邮箱已更改/);
  assert.equal(v.calls.filter(c => c.action === "receive").length, 2);
});

test("只读、未授权、未配置、库暂不可用都不发起收件，配置入口使用后端指定的主邮箱", async () => {
  const v = dashboardMail();
  v.rows[0].blockedReason = "请先验证授权";
  v.rows[0].manageId = "receiving-host";
  v.update();
  await tick();
  v.ov("configure");
  assert.equal(v.target().accountId, "receiving-host");
  v.ov("wait");
  v.store.readOnly = true;
  v.rows[0].blockedReason = "";
  v.refresh();
  await tick();
  v.ov("receive");
  assert.match(v.summary(), /当前窗口只读/);
  assert.equal(v.calls.length, 2);
  for (const availability of ["empty", "unavailable", "busy"]) {
    const other = dashboardMail({ dashboardSummary: () => ({ availability, counts: { masters: 0, aliases: 0 } }) });
    other.update();
    await tick();
    if (availability === "empty") assert.match(other.summary(), /尚未添加主邮箱/);
    else assert.doesNotMatch(other.summary(), /主邮箱 <b>0/);
    other.ov("receive");
    other.ov("wait");
    assert.equal(other.calls.length, 1);
    other.update("A", { visible: false });
    assert.equal(other.timers.size, 0);
  }
});


test("任务进度乱序只改当前文本，通知丢失后仅查询本机，等待届满不重启", async () => {
  const v = dashboardMail();
  const job = { id: "job", state: "RUNNING", accountId: account.id, aliasId: "alias-a",
    kind: "RECEIVE", progress: { checked: 5 } };
  v.store.jobs = [job];
  v.update();
  await tick();
  for (const checked of [7, 3, 7]) {
    v.listeners.forEach(fn => fn({ payload: { kind: "RECEIVE_PROGRESS", jobId: "job",
      accountId: account.id, sequence: checked, progress: { checked } } }));
  }
  assert.equal(v.el("omProgress").textContent, "已检查 7 封");
  assert.equal(v.calls.length, 1);
  assert.ok([...v.timers.values()].some(t => t.ms === 10000));
  job.state = "PARTIAL";
  job.summary = "网络中断，已保留进度";
  v.advance(10001);
  await tick();
  assert.match(v.notice(), /部分邮件已收取.*网络中断/);
  v.ov("dismiss");
  v.store.jobs = [{ ...job, id: "waiting", state: "RUNNING", wait: { deadline: Date.now() + 60000 } }];
  v.refresh();
  await tick();
  v.store.jobs[0].state = "TIMED_OUT";
  v.advance(60000);
  await tick();
  assert.match(v.notice(), /已等满 60 秒/);
  assert.ok(v.calls.every(c => c.action === "dashboardSummary"));
  v.update("A", { visible: false });
  assert.equal(v.timers.size, 0);
});

test("两个实际收件方独立执行，账号重复通知和旧切换序号均不清除临时选择", async () => {
  const v = dashboardMail({ receive: q => {
    assert.equal(q.expectedReceiverId, "other");
    return { jobId: "new", joined: false };
  } });
  v.store.jobs = [{ id: "old", state: "RUNNING", accountId: account.id, aliasId: "alias-a",
    kind: "RECEIVE", wait: { deadline: Date.now() + 60000 } }];
  v.rows[1].receiverId = "other";
  const switchToB = id => v.update("B", { snapshot: { accountTransition: { current: "B", previous: "A", id } } });
  v.update();
  await tick();
  switchToB("session:5");
  await tick();
  await v.ov("receive");
  assert.equal(v.calls.filter(c => c.action === "receive").length, 1);
  assert.equal(v.calls.some(c => c.action === "cancel"), false);
  v.ov("pick");
  await tick();
  await v.ov("select", { id: "alias-a" });
  assert.match(v.summary(), /手动选择.*停止等待/s);
  const length = v.calls.length;
  switchToB("session:5");
  switchToB("session:3");
  await tick();
  assert.equal(v.calls.length, length);
  assert.match(v.summary(), /手动选择/);
});

test("每次进入默认先显示主邮箱，只查本机快照；查看地址后按主邮箱筛选", async () => {
  const view = fixture({ data: {
    accounts: [account, { ...account, id: "other", email: "other@example.test" }],
    aliases: [aliases[0], { ...aliases[1], accountId: "other" }],
  } });
  for (let i = 0; i < 2; i++) {
    view.calls.length = 0;
    await view.api.open();
    assert.deepEqual(view.calls, [{ action: "snapshot" }]);
    assert.match(view.body(), /data-mail="masters" class="current"[\s\S]*主邮箱[\s\S]*data-mail="inbox"[\s\S]*隐私邮箱/);
    assert.match(view.body(), /data-mail="of:other"/);
    await view.click("of:other");
    assert.match(view.body(), /second@example\.test/);
    assert.doesNotMatch(view.body(), /first@example\.test/);
    assert.equal(view.calls.at(-1).aliasId, "alias-b");
    view.api.close();
  }
});

function receiptFixture(handle = {}, data = {}) {
  const direct = { ...aliases[0], id: account.id, email: account.email, label: "", direct: true };
  const empty = { ...aliases[0], id: "empty", email: "empty@example.test" };
  return fixture({ data: { aliases: [empty, direct, ...aliases], ...data }, handle: {
    receiptAddresses: () => ({ scope: "exact", available: 6, totalAddresses: 3, items: [
      { aliasId: "alias-a", count: 3 }, { aliasId: "alias-b", count: 2 }, { aliasId: "owner", count: 1, direct: true },
    ] }),
    messages: ({ jobId, aliasId }) => ({
      total: !jobId ? 43 : aliasId === "alias-a" ? 3 : aliasId === "alias-b" ? 2 : 1,
      unread: 0, items: [{ ...message, subject: [jobId || "历史", aliasId].join(" / ") }],
    }),
    ...handle,
  } });
}

async function showReceipt(view, job = {}) {
  await view.api.open();
  view.store.jobs.unshift({ id: "receipt", accountId: "owner", kind: "RECEIVE", state: "SUCCEEDED",
    progress: { checked: 6, added: 6, direct: 1 }, ...job });
  view.notify("SUCCEEDED", "RECEIVE");
  await tick();
  view.calls.length = 0;
}

test("本次归档只显示本批地址和邮件，默认选中第一项，历史与清除筛选相互独立", async () => {
  const view = receiptFixture();
  await showReceipt(view);
  assert.match(view.body(), /data-mail="archive:receipt"[^>]*>.*查看归档结果/);
  await view.click("archive:receipt");
  assert.deepEqual(view.calls.map(c => c.action), ["receiptAddresses", "messages"]);
  assert.equal(view.calls[0].jobId, "receipt");
  assert.match(view.body(), /本次收件.*3 个地址.*6 封/s);
  assert.doesNotMatch(view.body().split('<section class="split')[0], /清除筛选|全部清除/);
  assert.match(view.body(), /aliasQuery.*icon-btn filter focus.*filter-source.*owner@example\.test.*dropFilter:batch.*本次归档/s);
  assert.equal(view.body().match(/全部清除/g)?.length, 1);
  assert.match(view.body(), /alias-row active.*本次 3 封.*first@example.*本次 2 封.*second@example.*主邮箱直收/s);
  assert.doesNotMatch(view.body(), /empty@example/);
  assert.match(view.letters(), /receipt \/ alias-a/);
  assert.ok(view.el("aliasList").boxes.every(box => !box.checked));
  await view.click("archiveAll");
  assert.match(view.letters(), /历史 \/ alias-a/);
  assert.match(view.el("mailCount").textContent, /共 43 封/);
  assert.match(view.body(), /只看本次/);
  await view.click("alias:1");
  assert.match(view.letters(), /receipt \/ alias-b/);
  await view.click("alias:2");
  assert.match(view.letters(), /receipt \/ owner/);
  assert.ok(!view.calls.some(c => ["detail","receive","waitForMail","jobDetail","unreadCounts"].includes(c.action)));
  await view.click("clearFilters");
  assert.doesNotMatch(view.body(), /本次收件|只看本次|filter-chips|filter focus|全部清除/);
  assert.match(view.body(), /empty@example/);
  assert.equal(view.calls.filter(c => c.action === "messages").at(-1).jobId, undefined);
  view.api.close();
});

test("归档筛选组合条件只传已匹配地址 ID，取消一项保留其他条件及关键词，退出归档只留主邮箱", async () => {
  const view = receiptFixture({
    receiptAddresses: ({ filters }) => {
      const ids = filters.match ? ["alias-b"] : ["alias-a", "alias-b"];
      return { scope: "exact", accountId: "owner", available: 6, batchAddresses: 3,
        totalAddresses: ids.length, matchedMessages: ids.length === 1 ? 2 : 5,
        items: ids.map(aliasId => ({ aliasId, count: aliasId === "alias-b" ? 2 : 3 })) };
    },
  }, { accounts: [account, netease], aliases: [...aliases, ownAddress] });
  await showReceipt(view);
  view.api.context({ accounts: [{ email: aliases[1].email.toUpperCase() }] });
  await view.click("archive:receipt");
  await view.click("archiveAll");
  await view.click("filters");
  assert.equal(view.el("mailOwner").value, "owner");
  assert.doesNotMatch(view.el("mailDialog").html, /value="removed"|清除条件|全部清除/);
  view.el("mailService").value = "DUCK";
  view.el("mailStatus").value = "ACTIVE";
  view.el("mailMatch").value = "linked";
  await view.click("applyFilters");
  const last = () => history(view, "receiptAddresses").at(-1);
  assert.deepEqual(last().filters, { service: "DUCK", status: "ACTIVE", match: { linked: true, ids: ["alias-b"] } });
  assert.match(view.letters(), /receipt \/ alias-b/);
  assert.match(view.body(), /3 个地址 · 6 封.*dropFilter:service.*dropFilter:status.*dropFilter:match.*匹配 1 个地址.*当前结果 2 封/s);
  view.pickAlias("alias-b", true);
  const reads = history(view, "receiptAddresses").length;
  view.input("aliasQuery", "  example  ");
  await view.click("dropFilter:service");
  await view.flushSearch();
  assert.equal(history(view, "receiptAddresses").length, reads + 1);
  assert.equal(last().query, "example");
  assert.deepEqual(last().filters, { status: "ACTIVE", match: { linked: true, ids: ["alias-b"] } });
  assert.deepEqual(pickedAliasIds(view), []);
  assert.doesNotMatch(view.body(), /dropFilter:service/);
  await view.click("dropFilter:match");
  assert.deepEqual(last().filters, { status: "ACTIVE" });
  assert.match(view.body(), /匹配 2 个地址.*当前结果 5 封/s);
  assert.match(view.letters(), /receipt \/ alias-a/);
  view.pickAlias("alias-a", true);
  await view.click("dropFilter:batch");
  assert.match(view.body(), /dropFilter:owner.*owner@example\.test.*全部清除/s);
  assert.doesNotMatch(view.body(), /本次收件|dropFilter:status|dropFilter:batch|studio@163\.com|value="  example/);
  assert.deepEqual(pickedAliasIds(view), []);
  assert.match(view.letters(), /历史 \/ alias-a/);
  await view.click("dropFilter:owner");
  assert.match(view.body(), /studio@163\.com/);
  assert.doesNotMatch(view.body(), /filter focus|filter-chips/);
  view.api.close();
});

test("归档筛选用实际收件主邮箱，切换来源需应用才会退出归档，取消弹窗不丢勾选", async () => {
  const view = receiptFixture({ receiptAddresses: () => ({
    scope: "exact", accountId: "owner", available: 1, batchAddresses: 1, totalAddresses: 1,
    items: [{ aliasId: "alias-b", count: 1 }],
  }) }, { accounts: [account, netease], aliases: [
    aliases[0], { ...aliases[1], accountId: netease.id }, ownAddress, { ...aliases[0], id: "gone", accountId: netease.id, deletedAt: 1 },
  ] });
  await showReceipt(view, { progress: { added: 1 } });
  await view.click("archive:receipt");
  view.input("aliasQuery", "second");
  await view.flushSearch();
  view.pickAlias("alias-b", true);
  await view.click("filters");
  await view.click("applyFilters");
  assert.equal(history(view, "receiptAddresses").length, 2, "条件未变时只关闭弹窗");
  assert.deepEqual(pickedAliasIds(view), ["alias-b"]);
  for (const action of ["close", "applyFilters"]) {
    await view.click("filters");
    assert.equal(view.el("mailOwner").value, "owner");
    view.el("mailOwner").value = netease.id;
    view.change("mailOwner");
    assert.match(view.el("mailFilterScope").textContent, /退出本次归档/);
    for (const key of ["mailService","mailStatus","mailMatch"]) assert.equal(view.el(key).disabled, true);
    await view.click(action);
    if (action === "close") {
      assert.match(view.letters(), /receipt \/ alias-b/);
      assert.deepEqual(pickedAliasIds(view), ["alias-b"]);
    }
  }
  assert.match(view.body(), /dropFilter:owner.*studio@163\.com.*共 2 个地址/s);
  assert.doesNotMatch(view.body(), /本次收件|value="second"|first@example/);
  assert.deepEqual(pickedAliasIds(view), []);
  assert.equal(history(view, "messages").at(-1).jobId, undefined);
  assert.equal(history(view, "receiptAddresses").length, 2);
  view.api.close();
});

test("归档筛选的迟到结果不能覆盖新条件，空结果可取消筛选，打码保留批次并清空关联条件", async () => {
  let resolve;
  const hit = { scope: "exact", available: 6, batchAddresses: 3, totalAddresses: 1, items: [{ aliasId: "alias-a", count: 1 }] };
  const view = receiptFixture({ receiptAddresses: ({ filters }) => {
    if (filters.status) return new Promise(done => { resolve = done; });
    if (filters.match) return { ...hit, items: [], totalAddresses: 0, matchedMessages: 0 };
    return hit;
  } });
  await showReceipt(view);
  await view.click("archive:receipt");
  await view.click("filters");
  view.el("mailStatus").value = "DISABLED";
  view.el("mailMatch").value = "other";
  const pending = view.click("applyFilters");
  await tick();
  await view.click("dropFilter:status");
  resolve(hit);
  await pending;
  assert.match(view.body(), /dropFilter:match.*全部清除.*匹配 0 个地址.*没有匹配的地址/s);
  assert.doesNotMatch(view.body(), /first@example|archiveAll|dropFilter:status/);
  assert.deepEqual(history(view, "receiptAddresses").at(-1).filters, { match: { linked: false, ids: [] } });
  assert.equal(history(view, "messages").length, 1);
  view.api.context({ privacy: true });
  await tick();
  assert.deepEqual(history(view, "receiptAddresses").at(-1).filters, {});
  assert.match(view.body(), /dropFilter:batch.*全部清除/s);
  assert.doesNotMatch(view.body(), /dropFilter:match|owner@example|first@example/);
  await view.click("clearFilters");
  assert.doesNotMatch(view.body(), /filter-chips|filter focus|本次收件/);
  view.api.close();
});

test("本次归档只有直收时窄窗口直接查看邮件，已中断但保存成功的邮件仍可定位", async () => {
  const view = receiptFixture({ receiptAddresses: () => ({ scope: "exact", available: 1, totalAddresses: 1,
    items: [{ aliasId: "owner", count: 1, direct: true }] }) }, { readOnly: true });
  view.root.clientWidth = 570;
  await showReceipt(view, { state: "INTERRUPTED", progress: null, added: 1 });
  assert.match(view.body(), /archive:receipt/);
  await view.click("archive:receipt");
  assert.match(view.body(), /地址列表/);
  assert.match(view.letters(), /receipt \/ owner/);
  await view.click("aliases");
  assert.match(view.body(), /主邮箱直收/);
  assert.match(view.body(), /filter focus.*dropFilter:batch.*全部清除.*alias-row active/s);
  assert.doesNotMatch(view.body(), /first@example|data-alias-pick/);
  view.api.close();
});

test("本次归档窄屏读取中可返回地址列表，全部清除后迟到的地址不再被选中", async () => {
  let resolve;
  const view = receiptFixture({ receiptAddresses: () => new Promise(done => { resolve = done; }) });
  view.root.clientWidth = 570;
  await showReceipt(view);
  const opening = view.click("archive:receipt");
  await tick();
  assert.match(view.body(), /地址列表.*正在读取本次归档/s);
  await view.click("aliases");
  assert.match(view.body(), /aliasQuery.*filter focus.*全部清除/s);
  await view.click("clearFilters");
  resolve({ scope: "exact", available: 1, totalAddresses: 1, items: [{ aliasId: "alias-a", count: 1 }] });
  await opening;
  assert.doesNotMatch(view.body(), /filter-chips|本次收件|filter focus/);
  assert.ok(history(view, "messages").every(r => !r.jobId));
  view.api.close();
});

test("普通筛选单独取消服务后保留地址状态和搜索词，全部清除恢复所有未移除地址", async () => {
  const view = fixture({data: {accounts: [account, netease], aliases: [...aliases, ownAddress,
    { ...aliases[0], id: "removed", deletedAt: 5, email: "removed@example.test" }]}});
  await view.openInbox();
  view.input("aliasQuery", "example");
  await view.flushSearch();
  await view.click("filters");
  view.el("mailStatus").value = "ACTIVE";
  view.el("mailService").value = "NETEASE163";
  await view.click("applyFilters");
  assert.equal(view.body().match(/全部清除/g)?.length, 1);
  assert.match(view.body(), /没有匹配的地址/);
  await view.click("dropFilter:service");
  assert.match(view.body(), /value="example".*dropFilter:status.*共 2 个地址/s);
  await view.click("dropFilter:status");
  assert.match(view.body(), /filter focus.*全部清除/s);
  await view.click("clearFilters");
  assert.match(view.body(), /共 3 个地址/);
  assert.doesNotMatch(view.body(), /filter-chips|filter focus|value="example"|removed@example/);
  view.api.close();
});

test("本次归档首次打开一次读取两栏，切换地址仍只查询对应的邮件", async () => {
  const view = receiptFixture({ receiptAddresses: ({includeFirstPage}) => ({
    scope:"exact", totalAddresses:2, available:3, items:[{aliasId:"alias-a",count:1},{aliasId:"alias-b",count:2}],
    firstPage: includeFirstPage && {aliasId:"alias-a",total:1,unread:1,items:[{...message,subject:"首屏摘要"}]},
  }) });
  await showReceipt(view, {progress:{added:3,checked:3}});
  await view.click("archive:receipt");
  assert.deepEqual(view.calls.map(r=>r.action),["receiptAddresses"]);
  assert.match(view.letters(),/首屏摘要/);
  assert.equal(view.el("mailCount").textContent,"共 1 封 · 1 封未读");
  await view.click("alias:1");
  assert.deepEqual(view.calls.map(r=>r.action),["receiptAddresses","messages"]);
  assert.match(view.letters(),/receipt \/ alias-b/);
  view.api.close();
});

test("本次归档预取失败保留地址，打码时不泄露错误，重试只读取当前地址", async () => {
  for (const privacy of [false, true]) {
    const view = receiptFixture({
      receiptAddresses: () => ({
        scope: "exact", available: 5, totalAddresses: 2,
        items: [{ aliasId: "alias-a", count: 3 }, { aliasId: "alias-b", count: 2 }],
        firstPage: { aliasId: "alias-a", error: "无法读取 first@example.test 的摘要" },
      }),
    });
    await showReceipt(view, { progress: { added: 5, checked: 5 } });
    if (privacy) view.api.context({ privacy });
    await view.click("archive:receipt");
    assert.match(view.body(), /2 个地址 · 5 封/);
    assert.match(view.letters(), /读取本地邮件失败/);
    if (privacy) assert.doesNotMatch(view.letters(), /first@example/);
    else assert.match(view.letters(), /无法读取 first@example/);
    await view.click("reload");
    assert.deepEqual(view.calls.map(r => r.action), ["receiptAddresses", "messages"]);
    assert.equal(view.calls[1].jobId, "receipt");
    assert.equal(view.calls[1].aliasId, "alias-a");
    await view.click("alias:1");
    assert.equal(view.calls.at(-1).aliasId, "alias-b");
    view.api.close();
  }
});

test("归档筛选下重新启用地址后仍保留已停用、服务商和关键词，只显示剩余命中", async () => {
  const rows = aliases.map(a => ({ ...a, state: "DISABLED" }));
  const view = receiptFixture({
    receiptAddresses: ({ filters }) => {
      const items = rows.filter(a => !filters.status || a.state === filters.status).map(a => ({ aliasId: a.id, count: 1 }));
      return { scope: "exact", available: 2, batchAddresses: 2, totalAddresses: items.length, items };
    },
    change: ({ items }) => {
      rows.find(a => a.id === items[0].id).state = "ACTIVE";
      return { results: [{ state: "OK" }] };
    },
  }, { aliases: rows });
  await showReceipt(view, { progress: { added: 2 } });
  await view.click("archive:receipt");
  view.input("aliasQuery", "example");
  await view.flushSearch();
  await view.click("filters");
  view.el("mailService").value = "DUCK";
  view.el("mailStatus").value = "DISABLED";
  await view.click("applyFilters");
  assert.match(view.body(), /data-mail="enableAlias"/);
  await view.click("enableAlias");
  const last = history(view, "receiptAddresses").at(-1);
  assert.equal(last.query, "example");
  assert.deepEqual(last.filters, { service: "DUCK", status: "DISABLED" });
  assert.match(view.body(), /本次收件.*匹配 1 个地址/s);
  assert.match(view.letters(), /receipt \/ alias-b/);
  view.api.close();
});

test("归档筛选小批次只发送本批匹配 ID，地址范围变化时复核一次，迟到的失效响应不再重查", async () => {
  const rows = Array.from({ length: 150 }, (_, i) => ({ ...aliases[0], id: "p" + i, email: "private" + i + "@example.test" }));
  let expire = false, resolve;
  const view = receiptFixture({ receiptAddresses: ({ filters }) => {
    if (expire && filters.match?.known) {
      if (expire === "delay") return new Promise(done => { resolve = done; });
      return { scope: "expired" };
    }
    const all = expire ? ["p0", "p1", "p2", "p3"] : ["p0", "p1", "p2"];
    const hits = all.filter(id => !filters.match || filters.match.ids.includes(id) === filters.match.linked);
    return { scope: "exact", available: all.length, batchAddresses: all.length, totalAddresses: hits.length,
      items: hits.map(aliasId => ({ aliasId, count: 1 })) };
  } }, { aliases: rows });
  await showReceipt(view);
  view.api.context({ accounts: rows.filter(a => a.id !== "p1") });
  await view.click("archive:receipt");
  await view.click("filters");
  view.el("mailMatch").value = "other";
  await view.click("applyFilters");
  const reads = () => history(view, "receiptAddresses");
  assert.deepEqual(reads().at(-1).filters.match, { linked: false, ids: ["p0", "p2"], known: ["p0", "p1", "p2"] });
  assert.match(view.letters(), /receipt \/ p1/);
  expire = true;
  await view.click("filters");
  view.el("mailMatch").value = "linked";
  await view.click("applyFilters");
  assert.equal(reads().length, 4);
  assert.equal(reads().at(-1).filters.match.ids.length, 149);
  assert.match(view.body(), /private3@example/);
  await view.click("dropFilter:match");
  expire = "delay";
  await view.click("filters");
  view.el("mailMatch").value = "other";
  const pending = view.click("applyFilters");
  await tick();
  const before = reads().length;
  await view.click("clearFilters");
  resolve({ scope: "expired" });
  await pending;
  assert.equal(reads().length, before);
  assert.doesNotMatch(view.body(), /filter-chips|本次收件/);
  view.api.close();
});

test("归档筛选立即应用时合并未提交的搜索词，查询中不显示也不能触发旧页码", async () => {
  let release;
  const view = receiptFixture({ receiptAddresses: ({ filters, offset }) => {
    if (filters.status && !offset) return new Promise(done => { release = done; });
    return { scope: "exact", available: 60, totalAddresses: 60, items: [{ aliasId: "alias-a", count: 1 }] };
  } });
  await showReceipt(view);
  await view.click("archive:receipt");
  assert.match(view.body(), /data-mail="aliasPage:1"/);
  view.input("aliasQuery", "test");
  await view.click("filters");
  view.el("mailStatus").value = "ACTIVE";
  const pending = view.click("applyFilters");
  await tick();
  const requests = () => history(view, "receiptAddresses");
  assert.equal(requests().at(-1).query, "test");
  assert.doesNotMatch(view.body(), /data-mail="aliasPage:1"/);
  await view.click("aliasPage:1");
  release({ scope: "exact", available: 60, totalAddresses: 1, items: [{ aliasId: "alias-b", count: 2 }] });
  await pending;
  await view.flushSearch();
  assert.equal(requests().length, 2);
  assert.match(view.letters(), /receipt \/ alias-b/);
  await view.click("dropFilter:status");
  view.input("aliasQuery", "next");
  await view.click("filters");
  view.el("mailStatus").value = "DISABLED";
  await view.flushSearch();
  assert.equal(requests().length, 3);
  await view.click("close");
  assert.equal(requests().length, 4);
  assert.equal(requests().at(-1).query, "next");
  assert.deepEqual(requests().at(-1).filters, {});
  view.api.close();
});

test("归档筛选翻页只传当前页标识，失效后按原条件重查一次，改变条件不复用旧标识", async () => {
  const rows = Array.from({ length: 52 }, (_, i) => ({ ...aliases[0], id: "p" + i, email: "private" + i + "@example.test" }));
  let expired = false;
  const view = receiptFixture({ receiptAddresses: ({ filters, offset, includeFirstPage }) => {
    if (filters.pageKey && expired) return { scope: "expired" };
    const items = rows.slice(offset, offset + 50).map(a => ({ aliasId: a.id, count: 1 }));
    return {
      scope: "exact", cached: true, available: 52, batchAddresses: 52, totalAddresses: 52, matchedMessages: 52,
      pageKey: filters.match || filters.pageKey ? "match-key" : null, items,
      firstPage: includeFirstPage && { aliasId: items[0].aliasId, total: 1, unread: 1, items: [message] },
    };
  } }, { aliases: rows });
  await showReceipt(view, { progress: { added: 52 } });
  view.api.context({ accounts: rows });
  await view.click("archive:receipt");
  view.input("aliasQuery", "private");
  await view.flushSearch();
  await view.click("filters");
  view.el("mailStatus").value = "ACTIVE";
  view.el("mailMatch").value = "linked";
  await view.click("applyFilters");
  const requests = () => history(view, "receiptAddresses");
  const original = requests().at(-1);
  assert.equal(original.filters.match.ids.length, rows.length);
  view.pickAlias("p0", true);
  await view.click("aliasPage:1");
  assert.deepEqual(requests().at(-1).filters, { pageKey: "match-key" });
  assert.equal(requests().at(-1).query, "");
  assert.equal(requests().at(-1).offset, 50);
  assert.match(view.body(), /private50@example/);
  expired = true;
  const before = requests().length;
  await view.click("aliasPage:0");
  assert.equal(requests().length, before + 2);
  assert.deepEqual(requests().at(-1), original);
  assert.deepEqual(pickedAliasIds(view), ["p0"]);
  await view.click("dropFilter:match");
  assert.deepEqual(requests().at(-1).filters, { status: "ACTIVE" });
  assert.equal(requests().at(-1).query, "private");
  assert.equal(history(view, "messages").length, 0);
  view.api.close();
});

test("归档筛选翻页时结果缩至一页，清掉已离开范围的勾选，空结果无需再查首页", async () => {
  for (const left of [0, 1]) {
    let changed = false;
    const view = receiptFixture({ receiptAddresses: ({ filters, offset }) => {
      if (filters.pageKey) return { scope: "expired" };
      if (!changed) return { scope: "exact", cached: true, available: 60, totalAddresses: 60,
        pageKey: filters.status && "before", items: [{ aliasId: "alias-a", count: 1 }] };
      return { scope: "exact", cached: true, available: 60, totalAddresses: left,
        items: !offset && left ? [{ aliasId: "alias-b", count: 1 }] : [] };
    } });
    await showReceipt(view);
    await view.click("archive:receipt");
    await view.click("filters");
    view.el("mailStatus").value = "ACTIVE";
    await view.click("applyFilters");
    view.pickAlias("alias-a", true);
    assert.match(view.el("mailAliasSelection").html, /所选 \(1\)/);
    changed = true;
    await view.click("aliasPage:1");
    const reads = history(view, "receiptAddresses");
    assert.equal(reads.length, 4 + left);
    assert.deepEqual(reads.at(-1).filters, { status: "ACTIVE" });
    assert.doesNotMatch(view.el("mailAliasSelection").html, /所选 \(/);
    assert.doesNotMatch(view.body(), /id="aliasPager"/);
    if (left) assert.match(view.letters(), /receipt \/ alias-b/);
    else assert.match(view.body(), /没有匹配的地址/);
    view.api.close();
  }
});

test("本次归档两栏独立翻页，跨页勾选不丢失，地址搜索及邮件过滤始终绑定原任务", async () => {
  const rows = Array.from({ length: 51 }, (_, i) => ({ ...aliases[0], id: "p" + i, email: "private" + i + "@example.test" }));
  rows.push(directQQ);
  const view = receiptFixture({
    aliasRemovalPreview: removalPreview,
    receiptAddresses: ({ offset, limit, query }) => {
      const matches = rows.filter(row => row.email.includes(query));
      return { scope: "exact", available: 102, batchAddresses: rows.length, totalAddresses: matches.length,
        matchedMessages: matches.reduce((n, row) => n + (row.id === "p0" ? 51 : 1), 0),
        items: matches.slice(offset, offset + limit).map(row => ({ aliasId: row.id, count: row.id === "p0" ? 51 : 1 })) };
    },
    messages: () => ({ total: 51, unread: 4, items: [message] }),
  }, { aliases: rows });
  await showReceipt(view, { progress: { checked: 102, added: 102, direct: 1 } });
  await view.click("archive:receipt");
  assert.match(view.body(), /52 个地址/);
  assert.doesNotMatch(view.body(), /private50@example/);
  await view.click("nextPage");
  await view.flushSearch();
  assert.equal(history(view, "messages").at(-1).offset, 50);
  view.input("mailQuery", "  邮件  ");
  view.input("mailGptOnly", true);
  view.input("mailUnread", true);
  await view.flushSearch();
  assert.deepEqual(history(view, "messages").at(-1), {
    action: "messages", aliasId: "p0", jobId: "receipt", query: "邮件", gptOnly: true, unreadOnly: true, offset: 0, limit: 50,
  });
  await view.click("clearQuery");
  view.pickAlias("p0", true);
  await view.click("aliasPage:1");
  assert.equal(history(view, "receiptAddresses").at(-1).offset, 50);
  assert.match(view.body(), /private50@example.*主邮箱直收/s);
  assert.equal(history(view, "messages").at(-1).aliasId, "p50");
  view.pickAlias("p50", true);
  await view.click("changePickedAliases");
  assert.deepEqual(history(view, "aliasRemovalPreview").at(-1).items, [ref(rows[0]), ref(rows[50])]);
  await view.click("close");
  for (const privacy of [true, false]) {
    view.api.context({ privacy });
    await tick();
    assert.equal(history(view, "messages").at(-1).aliasId, "p50");
    assert.equal(history(view, "receiptAddresses").at(-1).offset, 50);
  }
  view.pickAlias("p50", true);
  view.input("aliasQuery", "private14");
  await view.flushSearch();
  assert.match(view.body(), /本次收件.*52 个地址 · 102 封/s);
  assert.match(view.body(), /匹配 1 个地址.*当前结果 1 封/s);
  assert.deepEqual(pickedAliasIds(view), []);
  assert.equal(history(view, "messages").at(-1).aliasId, "p14");
  view.input("aliasQuery", "");
  await tick();
  assert.equal(history(view, "messages").at(-1).aliasId, "p0");
  assert.ok(history(view, "messages").every(r => r.jobId === "receipt"));
  view.api.close();
});

test("本次归档查询失败只提供一个重试入口，删空地址后定位下一项，整批删空不混入历史", async () => {
  let attempts = 0;
  const items = [{ aliasId: "alias-a", count: 1 }, { aliasId: "owner", count: 1 }];
  const view = receiptFixture({
    receiptAddresses: () => {
      if (!attempts++) throw Error("本机读取失败");
      return { scope: "exact", available: items.length, totalAddresses: items.length, items };
    },
    deleteMessages: ({ aliasId }) => {
      assert.equal(aliasId, items.shift().aliasId);
      return { deleted: 1 };
    },
  });
  await showReceipt(view, { progress: { checked: 2, added: 2 } });
  await view.click("archive:receipt");
  assert.equal(history(view, "messages").length, 0);
  assert.equal(view.body().match(/data-mail="archiveRetry"/g)?.length, 1);
  assert.match(view.body(), /filter focus.*dropFilter:batch.*全部清除/s);
  await view.click("archiveRetry");
  assert.equal(history(view, "snapshot").length, 0, "重试本批查询不必重读所有主邮箱和隐私地址");
  assert.match(view.letters(), /receipt \/ alias-a/);
  await view.click("deleteOne:0");
  await view.click("confirmMailDelete");
  assert.match(view.body(), /本次归档 2 封 · 当前可查看 1 封/);
  assert.match(view.letters(), /receipt \/ owner/);
  await view.click("deleteOne:0");
  await view.click("confirmMailDelete");
  assert.match(view.body(), /本次归档 2 封 · 当前可查看 0 封/);
  assert.match(view.body(), /本次暂无可查看的邮件/);
  assert.doesNotMatch(view.body(), /first@example|data-mail="archiveAll"/);
  assert.ok(history(view, "messages").every(r => r.jobId === "receipt"));
  view.api.close();
});

test("本次归档仅在本地地址缺失时重新读取完整快照，后续重试不重复加载快照", async () => {
  let attempts = 0;
  const view = receiptFixture({
    receiptAddresses: () => {
      if (++attempts === 2) throw Error("模拟读取失败");
      return { scope: "exact", available: 1, totalAddresses: 1, items: [{ aliasId: "new", count: 1 }] };
    },
  });
  await showReceipt(view, { progress: { added: 1, checked: 1 } });
  await view.click("archive:receipt");
  assert.match(view.body(), /地址资料已变化/);
  assert.equal(history(view, "messages").length, 0);
  view.store.aliases.unshift({ ...aliases[0], id: "new", email: "new@example.test" });
  await view.click("archiveRetry");
  assert.equal(history(view, "snapshot").length, 1);
  assert.match(view.body(), /模拟读取失败/);
  await view.click("archiveRetry");
  assert.equal(history(view, "snapshot").length, 1);
  assert.match(view.letters(), /receipt \/ new/);
  assert.ok(history(view, "messages").every(r => r.aliasId === "new" && r.jobId === "receipt"));
  view.api.close();
});

test("本次归档离开和关闭时释放大批次统计，迟到的结果也不会留在后台", async () => {
  for (const action of ["masters", "clearFilters", "close"]) {
    let resolve;
    const view = receiptFixture({ receiptAddresses: () => new Promise(done => { resolve = done; }) });
    await showReceipt(view);
    const opening = view.click("archive:receipt");
    await tick();
    const result = { scope: "exact", available: 600, totalAddresses: 1, cached: true,
      items: [{ aliasId: "alias-a", count: 600 }] };
    if (action === "masters") {
      resolve(result);
      await opening;
    }
    if (action === "close") view.api.close();
    else await view.click(action);
    resolve(result);
    await opening;
    assert.deepEqual(history(view, "releaseJobDetail"), [{ action: "releaseJobDetail", jobId: "receipt" }], action);
    if (action !== "close") view.api.close();
  }
});

test("本次归档旧任务只展示可核实的统计，没有新增时没有跳转入口", async () => {
  const view = receiptFixture({ receiptAddresses: () => ({ scope: "legacy" }) });
  await showReceipt(view, { counts: { "alias-a": 3 }, progress: { checked: 3, added: 3 } });
  await view.click("archive:receipt");
  assert.match(view.body(), /历史收件统计.*本次 3 封.*仅保存了归档数量/s);
  assert.doesNotMatch(view.body(), /second@example|id="aliasQuery"/);
  assert.equal(history(view, "messages").length, 0);
  await view.click("archiveAll");
  assert.match(view.letters(), /历史 \/ alias-a/);
  await view.click("archiveAll");
  assert.equal(history(view, "messages").length, 1);
  view.api.close();
  const totals = receiptFixture({ receiptAddresses: () => ({ scope: "legacy" }) });
  await showReceipt(totals);
  await totals.click("archive:receipt");
  assert.match(totals.body(), /历史收件统计.*仅保存了归档总数/s);
  assert.match(totals.body(), /filter-source.*owner@example\.test.*dropFilter:batch.*全部清除/s);
  assert.doesNotMatch(totals.body(), /0 个地址|已删除或合并/);
  assert.equal(history(totals, "messages").length, 0);
  totals.api.close();
  const empty = receiptFixture();
  await showReceipt(empty, { progress: { checked: 0, added: 0 } });
  assert.doesNotMatch(empty.body(), /archive:receipt/);
  empty.api.close();
});

test("本次归档晚到的任务查询不会覆盖已清除的筛选", async () => {
  let finish;
  const view = receiptFixture({ receiptAddresses: () => new Promise(resolve => { finish = resolve; }) });
  await showReceipt(view);
  const opening = view.click("archive:receipt");
  await tick();
  await view.click("clearFilters");
  finish({ scope: "exact", available: 1, totalAddresses: 1, items: [{ aliasId: "alias-b", count: 1 }] });
  await opening;
  assert.doesNotMatch(view.body(), /本次收件|data-mail="archiveAll"/);
  assert.ok(history(view, "messages").every(r => !r.jobId));
  view.api.close();
});

test("本次归档在两个主邮箱间切换，前一个主邮箱迟到的地址页不覆盖后一个", async () => {
  let finish;
  const view = masterFixture({ receiptAddresses: ({ jobId }) => jobId === "first-batch"
    ? new Promise(resolve => { finish = resolve; })
    : { scope: "exact", available: 1, totalAddresses: 1, items: [{ aliasId: "child", count: 1 }] } });
  await view.api.open();
  view.store.jobs = ["owner", "cloud"].map((accountId, i) => ({
    id: i ? "second-batch" : "first-batch", accountId, kind: "RECEIVE", state: "SUCCEEDED", added: 1,
  }));
  view.notify("SUCCEEDED", "RECEIVE");
  await tick();
  assert.match(view.body(), /archive:first-batch/);
  const pending = view.click("archive:first-batch");
  await tick();
  await view.click("masters");
  assert.match(view.body(), /archive:second-batch/);
  await view.click("archive:second-batch");
  finish({ scope: "exact", available: 1, totalAddresses: 1, items: [{ aliasId: "alias-a", count: 1 }] });
  await pending;
  assert.match(view.body(), /hidden@icloud/);
  assert.doesNotMatch(view.body(), /first@example/);
  assert.deepEqual(history(view, "messages").map(r => [r.jobId, r.aliasId]), [["second-batch", "child"]]);
  view.api.close();
});

test("本次归档跳过其他主邮箱的历史整理，保留勾选，同批通知合并刷新", async () => {
  const view = receiptFixture();
  await showReceipt(view);
  await view.click("archive:receipt");
  view.pickAlias("alias-b", true);
  const notices = async (...ids) => {
    view.calls.length = 0;
    for (const accountId of ids)
      for (const fn of view.listeners) fn({ payload: { kind: "REARCHIVE", accountId } });
    await view.flushSearch();
    await tick();
    return view.calls.map(c => c.action);
  };
  assert.deepEqual(await notices("other"), ["snapshot"]);
  assert.match(view.el("mailAliasSelection").innerHTML, /移除所选 \(1\)/);
  assert.deepEqual(await notices("other", "owner", "owner"), ["snapshot", "receiptAddresses", "messages"]);
  assert.equal(view.calls.at(-1).jobId, "receipt");
  view.api.close();
});

test("本次归档不受较新的收件任务和迟到的邮件列表干扰，打码时保留批次", async () => {
  let resolveFirst;
  const view = receiptFixture({ messages: ({ aliasId }) => aliasId === "alias-a"
    ? new Promise(resolve => { resolveFirst = resolve; })
    : { total: 2, items: [{ ...message, subject: "第二地址" }] } });
  await showReceipt(view);
  const opening = view.click("archive:receipt");
  await tick();
  await view.click("alias:1");
  resolveFirst({ total: 3, items: [{ ...message, subject: "第一地址" }] });
  await opening;
  assert.match(view.letters(), /第二地址/);
  assert.doesNotMatch(view.letters(), /第一地址/);
  view.store.jobs = Array.from({ length: 100 }, (_, i) => ({ ...view.store.jobs[0], id: "next-" + i }));
  view.notify("SUCCEEDED", "RECEIVE");
  await tick();
  await view.click("alias:2");
  assert.equal(history(view, "messages").at(-1).aliasId, "owner");
  view.api.context({ privacy: true });
  await tick();
  assert.match(view.body(), /本次收件/);
  assert.doesNotMatch(view.body() + view.letters(), /first@example|second@example|第二地址|data-alias-pick/);
  assert.ok(history(view, "messages").every(r => r.jobId === "receipt"));
  view.api.close();
});

test("清除筛选重读本机快照、未读数及首页，选中同一地址也清空两侧查询、勾选和旧收件提示", async () => {
  const view = fixture({ handle: {
    messages: () => ({ total: 73, items: [message] }),
  } });
  await view.api.open();
  await view.click("of:owner");
  view.input("aliasQuery", "first");
  view.input("mailQuery", "报价");
  view.input("mailGptOnly", true);
  view.input("mailUnread", true);
  await view.flushSearch();
  await view.click("nextPage");
  await view.flushSearch();
  view.store.jobs = [{ id: "old", kind: "RECEIVE", accountId: account.id, state: "FAILED", summary: "测试收件失败" }];
  await view.api.refresh();
  assert.match(view.body(), /测试收件失败/);
  view.el("mailPickAll").checked = true;
  view.change("mailPickAll");
  view.input("aliasQuery", "second");
  view.el("aliasList").scrollTop = 175;
  view.el("letters").scrollTop = 150;
  view.calls.length = 0;
  await view.click("clearFilters");
  await view.flushSearch();
  assert.deepEqual(view.calls, [
    { action: "snapshot" }, { action: "unreadCounts", aliasIds: ["alias-a", "alias-b"] },
    { action: "messages", aliasId: "alias-a", query: "", unreadOnly: false, gptOnly: false, offset: 0, limit: 50 },
  ]);
  assert.equal(view.el("aliasList").scrollTop, 0);
  assert.equal(view.el("letters").scrollTop, 0);
  assert.doesNotMatch(view.body() + view.el("mailSelection").html, /测试收件失败|value="报价"|value="first"|已选 1 封|clearFilters/);
  view.api.close();
});

test("清除筛选丢弃迟到的收件提示、列表和正文，保留正在等待的新任务", async () => {
  let finishReceipt, finishList, finishDetail;
  const view = fixture({ handle: {
    jobDetail: () => new Promise(done => { finishReceipt = done; }),
    messages: r => r.query && !finishList ? new Promise(done => { finishList = done; }) : { total: 1, items: [{ ...message, readAt: 1 }] },
    detail: () => new Promise(done => { finishDetail = done; }),
  } });
  await view.openInbox();
  view.store.jobs = [{ id: "old", kind: "RECEIVE", accountId: account.id, state: "SUCCEEDED" }];
  await view.api.refresh();
  view.input("mailQuery", "旧");
  const search = view.flushSearch();
  await tick();
  await view.click("clearFilters");
  finishReceipt({ count: 12, added: 12 });
  finishList({ total: 1, items: [{ ...message, subject: "旧主题" }] });
  await search;
  await tick();
  assert.doesNotMatch(view.body() + view.letters(), /新增 12 封|旧主题/);
  assert.equal(view.calls.filter(r => r.action === "jobDetail").length, 1);
  const read = view.click("read:0");
  view.store.jobs = [{ id: "live", kind: "RECEIVE", accountId: account.id, aliasId: "alias-a",
    state: "RUNNING", wait: { deadline: Date.now() + 60000, mode: "PUSH" } }];
  await view.click("clearFilters");
  finishDetail({ body: "旧正文" });
  await read;
  assert.doesNotMatch(view.body(), /旧正文/);
  assert.match(view.body(), /正在等待新邮件/);
  assert.ok(!view.calls.some(r => ["cancel", "receive", "waitForMail"].includes(r.action)));
  view.api.close();
});

test("进入、刷新、任务通知只加载本机资料，离开释放监听与正文", async () => {
  const view = fixture();
  assert.equal(view.calls.length, 0);
  await view.openInbox();
  assert.equal(view.listeners.size, 1);
  assert.match(view.body(), /first@example.test/);
  assert.match(view.body(), /Duck 隐私邮箱/);
  await view.api.refresh();
  view.notify("SUCCEEDED");
  await tick();
  assert.deepEqual(
    view.calls.map(v => v.action),
    Array(3).fill(["snapshot", "unreadCounts", "messages"]).flat()
  );
  assert.deepEqual(view.calls[2], {
    action: "messages",
    aliasId: "alias-a",
    query: "",
    unreadOnly: false,
    gptOnly: false,
    offset: 0,
    limit: 50,
  });
  view.api.close();
  assert.equal(view.listeners.size, 0);
  assert.equal(view.root.events.size, 0);
  assert.equal(view.root.innerHTML, "");
  assert.equal(view.root.resize, null);
});

test("账号联动只认唯一的完整地址，打码不泄露地址、标签、发件人或主题", async () => {
  const view = fixture();
  const exact = { email: "FIRST@example.test", accountKey: "not-shown" };
  await view.openInbox({ accounts: [exact] });
  assert.match(view.body(), /已匹配账号/);
  assert.doesNotMatch(view.body(), /not-shown/);
  for (const accounts of [
    [exact, exact],
    [{ maskedEmail: aliases[0].email }],
    [{ email: account.email }],
    [{ email: "fi***@example.test" }],
  ]) {
    view.api.context({ accounts });
    assert.doesNotMatch(view.body(), /已匹配账号/);
  }
  view.api.context({ privacy: true, accounts: [exact] });
  await tick();
  assert.doesNotMatch(view.body() + view.letters(), /example\.test|开发|报价单|有人|已匹配账号/);
  await view.click("read:0");
  assert.match(view.el("mailDialog").html, /隐私打码/);
  assert.equal(
    view.calls.some(r => r.action === "detail"),
    false
  );
  view.api.close();
});

test("打码只在隐私邮箱列表及标题显示地址提示，往返切换保留选中地址", async () => {
  const view = fixture();
  await view.openInbox({ privacy: true });
  assert.match(view.body(), /class="alias-name clip">Duck · 隐私邮箱</);
  assert.match(view.body(), /class="alias-address clip">fi\*\*\*t@e\*\*\*e\.test</);
  assert.match(view.body(), /class="address">fi\*\*\*t@e\*\*\*e\.test</);
  assert.match(view.body(), /转发至 ••••••@••••\.•••/);
  assert.doesNotMatch(view.body(), /开发|example\.test|ow\*\*\*r|data-mail="copy"/);
  await view.click("alias:1");
  assert.match(view.body(), /class="address">se\*\*\*d@e\*\*\*e\.test</);
  view.api.context({ privacy: false });
  await tick();
  assert.match(view.body(), /class="alias-name clip">开发</);
  assert.match(view.body(), /class="address">second@example\.test</);
  assert.match(view.body(), /转发至 owner@example\.test/);
  assert.match(view.body(), /data-mail="copy"/);
  view.api.context({ privacy: true });
  await tick();
  assert.match(view.body(), /class="address">se\*\*\*d@e\*\*\*e\.test</);
  await view.click("masters");
  assert.doesNotMatch(view.body(), /ow\*\*\*r|example\.test|本机主邮箱/);
  view.api.close();
});

test("窄窗打码返回栏保留服务类型，短名、复合域名和无效地址安全显示", async () => {
  const rows = ["a@b.co", "XY@AB.co.uk", "𠮷星光@abc.com.cn", "地址异常"].map((email, i) =>
    ({ ...aliases[0], email, id: "alias-" + i }));
  const view = fixture({ data: { aliases: rows } });
  view.root.clientWidth = 664;
  await view.openInbox({ privacy: true });
  assert.deepEqual([...view.body().matchAll(/class="alias-address clip">([^<]*)</g)].map(m => m[1]),
    ["a***@b***.co", "X***@A***.co.uk", "𠮷星***光@a***c.com.cn", "未知邮箱"]);
  await view.click("alias:1");
  assert.match(view.body(), /narrow-strip.*Duck · 隐私邮箱/s);
  assert.match(view.body(), /class="address">X\*\*\*@A\*\*\*\.co\.uk</);
  assert.doesNotMatch(view.body(), /开发|XY@|地址异常/);
  view.api.close();
});

test("清除筛选读取失败后开启隐私打码，隐藏失败详情并保留手动重试入口", async () => {
  const handle = {};
  const view = fixture({ handle });
  await view.openInbox();
  handle.snapshot = () => { throw Error("读取 first@example.test 失败"); };
  await view.click("clearFilters");
  assert.match(view.body(), /重新加载/);
  view.api.context({ privacy: true });
  await tick();
  assert.match(view.body(), /重新加载/);
  assert.doesNotMatch(view.body(), /first@example/);
  delete handle.snapshot;
  await view.click("reload");
  assert.match(view.body(), /fi\*\*\*t@e\*\*\*e\.test/);
  view.api.close();
});

test("缺失地址时切换隐私打码保留收件页面且不提供复制", async () => {
  const view = fixture({ data: { aliases: [{ ...aliases[0], email: null }] } });
  await view.openInbox({ privacy: true });
  assert.match(view.body(), /未知邮箱/);
  view.api.context({ privacy: false });
  await tick();
  assert.doesNotMatch(view.body(), /data-mail="copy"/);
  assert.match(view.body(), /未知邮箱/);
  view.api.close();
});

test("联动只保留双方唯一的地址，增量同名、移除、打码和账号变更后重新核对", async () => {
  const view = fixture({ data: { aliases: [...aliases] } });
  const first = { email: aliases[0].email.toUpperCase() };
  const other = { email: "unused@example.test" };
  await view.openInbox({ accounts: [first, other] });
  assert.match(view.body(), /已匹配账号/);
  view.store.aliases.unshift({ ...aliases[0], id: "copy", state: "DISABLED" });
  await view.api.refresh(false, true);
  assert.doesNotMatch(view.body(), /已匹配账号/);
  view.store.aliases[0].deletedAt = 123;
  await view.api.refresh(false);
  assert.match(view.body(), /已匹配账号/);
  view.api.context({ privacy: true, accounts: [first, other] });
  assert.doesNotMatch(view.body(), /已匹配账号/);
  view.api.context({ privacy: false, accounts: [other, first] });
  assert.match(view.body(), /已匹配账号/);
  view.api.context({ accounts: [other, first, first] });
  assert.doesNotMatch(view.body(), /已匹配账号/);
  view.api.close();
});

test("复用未筛选地址时，关闭打码仍重新绘制左侧地址和选择控件", async () => {
  const view = fixture();
  await view.openInbox({ privacy: true });
  const work = view.el("mailWork");
  const list = view.el("aliasList");
  // 模拟双栏仍挂载，避免测试只走清空整个页面的路径。
  const inbox = {};
  work.querySelector = selector => selector === ".split" ? work : selector === ".inbox" ? inbox : null;
  list.parentElement = {};
  view.api.context({ privacy: false });
  await tick();
  assert.match(list.parentElement.outerHTML, /first@example\.test/);
  assert.match(list.parentElement.outerHTML, /mailAliasSelection/);
  view.api.close();
});

test("邮件列表和批量删除预览使用相同的本地日历日期", async () => {
  const noon = new Date();
  noon.setHours(12, 0, 0, 0);
  const today = noon.getTime();
  const yesterday = noon.setDate(noon.getDate() - 1);
  const lastYear = new Date(new Date(today).getFullYear() - 1, 5, 9).getTime();
  const items = [today, yesterday, lastYear].map((receivedAt, i) => ({ ...message, id: "date" + i, receivedAt }));
  const view = fixture({ handle: { messages: () => ({ total: items.length, items }) } });
  await view.openInbox();
  const dates = [...view.letters().matchAll(/<time>([^<]+)<\/time>/g)].map(m => m[1]);
  assert.equal(dates[0], "12:00");
  assert.equal(dates[1], "昨天");
  assert.ok(dates[2].includes(String(new Date(lastYear).getFullYear())));
  view.el("mailPickAll").checked = true;
  view.change("mailPickAll");
  await view.click("deletePicked");
  for (const date of dates) assert.ok(view.el("mailDialog").html.includes(date));
  view.api.close();
});

test("按 GPT 账号筛选随本地快照更新，打码时清除关联条件，不主动收件", async () => {
  const view = fixture();
  await view.openInbox({ accounts: [{ email: aliases[0].email }] });
  await view.click("filters");
  view.el("mailStatus").value = "normal";
  view.el("mailMatch").value = "linked";
  await view.click("applyFilters");
  assert.match(view.body(), /first@example\.test/);
  assert.doesNotMatch(view.body(), /second@example\.test/);
  view.api.context({ accounts: [{ email: aliases[1].email }] });
  await tick();
  assert.doesNotMatch(view.body(), /first@example\.test/);
  assert.match(view.body(), /second@example\.test/);
  view.api.context({ privacy: true });
  await tick();
  assert.doesNotMatch(view.body(), /匹配账号|@example\.test/);
  assert.equal(view.calls.some(r => r.action === "receive"), false);
  view.api.close();
});

test("邮件详情统一为北京时间，保留原始时区，跨天和负时差也能正确显示", async () => {
  for (const [at, date, received, sent, elapsed] of [
    ["2026-12-24T15:11:59Z", "Thu, 24 Dec 2026 15:04:38 +0000", "2026-12-24 23:11:59", "2026-12-24 23:04:38", "7 分 21 秒"],
    ["2026-12-24T15:07:21Z", "Thu, 24 Dec 2026 15:07:16 +0000", "2026-12-24 23:07:21", "2026-12-24 23:07:16", "5 秒"],
    ["2026-12-24T16:00:01Z", "Thu, 24 Dec 2026 10:59:58 -0500", "2026-12-25 00:00:01", "2026-12-24 23:59:58", "3 秒"],
    ["2026-12-24T15:11:59Z", "Thu, 24 Dec 2026 23:12:00 +0800", "2026-12-24 23:11:59", "2026-12-24 23:12:00", null],
    ["2026-12-24T15:11:59Z", null, "2026-12-24 23:11:59", null, null],
    ["2026-12-24T15:11:59Z", "invalid", "2026-12-24 23:11:59", null, null],
  ]) {
    const receivedAt = Date.parse(at);
    const view = fixture({ handle: {
      messages: () => ({ total: 1, items: [{ ...message, receivedAt }] }),
      detail: () => ({ body: "延迟投递", headers: { date } }),
    } });
    await view.openInbox();
    await view.click("read:0");
    const visible = view.body().replace(/<[^>]+>/g, "");
    assert.match(visible, /北京时间/);
    assert.ok(visible.includes("收件时间　" + received));
    if (sent) {
      assert.ok(visible.includes("发送时间　" + sent));
      assert.ok(!visible.includes(date));
      assert.ok(view.body().includes('title="' + date + '"'));
    } else assert.doesNotMatch(visible, /发送时间|Invalid Date/);
    if (elapsed) assert.ok(visible.includes("投递耗时　" + elapsed));
    else assert.doesNotMatch(visible, /投递耗时/);
    view.api.close();
  }
});

test("HTML 原文使用独立沙箱，可切换纯文本和按封加载外部图片，打码清除原文", async () => {
  const view = fixture({ handle: { detail: () => ({
    html: '<script>bad()</script><table><tr><td>图片<img src="https://example.test/pixel"></td></tr></table>',
    body: "只读内容", headers: {to: "收件人 <to@example.test>", cc: "<b>副本</b>"},
    images: [{id:"0", cid:"abc", src:"data:image/png;base64,YWJj"}],
    attachments: [{id:"0",name:"logo.png",size:3}],
  }) } });
  await view.openInbox();
  await view.click("read:0");
  // 先在惰性模板中设置安全原文，避免空白 iframe 挂载后再导航一次。
  assert.match(view.body(), /<template id="mailOriginalMount"><iframe id="mailOriginal"[^>]*><\/iframe><\/template>/);
  assert.match(view.body(), /iframe[^>]*sandbox=""[^>]*referrerpolicy="no-referrer"/);
  assert.match(view.body(), /&lt;to@example.test&gt;/);
  assert.match(view.body(), /&lt;b&gt;副本&lt;\/b&gt;/);
  assert.match(view.body(), /加载外部图片/);
  assert.match(view.body(), /data-mail="previewImage:0"/);
  assert.doesNotMatch(view.body(), /base64,YWJj/);
  assert.equal(view.el("mailImage0").src,"data:image/png;base64,YWJj");
  assert.doesNotMatch(view.body(), /bad\(\)|example.test\/pixel|<table>/);
  await view.click("toggleRemote");
  assert.match(view.body(), /隐藏外部图片/);
  await view.click("toggleText");
  assert.match(view.body(), /只读内容/);
  assert.doesNotMatch(view.body(), /<iframe/);
  assert.equal(view.calls.filter(c => c.action === "detail").length,1);
  await view.click("toggleText");
  view.api.context({privacy: true});
  assert.doesNotMatch(view.body(), /<iframe|example.test|logo.png|只读内容/);
  view.api.close();
});

test("正文、主题与附件名称仅显示为文本，另存为使用地址及消息标识", async () => {
  const view = fixture({
    handle: {
      detail: () => ({
        body: "<img src=x onerror=alert(1)>",
        attachments: [{ id: "0", name: "<iframe>.txt", size: 200 }],
      }),
      savePart: () => ({ saved: true }),
    },
  });
  await view.openInbox();
  assert.doesNotMatch(view.letters(), /<script>/);
  await view.click("read:0");
  assert.doesNotMatch(view.body(), /<img|<script>|<iframe>/);
  assert.match(view.body(), /&lt;img/);
  assert.match(view.body(), /&lt;iframe&gt;\.txt/);
  await view.click("saveRaw");
  await view.click("savePart:0");
  assert.deepEqual(
    view.calls.slice(-2),
    ["", "0"].map(partId => ({ action: "savePart", aliasId: "alias-a", messageId: "message", partId }))
  );
  view.api.context({ privacy: true });
  assert.doesNotMatch(view.body(), /iframe|onerror|example\.test/);
  view.api.close();
});

test("切换地址或开启打码时丢弃迟到的列表和正文", async () => {
  let resolveList, resolveDetail;
  const view = fixture({
    handle: {
      messages: ({ aliasId }) =>
        aliasId === "alias-a"
          ? new Promise(resolve => {
              resolveList = resolve;
            })
          : { total: 1, items: [{ ...message, subject: "新地址" }] },
      detail: () =>
        new Promise(resolve => {
          resolveDetail = resolve;
        }),
    },
  });
  const first = view.openInbox();
  await tick();
  await view.click("alias:1");
  resolveList({ total: 1, items: [{ ...message, subject: "旧地址" }] });
  await first;
  assert.match(view.letters(), /新地址/);
  assert.doesNotMatch(view.letters(), /旧地址/);
  const detail = view.click("read:0");
  view.api.context({ privacy: true });
  resolveDetail({ body: "迟到的正文", attachments: [] });
  await detail;
  assert.doesNotMatch(view.body() + view.letters(), /迟到的正文|新地址|example\.test/);
  view.api.close();
});

test("读信完成前切换地址，旧正文不显示，原地址的未读数仍要更新", async () => {
  let finish;
  const view = fixture({
    data: { aliases: structuredClone(aliases) },
    handle: { detail: () => new Promise(done => { finish = done; }) },
  });
  await view.openInbox();
  const first = view.click("read:0");
  await view.click("alias:1");
  view.store.aliases[0].unread = 0;
  finish({ body: "旧地址来信" });
  await first;
  await tick();
  await view.click("alias:0");
  assert.doesNotMatch(view.body(), /旧地址来信/);
  assert.equal(view.body().includes('class="unread">1</span>'), false);
  view.api.close();
});

test("收件结束的快照返回前打码，收件按钮仍应从进行中恢复", async () => {
  let release;
  const job = { id: "job", accountId: account.id, kind: "RECEIVE", state: "RUNNING" };
  const view = fixture({
    data: { jobs: [job] },
    handle: {
      snapshot: async ({ summaryOnly }) => {
        if (summaryOnly && !release) await new Promise(done => { release = done; });
        const data = structuredClone(view.store);
        if (summaryOnly) delete data.aliases;
        return data;
      },
    },
  });
  await view.openInbox();
  assert.match(view.body(), /正在检查/);
  job.state = "SUCCEEDED";
  view.notify("SUCCEEDED", "RECEIVE");
  await tick();
  view.api.context({ privacy: true });
  release();
  await tick();
  assert.equal(view.body().includes("正在检查"), false);
  assert.doesNotMatch(view.body() + view.letters(), /example\.test|报价单/);
  assert.equal(view.calls.some(r => r.action === "receive"), false);
  view.api.close();
});

test("批量创建的每条成功通知都可见新地址，保留当前选择", async () => {
  const view = fixture({ data: { aliases: structuredClone(aliases) } });
  await view.openInbox();
  await view.click("alias:1");
  view.store.aliases.unshift({ ...aliases[0], id: "new-alias", email: "created@duck.com", unread: 0 });
  view.notify("RUNNING", "CREATE_ALIAS");
  await tick();
  assert.equal(view.body().includes("created@duck.com"), true);
  assert.deepEqual(view.calls.filter(r => r.action === "snapshot").at(-1).knownAliases, { count: 2, first: "alias-a" });
  assert.equal(view.calls.filter(r => r.action === "messages").at(-1).aliasId, "alias-b");
  view.api.close();
});

test("收件已提交但任务状态仍在读取时，按钮保持忙碌并防止再次提交", async () => {
  let release;
  const view = fixture({
    handle: {
      receive: () => ({jobId: "just-started"}),
      snapshot: async ({ summaryOnly }) => {
        if (summaryOnly && !release) await new Promise(done => { release = done; });
        const data = structuredClone(view.store);
        if (summaryOnly) delete data.aliases;
        return data;
      },
    },
  });
  await view.openInbox();
  const pending = view.click("receive");
  await tick();
  assert.match(view.body(), /收取中/);
  const again = view.click("receive");
  release();
  await Promise.all([pending, again]);
  assert.equal(view.calls.filter(v => v.action === "receive").length, 1);
  assert.doesNotMatch(view.body(), /收取中/);
  view.api.close();
});

test("手动收取按主邮箱防重、可停止，不随地址切换自动发起", async () => {
  let finish;
  const view = fixture({
    handle: {
      receive: () =>
        new Promise(resolve => {
          finish = resolve;
        }),
      cancel: () => ({}),
    },
  });
  await view.openInbox();
  const receive = view.click("receive");
  await view.click("alias:1");
  await view.click("receive");
  assert.deepEqual(
    view.calls.filter(v => v.action === "receive"),
    [{ action: "receive", aliasId: "alias-a", requestId: "test-request-id" }]
  );
  const job = { id: "job", kind: "RECEIVE", accountId: account.id, state: "RUNNING" };
  view.store.jobs = [job];
  finish({ jobId: job.id });
  await receive;
  assert.match(view.body(), /正在检查/);
  await view.click("stopReceive");
  assert.deepEqual(
    view.calls.find(r => r.action === "cancel"),
    { action: "cancel", jobId: job.id }
  );
  Object.assign(job, { state: "SUCCEEDED", counts: { "alias-a": 3, "alias-b": 2 }, unmatched: 1 });
  view.notify(job.state);
  await tick();
  assert.match(view.body(), /此地址新增 2 封，另有 3 封/);
  assert.match(view.body(), /1 封邮件缺少明确收件人/);
  view.api.close();
});

test("等待由事件更新，倒计时不查后台，切换地址不改目标，收到后保留筛选", async () => {
  const view = fixture({ handle: {
    waitForMail({ aliasId, requestId, startedAt }) {
      const job = { id: "wait-" + requestId, kind: "RECEIVE", accountId: account.id, aliasId,
        state: "RUNNING", wait: { deadline: startedAt + 60000, mode: "PUSH", matched: 0 } };
      view.store.jobs = [job];
      return { jobId: job.id };
    },
  } });
  await view.openInbox();
  assert.match(view.body(), /等待新邮件.*收取新邮件/s);
  await view.click("waitForMail");
  const job = view.store.jobs[0];
  assert.equal(job.aliasId, "alias-a");
  assert.match(view.body(), /停止等待.*已开启推送/s);
  assert.match(view.body(), /POP3/);
  const calls = view.calls.length;
  assert.equal(view.el("mailCountdown").textContent, "01:00");
  view.advance(18000);
  await tick();
  assert.equal(view.el("mailCountdown").textContent, "00:42");
  assert.equal(view.calls.length, calls);
  await view.click("alias:1");
  assert.match(view.body(), /其他地址/);
  await view.click("waitForMail");
  await view.click("receive");
  assert.equal(view.calls.filter(v => ["waitForMail","receive"].includes(v.action)).length, 1);
  await view.click("alias:0");
  job.wait.mode = "POLL";
  view.notify("RUNNING","RECEIVE");
  await tick();
  assert.match(view.body(), /每 5 秒检查/);
  assert.equal(view.el("mailCountdown").textContent, "00:42");
  view.input("mailGptOnly", true);
  view.input("mailQuery", "只查看匹配内容");
  job.wait.matched = 1;
  job.state = "SUCCEEDED";
  view.notify(job.state,job.kind);
  await tick();
  assert.match(view.body(), /收到 1 封新邮件.*筛选/s);
  assert.doesNotMatch(view.body(), /停止等待/);
  const last = view.calls.filter(c => c.action === "messages").at(-1);
  assert.equal(last.gptOnly, true);
  assert.equal(last.query, "只查看匹配内容");
  assert.ok(!view.calls.some(c => ["detail","jobDetail"].includes(c.action)));
  assert.equal(view.timers.size, 0);
  await view.click("dismiss");
  assert.doesNotMatch(view.body(), /收到 1 封新邮件/);
  view.api.close();
});

test("等待提交期间可停止，按原编号取消，关闭面板释放定时器", async () => {
  let finish;
  const view = fixture({ handle: {
    waitForMail: () => new Promise(resolve => { finish = resolve; }),
    cancel: () => ({ stopping: true }),
  } });
  await view.openInbox();
  const start = view.click("waitForMail");
  assert.match(view.body(), /正在连接并检查/);
  await view.click("stopReceive");
  const id = "wait-test-request-id";
  assert.deepEqual(view.calls.find(c => c.action === "cancel"), { action:"cancel", jobId:id });
  view.store.jobs = [{ id, state:"CANCELLED", aliasId:"alias-a", kind:"RECEIVE", accountId:account.id, wait:{} }];
  finish({jobId:id});
  await start;
  assert.match(view.body(), /已停止等待/);
  assert.equal(view.calls.filter(c => c.action === "cancel").length,1);
  view.api.close();
  assert.equal(view.timers.size,0);
});

test("已有等待重新打开时恢复截止时间，超时不续期，打码不暴露地址", async () => {
  const job = { id:"wait-1", state:"RUNNING", accountId:account.id, kind:"RECEIVE", aliasId:"alias-a",
    wait: { mode:"PUSH", deadline:Date.now()+15500 } };
  const view = fixture({ data:{jobs:[job]} });
  await view.openInbox({privacy:true});
  assert.doesNotMatch(view.body(),/first@example/);
  assert.match(view.el("mailCountdown").textContent,/00:1[56]/);
  view.advance(17000);
  assert.equal(view.el("mailCountdown").textContent,"00:00");
  job.state="TIMED_OUT";
  view.notify(job.state,job.kind);
  await tick();
  assert.match(view.body(),/已等满 60 秒/);
  assert.ok(!view.calls.some(c=>["receive","waitForMail"].includes(c.action)));
  assert.equal(view.timers.size,0);
  view.api.close();
});

test("只读状态允许查看本地历史，拒绝收件和启用操作", async () => {
  const view = fixture({ data: { readOnly: true }, handle: { detail: () => ({ body: "测试正文" }) } });
  await view.openInbox();
  assert.match(view.body(), /当前窗口只读/);
  await view.click("receive");
  await view.click("waitForMail");
  await view.click("enableAlias");
  await view.click("read:0");
  assert.match(view.body(), /测试正文/);
  assert.deepEqual(
    view.calls.map(v => v.action),
    ["snapshot", "unreadCounts", "messages", "detail"]
  );
  view.api.close();
});

const pageAddresses = n => Array.from({ length: n }, (_, i) => ({
  ...aliases[0], id: "p" + i, email: "address" + i + "@example.test",
}));
const history = (view, action) => view.calls.filter(r => r.action === action);

test("754 个地址连续前进 15 页立即返回，页码逐次变化，未读、摘要和回执只查首尾", async () => {
  const view = fixture({ data: { aliases: pageAddresses(754) } });
  await view.openInbox();
  view.store.jobs = [{ kind: "RECEIVE", state: "SUCCEEDED", id: "recent", accountId: "owner", counts: { p0: 1 } }];
  await view.api.refresh();
  await tick();
  view.calls.length = 0;
  for (const step of [1, -1]) {
    for (let i = 1; i <= 15; ++i) {
      const page = step > 0 ? i : 15 - i;
      await view.click("aliasPage:" + page);
      assert.ok(view.body().includes("address" + page * 50 + "@example.test"));
      assert.equal(view.body().match(/class="alias-row/g).length, page === 15 ? 4 : 50);
      if (page === 15) await view.click("aliasPage:16");
    }
  }
  await view.click("aliasPage:-1");
  assert.equal(history(view, "messages").length, 1);
  await view.flushSearch();
  await tick();
  for (const op of ["messages", "jobDetail", "unreadCounts"]) {
    assert.deepEqual(history(view, op).map(r => r.aliasId ?? r.aliasIds[0]), ["p50", "p0"]);
  }
  assert.equal(view.calls.length, 6);
  view.api.close();
  assert.equal(view.timers.size, 0);
});

test("跨页后手动选择优先于自动首行，空白旧页和迟到错误都不能覆盖最终地址", async () => {
  for (const idx of [0, 2]) {
    let finish, failOld;
    const view = fixture({ data: { aliases: pageAddresses(754) }, handle: {
      messages: ({ aliasId: id }) => id === "p50" ? new Promise((_, reject) => { failOld = reject; })
        : { total: 1, items: [{ ...message, subject: "mail-" + id }] },
      unreadCounts: ({ aliasIds: ids }) => ids[0] === "p50" ? new Promise(resolve => { finish = resolve; }) : { [ids[0]]: 7 },
    } });
    await view.openInbox();
    const old = view.click("aliasPage:1");
    await view.click("aliasPage:2");
    await view.click("aliasPage:3");
    await view.click("aliasPage:2");
    await view.click("alias:" + idx);
    await view.flushSearch();
    failOld(Error("过期响应"));
    finish({ p50: 99 });
    await old;
    await tick();
    assert.ok(view.letters().includes("mail-p" + (100 + idx)));
    assert.deepEqual(history(view, "messages").map(r => r.aliasId),["p0", "p50", "p" + (100 + idx)]);
    assert.doesNotMatch(view.el("mailTip").html + view.letters(), /过期响应/);
    assert.doesNotMatch(view.el("mailBadge0").html, /99/);
    view.api.close();
  }
});

test("连续翻页后立即切换、打码、搜索或清除筛选，计时器不得恢复旧页", async () => {
  for (const action of ["masters", "mask", "search", "clearFilters", "close"]) {
    const view = fixture({ data: { aliases: pageAddresses(154) } });
    await view.openInbox();
    await view.click("aliasPage:1");
    await view.click("aliasPage:2");
    if (action === "close") view.api.close();
    else if (action === "mask") view.api.context({ privacy: true });
    else if (action === "search") view.input("aliasQuery", "address7@");
    else await view.click(action);
    if (action === "search") {
      // 模拟地址搜索先于另一次反向点击开始，搜索先到期。
      await view.click("aliasPage:3");
    }
    await tick();
    const before = history(view, "messages").length;
    await view.flushSearch();
    await tick();
    if (action === "search") assert.equal(history(view, "messages").at(-1).aliasId, "p7");
    else assert.equal(history(view, "messages").length, before);
    if (action === "clearFilters") assert.equal(history(view, "messages").at(-1).aliasId, "p0");
    view.api.close();
  }
});

test("慢读取持续积压时每类最多两个在途，只保留最新页，结束后不再回到旧页", async () => {
  const pending = [];
  const view = fixture({ data: { aliases: pageAddresses(351) }, handle: {
    messages: ({ aliasId }) => aliasId === "p0" ? { total: 0, items: [] } : new Promise(resolve => pending.push(
      () => resolve({ total: 1, items: [{ ...message, subject: aliasId }] }))),
  } });
  await view.openInbox();
  const first = view.click("aliasPage:1");
  await view.flushSearch();
  const second = view.click("aliasPage:2");
  await view.flushSearch();
  for (const i of [3, 4, 5, 6]) {
    await view.click("aliasPage:" + i);
    await view.flushSearch();
  }
  assert.equal(pending.length, 2);
  pending[1]();
  await tick();
  assert.deepEqual(history(view, "messages").map(r => r.aliasId),["p0", "p50", "p100", "p300"]);
  pending[2]();
  pending[0]();
  await Promise.all([first, second]);
  assert.match(view.letters(), /p300/);
  view.api.close();
});

test("窄窗口先选地址，折叠侧栏回到双栏，长列表只挂载当前页", async () => {
  const many = Array.from({ length: 110 }, (_, i) => ({
    ...aliases[0],
    id: "a" + i,
    email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  view.root.clientWidth = 664;
  await view.openInbox();
  assert.equal(view.calls.length, 2);
  assert.equal(view.body().match(/class="alias-row/g).length, 50);
  await view.click("aliasPage:1");
  await view.click("alias:0");
  assert.equal(view.calls.at(-1).aliasId, "a50");
  assert.match(view.body(), /地址列表/);
  view.root.clientWidth = 824;
  view.root.resize();
  assert.match(view.body(), /aliasList/);
  assert.match(view.body(), /alias50@example\.test/);
  view.api.close();
});

test("窄窗口从邮件返回同页地址恢复滚动，翻页后从顶部开始", async () => {
  const many = Array.from({ length: 150 }, (_, i) => ({
    ...aliases[0], id: "a" + i, email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  view.root.clientWidth = 664;
  await view.openInbox();
  await view.click("aliasPage:1");
  view.el("aliasList").scrollTop = 1030;
  await view.click("alias:32");
  assert.equal(view.calls.at(-1).aliasId, "a82");
  await view.click("aliases");
  assert.equal(view.el("aliasList").scrollTop, 1030);
  await view.click("aliasPage:2");
  assert.equal(view.el("aliasList").scrollTop, 0);
  view.api.close();
});

test("双栏重复点击当前地址保留勾选、查询和滚动，独立刷新仍会查库", async () => {
  const view = fixture();
  await view.openInbox();
  view.input("mailQuery", "报价");
  view.input("mailGptOnly", true);
  await view.flushSearch();
  view.el("mailPickAll").checked = true;
  view.change("mailPickAll");
  view.el("letters").scrollTop = 638;
  view.calls.length = 0;
  await view.click("alias:0");
  assert.equal(view.calls.length, 0);
  assert.equal(view.el("letters").scrollTop, 638);
  assert.match(view.el("mailSelection").html, /已选 1 封/);
  await view.api.refresh();
  assert.equal(view.calls.at(-1).query, "报价");
  assert.equal(view.calls.at(-1).gptOnly, true);
  view.api.close();
});

test("地址联想只提交最后一个词，关闭和打码丢弃未执行的搜索", async () => {
  const view = fixture();
  await view.openInbox();
  view.calls.length = 0;
  for (const term of ["se", "sec", "second@"]) view.input("aliasQuery", term);
  assert.equal(view.calls.length, 0);
  await view.flushSearch();
  assert.deepEqual(view.calls.map(r => r.action), ["unreadCounts", "messages"]);
  assert.equal(view.calls.at(-1).aliasId, "alias-b");
  view.input("aliasQuery", "first@");
  view.api.context({ privacy: true });
  await view.flushSearch();
  assert.doesNotMatch(view.body(), /first@|second@/);
  view.api.context({ privacy: false });
  view.input("aliasQuery", "first@");
  view.api.close();
  assert.equal(view.timers.size, 0);
});

test("切换时上一请求尚未结束，合并中间选择且最终地址不被旧请求阻塞或覆盖", async () => {
  let finish;
  const rows = Array.from({ length: 8 }, (_, i) => ({
    ...aliases[0], id: "a" + i, email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: rows }, handle: {
    messages: ({ aliasId }) => aliasId === "a1" ? new Promise(done => { finish = done; })
      : { total: 1, items: [{ ...message, subject: "目标 " + aliasId }] },
  } });
  await view.openInbox();
  view.calls.length = 0;
  const first = view.click("alias:1");
  for (let i = 2; i < 8; i++) await view.click("alias:" + i);
  await view.flushSearch();
  assert.match(view.letters(), /目标 a7/);
  finish({ total: 0, items: [] });
  await first;
  assert.deepEqual(view.calls.map(r => r.aliasId), ["a1", "a7"]);
  assert.match(view.letters(), /目标 a7/);
  view.api.close();
});

test("详情返回保留滚动并复查，未变的同页邮件只绘制一次，变更仍可见", async () => {
  let subject = "原主题";
  const view = fixture({ handle: {
    detail: () => ({ body: "邮件" }),
    messages: () => ({ total: 1, items: [{ ...message, readAt: 1, subject }] }),
  } });
  await view.openInbox();
  view.el("letters").scrollTop = 320;
  await view.click("read:0");
  await view.click("backInbox");
  await tick();
  assert.equal(view.el("letters").writes, 1);
  assert.equal(view.el("letters").scrollTop, 320);
  assert.equal(view.calls.at(-1).action, "messages");
  await view.click("read:0");
  subject = "更新主题";
  await view.click("backInbox");
  await tick();
  assert.match(view.letters(), /更新主题/);
  view.api.close();
});

test("无关收件通知不重查当前页，任务摘要变化仍更新，合并通知覆盖所有相关主邮箱", async () => {
  const view = fixture();
  await view.openInbox();
  await view.click("jobs");
  const writes = view.el("mailDialog").writes;
  const emit = accountId => view.listeners.forEach(fn => fn({ payload: {
    accountId, state: "SUCCEEDED", kind: "RECEIVE", jobId: "other-job",
  } }));
  view.calls.length = 0;
  emit("other");
  await tick();
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot"]);
  assert.equal(view.el("mailDialog").writes, writes);
  view.store.jobs = [{ id: "other-job", accountId: "other", kind: "RECEIVE", state: "SUCCEEDED", summary: "收件完成" }];
  view.calls.length = 0;
  emit("other");
  emit(account.id);
  await tick();
  assert.match(view.el("mailDialog").html, /收件完成/);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "unreadCounts", "messages"]);
  view.api.close();
});

test("等待用户输完查询时，任务进度和其它主邮箱收件不能提前提交查询", async () => {
  const view = fixture();
  await view.openInbox();
  view.calls.length = 0;
  view.input("mailQuery", "设计");
  view.notify("RUNNING", "RECEIVE");
  await tick();
  view.listeners.forEach(fn => fn({ payload: { accountId: "other", kind: "RECEIVE", state: "SUCCEEDED" } }));
  await tick();
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "snapshot"]);
  view.input("mailQuery", "设计评审");
  await view.flushSearch();
  assert.deepEqual(view.calls.filter(r => r.action === "messages").map(r => r.query), ["设计评审"]);
  view.api.close();
});

test("同页其他主邮箱有新信只更新角标，不查询当前地址，手动刷新不受范围限制", async () => {
  const view = fixture({ data: {
    accounts: [account, { ...account, id: "other", email: "other@example.test" }],
    aliases: [aliases[0], { ...aliases[1], accountId: "other", unread: 0 }],
  } });
  await view.openInbox();
  view.calls.length = 0;
  view.store.aliases[1].unread = 7;
  const emit = () => view.listeners.forEach(fn => fn({ payload: {
    accountId: "other", kind: "RECEIVE", state: "SUCCEEDED",
  } }));
  emit();
  await tick();
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "unreadCounts"]);
  assert.match(view.el("mailBadge1").html, />7</);
  view.calls.length = 0;
  emit();
  await view.api.refresh();
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "unreadCounts", "messages"]);
  view.api.close();
});

test("任务通知合并读取摘要，手动刷新保留完整范围，跨页搜索读取对应未读数", async () => {
  const many = Array.from({ length: 10000 }, (_, i) => ({
    ...aliases[0], id: "a" + i, email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  await view.openInbox();
  view.calls.length = 0;
  for (let i = 0; i < 12; i++) view.notify("RUNNING", "RECEIVE");
  await tick();
  assert.deepEqual(view.calls, [{ action: "snapshot", summaryOnly: true, knownAliases: { count: 10000, first: "a0" } }]);
  view.input("aliasQuery", "Alias9999@");
  await view.flushSearch();
  assert.match(view.body(), /alias9999@example\.test/);
  assert.deepEqual(view.calls.find(r => r.action === "unreadCounts").aliasIds, ["a9999"]);
  view.calls.length = 0;
  view.notify("RUNNING", "RECEIVE");
  await view.api.refresh();
  assert.deepEqual(view.calls.filter(r => r.action === "snapshot"), [{ action: "snapshot" }]);
  assert.equal(view.calls.at(-1).aliasId, "a9999");
  view.api.close();
});

test("同一时间只发起一次快照，期间的变化合并到下一次刷新", async () => {
  let release, started = 0;
  const view = fixture({
    handle: {
      snapshot: async ({ summaryOnly }) => {
        if (++started === 2) await new Promise(done => { release = done; });
        const copy = structuredClone(view.store);
        if (summaryOnly) delete copy.aliases;
        return copy;
      },
    },
  });
  await view.openInbox();
  view.notify("RUNNING", "RECEIVE");
  await tick();
  const updates = Array.from({ length: 8 }, () => view.api.refresh());
  await tick();
  assert.equal(started, 2);
  release();
  await Promise.all(updates);
  assert.equal(started, 3);
  view.api.close();
});

test("任务列表只显示摘要，迟到的任务详情不会重开已关闭的弹窗", async () => {
  let finish;
  const job = { id: "task", accountId: account.id, state: "SUCCEEDED", kind: "RECEIVE", createdAt: 1 };
  const view = fixture({
    data: { jobs: [job] },
    handle: { jobDetail: () => new Promise(done => { finish = done; }) },
  });
  await view.api.open();
  await view.click("jobs");
  assert.equal(view.calls.some(r => r.action === "jobDetail"), false);
  const pending = view.click("job:task");
  assert.deepEqual(view.calls.at(-1), { action: "jobDetail", jobId: "task" });
  await view.click("close");
  finish({ items: [], counts: { "alias-a": 5 } });
  await pending;
  assert.equal(view.el("mailDialog").open, false);
  assert.equal(view.el("mailDialog").html, "");
  view.api.close();
});

test("收件详情只渲染当前页，跨页保留数量、GPT 统计和已移除地址，打码清空详情", async () => {
  const counts = Object.fromEntries(Array.from({ length: 49 }, (_, i) => ["row-" + i, 1]));
  Object.assign(counts, { "alias-a": 23, "alias-b": 57, removed: 17 });
  const job = {
    id: "receipt", accountId: account.id, state: "SUCCEEDED", kind: "RECEIVE", createdAt: 1,
    counts, gptCounts: { "alias-b": 8, removed: 0 },
  };
  const view = fixture({ data: { jobs: [job] } });
  await view.api.open();
  await view.click("jobs");
  await view.click("job:receipt");
  const html = () => view.el("mailDialog").html;
  assert.match(html(), /first@example.test.*23 封/s);
  assert.doesNotMatch(html(), /second@example.test/);
  assert.match(html(), /jobPage:1/);
  await view.click("jobPage:1");
  assert.match(html(), /second@example.test.*57 封.*8 封.*已移除地址.*17 封.*0 封/s);
  assert.doesNotMatch(html(), /first@example.test/);
  await view.click("jobPage:0");
  assert.match(html(), /first@example.test/);
  assert.deepEqual(view.calls.filter(r => r.action === "jobDetail").map(r => r.offset || 0), [0, 50, 0]);
  view.api.context({ privacy: true });
  assert.ok(view.calls.some(r => r.action === "releaseJobDetail" && r.jobId === "receipt"));
  assert.equal(html(), "");
  view.api.close();
});

test("任务翻页期间更新快照仍可显示新页，打码后丢弃迟到的地址统计", async () => {
  let finish;
  const job = { id: "pages", accountId: account.id, state: "SUCCEEDED", kind: "RECEIVE", createdAt: 1 };
  const view = fixture({
    data: { jobs: [job] },
    handle: { jobDetail: r => r.offset ? new Promise(done => { finish = done; }) :
      { totalAddresses: 101, counts: { "alias-a": 1 } } },
  });
  await view.api.open();
  await view.click("jobs");
  await view.click("job:pages");
  const pending = view.click("jobPage:1");
  await view.api.refresh();
  finish({ totalAddresses: 101, counts: { "alias-b": 11 } });
  await pending;
  assert.match(view.el("mailDialog").html, /second@example.test.*11 封/s);
  const late = view.click("jobPage:2");
  view.api.context({ privacy: true });
  finish({ totalAddresses: 101, counts: { "alias-a": 55 } });
  await late;
  assert.equal(view.el("mailDialog").html, "");
  view.api.close();
});

test("任务详情跟进执行进度，结束后其他任务的通知不会重复加载明细", async () => {
  const job = { id: "batch", accountId: account.id, state: "RUNNING", kind: "CREATE_ALIAS", createdAt: 1, items: [] };
  const view = fixture({ data: { jobs: [job] } });
  await view.api.open();
  await view.click("jobs");
  await view.click("job:batch");
  assert.match(view.el("mailDialog").html, /停止/);
  job.state = "SUCCEEDED";
  job.items = [{ state: "SUCCEEDED", email: "finished@duck.com", ordinal: 1 }];
  view.notify("SUCCEEDED", "CREATE_ALIAS");
  await tick();
  assert.match(view.el("mailDialog").html, /finished@duck.com/);
  const details = () => view.calls.filter(r => r.action === "jobDetail").length;
  assert.equal(details(), 2);
  view.notify("RUNNING", "RECEIVE");
  await tick();
  assert.equal(details(), 2);
  await view.click("close");
  await view.click("job:batch");
  assert.equal(details(), 3);
  view.api.close();
});

test("收件任务翻页时可以直接关闭，迟到结果不能重新打开详情", async () => {
  let finish;
  const job = { id: "waiting", accountId: account.id, state: "SUCCEEDED", kind: "RECEIVE", createdAt: 1 };
  const view = fixture({
    data: { jobs: [job] },
    handle: { jobDetail: r => r.offset ? new Promise(done => { finish = done; }) :
      { totalAddresses: 60, counts: { "alias-a": 1 } } },
  });
  await view.api.open();
  await view.click("jobs");
  await view.click("job:waiting");
  const page = view.click("jobPage:1");
  await view.click("close");
  assert.equal(view.el("mailDialog").open, false);
  finish({ totalAddresses: 60, counts: { "alias-b": 44 } });
  await page;
  assert.equal(view.el("mailDialog").html, "");
  view.api.close();
});

test("导入期间切换打码，提交完成后仍更新本地地址，保持打码且不重开窗口", async () => {
  let finish;
  const view = fixture({
    data: { aliases: structuredClone(aliases) },
    handle: {
      importPreview: () => ({previewId:"large",rowCount:2000,added:2000,rows:[]}),
      importApply: () => new Promise(done => { finish = done; }),
    },
  });
  await view.api.open();
  await view.click("import");
  await view.click("preview");
  view.el("mailConfirm").checked = true;
  const pending = view.click("applyPreview");
  view.api.context({privacy:true});
  view.store.aliases.push({...aliases[0],id:"extra",email:"fresh@duck.com"});
  finish({added:2000});
  await pending;
  await tick();
  assert.equal(view.el("mailDialog").open,false);
  assert.doesNotMatch(view.body(),/fresh@duck.com/);
  view.api.context({privacy:false});
  await view.click("inbox");
  assert.match(view.body(),/fresh@duck.com/);
  assert.equal(view.calls.filter(r => r.action==="importApply").length,1);
  view.api.close();
});

test("定时计划使用时分选择框，刷新预览期间保留三张卡片，支持高级表达式", async () => {
  const view = fixture({handle:{schedulePreview: () => ({ times: [1,2,3] })}});
  await view.api.open();
  await view.click("masters");
  await view.click("schedule:owner");
  const html = view.el("mailDialog").html;
  assert.doesNotMatch(html, /type="time"/);
  view.el("mailPlanCount").valueAsNumber = 1;
  assert.match(html, /mailHour.*value="09" selected.*mailMinute.*value="00" selected/s);
  for (const [key, val] of Object.entries({ mailHour:"23",mailMinute:"59",mailZone:"UTC",mailFrequency:"MON" }))
    view.el(key).value = val;
  await view.flushSearch();
  assert.equal(view.calls.at(-1).cron,"0 59 23 * * MON");
  const cards = view.el("mailTimes").html;
  assert.equal(cards.match(/<b>/g).length, 3);
  view.el("mailMinute").value = "01";
  view.change("mailMinute");
  assert.equal(view.el("mailTimes").html,cards);
  assert.equal(view.el("saveSchedule").disabled,true);
  await view.flushSearch();
  assert.equal(view.calls.at(-1).cron,"0 1 23 * * MON");
  view.el("mailFrequency").value = "advanced";
  view.el("mailCron").value = "0 0 8 * * *";
  view.change("mailFrequency");
  await view.flushSearch();
  assert.equal(view.calls.at(-1).cron,"0 0 8 * * *");
  assert.equal(view.el("mailTimeField").hidden,true);
  view.api.close();
});

test("iCloud 拉取与别名创建及收件授权分离，预览需确认且关闭时释放", async () => {
  const cloud = {...account, service:"ICLOUD", imapStatus:"PENDING", serviceStatus:"READY"};
  const view = fixture({
    data:{ accounts:[cloud], aliases:[], capabilities:{icloud:false,sync:true} },
    handle:{
      syncPreview: () => ({previewId:"cloud-preview",added:1,duplicates:0,conflicts:0,invalid:0,
        rows:[{email:"relay@icloud.com",account:cloud.email,kind:"ALIAS",state:"NEW"}]}),
      syncApply: () => ({added:1}),
      importCancel: () => null,
    }
  });
  await view.api.open();
  await view.click("masters");
  assert.match(view.body(),/data-mail="sync:owner"[^>]*>.*?拉取隐私邮箱/);
  for (const apply of [false,true]) {
    await view.click("sync:owner");
    assert.match(view.el("mailDialog").html,/relay@icloud.com/);
    await view.click("applyPreview");
    assert.equal(view.calls.some(c=>c.action==="syncApply"),false);
    if (apply) {
      view.el("mailConfirm").checked=true;
      await view.click("applyPreview");
    } else await view.click("close");
  }
  assert.equal(view.calls.filter(c=>c.action==="syncPreview" && c.accountId===cloud.id).length,2);
  assert.equal(view.calls.filter(c=>c.action==="syncApply" && c.previewId==="cloud-preview").length,1);
  assert.equal(view.calls.filter(c=>c.action==="importCancel" && c.previewId==="cloud-preview").length,1);
  view.api.close();
});

test("iCloud 拉取中可取消，打码后迟到的清单只释放不显示", async () => {
  const cloud = { ...account, service: "ICLOUD", region: "CN" };
  for (const mask of [false, true]) {
    let finish;
    const view = fixture({
      data: { accounts: [cloud], aliases: [], capabilities: { icloud: false, sync: true } },
      handle: {
        syncPreview: () => new Promise(resolve => { finish = resolve; }),
        cancelSync: () => null,
        importCancel: () => null,
      },
    });
    await view.api.open();
    await view.click("masters");
    const pending = view.click("sync:owner");
    const request = view.calls.at(-1);
    assert.match(view.el("mailDialog").html,/正在验证登录状态/);
    const stage = requestId => view.listeners.forEach(fn => fn({payload: {
      accountId: cloud.id, requestId, kind: "ICLOUD_PULL", stage: "READING"
    }}));
    stage("wrong");
    assert.notEqual(view.el("mailCloudStage").textContent,"正在读取地址清单");
    stage(request.requestId);
    assert.equal(view.el("mailCloudStage").textContent,"正在读取地址清单");
    view.advance(3000);
    assert.match(view.el("mailCloudElapsed").textContent,/3 秒/);
    await view.click("sync:owner");
    assert.equal(view.calls.filter(r=>r.action==="syncPreview").length,1);
    if (mask) view.api.context({privacy: true});
    else await view.click("close");
    assert.deepEqual(view.calls.find(c => c.action === "cancelSync"), {
      action: "cancelSync", requestId: request.requestId,
    });
    finish({ previewId: "late", rows: [{email: "late@icloud.com"}] });
    await pending;
    assert.equal(view.el("mailDialog").open, false);
    assert.doesNotMatch(view.body(), /late@icloud.com/);
    assert.ok(view.calls.some(c => c.action === "importCancel" && c.previewId === "late"));
    assert.ok(!view.calls.some(c => c.action === "syncApply"));
    view.api.close();
  }
});

test("无可拉取的地址时显示空态，只读窗口和已停用邮箱不能拉取", async () => {
  for (const mode of ["ready", "disabled", "readOnly"]) {
    const cloud = { ...account, service: "ICLOUD", state: mode === "disabled" ? "DISABLED" : "ACTIVE" };
    const view = fixture({
      data: { accounts: [cloud], aliases: [], readOnly: mode === "readOnly", capabilities: { sync: true } },
      handle: {
        syncPreview: () => ({previewId: "empty", rows: [], added: 0, invalid: 0, conflicts: 0, duplicates: 0}),
        importCancel: () => null,
      },
    });
    await view.api.open();
    await view.click("masters");
    await view.click("sync:owner");
    if (mode === "ready") {
      assert.match(view.el("mailDialog").html, /暂时没有隐私邮箱/);
      assert.doesNotMatch(view.el("mailDialog").html, /applyPreview/);
    } else assert.equal(view.el("mailDialog").open, false);
    view.api.close();
  }
});

test("导入预览按页加载，首个可配置主邮箱来自全部结果，关闭和打码释放预览", async () => {
  const view = fixture({
    handle: {
      importPreview: () => ({ previewId: "p", rowCount: 51, added: 51, firstEmail: "new@example.test", rows: [] }),
      importPage: () => [{ state: "NEW", kind: "ALIAS", email: "last@example.test" }],
      importCancel: () => null,
      importApply: () => {
        view.store.accounts.push({ ...account, id: "added", email: "new@example.test" });
        return { added: 51, firstAccountId: "added" };
      },
    },
  });
  await view.api.open();
  for (const action of ["close", "mask", "applyPreview"]) {
    await view.click("import");
    await view.click("preview");
    if (action === "mask") {
      view.api.context({ privacy: true });
      view.api.context({ privacy: false });
    } else if (action === "close") {
      await view.click(action);
    } else {
      await view.click("previewPage:1");
      assert.deepEqual(view.calls.at(-1), { action: "importPage", previewId: "p", offset: 50, filter: "" });
      assert.match(view.el("mailDialog").html, /last@example.test/);
      view.el("mailConfirm").checked = true;
      await view.click(action);
      assert.match(view.el("mailDialog").html, /new@example.test.*去配置/s);
    }
  }
  assert.equal(view.calls.filter(r => r.action === "importCancel" && r.previewId === "p").length, 2);
  view.api.close();
});

test("先预览后导入，有冲突时显示双方归属，必须勾选后提交本次预览", async () => {
  const view = fixture({
    data: { accounts: [], aliases: [] },
    handle: {
      importPreview: () => ({
        added: 1,
        duplicates: 0,
        invalid: 0,
        conflicts: 1,
        previewId: "preview",
        rows: [
          {
            email: "alias@example.test",
            state: "CONFLICT",
            account: "old@example.test",
            localAccount: "local@example.test",
          },
        ],
      }),
      importApply: () => ({ added: 1, conflicts: 1 }),
    },
  });
  await view.api.open();
  assert.match(view.body(), /添加第一个主邮箱/);
  await view.click("import");
  await view.click("preview");
  assert.match(view.el("mailDialog").html, /local@example\.test.*old@example\.test/);
  await view.click("applyPreview");
  assert.equal(view.calls.filter(r => r.action === "importApply").length, 0);
  view.el("mailConfirm").checked = true;
  await view.click("applyPreview");
  assert.deepEqual(
    view.calls.find(r => r.action === "importApply"),
    { action: "importApply", previewId: "preview", requestId: "test-request-id" }
  );
  view.api.close();
});

test("已经导入的批次直接给出结果，不显示确认提交", async () => {
  const view = fixture({
    handle: { importPreview: () => ({ alreadyImported: true, firstAccountId: "owner", added: 4, duplicates: 1, rows: [] }) },
  });
  await view.api.open();
  await view.click("masters");
  await view.click("import");
  await view.click("preview");
  assert.match(view.el("mailDialog").html, /此资料包已导入/);
  assert.doesNotMatch(view.el("mailDialog").html, /applyPreview|确认导入|去配置/);
  assert.equal(
    view.calls.some(r => r.action === "importApply"),
    false
  );
  view.api.close();
});

const providers = [
  ["DUCK", "demo@qq.com", "demo@qq.com", "QQ 邮箱 IMAP 授权码"],
  ["ICLOUD", "main@example.test", "receipt@icloud.com", "App 专用密码"],
  ["NETEASE163", "demo@163.com", "demo@163.com", "客户端授权码"],
];
for (const [service, email, imapLogin, prompt] of providers) {
  test(service + " 添加可独立选择验证或稍后配置，切换服务商清除凭据", async () => {
    for (const later of [true, false]) {
      const view = fixture({
        data: { accounts: [], aliases: [] },
        handle: {
          addAccount(request) {
            view.store.accounts = [{ ...account, email, service, imapLogin, imapStatus: later ? "PENDING" : "READY" }];
            view.store.aliases = [{ ...aliases[0], email: imapLogin, id: account.id, service }];
            return { id: account.id, initializedAt: later ? 0 : 1000 };
          },
        },
      });
      await view.api.open();
      await view.click("newMain");
      assert.match(view.el("mailDialog").html, /稍后配置[\s\S]*验证并添加/);
      view.provider(service === "DUCK" ? "ICLOUD" : "DUCK");
      const old = view.el("mailSecret");
      old.value = "previous-test";
      view.provider(service);
      assert.equal(old.value, "");
      assert.equal(view.el("mailSecret").value, "");
      assert.ok(view.el("mailSettings").html.includes(prompt));
      view.el("mailEmail").value = email;
      if (service !== "NETEASE163") view.el("mailLogin").value = imapLogin;
      const input = view.el("mailSecret");
      input.value = "test-credential";
      await view.click(later ? "addLater" : "saveMain");
      assert.equal(input.value, "");
      const expected = { action: "addAccount", mode: later ? "later" : "verify", service, email, imapLogin,
        label: "", folder: "INBOX", ...(later ? {} : { requestId: "test-request-id", secret: "test-credential" }) };
      assert.deepEqual(view.calls.filter(c => c.action !== "snapshot"), [expected]);
      assert.doesNotMatch(view.el("mailDialog").html + view.body(), /test-credential|previous-test/);
      assert.match(view.body(), later ? /待配置[\s\S]+配置授权/ : /连接正常[\s\S]+更新授权/);
      assert.equal(view.body().match(/data-mail="directAuth:owner"/g)?.length, 1);
      if (later) {
        await view.click("of:owner");
        await view.click("waitForMail");
        await view.click("receive");
        assert.ok(!view.calls.some(c => c.action === "receive" || c.action === "waitForMail"));
      }
      view.api.close();
    }
  });

  test(service + " 复测不提交新码，换码独立生效，保留草稿并使用新版本保存资料", async () => {
    const master = { ...account, email, imapLogin, service };
    const view = fixture({
      data: { accounts: [master], aliases: [{ ...aliases[0], id: master.id, service, email: imapLogin }] },
      handle: {
        authorize: request => {
          if (request.secret === "bad-test") throw Error("验证失败");
          return { revision: ++master.revision, message: "保留进度" };
        },
        saveAccount: () => ({ id: master.id }),
      },
    });
    await view.api.open();
    await view.click("manage:owner");
    const html = view.el("mailDialog").html;
    assert.match(html, /管理主邮箱[\s\S]*高级收件设置[\s\S]*测试连接[\s\S]*更新授权/);
    view.el("mailLabel").value = "未保存资料";
    view.el("mailAdvanced").open = true;
    await view.click("testImap");
    assert.deepEqual(view.calls.find(r => r.action === "authorize"),
      { action: "authorize", channel: "IMAP", accountId: "owner", revision: 3, operation: "test" });
    assert.equal(view.el("mailLabel").value, "未保存资料");
    await view.click("imap");
    assert.ok(view.el("mailDialog").html.includes(imapLogin));
    await view.click("verify");
    assert.equal(view.calls.filter(r => r.action === "authorize").length, 1);
    view.el("mailSecret").value = "bad-test";
    await view.click("verify");
    assert.equal(view.el("mailSecret").value, "");
    assert.match(view.el("mailError").html, /验证失败/);
    view.el("mailSecret").value = "replacement-test";
    await view.click("verify");
    assert.equal(view.el("mailLabel").value, "未保存资料");
    assert.ok(view.el("mailAdvanced").open);
    assert.match(view.el("mailError").html, /已生效/);
    assert.deepEqual(view.calls.filter(c => c.action === "authorize").at(-1), {
      action: "authorize", channel: "IMAP", accountId: "owner", operation: "update", revision: 4, secret: "replacement-test",
    });
    assert.equal(master.revision, 5);
    await view.click("close");
    assert.ok(!view.calls.some(c => c.action === "saveAccount"));
    assert.doesNotMatch(view.body(), /未保存资料|replacement-test/);
    await view.click("manage:owner");
    view.el("mailLabel").value = "保留名称";
    await view.click("imap");
    view.el("mailSecret").value = "new-test";
    await view.click("verify");
    await view.click("saveMain");
    const save = view.calls.find(r => r.action === "saveAccount");
    assert.equal(save.revision, 6);
    assert.equal(save.label, "保留名称");
    assert.ok(!("secret" in save));
    assert.ok(view.calls.every(r => ["snapshot", "saveAccount", "authorize"].includes(r.action)));
    view.api.close();
  });
}

test("未保存的收件设置禁止测试或换码，授权时遭遇外部修改不能覆盖草稿", async () => {
  const master = { ...account };
  const view = fixture({ data: { accounts: [master] }, handle: { authorize() {
    master.revision += 2;
    master.label = "另一个窗口";
    return { revision: master.revision - 1 };
  } } });
  await view.api.open();
  await view.click("manage:owner");
  view.el("mailFolder").value = "Work";
  await view.click("testImap");
  assert.match(view.el("mailError").html, /先保存或撤销/);
  await view.click("imap");
  assert.ok(!view.calls.some(r => r.action === "authorize"));
  view.el("mailFolder").value = "INBOX";
  view.el("mailLabel").value = "草稿";
  await view.click("imap");
  view.el("mailSecret").value = "fixture";
  await view.click("verify");
  assert.equal(view.el("mailLabel").value, "草稿");
  assert.match(view.el("mailError").html, /资料已变化/);
  await view.click("saveMain");
  assert.ok(!view.calls.some(r => r.action === "saveAccount"));
  view.api.close();
});

test("验证进入保存阶段后不再请求取消，成功后刷新正确卡片", async () => {
  let finish;
  const view = fixture({ handle: { addAccount: () => new Promise(resolve => { finish = resolve; }) } });
  await view.api.open();
  await view.click("newMain");
  view.el("mailEmail").value = "new@qq.com";
  view.el("mailSecret").value = "fixture";
  const adding = view.click("saveMain");
  for (const fn of view.listeners) fn({ payload: { kind: "VERIFY_ACCOUNT", jobId: "verifyAccount:test-request-id", stage: "SAVE" } });
  await view.click("close");
  assert.ok(!view.calls.some(r => r.action === "cancel"));
  view.store.accounts.push({ ...account, id: "new", email: "new@qq.com" });
  finish({ id: "new", initializedAt: 1000 });
  await adding;
  assert.match(view.el("mailDialog").html, /已添加主邮箱/);
  view.api.close();
});

test("确认起点期间关闭并进入别的窗口，晚到的结果不会自动重开或重设起点", async () => {
  const master = { ...account, cursorState: "RANGE_CHANGED" };
  let finish;
  const view = fixture({
    data: { accounts: [master] },
    handle: { authorize: () => new Promise(resolve => { finish = resolve; }) },
  });
  await view.api.open();
  const check = view.click("directAuth:owner");
  assert.match(view.el("mailDialog").html, /核对收件起点/);
  await view.click("close");
  await view.click("newMain");
  finish({ revision: ++master.revision, needsReset: true, uidValidity: 7, nextUid: 241 });
  await check;
  await tick();
  assert.match(view.el("mailDialog").html, /添加主邮箱/);
  assert.ok(!view.calls.some(c => c.action === "resetCursor"));
  view.api.close();
});

test("验证与收件分离，起点发生变化时每次都需明确确认", async () => {
  let resetCount = 0;
  const view = fixture({
    handle: {
      authorize: () => ({ needsReset: true, uidValidity: 7, nextUid: 241 }),
      resetCursor: () => (++resetCount === 1 ? { needsReset: true, uidValidity: 7, nextUid: 243 } : {}),
    },
  });
  await view.api.open();
  await view.click("masters");
  await view.click("manage:owner");
  await view.click("imap");
  const secret = view.el("mailSecret");
  secret.value = "fixture-only";
  await view.click("verify");
  assert.equal(secret.value, "");
  assert.doesNotMatch(view.el("mailDialog").html, /fixture-only/);
  assert.match(view.el("mailDialog").html, /确认新的收件起点[\s\S]*授权已更新，收件起点待确认/);
  assert.equal(resetCount, 0);
  await view.click("resetCursor");
  assert.match(view.el("mailDialog").html, /UID 243/);
  await view.click("resetCursor");
  assert.deepEqual(
    view.calls.filter(r => r.action === "resetCursor").map(r => r.nextUid),
    [241, 243]
  );
  assert.equal(
    view.calls.some(r => r.action === "receive"),
    false
  );
  view.api.close();
});

test("编辑隐私地址原样提交所属主邮箱和版本号，冲突时保留表单且不重试", async () => {
  const view = fixture({
    handle: {
      saveAlias: () => {
        throw Error("资料已变化，请刷新");
      },
    },
  });
  await view.openInbox();
  await view.click("editAlias");
  view.el("mailLabel").value = "新标签";
  view.el("mailActive").checked = false;
  await view.click("saveAlias");
  assert.deepEqual(
    view.calls.filter(r => r.action === "saveAlias"),
    [
      {
        action: "saveAlias",
        id: "alias-a",
        email: aliases[0].email,
        accountId: "owner",
        revision: 4,
        label: "新标签",
        state: "DISABLED",
      },
    ]
  );
  assert.equal(view.el("mailDialog").open, true);
  assert.match(view.el("mailError").html, /资料已变化/);
  view.api.close();
});

const netease = {
  ...account, id: "n163", service: "NETEASE163", email: "studio@163.com",
  label: "工作室", initializedAt: 1700000000000, serviceStatus: "PENDING",
};
const ownAddress = { ...netease, accountId: netease.id, unread: 1 };

const sameNameCloud = {
  ...account, service: "ICLOUD", id: "apple", email: netease.email, imapLogin: "direct@icloud.com",
};
const cloudDirect = { ...sameNameCloud, accountId: sameNameCloud.id, email: sameNameCloud.imapLogin };

test("跨类型同名主邮箱支持两种添加顺序，稍后配置不把登记地址当 iCloud 登录名", async () => {
  for (const [existing, direct, service] of [
    [netease, ownAddress, "ICLOUD"], [sameNameCloud, cloudDirect, "NETEASE163"],
  ]) {
    const view = fixture({
      data: { accounts: [existing], aliases: [direct] },
      handle: { addAccount: () => ({ id: "new" }) },
    });
    await view.api.open();
    await view.click("newMain");
    view.provider(service);
    view.el("mailEmail").value = " STUDIO@163.COM ";
    await view.click("addLater");
    assert.deepEqual(view.calls.find(r => r.action === "addAccount"), {
      action: "addAccount", mode: "later", email: netease.email, service, label: "",
      folder: "INBOX", imapLogin: service === "ICLOUD" ? "" : netease.email,
    });
    await view.click("newMain");
    view.provider(service);
    view.el("mailEmail").value = netease.email;
    view.el("mailSecret").value = "mock";
    if (service === "ICLOUD") {
      await view.click("saveMain");
      assert.match(view.el("mailError").html, /IMAP 登录/);
      assert.equal(view.calls.filter(r => r.action === "addAccount").length, 1);
      view.el("mailLogin").value = sameNameCloud.imapLogin;
    }
    await view.click("saveMain");
    const verified = view.calls.filter(r => r.action === "addAccount")[1];
    assert.equal(verified?.mode, "verify");
    assert.equal(verified.imapLogin, service === "ICLOUD" ? sameNameCloud.imapLogin : netease.email);
    view.api.close();
  }
});

test("iCloud 验证失败再点稍后配置时保留原始 IMAP 输入，验证默认值不变成手填值", async () => {
  for (const imapLogin of ["", sameNameCloud.imapLogin]) {
    const view = fixture({ data: { accounts: [], aliases: [] }, handle: {
      addAccount({ mode }) {
        if (mode === "verify") throw Error("验证失败");
        return { id: "new" };
      },
    } });
    await view.api.open();
    await view.click("newMain");
    view.provider("ICLOUD");
    view.el("mailEmail").value = netease.email;
    view.el("mailLogin").value = imapLogin;
    view.el("mailSecret").value = "bad-test";
    await view.click("saveMain");
    assert.match(view.el("mailError").html, /验证失败/);
    assert.equal(view.el("mailSecret").value, "");
    assert.equal(view.el("mailLogin").value, imapLogin);
    await view.click("addLater");
    assert.deepEqual(view.calls.filter(r => r.action === "addAccount").map(r => [r.mode, r.imapLogin]),
      [["verify", imapLogin || netease.email], ["later", imapLogin]]);
    view.api.close();
  }
});

test("同名已移除主卡跳转批量管理时定位到对应页，不勾选不可操作的记录", async () => {
  const accounts = Array.from({ length: 50 }, (_, i) => ({ ...account, id: "a" + i, email: "a" + i + "@qq.com" }));
  accounts.push({ ...netease, deletedAt: 10 });
  const view = fixture({ data: { accounts, aliases: [{ ...ownAddress, deletedAt: 10 }] } });
  await view.api.open();
  await view.click("newMain");
  view.provider("NETEASE163");
  view.el("mailEmail").value = netease.email;
  await view.click("addLater");
  assert.match(view.el("mailError").html, /data-mail="bulk:n163"/);
  await view.click("bulk:n163");
  assert.match(view.el("mailDialog").html, /2 \/ 2.*data-mail="restoreMain:50"/s);
  assert.equal(view.el("mailSelectionCount").textContent, "已选 0 个主邮箱");
  await view.click("bulk:remove");
  assert.match(view.el("mailError").html, /请勾选/);
  view.api.close();
});

test("同类型主卡和普通子地址保持判重，已移除同类型引导恢复", async () => {
  for (const [master, alias, expected] of [
    [sameNameCloud, cloudDirect, /iCloud 主邮箱已存在/],
    [{ ...sameNameCloud, deletedAt: 9 }, cloudDirect, /恢复/],
    [account, { ...aliases[0], email: netease.email }, /隐私地址/],
  ]) {
    const view = fixture({ data: { accounts: [master], aliases: [alias] } });
    await view.api.open();
    await view.click("newMain");
    view.provider("ICLOUD");
    view.el("mailEmail").value = " STUDIO@163.COM ";
    view.el("mailLogin").value = "other@icloud.com";
    await view.click("addLater");
    assert.match(view.el("mailError").html, expected);
    assert.ok(!view.calls.some(r => r.action === "addAccount"));
    view.api.close();
  }
});

test("待配置的 iCloud 管理和授权不回填旧登录名，改名不触发验证，填写实际地址后仅验证该主卡", async () => {
  for (const imapLoginState of ["UNSET", "REVIEW"]) {
    const cloud = { ...sameNameCloud, imapLoginState, imapLogin: "", imapStatus: "PENDING",
      previousImapLogin: imapLoginState === "REVIEW" ? netease.email : undefined };
    const direct = { ...cloudDirect, email: "", directIssue: "请核对收件地址。" };
    const view = fixture({
      data: { accounts: [netease, cloud], aliases: [ownAddress, direct] },
      handle: {
        saveAccount({ imapLogin }) {
          if (imapLogin) {
            Object.assign(cloud, { imapLogin, imapLoginState: "NORMAL" });
            Object.assign(direct, { email: imapLogin, directIssue: undefined });
          }
          cloud.revision++;
          return { id: cloud.id };
        },
        authorize: () => ({ revision: ++cloud.revision }),
      },
    });
    await view.api.open();
    await view.click("directAuth:apple");
    assert.match(view.el("mailDialog").html, /管理主邮箱/);
    if (imapLoginState === "REVIEW") assert.match(view.el("mailDialog").html, /原登录名.*studio@163\.com/);
    assert.equal(view.el("mailLogin").value, "");
    await view.click("imap");
    assert.match(view.el("mailError").html, /IMAP 登录/);
    view.el("mailLabel").value = "只改名称";
    await view.click("saveMain");
    assert.equal(view.calls.find(r => r.action === "saveAccount").imapLogin, "");
    await view.click("manage:apple");
    assert.equal(view.el("mailLogin").value, "");
    view.el("mailLogin").value = sameNameCloud.imapLogin;
    await view.click("saveMain");
    assert.ok(!view.calls.some(r => r.action === "authorize"));
    await view.click("directAuth:apple");
    assert.match(view.el("mailDialog").html, /direct@icloud\.com/);
    view.el("mailSecret").value = "fixture";
    await view.click("verify");
    assert.equal(view.calls.find(r => r.action === "authorize").accountId, "apple");
    view.api.close();
  }
});

test("导入去配置只使用提交返回的新增账户 ID，同名卡片在管理和移除时可区分", async () => {
  for (const firstAccountId of ["apple", undefined, "gone"]) {
    const view = fixture({
      data: { accounts: [netease], aliases: [ownAddress] },
      handle: {
        importPreview: () => ({ previewId: "p", added: 1, firstEmail: netease.email, rows: [
          { service: "ICLOUD", kind: "ACCOUNT", state: "NEW", email: netease.email },
        ] }),
        importApply: () => {
          view.store.accounts.push(sameNameCloud);
          view.store.aliases.push(cloudDirect);
          return { added: 1, firstAccountId };
        },
      },
    });
    await view.api.open();
    await view.click("import");
    await view.click("preview");
    assert.match(view.el("mailDialog").html, /iCloud 主邮箱/);
    view.el("mailConfirm").checked = true;
    await view.click("applyPreview");
    if (firstAccountId === "apple") {
      assert.match(view.el("mailDialog").html, /去配置/);
      await view.click("configureImport");
      assert.match(view.el("mailDialog").html, /iCloud 主邮箱/);
      await view.click("bulk:apple");
      assert.match(view.el("mailDialog").html, /网易 163 · studio@163\.com.*iCloud · studio@163\.com/s);
      await view.click("bulk:remove");
      assert.match(view.el("mailDialog").html, /iCloud · studio@163\.com/);
      assert.doesNotMatch(view.el("mailDialog").html, /网易 163/);
    } else {
      assert.doesNotMatch(view.el("mailDialog").html, /去配置/);
    }
    view.api.close();
  }
});

test("同名主邮箱的任务和筛选标签带上类型，隐私打码不泄露登记地址和实际收件地址", async () => {
  const view = fixture({ data: {
    accounts: [netease, sameNameCloud], aliases: [ownAddress, cloudDirect],
    jobs: [netease, sameNameCloud].map(m => ({
      id: "job-" + m.id, accountId: m.id, kind: "CREATE_ALIAS", state: "SUCCEEDED", createdAt: 1234,
    })),
  } });
  await view.api.open();
  await view.click("jobs");
  assert.match(view.el("mailDialog").html, /网易 163 · studio@163\.com.*iCloud · studio@163\.com/s);
  await view.click("close");
  await view.click("of:apple");
  assert.match(view.body(), /iCloud · studio@163\.com/);
  assert.match(view.body(), /direct@icloud\.com/);
  view.api.context({ privacy: true });
  assert.doesNotMatch(view.body() + view.el("mailDialog").html, /studio@163\.com|direct@icloud\.com/);
  view.api.close();
});

function masterFixture(handle = {}) {
  const qq = { ...account, email: "owner@qq.com", serviceStatus: "PENDING" };
  const cloud = { ...account, service: "ICLOUD", id: "cloud", email: "registered@163.com", serviceStatus: "REAUTH" };
  const direct = { ...cloud, email: "direct@icloud.com", accountId: cloud.id };
  const child = { ...direct, id: "child", email: "hidden@icloud.com" };
  return fixture({ data: {
    accounts: [qq, netease, cloud],
    aliases: [...aliases, { ...qq, accountId: qq.id }, ownAddress, direct, child],
    capabilities: { duck: true, icloud: true, sync: true },
  }, handle });
}

test("邮箱管理紧接作废档案库，主卡短按钮保留完整收件范围及辅助说明", async () => {
  const html = readFileSync(join(__dirname, "../ui/index.html"), "utf8");
  const tabs = [...html.matchAll(/class="nav-item[^"]*" data-tab="([^"]+)"/g)].map(m => m[1]);
  assert.equal(tabs[tabs.indexOf("retired") + 1], "mail");
  const view = masterFixture();
  await view.api.open();
  const receive = view.body().match(/<button [^>]*data-mail="receiveAll:cloud"[^>]*>/)[0];
  assert.match(receive, /title="收取本邮箱和关联隐私地址的全部新邮件"/);
  assert.match(receive, /aria-label="收取邮件 · iCloud/);
  assert.match(receive, /aria-description=/);
  assert.match(view.body(), /data-mail="route:cloud"[^>]*>.*转移收件/);
  assert.doesNotMatch(view.body(), /data-mail="route:n163"/);
  view.api.close();
});

function routingFixture(handle = {}) {
  const view = masterFixture(handle);
  view.store.accounts = structuredClone(view.store.accounts);
  view.store.aliases = structuredClone(view.store.aliases);
  view.store.routeVersion = 2;
  view.store.rearchiveTasks = [];
  for (const m of view.store.accounts) m.receiveAccountId = m.id === "n163" ? m.id : "n163";
  return view;
}
const routeTask = { id: 14, sourceId: "cloud", targetId: "n163", state: "RUNNING", checked: 12,
  moved: 7, merged: 2, kept: 4, ambiguous: 1, missing: 2, skipped: 1, createdAt: 1700000000000, updatedAt: 1700000001000, error: "" };
function routePreview({ sourceId, targetId }) {
  return { sourceId, previousId: "n163", targetId, count: 1, previousCount: 4, targetCount: 1, token: "token-" + targetId, blocked: "" };
}

const masterCards = view => view.body().split(/<article class="paper master"[^>]*>/).slice(1);
function routeScenario() {
  let id = 40;
  const view = routingFixture({
    previewReceiveRoute({ sourceId, targetId }) {
      const { accounts, aliases } = view.store;
      const receiver = key => accounts.find(m => m.id === key).receiveAccountId;
      const size = key => aliases.filter(a => (a.id === a.accountId ? a.id : receiver(a.accountId)) === key).length;
      const previousId = receiver(sourceId);
      return { sourceId, targetId, previousId, previousCount: size(previousId), targetCount: size(targetId),
        count: aliases.filter(a => a.accountId === sourceId && a.id !== sourceId).length, token: "signed-" + sourceId };
    },
    applyReceiveRoute({ sourceId, targetId, token }) {
      assert.equal(token, "signed-" + sourceId);
      const task = { ...routeTask, id: ++id, sourceId, targetId, state: "DONE", checked: 0, moved: 0 };
      Object.assign(view.store.accounts.find(a => a.id === sourceId), { routeId: id, receiveAccountId: targetId });
      view.store.routeVersion++;
      view.store.rearchiveTasks.unshift(task);
      return task;
    },
    receiveRouteStatus({ routeId }) {
      return { ...routeTask, id: routeId, targetId: "owner", state: "DONE" };
    },
  });
  return view;
}

test("同名主邮箱按 ID 排序，只移动当前页的一个节点，恢复隐藏位置并追加新邮箱", async () => {
  const removed = { ...account, id: "hidden", createdAt: 2, deletedAt: 100 };
  const accounts = [{ ...netease, createdAt: 1 }, { ...sameNameCloud, createdAt: 3 },
    { ...account, id: "last", createdAt: 4 }, removed];
  const view = fixture({ data: { accounts, aliases: [ownAddress, cloudDirect] } });
  let drag;
  view.appWindow.CardDrag = { attach(list, callbacks) {
    drag = callbacks;
    return { cancel() {}, destroy() { drag = null; } };
  } };
  const writes = [];
  const order = new view.appWindow.CardOrder("mail_master", () => null, (key, value) => writes.push([key, value]));
  await view.api.open({ masterOrder: order });
  const before = view.calls.length;
  assert.deepEqual([...drag.getIds()], [netease.id, sameNameCloud.id, "last"]);
  assert.deepEqual([...order.ids], [netease.id, "hidden", sameNameCloud.id, "last"]);
  const list = view.el("mailMasterList");
  list.children = drag.getIds().map(sortId => ({ dataset: { sortId } }));
  const [first, second, last] = list.children;
  list.moveBefore = (node, target) => {
    assert.equal(node, last);
    assert.equal(target, first);
    list.children = [last, first, second];
  };
  drag.commit("last", netease.id);
  assert.deepEqual([...drag.getIds()], ["last", netease.id, sameNameCloud.id]);
  assert.equal(view.calls.length, before);
  assert.equal(writes.length, 1);
  assert.equal(writes[0][0], "cg_mail_master_order_v1");
  assert.deepEqual(JSON.parse(writes[0][1]).ids, ["last", "hidden", netease.id, sameNameCloud.id]);
  view.api.close();
  assert.equal(drag, null);
  assert.equal(order.items, null);
  removed.deletedAt = 0;
  accounts.push({ ...account, id: "new", createdAt: 5 });
  const saved = new view.appWindow.CardOrder("mail_master", () => writes[0][1], () => assert.fail("打开不应写偏好"));
  await view.api.open({ masterOrder: saved, masterView: "list" });
  assert.deepEqual([...drag.getIds()], ["last", "hidden", netease.id, sameNameCloud.id, "new"]);
  assert.deepEqual(accounts.map(m => m.id), [netease.id, sameNameCloud.id, "last", "hidden", "new"]);
  view.api.close();
});

test("主邮箱搜索覆盖所有页的名称、类型、登记和实际收件地址，清空后返回首页且不触发收件", async () => {
  const qq = Array.from({ length: 51 }, (_, i) => ({
    ...account, id: "q" + i, label: "工作室通知" + i, email: "group" + i + "@qq.com",
  }));
  const view = fixture({ data: {
    accounts: [...qq, netease, { ...sameNameCloud, state: "DISABLED" }, { ...account, id: "gone", deletedAt: 100 }],
    aliases: [ownAddress, cloudDirect],
  } });
  let start = 0, total;
  await view.api.open({ onMasterPage(count, reset) {
    if (reset) start = 0;
    total = count;
    return { start, end: start + 50 };
  } });
  const before = view.calls.length;
  assert.equal(total, 53);
  assert.doesNotMatch(view.body(), /masterPage:|mail-pager/);
  start = 50;
  view.api.renderMasterPage();
  assert.equal(masterCards(view).length, 3);
  view.input("masterQuery", "  通知  ");
  assert.equal(total, 51);
  assert.equal(masterCards(view).length, 50);
  assert.match(view.body(), /group0@qq\.com/);
  start = 50;
  view.api.renderMasterPage();
  assert.equal(masterCards(view).length, 1);
  assert.match(view.body(), /group50@qq\.com/);
  view.input("masterQuery", " STUDIO@163.COM ");
  assert.equal(masterCards(view).length, 2);
  assert.match(view.body(), /网易 163[\s\S]*iCloud/);
  view.input("masterQuery", "direct@iCloud");
  assert.equal(masterCards(view).length, 1);
  assert.match(view.body(), /已停用[\s\S]*iCloud/);
  view.input("masterQuery", "网易");
  assert.equal(masterCards(view).length, 1);
  assert.match(view.body(), /manage:n163/);
  view.input("masterQuery", "owner@example.test");
  assert.equal(total, 0);
  assert.match(view.body(), /没有匹配的主邮箱/);
  assert.doesNotMatch(view.body(), /主邮箱均已移除/);
  await view.click("clearMasterQuery");
  assert.equal(total, 53);
  assert.equal(masterCards(view).length, 50);
  assert.match(view.body(), /group0@qq\.com/);
  assert.equal(view.calls.length, before);
  view.api.close();
});

test("主邮箱搜索保留视图和刷新结果，输入法组词时不筛选，打码后清空搜索", async () => {
  const view = fixture({ data: { accounts: [account, netease], aliases: [ownAddress], readOnly: true } });
  await view.api.open();
  view.root.events.get("input")({ target: { id: "masterQuery", value: "gong" }, isComposing: true });
  assert.equal(masterCards(view).length, 2);
  view.root.events.get("input")({ target: { id: "masterQuery", value: "工作室" }, isComposing: true });
  view.root.events.get("compositionend")({ target: { id: "masterQuery", value: "工作室" } });
  assert.equal(masterCards(view).length, 1);
  view.api.setMasterView("list");
  await view.api.refresh();
  assert.match(view.body(), /data-layout="list"/);
  assert.equal(masterCards(view).length, 1);
  view.api.context({ privacy: true });
  view.input("masterQuery", "studio@");
  assert.match(view.body(), /id="masterQuery"[^>]*disabled/);
  assert.doesNotMatch(view.body(), /工作室|studio@/);
  assert.equal(masterCards(view).length, 2);
  view.api.context({ privacy: false });
  assert.equal(masterCards(view).length, 2);
  view.api.close();
  assert.equal(view.root.events.has("compositionend"), false);
});

test("隐私地址搜索在中文输入法仅发送 compositionend 时应用最终词组", async () => {
  const view = fixture();
  await view.openInbox();
  view.root.events.get("input")({ target: { id: "aliasQuery", value: "kai" }, isComposing: true });
  await view.flushSearch();
  assert.match(view.body(), /second@example\.test/);
  view.root.events.get("compositionend")({ target: { id: "aliasQuery", value: "开发" } });
  await view.flushSearch();
  assert.match(view.body(), /first@example\.test/);
  assert.doesNotMatch(view.body(), /second@example\.test/);
  view.api.close();
});

test("主邮箱保留左侧图标，名称右侧按本机类型显示唯一标签，代收、停用和打码不改变类型", async () => {
  const view = fixture({ data: {
    accounts: [account, netease, { ...sameNameCloud, state: "DISABLED", receiveAccountId: netease.id }],
    aliases: [ownAddress, cloudDirect],
  } });
  const checkHeaders = () => {
    const cards = masterCards(view);
    assert.equal(cards.length, 3);
    for (const [i, [icon, name]] of [["qq", "QQ 邮箱"], ["netease", "网易 163"], ["cloud", "iCloud"]].entries()) {
      const header = cards[i].split('class="line master-actions"')[0];
      assert.ok(header.includes('class="identity ' + icon + ' big'));
      assert.equal(header.match(/class="master-provider /g)?.length, 1);
      assert.ok(header.includes('class="master-provider ' + icon + '">' + name + '</span>'));
      assert.doesNotMatch(header, /tiny-pill/);
    }
    assert.match(cards[2], /已停用/);
  };
  await view.api.open();
  checkHeaders();
  assert.equal(view.body().match(/class="mailid clip">studio@163\.com</g)?.length, 2);
  view.api.setMasterView("list");
  view.api.context({ privacy: true });
  checkHeaders();
  assert.doesNotMatch(view.body(), /studio@163|direct@icloud|本机主邮箱|工作室/);
  view.api.close();
});

test("主邮箱列表和卡片复用同一页，切换不重查，打码时仍可用，隐私页隐藏", async () => {
  const view = routingFixture();
  const visible = [];
  await view.api.open({ onMasterVisible: value => visible.push(value) });
  assert.match(view.body(), /id="mailMasterList" data-layout="grid"/);
  const root = view.el("mailWork"), writes = root.writes, list = view.el("mailMasterList");
  const calls = view.calls.length;
  view.api.setMasterView("list");
  assert.equal(list.dataset.layout, "list");
  view.api.setMasterView("invalid");
  assert.equal(view.el("mailMasterList"), list);
  assert.equal(root.writes, writes);
  assert.equal(view.calls.length, calls);
  view.api.context({ privacy: true });
  assert.match(view.body(), /data-layout="list"/);
  assert.doesNotMatch(view.body(), /owner@qq|registered@|studio@|本机主邮箱/);
  view.api.setMasterView("grid");
  assert.equal(view.el("mailMasterList").dataset.layout, "grid");
  assert.equal(visible.at(-1), true);
  await view.click("inbox");
  assert.equal(visible.at(-1), false);
  await view.click("masters");
  assert.equal(visible.at(-1), true);
  view.api.close();
  assert.equal(visible.at(-1), false);
  await view.api.open({ masterView: "list" });
  assert.match(view.body(), /data-layout="list"/);
  view.api.close();
});

test("从 163 代收行转到 QQ，仅转本组，确认与实际地址绑定，提示留在发起卡", async () => {
  const view = routeScenario();
  await view.api.open();
  await view.click("routeFrom:cloud");
  assert.match(view.el("mailForwardLabel").textContent, /direct@icloud.com/);
  view.confirmForward();
  view.route("owner");
  await tick();
  assert.match(view.el("mailForwardLabel").textContent, /owner@qq.com/);
  assert.equal(view.el("mailForwardConfirmed").checked, false);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  view.confirmForward();
  await view.click("applyRoute");
  const [qq, net, cloud] = masterCards(view);
  assert.match(qq, /<strong>2 个.*routeFrom:cloud/s);
  assert.match(net, /<strong>3 个.*routeFrom:owner.*mailRouteNotice-41.*网易 163 · studio@163.com → QQ · owner@qq.com.*无需整理历史邮件/s);
  assert.doesNotMatch(net, /routeFrom:cloud|刷新进度/);
  assert.match(cloud, /由 owner@qq.com 收取/);
  assert.doesNotMatch(qq + cloud, /route-notice/);
  const timer = () => [...view.timers.values()].find(t => t.ms === 5000);
  const first = timer();
  assert.ok(first);
  view.api.setMasterView("list");
  await view.api.refresh(false, true);
  assert.equal(timer(), first);
  view.store.rearchiveTasks = [];
  await view.api.refresh(false, true);
  await view.click("routeLog:41");
  assert.deepEqual(view.calls.at(-1), { action: "receiveRouteStatus", routeId: 41 });
  assert.match(view.el("mailDialog").html, /任务记录 · 历史整理.*routeStatus:41/s);
  await view.click("close");
  await view.click("dismissRoute:41");
  assert.equal(timer(), undefined);
  await view.api.refresh(false, true);
  assert.doesNotMatch(view.body(), /route-notice/);
  view.api.close();
});

test("两组同时提示互不影响，连续改回同组时忽略旧计时器，刷新与重开不恢复提示", async () => {
  const view = routeScenario();
  await view.api.open();
  const submit = async key => {
    await view.click(key);
    view.confirmForward();
    await view.click("applyRoute");
  };
  await submit("routeFrom:cloud");
  const first = [...view.timers.values()].find(t => t.ms === 5000);
  await submit("routeFrom:owner");
  assert.match(masterCards(view)[1], /mailRouteNotice-41.*mailRouteNotice-42/s);
  await view.click("dismissRoute:42");
  assert.ok(view.el("mailRouteNotice-41"));
  await submit("route:cloud");
  first.fn();
  assert.ok(view.el("mailRouteNotice-43"));
  assert.match(masterCards(view)[2], /mailRouteNotice-43/);
  view.advance(5000);
  await view.api.refresh(false, true);
  assert.doesNotMatch(view.body(), /route-notice/);
  await submit("route:cloud");
  assert.match(view.body(), /mailRouteNotice-44/);
  await view.api.refresh();
  assert.doesNotMatch(view.body(), /route-notice/);
  await submit("route:cloud");
  await view.click("inbox");
  await view.click("masters");
  assert.doesNotMatch(view.body(), /route-notice/);
  await submit("route:cloud");
  view.api.close();
  assert.equal(view.timers.size, 0);
  await view.api.open();
  assert.doesNotMatch(view.body(), /route-notice|刷新进度/);
  view.api.close();
});

test("确认期间定时创建新增了地址或目标 IMAP 已改，重新选目标也不能沿用旧对话框", async () => {
  for (const update of ["add", "imap"]) {
    const view = routeScenario();
    await view.api.open();
    await view.click("routeFrom:cloud");
    view.confirmForward();
    if (update === "add") {
      view.store.aliases.unshift({ ...view.store.aliases.find(a => a.id === "child"), id: "extra", email: "extra@icloud.com" });
    } else {
      view.store.aliases.find(a => a.id === "owner").email = "next@qq.com";
    }
    await view.api.refresh();
    view.route("owner");
    await tick();
    assert.equal(view.el("mailRouteConfirm").disabled, true);
    assert.match(view.el("mailRoutePreview").html, /重新预览/);
    await view.click("applyRoute");
    assert.ok(!view.calls.some(r => r.action === "applyReceiveRoute"));
    await view.click("retryRoute");
    view.route("owner");
    await tick();
    if (update === "add") assert.match(view.el("mailDialog").html, /全部 2 个/);
    else assert.match(view.el("mailForwardLabel").textContent, /next@qq.com/);
    assert.equal(view.el("mailRouteConfirm").disabled, true);
    view.confirmForward();
    assert.equal(view.el("mailRouteConfirm").disabled, false);
    view.api.close();
  }
});

test("同名主邮箱按来源 ID 选择，不能接收的目标展示原因，后台任务期间阻止切换", async () => {
  const view = routeScenario();
  view.store.accounts[2].email = view.store.accounts[1].email;
  view.store.accounts[2].imapStatus = "PENDING";
  await view.api.open();
  await view.click("routeFrom:cloud");
  assert.match(view.el("mailDialog").html, /转回 iCloud.*验证 IMAP.*value="cloud" disabled/s);
  assert.equal(view.calls.at(-1).sourceId, "cloud");
  assert.equal(view.calls.at(-1).targetId, "owner");
  view.confirmForward();
  view.store.jobs = [{ kind: "CREATE_ALIAS", accountId: "owner", state: "QUEUED" }];
  await view.api.refresh(false, true);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  assert.equal(view.el("mailForwardConfirmed").checked, false);
  await view.click("applyRoute");
  assert.ok(!view.calls.some(r => r.action === "applyReceiveRoute"));
  view.api.close();
});

test("两个来源共用一个主邮箱，直收不转移，查看与筛选按实际收件，新增和编辑仍属原服务", async () => {
  const view = routingFixture();
  view.store.aliases.push({ ...aliases[0], id: "removed", deletedAt: 1 });
  view.store.aliases[0].state = "DISABLED";
  await view.api.open();
  assert.match(view.body(), /<strong>4 个<\/strong>.*data-mail="of:n163"/);
  assert.match(view.body(), /直收 1.*代收 2.*QQ.*routeFrom:owner.*代收 1.*iCloud.*routeFrom:cloud/s);
  assert.match(view.body(), /2 个 Duck 隐私地址.*由 studio@163.com 收取.*更改收件/s);
  await view.click("of:cloud");
  assert.match(view.body(), /共 1 个地址/);
  assert.doesNotMatch(view.body(), /hidden@icloud\.com/);
  await view.click("of:n163");
  assert.match(view.body(), /共 4 个地址/);
  await view.click("filters");
  assert.match(view.el("mailDialog").html, /收件主邮箱/);
  view.el("mailService").value = "ICLOUD";
  await view.click("applyFilters");
  assert.match(view.body(), /共 1 个地址/);
  assert.match(view.body(), /hidden@icloud\.com.*iCloud · 当前由 studio@163\.com 收件/s);
  await view.click("editAlias");
  assert.match(view.el("mailDialog").html, /direct@icloud\.com.*studio@163\.com/s);
  await view.click("close");
  await view.click("newAlias");
  assert.equal(view.el("mailOwner").value, "cloud");
  assert.equal(view.el("mailTarget").textContent, "studio@163.com");
  await view.click("close");
  view.store.accounts[1].receiveAccountId = "owner";
  view.store.routeVersion++;
  view.store.aliases.unshift({ ...aliases[0], id: "child-163", accountId: "n163", email: "extra@duck.com" });
  await view.api.refresh();
  await view.click("of:n163");
  assert.match(view.body(), /共 4 个地址/);
  assert.doesNotMatch(view.body(), /extra@duck\.com/);
  await view.click("of:owner");
  assert.match(view.body(), /共 2 个地址/);
  assert.match(view.body(), /extra@duck\.com/);
  view.api.close();
});

test("单地址收件和等待保留 aliasId，按实际主邮箱校验授权、防重、停止与读取结果", async () => {
  const view = routingFixture({
    receive({ aliasId }) {
      view.store.jobs = [{ id: "received", kind: "RECEIVE", accountId: "n163", aliasId,
        state: "SUCCEEDED", counts: { child: 1 } }];
      return { jobId: "received" };
    },
    waitForMail({ aliasId }) {
      view.store.jobs = [{ id: "wait-target", kind: "RECEIVE", accountId: "n163", aliasId,
        state: "RUNNING", wait: { mode: "PUSH", deadline: Date.now() + 60000 } }];
      return { jobId: "wait-target" };
    },
    cancel() { view.store.jobs[0].state = "CANCELLED"; },
  });
  const [, target, source] = view.store.accounts;
  target.imapStatus = "REAUTH";
  await view.api.open();
  await view.click("of:n163");
  await view.click("alias:3");
  assert.match(view.body(), /收件授权失效/);
  await view.click("receive");
  await view.click("waitForMail");
  assert.ok(!view.calls.some(c => ["receive", "waitForMail"].includes(c.action)));
  await view.click("inboxAuth");
  assert.match(view.el("mailDialog").html, /studio@163\.com/);
  await view.click("close");
  target.imapStatus = "READY";
  source.imapStatus = "REAUTH";
  source.state = "DISABLED";
  await view.api.refresh();
  await view.click("receive");
  assert.ok(!view.calls.some(c => c.action === "receive"));
  source.state = "ACTIVE";
  await view.api.refresh();
  await view.click("receive");
  await tick();
  assert.match(view.body(), /此地址新增 1 封/);
  await view.click("dismiss");
  assert.doesNotMatch(view.body(), /此地址新增/);
  await view.click("waitForMail");
  assert.match(view.body(), /停止等待.*正在等待新邮件/s);
  await view.click("receiveAll:n163");
  await view.click("stopReceive");
  assert.deepEqual(view.calls.filter(c => ["waitForMail", "receive"].includes(c.action)).map(c => c.aliasId), ["child", "child"]);
  assert.deepEqual(view.calls.find(c => c.action === "cancel"), { action: "cancel", jobId: "wait-target" });
  assert.match(view.body(), /已停止等待/);
  view.api.close();
});

test("转回只提交本组预览令牌和请求号，切换即生效，历史任务单独显示、可恢复", async () => {
  const view = routingFixture({
    previewReceiveRoute: routePreview,
    applyReceiveRoute({ targetId }) {
      const task = { ...routeTask, targetId };
      Object.assign(view.store.accounts[2], { receiveAccountId: targetId, routeId: task.id });
      view.store.routeVersion++;
      view.store.rearchiveTasks = [task];
      return task;
    },
    resumeRearchive() { return Object.assign(view.store.rearchiveTasks[0], { state: "RUNNING", error: "" }); },
  });
  await view.api.open();
  await view.click("route:cloud");
  assert.match(view.el("mailDialog").html, /全部 1 个.*转回 iCloud.*官方邮箱.*本机收件关系/s);
  assert.doesNotMatch(view.el("mailDialog").html, /value="n163"/);
  assert.match(view.el("mailRoutePreview").html, /4 → 3 个.*1 → 2 个/s);
  assert.match(view.el("mailRouteConfirm").textContent, /确认转回 1 个/);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  await view.click("applyRoute");
  assert.ok(!view.calls.some(r => r.action === "applyReceiveRoute"));
  view.confirmForward();
  await view.click("applyRoute");
  assert.deepEqual(view.calls.find(r => r.action === "applyReceiveRoute"), {
    action: "applyReceiveRoute", sourceId: "cloud", targetId: "cloud", token: "token-cloud", requestId: "test-request-id",
  });
  assert.equal(view.el("mailDialog").open, false);
  assert.match(view.body(), /当前由本邮箱收取.*正在整理历史邮件.*已检查 12 封/s);
  assert.match(view.body(), /<strong>3 个<\/strong>.*data-mail="of:n163"/);
  Object.assign(view.store.rearchiveTasks[0], { state: "FAILED", error: "中断 <retry>" });
  await view.api.refresh(false, true);
  assert.match(view.body(), /中断 &lt;retry&gt;.*继续整理/s);
  await view.click("jobs");
  assert.match(view.el("mailDialog").html, /整理历史邮件.*7 封归入.*2 封合并.*4 封保留.*多个隐私地址.*缺少可用原件.*继续整理/s);
  await view.click("resumeRoute:14");
  assert.deepEqual(view.calls.find(r => r.action === "resumeRearchive"), { action: "resumeRearchive", routeId: 14 });
  assert.doesNotMatch(view.el("mailDialog").html, /继续整理/);
  view.api.close();
});

test("更换目标后忽略迟到预览，阻塞时不允许确认，隐私打码后不展示来源或敏感错误", async () => {
  let resolve;
  const view = routingFixture({
    previewReceiveRoute: r => r.targetId === "cloud" ? new Promise(done => { resolve = () => done(routePreview(r)); })
      : { ...routePreview(r), blocked: "正在收件 <busy>" },
  });
  await view.api.open();
  const first = view.click("route:cloud");
  await tick();
  assert.ok(view.el("mailRouteConfirm")?.disabled);
  view.route("owner");
  await tick();
  resolve();
  await first;
  assert.match(view.el("mailRoutePreview").html, /正在收件 &lt;busy&gt;/);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  await view.click("applyRoute");
  assert.ok(!view.calls.some(c => c.action === "applyReceiveRoute"));
  view.store.rearchiveTasks = [{ ...routeTask, state: "FAILED", error: "detail@example.test" }];
  await view.api.refresh();
  view.api.context({ privacy: true });
  assert.equal(view.el("mailDialog").open, false);
  assert.doesNotMatch(view.body(), /studio@|hidden@|direct@|detail@|owner@|registered@/);
  await view.click("route:cloud");
  assert.match(view.el("mailDialog").html, /隐私打码已开启/);
  view.api.close();
});

test("组内地址全被移除后仍能转回，当前任务不被旧的已替代任务覆盖", async () => {
  const view = routingFixture({
    previewReceiveRoute: r => ({ ...routePreview(r), count: 0, previousCount: 3 }),
  });
  view.store.accounts[2].routeId = 14;
  view.store.accounts[2].imapStatus = "PENDING";
  view.store.aliases.find(a => a.id === "child").deletedAt = 1;
  view.store.rearchiveTasks = [routeTask, { ...routeTask, id: 13, state: "SUPERSEDED", targetId: "owner" }];
  await view.api.open();
  const cards = masterCards(view);
  assert.match(cards[2], /0 个 iCloud 隐私地址.*更改收件/s);
  assert.match(cards[1], /iCloud.*registered@163.com.*正在整理历史邮件/s);
  assert.doesNotMatch(cards[2], /正在整理历史邮件/);
  await view.click("route:cloud");
  assert.match(view.el("mailRouteConfirm").textContent, /确认转回/);
  assert.equal(view.el("mailRouteConfirm").disabled, false);
  await view.click("close");
  await view.click("jobs");
  assert.match(view.el("mailDialog").html, /已替代/);
  view.api.close();
});

test("收件关系预览过时后刷新摘要再预览，重新确认前不写入", async () => {
  const view = routingFixture({ previewReceiveRoute: routePreview });
  await view.api.open();
  await view.click("route:cloud");
  view.store.routeVersion++;
  await view.api.refresh(false, true);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  await view.click("applyRoute");
  assert.ok(!view.calls.some(r => r.action === "applyReceiveRoute"));
  view.calls.length = 0;
  await view.click("retryRoute");
  assert.deepEqual(view.calls.slice(-2).map(r => r.action), ["snapshot", "previewReceiveRoute"]);
  assert.equal(view.el("mailRouteConfirm").disabled, true);
  view.confirmForward();
  assert.equal(view.el("mailRouteConfirm").disabled, false);
  view.api.close();
});

test("代收方只展示未完成的历史整理，任务记录保留全量结果和按编号刷新", async () => {
  const view = routingFixture({ receiveRouteStatus: () => routeTask });
  view.store.rearchiveTasks = [routeTask, { ...routeTask, id: 15, sourceId: "owner", state: "DONE" }];
  await view.api.open();
  const cards = masterCards(view);
  assert.match(cards[1], /registered@163.com.*正在整理历史邮件.*routeLog:14/s);
  assert.doesNotMatch(view.body(), /历史邮件已整理|刷新进度|route-notice/);
  await view.click("jobs");
  assert.match(view.el("mailDialog").html, /owner@qq.com.*历史邮件已整理/s);
  assert.match(view.el("mailDialog").html, /routeStatus:14/);
  await view.click("routeStatus:14");
  assert.deepEqual(view.calls.at(-2), { action: "receiveRouteStatus", routeId: 14 });
  assert.equal(view.calls.at(-1).action, "snapshot");
  view.api.close();
});

test("同一组再次转出后，旧记录保留原收件方但不会把用户带到旧地址列表", async () => {
  const view = routingFixture();
  Object.assign(view.store.accounts[2], { receiveAccountId: "owner", routeId: 15 });
  view.store.rearchiveTasks = [
    { ...routeTask, state: "DONE" },
    { ...routeTask, id: 15, targetId: "owner", state: "DONE" },
  ];
  await view.api.open();
  await view.click("jobs");
  const details = view.el("mailDialog").html;
  assert.match(details, /studio@163.com.*routeStatus:14/s);
  assert.doesNotMatch(details, /data-mail="of:n163"/);
  assert.match(details, /data-mail="of:owner"/);
  view.api.close();
});

test("提交返回不确定时只按原请求号查询并重读快照，绝不重发", async () => {
  const view = routingFixture({
    previewReceiveRoute: routePreview,
    applyReceiveRoute() {
      view.store.accounts[2].receiveAccountId = "owner";
      view.store.routeVersion++;
      throw Error("连接中断");
    },
    receiveRouteStatus: () => ({ ...routeTask, targetId: "owner" }),
  });
  await view.api.open();
  await view.click("route:cloud");
  view.route("owner");
  await tick();
  view.confirmForward();
  await view.click("applyRoute");
  assert.deepEqual(view.calls.filter(r => r.action === "receiveRouteStatus"),
    [{ action: "receiveRouteStatus", requestId: "test-request-id" }]);
  assert.equal(view.calls.filter(r => r.action === "applyReceiveRoute").length, 1);
  assert.equal(view.calls.at(-1).action, "snapshot");
  assert.match(view.body(), /由 owner@qq\.com 收取/);
  view.api.close();
});

test("连续转移后中间邮箱的补收刷新当前隐私地址，归档入口按原任务定位", async () => {
  const view = routingFixture({ receiptAddresses: () => ({ scope: "exact", available: 1, totalAddresses: 1,
    items: [{ aliasId: "child", count: 1 }] }) });
  view.store.accounts[2].previousReceiverIds = ["cloud", "owner"];
  await view.api.open();
  await view.click("of:n163");
  await view.click("alias:3");
  view.calls.length = 0;
  view.store.jobs = [{ id: "late", accountId: "owner", kind: "RECEIVE", state: "SUCCEEDED",
    progress: { checked: 1, added: 1 }, counts: { child: 1 } }];
  view.notify("SUCCEEDED", "RECEIVE");
  await tick();
  assert.ok(view.calls.some(c => c.action === "messages" && c.aliasId === "child"));
  await view.click("masters");
  assert.match(view.body(), /data-mail="archive:late"[^>]*>.*查看归档结果/);
  await view.click("archive:late");
  assert.equal(history(view, "messages").at(-1).jobId, "late");
  assert.equal(history(view, "messages").at(-1).aliasId, "child");
  view.api.close();
});

test("收件关系变化即使只有摘要也重算筛选，历史整理通知合并重读当前页", async () => {
  const view = routingFixture();
  await view.api.open();
  await view.click("of:n163");
  view.calls.length = 0;
  view.store.accounts[2].receiveAccountId = "cloud";
  view.store.routeVersion++;
  view.notify("DONE", "RECEIVE_ROUTE");
  for (let i = 0; i < 5; i++) view.notify("RUNNING", "REARCHIVE");
  await view.flushSearch();
  await tick();
  assert.match(view.body(), /共 3 个地址/);
  assert.doesNotMatch(view.body(), /hidden@icloud/);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "unreadCounts", "messages"]);
  assert.ok(view.calls[0].summaryOnly);
  view.api.close();
});

test("历史整理只刷新受影响的邮件列表，合并通知时不丢失其他收件目标", async () => {
  const view = masterFixture();
  await view.api.open();
  await view.click("of:n163");
  const notice = accountId => {
    for (const fn of view.listeners) fn({ payload: { kind: "REARCHIVE", accountId } });
  };
  view.calls.length = 0;
  notice("cloud");
  await view.flushSearch();
  await tick();
  assert.deepEqual(view.calls.map(c => c.action), ["snapshot"]);
  view.calls.length = 0;
  notice("cloud");
  notice("n163");
  notice("owner");
  await view.flushSearch();
  await tick();
  assert.deepEqual(view.calls.map(c => c.action), ["snapshot", "unreadCounts", "messages"]);
  assert.equal(view.calls.at(-1).aliasId, "n163");
  view.api.close();
});

test("只读窗口不可更改关系或恢复任务，邮件详情显示合并后的各收件来源", async () => {
  const view = routingFixture({ detail: () => ({ body: "内容", deliveries: [
    { accountId: "cloud", address: "original@icloud.com", receivedAt: 1700000000000 }, { accountId: "n163", receivedAt: 1700000000100 },
  ] }) });
  view.store.readOnly = true;
  view.store.rearchiveTasks = [{ ...routeTask, state: "FAILED", error: "需续跑" }];
  await view.api.open();
  assert.match(view.body(), /data-mail="route:cloud" disabled/);
  await view.click("route:cloud");
  await view.click("resumeRoute:14");
  assert.deepEqual(view.calls, [{ action: "snapshot" }]);
  await view.click("of:n163");
  await view.click("alias:3");
  await view.click("read:0");
  assert.match(view.body(), /实际收件来源.*original@icloud\.com.*studio@163\.com.*当前地址/s);
  view.api.context({ privacy: true });
  assert.doesNotMatch(view.body(), /direct@|original@|studio@|实际收件来源/);
  view.api.close();
});

test("主邮箱拖动时保留同高度的收件进度更新，内容换行改变卡片高度才取消", async () => {
  const view = masterFixture();
  const job = { id: "in-progress", kind: "RECEIVE", state: "RUNNING", accountId: "cloud" };
  view.store.jobs.push(job);
  const drag = { active: true, cancel() { this.active = false; }, destroy() {} };
  view.appWindow.CardDrag = { attach: () => drag };
  await view.api.open({ masterOrder: new view.appWindow.CardOrder("mail_master", () => null, () => assert.fail()) });
  const text = view.el("mailProgress-cloud");
  const card = { get offsetHeight() { return text.textContent?.includes("200") ? 320 : 300; } };
  text.closest = () => card;
  const send = checked => view.listeners.forEach(fn => fn({ payload: {
    kind: "RECEIVE_PROGRESS", jobId: job.id, accountId: job.accountId, progress: { checked, added: 0 },
  } }));
  send(10);
  assert.match(text.textContent, /已检查 10 封/);
  assert.equal(drag.active, true);
  send(200);
  assert.match(text.textContent, /已检查 200 封/);
  assert.equal(drag.active, false);
  view.api.close();
});

test("三类主卡按各自 ID 收取，进度局部更新，重复和迟到事件不改终态", async () => {
  const view = masterFixture({ receive({ aliasId }) {
    const job = { id: "task-" + aliasId, aliasId, accountId: aliasId, kind: "RECEIVE", state: "RUNNING" };
    view.store.jobs.unshift(job);
    return { jobId: job.id, joined: false };
  } });
  await view.api.open();
  assert.equal(view.body().match(/>收取邮件<\/button>/g)?.length, 3);
  assert.match(view.body(), /1 个 iCloud 隐私地址/);
  for (const id of ["cloud","owner","n163"]) await view.click("receiveAll:" + id);
  await view.click("receiveAll:cloud");
  assert.deepEqual(view.calls.filter(r => r.action === "receive").map(r => r.aliasId), ["cloud","owner","n163"]);
  assert.equal(view.calls.some(r => /icloud/i.test(r.action)),false);
  const size = view.calls.length;
  const send = (n, jobId = "task-cloud") => view.listeners.forEach(fn => fn({payload: {
    kind: "RECEIVE_PROGRESS", accountId: "cloud", jobId, sequence:n, progress: { checked:n, added:n - 1 },
  }}));
  send(115);
  send(89);
  send(200,"task-owner");
  assert.match(view.el("mailProgress-cloud").textContent,/已检查 115 封.*新增 114 封/);
  assert.equal(view.calls.length, size);
  const job = view.store.jobs.find(j => j.accountId === "cloud");
  job.state = "SUCCEEDED";
  job.progress = { checked:125, added:123, direct:21, fallbackToDirect:3, skippedDisabled:1, skippedRemoved:1 };
  view.listeners.forEach(fn => fn({ payload: { accountId:"cloud", jobId:job.id, kind:"RECEIVE", state:job.state }}));
  await tick();
  send(300);
  assert.match(view.body(), /已检查 125 封.*新增 123 封.*直收 21 封.*3 封未匹配转发.*隐私地址 102 封/s);
  assert.match(view.body(), /停用 1 封.*移除 1 封.*查看归档结果/s);
  await view.click("of:cloud");
  assert.match(view.body(), /direct@icloud.com/);
  assert.match(view.body(), /主邮箱直收/);
  await view.click("alias:1");
  assert.match(view.body(), /转发至 direct@icloud.com/);
  view.api.close();
});

test("另一窗口抢先开启等待时，主卡转到已存在的任务且不误报积压已收完", async () => {
  const view = masterFixture({receive({aliasId}) {
    const job = {id:"wait-earlier",accountId:aliasId,aliasId:"child",state:"RUNNING",kind:"RECEIVE",
      wait:{mode:"PUSH",matched:0,deadline:Date.now()+60000}};
    view.store.jobs=[job];
    return {jobId:job.id,joined:true};
  }});
  await view.api.open();
  await view.click("receiveAll:cloud");
  assert.match(view.body(),/停止等待/);
  assert.match(view.el("mailTip").html,/已有等待任务/);
  Object.assign(view.store.jobs[0],{state:"SUCCEEDED",progress:{checked:2,added:1,direct:1}});
  await view.click("reload");
  assert.doesNotMatch(view.body(),/停止等待|已更新收件进度/);
  assert.match(view.body(),/>收取邮件<\/button>/);
  view.api.close();
});

test("主卡丢失完成事件时校准任务，任务记录沿用 IMAP 收件邮箱", async () => {
  const view = masterFixture();
  const job = {id: "job", accountId: "cloud", aliasId: "cloud", state: "RUNNING", kind: "RECEIVE", createdAt: Date.now()};
  view.store.jobs = [job];
  await view.api.open();
  const before = view.calls.length;
  view.advance(11000);
  await tick();
  assert.deepEqual(view.calls.slice(before).map(r=>r.action), ["snapshot"]);
  Object.assign(job,{state: "SUCCEEDED", progress:{checked:7,added:2,direct:1}});
  view.advance(11000);
  await tick();
  assert.match(view.body(),/已检查 7 封.*新增 2 封/);
  await view.click("jobs");
  assert.match(view.el("mailDialog").html,/direct@icloud.com/);
  assert.doesNotMatch(view.el("mailDialog").html,/registered@163.com/);
  view.api.close();
});

test("主卡只停止对应等待任务，普通收件中断可从保留位置继续", async () => {
  const view = masterFixture({ cancel({jobId}) { assert.equal(jobId,"w"); return {}; } });
  const job = { id:"w", accountId:"cloud", aliasId:"child", state:"RUNNING", kind:"RECEIVE", wait:{mode:"PUSH"} };
  view.store.jobs = [job];
  await view.api.open();
  assert.match(view.body(), /停止等待/);
  await view.click("receiveAll:cloud");
  assert.ok(!view.calls.some(v=>v.action==="receive"));
  await view.click("stopReceive:cloud");
  await view.click("stopReceive:cloud");
  assert.equal(view.calls.filter(v=>v.action==="cancel").length,1);
  assert.match(view.body(),/正在停止/);
  Object.assign(job,{state:"CANCELLED"});
  view.store.jobs.unshift({...job,id:"other",state:"PARTIAL",wait:null,progress:{checked:5,added:4,direct:2},summary:"连接中断"});
  await view.click("reload");
  assert.match(view.body(), /继续收件.*连接中断.*已保留/s);
  view.api.close();
});

test("直收资料不完整需确认，不复制或匹配登录资料，主卡阻止误收",async()=>{
  const view = masterFixture();
  Object.assign(view.store.aliases.find(a=>a.id==="cloud"),{email:"",directIssue:"请核对 IMAP 登录邮箱"});
  await view.api.open();
  assert.match(view.body(),/请核对 IMAP 登录邮箱/);
  await view.click("receiveAll:cloud");
  await view.click("of:cloud");
  assert.match(view.body(),/待确认收件地址/);
  assert.doesNotMatch(view.body(),/data-mail="copy"|已匹配账号/);
  await view.click("receive");
  assert.ok(!view.calls.some(v=>v.action==="receive"));
  view.api.close();
});

for (const service of ["DUCK", "ICLOUD", "NETEASE163"]) {
  test(service + " 的 GPT 快捷筛选与关键词、未读和翻页组合，切换地址清除条件", async () => {
    const owner = service === "NETEASE163" ? netease : { ...account, service };
    const address = service === "NETEASE163" ? ownAddress : { ...aliases[0], service };
    const view = fixture({
      data: { accounts: [owner], aliases: [address, aliases[1]] },
      handle: {
        messages: request => request.query === "无结果"
          ? { total: 0, unread: 0, items: [] }
          : { total: 71, unread: request.unreadOnly ? 71 : 2, items: [{ ...message, gptRelated: true }] },
        detail: () => ({ body: "本地正文" }),
      },
    });
    await view.openInbox();
    assert.match(view.body(), /mailQuery[\s\S]*mailGptOnly[\s\S]*mailUnread/);
    view.input("mailQuery", "  项目  ");
    view.input("mailGptOnly", true);
    await view.flushSearch();
    assert.equal(view.el("mailCount").textContent, "共 71 封 · 2 封未读");
    assert.deepEqual(view.calls.at(-1), {
      action: "messages", aliasId: address.id, query: "项目", gptOnly: true, unreadOnly: false, offset: 0, limit: 50,
    });
    await view.click("nextPage");
    await view.flushSearch();
    assert.equal(view.calls.at(-1).offset, 50);
    assert.equal(view.calls.at(-1).gptOnly, true);
    view.input("mailUnread", true);
    await view.flushSearch();
    assert.deepEqual(view.calls.at(-1), {
      action: "messages", aliasId: address.id, query: "项目", gptOnly: true, unreadOnly: true, offset: 0, limit: 50,
    });
    await view.click("read:0");
    assert.match(view.body(), /GPT 相关/);
    await view.click("backInbox");
    assert.equal(view.calls.at(-1).gptOnly, true);
    view.input("mailQuery", "无结果");
    await view.flushSearch();
    assert.match(view.letters(), /清除查询/);
    await view.click("clearQuery");
    await view.flushSearch();
    assert.equal(view.calls.at(-1).gptOnly, false);
    assert.equal(view.calls.at(-1).unreadOnly, false);
    view.input("mailGptOnly", true);
    await view.click("alias:1");
    assert.equal(view.calls.at(-1).gptOnly, false);
    assert.ok(view.calls.every(v => ["snapshot", "unreadCounts", "messages", "detail"].includes(v.action)));
    view.api.close();
  });
}

test("163 直收与 Duck 共用主邮箱，打码隐藏关联", async () => {
  const view = fixture({
    data: { accounts: [netease], aliases: [ownAddress] },
    handle: { saveAccount: () => ({ id: netease.id }), receive: () => ({ jobId: "task" }) },
  });
  await view.openInbox({ accounts: [{ email: "STUDIO@163.COM" }] });
  assert.match(view.body(), /网易 163 · 主邮箱直收/);
  assert.match(view.body(), /已匹配账号/);
  assert.doesNotMatch(view.body(), /转发至|编辑隐私地址/);
  await view.click("manage:n163");
  assert.match(view.el("mailDialog").html, /主邮箱本身/);
  assert.doesNotMatch(view.el("mailDialog").html, /mailLogin|mailFolder/);
  assert.match(view.el("mailDialog").html, /Duck 别名服务/);
  view.el("mailActive").checked = true;
  view.el("mailLabel").value = "工作邮箱";
  await view.click("saveMain");
  assert.deepEqual(view.calls.find(v => v.action === "saveAccount"), {
    action: "saveAccount", id: netease.id, revision: 3, state: "ACTIVE", email: netease.email,
    service: "NETEASE163", folder: "INBOX", imapLogin: netease.email, label: "工作邮箱",
  });
  assert.match(view.body(), /收取新邮件/);
  await view.click("masters");
  assert.match(view.body(), /默认收件箱/);
  assert.match(view.body(), /新增隐私邮箱[\s\S]+Duck 别名服务[\s\S]+定时创建/);
  await view.click("directAuth:n163");
  assert.match(view.el("mailDialog").html, /客户端授权码/);
  await view.click("close");
  await view.click("of:n163");
  assert.equal(view.calls.find(v => v.action === "receive"), undefined);
  await view.click("receive");
  assert.deepEqual(view.calls.find(v => v.action === "receive"), {
    action: "receive", aliasId: netease.id, requestId: "test-request-id",
  });
  view.store.jobs = [{
    id: "task", kind: "RECEIVE", accountId: netease.id, counts: { n163: 4 }, gptCounts: { n163: 2 }, state: "SUCCEEDED",
  }];
  await view.api.refresh();
  assert.match(view.body(), /新增 4 封，其中 GPT 相关 2 封/);
  view.api.context({ privacy: true, accounts: [netease] });
  await tick();
  assert.match(view.body(), /class="alias-name clip">网易 163 · 主邮箱直收</);
  assert.match(view.body(), /class="address">st\*\*\*o@1\*\*\*3\.com</);
  assert.doesNotMatch(view.body() + view.letters(), /studio@|工作室|已匹配账号|报价单/);
  view.api.close();
});

test("添加 163 时只提交一次验证，校验失败不创建，成功后可直接查看隐私邮箱", async () => {
  let resolve, tries = 0;
  const view = fixture({
    data: { accounts: [], aliases: [] },
    handle: {
      addAccount() {
        if (++tries === 1) throw Error("客户端授权失败");
        return new Promise(done => { resolve = done; });
      },
    },
  });
  await view.api.open();
  await view.click("newMain");
  view.provider("NETEASE163");
  assert.match(view.el("mailSettings").html, /客户端授权码/);
  assert.match(view.el("mailSettings").html, /高级收件设置[\s\S]*默认收件箱 INBOX/);
  const email = view.el("mailEmail");
  email.value = "other@126.com";
  await view.click("saveMain");
  assert.match(view.el("mailError").html, /@163.com/);
  email.value = "Studio@163.COM";
  await view.click("saveMain");
  assert.match(view.el("mailError").html, /客户端授权码/);
  assert.equal(tries, 0);
  const secret = view.el("mailSecret");
  secret.value = "fixture-only";
  await view.click("saveMain");
  assert.equal(secret.value, "");
  assert.match(view.el("mailError").html, /客户端授权失败/);
  assert.deepEqual(view.store.accounts, []);
  const retrySecret = view.el("mailSecret");
  view.el("mailEmail").value = "Studio@163.COM";
  retrySecret.value = "fixture-next";
  view.el("mailLabel").value = " 工作室 ";
  const adding = view.click("saveMain");
  await view.click("saveMain");
  assert.equal(retrySecret.value, "");
  assert.equal(tries, 2);
  assert.deepEqual(view.calls.at(-1), {
    action: "addAccount", mode: "verify", requestId: "test-request-id", email: netease.email, label: "工作室", secret: "fixture-next",
    service: "NETEASE163", imapLogin: netease.email, folder: "INBOX",
  });
  view.store.accounts = [netease];
  view.store.aliases = [ownAddress];
  resolve({ id: netease.id, initializedAt: netease.initializedAt });
  await adding;
  assert.match(view.el("mailDialog").html, /收件起点/);
  assert.doesNotMatch(view.el("mailDialog").html, /fixture/);
  await view.click("of:n163");
  assert.match(view.body(), /收取新邮件/);
  await view.click("newMain");
  view.provider("NETEASE163");
  view.el("mailEmail").value = netease.email;
  await view.click("saveMain");
  assert.match(view.el("mailError").html, /网易 163 主邮箱已存在/);
  assert.equal(tries, 2);
  assert.ok(view.calls.every(v => ["snapshot", "unreadCounts", "messages", "addAccount"].includes(v.action)));
  view.api.close();
});

test("验证 163 只响应本次任务进度，取消后忽略迟到的验证结果", async () => {
  let finish;
  const view = fixture({
    handle: {
      addAccount: () => new Promise(resolve => { finish = resolve; }),
      cancel: () => ({ stopping: true }),
    },
  });
  await view.api.open();
  await view.click("newMain");
  view.provider("NETEASE163");
  view.el("mailEmail").value = netease.email;
  view.el("mailSecret").value = "dummy";
  const adding = view.click("saveMain");
  const jobId = "verifyAccount:test-request-id";
  assert.match(view.el("mailDialog").html, /取消验证/);
  const progress = id => view.listeners.forEach(fn => fn({ payload: { kind: "VERIFY_ACCOUNT", jobId: id, stage: "INBOX" } }));
  progress("old");
  assert.doesNotMatch(view.el("mailSteps").html, /正在读取/);
  progress(jobId);
  assert.match(view.el("mailSteps").html, /已连接[\s\S]*已验证[\s\S]*正在读取/);
  await view.click("close");
  assert.deepEqual(view.calls.at(-1), { action: "cancel", jobId });
  finish({ id: "discarded" });
  await adding;
  assert.equal(view.el("mailDialog").open, false);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "addAccount", "cancel", "snapshot"]);
  view.api.close();
});

test("混合邮箱的地址筛选支持 163，未授权的 163 可添加已有 Duck 地址", async () => {
  const view = fixture({ data: { accounts: [account, netease], aliases: [ownAddress, ...aliases] } });
  await view.openInbox();
  await view.click("filters");
  assert.match(view.el("mailDialog").html, /NETEASE163/);
  view.el("mailService").value = "NETEASE163";
  view.el("mailStatus").value = "normal";
  await view.click("applyFilters");
  assert.match(view.body(), /共 1 个地址/);
  assert.doesNotMatch(view.body(), /example.test/);
  await view.click("newAlias");
  assert.match(view.el("mailDialog").html, /studio@163.com/);
  assert.match(view.el("mailDialog").html, /owner@example.test/);
  view.api.close();
});

test("已移除的 163 直收地址只能通过主邮箱管理恢复", async () => {
  const view = fixture({
    data: { accounts: [{ ...netease, deletedAt: 10 }], aliases: [{ ...ownAddress, deletedAt: 10 }] },
    handle: {
      change() {
        view.store.accounts = [netease];
        view.store.aliases = [ownAddress];
        return { results: [{ id: netease.id, state: "OK" }] };
      },
    },
  });
  await view.openInbox();
  await view.click("filters");
  view.el("mailStatus").value = "removed";
  await view.click("applyFilters");
  assert.match(view.body(), /批量管理中恢复主邮箱/);
  assert.doesNotMatch(view.body(), /id="mailSelection"|data-mail="deleteMail:|data-pick="/);
  assert.doesNotMatch(view.body(), /data-mail="(restoreAlias|restore163)|data-alias-pick="n163"/);
  await view.click("restoreAlias:0");
  assert.equal(view.calls.some(r => r.action === "change"), false);
  await view.click("bulk");
  assert.match(view.el("mailDialog").html, /data-mail="restoreMain:0"/);
  await view.click("restoreMain:0");
  assert.deepEqual(view.calls.filter(v => v.action === "change"), [
    { action: "change", operation: "restore", items: [{ id: netease.id, revision: netease.revision }] },
  ]);
  assert.match(view.body(), /收取新邮件/);
  assert.equal(view.calls.some(v => v.action === "receive"), false);
  view.api.close();
});

test("本地多选不打开邮件，取消、切换筛选和单删不误删其他邮件", async () => {
  const items = [message, {...message,id:"second",subject:"第二封"}];
  const view=fixture({handle:{
    messages:()=>({total:items.length,items:structuredClone(items)}),
    deleteMessages:req=>{assert.equal(req.aliasId,aliases[0].id);return {deleted:req.messageIds.length}},
    detail:()=>({body:"测试",headers:{}})
  }});
  await view.openInbox();
  assert.match(view.el("mailSelection").html,/全选本页/);
  view.el("mailPickAll").checked=true;
  view.change("mailPickAll");
  await view.click("deletePicked");
  assert.match(view.el("mailDialog").html,/删除所选的 2 封/);
  assert.doesNotMatch(view.el("mailDialog").html,/<script>/);
  await view.click("close");
  assert.ok(!view.calls.some(r=>["deleteMessages","detail"].includes(r.action)));
  await view.click("deleteOne:1");
  await view.click("confirmMailDelete");
  assert.deepEqual(view.calls.find(r=>r.action==="deleteMessages").messageIds,["second"]);
  view.el("mailPickAll").checked=true;
  view.change("mailPickAll");
  view.input("mailGptOnly",true);
  await view.flushSearch();
  await view.click("deletePicked");
  assert.equal(view.el("mailDialog").open,false);
  await view.click("read:0");
  await view.click("deleteOpen");
  await view.click("confirmMailDelete");
  assert.deepEqual(view.calls.filter(r=>r.action==="deleteMessages").at(-1).messageIds,["message"]);
  assert.doesNotMatch(view.body(),/id="mailReader"/);
  assert.ok(!view.calls.some(r=>["receive","resetCursor","savePart"].includes(r.action)));
  view.api.close();
});

test("打码和只读窗口隐藏邮件删除，失败后保持列表且不重放删除",async()=>{
  for(const mode of ["mask","readOnly","failure"]){
    const view=fixture({data:{readOnly:mode==="readOnly"},handle:{
      messages:()=>({total:1,items:[message]}),
      deleteMessages:()=>{throw Error("写入失败")}
    }});
    await view.openInbox({privacy:mode==="mask"});
    if(mode!=="failure")assert.doesNotMatch(view.body(),/data-mail="deleteOne:|mailPickAll/);
    else{
      await view.click("deleteOne:0");await view.click("confirmMailDelete");
      assert.match(view.el("mailError").html,/写入失败/);
      assert.equal(view.calls.filter(r=>r.action==="deleteMessages").length,1);
    }
    view.api.close();
  }
});

test("iCloud 密码框始终保留查看按钮，反复切换不提交、不清空，失焦后重新遮挡", async () => {
  const cloud = {...account,service:"ICLOUD",appleLogin:"example@icloud.com",serviceStatus:"REAUTH"};
  const view = fixture({data:{accounts:[cloud],aliases:[],capabilities:{sync:true}}});
  await view.api.open();
  await view.click("masters");
  await view.click("cloudLogin:owner");
  const dialog = view.el("mailDialog"), input = view.el("mailApplePassword");
  assert.match(dialog.html, /<button [^>]*data-mail="toggleApplePassword"[^>]*aria-label="查看密码"/);
  const button = view.el("mailAppleReveal");
  assert.equal(input.type,"password");
  const count = view.calls.length;
  input.value = "demo-only";
  view.el("mailError").innerHTML = "原有提示";
  for (const mode of ["text","password","text"]) {
    await view.click("toggleApplePassword");
    assert.equal(input.type,mode);
    assert.equal(button.title,mode === "text" ? "隐藏密码" : "查看密码");
    assert.match(button.html,/<svg/);
    assert.equal(input.value,"demo-only");
    assert.equal(view.el("mailError").html,"原有提示");
  }
  view.appWindow.events.get("blur")();
  assert.equal(input.type,"password");
  assert.equal(button.title,"查看密码");
  assert.equal(view.calls.length,count);
  view.api.close();
});

test("iCloud 双重认证只保存会话，手动拉取过期后重新登录不会自动续拉", async () => {
  const cloud = { ...account, service:"ICLOUD", appleLogin:"source@icloud.com", serviceStatus:"PENDING", lastPullAt:0 };
  let count=0;
  const view = fixture({
    data:{ accounts:[cloud], aliases:[], capabilities:{sync:true} },
    handle:{
      icloudLogin:r=>{
        if (r.login.mode==="signIn" && !count) return {status:"OTP_REQUIRED",challengeId:"otp-id",seconds:300};
        cloud.serviceStatus="READY";
        return {status:"LOGGED_IN",region:"CN"};
      },
      syncPreview:()=>{ count++; cloud.serviceStatus="REAUTH"; return {status:"REAUTH"}; },
      cancelSync:()=>null,
    }
  });
  await view.api.open();
  await view.click("masters");
  assert.match(view.body(),/未登录/);
  assert.match(view.body(),/data-mail="sync:owner" disabled/);
  await view.click("sync:owner");
  assert.equal(view.el("mailDialog").open,false);
  await view.click("cloudLogin:owner");
  assert.match(view.el("mailDialog").html,/source@icloud.com/);
  assert.match(view.el("mailDialog").html, /mailApplePassword.*保持登录状态.*减少重复登录，仍可能需要验证。/s);
  assert.equal(view.el("mailCloudKeepSignedIn").checked, false);
  assert.doesNotMatch(view.el("mailDialog").html,/前往 iCloud|新窗口|cloud-steps|登录并拉取/);
  view.el("mailApplePassword").value="fixture-password";
  view.el("mailCloudChina").checked=true;
  await view.click("loginIcloud");
  assert.match(view.el("mailDialog").html,/验证并登录/);
  assert.match(view.el("mailDialog").html, /受信任设备上的六位验证码/);
  assert.doesNotMatch(view.el("mailDialog").html,/fixture-password|cloud-steps|验证并拉取/);
  view.el("mailAppleCode").value="123456";
  await view.click("loginIcloud");
  assert.equal(view.el("mailDialog").open,false);
  assert.match(view.body(),/已登录/);
  assert.match(view.body(),/本机隐私邮箱/);
  assert.match(view.body(),/暂无记录/);
  assert.equal(count,0);
  const logins=view.calls.filter(c=>c.action==="icloudLogin");
  assert.deepEqual(logins.map(r=>r.login.mode),["signIn","verify"]);
  assert.equal(logins[0].requestId,logins[1].requestId);
  assert.deepEqual(logins[0].login, { mode: "signIn", password: "fixture-password", china: true });
  assert.deepEqual(logins[1].login, { mode: "verify", challengeId: "otp-id", code: "123456" });
  await view.click("sync:owner");
  assert.equal(count,1);
  assert.match(view.el("mailDialog").html,/需重新登录/);
  assert.doesNotMatch(view.el("mailDialog").html,/mailApplePassword/);
  await view.click("cloudLogin:owner");
  view.el("mailApplePassword").value="fixture-only";
  await view.click("loginIcloud");
  assert.equal(view.el("mailDialog").open,false);
  assert.match(view.body(),/已登录/);
  assert.equal(count,1);
  assert.ok(!view.calls.some(c=>c.action==="authorize"||c.action==="syncApply"));
  view.api.close();
});

test("iCloud 保持登录仅在首次提交时携带，短信重试与上一步保留地区和选择，取消勾选恢复旧请求", async () => {
  const cloud = { ...account, service: "ICLOUD", region: "CN" };
  let serial = 0;
  const view = fixture({
    randomUUID: () => "login-" + ++serial,
    data: { accounts: [cloud], aliases: [], capabilities: { sync: true } },
    handle: {
      icloudLogin: ({ login }) => login.mode === "signIn" && !login.keepSignedIn
        ? { status: "LOGGED_IN" }
        : { status: "OTP_REQUIRED", verificationMethod: "sms", challengeId: "sms-id", retry: login.mode === "verify" },
      cancelSync: () => null,
    },
  });
  await view.api.open();
  await view.click("cloudLogin:owner");
  assert.equal(view.el("mailCloudChina").checked, true);
  view.el("mailCloudChina").checked = false;
  view.el("mailCloudGlobal").checked = true;
  view.el("mailCloudKeepSignedIn").checked = true;
  view.el("mailApplePassword").value = "fixture";
  await view.click("loginIcloud");
  const first = view.calls.at(-1);
  assert.deepEqual(first.login, { mode: "signIn", password: "fixture", china: false, keepSignedIn: true });
  assert.match(view.el("mailDialog").html, /短信/);
  assert.doesNotMatch(view.el("mailDialog").html, /受信任设备|mailCloudKeepSignedIn/);
  assert.equal(view.el("mailApplePassword").value, "");
  view.el("mailAppleCode").value = "654321";
  await view.click("loginIcloud");
  assert.deepEqual(view.calls.at(-1), {
    action: "icloudLogin", accountId: cloud.id, requestId: first.requestId,
    login: { mode: "verify", challengeId: "sms-id", code: "654321" },
  });
  assert.match(view.el("mailDialog").html, /短信.*验证码无效/s);
  assert.equal(view.el("mailAppleCode").value, "");
  await view.click("cloudLogin:owner");
  assert.deepEqual(view.calls.at(-1), { action: "cancelSync", requestId: first.requestId });
  assert.equal(view.el("mailCloudGlobal").checked, true);
  assert.equal(view.el("mailCloudChina").checked, false);
  assert.equal(view.el("mailCloudKeepSignedIn").checked, true);
  assert.equal(view.el("mailApplePassword").value, "");
  view.el("mailCloudKeepSignedIn").checked = false;
  view.el("mailApplePassword").value = "new-fixture";
  await view.click("loginIcloud");
  const last = view.calls.filter(r => r.action === "icloudLogin").at(-1);
  assert.notEqual(last.requestId, first.requestId);
  assert.deepEqual(last.login, { mode: "signIn", password: "new-fixture", china: false });
  assert.equal(view.el("mailDialog").open, false);
  view.api.close();
});

test("iCloud 验证过期保留本次选择，关闭重开或切换账号默认不勾选", async () => {
  const cloud = { ...account, service: "ICLOUD", region: "GLOBAL" };
  const other = { ...cloud, id: "another", email: "other@example.test" };
  const view = fixture({
    data: { accounts: [cloud, other], aliases: [], capabilities: { sync: true } },
    handle: {
      icloudLogin: ({ accountId, login }) => {
        if (accountId === other.id && login.mode === "verify") return { status: "LOGGED_IN" };
        if (login.mode === "verify") throw Error("验证已失效");
        return { status: "OTP_REQUIRED", challengeId: "otp-id" };
      },
      cancelSync: () => null,
    },
  });
  await view.api.open();
  const start = async () => {
    view.el("mailCloudGlobal").checked = false;
    view.el("mailCloudChina").checked = true;
    view.el("mailCloudKeepSignedIn").checked = true;
    view.el("mailApplePassword").value = "fixture";
    await view.click("loginIcloud");
  };
  await view.click("cloudLogin:owner");
  await start();
  assert.match(view.el("mailDialog").html, /受信任设备上的六位验证码/);
  view.el("mailAppleCode").value = "123456";
  await view.click("loginIcloud");
  assert.equal(view.el("mailCloudKeepSignedIn").checked, true);
  assert.equal(view.el("mailCloudChina").checked, true);
  assert.equal(view.el("mailApplePassword").value, "");
  await view.click("close");
  await view.click("cloudLogin:owner");
  assert.equal(view.el("mailCloudKeepSignedIn").checked, false);
  assert.equal(view.el("mailCloudGlobal").checked, true);
  await start();
  await view.click("cloudLogin:another");
  assert.equal(view.el("mailCloudKeepSignedIn").checked, false);
  assert.equal(view.el("mailCloudGlobal").checked, true);
  assert.equal(view.el("mailApplePassword").value, "");
  await start();
  assert.deepEqual(view.calls.at(-1).login, { mode: "signIn", password: "fixture", china: true, keepSignedIn: true });
  view.el("mailAppleCode").value = "123456";
  await view.click("loginIcloud");
  assert.equal(view.el("mailDialog").open, false);
  assert.ok(!view.calls.some(r => r.action === "syncPreview"));
  await view.click("cloudLogin:another");
  assert.equal(view.el("mailCloudKeepSignedIn").checked, false);
  view.api.close();
});

test("iCloud 重新登录期间迟到的过期通知不能覆盖新会话或丢失其他任务状态", async () => {
  let release;
  const cloud = { ...account, service: "ICLOUD", serviceStatus: "READY", cloudPending: true };
  const view = fixture({
    data: { accounts: [cloud], aliases: [], capabilities: { sync: true } },
    handle: {
      snapshot: async ({ summaryOnly }) => {
        const data = structuredClone(view.store);
        if (summaryOnly) {
          delete data.aliases;
          if (!release) await new Promise(done => { release = done; });
        }
        return data;
      },
      icloudLogin: () => {
        cloud.serviceStatus = "READY";
        cloud.cloudPending = false;
        return { status: "LOGGED_IN", region: "CN" };
      },
    }
  });
  await view.api.open();
  await view.click("cloudLogin:owner");
  cloud.serviceStatus = "REAUTH";
  view.notify("REAUTH", "ICLOUD_SESSION");
  view.advance(150);
  await tick();
  view.el("mailApplePassword").value = "fixture-password";
  const login = view.click("loginIcloud");
  await tick();
  release();
  await login;
  await tick();
  assert.match(view.body(), /已登录/);
  assert.doesNotMatch(view.body(), /需重新登录|待验证|剩余 60 分钟/);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "snapshot", "icloudLogin", "snapshot"]);
  view.api.close();
});

test("iCloud 不再使用本地截止时间，睡眠唤醒和旧时间戳都不会让会话失效", async () => {
  const cloud = { ...account, service: "ICLOUD", cloudExpiresAt: Date.now() + 86400000 };
  const view = fixture({ data: { accounts: [cloud], aliases: [], capabilities: { sync: true } } });
  await view.api.open();
  const writes = view.el("mailWork").writes;
  view.resumeAfter(86400000 - 15 * 60000);
  assert.doesNotMatch(view.el("cloudStatus-owner").html, /剩余 15 分钟/);
  view.resumeAfter(48 * 3600000);
  assert.match(view.body(), /更新登录/);
  assert.doesNotMatch(view.body(), /登录已过期|重新登录|剩余|data-mail="sync:owner" disabled/);
  assert.match(view.body(), /已登录/);
  assert.deepEqual(view.calls, [{ action: "snapshot" }]);
  assert.equal(view.el("mailWork").writes, writes);
  assert.equal(view.timers.size, 0);
  view.api.close();
});

test("iCloud 待验证时允许使用服务，通知合并读取本地最新状态，需重新登录时才锁定", async () => {
  const cloud = { ...account, service: "ICLOUD", cloudPending: true, cloudExpiresAt: 1 };
  const view = fixture({ data: { accounts: [cloud], aliases: [], capabilities: { icloud: true, sync: true } } });
  await view.api.open();
  assert.match(view.body(), /待验证/);
  assert.doesNotMatch(view.body(), /data-mail="(?:sync|schedule):owner" disabled/);
  await view.click("newAlias:owner");
  assert.equal(view.el("create").disabled, false);
  cloud.serviceStatus = "REAUTH";
  for (let i = 0; i < 4; i++) view.notify("REAUTH", "ICLOUD_SESSION");
  await view.flushSearch();
  await tick();
  assert.equal(view.el("create").disabled, true);
  await view.click("close");
  assert.match(view.body(), /需重新登录/);
  assert.match(view.body(), /data-mail="sync:owner" disabled/);
  await view.click("sync:owner");
  cloud.serviceStatus = "READY";
  cloud.cloudPending = false;
  view.notify("READY", "ICLOUD_SESSION");
  await view.flushSearch();
  await tick();
  assert.match(view.body(), /已登录/);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "snapshot", "snapshot"]);
  view.api.close();
  assert.equal(view.timers.size, 0);
});

test("隐私邮箱工具栏不显示 iCloud 登录和拉取，主邮箱卡片仍保留两个操作", async () => {
  for (const serviceStatus of ["REAUTH", "READY", "PENDING"]) {
    const cloud = { ...account, service: "ICLOUD", serviceStatus };
    const privacy = { ...aliases[0], service: "ICLOUD" };
    const view = fixture({ data: {
      accounts: [netease, cloud], aliases: [ownAddress, privacy], capabilities: { icloud: true, sync: true },
    } });
    await view.openInbox();
    for (const action of ["alias:0", "alias:1", "removed"]) {
      await view.click(action);
      if (action === "alias:1") assert.equal(view.calls.at(-1).aliasId, privacy.id);
      assert.doesNotMatch(view.body(), /data-mail="(?:cloudLogin:|sync:|quickPull")/);
      assert.match(view.body(), /data-mail="jobs"/);
      assert.match(view.body(), /data-mail="newAlias"/);
    }
    await view.click("masters");
    assert.match(view.body(), /data-mail="cloudLogin:owner"/);
    assert.match(view.body(), /data-mail="sync:owner"/);
    assert.ok(!view.calls.some(c => ["icloudLogin", "syncPreview"].includes(c.action)));
    view.api.close();
  }
});

test("多个 iCloud 账户从各自主邮箱卡片登录和拉取，切换和刷新不会发送清单请求",async()=>{
  const cloud={...account,service:"ICLOUD",serviceStatus:"READY"};
  const other={...cloud,id:"another",email:"other@example.com",serviceStatus:"PENDING"};
  const view=fixture({data:{accounts:[cloud,other],capabilities:{sync:true}},handle:{
    icloudLogin:()=>{ other.serviceStatus = "READY"; return {status:"LOGGED_IN",region:"CN"}; },
    syncPreview:()=>({previewId:"ok",rows:[],added:0}),
    importCancel:()=>null
  }});
  await view.api.open();
  await view.api.refresh();
  await view.click("masters");
  await view.click("inbox");
  assert.doesNotMatch(view.body(),/quickPull|拉取隐私邮箱|cloudLogin:/);
  await view.click("masters");
  assert.match(view.body(),/data-mail="sync:another" disabled/);
  await view.click("cloudLogin:another");
  view.el("mailApplePassword").value="fixture";
  await view.click("loginIcloud");
  assert.equal(view.el("mailDialog").open,false);
  assert.match(view.body(),/data-mail="sync:another"(?! disabled)/);
  assert.equal(view.calls.filter(c=>c.action==="syncPreview").length,0);
  await view.click("sync:another");
  assert.deepEqual(view.calls.filter(c=>c.action==="syncPreview").map(c=>c.accountId),["another"]);
  view.api.close();
});

test("iCloud 手动拉取失败保留会话，手动重试不带凭据，Apple 登录专用地址单列", async () => {
  let serial = 0, attempts=0;
  const cloud = { ...account, service: "ICLOUD", serviceStatus: "READY" };
  const special = { state: "APPLE_RELAY", email: "demo@privaterelay.appleid.com", message: "仅用于通过 Apple 登录，不导入" };
  const view = fixture({
    randomUUID: () => "pull-" + (++serial),
    data: { accounts: [cloud], aliases: [], capabilities: { sync: true } },
    handle: {
      syncPreview: () => {
        if (!attempts++) return {status:"LIST_ERROR",message:"读取失败 <img>"};
        return { previewId: "verified", rowCount: 752, added: 750, appleRelay: 2, invalid: 0,
          lastPullAt:1700000000000, duplicates: 0, conflicts: 0, rows: [{ email: "demo@icloud.com", state: "NEW" }] };
      },
      importPage: () => [special],
      importCancel: () => null,
    }
  });
  await view.api.open();
  await view.click("sync:owner");
  assert.match(view.el("mailDialog").html, /读取失败 &lt;img&gt;/);
  assert.match(view.el("mailDialog").html, /已登录/);
  assert.doesNotMatch(view.el("mailDialog").html, /mailApplePassword|mailAppleCode/);
  view.advance(30000);
  assert.equal(attempts,1);
  await view.click("sync:owner");
  assert.match(view.el("mailDialog").html, /Apple 登录专用 2/);
  assert.match(view.el("mailDialog").html, /保存 750 个新地址/);
  await view.click("cloudFilter:APPLE_RELAY");
  assert.match(view.el("mailDialog").html, /demo@privaterelay\.appleid\.com/);
  assert.match(view.el("mailDialog").html, /不导入/);
  assert.equal(view.calls.find(c => c.action === "importPage").filter, "APPLE_RELAY");
  await view.click("close");
  await view.click("masters");
  assert.doesNotMatch(view.body(), /暂无记录/);
  const calls = view.calls.filter(c => c.action === "syncPreview");
  assert.equal(calls.length,2);
  assert.ok(calls.every(c=>Object.keys(c).sort().join(",")==="accountId,action,requestId"));
  assert.notEqual(calls[0].requestId, calls[1].requestId);
  assert.ok(!view.calls.some(c => c.action === "syncApply" || c.action === "icloudLogin"));
  view.api.close();
});

test("QQ 直收支持收取、等待、GPT 匹配，与 Duck 授权和子地址独立", async () => {
  const qq = { ...account, email: "studio@qq.com", serviceStatus: "PENDING" };
  const direct = { ...qq, accountId: qq.id };
  const view = fixture({
    data: { accounts: [qq], aliases: [direct, ...aliases] },
    handle: { receive: () => ({}), waitForMail: () => ({}) },
  });
  await view.api.open({ accounts: [qq] });
  assert.match(view.body(), /3 个[\s\S]*查看地址/);
  await view.click("of:owner");
  assert.match(view.body(), /QQ · 主邮箱直收[\s\S]*已匹配账号/);
  assert.doesNotMatch(view.body(), /编辑隐私地址/);
  for (const action of ["receive", "waitForMail"]) {
    await view.click(action);
    assert.equal(view.calls.find(r => r.action === action)?.aliasId, qq.id);
  }
  await view.click("alias:1");
  assert.match(view.body(), /Duck · 转发至 studio@qq\.com/);
  view.api.context({ privacy: true, accounts: [qq] });
  assert.doesNotMatch(view.body(), /studio@|开发|first@example|已匹配账号/);
  view.api.close();
});

test("网易 163 的 Duck 授权与 IMAP 分开，子地址等待不出现 QQ 补收说明", async () => {
  const view = fixture({
    data: { accounts: [netease], aliases: [ownAddress, { ...aliases[0], accountId: netease.id }] },
    handle: { authorize: () => ({ message: "配置成功" }) },
  });
  await view.api.open();
  assert.match(view.body(), /data-mail="service:n163"/);
  await view.click("service:n163");
  assert.match(view.el("mailDialog").html, /Duck 授权令牌/);
  assert.doesNotMatch(view.el("mailDialog").html, /客户端授权码/);
  view.el("mailSecret").value = "test-only";
  await view.click("verify");
  assert.deepEqual(view.calls.find(r => r.action === "authorize"),
    { action: "authorize", accountId: "n163", channel: "SERVICE", secret: "test-only" });
  await view.click("close");
  await view.click("of:n163");
  await view.click("alias:1");
  view.store.jobs = [{ id: "wait", kind: "RECEIVE", accountId: netease.id, aliasId: aliases[0].id,
    state: "RUNNING", wait: { deadline: Date.now() + 60000, mode: "PUSH" } }];
  await view.api.refresh();
  assert.match(view.body(), /Duck · 转发至 studio@163\.com[\s\S]+正在等待新邮件/);
  assert.doesNotMatch(view.body(), /POP3/);
  view.api.close();
});

const cloudOwner = { ...account, id: "apple", email: "test@icloud.com", service: "ICLOUD" };
const allProviders = [account, netease, cloudOwner];
for (const master of allProviders) {
  test(master.service + " 未授权也可以添加已有隐私邮箱，主邮箱和模式正确预选", async () => {
    const view = fixture({
      data: { accounts: allProviders.map(m => ({ ...m, serviceStatus: "PENDING" })),
        aliases: [], capabilities: { icloud: true, sync: true, duck: true } },
      handle: { saveAlias: r => {
        view.store.aliases = [{ ...aliases[0], accountId: r.accountId, email: r.email }];
        return { id: aliases[0].id };
      } },
    });
    await view.api.open();
    assert.ok(view.body().includes('data-mail="newAlias:' + master.id + '"'));
    await view.click("newAlias:" + master.id);
    assert.match(view.el("mailDialog").html, /创建新地址[\s\S]*添加已有地址/);
    assert.equal(view.el("mailOwner").value, master.id);
    assert.equal(view.el("create").disabled, true);
    const cloud = master.service === "ICLOUD";
    assert.match(view.el("mailCreateNote").html, cloud ? /cloudLogin:apple/ : /Duck/);
    await view.click("aliasMode:existing");
    assert.equal(view.el("mailAmount").hidden, true);
    assert.equal(view.el("create").disabled, false);
    const email = cloud ? "test1@icloud.com" : "sample@duck.com";
    view.el("mailEmail").value = email;
    view.el("mailLabel").value = " 开发 ";
    await view.click("create");
    assert.deepEqual(view.calls.find(r => r.action === "saveAlias"),
      { action: "saveAlias", accountId: master.id, email, label: "开发" });
    assert.ok(!view.calls.some(r => ["receive", "syncPreview", "create"].includes(r.action)));
    view.api.close();
  });

  test(master.service + " 授权后支持批量创建 1 至 100 个及保存定时计划，不自动拉取", async () => {
    const view = fixture({
      data: { accounts: [{ ...master, serviceStatus: "READY" }], aliases: [],
        capabilities: { icloud: true, sync: true, duck: true } },
      handle: { create: () => ({ jobId: "created" }), schedulePreview: () => ({ times: [10,20,30] }),
        saveSchedule: () => ({}) },
    });
    await view.api.open();
    const cloud = master.service === "ICLOUD";
    if (cloud) assert.match(view.body(), /cloudLogin:apple[\s\S]+sync:apple/);
    assert.ok(view.body().includes('data-mail="schedule:' + master.id + '"'));
    await view.click("newAlias:" + master.id);
    assert.match(view.el("mailCreateNote").html, cloud ? /iCloud/ : /Duck/);
    assert.equal(view.el("mailCountInput").valueAsNumber, 1);
    for (const n of [0, 101, 1.5, 1, 100]) {
      view.el("mailCountInput").valueAsNumber = n;
      view.input("mailCountInput", String(n));
      assert.equal(view.el("create").disabled, ![1, 100].includes(n));
    }
    view.el("mailLabel").value = "旅行";
    await view.click("create");
    assert.deepEqual(view.calls.find(r => r.action === "create"),
      { action: "create", accountId: master.id, label: "旅行", count: 100, requestId: "test-request-id" });
    await view.click("close");
    await view.click("schedule:" + master.id);
    assert.match(view.el("mailDialog").html, cloud ? /iCloud/ : /Duck 别名服务/);
    await view.flushSearch();
    await view.click("saveSchedule");
    assert.deepEqual(view.calls.find(r => r.action === "saveSchedule"),
      { action: "saveSchedule", accountId: master.id, cron: "0 0 9 * * *", zone: "Asia/Shanghai",
        count: 1, revision: 0, enabled: true });
    assert.ok(!view.calls.some(r => ["syncPreview", "authorize", "icloudLogin", "receive"].includes(r.action)));
    view.api.close();
  });
}

test("服务筛选区分 QQ 直收和转发至 QQ、163 的 Duck 地址", async () => {
  const qq = { ...account, accountId: account.id, direct: true };
  const view = fixture({ data: { accounts: [account, netease],
    aliases: [qq, ownAddress, aliases[0], { ...aliases[1], accountId: netease.id }] } });
  await view.openInbox();
  await view.click("filters");
  assert.match(view.el("mailDialog").html, /QQ（主邮箱本身）/);
  view.el("mailService").value = "DUCK";
  await view.click("applyFilters");
  assert.match(view.body(), /共 2 个地址/);
  await view.click("filters");
  view.el("mailService").value = "QQ";
  await view.click("applyFilters");
  assert.match(view.body(), /共 1 个地址[\s\S]*QQ · 主邮箱直收/);
  view.api.close();
});

test("已有地址不能重复登记直收地址或重新导入已移除地址，切换方式保留输入", async () => {
  const view = fixture({ data: { aliases: [{ ...account, accountId: account.id }, { ...aliases[0], deletedAt: 10 }] } });
  await view.api.open();
  await view.click("newAlias:owner");
  await view.click("aliasMode:existing");
  view.el("mailEmail").value = account.email.toUpperCase();
  await view.click("aliasMode:create");
  assert.equal(view.el("mailExisting").hidden, true);
  await view.click("aliasMode:existing");
  assert.equal(view.el("mailEmail").value, account.email.toUpperCase());
  await view.click("create");
  assert.match(view.el("mailError").html, /直收/);
  view.el("mailEmail").value = aliases[0].email;
  await view.click("create");
  assert.match(view.el("mailError").html, /已移除.*恢复/);
  assert.equal(view.calls.some(r => r.action === "saveAlias"), false);
  view.api.close();
});

test("iCloud 会话过期后可暂停旧计划，不能在未登录时启用计划", async () => {
  const schedule = { revision: 8, enabled: true, cron: "0 0 9 * * *", zone: "Asia/Shanghai", count: 2 };
  const view = fixture({
    data: { accounts: [{ ...cloudOwner, schedule, serviceStatus: "REAUTH" }], capabilities: { sync: true, icloud: true } },
    handle: { schedulePreview: () => ({ times: [10, 20, 30] }), saveSchedule: () => ({}) },
  });
  await view.api.open();
  await view.click("schedule:apple");
  await view.flushSearch();
  assert.match(view.el("mailPlanInfo").html, /登录/);
  assert.equal(view.el("saveSchedule").disabled, true);
  view.el("mailPlanSwitch").checked = false;
  view.change("mailPlanSwitch");
  assert.equal(view.el("saveSchedule").disabled, false);
  await view.click("saveSchedule");
  assert.deepEqual(view.calls.find(r => r.action === "saveSchedule"),
    { action: "saveSchedule", accountId: cloudOwner.id, ...schedule, enabled: false });
  view.api.close();
});

const removalPreview = ({ items }) => ({ items: items.map((r, i) => ({
  ...r, messages: i + 3, withAttachments: i + 1, stamp: "content-" + r.id,
})) });
const ref = ({ id, revision }) => ({ id, revision });
const directQQ = { ...account, accountId: account.id };

function pickAliasPage(view, checked = true) {
  view.el("mailAliasPickAll").checked = checked;
  view.change("mailAliasPickAll");
}

const pickedAliasIds = view => view.el("aliasList").boxes.filter(box => box.checked).map(box => box.dataset.aliasPick);

test("本页勾选和移除只影响独立隐私地址，确认展示完整损失范围并原样提交内容标识", async () => {
  const view = fixture({
    data: { accounts: [account, netease], aliases: [directQQ, ownAddress, ...aliases] },
    handle: {
      aliasRemovalPreview: removalPreview,
      removeAliases: ({ items }) => {
        view.store.aliases = view.store.aliases.map(a =>
          items.some(r => r.id === a.id) ? { ...a, deletedAt: 700, revision: a.revision + 1 } : a);
        return { results: items.map(({ id }) => ({ id, state: "OK" })) };
      },
    },
  });
  await view.openInbox({ accounts: [aliases[1]] });
  assert.match(view.body(), /data-mail="removed"/);
  assert.doesNotMatch(view.body(), /data-mail="removeAlias:[01]"|data-alias-pick="(owner|n163)"/);
  assert.match(view.body(), /直收主地址受保护/);
  for (const action of ["editAlias", "removeAlias:0", "removeAlias:1", "enableAlias", "restoreAlias:0"])
    await view.click(action);
  assert.equal(view.el("mailDialog").open, false);
  const counts = view.calls.length;
  pickAliasPage(view);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(2\)/);
  assert.equal(view.calls.length, counts);
  await view.click("changePickedAliases");
  const preview = { action: "aliasRemovalPreview", items: aliases.map(ref) };
  assert.deepEqual(view.calls.at(-1), preview);
  const html = view.el("mailDialog").html;
  assert.match(html, /永久删除 7 封本地邮件.*3 封含附件/);
  assert.match(html, /first@example\.test.*3 封.*second@example\.test.*4 封/s);
  assert.match(html, /内嵌图片.*附件/);
  assert.match(html, /1 个.*GPT 账号/);
  assert.match(html, /服务器.*另存.*转发/s);
  assert.doesNotMatch(html, /content-alias|studio@163.com/);
  assert.match(html, /class="dialog-foot".*取消.*confirmRemove/s);
  await view.click("confirmRemove");
  assert.deepEqual(view.calls.filter(r => r.action === "removeAliases"),
    [{ action: "removeAliases", items: removalPreview(preview).items }]);
  assert.doesNotMatch(view.body(), /first@example\.test|second@example\.test/);
  assert.match(view.body(), /已移除 2/);
  assert.match(view.el("mailTip").html, /已移除 2 个.*7 封/);
  assert.equal(view.calls.some(r => r.action === "change"), false);
  view.api.close();
});

test("翻页保留已选地址，单条移除不捎带跨页勾选，搜索和清除筛选重置所有选择", async () => {
  const rows = Array.from({ length: 54 }, (_, i) => ({ ...aliases[0], id: "a" + i, email: "alias" + i + "@duck.com" }));
  const view = fixture({ data: { aliases: rows }, handle: { aliasRemovalPreview: removalPreview } });
  await view.openInbox();
  assert.match(view.body(), /data-mail="removeAlias:1"/);
  pickAliasPage(view);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(50\)/);
  await view.click("aliasPage:1");
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(50\)/);
  assert.match(view.el("mailAliasSelection").html, /其他页已选 50 个/);
  assert.equal(view.el("mailAliasPickAll").indeterminate, false);
  view.pickAlias("a50", true);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(51\)/);
  assert.equal(view.el("mailAliasPickAll").indeterminate, true);
  await view.click("removeAlias:1");
  assert.deepEqual(view.calls.at(-1), { action: "aliasRemovalPreview", items: [ref(rows[51])] });
  await view.click("close");
  await view.click("changePickedAliases");
  assert.deepEqual(view.calls.at(-1), { action: "aliasRemovalPreview", items: rows.slice(0, 51).map(ref) });
  await view.click("close");
  view.input("aliasQuery", "alias5");
  // 在搜索防抖结束前点击移除，也不能对之前各页的选择发起预览。
  await view.click("changePickedAliases");
  assert.equal(view.el("mailDialog").open, false);
  await view.flushSearch();
  await view.click("changePickedAliases");
  assert.equal(view.el("mailDialog").open, false);
  view.pickAlias("a50", true);
  await view.click("clearFilters");
  assert.doesNotMatch(view.el("mailAliasSelection").html, /移除所选 \(/);
  assert.equal(view.calls.some(r => r.action === "removeAliases"), false);
  view.api.close();
});

test("全选和取消全选只影响本页，快速折返保留跨页勾选，取消选择清空所有页", async () => {
  const view = fixture({ data: { aliases: pageAddresses(52) } });
  await view.openInbox();
  view.pickAlias("p12", true);
  await view.click("aliasPage:1");
  assert.deepEqual(pickedAliasIds(view), []);
  assert.equal(view.el("mailAliasPickAll").indeterminate, false);
  view.pickAlias("p51", true);
  // 此时跨页总数恰好等于末页行数，不能误判末页全选。
  assert.equal(view.el("mailAliasPickAll").checked, false);
  assert.equal(view.el("mailAliasPickAll").indeterminate, true);
  pickAliasPage(view);
  assert.deepEqual(pickedAliasIds(view), ["p50", "p51"]);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(3\)/);
  await view.click("aliasPage:0");
  assert.deepEqual(pickedAliasIds(view), ["p12"]);
  assert.equal(view.el("mailAliasPickAll").indeterminate, true);
  await view.click("aliasPage:1");
  assert.equal(view.el("mailAliasPickAll").checked, true);
  assert.equal(view.el("mailAliasPickAll").indeterminate, false);
  pickAliasPage(view, false);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(1\)/);
  assert.deepEqual(pickedAliasIds(view), []);
  view.pickAlias("p50", true);
  await view.click("clearAliasPicked");
  assert.deepEqual(pickedAliasIds(view), []);
  await view.click("aliasPage:0");
  await view.flushSearch();
  assert.deepEqual(pickedAliasIds(view), []);
  assert.doesNotMatch(view.el("mailAliasSelection").html, /移除所选 \(/);
  view.api.close();
});

for (const restore of [false, true]) {
  test(`跨页批量${restore ? "恢复" : "移除"}按列表顺序核对并提交所有所选地址，排除直收`, async () => {
    const rows = [directQQ, ...pageAddresses(53)].map(a => ({ ...a, deletedAt: restore ? 7 : 0 }));
    const action = restore ? "change" : "removeAliases";
    const view = fixture({ data: { aliases: rows }, handle: {
      aliasRemovalPreview: removalPreview,
      [action]: ({ items }) => {
        const changed = new Set(items.map(item => item.id));
        view.store.aliases = rows.map(a => changed.has(a.id) ? { ...a, deletedAt: restore ? 0 : 7 } : a);
        return { results: items.map(({ id }) => ({ id, state: "OK" })) };
      },
    } });
    await view.openInbox();
    if (restore) await view.click("removed");
    await view.click("aliasPage:1");
    pickAliasPage(view);
    await view.click("aliasPage:0");
    pickAliasPage(view);
    assert.equal(view.el("mailAliasPickAll").checked, true);
    assert.match(view.el("mailAliasSelection").html, /所选 \(53\)/);
    await view.click("changePickedAliases");
    const items = rows.slice(1).map(ref);
    const preview = { action: "aliasRemovalPreview", items };
    assert.deepEqual(history(view, "aliasRemovalPreview"), restore ? [] : [preview]);
    assert.match(view.el("mailDialog").html, /53 个隐私地址[\s\S]*address0@example\.test[\s\S]*address52@example\.test/);
    assert.equal(history(view, action).length, 0);
    await view.click(restore ? "confirmRestore" : "confirmRemove");
    assert.deepEqual(history(view, action), [restore ? { action, operation: "restore", items } :
      { action, items: removalPreview(preview).items }]);
    assert.doesNotMatch(view.el("mailAliasSelection").html, /所选 \(/);
    view.api.close();
  });
}

test("地址刷新后按 ID 保留各页仍可操作的勾选，排除已被其他任务移除的地址", async () => {
  const rows = pageAddresses(55);
  const view = fixture({ data: { aliases: rows }, handle: { aliasRemovalPreview: removalPreview } });
  await view.openInbox();
  view.pickAlias("p0", true);
  view.pickAlias("p1", true);
  await view.click("aliasPage:1");
  view.pickAlias("p50", true);
  view.store.aliases = [{ ...rows[0], id: "new", email: "new@example.test" }, { ...rows[0], deletedAt: 15 }, ...rows.slice(1)];
  await view.api.refresh();
  assert.deepEqual(pickedAliasIds(view), ["p50"]);
  await view.click("changePickedAliases");
  assert.deepEqual(history(view, "aliasRemovalPreview"), [{ action: "aliasRemovalPreview", items: [ref(rows[1]), ref(rows[50])] }]);
  view.api.close();
});

test("跨页勾选超过 500 时阻止本次全选或单选，保留原选择，仍可取消本页", async () => {
  const view = fixture({ data: { aliases: pageAddresses(504) } });
  await view.openInbox();
  for (let page = 0; page < 10; page++) {
    pickAliasPage(view);
    await view.click("aliasPage:" + (page + 1));
  }
  for (const select of [() => pickAliasPage(view), () => view.pickAlias("p500", true)]) {
    view.el("mailTip").replaceChildren();
    select();
    assert.match(view.el("mailTip").html, /500/);
    assert.deepEqual(pickedAliasIds(view), []);
    assert.equal(view.el("mailAliasPickAll").checked, false);
    assert.match(view.el("mailAliasSelection").html, /移除所选 \(500\)/);
  }
  await view.click("aliasPage:9");
  assert.equal(pickedAliasIds(view).length, 50);
  pickAliasPage(view, false);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(450\)/);
  pickAliasPage(view);
  view.pickAlias("p499", false);
  await view.click("aliasPage:10");
  pickAliasPage(view);
  assert.deepEqual(pickedAliasIds(view), []);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(499\)/);
  view.pickAlias("p500", true);
  assert.deepEqual(pickedAliasIds(view), ["p500"]);
  assert.match(view.el("mailAliasSelection").html, /移除所选 \(500\)/);
  assert.equal(history(view, "aliasRemovalPreview").length, 0);
  view.api.close();
});

test("已移除支持单条、批量恢复，跳过直收和已移除主邮箱，不读取旧邮件或自动收件", async () => {
  const removed = aliases.map(a => ({ ...a, deletedAt: 12, revision: 9 }));
  const view = fixture({
    data: { accounts: [account, { ...netease, deletedAt: 15 }],
      aliases: [directQQ, ...removed, { ...ownAddress, deletedAt: 15 },
        { ...aliases[1], id: "orphan", email: "other@duck.com", accountId: netease.id, deletedAt: 12 }] },
    handle: {
      change: ({ items }) => {
        view.store.aliases = view.store.aliases.map(a => items.some(r => r.id === a.id) ? { ...a, deletedAt: 0 } : a);
        return { results: items.map(({ id }) => ({ id, state: "OK" })) };
      },
    },
  });
  await view.openInbox();
  view.calls.length = 0;
  await view.click("removed");
  assert.match(view.body(), /恢复地址/);
  assert.doesNotMatch(view.body(), /data-mail="restoreAlias:2"|data-alias-pick="(n163|orphan)"|历史邮件仍可查看/);
  await view.click("restoreAlias:1");
  assert.match(view.el("mailDialog").html, /second@example\.test/);
  assert.doesNotMatch(view.el("mailDialog").html, /first@example\.test/);
  await view.click("close");
  pickAliasPage(view);
  await view.click("changePickedAliases");
  assert.match(view.el("mailDialog").html, /仅恢复 2 个隐私地址/);
  assert.match(view.el("mailDialog").html, /已删除.*邮件.*图片.*附件.*无法找回/);
  assert.equal(view.calls.some(r => r.action === "messages"), false);
  await view.click("confirmRestore");
  assert.deepEqual(view.calls.filter(r => r.action === "change"), [
    { action: "change", operation: "restore", items: removed.map(ref) },
  ]);
  assert.match(view.el("mailTip").html, /已恢复 2 个.*邮件不会恢复/);
  assert.equal(view.calls.some(r => ["receive", "waitForMail", "syncPreview", "removeAliases"].includes(r.action)), false);
  view.api.close();
});

test("编辑页和行内移除共用预览，部分失败逐个显示，旧正文和勾选立即失效", async () => {
  const view = fixture({
    data: { aliases: structuredClone(aliases) },
    handle: {
      aliasRemovalPreview: removalPreview, detail: () => ({ body: "即将被移除的正文" }),
      removeAliases: () => {
        view.store.aliases[0].deletedAt = 7;
        return { results: [{ id: "alias-a", state: "OK" },
          { id: "alias-b", state: "FAILED", message: "邮件已变化，请重新核对 <b>" }] };
      },
    },
  });
  await view.openInbox();
  await view.click("editAlias");
  await view.click("removeAlias");
  assert.deepEqual(view.calls.at(-1), { action: "aliasRemovalPreview", items: [ref(aliases[0])] });
  await view.click("close");
  await view.click("read:0");
  assert.match(view.body(), /即将被移除的正文/);
  pickAliasPage(view);
  await view.click("changePickedAliases");
  await view.click("confirmRemove");
  assert.match(view.el("mailDialog").html, /second@example\.test.*邮件已变化，请重新核对 &lt;b&gt;/s);
  assert.doesNotMatch(view.body(), /即将被移除的正文|first@example\.test/);
  assert.doesNotMatch(view.el("mailAliasSelection").html, /移除所选 \(/);
  await view.click("close");
  await view.click("changePickedAliases");
  assert.equal(view.el("mailDialog").open, false);
  assert.equal(view.calls.filter(r => r.action === "removeAliases").length, 1);
  view.api.close();
});

test("预览迟到、打码、只读或预览与请求地址不符时不允许移除", async () => {
  let done;
  const view = fixture({ handle: { aliasRemovalPreview: () => new Promise(resolve => { done = resolve; }) } });
  await view.openInbox();
  assert.match(view.body(), /data-alias-pick=/);
  const preview = view.click("removeAlias:1");
  await view.click("close");
  done(removalPreview({ items: [ref(aliases[1])] }));
  await preview;
  assert.equal(view.el("mailDialog").open, false);
  const wrong = view.click("removeAlias:0");
  done(removalPreview({ items: [ref(aliases[1])] }));
  await wrong;
  assert.doesNotMatch(view.el("mailDialog").html, /confirmRemove/);
  await view.click("close");
  const pending = view.click("removeAlias:1");
  view.api.context({ privacy: true });
  done(removalPreview({ items: [ref(aliases[1])] }));
  await pending;
  assert.doesNotMatch(view.body() + view.el("mailDialog").html, /example\.test|开发|data-alias-pick|removeAlias:|confirmRemove/);
  assert.equal(view.calls.some(r => r.action === "removeAliases"), false);
  view.api.close();
  const readonly = fixture({ data: { readOnly: true } });
  await readonly.openInbox();
  assert.doesNotMatch(readonly.body(), /data-alias-pick|removeAlias:|mailAliasPickAll/);
  await readonly.click("removeAlias:1");
  assert.equal(readonly.calls.some(r => r.action === "aliasRemovalPreview"), false);
  readonly.api.close();
});

test("iCloud 创建结果待核实时同时展示候选地址和失败详情，打码后清空", async () => {
  const job = { id: "cloud-create", kind: "CREATE_ALIAS", state: "UNKNOWN", accountId: "apple",
    items: [{ ordinal: 1, state: "UNKNOWN", email: "candidate@icloud.com", error: "确认失败 <核对>" }] };
  const view = fixture({ data: { accounts: [cloudOwner], jobs: [job] } });
  await view.api.open();
  await view.click("jobs");
  await view.click("job:cloud-create");
  assert.match(view.el("mailDialog").html, /candidate@icloud.com.*确认失败 &lt;核对&gt;/s);
  view.api.context({ privacy: true });
  assert.doesNotMatch(view.el("mailDialog").html + view.body(), /candidate|确认失败/);
  view.api.close();
});

test("QQ 和 163 添加时明确自动直收，iCloud 与收件授权分开提示", async () => {
  const view = fixture();
  await view.api.open();
  await view.click("newMain");
  assert.match(view.el("mailDialog").html, /自动.*直收.*Duck/);
  view.provider("ICLOUD");
  assert.match(view.el("mailSettings").html, /iCloud/);
  assert.match(view.el("mailSettings").html, /IMAP 登录邮箱直收.*分别授权/);
  assert.doesNotMatch(view.el("mailSettings").html, /Duck/);
  view.provider("NETEASE163");
  assert.match(view.el("mailSettings").html, /自动.*直收/);
  view.api.close();
});

test("快照加载中清除筛选时不恢复旧地址，窄窗口也只预读新首页", async () => {
  let finish;
  let count = 0;
  const view = fixture({
    handle: {
      snapshot: () => {
        const data = structuredClone(view.store);
        if (++count === 2) return new Promise(done => { finish = () => done(data); });
        return data;
      },
    },
  });
  view.root.clientWidth = 610;
  await view.openInbox();
  await view.click("alias:1");
  await view.click("aliases");
  view.calls.length = 0;
  const old = view.api.refresh();
  await tick();
  const clearing = view.click("clearFilters");
  view.store.aliases = [{ ...aliases[1], id: "new", email: "new@duck.com" }];
  finish();
  await Promise.all([old, clearing]);
  assert.match(view.body(), /new@duck\.com/);
  assert.doesNotMatch(view.body(), /example\.test/);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "snapshot", "unreadCounts", "messages"]);
  assert.equal(view.calls.at(-1).aliasId, "new");
  await view.click("alias:0");
  assert.equal(view.calls.filter(r => r.action === "messages").length, 1);
  view.api.close();
});

test("移除后切换打码会刷新本机数据，无旧正文、详情或错误信息泄漏", async () => {
  let finish;
  const view = fixture({ data: { aliases: structuredClone(aliases) }, handle: {
    aliasRemovalPreview: removalPreview, removeAliases: () => new Promise(done => { finish = done; }),
    detail: () => ({ body: "保密的正文" }),
  } });
  await view.openInbox();
  await view.click("read:0");
  await view.click("removeAlias:0");
  const remove = view.click("confirmRemove");
  await view.click("confirmRemove");
  view.api.context({ privacy: true });
  view.store.aliases[0].deletedAt = 1;
  finish({ results: [{ id: "alias-a", state: "OK", message: "first@example.test" }] });
  await remove;
  await tick();
  assert.equal(view.calls.filter(r => r.action === "removeAliases").length, 1);
  assert.equal(view.el("mailDialog").open, false);
  assert.doesNotMatch(view.body() + view.el("mailTip").html, /保密的正文|example\.test|开发/);
  view.api.context({ privacy: false });
  assert.doesNotMatch(view.body(), /first@example\.test|保密的正文/);
  assert.match(view.body(), /second@example\.test/);
  view.api.close();
});
