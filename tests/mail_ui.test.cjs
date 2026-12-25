// node --test tests/mail_ui.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");

const source = ["mail-model.js", "mail-view.js", "mail.js"].map(file => readFileSync(join(__dirname, "../ui", file), "utf8")).join("\n");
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
      if (selector === '[data-mail="saveSchedule"]') return dom.get("saveSchedule");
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
  dom.set("saveSchedule", new Element("saveSchedule"));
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
    change: id => root.events.get("change")({ target: { ...el(id), hasAttribute: () => false } }),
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
    await view.api.open();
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
  await view.api.open();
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
  assert.match(view.body(), /POP3/);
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

test("窄窗口从邮件返回同页地址恢复滚动，翻页后从顶部开始", async () => {
  const many = Array.from({ length: 150 }, (_, i) => ({
    ...aliases[0], id: "a" + i, email: "alias" + i + "@example.test",
  }));
  const view = fixture({ data: { aliases: many } });
  view.root.clientWidth = 664;
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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
  await view.api.open();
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

test("本地多选不打开邮件，取消、切换筛选和单删不误删其他邮件", async () => {
  const items = [message, {...message,id:"second",subject:"第二封"}];
  const view=fixture({handle:{
    messages:()=>({total:items.length,items:structuredClone(items)}),
    deleteMessages:req=>{assert.equal(req.aliasId,aliases[0].id);return {deleted:req.messageIds.length}},
    detail:()=>({body:"测试",headers:{}})
  }});
  await view.api.open();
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
    await view.api.open({privacy:mode==="mask"});
    if(mode!=="failure")assert.doesNotMatch(view.body(),/data-mail="deleteOne:|mailPickAll/);
    else{
      await view.click("deleteOne:0");await view.click("confirmMailDelete");
      assert.match(view.el("mailError").html,/写入失败/);
      assert.equal(view.calls.filter(r=>r.action==="deleteMessages").length,1);
    }
    view.api.close();
  }
});

test("iCloud 双重认证只保存会话，手动拉取过期后重新登录不会自动续拉", async () => {
  const cloud = { ...account, service:"ICLOUD", appleLogin:"source@icloud.com", serviceStatus:"PENDING", lastPullAt:0 };
  let count=0;
  const view = fixture({
    data:{ accounts:[cloud], aliases:[], capabilities:{sync:true} },
    handle:{
      icloudLogin:r=>r.login.mode==="signIn" && !count
        ? {status:"OTP_REQUIRED",challengeId:"otp-id",seconds:300}
        : {status:"LOGGED_IN",region:"CN"},
      syncPreview:()=>{ count++; return {status:"REAUTH"}; },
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
  assert.doesNotMatch(view.el("mailDialog").html,/前往 iCloud|新窗口|cloud-steps|登录并拉取/);
  view.el("mailApplePassword").value="fixture-password";
  view.el("mailCloudChina").checked=true;
  await view.click("loginIcloud");
  assert.match(view.el("mailDialog").html,/验证并登录/);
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
  assert.ok(logins[0].login.china && !logins[1].login.password);
  await view.click("sync:owner");
  assert.equal(count,1);
  assert.match(view.el("mailDialog").html,/登录已过期/);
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

test("iCloud 多账户只在明确点击时拉取，切换、刷新、登录和关闭不会发送清单请求",async()=>{
  const cloud={...account,service:"ICLOUD",serviceStatus:"READY"};
  const other={...cloud,id:"another",email:"other@example.com",serviceStatus:"PENDING"};
  const view=fixture({data:{accounts:[cloud,other],capabilities:{sync:true}},handle:{
    icloudLogin:()=>({status:"LOGGED_IN",region:"CN"}),
    syncPreview:()=>({previewId:"ok",rows:[],added:0}),
    importCancel:()=>null
  }});
  await view.api.open();
  await view.api.refresh();
  await view.click("masters");
  await view.click("inbox");
  await view.click("quickPull");
  view.el("mailCloudOwner").value="another";
  view.change("mailCloudOwner");
  assert.match(view.el("mailDialog").html,/data-mail="sync:another" disabled/);
  await view.click("cloudLogin:another");
  view.el("mailApplePassword").value="fixture";
  await view.click("loginIcloud");
  assert.equal(view.el("mailDialog").open,false);
  assert.match(view.body(),/quickPull/);
  await view.click("quickPull");
  view.el("mailCloudOwner").value="another";
  view.change("mailCloudOwner");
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
