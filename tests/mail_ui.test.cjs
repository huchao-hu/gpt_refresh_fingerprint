// node --test tests/mail_ui.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = ["mail-model.js", "mail.js"].map(file => readFileSync(join(__dirname, "../ui", file), "utf8")).join("\n");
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

function fixture({ data = {}, handle = {} } = {}) {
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
      this.html = "";
      this.open = false;
      this.value = "";
    }
    set innerHTML(markup) {
      this.html = markup;
      for (const [, id] of markup.matchAll(/\bid="([\w-]+)"/g)) dom.set(id, new Element(id));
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
    querySelectorAll() {
      return [];
    }
    querySelector(selector) {
      if (selector === '[data-mail="saveMain"]') return dom.get("saveMain");
      return null;
    }
    checkValidity() {
      return this.value.includes("@");
    }
    contains() {
      return false;
    }
    setAttribute() {}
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
  dom.set("saveMain", new Element("saveMain"));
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
  const page = vm.createContext({
    Date: class extends Date { static now() { return now; } },
    window: { __TAURI__: { core, event } },
    document: { getElementById: el },
    crypto: { randomUUID: () => "test-request-id" },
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
    timers,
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
    input: (id, value) => root.events.get("input")({ target: { id, value, checked: value } }),
    provider: value => root.events.get("change")({ target: { name: "mailProvider", value, hasAttribute: () => false } }),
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

test("进入、刷新、任务通知只加载本机资料，离开释放监听与正文", async () => {
  const view = fixture();
  assert.equal(view.calls.length, 0);
  await view.api.open();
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
  await view.api.open({ accounts: [exact] });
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

test("按 GPT 账号筛选随本地快照更新，打码时清除关联条件，不主动收件", async () => {
  const view = fixture();
  await view.api.open({ accounts: [{ email: aliases[0].email }] });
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
  await view.api.open();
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
  const first = view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
  assert.match(view.body(), /等待新邮件.*收取新邮件/s);
  await view.click("waitForMail");
  const job = view.store.jobs[0];
  assert.equal(job.aliasId, "alias-a");
  assert.match(view.body(), /停止等待.*已开启推送/s);
  const calls = view.calls.length;
  assert.equal(view.el("mailCountdown").textContent, "01:00");
  view.advance(18000);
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
  await view.api.open();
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
  await view.api.open({privacy:true});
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
  await view.api.open();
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

test("窄窗口先选地址，折叠侧栏回到双栏，长列表只挂载当前页", async () => {
  const many = Array.from({ length: 110 }, (_, i) => ({
    ...aliases[0],
    id: "a" + i,
    email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  view.root.clientWidth = 664;
  await view.api.open();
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

test("任务通知合并读取摘要，手动刷新保留完整范围，跨页搜索读取对应未读数", async () => {
  const many = Array.from({ length: 10000 }, (_, i) => ({
    ...aliases[0], id: "a" + i, email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  await view.api.open();
  view.calls.length = 0;
  for (let i = 0; i < 12; i++) view.notify("RUNNING", "RECEIVE");
  await tick();
  assert.deepEqual(view.calls, [{ action: "snapshot", summaryOnly: true, knownAliases: { count: 10000, first: "a0" } }]);
  view.input("aliasQuery", "Alias9999@");
  await tick();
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
  await view.api.open();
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
  assert.match(view.body(),/fresh@duck.com/);
  assert.equal(view.calls.filter(r => r.action==="importApply").length,1);
  view.api.close();
});

test("导入预览按页加载，首个可配置主邮箱来自全部结果，关闭和打码释放预览", async () => {
  const view = fixture({
    handle: {
      importPreview: () => ({ previewId: "p", rowCount: 51, added: 51, firstEmail: "new@example.test", rows: [] }),
      importPage: () => [{ state: "NEW", kind: "ALIAS", email: "last@example.test" }],
      importCancel: () => null,
      importApply: () => ({ added: 51 }),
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
    handle: { importPreview: () => ({ alreadyImported: true, added: 4, duplicates: 1, rows: [] }) },
  });
  await view.api.open();
  await view.click("masters");
  await view.click("import");
  await view.click("preview");
  assert.match(view.el("mailDialog").html, /此资料包已导入/);
  assert.doesNotMatch(view.el("mailDialog").html, /applyPreview|确认导入/);
  assert.equal(
    view.calls.some(r => r.action === "importApply"),
    false
  );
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
  assert.match(view.el("mailDialog").html, /确认新的收件起点/);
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
  await view.api.open();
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
    await view.api.open();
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

test("163 只展示自身地址，管理和收件共用主邮箱，打码隐藏关联", async () => {
  const view = fixture({
    data: { accounts: [netease], aliases: [ownAddress] },
    handle: { saveAccount: () => ({ id: netease.id }), receive: () => ({ jobId: "task" }) },
  });
  await view.api.open({ accounts: [{ email: "STUDIO@163.COM" }] });
  assert.match(view.body(), /网易 163 · 主邮箱直收/);
  assert.match(view.body(), /已匹配账号/);
  assert.doesNotMatch(view.body(), /创建隐私邮箱|转发至|编辑隐私地址/);
  await view.click("manage:n163");
  assert.match(view.el("mailDialog").html, /主邮箱本身/);
  assert.doesNotMatch(view.el("mailDialog").html, /mailLogin|mailFolder|别名|定时/);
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
  assert.doesNotMatch(view.body(), /别名|添加地址|定时创建|同步预览/);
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
  assert.doesNotMatch(view.body() + view.letters(), /studio@|工作室|已匹配账号|报价单/);
  view.api.close();
});

test("添加 163 时只提交一次验证，校验失败不创建，成功后可直接查看隐私邮箱", async () => {
  let resolve, tries = 0;
  const view = fixture({
    data: { accounts: [], aliases: [] },
    handle: {
      add163() {
        if (++tries === 1) throw Error("客户端授权失败");
        return new Promise(done => { resolve = done; });
      },
    },
  });
  await view.api.open();
  await view.click("newMain");
  view.provider("NETEASE163");
  assert.match(view.el("mailSettings").html, /客户端授权码/);
  assert.doesNotMatch(view.el("mailSettings").html, /高级收件设置/);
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
    action: "add163", requestId: "test-request-id", email: netease.email, label: "工作室", secret: "fixture-next",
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
  assert.match(view.el("mailError").html, /该地址已存在/);
  assert.equal(tries, 2);
  assert.ok(view.calls.every(v => ["snapshot", "unreadCounts", "messages", "add163"].includes(v.action)));
  view.api.close();
});

test("验证 163 只响应本次任务进度，取消后忽略迟到的验证结果", async () => {
  let finish;
  const view = fixture({
    handle: {
      add163: () => new Promise(resolve => { finish = resolve; }),
      cancel: () => ({ stopping: true }),
    },
  });
  await view.api.open();
  await view.click("newMain");
  view.provider("NETEASE163");
  view.el("mailEmail").value = netease.email;
  view.el("mailSecret").value = "dummy";
  const adding = view.click("saveMain");
  const jobId = "verify163:test-request-id";
  assert.match(view.el("mailDialog").html, /取消验证/);
  const progress = id => view.listeners.forEach(fn => fn({ payload: { kind: "VERIFY_163", jobId: id, stage: "INBOX" } }));
  progress("old");
  assert.doesNotMatch(view.el("mailSteps").html, /正在读取/);
  progress(jobId);
  assert.match(view.el("mailSteps").html, /已连接[\s\S]*已验证[\s\S]*正在读取/);
  await view.click("close");
  assert.deepEqual(view.calls.at(-1), { action: "cancel", jobId });
  finish({ id: "discarded" });
  await adding;
  assert.equal(view.el("mailDialog").open, false);
  assert.deepEqual(view.calls.map(r => r.action), ["snapshot", "unreadCounts", "messages", "add163", "cancel"]);
  view.api.close();
});

test("混合邮箱的地址筛选支持 163，创建地址仅列出支持别名服务的主邮箱", async () => {
  const view = fixture({ data: { accounts: [account, netease], aliases: [ownAddress, ...aliases] } });
  await view.api.open();
  await view.click("filters");
  assert.match(view.el("mailDialog").html, /NETEASE163/);
  view.el("mailService").value = "NETEASE163";
  view.el("mailStatus").value = "normal";
  await view.click("applyFilters");
  assert.match(view.body(), /共 1 个地址/);
  assert.doesNotMatch(view.body(), /example.test/);
  await view.click("newAlias");
  assert.doesNotMatch(view.el("mailDialog").html, /studio@163.com/);
  assert.match(view.el("mailDialog").html, /owner@example.test/);
  view.api.close();
});

test("从已移除的 163 地址恢复时仅提交主邮箱的同一份记录", async () => {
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
  await view.api.open();
  await view.click("filters");
  view.el("mailStatus").value = "removed";
  await view.click("applyFilters");
  assert.match(view.body(), /恢复主邮箱/);
  await view.click("restore163");
  assert.match(view.el("mailDialog").html, /同时恢复/);
  await view.click("confirmRestore163");
  assert.deepEqual(view.calls.filter(v => v.action === "change"), [
    { action: "change", operation: "restore", items: [{ id: netease.id, revision: netease.revision }] },
  ]);
  assert.match(view.body(), /收取新邮件/);
  assert.equal(view.calls.some(v => v.action === "receive"), false);
  view.api.close();
});
