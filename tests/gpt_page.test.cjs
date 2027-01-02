// 只给页面提供合成记录和事件，桌面端调用必须逐条声明。
const test = require("node:test");
const assert = require("node:assert/strict");
const { getEventListeners } = require("node:events");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const vm = require("node:vm");
const tick = () => new Promise(resolve => setImmediate(resolve));
const lanes = (a=0,m=0,aq=0,mq=0,items={},revision=1)=>({
  automatic:{running:a,queued:aq},manual:{running:m,queued:mq},preparing:0,saving:0,revision,items
});
const scripts = Array.from(readFileSync(join(__dirname,"..","ui","index.html"),"utf8")
  .matchAll(/<script src="(gpt(?:-[\w-]+)?\.js)"/g), match => match[1]);

test("桌面页面先装载 GPT 依赖，再启动入口，各模块只装载一次", () => {
  assert.equal(scripts.at(-1),"gpt.js");
  assert.equal(new Set(scripts).size,scripts.length);
  for (const dep of ["gpt-model","gpt-view","gpt-report","gpt-notices","gpt-page","gpt-tasks","gpt-session-view","gpt-sessions",
    "gpt-subscription-menu","gpt-subscription-progress","gpt-subscription-view","gpt-subscription-updates","gpt-subscription-settings","gpt-subscriptions","gpt-dialogs"]) {
    assert.ok(scripts.includes(dep+".js"),dep);
  }
});

test("仅浏览账号不会注册任务监听，切换视图和取消勾选复用现有卡片", async () => {
  const p = await page();
  assert.equal(p.events.progress,undefined);
  const records = p.node("#gp-records");
  let writes = 0, html = records.innerHTML;
  Object.defineProperty(records,"innerHTML",{
    get() { return html; },
    set(text) { writes++; html = text; }
  });
  p.select("a40");
  p.click("list");
  assert.equal(records.className,"gp-list");
  assert.match(p.count,/已选 1/);
  p.events.change({target:{id:"gp-all",checked:false,matches:()=>false}});
  assert.doesNotMatch(p.count,/已选/);
  p.click("grid");
  assert.equal(records.className,"gp-grid");
  assert.equal(writes,0);
  assert.equal(p.queries.length,1);
  p.gp.close();
  await p.open();
  assert.equal(p.events.progress,undefined);
});

async function page(size = 41, { listen, preferences = new Map() } = {}) {
  const nodes = new Map(), events = {}, calls = [], toasts = [];
  function node(key) {
    if (!nodes.has(key)) nodes.set(key, {
      dataset: {}, value: "", open: false, innerHTML: "", textContent: "",
      addEventListener(type, fn) { if (key === "root") events[type] = fn; },
      querySelector: node, querySelectorAll: () => [], closest: () => ({}),
      showModal() { this.open = true; }, close() { this.open = false; }, hidePopover() {},
      replaceChildren() { this.innerHTML = ""; }, focus() {}, removeAttribute() {}, setAttribute() {},
      classList: { toggle() {} },
    });
    return nodes.get(key);
  }
  const rows = Array.from({ length: size }, (_,i) => ({
    id: "a" + i, email: "u" + i + "@example.test", note: i ? "work" : "unique",
    status: "pending", trial: {}, token: {}
  }));
  const queries = [];
  // 测试中的名单标记可读，正式页面只接收摘要。名单不受操作类型和手动排除影响。
  function members({filter,query=""}) {
    const term = query.trim().toLowerCase();
    return rows.filter(a => window.GptModel.selectable(a) && (!filter || filter === a.status) &&
      (!term || [a.email,a.note].some(v => v?.toLowerCase().includes(term)))).map(a=>a.id);
  }
  const api = {
    subscriptionActivity:()=>lanes(0,0,0,0,{},0),
    list({query="",filter=null,page=1,locate,reportIds,reviewIds,reviewScope}={}) {
      if (reportIds) {
        assert.ok(reportIds.length>0 && reportIds.length<=20);
        assert.equal(query,"");
        assert.equal(filter,null);
        assert.equal(page,1);
        const accounts = reportIds.map(id=>rows.find(a=>a.id===id)).filter(Boolean);
        return {accounts:structuredClone(accounts),total:rows.length,matched:accounts.length,
          damaged:rows.filter(a=>a.damaged).length,page:1,pages:1,readOnly:false};
      }
      const term = query.trim().toLowerCase();
      const all = rows.filter(a => (!filter || a.status === filter) &&
        (!term || [a.email,a.note].some(value => value?.toLowerCase().includes(term)))).reverse();
      const pages = Math.max(1, Math.ceil(all.length / 20));
      if (locate) page = Math.floor(all.findIndex(a => a.id === locate)/20)+1;
      page = Math.min(pages,Math.max(1,page));
      const accounts=structuredClone(all.slice((page-1)*20,page*20));
      const reviewed=reviewIds?.map(id=>all.find(a=>a.id===id)).filter(a=>a && !accounts.some(b=>b.id===a.id) &&
        !a.damaged && !["retired","officialDisabled"].includes(a.status) && !a.logoutUnsaved && !a.retirementUnsaved &&
        !(a.hasSession && a.token?.value===false)).map(({id,email,status,hasSession,renewable,expiresAt})=>
          ({id,email,status,hasSession,renewable,expiresAt}));
      let scopeReview;
      if (reviewScope) {
        const ids=members(reviewScope.all ? {} : {filter,query});
        const old=new Set(reviewScope.roster.split(","));
        if (ids.every(id=>old.has(id))) {
          scopeReview={roster:ids.join(","),total:ids.filter(id=>!reviewScope.excluded.includes(id)).length,
            removed:reviewScope.excluded.filter(id=>!ids.includes(id))};
        }
      }
      return {accounts,reviewed,scopeReview,total:rows.length,
        matched:all.length, damaged:rows.filter(a=>a.damaged).length, page, pages, readOnly:false };
    },
    contains: ({email}) => rows.some(a => a.email === email.toLowerCase()),
  };
  const window = { addEventListener(type, fn) { if (type === "blur") events.blur = fn; }, __TAURI__: {
    event: { async listen(_, fn) { events.progress = fn; await listen; } },
    core: { async invoke(command, {request}) {
      assert.equal(command,"gpt_command");
      calls.push(request.action);
      if (request.action === "list") queries.push({...request});
      if (request.action === "batchPreview" && !request.scope.ids) {
        const roster=members(request.scope).join(",");
        return {roster,...await api.batchPreview(request)};
      }
      return api[request.action](request);
    }}
  }};
  const document = { getElementById: () => node("root"), addEventListener() {} };
  const sandbox = vm.createContext({ window,document,URL,clearTimeout,setTimeout,
    displayStore: { getItem: key => preferences.get(key) ?? null },
    saveDisplayPref(key,value) { preferences.set(key,value); }, showToast(text) { toasts.push(text); },
    FormData: class { constructor(form) { return Object.entries(form.fields); } }
  });
  for (const file of ["mail-model.js",...scripts]) {
    vm.runInContext(readFileSync(join(__dirname,"..","ui",file),"utf8"),sandbox,{filename:file});
  }
  const gp = window.GptUI;
  const ctx = { privacy:false, readOnly:false, cards:[{email:rows[0]?.email || "new@example.test",accountKey:"LINK01"}] };
  const open = async () => { gp.open(ctx); await tick(); };
  await open();
  return {gp,open,ctx,events,rows,calls,api,node,toasts,queries,sandbox,
    get count() {return node("#gp-count").textContent;},
    get pager() {return node("#gp-pager").innerHTML;},
    get report() {return node("#gp-report").innerHTML;},
    get totals() {return this.report.replace(/<[^>]*>/g,"").replace(/\s+/g," ");},
    get notice() {return node("#gp-task-notice").innerHTML;},
    get records() {return node("#gp-records").innerHTML;},
    card(id) { return this.records.split(`data-id="${id}"`)[1]?.split("</article>")[0] || ""; },
    click(act,id,row) {
      const button = {dataset:{act,row},closest:()=>id ? {dataset:{id}} : null};
      events.click({target:{closest:()=>button}});
    },
    select(id) {
      events.change({target:{dataset:{pick:id},checked:true,matches:()=>false}});
    },
    search(value, isComposing = false) {
      events.input({isComposing,target:{type:"search",value}});
      return new Promise(resolve => setTimeout(resolve,180));
    },
    submit(fields = {}) {
      events.submit({preventDefault(){},target:{fields,querySelectorAll:()=>[]}});
    }
  };
}

test("重新进入先读当前页，控件模板只复用文本，不复用账号资料或节点", async () => {
  const p = await page(1);
  const root = p.node("root"), initial = root.innerHTML;
  p.gp.close();
  assert.equal(root.innerHTML,"");
  p.rows[0].email = "changed@example.test";
  const order = [], list = p.api.list;
  p.api.list = args => { order.push("read"); return list(args); };
  let markup;
  Object.defineProperty(root,"innerHTML",{set(text) { order.push("shell"); markup = text; }});
  await p.open();
  assert.deepEqual(order,["read","shell"]);
  assert.equal(markup,initial);
  assert.match(markup,/gp-toolbar/);
  assert.doesNotMatch(markup,/example\.test|data-id=|unique/);
  assert.match(p.records,/changed@example\.test/);
  assert.equal(p.queries.length,2);
  p.gp.close();
});

test("列表诊断仅输出慢操作的阶段数字，诊断关闭不额外等待绘制", async () => {
  const p = await page(1), list = p.api.list, frames = [], logs = [];
  let ms = 10000;
  p.sandbox.Date = {now:() => ms};
  p.sandbox.window.requestAnimationFrame = fn => frames.push(fn);
  p.sandbox.window.console = {debug:(...args) => logs.push(args)};
  await p.gp.refresh();
  assert.equal(frames.length,0);
  p.api.list = args => ({...list(args),timing:{id:17,entered:ms,returned:ms,access:7}});
  await p.gp.refresh();
  frames.shift()();
  frames.shift()();
  assert.equal(logs.length,0);
  await p.gp.refresh();
  ms += 1500;
  frames.shift()();
  frames.shift()();
  assert.equal(logs.length,1);
  assert.match(JSON.stringify(logs),/1500/);
  assert.doesNotMatch(JSON.stringify(logs),/example\.test|unique/);
  await p.gp.refresh();
  p.gp.close();
  ms += 1500;
  while (frames.length) frames.shift()();
  assert.equal(logs.length,1);
});

test("列表慢读允许手动重读一次，旧结果和离页计时器均不能覆盖新页", async () => {
  const p = await page(2), list = p.api.list, waiting = [], timers = new Set();
  p.gp.close();
  p.sandbox.setTimeout = (fn, ms) => {
    assert.ok(ms >= 500);
    timers.add(fn);
    return fn;
  };
  p.sandbox.clearTimeout = fn => timers.delete(fn);
  p.api.list = args => new Promise(resolve => {
    const snapshot = list(args);
    waiting.push(() => resolve(snapshot));
  });
  await p.open();
  assert.equal(timers.size,1);
  const [slow] = timers;
  slow();
  assert.equal(waiting.length,1);
  assert.match(p.records,/重新读取/);
  p.rows[0].note = "第二次读取";
  p.click("reload-page");
  p.click("reload-page");
  assert.equal(waiting.length,2);
  waiting[1]();
  await tick();
  assert.match(p.records,/第二次读取/);
  waiting[0]();
  await tick();
  assert.match(p.records,/第二次读取/);
  assert.equal(timers.size,0);
  p.gp.close();
  await p.open();
  const [late] = timers;
  p.gp.close();
  assert.equal(timers.size,0);
  late();
  waiting[2]();
  await tick();
  assert.equal(p.node("root").innerHTML,"");
});

test("订阅监控 · 剩余任务跨周期去重，保护只暂停对应队列，写入中显示统计时间",async()=>{
  const p=await page(1);
  p.api.subscriptionSettings=()=>({enabled:true,concurrency:20,manualConcurrency:5,minutes:60,plans:["PLUS"],planOptions:["PLUS"],version:4,counts:[]});
  const row=(pending,bytes)=>({pending,bytes,protected:bytes>=8388608});
  const activity=(rev,automatic,manual)=>({
    ...lanes(19,5,20,2,{},rev),preparing:1,saving:automatic.pending+manual.pending,
    outstanding:47+automatic.pending+manual.pending,
    writes:{limitBytes:8388608,automatic,manual}
  });
  const snapshot={
    at:9010,remaining:500000,unclaimed:499950,
    activity:activity(4,row(2,8388608),row(1,2048)),
    capacity:{saved:20,manualSaved:5,pendingWrites:3,estimatedPerHour:null},
    groups:[60,360].map(minutes=>({minutes,total:250000,confirmed:0,automatic:0,noPaid:0,manualOnly:0,queued:249975,oldestAt:8900,waiting:0}))
  };
  const answers=[snapshot,
    {deferred:true,activity:activity(5,row(1,4096),row(2,8388610))},
    {deferred:true,activity:activity(6,row(3,8388609),row(2,8388610))},
    {...snapshot,at:9021,remaining:47,unclaimed:0,groups:[],activity:activity(7,row(0,0),row(0,0))}];
  p.api.subscriptionProgress=()=>answers.shift();
  p.click("subscription-settings");
  await tick();
  const overview=()=>p.node("#gs-overview").innerHTML.replace(/<[^>]+>/g," ").replace(/\s+/g," ");
  assert.match(overview(),/剩余任务.*500,000/);
  assert.match(overview(),/未领取 499,950/);
  assert.match(overview(),/待写入.*3.*自动 2.*手动 1/);
  assert.match(overview(),/写入保护.*自动暂停补位/);
  assert.match(overview(),/8 MiB/);
  assert.ok(p.node("#gs-details").hidden);
  p.events.change({target:{id:"gs-window",value:"360"}});
  assert.match(overview(),/500,000/);
  for(const status of [/手动暂停补位/,/两组暂停补位/]) {
    p.click("subscription-retry-progress");
    await tick();
    assert.match(overview(),status);
    assert.match(overview(),/上次统计/);
    assert.match(overview(),/500,000/);
  }
  p.click("subscription-retry-progress");
  await tick();
  assert.match(overview(),/剩余任务.*47/);
  assert.match(overview(),/写入保护.*正常/);
  assert.doesNotMatch(overview(),/上次统计|暂停补位|500,000/);
  p.gp.close();
});

test("订阅监控 · 无当前页事件也能解除保护，排空后复核剩余数并停止快速轮询",async()=>{
  const p=await page(1),timers=new Map();
  p.sandbox.setTimeout=(fn,ms)=>{timers.set(fn,ms);return fn;};
  p.sandbox.clearTimeout=fn=>timers.delete(fn);
  const run=async ms=>{
    const fn=[...timers.keys()].find(f=>timers.get(f)===ms);
    assert.ok(fn,"缺少计时器 "+ms);
    timers.delete(fn);
    await fn();
    await tick();
  };
  const info=n=>({pending:n,bytes:n*8388608,protected:!!n});
  const status=n=>({...lanes(0,0,0,0,{},n ? 1:2),saving:n,outstanding:n,
    writes:{limitBytes:8388608,automatic:info(n),manual:info(0)}});
  p.api.subscriptionSettings=()=>({enabled:true,concurrency:4,manualConcurrency:2,minutes:60,plans:[],planOptions:[],version:1,counts:[]});
  let calls=0;
  p.api.subscriptionProgress=()=>{
    const left=calls++ ? 0 : 1;
    return {at:9021+calls,activity:status(left),remaining:left,unclaimed:0,
      capacity:{saved:4,manualSaved:2,pendingWrites:left,estimatedPerHour:null},groups:[]};
  };
  p.api.subscriptionActivity=({ids})=>{assert.equal(ids.length,0);return status(0);};
  p.click("subscription-settings");
  await tick();
  const text=()=>p.node("#gs-overview").innerHTML.replace(/<[^>]+>/g," ").replace(/\s+/g," ");
  assert.match(text(),/自动暂停补位/);
  await run(2000);
  assert.equal(calls,1);
  assert.match(text(),/待写入 0.*正常.*上次统计/);
  await run(600);
  assert.match(text(),/剩余任务 0/);
  assert.deepEqual([...timers.values()],[15000]);
  p.click("close");
  assert.equal(timers.size,0);
  p.gp.close();
});

test("订阅监控 · 首次统计让位于写入时显示已知数据，不把未知数量显示为零",async()=>{
  const p=await page(1);
  p.api.subscriptionSettings=()=>({enabled:true,concurrency:20,manualConcurrency:5,minutes:60,plans:[],planOptions:[],version:1,counts:[]});
  p.api.subscriptionProgress=()=>({deferred:true,activity:{...lanes(2),saving:4,outstanding:6,
    writes:{limitBytes:8388608,automatic:{pending:4,bytes:16384,protected:false},manual:{pending:0,bytes:0,protected:false}}}});
  p.click("subscription-settings");
  await tick();
  const text=p.node("#gs-overview").innerHTML.replace(/<[^>]+>/g," ");
  assert.match(text,/剩余任务.*统计中/s);
  assert.match(text,/已领取 6/);
  assert.match(text,/待写入.*4/s);
  assert.doesNotMatch(text,/未领取 0|NaN|undefined/);
  p.gp.close();
});

test("订阅并发 · 迟到进度不覆盖输入，切换周期、越界与保存冲突", async()=>{
  const p=await page(1), pending=[];
  const ready={at:9000,activity:lanes(1,2,4,7),capacity:{saved:1,manualSaved:3,reason:null,pendingWrites:0,estimatedPerHour:null},
    groups:[60,360].map((minutes,i)=>({minutes,total:10+i,automatic:5,confirmed:6,noPaid:1,manualOnly:1,queued:1,oldestAt:8900,waiting:1}))};
  p.api.subscriptionSettings=()=>({enabled:false,concurrency:1,manualConcurrency:3,minutes:60,
    plans:[],planOptions:["PLUS"],version:5,counts:[]});
  p.api.subscriptionProgress=({version})=>{
    assert.equal(version,5);
    return new Promise(resolve=>pending.push(resolve));
  };
  let sent;
  p.api.saveSubscriptionSettings=({settings})=>{sent={...settings};throw Error("conflict");};
  const open=async()=>{p.click("subscription-settings");await tick();};
  p.node("#gs-enabled").checked=false;
  const field=p.node("#gs-limit");
  field.id="gs-limit";
  p.node(".gp-dialog .gp-body").append=()=>{};
  p.node("#gp-error").scrollIntoView=()=>{};
  await open();
  field.value="2";
  p.events.input({target:field});
  p.click("close");
  await open();
  assert.equal(field.value,"1");
  const check=p.node("#gs-batch-check-limit");
  check.id="gs-batch-check-limit";
  assert.equal(check.value,"3");
  field.value="1.5";
  p.events.input({target:field});
  assert.equal(p.node(".gp-dialog button[type=submit]").disabled,true);
  field.value="3";
  p.events.input({target:field});
  pending[0](ready);
  await tick();
  assert.equal(p.node("#gs-coverage").innerHTML,"");
  pending[1](ready);
  await tick();
  assert.equal(field.value,"3");
  assert.equal(p.node(".gp-dialog button[type=submit]").disabled,false);
  assert.match(p.node("#gs-coverage").innerHTML,/60 分钟已确认/);
  const original=p.node("#gs-running").innerHTML;
  assert.match(original,/1 \/ 1/);
  assert.match(original,/自动排队 4/);
  assert.match(original,/手动排队 7/);
  p.click("subscription-detail");
  assert.match(p.node("#gs-details").innerHTML,/仅手动确认/);
  p.events.change({target:{id:"gs-window",value:"360"}});
  assert.match(p.node("#gs-coverage").innerHTML,/360 分钟已确认/);
  assert.equal(p.node("#gs-running").innerHTML,original);
  field.value="256";
  const manual=p.node("#gs-manual-limit");
  manual.id="gs-manual-limit";
  manual.value="12";
  p.events.input({target:manual});
  check.value="0";
  p.events.input({target:check});
  assert.equal(p.node(".gp-dialog button[type=submit]").disabled,true);
  check.value="64";
  p.events.input({target:check});
  assert.equal(p.node(".gp-dialog button[type=submit]").disabled,false);
  p.submit();
  await tick();
  assert.equal(sent.concurrency,256);
  assert.equal(sent.manualConcurrency,12);
  assert.equal(sent.batchCheckConcurrency,64);
  assert.equal(sent.enabled,false);
  assert.equal(sent.version,5);
  assert.equal(field.value,"256");
  assert.equal(manual.value,"12");
  assert.equal(check.value,"64");
  assert.match(p.node("#gp-error").textContent,/保存失败/);
  p.click("close");
  p.gp.close();
});

test("订阅并发 · 进度不可用不补零，仅改并发不读取账号列表或订阅行",async()=>{
  const p=await page(1);
  p.api.subscriptionSettings=()=>({enabled:false,minutes:60,plans:[],planOptions:[],version:3,counts:[],
    concurrency:2,manualConcurrency:3});
  p.api.subscriptionProgress=()=>{throw Error("private details");};
  let changed;
  p.node("#gs-enabled").checked=false;
  p.api.saveSubscriptionSettings=({settings})=>{changed=settings;};
  p.click("subscription-settings");
  await tick();
  assert.match(p.node("#gs-running").innerHTML,/进度暂不可用/);
  assert.doesNotMatch(p.node("#gs-running").innerHTML,/排队 0|private/);
  assert.match(p.node("#gs-running").innerHTML,/手动排队 —/);
  assert.equal(p.node("#gs-coverage").innerHTML,"");
  p.api.subscriptionProgress=()=>({at:12000,activity:lanes(),capacity:{saved:2,manualSaved:3,pendingWrites:0,estimatedPerHour:null,reason:null},groups:[]});
  p.click("subscription-retry-progress");
  await tick();
  assert.match(p.node("#gs-running").innerHTML,/空闲/);
  p.node("#gs-limit").value="1";
  p.submit();
  await tick();
  assert.equal(changed.concurrency,1);
  assert.equal(p.calls.filter(cmd=>cmd==="list").length,1);
  assert.ok(!p.calls.includes("subscriptionRows"));
  assert.equal(p.node(".gp-dialog").open,false);
  p.gp.close();
});

test("订阅并发 · 有写入时保留旧快照，恢复后只重读进度，离开弹窗停止轮询",async()=>{
  const p=await page(1),timers=new Map();
  p.sandbox.setTimeout=(fn,ms)=>{timers.set(fn,ms);return fn;};
  p.sandbox.clearTimeout=fn=>timers.delete(fn);
  const run=async ms=>{
    const fn=[...timers.keys()].find(f=>timers.get(f)===ms);
    assert.ok(fn,"缺少计时器 "+ms);
    timers.delete(fn);
    fn();
    await tick();
  };
  p.api.subscriptionSettings=()=>({enabled:true,minutes:60,plans:[],planOptions:[],version:2,counts:[],
    concurrency:2,manualConcurrency:3});
  const snapshot=confirmed=>({at:1000,activity:lanes(1),capacity:{saved:2,manualSaved:3,pendingWrites:0,estimatedPerHour:null},
    groups:[{minutes:60,total:8,confirmed,automatic:confirmed,noPaid:0,manualOnly:0,queued:0,waiting:0}]});
  const writing={deferred:true,pendingWrites:2,activity:{...lanes(),saving:2}};
  const answers=[snapshot(2),writing,writing,writing,snapshot(5),writing,snapshot(7),writing];
  p.api.subscriptionProgress=()=>answers.shift();
  p.click("subscription-settings");
  await tick();
  p.click("subscription-detail");
  assert.deepEqual([...timers.values()],[10000]);
  assert.match(p.node("#gs-coverage").innerHTML,/2 \/ 8/);
  await run(10000);
  assert.match(p.node("#gs-writing").textContent,/待写入 2/);
  assert.match(p.node("#gs-coverage").innerHTML,/2 \/ 8/);
  await run(600);
  await run(600);
  assert.match(p.node("#gs-coverage").innerHTML,/2 \/ 8/);
  assert.deepEqual([...timers.values()],[10000]);
  await run(10000);
  assert.match(p.node("#gs-coverage").innerHTML,/5 \/ 8/);
  await run(10000);
  await run(600);
  assert.match(p.node("#gs-coverage").innerHTML,/7 \/ 8/);
  await run(10000);
  p.click("close");
  assert.equal(timers.size,0);
  assert.equal(answers.length,0);
  assert.ok(!p.calls.includes("subscriptionRows"));
  p.gp.close();
});

test("订阅并发 · 新页返回前大量后台通知只触发一次当前页核对", async()=>{
  const p=await page(41);
  let resolveList;
  const seen=[], rows=[{id:"on-next"},{id:"damaged",damaged:true}];
  const updates=p.sandbox.window.createGptSubscriptionUpdates({
    state:{active:true,readOnly:false,items:[]},pageSize:20,find:()=>null,
    api:(cmd,{ids})=>{
      if (cmd==="list") return new Promise(resolve=>resolveList=resolve);
      assert.equal(cmd,"subscriptionRows");
      seen.push([...ids]);
      return {items:{"on-next":{confirmedAt:3600}}};
    }
  },()=>assert.fail("不能改写旧页"));
  const incoming=updates.readList({});
  for (let i=0;i<1000;i++) updates.reload("other-"+i,true);
  assert.equal(seen.length,0);
  resolveList({accounts:rows,subscriptions:{items:{}}});
  assert.equal((await incoming).subscriptions.items["on-next"].confirmedAt,3600);
  assert.deepEqual(seen,[["on-next"]]);
  updates.close();
  p.gp.close();
});

test("订阅并发 · 同帧后台通知合并，旧页在途时新页仍能收到更新",async()=>{
  const p=await page(41), list=p.api.list;
  p.api.list=args=>({...list(args),subscriptions:{minutes:60,items:{}}});
  await p.gp.refresh();
  const queue=new Map(),seen=[];
  let i=0,old;
  p.sandbox.window.requestAnimationFrame=fn=>{queue.set(++i,fn);return i;};
  p.sandbox.window.cancelAnimationFrame=i=>queue.delete(i);
  const frame=async()=>{for (const fn of Array.from(queue.values())) fn();await tick();};
  p.api.subscriptionRows=({ids})=>{
    seen.push([...ids]);
    if (seen.length===1) return new Promise(resolve=>old=resolve);
    return {minutes:60,items:{a20:{until:1900000000,confirmedAt:1700000000}}};
  };
  const complete=(id,operation)=>p.events.progress({payload:{id,running:false,result:{operation,change:"account"}}});
  complete("a0",1);
  complete("a39",2);
  await tick();
  complete("a40",3);
  assert.equal(seen.length,0);
  await frame();
  assert.deepEqual(seen[0].sort(),["a39","a40"]);
  p.click("next");
  await tick();
  complete("a20",4);
  await frame();
  assert.deepEqual(seen[1],["a20"]);
  old({minutes:60,items:{a40:{until:1}}});
  await tick();
  assert.equal(seen.length,2);
  assert.equal(queue.size,0);
  p.gp.close();
});

test("订阅设置先显示配置，迟到的统计只更新当前弹窗并使用最新的勾选", async () => {
  const p = await page(2), pending = [];
  p.api.subscriptionSettings = () => ({enabled:true,minutes:60,concurrency:1,manualConcurrency:3,plans:["PLUS"],planOptions:["PLUS"],version:7,counts:null});
  p.api.subscriptionCounts = ({version}) => {
    assert.equal(version,7);
    return new Promise(resolve => pending.push(total => resolve([{plan:"PLUS",total,invalid:0,custom:false}])));
  };
  const root = p.node("root"), plan = {dataset:{plan:"PLUS"},nextElementSibling:{}};
  root.querySelectorAll = selector => selector === ".gs-plans input" || selector === ".gs-plans input:checked" ? [plan] : [];
  const open = async () => {
    p.click("subscription-settings");
    await tick();
    assert.ok(p.node(".gp-dialog").open);
    assert.match(p.node("#gs-summary").textContent,/统计/);
    assert.doesNotMatch(p.node(".gp-dialog").innerHTML,/Plus<span>0<\/span>/);
  };
  await open();
  p.click("close");
  await open();
  pending[0](100);
  await tick();
  assert.equal(plan.nextElementSibling.textContent,undefined);
  p.node("#gs-enabled").checked = false;
  pending[1](24);
  await tick();
  assert.equal(String(plan.nextElementSibling.textContent),"24");
  assert.match(p.node("#gs-summary").innerHTML,/预计刷新 0 个/);
  assert.match(p.node("#gs-summary").innerHTML,/暂停 24/);
  p.click("close");
  p.api.subscriptionSettings = () => ({enabled:true,minutes:60,concurrency:1,manualConcurrency:3,plans:[],planOptions:["PLUS"],counts:[]});
  p.click("subscription-settings");
  await tick();
  assert.match(p.node("#gs-summary").innerHTML,/预计刷新 0 个/);
  assert.equal(pending.length,2);
  p.gp.close();
});

test("订阅套餐同步 · 跨页变动合并统计，旧统计不覆盖草稿，关闭后不再补读", async () => {
  const p = await page(2), pending = [], timers = new Set();
  const groups = (plus,pro) => [{plan:"PLUS",total:plus,custom:false,invalid:0},
    {plan:"PRO",total:pro,custom:false,invalid:0}];
  const plans = ["PLUS","PRO"].map(plan=>({dataset:{plan},checked:plan==="PLUS",nextElementSibling:{}}));
  p.node("root").querySelectorAll = selector => selector===".gs-plans input" ? plans :
    selector===".gs-plans input:checked" ? plans.filter(el=>el.checked) : [];
  p.api.subscriptionSettings = () => ({enabled:true,minutes:60,concurrency:2,manualConcurrency:3,
    plans:["PLUS"],planOptions:["PLUS","PRO"],version:7,counts:groups(2,3)});
  p.api.subscriptionCounts = ({version}) => {
    assert.equal(version,7);
    return new Promise(resolve=>pending.push(resolve));
  };
  const notify = operation => p.events.progress({payload:{id:"off-page-"+operation,
    running:false,result:{operation,change:"plan"}}});
  const fire = () => {
    assert.equal(timers.size,1);
    const [next]=timers;
    timers.delete(next);
    next();
  };
  p.sandbox.setTimeout = (fn,ms) => {
    if (ms!==500) return setTimeout(fn,ms);
    timers.add(fn);
    return fn;
  };
  p.sandbox.clearTimeout = id => { if (!timers.delete(id)) clearTimeout(id); };
  p.click("subscription-settings");
  await tick();
  p.node("#gs-enabled").checked = true;
  p.node("#gs-period").value = "35";
  plans[0].checked=false;
  plans[1].checked=true;
  for(let i=1;i<=60;i++) notify(i);
  fire();
  assert.equal(pending.length,1);
  notify(61);
  pending.shift()(groups(2,3));
  await tick();
  assert.equal(plans[0].nextElementSibling.textContent,undefined);
  fire();
  pending.shift()(groups(1,4));
  await tick();
  assert.deepEqual(plans.map(el=>String(el.nextElementSibling.textContent)),["1","4"]);
  assert.match(p.node("#gs-summary").innerHTML,/预计刷新 4 个/);
  assert.equal(p.node("#gs-period").value,"35");
  assert.equal(p.calls.filter(action=>action==="subscriptionCounts").length,2);
  assert.ok(!p.calls.includes("subscriptionRows"));
  assert.equal(p.queries.length,1);
  // 保存失败后弹窗仍在，期间发生的套餐变化也必须补读。
  let rejectSave;
  p.api.saveSubscriptionSettings = () => new Promise((_,reject)=>{rejectSave=reject;});
  p.node(".gp-dialog .gp-body").append = () => {};
  p.node("#gp-error").scrollIntoView = () => {};
  p.submit({});
  await tick();
  notify(62);
  assert.equal(timers.size,0);
  rejectSave(new Error("save failed"));
  await tick();
  fire();
  pending.shift()(groups(0,5));
  await tick();
  assert.match(p.node("#gs-summary").innerHTML,/预计刷新 5 个/);
  assert.equal(p.node("#gs-period").value,"35");
  notify(63);
  p.click("close");
  notify(64);
  assert.equal(timers.size,0);
  p.gp.close();
});

test("统计失败只重试数字，保存失败后也能看到并使用已返回的统计", async () => {
  const p = await page(1);
  let finishCount, failSave;
  p.api.subscriptionSettings = () => ({enabled:true,minutes:60,concurrency:1,manualConcurrency:3,plans:[],planOptions:["PLUS"],version:2,counts:null});
  p.api.subscriptionCounts = () => { throw new Error("internal"); };
  p.click("subscription-settings");
  await tick();
  assert.match(p.node("#gs-summary").innerHTML,/重新统计/);
  p.node("#gs-period").value = "35";
  p.node("#gs-enabled").checked = true;
  p.api.subscriptionCounts = () => new Promise(resolve => { finishCount = resolve; });
  p.api.saveSubscriptionSettings = () => new Promise((_,reject) => { failSave = reject; });
  p.click("subscription-recount");
  p.click("subscription-recount");
  p.node(".gp-dialog .gp-body").append = () => {};
  p.node("#gp-error").scrollIntoView = () => {};
  p.submit({});
  await tick();
  finishCount([{plan:"PLUS",total:25,invalid:0,custom:true}]);
  await tick();
  failSave(new Error("internal"));
  await tick();
  assert.equal(p.calls.filter(a => a==="subscriptionSettings").length,1);
  assert.equal(p.calls.filter(a => a==="subscriptionCounts").length,2);
  assert.equal(p.node("#gs-period").value,"35");
  assert.match(p.node("#gs-summary").innerHTML,/预计刷新 25 个/);
  p.gp.close();
});

test("快速切换复用一个订阅监听，离页不读数据，停留在其他页会注销", async () => {
  const p = await page(1), list = p.api.list;
  p.gp.close();
  const timers = new Map();
  p.sandbox.setTimeout = (fn,ms) => { timers.set(fn,ms); return fn; };
  p.sandbox.clearTimeout = fn => timers.delete(fn);
  let starts = 0, stops = 0, callback;
  p.sandbox.window.__TAURI__.event.listen = async (name, fn) => {
    assert.equal(name,"gpt-subscription");
    starts++;
    callback = fn;
    return () => { stops++; };
  };
  p.api.list = args => ({...list(args),subscriptions:{minutes:60,items:{}}});
  for (let i=0;i<5;i++) {
    await p.open();
    assert.equal(timers.size,0);
    p.gp.close();
    callback({payload:{id:"a0",result:{change:"page"}}});
    await tick();
    assert.equal(p.node("root").innerHTML,"");
    assert.equal(stops,0);
    assert.equal(timers.size,1);
  }
  assert.equal(starts,1);
  assert.equal(p.calls.filter(c=>c==="subscriptionRows").length,0);
  const [[end,ms]] = timers;
  assert.ok(ms>0 && ms<=2000);
  end();
  await tick();
  assert.equal(stops,1);
  await p.open();
  assert.equal(starts,2);
  p.gp.close();
});

for (const scenario of ["错过开始和完成通知","首次补读失败","补读早于后台提交","存储恢复后错过通知"]) {
  test("调度核对 · "+scenario+"，只补读本地结果并恢复下次刷新时间", async () => {
    const p = await page(1);
    const t = new Date(2026,11,30,16,30,5).getTime()/1000;
    const list = p.api.list, timers = new Map(), seen = [];
    const held = scenario === "存储恢复后错过通知";
    const failed = scenario === "首次补读失败";
    const early = scenario === "补读早于后台提交";
    let ms = t*1000, html = "";
    p.sandbox.Date = class extends Date { static now() { return ms; } };
    p.sandbox.setTimeout = (fn,delay) => { timers.set(fn,ms+delay); return fn; };
    p.sandbox.clearTimeout = fn => timers.delete(fn);
    Object.assign(p.rows[0],{status:"available",hasSession:true,token:{value:true}});
    const pending = {minutes:60,items:{a0:{schedule:{mode:"follow"},nextAt:t-4}}};
    const recovered = () => ms >= (t+2)*1000;
    p.api.list = args => ({...list(args),subscriptions:pending});
    p.api.subscriptionActivity = () => ({
      ...lanes(0,0,0,0,{},recovered() && (early || held) ? 11 : 7),
      recheckAt:held && !recovered() ? {a0:t+2} : undefined
    });
    p.api.subscriptionRows = ({ids}) => {
      seen.push(Array.from(ids));
      if (!recovered() && failed) throw Error("busy");
      if (!recovered() && early) return pending;
      return {minutes:60,items:{a0:{schedule:{mode:"follow"},nextAt:t+3596,confirmedAt:t-2,until:null}}};
    };
    const row = {contains:()=>false,set outerHTML(value) { html=value; }};
    p.node("root").querySelectorAll = s => s===".gp-card[data-id]" ?
      [{dataset:{id:"a0"},querySelector:()=>row}] : [];
    await p.gp.refresh();
    await tick();
    if (held) p.events.progress({payload:{
      id:"a0",running:false,revision:7,issue:"storage",result:{operation:1,change:"skipped"}
    }});
    // 模拟三分钟，队列没有后续变化时不能重复读取或再次触发远程查询。
    for (let i=0; i<14; ++i) {
      const [fn,when] = [...timers].sort((a,b)=>a[1]-b[1])[0] || [];
      if (!fn || when>(t+181)*1000) break;
      timers.delete(fn);
      ms = when;
      await fn();
      await tick();
    }
    p.gp.close();
    assert.deepEqual(seen,failed || early ? [["a0"],["a0"]] : [["a0"]]);
    assert.match(html,/下次刷新/);
    assert.doesNotMatch(html,/存储恢复后|准备刷新/);
    assert.equal(p.calls.filter(c=>c==="refreshSubscription").length,0);
  });
}

test("调度核对 · 冲突账号的核对时间不受其他账号的并发提示和手动回执影响", async () => {
  const p = await page(2);
  const list=p.api.list, timers=new Map(), rendered=new Map();
  const t = new Date(2026,11,30,16,30,5).getTime()/1000;
  let ms=t*1000;
  p.sandbox.Date=class extends Date {static now(){return ms;}};
  p.sandbox.setTimeout=(fn,delay)=>{timers.set(fn,ms+delay);return fn;};
  p.sandbox.clearTimeout=fn=>timers.delete(fn);
  const items={};
  for (const a of p.rows) {
    Object.assign(a,{status:"available",hasSession:true,token:{value:true}});
    items[a.id]={schedule:{mode:"follow"},nextAt:t-1};
  }
  p.api.list=args=>({...list(args),subscriptions:{minutes:60,items}});
  p.api.subscriptionActivity=()=>({...lanes(1,0,0,0,{},3),automaticWait:"capacity",recheckAt:{a0:t+12}});
  p.node("root").querySelectorAll=s=>s===".gp-card[data-id]"?p.rows.map(a=>({
    dataset:{id:a.id},querySelector:()=>({contains:()=>false,set outerHTML(html){rendered.set(a.id,html);}})
  })):[];
  await p.gp.refresh();
  await tick();
  assert.match(rendered.get("a0")||"",/16:30:17 重新核对/);
  assert.doesNotMatch(rendered.get("a0"),/等待空闲并发/);
  assert.match(rendered.get("a1"),/等待空闲并发/);
  assert.ok([...timers.values()].includes((t+12)*1000));
  assert.equal(p.calls.filter(c=>c==="subscriptionRows"||c==="refreshSubscription").length,0);
  p.api.refreshSubscription = () => lanes(0,1,0,0,{a1:{owner:"manual",phase:"querying"}},4);
  p.click("subscription-refresh","a1");
  await tick();
  assert.equal(p.calls.filter(c=>c==="refreshSubscription").length,1);
  // 重新绘制另一张卡片，单个账号的手动回执不能抹掉它的重查状态。
  p.events.progress({payload:{id:"a0",revision:3,running:false,result:{operation:1,change:"skipped"}}});
  assert.match(rendered.get("a0"),/16:30:17 重新核对/);
  p.gp.close();
});

test("订阅唤醒 · 全页共用最近时间，只查内存状态，离页清理计时器", async () => {
  const p = await page(2);
  const timers = new Map(), rendered = new Map(), list = p.api.list;
  let ms = new Date(2026,11,30,16,30,12,250).getTime();
  p.sandbox.Date = class extends Date { static now() { return ms; } };
  p.sandbox.setTimeout = (fn,delay) => { timers.set(fn,delay); return fn; };
  p.sandbox.clearTimeout = fn => timers.delete(fn);
  const items = {};
  for (const [i,a] of p.rows.entries()) {
    Object.assign(a,{status:"available",hasSession:true,token:{value:true}});
    items[a.id]={schedule:{mode:"follow"},nextAt:Math.floor(ms/1000)+2+i*10};
  }
  p.api.list = args => ({...list(args),subscriptions:{minutes:60,items}});
  p.node("root").querySelectorAll = selector => selector===".gp-card[data-id]" ? p.rows.map(a=>({
    dataset:{id:a.id},querySelector:()=>({contains:()=>false,set outerHTML(html){rendered.set(a.id,html);}})
  })) : [];
  await p.gp.refresh();
  await tick();
  const fire = async (lo,hi) => {
    const candidates=Array.from(timers).filter(([,delay])=>delay>=lo && delay<=hi);
    assert.equal(candidates.length,1,JSON.stringify([...timers.values()]));
    const [[fn,delay]]=candidates;
    timers.delete(fn);
    ms+=delay;
    await fn();
    await tick();
  };
  const start=p.calls.length;
  p.api.subscriptionActivity=()=>({...lanes(1,0,0,0,{},2),automaticWait:"capacity"});
  await fire(1750,1780);
  assert.match(rendered.get("a0"),/准备刷新/);
  await fire(90,90);
  assert.match(rendered.get("a0"),/等待空闲并发/);
  assert.doesNotMatch(rendered.get("a1")||"",/等待空闲并发/);
  assert.deepEqual(p.calls.slice(start),["subscriptionActivity"]);
  assert.equal([...timers.values()].filter(ms=>ms>5000).length,1);
  p.gp.close();
  assert.ok([...timers.values()].every(delay=>delay===1000 || delay>=60000));
});

test("手动刷新订阅期间离开再进入，复用在途请求，完成后只补读当前页的订阅", async () => {
  const p = await page(1);
  const a = Object.assign(p.rows[0], {status:"available",hasSession:true,token:{value:true}});
  let visible, markup="", activity=lanes();
  const row={contains:()=>false,set outerHTML(html){markup=html;}};
  p.node("root").querySelectorAll=selector=>selector===".gp-card[data-id]" ?
    [{dataset:{id:a.id},querySelector:()=>row}] : [];
  p.api.subscriptionActivity=()=>activity;
  p.api.refreshSubscription=()=>activity=lanes(0,1,0,0,{[a.id]:{owner:"manual",phase:"querying"}},2);
  p.api.subscriptionRows = ({ids}) => {
    visible = Array.from(ids);
    return {minutes:60,items:{}};
  };
  await p.gp.refresh();
  p.click("subscription-refresh",a.id);
  await tick();
  p.gp.close();
  markup="";
  await p.open();
  assert.match(markup,/正在刷新订阅信息/);
  p.click("subscription-refresh",a.id);
  assert.equal(p.calls.filter(cmd => cmd === "refreshSubscription").length,1);
  const count = p.queries.length;
  activity=lanes(0,0,0,0,{},3);
  p.events.progress({payload:{id:a.id,running:false,revision:3,result:{operation:1,change:"account"}}});
  await tick();
  assert.deepEqual(visible,[a.id]);
  assert.equal(p.queries.length,count);
  p.gp.close();
  await p.open();
  assert.doesNotMatch(p.card(a.id),/正在刷新订阅信息/);
  p.gp.close();
});

test("订阅排队 · 窗口通知中断时按位置恢复并只补读完成账号，不重发查询", async()=>{
  const p=await page(2);
  const a=Object.assign(p.rows[0],{status:"available",hasSession:true,token:{value:true}});
  const timers=new Map(), seen=[];
  p.sandbox.setTimeout=(fn,ms)=>{timers.set(fn,ms);return fn;};
  p.sandbox.clearTimeout=fn=>timers.delete(fn);
  p.sandbox.window.__TAURI__.event.listen=async()=>{throw Error("no event channel");};
  let markup="", activity=lanes();
  const row={contains:()=>false,set outerHTML(html){markup=html;}};
  p.node("root").querySelectorAll=selector=>selector===".gp-card[data-id]" ?
    [{dataset:{id:a.id},querySelector:()=>row}] : [];
  p.api.subscriptionActivity=()=>activity;
  p.api.refreshSubscription=()=>activity=lanes(0,1,0,1,{[a.id]:{owner:"manual",phase:"queued",position:1}},2);
  p.api.subscriptionRows=({ids})=>{
    seen.push(Array.from(ids));
    return {minutes:60,items:{[a.id]:{confirmedAt:1000,until:null,schedule:{mode:"off"}}}};
  };
  await p.gp.refresh();
  const poll=async () => {
    const timer=Array.from(timers).find(([,ms])=>ms===90 || ms===2000);
    assert.ok(timer);
    await timer[0]();
    await tick();
  };
  p.click("subscription-refresh",a.id);
  await tick();
  assert.match(markup,/手动排队 · 第 1 位/);
  activity=lanes(0,1,0,0,{[a.id]:{owner:"manual",phase:"querying"}},3);
  await poll();
  assert.match(markup,/正在刷新订阅信息/);
  activity=lanes(0,0,0,0,{},5);
  await poll();
  assert.doesNotMatch(markup,/正在刷新订阅信息|排队/);
  assert.match(markup,/无付费订阅 · 已确认/);
  assert.deepEqual(seen,[[a.id]]);
  assert.equal(p.calls.filter(cmd=>cmd==="refreshSubscription").length,1);
  p.gp.close();
});

async function closeSubscriptionError(p,id) {
  const issue=p.card(id).match(/data-act="subscription-dismiss"[^>]*data-issue="([^"]+)"/)?.[1];
  assert.ok(issue);
  let removed=false;
  const button={dataset:{act:"subscription-dismiss",issue},closest:selector=>
    selector==="[data-id]" ? {dataset:{id}} : {remove(){removed=true;}}};
  p.events.click({target:{closest:()=>button}});
  await tick();
  assert.ok(removed);
}

test("订阅错误关闭 · 只隐藏本账号本次提示，保留 Token 错误、订阅日期和重试计划", async () => {
  const p=await page(2), list=p.api.list, now=Math.floor(Date.now()/1000);
  const item={failure:"network",attemptedAt:now-10,confirmedAt:now-60,until:now+86400,
    schedule:{mode:"follow"},nextAt:now+600,retrying:true};
  for (const a of p.rows) Object.assign(a,{status:"available",hasSession:true,
    token:{value:true,checkedAt:now-30,attemptedAt:now-5,error:"请求超时"}});
  p.api.list=args=>({...list(args),subscriptions:{minutes:60,items:{a0:{...item},a1:{...item}}}});
  await p.gp.refresh();
  await tick();
  const before=p.calls.length;
  await closeSubscriptionError(p,"a0");
  assert.equal(p.calls.length,before);
  await p.gp.refresh();
  assert.doesNotMatch(p.card("a0"),/网络连接失败|subscription-dismiss/);
  for (const label of ["Token 检查失败","请求超时","本次未确认","原到期","自动重试"]) {
    assert.ok(p.card("a0").includes(label),label);
  }
  assert.match(p.card("a1"),/网络连接失败/);
  item.attemptedAt++;
  await p.gp.refresh();
  assert.match(p.card("a0"),/网络连接失败.*关闭订阅错误提示/s);
  p.gp.close();
});

test("关闭错误 · Token、试用与订阅按账号独立记忆，翻页、离页和重开窗口均不重弹",async()=>{
  const preferences=new Map(), at=Math.floor(Date.now()/1000);
  const sub={failure:"network",attemptedAt:at-30,schedule:{mode:"off"}};
  async function fixture() {
    const p=await page(21,{preferences}), list=p.api.list;
    for(const a of p.rows.slice(1,3)) Object.assign(a,{status:"available",hasSession:true,
      token:{value:true,checkedAt:at-100,attemptedAt:at-40,error:"检查报错原文"},
      trial:{value:false,checkedAt:at-100}});
    p.api.list=args=>({...list(args),subscriptions:{minutes:60,items:{a1:{...sub},a2:{...sub}}}});
    await p.gp.refresh();
    return p;
  }
  const p=await fixture(), a=p.rows[1];
  assert.match(p.card(a.id),/检查报错原文/);
  p.click("dismiss-issue",a.id);
  assert.match(p.card(a.id),/网络连接失败/);
  await closeSubscriptionError(p,a.id);
  p.click("next");await tick();p.click("prev");await tick();
  assert.doesNotMatch(p.card(a.id),/检查报错原文|网络连接失败/);
  assert.match(p.card("a2"),/检查报错原文[\s\S]*网络连接失败/);
  Object.assign(a.trial,{attemptedAt:at-20,error:"试用报错原文"});
  await p.gp.refresh();
  assert.match(p.card(a.id),/试用报错原文/);
  p.click("dismiss-issue",a.id);
  p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/报错原文|网络连接失败/);
  assert.match(p.card(a.id),/Token 有效[\s\S]*无试用资格[\s\S]*本次未确认/);
  p.gp.close();
  assert.doesNotMatch(JSON.stringify([...preferences]),/@example|报错原文|网络连接失败/);
  const q=await fixture(), b=q.rows[1];
  assert.doesNotMatch(q.card(b.id),/检查报错原文|网络连接失败/);
  b.trial={...a.trial};
  await q.gp.refresh();
  assert.doesNotMatch(q.card(b.id),/试用报错原文|网络连接失败/);
  b.trial.attemptedAt++;
  await q.gp.refresh();
  assert.match(q.card(b.id),/试用报错原文/);
  assert.doesNotMatch(q.card(b.id),/网络连接失败/);
  q.click("dismiss-issue",b.id);
  b.token.attemptedAt=at-5;sub.attemptedAt++;
  await q.gp.refresh();
  assert.match(q.card(b.id),/检查报错原文[\s\S]*网络连接失败/);
  q.gp.close();
});

test("关闭错误 · 订阅迟到通知和跳过不重弹，新的同秒失败与临时错误可以再关闭",async()=>{
  const p=await page(1),list=p.api.list,id="a0";
  const item={failure:"network",attemptedAt:90,schedule:{mode:"off"}};
  const panel=()=>({minutes:60,items:{[id]:{...item}}});
  Object.assign(p.rows[0],{hasSession:true,status:"available",token:{value:true}});
  p.api.list=args=>({...list(args),subscriptions:panel()});
  p.api.subscriptionRows=panel;
  await p.gp.refresh();
  await closeSubscriptionError(p,id);
  p.gp.close();await p.open();
  const event=async data=>{p.events.progress({payload:{id,...data}});await tick();};
  await event({running:false,result:{operation:1,change:"account"}});
  await event({running:false,result:{operation:2,change:"skipped"}});
  await p.gp.refresh();
  assert.doesNotMatch(p.card(id),/网络连接失败/);
  await event({running:true,revision:3});
  await event({running:false,revision:4,result:{operation:3,change:"account"}});
  await p.gp.refresh();
  assert.match(p.card(id),/网络连接失败/);
  await closeSubscriptionError(p,id);
  for(const operation of [4,5]){
    await event({running:false,issue:"storage",result:{operation,change:"skipped"}});
    await p.gp.refresh();
    assert.match(p.card(id),/存储恢复/);
    await closeSubscriptionError(p,id);
    p.gp.close();await p.open();
    assert.doesNotMatch(p.card(id),/网络连接失败|存储恢复/);
  }
  p.gp.close();
});

test("订阅套餐同步 · 卡片和列表局部更新，详情与编辑中保留输入和原到期日", async () => {
  const p = await page(2), list = p.api.list, at = Math.floor(Date.now()/1000);
  const a = Object.assign(p.rows[0],{status:"available",hasSession:true,token:{value:true},
    plan:"PLUS",planAt:at-200,planSource:"token",planError:"旧套餐错误"});
  p.api.list = args => ({...list(args),subscriptions:{minutes:60,items:{}}});
  await p.gp.refresh();
  const initial = p.records, row = {contains:()=>false}, badge = {dataset:{plan:a.plan}};
  const selectors = {".gs-row":row,".gp-meta .plan-badge":badge,".gp-plan-note":{remove(){removed++;}}};
  let removed = 0, plan = "PRO";
  const card = {dataset:{id:a.id},querySelector:selector=>selectors[selector]};
  p.node("root").querySelectorAll = selector => selector===".gp-card[data-id]" ? [card] : [];
  const seen = [];
  p.api.subscriptionRows = ({ids}) => {
    seen.push(Array.from(ids));
    return {minutes:60,items:{[a.id]:{schedule:{mode:"follow"},failure:"network",pause:"plan",
      until:at+43200,confirmedAt:at-100}},plans:{[a.id]:{plan,planAt:at,planSource:"subscription",planError:""}}};
  };
  const notify = operation => p.events.progress({payload:{id:a.id,running:false,result:{operation,change:"plan"}}});
  p.click("details",a.id);
  assert.match(p.node(".gp-dialog").innerHTML,/后台登录会话（Token 校验）/);
  notify(1);
  notify(1);
  await tick();
  assert.match(badge.outerHTML,/data-plan="PRO"/);
  assert.equal(removed,1);
  for (const label of ["本次未确认","原到期","套餐未勾选"]) assert.ok(row.outerHTML.includes(label),label);
  const detail=p.node(".gp-body").innerHTML;
  for (const label of ["PRO","订阅刷新","本次未确认","原到期"]) assert.ok(detail.includes(label),label);
  assert.doesNotMatch(detail,/旧套餐错误/);
  p.click("close");
  p.click("list");
  p.click("edit",a.id);
  p.node("#gp-note").value = "正在填写的备注";
  plan = "TEAM";
  notify(2);
  await tick();
  assert.match(badge.outerHTML,/data-plan="TEAM"/);
  assert.match(p.node("#gp-plan").innerHTML,/data-plan="TEAM"/);
  assert.equal(p.node("#gp-note").value,"正在填写的备注");
  assert.equal(p.records,initial);
  assert.deepEqual(seen,[[a.id],[a.id]]);
  assert.equal(p.queries.length,2);
  assert.ok(p.calls.every(call=>["subscriptionActivity","subscriptionRows","list"].includes(call)));
  p.gp.close();
});

test("旧列表晚于订阅刷新返回，保留新日期和新授权限制", async () => {
  const p = await page(2);
  const a = Object.assign(p.rows[0],{status:"available",hasSession:true,token:{value:true},
    plan:"PLUS",planAt:100,planSource:"token"});
  const list = p.api.list, at = Math.floor(Date.now()/1000);
  const panel = days => ({minutes:60,items:{[a.id]:{until:at+86400*days,confirmedAt:at}}});
  p.api.list = args => ({...list(args),subscriptions:panel(7)});
  await p.gp.refresh();
  let release;
  const original = p.api.list;
  p.api.list = args => new Promise(resolve => {release = () => resolve(original(args));});
  const loading = p.gp.refresh();
  await tick();
  p.api.subscriptionRows = () => ({...panel(15),
    plans:{[a.id]:{plan:"PRO",planAt:100,planSource:"subscription",planError:""}}});
  p.events.progress({payload:{id:a.id,running:false,result:{operation:1,change:"plan"}}});
  await tick();
  a.status = "retired";
  release();
  await loading;
  await tick();
  assert.match(p.card(a.id),/订阅剩余 15 天/);
  assert.match(p.card(a.id),/data-plan="PRO"/);
  assert.equal(p.calls.filter(action => action === "subscriptionRows").length,1);
  assert.match(p.card(a.id),/请先确认账号授权/);
  p.gp.close();
});

test("手动和自动刷新共享结果，两种通知顺序都只补读一次变更账号", async () => {
  const p = await page(20), list = p.api.list;
  const a = Object.assign(p.rows[0],{status:"available",hasSession:true,token:{value:true}});
  p.api.list = args => ({...list(args),subscriptions:{minutes:60,items:{}}});
  await p.gp.refresh();
  const seen = [];
  p.api.subscriptionRows = ({ids}) => {
    seen.push(Array.from(ids));
    return {minutes:60,items:{}};
  };
  const notify = (id,result) => p.events.progress({payload:{id,running:false,result,revision:3*result.operation}});
  for (const operation of [1,2]) {
    let done;
    p.api.refreshSubscription = () => new Promise(resolve => {done = resolve;});
    p.click("subscription-refresh",a.id);
    await tick();
    const result = {operation,change:"account"};
    p.events.progress({payload:{id:a.id,running:true,revision:3*operation-1}});
    if (operation === 1) notify(a.id,result);
    done(lanes(0,0,0,1,{[a.id]:{owner:"manual",phase:"queued",position:1}},3*operation-2));
    await tick();
    if (operation === 2) notify(a.id,result);
    notify(a.id,result);
    await tick();
    assert.equal(seen.length,operation);
    assert.deepEqual(seen.at(-1),[a.id]);
  }
  notify(a.id,{operation:3,change:"skipped"});
  notify("offscreen",{operation:4,change:"account"});
  await tick();
  assert.equal(seen.length,2);
  notify(a.id,{operation:5,change:"account"});
  notify("a1",{operation:6,change:"account"});
  await tick();
  assert.deepEqual(seen[2].sort(),["a0","a1"]);
  notify("offscreen",{operation:7,change:"page"});
  await tick();
  assert.equal(seen.length,4);
  assert.equal(seen[3].length,20);
  p.gp.close();
});

test("局部订阅读取晚于翻页或离开返回，不污染新一页", async () => {
  const p = await page(41), list=p.api.list;
  p.api.list = args => ({...list(args),subscriptions:{minutes:60,items:{}}});
  await p.gp.refresh();
  let done;
  p.api.subscriptionRows = () => new Promise(resolve => {done = resolve;});
  const start = id => p.events.progress({payload:{id,running:false,result:{operation:5,change:"account"}}});
  start("a40");
  await tick();
  p.click("next");
  await tick();
  done({minutes:60,proxyBlocked:true,items:{}});
  await tick();
  assert.doesNotMatch(p.node("#gs-notice").innerHTML,/订阅刷新已暂停/);
  start("a20");
  await tick();
  p.gp.close();
  done({minutes:60,proxyBlocked:true,items:{}});
  await p.open();
  assert.doesNotMatch(p.node("#gs-notice").innerHTML,/订阅刷新已暂停/);
  p.gp.close();
});

async function sessionPage() {
  const p = await page(2);
  const [account, other] = p.rows;
  Object.assign(account,{status:"available",hasSession:true,renewable:true,loginAt:1700000000,
    token:{value:true,checkedAt:1700000000},trial:{value:false,checkedAt:1700000001}});
  const current = {name:"ChatGPT Web",platform:"Windows",current:true,location:"Test City"};
  const device = {name:"Codex <test>",platform:"Windows",current:false,ticket:"one-ticket"};
  p.api.listSessions = request => {
    assert.equal(request.id,account.id);
    return {result:"listed",devices:[current,device],currentKnown:true,allTicket:"all-ticket"};
  };
  await p.gp.refresh();
  const body = p.node(".gp-dialog .gp-body");
  const footer = p.node(".gp-dialog footer");
  return {p,account,other,current,body,footer};
}

test("卡片和列表均可打开活动会话，单个退出需确认且只发送一次",async()=>{
  const {p,account,other,current,body,footer} = await sessionPage();
  assert.match(p.card(account.id),/data-act="sessions"(?! disabled)/);
  assert.match(p.card(other.id),/data-act="sessions" disabled/);
  assert.equal(p.calls.filter(action => action === "listSessions").length,0);
  p.click("list");
  assert.equal(p.node("#gp-records").className,"gp-list");
  p.click("sessions",account.id);
  await tick();
  assert.match(body.innerHTML,/当前会话/);
  assert.match(body.innerHTML,/Codex &lt;test&gt;/);
  assert.doesNotMatch(body.innerHTML,/one-ticket|all-ticket/);
  p.click("session-revoke",null,0);
  assert.doesNotMatch(footer.innerHTML,/session-confirm/);
  p.click("session-revoke",null,1);
  assert.match(footer.innerHTML,/确认退出/);
  p.click("session-back");
  assert.equal(p.calls.includes("revokeSession"),false);

  let finish;
  p.api.revokeSession = request => {
    assert.equal(request.id,account.id);
    assert.equal(request.ticket,"one-ticket");
    return new Promise(resolve => { finish = () => resolve({result:"listed",devices:[current],
      allTicket:"new-ticket",currentKnown:true,notice:"会话已退出，列表已刷新"}); });
  };
  p.click("session-revoke",null,1);
  p.click("session-confirm");
  p.click("session-confirm");
  assert.equal(p.calls.filter(action => action === "revokeSession").length,1);
  finish();
  await tick();
  assert.match(body.innerHTML,/会话已退出/);
  assert.doesNotMatch(body.innerHTML,/Codex/);
  assert.match(p.card(account.id),/可用/);
});

test("全部退出保留历史，未清理时通过独立的退出记录补存一次本地状态",async()=>{
  const {p,account,other,body,footer} = await sessionPage();
  p.api.logoutAllSessions = request => {
    assert.equal(request.id,account.id);
    assert.equal(request.ticket,"all-ticket");
    Object.assign(account,{status:"pending",hasSession:false,logoutUnsaved:true});
    return {result:"loggedOut",local:"pending",operation:"local-op",logoutCount:1};
  };
  const list = p.api.list;
  p.api.list = query => ({...list(query),logoutCount:account.logoutUnsaved ? 1 : 0});
  p.api.sessionFollowups = () => ({items:[{id:account.id,email:account.email,accepted:true,operation:"local-op"}],
    total:1,page:1,pages:1});
  p.api.retrySessionCleanup = request => {
    assert.equal(request.operation,"local-op");
    assert.equal(request.id,account.id);
    assert.equal(request.ticket,undefined);
    account.logoutUnsaved = false;
  };
  p.select(account.id);
  p.click("sessions",account.id);
  await tick();
  p.click("session-all");
  assert.match(body.innerHTML,/包括此账号在本应用中的会话/);
  assert.equal(p.calls.includes("logoutAllSessions"),false);
  p.click("session-confirm");
  await tick();
  assert.match(body.innerHTML,/ChatGPT 已受理全部退出/);
  assert.match(footer.innerHTML,/重试本机清理/);
  assert.match(p.card(account.id),/待登录/);
  assert.match(p.card(account.id),/上次<\/b>Token 有效/);
  assert.match(p.card(account.id),/上次<\/b>无试用资格/);
  assert.doesNotMatch(p.count,/已选/);
  assert.match(p.card(other.id),/待检查/);

  p.click("close");
  assert.match(p.card(account.id),/data-act="sessions" disabled/);
  p.click("sessions",account.id);
  assert.equal(p.node(".gp-dialog").open,false);
  assert.match(p.node("#gp-session-notice").innerHTML,/查看并处理/);
  p.click("session-review");
  await tick();
  assert.match(body.innerHTML,/重试本机清理/);
  assert.doesNotMatch(body.innerHTML,/local-op/);
  p.click("session-resolve",null,0);
  await tick();
  assert.match(body.innerHTML,/本机授权已清理/);
  assert.match(p.card(account.id),/data-act="sessions" disabled/);
  assert.equal(p.calls.filter(action => action === "listSessions").length,1);
  assert.equal(p.calls.filter(action => action === "logoutAllSessions").length,1);
  assert.equal(p.calls.filter(action => action === "retrySessionCleanup").length,1);
});

test("退出结果未知时撤销旧按钮，开启隐私模式后迟到的列表无法重开弹窗",async()=>{
  const {p,account,body,footer} = await sessionPage();
  p.api.logoutAllSessions = () => Promise.reject("模拟连接断开");
  p.click("sessions",account.id);
  await tick();
  p.click("session-all");
  p.click("session-confirm");
  await tick();
  assert.match(body.innerHTML,/未能确认退出结果/);
  assert.match(footer.innerHTML,/刷新列表/);
  p.click("session-confirm");
  assert.equal(p.calls.filter(action => action === "logoutAllSessions").length,1);

  let finish;
  p.api.listSessions = () => new Promise(resolve => { finish = resolve; });
  p.click("session-refresh");
  p.gp.context({...p.ctx,privacy:true});
  finish({result:"listed",devices:[{name:"private-name",location:"private-location"}]});
  await tick();
  assert.equal(p.node(".gp-dialog").open,false);
  assert.doesNotMatch(body.innerHTML,/private-name|private-location/);
});

test("全部退出已受理后，账号列表读取失败仍保留了操作回执",async()=>{
  const {p,account,body} = await sessionPage();
  p.api.logoutAllSessions = () => ({result:"loggedOut",local:"saved"});
  p.click("sessions",account.id);
  await tick();
  p.click("session-all");
  p.api.list = () => { throw "模拟账号读取失败"; };
  p.click("session-confirm");
  await tick();
  assert.equal(p.node(".gp-dialog").open,true);
  assert.match(body.innerHTML,/已受理全部退出/);
  assert.match(p.records,/模拟账号读取失败/);
});


test("成功的空列表、刷新失败和恢复分开展示，旧操作凭据不再可用",async()=>{
  const {p,account,body,footer} = await sessionPage();
  const header = p.node(".gp-dialog header");
  const pages = p.calls.filter(action=>action==="list").length;
  const listed = p.api.listSessions;
  p.click("sessions",account.id);
  await tick();
  assert.match(header.innerHTML,/2 个会话/);
  p.api.listSessions = () => ({result:"failed",message:"会话管理请求被拒绝"});
  p.click("session-refresh");
  await tick();
  assert.match(body.innerHTML,/会话管理请求被拒绝/);
  assert.doesNotMatch(body.innerHTML,/当前没有活动会话|Codex|session-revoke/);
  assert.doesNotMatch(header.innerHTML,/个会话/);
  assert.match(footer.innerHTML,/session-refresh/);
  p.click("session-revoke",null,1);
  p.click("session-all");
  p.click("session-confirm");
  assert.equal(p.calls.includes("revokeSession") || p.calls.includes("logoutAllSessions"),false);
  p.api.listSessions = () => ({result:"listed",devices:[],currentKnown:false});
  p.click("session-refresh");
  await tick();
  assert.match(header.innerHTML,/0 个会话/);
  assert.match(body.innerHTML,/当前没有活动会话/);
  assert.doesNotMatch(footer.innerHTML,/session-all/);
  p.api.listSessions = listed;
  p.click("session-refresh");
  await tick();
  assert.match(body.innerHTML,/Codex/);
  assert.equal(p.calls.filter(action=>action==="list").length,pages);
  assert.equal(p.calls.filter(action=>action==="listSessions").length,4);
});

test("长设备列表保留每一行，跨组重排后重试仍只使用目标的新凭据",async()=>{
  const {p,account,current,body} = await sessionPage();
  const devices = [current,...Array.from({length:199},(_,i)=>({
    name:"Codex",platform:"Windows",ticket:"credential-"+(i+1)
  }))];
  const listed = {result:"listed",devices,currentKnown:true,allTicket:"all"};
  p.api.listSessions = () => listed;
  p.click("sessions",account.id);
  await tick();
  const rendered = () => body.innerHTML;
  assert.match(rendered(),/aria-describedby="gp-session-count"/);
  assert.deepEqual(Array.from(rendered().matchAll(/role="listitem" aria-posinset="(\d+)" aria-setsize="200"/g),m=>Number(m[1])),
    Array.from({length:200},(_,i)=>i+1));
  assert.deepEqual(Array.from(rendered().matchAll(/data-row="(\d+)"/g),m=>Number(m[1])),
    Array.from({length:199},(_,i)=>i+1));
  const sent = [];
  p.api.revokeSession = ({ticket}) => {
    sent.push(ticket);
    const moved = devices.slice();
    moved[199] = moved[8];
    moved[8] = {...devices[199],ticket:"moved-ticket"};
    return {...listed,devices:moved,retry:{kind:"one",index:8,timeout:true}};
  };
  p.click("session-revoke",null,199);
  p.click("session-confirm");
  await tick();
  assert.match(rendered(),/data-row="8"[^>]*>再次退出/);
  assert.doesNotMatch(rendered(),/credential-|moved-ticket/);
  p.click("session-revoke",null,8);
  p.click("session-confirm");
  await tick();
  assert.deepEqual(sent,["credential-199","moved-ticket"]);
});

test("当前授权失效时立即撤销三个入口和旧勾选，复查失败不抹掉历史试用",async()=>{
  const {p,account,other,body,footer} = await sessionPage();
  p.select(account.id); p.select(other.id);
  p.api.revokeSession = () => ({result:"blocked",exitUnconfirmed:true,
    restriction:{reason:"invalidSessionUnsaved",invalidAt:1700000009,outcome:"failed"}});
  p.click("sessions",account.id); await tick();
  p.click("session-revoke",null,1); p.click("session-confirm"); await tick();
  assert.match(body.innerHTML,/授权已失效.*退出结果未确认/);
  assert.doesNotMatch(body.innerHTML,/Codex|data-act="session-/);
  assert.match(footer.innerHTML,/返回账号/);
  assert.doesNotMatch(footer.innerHTML,/session-/);
  assert.match(p.count,/已选 1/);
  assert.match(p.card(account.id),/已停用/);
  assert.match(p.card(account.id),/Token 失效/);
  assert.match(p.card(account.id),/上次<\/b>无试用资格/);
  assert.doesNotMatch(p.card(account.id),/上次<\/b>Token|Token 有效/);
  assert.match(p.card(account.id),/data-act="login"(?! disabled)/);
  p.click("close");
  const before = p.calls.length;
  for (const key of ["token","trial","sessions"]) {
    assert.ok(p.card(account.id).includes('data-act="'+key+'" disabled'));
    p.click(key,account.id);
    assert.equal(p.node(".gp-dialog").open,false);
  }
  assert.equal(p.calls.length,before);
  p.click("login",account.id);
  assert.match(p.node(".gp-dialog").innerHTML,/重新登录 GPT/);
});

test("单退错误只标记目标行，取消重试保留错误，进度只接受当前操作",async()=>{
  const {p,account,current,body} = await sessionPage();
  const mac = {name:"Codex",platform:"macOS",ticket:"first",location:"Tokyo",lastLoginAt:1700000000};
  const win = {name:"Codex",platform:"Windows",ticket:"second"};
  p.api.listSessions = () => ({result:"listed",devices:[current,mac,win],currentKnown:true,allTicket:"all"});
  p.click("sessions",account.id); await tick();
  const header = p.node(".gp-dialog header");
  assert.match(header.innerHTML,/3 个会话/);
  p.click("session-revoke",null,1);
  assert.match(body.innerHTML,/macOS.*Tokyo.*最近登录/);
  assert.doesNotMatch(body.innerHTML,/Windows/);
  let finish,op;
  p.api.revokeSession = req => new Promise(resolve=>{op=req;finish=resolve;});
  p.click("session-confirm");
  assert.equal(op.ticket,"first");
  p.events.progress({payload:{stage:"sessionCheck",taskId:op.requestId-1,id:account.id}});
  assert.doesNotMatch(body.innerHTML,/正在核对设备/);
  p.events.progress({payload:{stage:"sessionCheck",taskId:op.requestId,id:account.id}});
  assert.match(body.innerHTML,/正在核对设备/);
  finish({result:"listed",devices:[current,win,{...mac,ticket:"fresh-ticket"}],
    currentKnown:true,allTicket:"all",retry:{kind:"one",index:2,timeout:true}});
  await tick();
  const rows = body.innerHTML.split('role="listitem"').slice(1);
  assert.equal(rows.length,3);
  assert.match(rows[1],/Windows.*data-row="1"[^>]*>退出会话/s);
  assert.match(rows[2],/macOS.*data-row="2"[^>]*>再次退出/s);
  assert.equal((body.innerHTML.match(/role="alert">/g)||[]).length,1);
  assert.doesNotMatch(body.innerHTML,/fresh-ticket/);
  p.click("session-revoke",null,2); p.click("session-back");
  assert.match(body.innerHTML,/再次退出/);
  p.click("session-revoke",null,2); p.click("session-confirm");
  assert.equal(op.ticket,"fresh-ticket");
  finish({result:"listed",devices:[current,win,mac],currentKnown:true,allTicket:"all",
    retry:{kind:"one",index:2,timeout:false}});
  await tick();
  assert.match(body.innerHTML,/重试退出/);
  assert.doesNotMatch(body.innerHTML,/再次退出/);
  p.api.listSessions = () => ({result:"failed",message:"普通错误"});
  p.click("session-refresh");await tick();
  assert.doesNotMatch(body.innerHTML,/Codex|退出会话|没有活动会话/);
  assert.doesNotMatch(header.innerHTML,/个会话/);
  assert.equal(p.calls.filter(x=>x==="revokeSession").length,2);
  assert.equal(p.queries.length,2);
});

test("全部退出拒绝后只在底部展示重试，取消不提交，超时只留刷新",async()=>{
  const {p,account,current,body,footer} = await sessionPage();
  p.click("sessions",account.id);await tick();
  p.api.logoutAllSessions = () => ({result:"listed",devices:[current],currentKnown:true,allTicket:"updated",retry:{kind:"all"}});
  p.click("session-all");p.click("session-confirm");await tick();
  assert.match(body.innerHTML,/当前会话/);
  assert.match(footer.innerHTML,/全部退出失败.*重试全部退出/s);
  p.click("session-all");p.click("session-back");
  assert.match(footer.innerHTML,/重试全部退出/);
  assert.equal(p.calls.filter(x=>x==="logoutAllSessions").length,1);
  p.api.logoutAllSessions = ({ticket}) => {
    assert.equal(ticket,"updated");
    return {result:"uncertain",message:"全部退出请求超时，请刷新核对",logoutCount:1};
  };
  p.click("session-all");p.click("session-confirm");await tick();
  assert.match(footer.innerHTML,/刷新列表/);
  assert.doesNotMatch(footer.innerHTML,/session-all|session-cleanup/);
  assert.doesNotMatch(body.innerHTML,/当前会话/);
  assert.match(p.card(account.id),/可用/);
  assert.equal(p.queries.length,2);
});

test("退出进行中关闭弹窗、切换页面不能重复发起，后台结束不重开",async()=>{
  const {p,account} = await sessionPage();
  let finish;
  p.api.revokeSession = () => new Promise(resolve=>{finish=resolve;});
  p.click("sessions",account.id);await tick();
  p.click("session-revoke",null,1);p.click("session-confirm");p.click("close");
  assert.match(p.card(account.id),/处理活动会话中/);
  for (const action of ["sessions","login","token","trial"]) p.click(action,account.id);
  assert.equal(p.node(".gp-dialog").open,false);
  p.gp.close();await p.open();
  assert.match(p.card(account.id),/data-act="sessions" disabled/);
  finish({result:"uncertain",message:"late message"});
  await tick();
  assert.doesNotMatch(p.records,/处理活动会话中/);
  assert.equal(p.node(".gp-dialog").open,false);
  assert.match(p.card(account.id),/data-act="sessions"(?! disabled)/);
  assert.equal(p.calls.filter(x=>x==="listSessions").length,1);
  assert.equal(p.calls.filter(x=>x==="revokeSession").length,1);
});

test("重启后跨筛选读取退出记录，分别核对和清理，不暴露操作号或地点",async()=>{
  const {p,account,body,footer} = await sessionPage();
  p.gp.context({...p.ctx,privacy:true});
  const list = p.api.list;
  let saved = false;
  p.api.list = query => ({...list(query),logoutCount:saved ? 1 : 2});
  p.api.sessionFollowups = () => ({items:[
    {id:"else",email:"else@example.test",accepted:true,operation:"hidden-key"},
    {id:account.id,email:account.email,accepted:false,operation:"other-key"}
  ],total:2,page:1,pages:1});
  await p.gp.refresh();
  p.click("session-review");await tick();
  assert.doesNotMatch(body.innerHTML,/else@|hidden-key|other-key/);
  assert.match(body.innerHTML,/刷新核对/);
  p.click("close");
  p.click("session-review");await tick();
  p.api.retrySessionCleanup = () => {throw "secret-message";};
  p.click("session-resolve",null,0);await tick();
  assert.match(footer.innerHTML,/重试本机清理/);
  assert.doesNotMatch(body.innerHTML,/secret-message/);
  p.api.retrySessionCleanup = ({operation,id})=>{
    assert.equal(id,"else");assert.equal(operation,"hidden-key");saved=true;return {changed:true,logoutCount:1};
  };
  p.click("session-cleanup");p.click("session-cleanup");await tick();
  assert.match(body.innerHTML,/授权已更新/);
  assert.doesNotMatch(footer.innerHTML,/重试本机清理/);
  assert.equal(p.calls.filter(x=>x==="retrySessionCleanup").length,2);
  assert.equal(p.calls.includes("listSessions"),false);
  p.click("close");p.click("session-review");await tick();
  p.click("session-resolve",null,1);await tick();
  assert.equal(p.calls.filter(x=>x==="listSessions").length,1);
  assert.doesNotMatch(body.innerHTML,/Test City/);
  assert.equal(p.calls.includes("logoutAllSessions"),false);
});

test("GPT 重进先按最新隐私设置请求一页，读取期间准备房卡和加载提示", async () => {
  const p = await page();
  await p.search("unique");
  p.gp.close();
  const order = [];
  const list = p.api.list;
  let finish;
  p.api.list = req => {
    order.push(["list",req.query,req.page]);
    return new Promise(resolve => { finish = () => resolve(list(req)); });
  };
  p.gp.open({...p.ctx,privacy:true,get cards() { order.push(["cards"]); return []; }});
  assert.deepEqual(order,[["list","",1],["cards"]]);
  assert.match(p.records,/正在读取账号/);
  finish();
  await tick();
  assert.equal(p.queries.length,3);
  assert.doesNotMatch(p.records,/u40@example\.test/);
});

async function idlePage() {
  const p = await page();
  const timers = new Map(), calls = [], inputs = new EventTarget();
  const frames = [], classes = new Set();
  let now = 0;
  const {sandbox} = p, core = sandbox.window.__TAURI__.core;
  sandbox.window.requestAnimationFrame = fn => frames.push(fn);
  sandbox.document.documentElement = {classList:{
    add:key => classes.add(key), remove:key => classes.delete(key), contains:key => classes.has(key)
  }};
  const invoke = core.invoke;
  core.invoke = async (name,args) => {
    if (name === "gpt_command") return invoke(name,args);
    calls.push(name);
  };
  Object.assign(sandbox.document, {
    visibilityState:"visible", querySelector:() => null,
    addEventListener:inputs.addEventListener.bind(inputs)
  });
  Object.assign(sandbox, {
    AbortController, performance:{ now:() => now },
    setTimeout(fn,ms) { timers.set(fn,now + ms); return fn; },
    clearTimeout(fn) { timers.delete(fn); }
  });
  function advance(ms) {
    now += ms;
    for (const [fn,at] of [...timers]) if (at <= now) { timers.delete(fn); fn(); }
  }
  return {p,calls,inputs,timers,advance,classes,frame:() => frames.splice(0).forEach(fn => fn())};
}

test("快速往返不反复安装全局输入监听，离页等待期间重进会撤销候选计时", async () => {
  const {p,inputs,timers,advance} = await idlePage();
  for (let i=0;i<8;i++) {
    p.gp.close();
    advance(200);
    assert.equal(getEventListeners(inputs,"pointermove").length,0);
    await p.open();
    assert.equal(timers.size,0);
  }
  p.gp.close();
  advance(1500);
  assert.equal(getEventListeners(inputs,"pointermove").length,1);
  await p.open();
  assert.equal(getEventListeners(inputs,"pointermove").length,0);
  assert.equal(timers.size,0);
});

async function switchQuickly(p,advance,count = 5) {
  for (let i = 0; i < count; i++) {
    if (i) { advance(240); await p.open(); }
    p.gp.close();
  }
}

test("连续快速切页后只在最后一次离页空闲满 12 秒回收，普通访问仍等一分钟", async () => {
  const {p,calls,advance,timers} = await idlePage();
  await switchQuickly(p,advance);
  advance(11999);
  assert.deepEqual(calls,[]);
  advance(1);
  assert.deepEqual(calls,["release_idle_gpt_view"]);
  assert.equal(timers.size,0);
  await p.open();
  p.gp.close();
  advance(59999);
  assert.equal(calls.length,1);
  advance(1);
  assert.equal(calls.length,2);
});

test("快速切页后操作其他页面按普通空闲时间等待，返回 GPT 撤销回收", async () => {
  const {p,calls,advance,inputs} = await idlePage();
  await switchQuickly(p,advance);
  advance(2000);
  inputs.dispatchEvent(new Event("keydown"));
  advance(59999);
  assert.deepEqual(calls,[]);
  advance(1);
  assert.equal(calls.length,1);
  await p.open();
  await switchQuickly(p,advance);
  advance(11999);
  await p.open();
  advance(65000);
  assert.equal(calls.length,1);
  assert.equal(getEventListeners(inputs,"keydown").length,0);
});

test("少量切页和中途停留不累计为连续快速进出", async () => {
  const {p,calls,advance} = await idlePage();
  await switchQuickly(p,advance,4);
  advance(12001);
  assert.deepEqual(calls,[]);
  await p.open();
  await switchQuickly(p,advance,4);
  advance(59999);
  assert.deepEqual(calls,[]);
  advance(1);
  assert.deepEqual(calls,["release_idle_gpt_view"]);
});

test("快速切换仅在进入 GPT 这一帧跳过导航过渡，离页保留原动画", async () => {
  const {p,advance,frame,classes} = await idlePage();
  await switchQuickly(p,advance,4);
  assert.equal(classes.size,0);
  advance(200);
  await p.open();
  p.gp.close();
  assert.equal(classes.size,0);
  advance(200);
  await p.open();
  assert.ok(classes.has("gp-quick-tabs"));
  frame();
  assert.ok(classes.has("gp-quick-tabs"));
  frame();
  assert.equal(classes.size,0);
  p.gp.close();
  assert.equal(classes.size,0);
  advance(200);
  await p.open();
  assert.ok(classes.has("gp-quick-tabs"));
  p.gp.close();
  assert.equal(classes.size,0);
  frame(); frame();
  advance(2100);
  await p.open();
  assert.equal(classes.size,0);
  p.gp.close();
  assert.equal(classes.size,0);
});

test("GPT 离页后连续空闲一分钟只提示一次，操作期间顺延，重进撤销", async () => {
  const {p,calls,inputs,timers,advance} = await idlePage();
  advance(90000);
  assert.deepEqual(calls,[]);
  p.gp.close();
  advance(40000);
  inputs.dispatchEvent(new Event("keydown"));
  advance(59999);
  assert.deepEqual(calls,[]);
  advance(1);
  assert.deepEqual(calls,["release_idle_gpt_view"]);
  advance(90000);
  assert.equal(calls.length,1);
  assert.equal(timers.size,0);
  assert.equal(getEventListeners(inputs,"pointermove").length,0);
  await p.open();
  p.gp.close();
  advance(59000);
  await p.open();
  assert.equal(timers.size,0);
  assert.equal(getEventListeners(inputs,"keydown").length,0);
  advance(61000);
  assert.equal(calls.length,1);
  assert.deepEqual(p.calls,["list","list","list"]);
});

test("GPT 后台任务、隐藏窗口或打开对话框时跳过空闲回收", async () => {
  const {p,calls,inputs,advance} = await idlePage();
  p.gp.close();
  p.sandbox.document.visibilityState = "hidden";
  inputs.dispatchEvent(new Event("visibilitychange"));
  p.sandbox.document.visibilityState = "visible";
  advance(60001);
  await p.open();
  p.gp.close();
  p.sandbox.document.querySelector = () => ({open:true});
  advance(60001);
  await p.open();
  p.gp.close();
  p.sandbox.document.querySelector = selector => selector.includes("aria-busy") ? {} : null;
  advance(60001);
  await p.open();
  p.gp.close();
  p.sandbox.document.querySelector = () => null;
  p.sandbox.document.getElementById = id => id === "confirmModal" ? {offsetHeight:180} : null;
  advance(60001);
  p.sandbox.document.getElementById = () => null;
  p.rows[40].hasSession = true;
  await p.open();
  let finish;
  p.api.run = () => new Promise(resolve => { finish = resolve; });
  p.click("token","a40"); p.submit(); await tick();
  p.gp.close();
  advance(60001);
  finish({rows:[{id:"a40",outcome:"failed",text:"模拟结果"}]});
  await tick();
  assert.deepEqual(calls,[]);
  await p.open();
  assert.match(p.card("a40"),/模拟结果/);
});

test("筛选计数、末页和勾选跟随当前匹配范围", async () => {
  const p = await page();
  await p.search("unique");
  assert.match(p.count,/匹配 1 .*共 41/);
  p.select("a0");
  p.rows[0].note = "other";
  await p.gp.refresh();
  assert.match(p.count,/匹配 0 .*共 41/);
  assert.doesNotMatch(p.count,/已选/);
});

test("全选跳过异常记录并单独显示数量", async () => {
  const p = await page(3);
  p.rows[0] = { damaged:true, email:"", note:"", issue:"资料异常" };
  await p.gp.refresh();
  p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  assert.match(p.count,/已选 2/);
  assert.match(p.count,/已隔离 1/);
});

test("翻页保留勾选，离页保留筛选和页码，清空所有勾选", async () => {
  const p = await page();
  await p.search("example");
  p.select("a40");
  p.click("next"); await tick(); p.click("next"); await tick(); p.select("a0");
  assert.match(p.count,/已选 2/);
  p.gp.close();
  await p.open();
  assert.match(p.pager,/3 \/ 3/);
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node(".gp-search input").value,"example");
  p.gp.close();
  p.rows.pop();
  await p.open();
  assert.match(p.pager,/2 \/ 2/);
});

test("房卡不可用时同步更新已打开的详情", async () => {
  const p = await page(2);
  p.click("details","a0");
  p.gp.context({...p.ctx,cards:null});
  assert.match(p.node(".gp-body").innerHTML,/暂时无法确认/);
});

function editorValues(html) {
  return Array.from(html.matchAll(/<strong>([^<]+)<\/strong>/g),m=>m[1]);
}

function secretControls(p, id, act = "reveal") {
  const controls = {};
  for (const field of ["password","mfa"]) {
    const code = {textContent:"••••",classList:{add(){},remove(){}}};
    const input = {name:field,type:"password"};
    const entry = {dataset:{field},querySelector:s=>s==="code" ? code : s==="input" ? input : button};
    const button = {
      dataset:{act},isConnected:true,parentElement:entry,title:field==="mfa" ? "查看2FA 密钥" : "查看登录密码",
      closest:s=>s==="[data-field]" ? entry : {dataset:{id}},setAttribute(){},
    };
    input.parentElement = entry;
    controls[field] = {code,input,button,click:()=>p.events.click({target:{closest:()=>button}})};
  }
  return controls;
}

test("同一账号密码和 2FA 可以同时查看，各自计时、单独隐藏，查看另一账号时收起原账号", async () => {
  const p = await page(2), timers = new Set();
  p.sandbox.setTimeout = (fn,ms) => { assert.equal(ms,8000); timers.add(fn); return fn; };
  p.sandbox.clearTimeout = fn => timers.delete(fn);
  const {password,mfa} = secretControls(p,"a0");
  p.api.reveal = ({field}) => "demo-"+field;
  password.click(); await tick();
  const [expire] = timers;
  mfa.click(); await tick();
  assert.equal(password.code.textContent,"demo-password");
  assert.equal(mfa.code.textContent,"demo-mfa");
  assert.equal(timers.size,2);
  expire();
  assert.equal(password.code.textContent,"••••");
  assert.equal(mfa.code.textContent,"demo-mfa");
  password.click(); await tick();
  mfa.click(); await tick();
  assert.equal(mfa.code.textContent,"••••");
  assert.equal(password.code.textContent,"demo-password");
  const other = secretControls(p,"a1");
  other.mfa.click(); await tick();
  assert.equal(password.code.textContent,"••••");
  assert.equal(other.mfa.code.textContent,"demo-mfa");
  p.events.blur();
  assert.equal(other.mfa.code.textContent,"••••");
  assert.equal(timers.size,0);
  assert.equal(p.calls.filter(x=>x==="reveal").length,4);
  p.gp.close();
});

test("两项查看请求逆序完成时互不覆盖，重复点击和离页后忽略迟到的明文", async () => {
  const p = await page(1), pending = [];
  const {password,mfa} = secretControls(p,"a0");
  p.sandbox.setTimeout = () => 1;
  p.api.reveal = () => new Promise(resolve => pending.push(resolve));
  password.click(); mfa.click();
  pending[1]("demo-mfa"); pending[0]("demo-password"); await tick();
  assert.equal(password.code.textContent,"demo-password");
  assert.equal(mfa.code.textContent,"demo-mfa");
  p.events.blur();
  password.click(); password.click();
  assert.equal(pending.length,3);
  pending[2]("old"); await tick();
  assert.equal(password.code.textContent,"••••");
  password.click(); mfa.click();
  p.gp.close();
  pending[3]("old"); pending[4]("old"); await tick();
  assert.equal(password.code.textContent,"••••");
  assert.equal(mfa.code.textContent,"••••");
});

test("账号表单输入的密码和 2FA 独立显隐，关闭表单清除明文计时器", async () => {
  const p = await page(1), timers = new Set();
  p.click("add");
  const {password,mfa} = secretControls(p,null,"peek");
  p.node(".gp-dialog").querySelectorAll = s => s==="[data-secret]" ? [password.input,mfa.input] : [];
  p.sandbox.setTimeout = (fn,ms) => { assert.equal(ms,8000); timers.add(fn); return fn; };
  p.sandbox.clearTimeout = fn => timers.delete(fn);
  password.click(); mfa.click();
  assert.equal(password.input.type,"text");
  assert.equal(mfa.input.type,"text");
  assert.equal(timers.size,2);
  password.click();
  assert.equal(password.input.type,"password");
  assert.equal(mfa.input.type,"text");
  p.click("close");
  assert.equal(timers.size,0);
  assert.equal(mfa.input.type,"password");
  p.gp.close();
});

test("受限账号单项复制使用一次性请求，切换隐私、只读、离页后丢弃结果", async () => {
  for (const action of ["copy","privacy","readOnly","leave","detach"]) {
    const p=await page(1);
    Object.assign(p.rows[0],{status:"officialDisabled",hasPassword:true,hasMfa:true});
    await p.gp.refresh();
    const requests=[];
    let release;
    p.api.prepareCopy=req=>new Promise(resolve=>{requests.push(req);release=resolve});
    p.api.finishCopy=req=>{requests.push(req)};
    const button={
      dataset:{act:"copy"},isConnected:true,title:"复制 2FA 密钥",
      closest:s=>s==="[data-field]" ? {dataset:{field:"mfa"}} : {dataset:{id:"a0"},querySelector:()=>null},
      setAttribute(){},removeAttribute(){},
    };
    p.events.click({target:{closest:()=>button}});
    await tick();
    assert.equal(requests[0]?.action,"prepareCopy");
    assert.equal(requests[0].id,"a0");
    assert.equal(requests[0].field,"mfa");
    if(action==="leave")p.gp.close();
    if(action==="detach")button.isConnected=false;
    if(action==="privacy"||action==="readOnly")p.gp.context({...p.ctx,[action]:true});
    release("opaque-1");
    await tick();
    assert.equal(requests[1]?.action,"finishCopy");
    assert.equal(requests[1].ticket,"opaque-1");
    assert.equal(requests[1].commit,action==="copy");
    assert.ok(!p.calls.includes("reveal")&&!p.calls.includes("run"));
    assert.equal(p.toasts.length,0);
    p.gp.close();
  }
});

test("复制完整邮箱，重试失败时清掉旧对勾且只在当前卡片显示安全提示", async () => {
  const p = await page(1);
  const email = "a".repeat(60) + "@example.test";
  Object.assign(p.rows[0], {email, status:"retired"});
  await p.gp.refresh();
  let written, warning;
  p.sandbox.navigator = {clipboard:{writeText:async value => { written = value; }}};
  p.sandbox.document.createElement = () => ({setAttribute(){}, remove(){warning = null;}});
  const card = {dataset:{id:"a0"}, querySelector:selector =>
    selector === ".gp-credentials" ? {append:el => {warning = el;}} : warning};
  const button = {dataset:{act:"email"}, isConnected:true, closest:() => card, setAttribute(){}};
  const copy = async () => { p.events.click({target:{closest:() => button}}); await tick(); };
  await copy();
  assert.equal(written,email);
  assert.equal(button.dataset.copied,"true");
  p.sandbox.navigator.clipboard.writeText = async () => { throw Error("PRIVATE"); };
  await copy();
  assert.equal(button.dataset.copied,undefined);
  assert.equal(button.title,"复制邮箱");
  assert.equal(warning.textContent,"邮箱复制失败，请重试。");
  assert.deepEqual(p.toasts,[]);
  p.gp.close();
});

test("添加账号的四项状态在表单后、保存操作前，三个选项仍使用原始表单字段", async () => {
  const p=await page(1);
  p.click("add");
  const html=p.node(".gp-dialog").innerHTML;
  assert.deepEqual(editorValues(html),["待检查","待登录","未检查","未查询"]);
  assert.doesNotMatch(html,/gp-state-line|gp-login-hint/);
  assert.ok(html.indexOf("账号状态")>html.indexOf('name="note"'));
  assert.ok(html.indexOf("未查询")<html.indexOf("保存后登录 GPT"));
  assert.deepEqual([...html.matchAll(/<select name="(\w+)"/g)].map(m=>m[1]),["method","sms","payment"]);
  assert.match(html,/Token 校验通过后自动转为/);
});

test("编辑弹窗同步四项结果，试用受限不覆盖可用、已登录和 Token 有效",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,loginAt:100,token:{value:true,checkedAt:120},
    trial:{value:false,checkedAt:130},method:"邮箱注册",payment:"巴西 PIX",sms:"否"});
  await p.gp.refresh();p.click("edit",a.id);
  const html=p.node(".gp-dialog").innerHTML;
  assert.deepEqual(editorValues(html),["可用","已登录","有效","无资格"]);
  for(const option of [a.method,a.sms,a.payment])assert.ok(html.includes("selected>"+option+"</option>"));
  a.trial={...a.trial,error:"PRIVATE",restricted:true,attemptedAt:140};
  await p.gp.refresh();
  const summary=()=>p.node("#gp-health").innerHTML;
  assert.deepEqual(editorValues(summary()),["可用","已登录","有效","查询受限"]);
  assert.doesNotMatch(summary(),/PRIVATE/);
  a.trial={value:true,checkedAt:160};
  a.token={value:true,checkedAt:120,error:"PRIVATE",attemptedAt:170};
  await p.gp.refresh();
  assert.deepEqual(editorValues(summary()),["可用","已登录","检查失败","有资格"]);
  assert.doesNotMatch(summary(),/PRIVATE/);
});

test("旧详情里的停用操作完成时不能关掉另一个账号的编辑框", async () => {
  const p = await page(2);
  let finish;
  p.api.retire = () => new Promise(resolve => { finish = resolve; });
  p.click("details","a0"); p.click("retire"); p.click("close");
  p.click("details","a1"); p.click("edit");
  const editor = p.node(".gp-dialog");
  assert.equal(editor.open,true);
  finish();
  await tick();
  assert.equal(editor.open,true);
  assert.equal(editor.dataset.type,"edit");
});

test("同一轮的刷新合并为一次读取和一次最终核对", async () => {
  const p = await page();
  const before = p.calls.length;
  await Promise.all(Array.from({length:8},()=>p.gp.refresh()));
  assert.ok(p.calls.length-before <= 2);
});

test("在途筛选、手动复核和新搜索合并时保留复核意图，只发最后一个搜索词", async () => {
  const p = await page(3);
  const list = p.api.list;
  let release;
  p.api.list = req => new Promise(resolve => { release = () => resolve(list(req)); });
  p.events.change({target:{value:"pending",matches:()=>true}});
  await tick();
  const manual = p.gp.refresh();
  await p.search("unique");
  assert.equal(p.queries.length,2);
  p.api.list = list;
  release();
  await manual;
  assert.equal(p.queries.length,3);
  assert.equal(p.queries.at(-1).query,"unique");
  assert.equal(p.queries.at(-1).recheck,true);
  assert.match(p.count,/匹配 1/);
  await p.search("work");
  assert.equal(p.queries.at(-1).recheck,undefined);
});

test("旧读取晚到时不会覆盖重进后显示的列表", async () => {
  const p = await page(2);
  const list = p.api.list;
  let resolve;
  p.api.list = () => new Promise(r => { resolve = r; });
  const old = p.gp.refresh();
  p.gp.close();
  p.api.list = list;
  await p.open();
  resolve({accounts:[],readOnly:false});
  await old;
  assert.match(p.count,/共 2 个账号/);
});

test("同一轮刷新必须展示最后一次变化", async () => {
  const p = await page(3);
  const first = p.gp.refresh();
  p.rows.pop();
  const last = p.gp.refresh();
  await Promise.all([first,last]);
  assert.match(p.count,/共 2 个账号/);
});

test("修改备注导致筛选条件不再命中时移除对应勾选", async () => {
  const p = await page();
  p.api.save = ({form}) => Object.assign(p.rows[0],{note:form.note});
  await p.search("unique");
  p.select("a0");
  p.click("details","a0"); p.click("edit");
  p.node("#gp-email").value = p.rows[0].email;
  p.submit({email:p.rows[0].email,note:"different"});
  await tick();
  assert.match(p.count,/匹配 0 .*共 41/);
  assert.doesNotMatch(p.count,/已选/);
});

test("输入法确认后才更新搜索结果", async () => {
  const p = await page();
  const original = p.count;
  await p.search("unique", true);
  assert.equal(p.count,original);
  await p.search("unique");
  assert.match(p.count,/匹配 1 /);
});

test("离页期间的完成报告可查看，关闭后不恢复旧勾选和明细", async () => {
  const p = await page();
  p.rows[40].hasSession=true;
  await p.gp.refresh();
  let finish;
  p.api.run = () => new Promise(resolve => { finish = resolve; });
  p.select("a40");
  p.click("token","a40");
  p.submit();
  await tick();
  p.gp.close();
  finish({ rows:[{id:"a40",outcome:"failed",text:"模拟结果"}] });
  await tick();
  await p.open();
  assert.equal(p.report,"");
  assert.match(p.card("a40"),/模拟结果/);
  assert.doesNotMatch(p.count,/已选/);
  p.click("dismiss-report");
  p.gp.close();
  await p.open();
  assert.equal(p.report,"");
  assert.doesNotMatch(p.records,/模拟结果/);
});

test("本地备注保存返回摘要后无需第二次读库", async () => {
  const p = await page(2);
  p.api.save = ({form}) => Object.assign(p.rows[0],{note:form.note});
  p.click("details","a0"); p.click("edit");
  p.node("#gp-email").value = p.rows[0].email;
  p.submit({email:p.rows[0].email,note:"new"});
  await tick();
  assert.deepEqual(p.calls,["list","save"]);
  await p.search("new");
  assert.match(p.count,/匹配 1 /);
});

test("编辑未改变字段时无需发送保存或重读，资料确实改变时仍走保存", async () => {
  const p = await page(2);
  const email = p.rows[0].email;
  p.api.save = ({form}) => Object.assign(p.rows[0],form);
  function edit(fields) {
    p.click("details","a0"); p.click("edit");
    p.node("#gp-email").value = email;
    p.submit({email,note:" unique ",...fields});
  }
  edit({}); await tick();
  assert.deepEqual(p.calls,["list"]);
  assert.equal(p.node(".gp-dialog").open,false);
  edit({method:"邮箱注册"}); await tick();
  assert.deepEqual(p.calls,["list","save","list"]);
});

test("单条已送达的结果优先于稍后的通信中断，列表取回失败也能关闭结果", async () => {
  const p = await page(1);
  p.api.run = ({taskId}) => {
    const result = {id:"a0",outcome:"yes",text:"已收到的结果"};
    p.events.progress({payload:{taskId,stage:"done",id:"a0",result}});
    throw "传输被中断";
  };
  p.api.list = () => Promise.reject("读取被中断");
  p.click("login","a0"); p.submit(); await tick();
  assert.match(p.notice,/已收到的结果/);
  assert.doesNotMatch(p.notice,/传输被中断/);
  p.click("dismiss-report");
  assert.equal(p.notice,"");
  assert.match(p.records,/读取被中断/);
});

test("登录已确认时报告、卡片和详情一致，只刷新列表一次", async () => {
  const p = await page(1);
  const a = p.rows[0];
  a.token = {checkedAt:100,value:false,error:"上一次失败"};
  await p.gp.refresh();
  await tick();
  const tasks = [];
  p.api.run = ({kind}) => {
    tasks.push(kind);
    Object.assign(a,{status:"available",hasSession:true,
      token:{value:true,checkedAt:200,attemptedAt:200},plan:"PLUS",planAt:200,planSource:"token"});
    return {rows:[{id:a.id,outcome:"yes",planSource:"token",text:"登录成功，Token 有效 · PLUS"}]};
  };
  const before = p.calls.length;
  p.click("login",a.id);
  const copy = p.node(".gp-dialog").innerHTML;
  p.submit();
  await tick();
  assert.deepEqual(tasks,["login"]);
  // 登录成功后，新列表会读取一次本地订阅队列，不应额外发起订阅刷新。
  assert.deepEqual(p.calls.slice(before),["run","list","subscriptionActivity"]);
  assert.equal(p.report,"");
  assert.match(p.card(a.id),/登录成功.*Token 有效.*PLUS/);
  assert.match(copy,/自动校验 Token.*套餐/);
  p.click("details",a.id);
  for (const html of [p.node("#gp-records").innerHTML,p.node(".gp-dialog").innerHTML]) {
    assert.match(html,/>可用</);
    assert.match(html,/Token 有效/);
    assert.match(html,/PLUS/);
    assert.doesNotMatch(html,/待确认|上一次失败/);
  }
});

test("试用查询失败后，卡片和详情仍显示前置校验确认的 Token、套餐和续期时间", async () => {
  const p = await page(1);
  const a = p.rows[0];
  const stamp = 1_700_000_000;
  const time = new Intl.DateTimeFormat("zh-CN", {
    month:"2-digit",day:"2-digit",hour:"2-digit",minute:"2-digit",hour12:false
  }).format(stamp * 1000);
  Object.assign(a,{hasSession:true,renewable:true,
    token:{error:"旧的 Token 错误"},plan:"FREE",planError:"旧套餐错误",
    trial:{value:false,checkedAt:stamp - 3600}});
  await p.gp.refresh();
  // 先等初始列表的订阅状态查询完成，再记录本次试用检查的调用。
  await tick();
  p.api.run = ({kind}) => {
    assert.equal(kind,"trial");
    Object.assign(a,{status:"available",
      token:{value:true,checkedAt:stamp,attemptedAt:stamp},
      plan:"PLUS",planSource:"token",planError:"",planAt:stamp,refreshedAt:stamp});
    Object.assign(a.trial,{attemptedAt:stamp + 90,error:"试用结果暂不可用"});
    return {rows:[{id:a.id,outcome:"failed",text:a.trial.error}]};
  };
  const before = p.calls.length;
  p.click("trial",a.id); p.submit(); await tick();
  assert.deepEqual(p.calls.slice(before),["run","list","subscriptionActivity"]);
  p.click("details",a.id);
  const details = p.node(".gp-dialog").innerHTML;
  for (const html of [p.card(a.id),details]) {
    assert.match(html,/>可用</);
    assert.match(html,/Token 有效/);
    assert.match(html,/PLUS/);
    assert.match(html,/试用查询失败/);
    assert.match(html,/上次 无试用资格/);
    assert.doesNotMatch(html,/旧的 Token 错误|待确认|旧套餐错误|FREE/);
  }
  assert.ok(details.includes("最近续期</span><strong>" + time + "</strong>"));
  assert.ok(details.includes("PLUS · " + time));
});

test("已停用账号只有重新登录通过后才恢复，套餐缺失仍保留确认记录", async () => {
  const p = await page(1);
  const a = p.rows[0];
  Object.assign(a,{status:"retired",hasSession:true,hasPassword:true,hasMfa:true,renewable:true,token:{value:true,checkedAt:200},
    plan:"PRO",planAt:100,planSource:"token",planError:"登录会话未返回套餐"});
  await p.gp.refresh();
  assert.match(p.card(a.id),/>已停用</);
  for (const kind of ["token","trial"]) {
    assert.match(p.card(a.id),new RegExp('data-act="'+kind+'"[^>]*disabled'));
    p.click(kind,a.id);
    assert.ok(!p.node(".gp-dialog").open);
  }
  p.api.run = () => {
    a.status="available";
    return {rows:[{id:a.id,outcome:"yes",planSource:"missing",text:"登录成功，Token 有效 · 登录会话未返回套餐"}]};
  };
  p.click("login",a.id);
  assert.doesNotMatch(p.node(".gp-dialog").innerHTML,/已停用账号保持停用/);
  p.submit();
  await tick();
  assert.equal(p.report,"");
  assert.match(p.card(a.id),/登录成功，Token 有效 · 登录会话未返回套餐/);
  assert.doesNotMatch(p.card(a.id),/登录会话返回套餐/);
  const html = p.node("#gp-records").innerHTML;
  assert.match(html,/>可用</);
  assert.doesNotMatch(html,/data-act="(?:token|trial)"[^>]*disabled/);
  assert.match(html,/class="plan-badge" data-plan="PRO">PRO<\/span>/);
  assert.doesNotMatch(html,/上次 PRO/);
});

test("手动停用和授权失效都不允许旧操作、跨页全选和失败重选绕过", async () => {
  const p = await page(22);
  p.select("a21");
  p.click("details","a21");
  p.rows[21].status="retired";
  p.rows[20].status="retired";
  await p.gp.refresh();
  assert.equal(p.node(".gp-dialog").open,false);
  assert.doesNotMatch(p.count,/已选/);
  for (const cmd of ["details","edit","reveal","retire"]) p.click(cmd,"a21");
  p.select("a21");
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node(".gp-dialog").open,false);
  p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  assert.match(p.count,/已选 18/);
  p.click("next"); await tick();
  p.select("a1");
  let sent;
  p.api.run=({ids})=>{
    sent=[...ids];
    return {rows:sent.map(id=>({id,outcome:id==="a1"?"failed":"skip",
      reason:id==="a1"?"invalidSession":id==="a19"?"retired":"isolated"}))};
  };
  p.click("batch-token");await tick();
  assert.equal(sent.length,19);
  assert.ok(!sent.includes("a21")&&!sent.includes("a20"));
  assert.match(p.totals,/Token 失效 1/);
  assert.match(p.totals,/已跳过 18/);
  assert.match(p.totals,/失败 0/);
  assert.match(p.report,/data-act="batch-failures"[^>]*disabled/);
  assert.doesNotMatch(p.report,/选中失败项/);
  p.click("batch-failures");await tick();
  assert.doesNotMatch(p.count,/已选/);
  assert.ok(!p.calls.includes("retire")&&!p.calls.includes("reveal"));
});

test("停用账号只从重登入口补填缺失的登录资料，取消和保存本身不恢复", async () => {
  const p=await page(1), a=p.rows[0];
  Object.assign(a,{status:"retired",hasPassword:true,hasMfa:false,token:{value:false}});
  await p.gp.refresh();
  const before=p.calls.length;
  p.click("login",a.id);
  const panel=p.node(".gp-dialog");
  assert.match(panel.innerHTML,/补填或更正/);
  assert.match(panel.innerHTML,/留空保留原值/);
  p.click("close");
  assert.deepEqual(p.calls.slice(before),[]);
  p.click("login",a.id);
  p.submit();
  await tick();
  assert.equal(panel.open,true);
  assert.match(p.node("#gp-error").textContent,/2FA/);
  let fields;
  p.api.repairLogin=req=>{fields={...req};a.hasMfa=true;};
  p.api.run=()=>({rows:[{id:a.id,outcome:"cancelled"}],cancelled:true});
  p.submit({mfa:"demo-key"});
  await tick();
  assert.deepEqual(p.calls.slice(before),["repairLogin","run","list"]);
  assert.equal(fields.mfa,"demo-key");
  assert.ok(!fields.password&&!fields.note);
  assert.match(p.card(a.id),/>已停用</);
  assert.doesNotMatch(p.card(a.id),/demo-key/);
  p.gp.context({...p.ctx,privacy:true});
  p.click("login",a.id);
  assert.doesNotMatch(panel.innerHTML,/name="(?:mfa|password)"|demo-key|u0@example/);
});

test("检查时才能识别的损坏会话也转换成只读摘要，列表与卡片均不可再操作", async () => {
  const p=await page(2);
  Object.assign(p.rows[0],{hasSession:true,hasPassword:true,hasMfa:true,plan:"FREE"});
  await p.gp.refresh();
  p.api.run=()=>({rows:[{id:"a0",outcome:"skip",reason:"isolated"}]});
  p.select("a0");
  p.click("token","a0");p.submit();await tick();
  for (const view of ["grid","list"]) {
    p.click(view);
    assert.match(p.count,/已隔离 1/);
    assert.doesNotMatch(p.count,/已选/);
    assert.equal(p.card("a0"),"");
    const isolated=p.records.split("gp-isolated")[1].split("</article>")[0];
    assert.match(isolated,/u0@example.test/);
    assert.match(isolated,/data-plan="FREE">FREE/);
    assert.doesNotMatch(isolated,/data-pick|data-act|密码|2FA|LINK01/);
    assert.match(p.card("a1"),/data-act="login"/);
  }
});

test("会话损坏的隔离不依赖最近的报告，后续操作和离页均不能恢复按钮", async () => {
  const p = await page(2);
  for (const row of p.rows) Object.assign(row,{status:"available",hasSession:true,renewable:true});
  await p.gp.refresh();
  p.api.run = () => ({rows:[{id:"a0",outcome:"skip",reason:"isolated"}]});
  p.click("token","a0"); p.submit(); await tick();
  p.api.run = () => ({rows:[{id:"a1",outcome:"yes"}]});
  p.click("token","a1"); p.submit(); await tick();
  for (const render of [() => p.gp.refresh(), async () => { p.gp.close(); await p.open(); }]) {
    await render();
    assert.match(p.count,/已隔离 1/);
    assert.equal(p.card("a0"),"");
    assert.match(p.card("a1"),/data-act="token"/);
  }
  // 后端已接管隔离。资料重新核实后，旧报告不能继续遮挡新状态。
  const good = p.rows[0];
  p.rows[0] = {damaged:true,email:good.email};
  await p.gp.refresh();
  p.rows[0] = good;
  await p.gp.refresh();
  assert.equal(p.queries.at(-1).recheck,true);
  assert.match(p.card("a0"),/data-act="token"/);
});

test("状态筛选使隔离项移出本页时，复核后出现的正常账号不会被临时标记遮住", async () => {
  const p = await page(2);
  for (const row of p.rows) Object.assign(row,{status:"available",hasSession:true,renewable:true});
  p.events.change({target:{value:"available",matches:()=>true}});
  await tick();
  const original = p.rows[0];
  p.api.run = () => {
    p.rows[0] = {damaged:true,email:original.email};
    return {rows:[{id:"a0",outcome:"skip",reason:"isolated"}]};
  };
  p.click("token","a0"); p.submit(); await tick();
  assert.match(p.count,/已隔离 1/);
  assert.equal(p.card("a0"),"");
  assert.match(p.card("a1"),/data-act="token"/);
  p.rows[0] = original;
  await p.gp.refresh();
  assert.equal(p.queries.at(-1).recheck,true);
  assert.doesNotMatch(p.count,/已隔离/);
  assert.match(p.card("a0"),/data-act="token"/);
});

test("明确失效但停用未保存，保护勾选、按钮、历史和重登提示", async () => {
  const p = await page(1);
  const a = p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,hasPassword:true,hasMfa:true,
    token:{value:true,checkedAt:90},trial:{value:false,checkedAt:80}});
  await p.gp.refresh();
  p.select(a.id);
  p.api.run = () => ({rows:[{id:a.id,reason:"invalidSessionUnsaved",outcome:"failed"}]});
  p.click("trial",a.id); p.submit(); await tick();
  p.click("dismiss-report"); await p.gp.refresh();
  assert.doesNotMatch(p.count,/已选/);
  assert.match(p.card(a.id),/已停用/);
  assert.match(p.card(a.id),/停用状态未保存/);
  assert.match(p.card(a.id),/上次 Token 有效/);
  assert.doesNotMatch(p.card(a.id),/data-pick|data-act="details"/);
  p.click("token",a.id);
  assert.equal(p.node(".gp-dialog").open,false);
  p.click("login",a.id);
  assert.match(p.node(".gp-dialog").innerHTML,/先保存停用状态/);
  p.api.run = () => ({rows:[{id:a.id,outcome:"yes"}]});
  p.submit(); await tick();
  assert.match(p.card(a.id),/>可用</);
  assert.doesNotMatch(p.card(a.id),/未保存/);
});

test("活动任务刷新时不在批量卡片或详情展示预写的中断提示", async () => {
  for (const kind of ["token","trial"]) {
    const p = await page(2);
    for (const row of p.rows) Object.assign(row,{status:"available",hasSession:true,renewable:true,
      token:{value:true,checkedAt:50},trial:{value:false,checkedAt:60}});
    await p.gp.refresh();
    let finish,taskId;
    p.api.run = req => new Promise(resolve => { finish=resolve;taskId=req.taskId; });
    p.select("a0"); p.select("a1"); p.click("batch-"+kind); p.submit(); await tick();
    const stage = kind === "trial" ? "trialAuth" : kind;
    p.events.progress({payload:{taskId,id:"a0",stage}});
    Object.assign(p.rows[0][kind],{attemptedAt:Math.floor(Date.now()/1000),interrupted:true,error:"上次检查中断，请重新检查"});
    Object.assign(p.rows[1][kind],{attemptedAt:200,error:"早前的错误"});
    await p.gp.refresh();
    assert.doesNotMatch(p.card("a0"),/上次检查中断|检查失败|查询失败/);
    assert.match(p.card("a1"),/早前的错误/);
    p.click("details","a0");
    assert.doesNotMatch(p.node(".gp-dialog").innerHTML,/上次检查中断/);
    p.click("close");
    finish({rows:[],cancelled:true}); await tick();
    assert.match(p.card("a0"),/上次检查中断/);
  }
});

test("监听尚未就绪时取消不再发起任务，运行时取消只发送当前任务编号", async () => {
  let release;
  const p = await page(1,{listen:new Promise(resolve => {release=resolve;})});
  let stopped,started,finish;
  p.api.run = req => new Promise(resolve => {started=req.taskId;finish=resolve;});
  p.api.cancel = req => {stopped=req.taskId;};
  p.click("login","a0"); p.submit(); p.click("cancel","a0"); await tick();
  release(); await tick();
  assert.equal(p.calls.includes("run"),false);
  assert.equal(p.calls.includes("cancel"),false);
  assert.match(p.card("a0"),/已取消/);
  p.click("login","a0"); p.submit(); await tick();
  p.click("cancel","a0"); await tick();
  assert.ok(started);
  assert.equal(stopped,started);
  finish({rows:[],cancelled:true}); await tick();
});

test("停用后旧编辑与确认窗口不能提交，重登成功离开筛选后保留回执", async () => {
  const p=await page(2);
  const a=p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,hasMfa:true,hasPassword:true});
  for (const action of ["edit","token","trial"]) {
    a.status="available"; await p.gp.refresh();
    p.click(action,a.id);
    assert.equal(p.node(".gp-dialog").open,true);
    a.status="retired"; await p.gp.refresh();
    assert.equal(p.node(".gp-dialog").open,false);
    p.submit({note:"stale"});
  }
  assert.ok(!p.calls.includes("save") && !p.calls.includes("run"));
  p.events.change({target:{value:"retired",matches:()=>true}}); await tick();
  p.api.run=()=>{
    a.status="available";
    return {rows:[{id:a.id,outcome:"yes",text:"登录成功，Token 有效 · PLUS"}]};
  };
  p.click("login",a.id);p.submit();await tick();
  assert.match(p.records,/gp-receipt[\s\S]*登录成功，Token 有效/);
  assert.doesNotMatch(p.records,/data-id="a0"|data-pick="a0"/);
  assert.match(p.count,/匹配 0/);
});

test("更正登录资料失败或保存时切入隐私模式，不能继续提交登录", async ()=>{
  const p=await page(1);
  Object.assign(p.rows[0],{status:"retired",hasPassword:true,hasMfa:true});
  await p.gp.refresh();
  p.click("login","a0");
  p.api.repairLogin=()=>{throw "保存未完成";};
  p.submit({password:"fake-value"});await tick();
  assert.equal(p.node(".gp-dialog").open,true);
  assert.match(p.node("#gp-error").textContent,/保存未完成/);
  let resolve;
  p.api.repairLogin=()=>new Promise(done=>{resolve=done;});
  p.submit({password:"fake-value"});await tick();
  p.gp.context({...p.ctx,privacy:true});
  resolve();await tick();
  assert.equal(p.node(".gp-dialog").open,false);
  assert.ok(!p.calls.includes("run"));
  assert.doesNotMatch(p.records,/fake-value|example\.test|unique/);
  assert.match(p.records,/已停用/);
});

test("单账号操作的进度和结果只出现在对应卡片或列表行", async () => {
  const p = await page(2);
  Object.assign(p.rows[0],{hasSession:true,renewable:true});
  await p.gp.refresh();
  for (const kind of ["login","token","trial"]) {
    let finish;
    p.api.run = () => new Promise(resolve => { finish = resolve; });
    p.click(kind,"a0"); p.submit();
    await tick();
    assert.equal(p.report,"");
    assert.match(p.card("a0"),/data-act="cancel"/);
    assert.doesNotMatch(p.card("a1"),/gp-feedback|data-act="cancel"/);
    finish({rows:[{id:"a0",outcome:"yes",text:"本次结果 "+kind}]});
    await tick();
    p.click("list");
    assert.equal(p.report,"");
    assert.ok(p.card("a0").includes("本次结果 "+kind));
    assert.doesNotMatch(p.card("a1"),/本次结果|gp-feedback/);
    await p.search("u1@");
    assert.doesNotMatch(p.records,/本次结果/);
    await p.search(""); p.click("grid");
    assert.match(p.card("a0"),/本次结果/);
    p.click("dismiss-report","a0");
    assert.doesNotMatch(p.records,/本次结果/);
  }
  assert.deepEqual(p.toasts,[]);
});

test("单账号任务启动失败、取消和停止失败都在该账号提示", async () => {
  const p = await page(2);
  p.api.run = () => Promise.reject("本次失败 <test>");
  p.click("login","a0"); p.submit();
  await tick();
  assert.match(p.card("a0"),/本次失败 &lt;test&gt;/);
  let finish;
  p.api.run = () => new Promise(resolve => { finish = resolve; });
  p.api.cancel = () => Promise.reject("停止失败");
  p.click("login","a1"); p.submit();
  await tick();
  p.click("cancel","a1"); await tick();
  assert.match(p.card("a1"),/停止失败/);
  p.api.cancel = () => {};
  p.click("cancel","a1"); await tick();
  assert.match(p.card("a1"),/正在停止/);
  finish({cancelled:true,rows:[]});
  await tick();
  assert.match(p.card("a1"),/已取消/);
  assert.doesNotMatch(p.card("a0"),/已取消|正在停止/);
  assert.equal(p.report,"");
  assert.deepEqual(p.toasts,[]);
});

test("从批量入口只选一个账号仍显示顶部报告，包含跳过和正常检查", async () => {
  const p = await page(1);
  p.select("a0");
  p.api.run = () => ({rows:[{id:"a0",outcome:"skip",text:"需登录"}]});
  p.click("batch-token"); await tick();
  assert.match(p.totals,/已跳过 1（其中需登录 1）/);
  assert.doesNotMatch(p.records,/gp-feedback/);
  Object.assign(p.rows[0],{hasSession:true,renewable:true});
  await p.gp.refresh();
  p.api.run = () => ({rows:[{id:"a0",outcome:"no",text:"无资格"}]});
  p.click("batch-trial"); p.submit(); await tick();
  assert.match(p.totals,/无资格 1/);
  assert.doesNotMatch(p.records,/gp-feedback/);
});

test("登录后自动移出待检查筛选时，原位保留带账号的结果，不占用勾选名额", async () => {
  const p = await page(2);
  const filter = value => p.events.change({target:{value,matches:()=>true}});
  filter("pending"); await tick();
  p.select("a0");
  p.api.run = () => {
    p.rows[0].status = "available";
    return {rows:[{id:"a0",outcome:"yes",text:"登录成功，Token 有效 · FREE"}]};
  };
  p.click("login","a0"); p.submit();
  await tick();
  assert.equal(p.report,"");
  assert.match(p.count,/匹配 1 .*共 2/);
  assert.doesNotMatch(p.records,/data-pick="a0"/);
  assert.match(p.records,/gp-receipt[\s\S]*u0@example.test[\s\S]*登录成功/);
  assert.doesNotMatch(p.card("a1"),/登录成功/);
  filter("available"); await tick();
  assert.doesNotMatch(p.records,/gp-receipt/);
  assert.match(p.card("a0"),/登录成功/);
});

test("重复与旧任务通知不会推高计数，取消后单列未开始项", async () => {
  const p = await page(5);
  let finish, taskId;
  p.api.run = request => new Promise(resolve => { taskId=request.taskId; finish=resolve; });
  p.api.cancel = () => {};
  for (const a of p.rows) p.select(a.id);
  p.click("batch-token");
  await tick();
  const result = {id:"a0",outcome:"skip",text:"已跳过"};
  const done = id => p.events.progress({payload:{taskId:id,stage:"done",id:"a0",result}});
  done(taskId-1); done(taskId); done(taskId);
  await tick();
  assert.match(p.report,/1\/5/);
  p.click("cancel");
  await tick();
  assert.match(p.report,/正在停止/);
  finish({cancelled:true,rows:[result,{id:"a1",outcome:"no",text:"已完成"},
    {id:"a2",outcome:"cancelled",text:"已取消"}]});
  await tick();
  assert.match(p.totals,/已取消 1/);
  assert.match(p.totals,/未开始 2/);
  assert.doesNotMatch(p.report,/选中失败项/);
});

test("离页后返回的旧保存结果不能重新打开弹窗", async () => {
  const p = await page();
  let finish;
  p.api.save = () => new Promise(resolve => { finish = resolve; });
  p.click("add");
  p.node("#gp-email").value = "new@example.test";
  p.node("#gp-after").checked = true;
  p.submit({email:"new@example.test"});
  p.gp.close();
  await p.open();
  finish({...p.rows[1],hasPassword:true});
  await tick();
  assert.equal(p.node(".gp-dialog").open,false);
});

test("列表刷新失败时仍保留单条结果，重试列表成功后结果回到原卡片", async () => {
  const p = await page(2), list = p.api.list;
  p.api.run = () => ({rows:[{id:"a0",outcome:"yes",text:"本次已完成"}]});
  p.api.list = () => Promise.reject("模拟读取错误");
  p.click("login","a0"); p.submit(); await tick();
  assert.match(p.notice,/本次已完成/);
  assert.match(p.notice,/u0@example\.test/);
  assert.match(p.records,/模拟读取错误/);
  assert.doesNotMatch(p.count,/共 0 个账号/);
  assert.match(p.records,/data-act="refresh"/);
  assert.doesNotMatch(p.notice,/登录失败/);
  p.gp.context({...p.ctx,privacy:true});
  assert.doesNotMatch(p.notice+p.records,/模拟读取错误|example.test/);
  p.gp.context(p.ctx);
  p.api.list = list;
  p.click("refresh"); await tick();
  assert.equal(p.notice,"");
  assert.match(p.card("a0"),/本次已完成/);
  assert.deepEqual(p.calls,["list","run","list","list"]);
});

test("官方限制先于列表到达时撤销旧勾选和窗口，过期列表和重选不能解除限制",async()=>{
  const p=await page(2),a=p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,hasPassword:true,hasMfa:true});
  await p.gp.refresh();
  p.select("a0");p.select("a1");
  const list=p.api.list;
  let finish,release;
  p.api.list=()=>new Promise(resolve=>{release=()=>resolve(list());});
  p.api.run=()=>new Promise(resolve=>{finish=resolve;});
  p.click("trial",a.id);p.submit();await tick();
  p.click("details",a.id);
  assert.equal(p.node(".gp-dialog").open,true);
  finish({rows:[{id:a.id,reason:"officialDisabled",officialReason:"account_deleted",officialAt:360,outcome:"failed"}]});
  await tick();
  for(const stage of ["收到结果","旧页返回"]){
    assert.equal(p.node(".gp-dialog").open,false);
    assert.match(p.count,/已选 1/);
    assert.match(p.card(a.id),/官方禁用/);
    assert.equal(p.card(a.id).split("官方已删除账号").length,2,stage);
    assert.doesNotMatch(p.card(a.id),/data-pick|已手动停用/);
    for(const act of ["details","edit","token","trial","reveal"])p.click(act,a.id);
    assert.equal(p.node(".gp-dialog").open,false);
    if(stage==="收到结果"){release();await tick();}
  }
  p.api.list=list;
  p.click("login",a.id);
  assert.match(p.node(".gp-dialog").innerHTML,/补填或更正登录资料/);
  assert.doesNotMatch(p.node(".gp-dialog").innerHTML,/仍为已停用/);
  Object.assign(a,{status:"officialDisabled",officialReason:"account_deleted",officialAt:360});
  p.api.run=()=>{a.status="available";delete a.officialReason;return {rows:[{id:a.id,outcome:"yes"}]};};
  p.submit();await tick();
  assert.match(p.card(a.id),/>可用</);
  assert.doesNotMatch(p.card(a.id),/官方禁用|data-act="(?:token|trial)" disabled/);
});

test("官方结果未保存时本页保持保护，关闭报告、切换视图和刷新均不能恢复操作",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,hasPassword:true,hasMfa:true});
  await p.gp.refresh();
  p.api.run=()=>({rows:[{id:a.id,reason:"officialUnsaved",officialReason:"account_deactivated",officialAt:300,outcome:"failed"}]});
  p.click("token",a.id);p.submit();await tick();
  p.click("dismiss-report");p.click("list");await p.gp.refresh();
  assert.match(p.card(a.id),/官方已禁用账号/);
  assert.match(p.card(a.id),/未保存/);
  assert.doesNotMatch(p.card(a.id),/data-pick|data-act="(?:reveal|details)"/);
  assert.match(p.card(a.id),/data-act="copy"/);
  p.click("token",a.id);assert.equal(p.node(".gp-dialog").open,false);
  p.api.run=()=>({rows:[{id:a.id,outcome:"yes"}]});
  p.click("login",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/>可用</);
  assert.doesNotMatch(p.card(a.id),/官方禁用|未保存/);
});

test("同秒内新的未保存原因优先于上次保存的不同原因",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{status:"officialDisabled",officialReason:"account_deleted",officialAt:300,hasPassword:true,hasMfa:true});
  await p.gp.refresh();
  p.api.run=()=>({rows:[{id:a.id,reason:"officialUnsaved",officialReason:"account_deactivated",officialAt:300,outcome:"failed"}]});
  p.click("login",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/官方已禁用账号/);
  assert.match(p.card(a.id),/未保存/);
  assert.doesNotMatch(p.card(a.id),/官方已删除账号/);
});

test("禁用状态补存后不再显示未保存，旧报告不能覆盖已保存的禁用原因",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{status:"available",hasSession:true,renewable:true,hasPassword:true,hasMfa:true});
  await p.gp.refresh();
  p.api.run=()=>({rows:[{id:a.id,reason:"officialUnsaved",officialReason:"account_deleted",officialAt:300,outcome:"failed"}]});
  p.click("trial",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/未保存/);
  p.click("login",a.id);
  assert.match(p.node(".gp-dialog").innerHTML,/先保存官方禁用状态/);
  p.click("close");
  Object.assign(a,{status:"officialDisabled",officialReason:"account_deleted",officialAt:300});
  await p.gp.refresh();
  assert.doesNotMatch(p.card(a.id),/未保存/);
  assert.match(p.card(a.id),/官方已删除账号/);
  assert.doesNotMatch(p.card(a.id),/data-pick|data-act="(?:reveal|details)"/);
  assert.match(p.card(a.id),/data-act="copy"/);
});

test("关闭本次错误只收起提示，保留上次结果和官方原因，后续新错误仍可见",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{status:"officialDisabled",officialReason:"account_deleted",officialAt:300,
    hasPassword:true,hasMfa:true,token:{value:true,checkedAt:60},trial:{value:false,checkedAt:120}});
  await p.gp.refresh();
  for(const attempted of [600,900]){
    p.api.run=()=>{
      Object.assign(a,{loginError:"本次超时",loginAttemptedAt:attempted});
      return {rows:[{id:a.id,outcome:"failed",text:"本次超时"}]};
    };
    p.click("login",a.id);p.submit();await tick();
    assert.equal(p.card(a.id).split("本次超时").length,2);
    p.click("dismiss-report",a.id);p.click("list");
    assert.doesNotMatch(p.card(a.id),/本次超时/);
    assert.match(p.card(a.id),/官方已删除账号/);
    assert.equal(p.card(a.id).split(">上次<").length,3);
    assert.match(p.card(a.id),/Token 有效/);
    assert.match(p.card(a.id),/无试用资格/);
  }
});

test("列表返回前关闭本次失败，刷新和切换视图不重弹，后续失败仍提示",async()=>{
  const p=await page(1),a=p.rows[0],list=p.api.list;
  Object.assign(a,{status:"available",hasSession:true,renewable:true,token:{value:true,checkedAt:60}});
  await p.gp.refresh();
  let release;
  p.api.list=()=>new Promise(resolve=>{release=()=>resolve(list());});
  p.api.run=()=>{
    Object.assign(a.token,{attemptedAt:120,error:"单次超时"});
    return {rows:[{id:a.id,outcome:"failed",text:a.token.error}]};
  };
  p.click("token",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/单次超时/);
  p.click("dismiss-report",a.id);
  assert.match(p.card(a.id),/>上次</);
  release();await tick();
  p.api.list=list;
  await p.gp.refresh();p.click("list");
  assert.match(p.card(a.id),/>上次</);
  assert.doesNotMatch(p.card(a.id),/单次超时/);
  Object.assign(a.token,{attemptedAt:180,error:"再次超时"});
  await p.gp.refresh();
  assert.match(p.card(a.id),/再次超时/);
  p.click("dismiss-issue",a.id);
  await p.gp.refresh();
  assert.doesNotMatch(p.card(a.id),/再次超时/);
  p.click("token",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/单次超时/);
});

test("关闭错误 · 同卡成功提示与旧错误分别关闭，下一次同秒同文案的失败仍提示",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{hasSession:true,renewable:true,status:"available",
    trial:{attemptedAt:120,error:"试用查询网络异常"}});
  await p.gp.refresh();
  p.api.run=()=>{
    Object.assign(a.token,{value:true,checkedAt:180,attemptedAt:180});
    return {rows:[{id:a.id,outcome:"yes",text:"检查成功"}]};
  };
  p.click("token",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/试用查询网络异常/);
  p.click("dismiss-report",a.id);
  assert.match(p.card(a.id),/试用查询网络异常/);
  p.click("dismiss-issue",a.id);
  p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/试用查询网络异常/);
  p.api.run=()=>({rows:[{id:a.id,outcome:"failed",text:a.trial.error,recordedAt:120}]});
  p.click("trial",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/试用查询网络异常/);
  p.click("dismiss-report",a.id);p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/试用查询网络异常/);
  p.gp.close();
});

test("关闭错误 · 批量失败保留统计和筛选，关闭汇总不让原错误重弹或隐藏下一批",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{hasSession:true,renewable:true,status:"available"});
  await p.gp.refresh();
  p.api.run=()=>{
    Object.assign(a.token,{attemptedAt:300,error:"批量超时"});
    return {rows:[{id:a.id,outcome:"failed",text:a.token.error,recordedAt:301}]};
  };
  p.select(a.id);p.click("batch-token");p.submit();await tick();
  assert.match(p.card(a.id),/批量超时/);
  p.click("dismiss-issue",a.id);
  p.click("batch-failures");await tick();
  assert.match(p.totals,/失败 1/);
  assert.doesNotMatch(p.card(a.id),/批量超时/);
  p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/批量超时/);
  p.click("dismiss-batch");await tick();
  assert.doesNotMatch(p.card(a.id),/批量超时/);
  p.select(a.id);p.click("batch-token");p.submit();await tick();
  assert.match(p.card(a.id),/批量超时/);
  p.click("dismiss-batch");await tick();
  assert.match(p.card(a.id),/批量超时/);
  p.gp.close();
});

test("关闭错误 · 报告先返回时关闭后立刻离页，重新进入与单项恢复均不回显已关闭的原因",async()=>{
  const p=await page(1),a=p.rows[0],list=p.api.list;
  Object.assign(a,{hasSession:true,renewable:true,status:"available"});
  await p.gp.refresh();
  let release;
  p.api.list=()=>new Promise(resolve=>{release=()=>resolve(list());});
  p.api.run=()=>{
    Object.assign(a.trial,{attemptedAt:410,error:"已关闭的原因"});
    return {rows:[{id:a.id,outcome:"failed",text:a.trial.error,recordedAt:411}]};
  };
  p.select(a.id);p.click("batch-trial");p.submit();await tick();
  assert.match(p.card(a.id),/已关闭的原因/);
  p.click("dismiss-issue",a.id);
  p.gp.close();p.api.list=list;await p.open();
  release();await tick();
  assert.doesNotMatch(p.card(a.id),/已关闭的原因/);
  p.click("batch-failures");await tick();
  p.api.run=()=>{
    a.trial={value:true,checkedAt:500,attemptedAt:500};
    return {rows:[{id:a.id,outcome:"yes"}]};
  };
  p.click("trial",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/单独检查已通过/);
  assert.doesNotMatch(p.card(a.id),/已关闭的原因/);
  assert.match(p.totals,/失败 1/);
  p.gp.close();
});

test("批量报告分开统计官方跳过和本次官方拒绝，失败重选排除两种受限结果",async()=>{
  const p=await page(4);
  p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  p.api.run=()=>({rows:[
    {id:"a0",outcome:"skip",reason:"officialDisabled"},
    {id:"a1",outcome:"failed",reason:"officialDisabled",officialReason:"account_deleted",officialAt:420},
    {id:"a2",outcome:"failed",reason:"officialUnsaved",officialReason:"account_deactivated",officialAt:430},
    {id:"a3",outcome:"failed",text:"本次超时"}
  ]});
  p.click("batch-token");await tick();
  assert.match(p.totals,/官方禁用 2/);
  assert.match(p.totals,/已跳过 1/);
  assert.match(p.totals,/失败 1/);
  assert.match(p.card("a1"),/官方已删除账号/);
  assert.match(p.card("a2"),/官方已禁用账号[\s\S]*未保存/);
  for(const id of ["a0","a1","a2"]) {
    assert.doesNotMatch(p.card(id),/data-pick/);
    assert.match(p.card(id),/type="checkbox"[^>]*disabled/);
  }
  p.click("batch-failures");await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],["a3"]);
  assert.equal(p.node("#gp-all").checked,false);
  p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  assert.match(p.count,/已选 1/);
  assert.equal(p.node("#gp-all").checked,true);
  assert.match(p.card("a3"),/本次超时/);
  for(const id of ["a0","a1","a2"])assert.equal(p.card(id),"");
});

test("已确认授权失效的结果先于列表到达时，立即关闭旧窗口并停用检查", async () => {
  const p=await page(2);
  const a=p.rows[0], list=p.api.list;
  Object.assign(a,{status:"available",hasSession:true,renewable:true,token:{value:true,checkedAt:100}});
  await p.gp.refresh();
  let finish,release;
  p.api.list=()=>new Promise(resolve=>{release=()=>resolve(list());});
  p.api.run=()=>new Promise(resolve=>{finish=resolve;});
  p.click("token",a.id);p.submit();await tick();
  p.click("details",a.id);
  assert.equal(p.node(".gp-dialog").open,true);
  finish({rows:[{id:a.id,reason:"invalidSession",outcome:"no"}]});
  await tick();
  assert.equal(p.node(".gp-dialog").open,false);
  assert.match(p.card(a.id),/>已停用</);
  assert.doesNotMatch(p.card(a.id),/data-act="(?:details|copy|reveal|edit)"/);
  for (const kind of ["token","trial"]) {
    assert.ok(p.card(a.id).includes(`data-act="${kind}" disabled`));
    p.click(kind,a.id);
    assert.equal(p.node(".gp-dialog").open,false);
  }
  Object.assign(a,{status:"retired",hasSession:false,token:{value:false,checkedAt:300}});
  release();await tick();
  assert.match(p.card(a.id),/授权异常/);
  assert.doesNotMatch(p.card(a.id),/已手动停用/);
});

test("任务先结束、列表迟迟未返回时，单条和批量结果都已可见", async () => {
  for (const batch of [false,true]) {
    const p = await page(2), list = p.api.list;
    let release;
    p.api.list = () => new Promise(resolve => {release = () => resolve(list());});
    p.api.run = () => ({rows:[{id:"a0",outcome:"skip",text:"本次核对已结束"}]});
    if (batch) { p.select("a0"); p.click("batch-token"); }
    else { p.click("login","a0"); p.submit(); }
    await tick();
    const html = batch ? p.report : p.card("a0");
    assert.match(html,batch ? /已完成/ : /本次核对已结束/);
    assert.doesNotMatch(html,/data-act="cancel"/);
    release(); await tick();
    assert.deepEqual(p.calls,["list","run","list"]);
  }
});

test("隐藏执行中的账号时临时提示可以定位或取消，恢复可见后只在卡片显示", async () => {
  const p = await page(41);
  let finish, taskId;
  p.api.run = request => new Promise(resolve => { finish=resolve; taskId=request.taskId; });
  p.api.cancel = () => {};
  p.click("login","a40"); p.submit(); await tick();
  assert.equal(p.notice,"");
  await p.search("unique");
  p.events.progress({payload:{id:"a40",stage:"token",taskId}});
  assert.match(p.notice,/u40@example\.test/);
  assert.match(p.notice,/正在校验 Token/);
  assert.match(p.notice,/data-act="cancel"/);
  assert.match(p.notice,/data-act="locate"/);
  p.click("locate"); await tick();
  assert.equal(p.notice,"");
  assert.match(p.card("a40"),/data-act="cancel"/);
  p.click("next"); await tick();
  assert.match(p.notice,/data-act="cancel"/);
  p.click("cancel"); await tick();
  assert.match(p.notice,/正在停止/);
  finish({cancelled:true,rows:[]}); await tick();
  assert.equal(p.notice,"");
  p.click("prev"); await tick();
  assert.match(p.card("a40"),/登录已取消/);
  assert.equal(p.calls.filter(x => x === "cancel").length,1);
});

test("整批均已完成后才返回的取消标记不能把报告改成已取消", async () => {
  const p = await page(2);
  p.select("a0"); p.select("a1");
  p.api.run = () => ({cancelled:true,rows:[
    {id:"a0",outcome:"skip",text:"跳过"}, {id:"a1",outcome:"failed",text:"未完成检查"}
  ]});
  p.click("batch-token"); await tick();
  assert.match(p.totals,/已完成\s*2\/2/);
  assert.doesNotMatch(p.totals,/已取消|未开始/);
  p.api.run = () => ({cancelled:false,rows:[
    {id:"a0",outcome:"skip"},{id:"a1",outcome:"cancelled"}
  ]});
  p.click("batch-token"); await tick();
  assert.match(p.totals,/已取消 1/);
});

test("批量中断保留已送达结果，其余标为待确认，跳过事件不反复读取列表", async () => {
  const p = await page(6);
  p.rows.forEach(a => p.select(a.id));
  p.api.run = async ({taskId}) => {
    for (const {id} of p.rows.slice(0,5)) {
      p.events.progress({payload:{id,taskId,stage:"done",result:{id,outcome:"skip",text:"跳过此项"}}});
      await tick();
    }
    throw "模拟中断";
  };
  p.click("batch-token");
  for (let i=0;i<8;i++) await tick();
  assert.deepEqual(p.calls,["list","run","list"]);
  assert.match(p.report,/5\/6/);
  assert.match(p.totals,/需登录 5/);
  assert.match(p.totals,/待确认 1/);
  assert.doesNotMatch(p.report,/未开始|已取消/);
  assert.doesNotMatch(p.report,/跳过此项|查看明细|example.test/);
  assert.match(p.card("a0"),/需登录，已跳过/);
});

test("无状态筛选时跨页进度不触发多余读取，本页仍刷新，结束统一核对", async () => {
  const p=await page(24);
  let finish,taskId;
  p.select("a23"); p.click("next"); await tick();
  p.select("a3"); p.select("a2");
  p.api.run = request => new Promise(resolve => {finish=resolve;taskId=request.taskId;});
  p.click("batch-token"); await tick();
  const rows=[];
  const done=id=>{
    const result={id,outcome:"no",text:"结果"};
    rows.push(result);
    p.events.progress({payload:{id,taskId,stage:"done",result}});
  };
  const before=p.queries.length;
  done("a23");
  await new Promise(resolve=>setTimeout(resolve,320));
  assert.equal(p.queries.length,before);
  done("a3");
  await new Promise(resolve=>setTimeout(resolve,320));
  assert.equal(p.queries.length,before+1);
  finish({rows:rows.concat({id:"a2",outcome:"skip"})}); await tick();
  assert.equal(p.queries.length,before+2);
  assert.match(p.totals,/已完成\s*3\/3/);
});

test("收到个别取消结果后通信中断，无法确认剩余项是否开始", async () => {
  const p = await page(2);
  p.select("a0"); p.select("a1");
  p.api.run = ({taskId}) => {
    const result = {id:"a0",outcome:"cancelled",text:"终止"};
    p.events.progress({payload:{taskId,stage:"done",id:"a0",result}});
    throw "模拟通信中断";
  };
  p.click("batch-token"); await tick();
  assert.match(p.totals,/已取消 1/);
  assert.match(p.totals,/待确认 1/);
  assert.doesNotMatch(p.report,/未开始/);
  assert.deepEqual(p.calls,["list","run","list"]);
});

test("本批失败直接分页，原列表页码、选择和报告各自独立", async () => {
  const p=await page(80);
  const pickPage=()=>p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  for (let i=0;i<4;i++) {
    pickPage();
    if (i<3) { p.click("next"); await tick(); }
  }
  const failed=[];
  p.api.run=({ids})=>({rows:ids.map((id,i)=>{
    if(i%2 || i===0) failed.push(id);
    return {id,outcome:i%2||i===0?"failed":"skip",text:"明细编号-"+i+"-结束",recordedAt:300};
  })});
  p.click("batch-token");await tick();
  const stats=p.totals;
  assert.match(stats,/失败 41/);
  assert.doesNotMatch(p.report,/明细编号|example.test|全部失败|查看明细|选中失败项/);
  assert.match(p.pager,/4 \/ 4/);
  p.click("batch-failures");await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],failed.slice(0,20));
  assert.equal((p.records.match(/gp-card"/g)||[]).length,20);
  assert.match(p.pager,/1 \/ 3/);
  assert.equal(p.totals,stats);
  assert.match(p.card(failed[0]),/明细编号-0-结束/);
  assert.match(p.count,/本页可选 20 · 已选 0/);
  p.select(failed[0]);assert.equal(p.node("#gp-all").indeterminate,true);
  pickPage();assert.match(p.count,/已选 20/);
  p.click("next");await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],failed.slice(20,40));
  assert.match(p.count,/含其他页 20/);
  p.click("next");await tick();
  assert.match(p.pager,/3 \/ 3/);
  assert.equal((p.records.match(/gp-card"/g)||[]).length,1);
  assert.match(p.card(failed[40]),/明细编号-79-结束/);
  assert.equal(p.totals,stats);
  p.click("batch-back");await tick();
  assert.match(p.pager,/4 \/ 4/);
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.totals,stats);
  assert.equal(p.calls.filter(a=>a==="run").length,1);
  assert.ok(!p.queries.at(-1).reportIds);
});

test("本批 Token 失败 168 条和试用失败 222 条逐页各出现一次，关闭汇总返回原列表第 3 页",async()=>{
  for(const [kind,count,pages,last] of [["token",168,9,8],["trial",222,12,2]]){
    const p=await page(240);
    const pick=()=>p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
    for(let n=1;n<=12;n++){
      pick();
      if(n<12){p.click("next");await tick();}
    }
    for(let n=12;n>3;n--){p.click("prev");await tick();}
    let ids;
    p.api.run=r=>{
      ids=Array.from(r.ids).slice(0,count);
      return {rows:r.ids.map((id,i)=>i>=count?{id,outcome:"yes"}:{
        id,outcome:"failed",text:"信息不完整",recordedAt:300+i,
        reason:kind==="trial"&&i<54?"trialRestricted":undefined})};
    };
    p.click("batch-"+kind);await tick();
    const summary=p.totals;
    assert.ok(summary.includes("失败 "+count));
    p.click("batch-failures");await tick();
    const seen=[];
    for(let n=1;n<=pages;n++){
      if(n>1){p.click("next");await tick();}
      assert.ok(p.pager.includes(n+" / "+pages));
      assert.equal(p.totals,summary);
      const visible=[...p.queries.at(-1).reportIds];
      assert.equal(visible.length,n===pages?last:20);
      assert.equal((p.records.match(/class="gp-card"/g)||[]).length,visible.length);
      seen.push(...visible);
      if(n===1)pick();
    }
    assert.deepEqual(seen,ids);
    p.gp.close();await p.open();
    assert.equal(p.totals,summary);
    assert.match(p.count,/已选 0/);
    assert.ok(p.pager.includes(pages+" / "+pages));
    p.click("dismiss-batch");await tick();
    assert.match(p.pager,/3 \/ 12/);
    assert.equal(p.report,"");
    assert.equal(p.calls.filter(a=>a==="run").length,1);
  }
});

test("批量按钮常驻，未选择时禁用，试用结论并列且只按失败数字筛选",async()=>{
  const p=await page(7);
  const buttons=["batch-token","batch-trial"].map(name=>p.node("#gp-actions [data-act="+name+"]"));
  assert.match(p.node("root").innerHTML,/gp-toolbar[\s\S]*批量检查 Token[\s\S]*批量检查试用/);
  assert.ok(buttons.every(b=>b.disabled));
  p.click("batch-trial");
  assert.equal(p.calls.includes("run"),false);
  p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  assert.ok(buttons.every(b=>!b.disabled));
  p.api.run=()=>({rows:[
    {id:"a0",outcome:"yes"},{id:"a1",outcome:"no"},
    {id:"a2",outcome:"failed",reason:"invalidSession",invalidAt:202},
    {id:"a3",outcome:"failed",reason:"officialDisabled",officialReason:"account_deleted",officialAt:203},
    {id:"a4",outcome:"skip"},
    {id:"a5",outcome:"failed",reason:"trialRestricted",recordedAt:205},
    {id:"a6",outcome:"failed",text:"请求超时",recordedAt:206}
  ]});
  p.click("batch-trial");await tick();
  assert.match(p.totals,/有资格 1\s*无资格 1\s*Token 失效 1\s*官方禁用 1\s*失败 2\s*已跳过 1（其中需登录 1）/);
  assert.doesNotMatch(p.report,/试用查询受限|请求超时|其他异常|明细|example.test/);
  assert.match(p.card("a2"),/已停用/);
  assert.match(p.card("a3"),/官方已删除账号/);
  p.click("batch-failures");await tick();
  assert.ok(buttons.every(b=>b.disabled));
  assert.deepEqual([...p.queries.at(-1).reportIds],["a5","a6"]);
  assert.match(p.card("a5"),/试用查询受限/);
  assert.match(p.card("a6"),/请求超时/);
  assert.equal(p.node(".gp-search input").disabled,true);
  assert.equal(p.node(".gp-toolbar select").disabled,true);
  p.select("a5");assert.ok(buttons.every(b=>!b.disabled));
  p.events.change({target:{id:"gp-all",checked:false,matches:()=>false}});assert.ok(buttons.every(b=>b.disabled));
  p.click("batch-failures");await tick();
  assert.equal(p.node(".gp-search input").disabled,false);
  assert.equal(p.node(".gp-toolbar select").disabled,false);
  assert.equal(p.calls.filter(a=>a==="run").length,1);
});

// 用确定的公开编号模拟本地快照，检查界面不会按相同的行数替换勾选。
async function rangeFixture(mode = "filtered") {
  const p = await page(50);
  p.rows[0].status = p.rows[1].status = "retired";
  const keys = all => p.rows.filter(a => (all || a.status === "pending") &&
    !["retired","officialDisabled"].includes(a.status)).map(a => a.id);
  p.api.batchPreview = ({scope}) => {
    const ids = keys(!scope.filter);
    return {total:ids.filter(id => !scope.excluded?.includes(id)).length,roster:ids.join(","),
      revision:"fixture",missingCredentials:0,needsLogin:0,concurrency:3};
  };
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  p.click("scope-"+mode);await tick();
  assert.match(p.count,/已选 48 个/);
  return p;
}

test("跨页全选保护 · 全库全选时隐藏页停用，表头、翻页及确认数字一致",async()=>{
  const p = await rangeFixture("all");
  p.rows[0].status="available"; // 新名单有筛选外的账号，不能自动选入。
  await p.gp.refresh();
  assert.doesNotMatch(p.count,/已选/);
  assert.match(p.toasts.at(-1),/重新勾选/);
  p.click("scope-all");await tick();
  assert.match(p.count,/已选 49 个/);
  p.rows[0].status="officialDisabled";
  await p.gp.refresh();
  assert.match(p.count,/已选 48 个/);
  p.click("next");await tick();
  assert.match(p.count,/已选 48 个/);
  p.click("batch-token");await tick();
  assert.match(p.node(".gp-dialog").innerHTML,/已选 <b>48<\/b>/);
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,3);
  p.gp.close();
});

test("跨页全选保护 · 全选只取名单和数量，打开确认框再单独读取对应摘要",async()=>{
  const p=await page(30);
  const calls=[];
  p.api.batchPreview=({rosterOnly,kind})=>{
    calls.push(rosterOnly ? "roster" : kind);
    return rosterOnly ? {total:30} : {total:30,needsLogin:1,revision:"fixture",concurrency:3};
  };
  p.click("scope-all");await tick();
  p.click("next");await tick();
  assert.deepEqual(calls,["roster"]);
  assert.match(p.count,/已选 30 个/);
  p.click("batch-trial");await tick();
  assert.deepEqual(calls,["roster","trial"]);
  assert.match(p.node(".gp-dialog").innerHTML,/已选 <b>30<\/b>/);
  p.gp.close();
});

test("名单预览 · 跨页确认先显示核对进度，完成前禁止提交，同一窗口更新结果",async()=>{
  for (const kind of ["token","trial","login"]) {
    const p=await rangeFixture("all"), dialog=p.node(".gp-dialog");
    let finish,opens=0;
    dialog.showModal=()=>{opens++;dialog.open=true;};
    const before=p.api.batchPreview;
    p.api.batchPreview=q=>new Promise(resolve=>{finish=()=>resolve(before(q));});
    p.click("batch-"+kind);
    assert.equal(dialog.open,true);
    assert.match(dialog.innerHTML,/正在核对账号名单/);
    assert.match(dialog.innerHTML,/已勾选 <b>48<\/b>/);
    assert.match(dialog.innerHTML,/type="submit"[^>]* disabled/);
    assert.doesNotMatch(dialog.innerHTML,/id="gp-proxy"/);
    p.submit();p.click("batch-"+kind);await tick();
    assert.ok(!p.calls.includes("runScope"));
    assert.equal(p.calls.filter(c=>c==="batchPreview").length,2);
    finish();await tick();
    assert.equal(opens,1);
    assert.match(dialog.innerHTML,/已选 <b>48<\/b>/);
    assert.match(dialog.innerHTML,/id="gp-proxy"/);
    assert.doesNotMatch(dialog.innerHTML,/正在核对|type="submit"[^>]* disabled/);
    p.gp.close();
  }
});

test("名单预览 · 关闭、改选或离开后，迟到的成功和失败不能打开旧确认框",async()=>{
  for (const action of ["close","change","leave"]) for (const fail of [true,false]) {
    const p=await rangeFixture(), dialog=p.node(".gp-dialog");
    const before=p.api.batchPreview;
    let finish;
    p.api.batchPreview=q=>new Promise((resolve,reject)=>{
      finish=()=>fail ? reject("过期的预览失败") : resolve(before(q));
    });
    p.click("batch-token");assert.equal(dialog.open,true);
    if (action==="leave") p.gp.close();
    else if (action==="change") p.events.change({target:{id:"gp-all",checked:false,matches:()=>false}});
    else p.click("close");
    finish();await tick();
    assert.equal(dialog.open,false);
    assert.ok(!p.calls.includes("runScope"));
    assert.equal(p.toasts.length,0);
    if (action==="close") assert.match(p.count,/已选 48 个/);
    if (action!=="leave") p.gp.close();
  }
});

test("名单预览 · 核对失败可恢复，手动选中 Token 和试用沿用即时确认",async()=>{
  const p=await rangeFixture(), dialog=p.node(".gp-dialog");
  p.api.batchPreview=()=>{throw "名单暂时不可用";};
  p.click("batch-trial");await tick();
  assert.equal(dialog.open,false);
  assert.match(p.count,/已选 48 个/);
  assert.equal(p.node("#gp-actions [data-act=batch-trial]").disabled,false);
  assert.equal(p.toasts.length,1);
  p.gp.close();
  const m=await page(2);
  Object.assign(m.rows[1],{status:"available",hasSession:true,renewable:true});
  await m.gp.refresh();m.select("a1");
  for(const kind of ["token","trial"]) {
    m.click("batch-"+kind);
    assert.match(m.node(".gp-dialog").innerHTML,/已选择 1 个账号/);
    assert.ok(!m.calls.includes("batchPreview"));
    m.click("close");
  }
  m.gp.close();
});

test("跨页全选保护 · 手动排除后移出筛选，其他页移出时分别计数，不能多扣",async()=>{
  const p = await rangeFixture();
  p.events.change({target:{dataset:{pick:"a48"},checked:false,matches:()=>false}});
  p.click("next");await tick();
  p.rows[48].status="available";
  await p.gp.refresh();
  assert.match(p.count,/已选 47 个/);
  p.rows[3].status="retired";
  await p.gp.refresh();
  assert.match(p.count,/已选 46 个/);
  assert.deepEqual([...p.queries.at(-1).reviewScope.excluded],[]);
  p.click("batch-trial");await tick();
  assert.match(p.node(".gp-dialog").innerHTML,/已选 <b>46<\/b>/);
  p.gp.close();
});

test("跨页全选保护 · 空范围和无效的复核总数不会保留旧勾选",async()=>{
  for(const empty of [true,false]) {
    const p = await rangeFixture();
    if (empty) {
      p.api.batchPreview=()=>({total:0});
      p.click("scope-all");await tick();
    } else {
      const list=p.api.list;
      p.api.list=q=>({...list(q),scopeReview:{roster:q.reviewScope.roster,total:49}});
      await p.gp.refresh();
    }
    assert.doesNotMatch(p.count,/已选/);
    assert.equal(p.node("#gp-all").checked,false);
    assert.equal(p.node("#gp-actions [data-act=batch-token]").disabled,true);
    p.gp.close();
  }
});

test("跨页全选保护 · 新增、等量替换和缩量换人均不能自动勾选，旧确认框随之作废",async()=>{
  for(const remove of [0,1,2]) {
    const p = await rangeFixture();
    p.click("batch-login");await tick();
    assert.ok(p.node(".gp-dialog").open);
    for(let i=0;i<remove;i++) p.rows[2+i].status="available";
    p.rows.push({...p.rows[49],id:"fresh",email:"fresh@example.test"});
    p.click("next");await tick();
    assert.doesNotMatch(p.count,/已选/);
    assert.equal(p.node(".gp-dialog").open,false);
    assert.equal(p.node("#gp-all").checked,false);
    assert.match(p.toasts.at(-1),/重新勾选/);
    p.click("prev");await tick();
    assert.doesNotMatch(p.card("fresh"),/data-pick="fresh"[^>]* checked/);
    assert.ok(!p.calls.includes("runScope"));
    p.gp.close();
  }
});

test("跨页全选保护 · 再次打开确认前即使总数不变也要比较原始范围，不使用任务版本代替",async()=>{
  for(const kind of ["token","trial","login"]) {
    const p=await rangeFixture();
    p.rows[3].status="officialDisabled";
    p.rows[1].status="pending";
    p.click("batch-"+kind);await tick();
    assert.equal(p.node(".gp-dialog").open,false);
    assert.doesNotMatch(p.count,/已选/);
    assert.ok(!p.calls.includes("runScope"));
    assert.match(p.toasts.at(-1),/重新勾选/);
    p.gp.close();
  }
});

test("跨页全选保护 · 复核失败只清空选区，普通换页不携带复核，旧响应不影响新选择",async()=>{
  const p=await rangeFixture();
  const list=p.api.list;
  let finish;
  p.api.list=q=>new Promise(resolve=>{finish=()=>resolve({...list(q),scopeReview:null});});
  const pending=p.gp.refresh();
  p.api.list=list;
  p.events.change({target:{value:"",matches:()=>true}});await tick();
  p.select("a49");
  finish();await pending;
  assert.match(p.count,/已选 1 个/);
  assert.equal(p.queries.at(-1).reviewScope,undefined);
  p.click("scope-all");await tick();
  p.api.list=q=>({...list(q),scopeReview:null});
  await p.gp.refresh();
  assert.doesNotMatch(p.count,/已选/);
  assert.match(p.records,/data-id="a49"/);
  assert.match(p.toasts.at(-1),/重新勾选/);
  p.gp.close();
});

test("跨页全选区分筛选和全库，取消表头复选框清空所有页",async()=>{
  const p=await page(42);
  for (const row of p.rows.slice(0,21)) Object.assign(row,{status:"available",hasSession:true,renewable:true});
  const previews=[];
  p.api.batchPreview=({kind,scope})=>{
    previews.push(JSON.parse(JSON.stringify({kind,scope})));
    return {total:scope.filter ? 21:42,needsLogin:0,revision:"snapshot",concurrency:64};
  };
  p.events.change({target:{value:"available",matches:()=>true}});await tick();
  p.click("scope-filtered");await tick();
  assert.match(p.count,/已选 21 个/);
  assert.equal(p.node("#gp-all-label").textContent,"全选当前筛选结果");
  p.click("next");await tick();
  assert.match(p.card("a0"),/data-pick="a0"[^>]* checked/);
  p.events.change({target:{id:"gp-all",checked:false,matches:()=>false}});
  assert.doesNotMatch(p.count,/已选/);
  p.click("prev");await tick();
  assert.doesNotMatch(p.card("a20"),/data-pick="a20"[^>]* checked/);
  p.click("scope-all");await tick();
  assert.equal(p.node("#gp-all-label").textContent,"全选全部账号");
  assert.match(p.count,/已选 42 个/);
  assert.deepEqual(previews.map(p=>p.scope),[{query:"",filter:"available"},{}]);
  assert.doesNotMatch(p.node("root").innerHTML,/取消选择/);
  p.gp.close();
});

test("跨页检查提交范围快照，使用全局汇总并分开读取失败账号分页",async()=>{
  const p=await page(43);
  let revision="snapshot";
  p.api.batchPreview=({scope})=>({
    total:43-(scope.excluded?.length || 0), needsLogin:2, revision, concurrency:64
  });
  let request,finish;
  p.api.runScope=args=>{
    if (args.revision==="snapshot") {
      revision="updated";
      throw "batch_scope_changed";
    }
    return new Promise(resolve=>{ request=args; finish=resolve; });
  };
  p.api.scopeFailures=({taskId,page})=>{
    assert.equal(taskId,request.taskId);
    assert.equal(page,1);
    return {rows:[{id:"a0",outcome:"failed",text:"本批连接超时"}],total:1,page:1,pages:1};
  };
  p.api.dismissScopeReport=()=>null;
  p.click("scope-all");await tick();
  p.events.change({target:{dataset:{pick:"a42"},checked:false,matches:()=>false}});
  p.click("batch-trial");await tick();
  const dialog=p.node(".gp-dialog").innerHTML;
  assert.match(dialog,/全部账号 · 跨所有页/);
  assert.match(dialog,/预计检查<\/span><b>40/);
  assert.match(dialog,/需登录，计入跳过<\/span><b>2/);
  p.submit();await tick();
  assert.equal(p.calls.filter(a=>a==="runScope").length,1);
  assert.match(p.node("#gp-error").textContent,/已变化，请核对后重新确认/);
  p.submit();await tick();
  assert.equal(request.kind,"trial");
  assert.equal(request.revision,"updated");
  assert.equal(request.ids,undefined);
  assert.deepEqual(Array.from(request.scope.excluded),["a42"]);
  const summary={total:42,processed:3,counts:{yes:0,no:0,invalid:0,official:0,skip:2,failed:1,cancelled:0},
    plans:{token:0,missing:0,renewed:0},skipped:{login:2}};
  p.events.progress({payload:{taskId:request.taskId,stage:"summary",summary}});
  assert.match(p.totals,/3\/42/);
  assert.doesNotMatch(p.records,/等待开始|正在核对 Plus 试用|正在校验 Token/);
  p.click("batch-failures");await tick();
  assert.deepEqual(Array.from(p.queries.at(-1).reportIds),["a0"]);
  assert.match(p.card("a0"),/本批连接超时/);
  finish({summary,cancelled:true});await tick();
  p.click("dismiss-batch");await tick();
  assert.ok(p.calls.includes("dismissScopeReport"));
  p.gp.close();
});

test("批量登录 · 手动勾选和跨页全选共用确认与汇总，已有会话仍可提交",async()=>{
  for (const scoped of [false,true]) {
    const p=await page(scoped ? 43 : 2);
    Object.assign(p.rows[0],{status:"available",hasSession:true,hasPassword:true,hasMfa:true});
    await p.gp.refresh();
    const total=scoped ? 43 : 2;
    const previews=[];
    p.api.batchPreview=args=>{
      previews.push(args);
      return {total,needsLogin:0,missingCredentials:1,revision:"login-scope",concurrency:3};
    };
    let request,finish;
    p.api.runScope=args=>new Promise(resolve=>{request=args;finish=resolve;});
    if (scoped) {p.click("scope-all");await tick();}
    else {p.select("a0");p.select("a1");}
    p.click("batch-login");await tick();
    const view=p.node(".gp-dialog").innerHTML;
    assert.match(view,/预计登录<\/span><b>(42|1)</);
    assert.match(view,/缺密码或 2FA，计入跳过<\/span><b>1/);
    assert.match(view,/并发数 <b>3/);
    assert.match(view,scoped ? /跨所有页/ : /手动勾选的账号/);
    assert.equal(previews.at(-1).kind,"login");
    p.submit();await tick();
    assert.equal(request.kind,"login");
    assert.equal(request.revision,"login-scope");
    assert.deepEqual(JSON.parse(JSON.stringify(request.scope)),scoped ? {excluded:[]} : {ids:["a0","a1"]});
    assert.ok(!p.calls.includes("run"));
    const summary={total,processed:2,counts:{yes:1,no:0,invalid:0,official:0,skip:1,failed:0,cancelled:0},
      plans:{token:1,missing:0,renewed:0},skipped:{login:0,credentials:1}};
    p.events.progress({payload:{taskId:request.taskId,stage:"summary",summary}});
    assert.match(p.report,/登录成功/);
    assert.match(p.totals,/1 个账号缺少登录资料，已跳过/);
    assert.doesNotMatch(p.records,/等待开始|正在登录 GPT|正在验证 2FA/);
    if (scoped) assert.match(p.count,/已选 43 个/);
    finish({summary,cancelled:false});await tick();
    p.gp.close();
  }
});

test("批量登录 · 缺登录凭据时保留确认信息，提交入口不可用",async()=>{
  const p=await page(1);
  p.api.batchPreview=()=>({total:1,needsLogin:0,missingCredentials:1,revision:"no-credentials",concurrency:3});
  p.select("a0");p.click("batch-login");await tick();
  assert.match(p.node(".gp-dialog").innerHTML,/<button type="submit" class="gp-primary" disabled>开始登录/);
  p.submit();await tick();
  assert.ok(!p.calls.includes("runScope"));
  p.gp.close();
});

// 桌面端只返回合成的汇总和当前页。通过实际页面入口切换视图，不访问真实账号。
async function scopePage(size,kind="token") {
  const p=await page(size);
  for (const a of p.rows) Object.assign(a,{status:"available",hasSession:true,renewable:true});
  await p.gp.refresh();
  let taskId,finish;
  const failures=[];
  p.api.batchPreview=()=>({total:size,needsLogin:0,missingCredentials:0,revision:"fixture",concurrency:2});
  p.api.runScope=r=>new Promise(resolve=>{taskId=r.taskId;finish=resolve;});
  p.api.dismissScopeReport=()=>null;
  p.api.scopeFailureMember=({id})=>failures.includes(id);
  p.api.scopeFailures=({page})=>({
    total:failures.length,page,pages:Math.ceil(failures.length/20),
    rows:failures.slice((page-1)*20,page*20).map(id=>({id,outcome:"failed",text:"原始错误-"+id,recordedAt:10000}))
  });
  p.click("scope-all");await tick();p.click("batch-"+kind);await tick();p.submit();await tick();
  assert.ok(taskId);
  function summary(changes) {
    const counts={yes:0,no:0,invalid:0,official:0,skip:0,cancelled:0,failed:failures.length,...changes};
    return {total:size,processed:Object.values(counts).reduce((n,x)=>n+x,0),counts,
      plans:{token:0,missing:0,renewed:0},skipped:{login:0}};
  }
  p.failures=failures;
  p.advance=(counts,changedIds)=>p.events.progress({payload:{taskId,stage:"summary",summary:summary(counts),changedIds}});
  p.finish=async counts=>{finish({summary:summary(counts),cancelled:false});await tick();};
  return p;
}

// 只提供本地列表和汇总回执，核对用户看到及再次确认的具体选择。
async function manualSelectionPage(size=48,filter="pending") {
  const p=await page(size);
  p.events.change({target:{value:filter,matches:()=>true}});
  await tick();
  const previews=[];
  p.api.batchPreview=({scope})=>{
    previews.push(Array.from(scope.ids));
    return {total:scope.ids.length,needsLogin:0,missingCredentials:0,revision:"demo",concurrency:3};
  };
  p.select("a"+(size-1));
  p.click("next");await tick();
  p.select("a"+(size-21));
  p.click("batch-login");await tick();
  p.complete=async counts=>{
    p.api.runScope=()=>({summary:{total:2,processed:2,counts:{yes:0,no:0,official:0,invalid:0,failed:0,
      skip:0,cancelled:0,...counts},skipped:{credentials:0,login:0},plans:{}},cancelled:false});
    p.submit();await tick();
  };
  p.previews=previews;
  return p;
}

test("登录界面 · 登录错误关闭后切换失败视图、重进和重开均保持关闭，新事件仍显示",async()=>{
  const p=await scopePage(2,"login"),a=p.rows[1];
  Object.assign(a,{loginError:"模拟登录失败",loginAttemptedAt:10000});
  p.failures.push(a.id);await p.finish({yes:1});
  assert.match(p.card(a.id),/模拟登录失败/);
  p.click("dismiss-issue",a.id);
  p.click("batch-failures");await tick();
  assert.match(p.totals,/失败 1/);
  assert.doesNotMatch(p.card(a.id),/原始错误|模拟登录失败/);
  p.click("batch-back");await tick();
  assert.doesNotMatch(p.card(a.id),/模拟登录失败/);
  p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/模拟登录失败/);
  const marks=p.sandbox.displayStore.getItem("cg_gpt_dismissed_v1");
  assert.doesNotMatch(marks,/模拟登录失败|example.test/);
  p.gp.close();
  const q=await page(2,{preferences:new Map([["cg_gpt_dismissed_v1",marks]])});
  Object.assign(q.rows[1],a);await q.gp.refresh();
  assert.doesNotMatch(q.card(a.id),/模拟登录失败/);
  q.rows[1].loginAttemptedAt++;
  await q.gp.refresh();
  assert.match(q.card(a.id),/模拟登录失败/);
  q.gp.close();
});

async function noticePreferences({unified=true,failFirst=false}={}) {
  const key="cg_gpt_dismissed_v1",writes=[],local=new Map(),toasts=[];
  let release;
  const delay = new Promise(resolve=>{release=resolve;});
  const sandbox=vm.createContext({
    window:{MailModel:{addressKey:x=>x},__TAURI__:{core:{async invoke(name,data) {
      if(name==="storage_bootstrap") return {unified,preferences:{}};
      assert.equal(name,"storage_preferences");
      writes.push({...data.values});
      if(writes.length===1){
        await delay;
        if(failFirst) throw Error("模拟写入失败");
      }
    }}}},
    localStorage:{getItem:k=>local.get(k),setItem:(k,v)=>local.set(k,String(v))},
    showToast:msg=>toasts.push(msg),
  });
  const script=file=>readFileSync(join(__dirname,"..","ui",file+".js"),"utf8");
  for (const name of ["preferences","gpt-model","gpt-notices"]) vm.runInContext(script(name),sandbox);
  const prefs=sandbox.displayStore=sandbox.window.AppPreferences;
  await prefs.ready;
  const app=script("app");
  vm.runInContext(app.slice(app.indexOf("async function saveDisplayPref("),app.indexOf("function onMasterVisible(")),sandbox);
  const state={active:true};
  const view=()=>sandbox.window.createGptNotices({state});
  return {key,writes,release,prefs,view,notices:view(),state,toasts,
    saved:()=>JSON.parse(prefs.getItem(key)||"[]")};
}

test("关闭偏好队列 · 连续关闭合并写入，离开和迁移前一次 flush 保证末次修改不丢",async()=>{
  const p=await noticePreferences();
  p.notices.dismissSubscription("one","mark");
  await tick();
  assert.equal(p.writes.length,1);
  for(let n=0;n<20;n++){
    const a={id:"row"+n,token:{error:"模拟错误",attemptedAt:321}};
    p.notices.dismissCheck(a,{},{kind:"token",stamp:321});
    assert.ok(p.notices.hidden(a,{},{kind:"token",stamp:321}));
  }
  p.notices.subscriptionFinished("one");
  p.state.active=false;
  const other=p.prefs.setItem("cg_privacy","1");
  p.prefs.freeze(true);
  let done=false;
  const flushed=p.prefs.flush().then(()=>{done=true;});
  await tick();assert.equal(done,false);
  p.release();await flushed;await other;
  assert.ok(p.writes.length<=3);
  assert.equal(p.prefs.snapshot().cg_privacy,"1");
  assert.deepEqual(p.saved(),Array.from({length:20},(_,i)=>["token:row"+i,321]));
  assert.equal(p.view().subscriptionHidden("one","mark"),false);
  assert.ok(p.view().hidden({id:"row19"},{},{kind:"token",stamp:321}));
  assert.equal(p.view().hidden({id:"row19"},{},{kind:"token",stamp:322}),false);
  assert.deepEqual(p.toasts,[]);
});

test("关闭偏好队列 · 首次写入失败不阻塞新记录，只读标记不会落盘",async()=>{
  const p=await noticePreferences({failFirst:true});
  p.notices.dismissSubscription("a","one");await tick();
  p.notices.dismissSubscription("b","second");
  p.notices.dismissSubscription("b","latest");
  p.state.readOnly=true;
  p.notices.dismissSubscription("readonly","never");
  p.release();await tick();await p.prefs.flush();
  assert.equal(p.writes.length,2);
  assert.deepEqual(p.saved(),[["subscription:a","one"],["subscription:b","latest"]]);
  assert.equal(p.toasts.length,1);
});

test("关闭偏好队列 · 转为只读后同一账号的新提示不能覆盖已经接受的关闭记录",async()=>{
  const p=await noticePreferences();
  p.notices.dismissSubscription("a","one");await tick();
  p.notices.dismissSubscription("b","before");
  p.state.readOnly=true;
  p.notices.dismissSubscription("b","temporary");
  assert.ok(p.notices.subscriptionHidden("b","temporary"));
  p.release();await p.prefs.flush();
  assert.deepEqual(p.saved(),[["subscription:a","one"],["subscription:b","before"]]);
  assert.ok(p.view().subscriptionHidden("b","before"));
});

test("关闭偏好队列 · 同轮多次修改只序列化一次，本地同步偏好立即可读",async()=>{
  for(const unified of [true,false]){
    const p=await noticePreferences({unified});
    p.notices.dismissSubscription("a","first");
    p.notices.dismissSubscription("b","second");
    p.notices.dismissSubscription("a","latest");
    p.notices.dismissSubscription("a","latest");
    p.release();
    if(unified) await p.prefs.flush();
    assert.deepEqual(p.saved(),[["subscription:a","latest"],["subscription:b","second"]]);
    assert.equal(p.writes.length,unified?1:0);
  }
});

test("关闭错误 · 同页多条过期标记只清理一次，保留页外、同秒和中断中的标记",async()=>{
  const key="cg_gpt_dismissed_v1";
  const keep=[["login:a0",90],["login:a23",91],["login:a22",92],["subscription:a24","sub"]];
  const saved=[...keep,["login:a24",101],["token:a24",102],["trial:a24",103]];
  const p=await page(25,{preferences:new Map([[key,JSON.stringify(saved)]])});
  let writes=0;
  const save=p.sandbox.saveDisplayPref;
  p.sandbox.saveDisplayPref=(k,v)=>{if(k===key) writes++;save(k,v);};
  Object.assign(p.rows[24],{loginAttemptedAt:101,loginError:"已关闭的错误"});
  await p.gp.refresh();
  assert.doesNotMatch(p.card("a24"),/已关闭的错误/);
  Object.assign(p.rows[24],{loginAttemptedAt:110,loginError:"后来的错误",
    token:{attemptedAt:105,checkedAt:105,value:true},trial:{attemptedAt:105,error:"新的试用错误"}});
  Object.assign(p.rows[23],{loginAttemptedAt:91,loginError:"同秒旧错误"});
  Object.assign(p.rows[22],{loginAttemptedAt:120,loginInterrupted:true});
  await p.gp.refresh();
  assert.match(p.card("a24"),/后来的错误/);
  assert.doesNotMatch(p.card("a23"),/同秒旧错误/);
  assert.deepEqual(JSON.parse(p.sandbox.displayStore.getItem(key)),keep);
  await p.gp.refresh();
  assert.equal(writes,1);
  p.gp.close();
});

test("登录界面 · 单条新事件与上一次同秒同文案也应显示，关闭后重进不重弹",async()=>{
  const p=await page(1),a=p.rows[0];
  Object.assign(a,{hasPassword:true,hasMfa:true,loginAttemptedAt:120,loginError:"相同错误"});
  await p.gp.refresh();p.click("dismiss-issue",a.id);
  p.api.run=()=>({rows:[{id:a.id,outcome:"failed",recordedAt:120,text:a.loginError}]});
  p.click("login",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/相同错误/);
  p.click("dismiss-report",a.id);p.gp.close();await p.open();
  assert.doesNotMatch(p.card(a.id),/相同错误/);
  p.gp.close();
});

test("登录界面 · 同秒范围失败只重显本批再次失败的卡片，不重显跳过的旧错误",async()=>{
  const p=await scopePage(2,"login");
  const stamp=Math.floor(Date.now()/1000)+1;
  for (const a of p.rows) Object.assign(a,{loginError:"同秒错误",loginAttemptedAt:stamp});
  p.failures.push("a0","a1");await p.finish({});
  for (const a of p.rows) p.click("dismiss-issue",a.id);
  p.failures.pop();
  p.click("batch-login");await tick();p.submit();await tick();
  await p.finish({skip:1});await tick();
  assert.match(p.card("a0"),/同秒错误/);
  assert.doesNotMatch(p.card("a1"),/同秒错误/);
  const n=p.calls.filter(c=>c==="scopeFailureMember").length;
  await p.gp.refresh();
  assert.equal(p.calls.filter(c=>c==="scopeFailureMember").length,n);
  p.click("dismiss-batch");await tick();
  assert.match(p.card("a0"),/同秒错误/);
  assert.doesNotMatch(p.card("a1"),/同秒错误/);
  p.gp.close();
});

test("登录界面 · 仅按中断标识识别进行中的本地记录，同文案错误仍可见",async()=>{
  const p=await scopePage(2,"login");
  const stamp=Math.floor(Date.now()/1000);
  Object.assign(p.rows[0],{loginAttemptedAt:stamp,loginError:"上次登录中断"});
  Object.assign(p.rows[1],{loginAttemptedAt:stamp,loginError:"中断提示已改名",loginInterrupted:true});
  await p.gp.refresh();
  assert.match(p.card("a0"),/上次登录中断/);
  assert.doesNotMatch(p.card("a1"),/中断提示已改名/);
  await p.finish({failed:2});
  assert.match(p.card("a1"),/中断提示已改名/);
  p.gp.close();
});

test("登录界面 · 确认提示已有会话，汇总四列将跳过独立列出，缺资料卡片说明原因",async()=>{
  const p=await page(2);
  Object.assign(p.rows[0],{hasSession:true,hasPassword:true,hasMfa:true});
  Object.assign(p.rows[1],{hasPassword:true,hasMfa:false});
  await p.gp.refresh();p.select("a0");p.select("a1");
  p.api.batchPreview=()=>({total:2,missingCredentials:1,existingSessions:1,revision:"example",concurrency:3});
  p.api.runScope=()=>({summary:{total:2,processed:2,counts:{yes:1,skip:1,failed:0,official:0,cancelled:0},
    skipped:{credentials:1},plans:{}}});
  p.click("batch-login");await tick();
  assert.match(p.node(".gp-dialog").innerHTML,/1 个账号已有会话/);
  p.submit();await tick();
  assert.match(p.totals,/登录成功 1\s*官方禁用 0\s*已跳过 1\s*失败 0/);
  assert.equal((p.report.match(/data-stat="skip"/g)||[]).length,1);
  assert.match(p.card("a1"),/缺少 2FA 密钥/);
  assert.doesNotMatch(p.card("a0"),/缺少 2FA 密钥/);
  p.gp.close();
});

test("登录界面 · 失败列表单独恢复显示重新登录成功，保留原始报告",async()=>{
  const p=await scopePage(2,"login"),a=p.rows[1];
  p.failures.push(a.id);await p.finish({yes:1});
  p.click("batch-failures");await tick();
  p.api.run=()=>({rows:[{id:a.id,outcome:"yes",text:"登录成功"}]});
  p.click("login",a.id);p.submit();await tick();
  assert.match(p.card(a.id),/重新登录成功/);
  assert.doesNotMatch(p.card(a.id),/单独检查已通过/);
  assert.match(p.card(a.id),/原始错误-a1/);
  assert.match(p.totals,/失败 1/);
  p.gp.close();
});

test("手动跨页勾选 · 取消本页只撤销本页，跨页全选的取消仍然清空整个范围",async()=>{
  const p=await page(49);
  const all=checked=>p.events.change({target:{id:"gp-all",checked,matches:()=>false}});
  p.select("a48");p.click("next");await tick();all(true);
  assert.match(p.count,/已选 21 个（含其他页 1 个）/);
  all(false);
  assert.match(p.count,/已选 1 个（含其他页 1 个）/);
  p.click("prev");await tick();
  assert.match(p.card("a48"),/data-pick="a48"[^>]*checked/);
  p.api.batchPreview=()=>({total:49,needsLogin:0});
  p.click("scope-all");await tick();all(false);
  assert.doesNotMatch(p.count,/已选/);
  p.gp.close();
});

test("手动跨页勾选 · 预览必须带原状态和搜索词，匹配数没变也不能确认移出的 ID",async()=>{
  const p=await page(50);
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  await p.search("work");
  p.select("a49");
  p.rows[49].status="available";
  p.rows[0].note="work";
  p.click("next");await tick();p.select("a28");
  let received;
  p.api.batchPreview=({scope})=>{
    received=JSON.parse(JSON.stringify(scope));
    const total=scope.ids.filter(id=>p.rows.some(a=>a.id===id&&(!scope.filter||a.status===scope.filter))).length;
    return {total,missingCredentials:0,concurrency:3};
  };
  p.click("batch-login");await tick();
  assert.deepEqual(received,{ids:["a49","a28"],filter:"pending",query:"work"});
  assert.equal(p.node(".gp-dialog").open,false);
  assert.doesNotMatch(p.count,/已选/);
  assert.ok(!p.calls.includes("runScope"));
  p.gp.close();
});

test("手动跨页勾选 · 空选时刷新也不能在旧页临时勾选并打开确认框",async()=>{
  const p=await page(24),list=p.api.list;
  let release;
  p.api.list=q=>new Promise(resolve=>{release=()=>resolve(list(q));});
  const pending=p.gp.refresh();
  p.select("a23");p.click("batch-login");
  assert.equal(p.node("#gp-all").disabled,true);
  assert.ok(!p.calls.includes("batchPreview"));
  p.rows[23].status="retired";
  release();await pending;
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node("#gp-all").disabled,false);
  p.gp.close();
});

test("手动跨页勾选 · 本地核对期间不能打开旧名单的确认框，核对完成恢复入口",async()=>{
  const p=await page(46);
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  p.select("a45");p.click("next");await tick();p.select("a25");
  let resume;
  const list=p.api.list;
  p.api.list=q=>new Promise(resolve=>{resume=()=>{p.api.list=list;resolve(list(q));};});
  p.api.batchPreview=({scope})=>({total:scope.ids.length,missingCredentials:0,concurrency:3});
  p.rows[45].status="available";
  const wait=p.gp.refresh();await tick();
  const b=p.node("#gp-actions [data-act=batch-login]");
  assert.equal(b.disabled,true);
  p.click("batch-login");await tick();
  assert.ok(!p.calls.includes("batchPreview"));
  resume();await wait;
  assert.equal(b.disabled,false);
  assert.match(p.count,/已选 1 个/);
  p.gp.close();
});

test("手动跨页勾选 · 连续点击只读取一次预览，过期答复不能覆盖新选择",async()=>{
  const p=await page(4),waiters=[];
  p.select("a3");
  p.api.batchPreview=()=>new Promise(resolve=>waiters.push(resolve));
  p.click("batch-login");p.click("batch-login");await tick();
  assert.equal(waiters.length,1);
  p.select("a1");p.click("batch-login");await tick();
  assert.equal(waiters.length,2);
  waiters[1]({total:2,missingCredentials:0,concurrency:3});await tick();
  waiters[0]({total:1,missingCredentials:0,concurrency:3});await tick();
  assert.match(p.node(".gp-dialog").innerHTML,/已选 <b>2<\/b>/);
  assert.ok(!p.calls.includes("runScope"));
  p.gp.close();
});

test("手动跨页勾选 · 刷新前的预览迟到不能重新打开弹窗，未变的勾选继续保留",async()=>{
  const p=await page(2);
  p.select("a0");
  let resolve;
  p.api.batchPreview=()=>new Promise(done=>{resolve=done;});
  p.click("batch-login");await tick();
  await p.gp.refresh();
  resolve({total:1,missingCredentials:0,concurrency:3});await tick();
  assert.equal(p.node(".gp-dialog").open,false);
  assert.match(p.count,/已选 1 个/);
  assert.equal(p.node("#gp-actions [data-act=batch-login]").disabled,false);
  p.gp.close();
});

test("手动跨页勾选 · 移出筛选与移到上一页不能混淆，确认必须保留原来的 ID",async()=>{
  const p=await manualSelectionPage();
  assert.deepEqual(p.previews,[["a47","a27"]]);
  Object.assign(p.rows[47],{status:"available",hasSession:true});
  p.rows[27].loginError="模拟超时";
  await p.complete({yes:1,failed:1});
  assert.match(p.count,/已选 1 个（含其他页 1 个）/);
  p.click("batch-login");await tick();
  assert.deepEqual(p.previews.at(-1),["a27"]);
  p.click("close");p.click("prev");await tick();
  assert.match(p.count,/已选 1 个$/);
  assert.match(p.card("a27"),/data-pick="a27"[^>]*checked/);
  p.gp.close();
});

test("手动跨页勾选 · 前页官方禁用后立即撤选，不能等翻回第一页",async()=>{
  const p=await manualSelectionPage(21,"");
  p.rows[20].status="officialDisabled";
  await p.complete({official:1,failed:1});
  assert.match(p.count,/已选 1 个$/);
  p.click("batch-login");await tick();
  assert.deepEqual(p.previews.at(-1),["a0"]);
  p.gp.close();
});

test("手动跨页勾选 · 无法核对其他页时清除选择，保留列表和本批报告",async()=>{
  const p=await manualSelectionPage();
  const list=p.api.list;
  p.api.list=q=>{const d=list(q);delete d.reviewed;return d;};
  p.rows[47].status="available";
  await p.complete({yes:1,failed:1});
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node("#gp-actions [data-act=batch-login]").disabled,true);
  assert.match(p.records,/data-id="a26"/);
  assert.match(p.totals,/失败 1/);
  assert.match(p.toasts.at(-1),/重新勾选/);
  p.gp.close();
});

test("手动跨页勾选 · 仅一次读取核对全部手选项，当前页不重复返回，普通翻页不附带名单",async()=>{
  const p=await page(64);
  for (const i of [0,1]) {
    p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
    p.click("next");await tick();
  }
  p.select("a22");
  assert.ok(!p.queries.some(q=>q.reportIds || q.reviewIds));
  p.rows[61].status="retired";
  p.rows[42].status="officialDisabled";
  const before=p.queries.length;
  await p.gp.refresh();
  assert.equal(p.queries.length-before,1);
  const last=p.queries.at(-1);
  assert.deepEqual(Array.from(last.reviewIds),[...p.rows.slice(24).reverse().map(a=>a.id),"a22"]);
  const check=p.api.list(last).reviewed;
  assert.equal(check.length,38);
  assert.ok(!check.some(a=>a.id==="a22"));
  assert.match(p.count,/已选 39 个（含其他页 38 个）/);
  p.gp.close();
});

test("手动跨页勾选 · 全选范围统计中不能用旧名单确认，重复点击不再查一次",async()=>{
  const p=await page(48);
  let finish;
  p.select("a47");
  p.api.batchPreview=()=>new Promise(resolve=>{finish=resolve;});
  p.click("scope-all");p.click("scope-all");
  p.click("batch-login");p.click("batch-trial");
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,1);
  assert.equal(p.node(".gp-dialog").open,false);
  assert.equal(p.node("#gp-actions [data-act=batch-login]").disabled,true);
  finish({total:48});await tick();
  assert.match(p.count,/已选 48 个可选账号/);
  assert.equal(p.node("#gp-actions [data-act=batch-login]").disabled,false);
  p.gp.close();
});

test("手动跨页勾选 · 全选统计期间改变勾选时，旧预览的错误不能干扰新选择",async()=>{
  const p=await page(48);
  let reject;
  p.api.batchPreview=()=>new Promise((_,fail)=>{reject=fail;});
  p.click("scope-all");p.select("a47");
  reject("旧统计失败");await tick();
  assert.equal(p.toasts.length,0);
  assert.match(p.count,/已选 1 个$/);
  assert.equal(p.node("#gp-actions [data-act=batch-login]").disabled,false);
  p.gp.close();
});

test("手动跨页勾选 · 切换筛选后迟到的核对结果不能恢复旧选择或撤掉新选择",async()=>{
  const p=await manualSelectionPage(),list=p.api.list;
  let reject;
  p.api.list=q=>q.reviewIds ? new Promise((_,fail)=>{reject=fail;}) : list(q);
  p.rows[47].status="available";
  await p.complete({yes:1,failed:1});
  assert.ok(reject);
  p.events.change({target:{value:"available",matches:()=>true}});
  await tick();p.select("a47");
  reject("过期");await tick();
  assert.match(p.count,/已选 1 个$/);
  assert.equal(p.toasts.length,0);
  p.click("batch-login");await tick();
  assert.deepEqual(p.previews.at(-1),["a47"]);
  p.gp.close();
});

test("手动跨页勾选 · 预览与勾选范围不一致时阻止按旧范围确认",async()=>{
  const p=await page(2);
  p.api.batchPreview=()=>({total:1,missingCredentials:0,concurrency:3});
  p.select("a0");p.select("a1");
  p.click("batch-login");await tick();
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node(".gp-dialog").open,false);
  assert.match(p.toasts.at(-1),/重新勾选/);
  p.gp.close();
});

test("手动跨页勾选 · 名单变化但匹配数未变时，重新确认不得带入离开筛选的页外账号",async()=>{
  const p=await manualSelectionPage();
  p.rows[47].status="available";
  p.rows.push({...p.rows[46],id:"replacement",email:"replacement@example.test"});
  p.api.runScope=()=>{throw "batch_scope_changed";};
  p.submit();await tick();
  assert.match(p.node("#gp-error").textContent,/已变化/);
  assert.deepEqual(p.previews.at(-1),["a27"]);
  assert.match(p.count,/已选 1 个$/);
  p.gp.close();
});

test("手动跨页勾选 · 失败视图名单变化后取消二次确认，原页和勾选仍一致",async()=>{
  const p=await scopePage(24);
  p.failures.push(...p.rows.map(a=>a.id));
  await p.finish({});
  p.click("batch-failures");await tick();p.click("next");await tick();
  p.select("a20");
  p.api.batchPreview=({scope})=>({total:scope.ids.length,missingCredentials:0,revision:"changed",concurrency:3});
  p.api.runScope=()=>{throw "batch_scope_changed";};
  p.click("batch-login");await tick();p.submit();await tick();
  assert.match(p.node("#gp-error").textContent,/已变化/);
  p.click("close");await tick();
  assert.equal(p.node("#gp-scope").hidden,false);
  assert.match(p.pager,/2 \/ 2/);
  assert.match(p.count,/本页可选 4 · 已选 1/);
  assert.match(p.card("a20"),/data-pick="a20"[^>]*checked/);
  p.gp.close();
});

test("范围报告 · 完成先显示汇总，慢列表确认前即使关闭汇总也不能操作旧卡片",async()=>{
  for(const kind of ["token","trial"]){
    const p=await scopePage(3,kind),list=p.api.list;
    let release;
    p.api.list=req=>new Promise(resolve=>{release=()=>resolve(list(req));});
    p.rows[0].status="retired";
    p.rows[1].status="officialDisabled";
    await p.finish({invalid:1,official:1,yes:1});
    assert.match(p.report,/已完成/);
    assert.doesNotMatch(p.report,/data-act="cancel"/);
    const locked=()=>{
      for (const action of ["token","trial","sessions"]) {
        assert.match(p.card("a0"),new RegExp('data-act="'+action+'"[^>]*disabled'));
      }
      assert.match(p.card("a1"),/data-pick="a1"[^>]*disabled/);
      assert.equal(p.node("#gp-all").disabled,true);
      assert.equal(p.node("#gp-actions [data-act=batch-trial]").disabled,true);
    };
    locked();
    p.click("dismiss-batch");await tick();locked();
    p.click("token","a0");await tick();
    assert.ok(!p.node(".gp-dialog").open);
    release();await tick();
    assert.doesNotMatch(p.card("a0"),/data-pick=/);
    assert.doesNotMatch(p.card("a1"),/data-pick=/);
    assert.doesNotMatch(p.card("a2"),/data-act="token"[^>]*disabled/);
    assert.equal(p.node("#gp-all").disabled,false);
    p.gp.close();
  }
});

test("范围报告 · 最后一次回读出错后重试和重进都能恢复正常操作",async()=>{
  const p=await scopePage(2),list=p.api.list;
  p.api.list=()=>{throw "列表失败";};
  await p.finish({yes:2});
  assert.match(p.report,/已完成/);
  assert.match(p.records,/列表失败/);
  p.api.list=list;
  await p.gp.refresh();
  assert.equal(p.node("#gp-all").disabled,false);
  p.gp.close();await p.open();
  assert.doesNotMatch(p.card("a1"),/data-act="token"[^>]*disabled/);
  p.gp.close();
});

test("范围报告 · 全选全部账号后回读时撤销已不能选择的项目",async()=>{
  const p=await page(3);
  p.api.batchPreview=()=>({total:3,needsLogin:3,revision:"fixture",concurrency:2});
  p.click("scope-all");await tick();
  p.rows[0].status="retired";await p.gp.refresh();
  assert.match(p.count,/已选 2 个/);
  p.rows[1].status=p.rows[2].status="officialDisabled";await p.gp.refresh();
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node("#gp-all").checked,false);
  assert.equal(p.node("#gp-actions [data-act=batch-token]").disabled,true);
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,1);
  p.gp.close();
});

test("范围报告 · 跨页筛选单项移出后计数正确且不重复扣减手动排除或受限项",async()=>{
  for (const retired of [false,true]) {
    const p=await page(52);
    for(const a of p.rows) Object.assign(a,{status:"pending",hasSession:true,renewable:true});
    p.api.batchPreview=()=>({total:52,needsLogin:0,revision:"fixture",concurrency:2});
    p.events.change({target:{value:"pending",matches:()=>true}});await tick();
    p.click("scope-filtered");await tick();
    p.events.change({target:{dataset:{pick:"a50"},checked:false,matches:()=>false}});
    p.api.run=()=>{
      p.rows[51].status=retired?"retired":"available";
      return {rows:[{id:"a51",outcome:retired?"no":"yes",reason:retired?"invalidSession":undefined}]};
    };
    p.click("token","a51");p.submit();await tick();
    assert.match(p.count,/已选 50 个/);
    p.click("next");await tick();
    assert.match(p.count,/已选 50 个/);
    assert.equal(p.calls.filter(c=>c==="batchPreview").length,1);
    p.gp.close();
  }
});

test("范围报告 · 被手动排除的账号离开多页筛选时不再重复扣减",async()=>{
  const p=await page(52);
  for(const a of p.rows) Object.assign(a,{hasSession:true,renewable:true});
  p.api.batchPreview=()=>({total:52,needsLogin:0,revision:"fixture",concurrency:2});
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  p.click("scope-filtered");await tick();
  p.events.change({target:{dataset:{pick:"a51"},checked:false,matches:()=>false}});
  assert.match(p.count,/已选 51 个/);
  p.api.run=()=>{
    p.rows[51].status="available";
    return {rows:[{id:"a51",outcome:"yes"}]};
  };
  p.click("token","a51");p.submit();await tick();
  assert.match(p.count,/已选 51 个/);
  p.click("next");await tick();
  assert.match(p.count,/已选 51 个/);
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,1);
  p.gp.close();
});

test("范围报告 · 后台完成重新安排一次离页回收，重进可撤销且不丢汇总",async()=>{
  for(const reopen of [false,true]){
    const {p,advance,calls,timers}=await idlePage();
    let finish;
    p.api.batchPreview=()=>({total:41,needsLogin:0,revision:"fixture",concurrency:2});
    p.api.runScope=()=>new Promise(resolve=>{finish=resolve;});
    p.click("scope-all");await tick();p.click("batch-token");await tick();p.submit();await tick();
    p.gp.close();advance(65000);
    assert.deepEqual(calls,[]);
    finish({summary:{total:41,processed:41,counts:{yes:41,no:0,failed:0,invalid:0,official:0,skip:0},
      plans:{renewed:0,token:0,missing:0},skipped:{login:0}}});
    await tick();advance(1000);
    if(reopen) await p.open();
    advance(59000);advance(60000);
    assert.deepEqual(calls,reopen?[]:["release_idle_gpt_view"]);
    assert.equal(timers.size,0);
    if(!reopen) await p.open();
    assert.match(p.report,/41\/41/);
    assert.doesNotMatch(p.count,/已选/);
    p.gp.close();
  }
});

test("范围报告 · 等待结果不会遮住旧错误，正在处理只认中断标记和本批时间",async()=>{
  const p=await scopePage(3,"trial");
  const now=Math.floor(Date.now()/1000);
  p.rows[0].trial={attemptedAt:now,interrupted:true,error:"恢复提示已改名"};
  p.rows[1].trial={attemptedAt:now,error:"上次检查中断，请重新检查"};
  p.rows[2].trial={attemptedAt:10,interrupted:true,error:"旧中断记录"};
  await p.gp.refresh();
  assert.doesNotMatch(p.card("a0"),/恢复提示已改名/);
  assert.match(p.card("a0"),/试用查询中/);
  assert.match(p.card("a1"),/上次检查中断/);
  assert.match(p.card("a2"),/旧中断记录/);
  await p.finish({cancelled:3});
  assert.match(p.card("a0"),/恢复提示已改名/);
  p.gp.close();
});

test("范围报告 · 全部被停用或官方禁用时不保留虚假勾选",async()=>{
  for (const kind of ["token","trial"]) {
    const p=await scopePage(2,kind);
    p.rows[0].status="retired";
    p.rows[1].status="officialDisabled";
    await p.finish({invalid:1,official:1});
    assert.doesNotMatch(p.count,/已选/);
    assert.equal(p.node("#gp-all").checked,false);
    for (const action of ["batch-token","batch-trial"]) {
      assert.equal(p.node("#gp-actions [data-act="+action+"]").disabled,true);
    }
    assert.equal(p.calls.filter(c=>c==="batchPreview").length,2);
    p.gp.close();
  }
});

test("范围报告 · 跨页受限不重复扣减，保留其他可选账号",async()=>{
  const p=await scopePage(23);
  p.rows[0].status="retired";p.rows[22].status="officialDisabled";
  p.advance({invalid:1,official:1});p.advance({invalid:1,official:1});
  assert.match(p.count,/已选 21 个/);
  await p.finish({invalid:1,official:1,yes:21});
  assert.match(p.count,/已选 21 个/);
  p.click("next");await tick();
  assert.match(p.count,/已选 21 个/);
  assert.match(p.card("a1"),/data-pick="a1"[^>]* checked/);
  assert.doesNotMatch(p.card("a0"),/data-pick/);
  p.gp.close();
});

test("范围报告 · 手动处理单张卡片后不继续计算已停用项，重复通知不多扣",async()=>{
  const p=await page(2);
  for (const a of p.rows) Object.assign(a,{status:"available",hasSession:true,renewable:true});
  await p.gp.refresh();
  p.api.batchPreview=()=>({total:2,needsLogin:0,revision:"fixture",concurrency:2});
  p.click("scope-all");await tick();
  p.api.run=({taskId,ids:[id]})=>{
    const row={id,outcome:"failed",reason:"invalidSession",invalidAt:200};
    p.rows.find(a=>a.id===id).status="retired";
    p.events.progress({payload:{taskId,id,stage:"done",result:row}});
    p.events.progress({payload:{taskId,id,stage:"done",result:row}});
    return {rows:[row]};
  };
  p.click("trial","a0");p.submit();await tick();
  assert.match(p.count,/已选 1 个/);
  assert.doesNotMatch(p.card("a0"),/data-pick/);
  p.click("trial","a1");p.submit();await tick();
  assert.doesNotMatch(p.count,/已选/);
  assert.equal(p.node("#gp-all").checked,false);
  p.gp.close();
});

test("范围报告 · 当前筛选不再有匹配项时清空范围，全库选择不受可见筛选影响",async()=>{
  for(const mode of ["filtered","all"]){
    const p=await page(3);
    for(const a of p.rows)Object.assign(a,{status:"available",hasSession:true,renewable:true});
    p.rows[0].status="pending";
    p.api.batchPreview=({scope})=>({total:scope.filter?1:3,needsLogin:0,revision:"fixture",concurrency:2});
    p.events.change({target:{value:"pending",matches:()=>true}});await tick();
    p.click("scope-"+mode);await tick();
    p.rows[0].status="available";await p.gp.refresh();
    if(mode==="filtered") assert.doesNotMatch(p.count,/已选/);
    else assert.match(p.count,/已选 3 个/);
    p.gp.close();
  }
});

test("范围报告 · 部分记录离开当前筛选后仅统计仍可选的记录，排除项不重复扣除",async()=>{
  const p=await page(4);
  for(const a of p.rows) Object.assign(a,{status:"pending",hasSession:true,renewable:true});
  p.api.batchPreview=()=>({total:4,needsLogin:0,revision:"fixture",concurrency:2});
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  p.click("scope-filtered");await tick();
  p.events.change({target:{dataset:{pick:"a0"},checked:false,matches:()=>false}});
  assert.match(p.count,/已选 3 个/);
  p.rows[0].status=p.rows[1].status="available";
  await p.gp.refresh();
  assert.match(p.count,/已选 2 个/);
  p.rows[2].status="available";
  await p.gp.refresh();
  assert.match(p.count,/已选 1 个/);
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,1);
  p.gp.close();
});

test("范围报告 · 数量收缩后仍有多页，表头按筛选和原有排除项收敛",async()=>{
  const p=await page(52);
  for(const a of p.rows) Object.assign(a,{status:"pending",hasSession:true,renewable:true});
  p.rows[50].token={value:false,checkedAt:500};
  p.api.batchPreview=({scope})=>({total:51-(scope.excluded?.length||0),needsLogin:0,revision:"fixture",concurrency:2});
  p.events.change({target:{value:"pending",matches:()=>true}});await tick();
  p.click("scope-filtered");await tick();
  p.events.change({target:{dataset:{pick:"a51"},checked:false,matches:()=>false}});
  assert.match(p.count,/已选 50 个/);
  p.api.runScope=()=>{
    for (const a of p.rows.slice(0,24)) a.status="available";
    return {summary:{total:50,processed:50,counts:{yes:24,no:0,failed:0,skip:26,invalid:0,official:0,cancelled:0},
      plans:{token:0,renewed:0,missing:0},skipped:{login:26}},cancelled:false};
  };
  p.click("batch-token");await tick();p.submit();await tick();
  assert.match(p.count,/已选 26 个/);
  p.click("next");await tick();
  assert.match(p.count,/已选 26 个/);
  assert.equal(p.calls.filter(c=>c==="batchPreview").length,2);
  p.gp.close();
});

test("范围报告 · 确认时范围已空或逐项取消到零，表头都取消全选",async()=>{
  const p=await page(2);
  p.api.batchPreview=()=>({total:2,needsLogin:0,revision:"fixture",concurrency:2});
  p.click("scope-all");await tick();
  for (const id of ["a0","a1"]) p.events.change({target:{dataset:{pick:id},checked:false,matches:()=>false}});
  assert.equal(p.node("#gp-all").checked,false);
  p.click("scope-all");await tick();
  p.api.batchPreview=()=>({total:0,needsLogin:0});
  p.click("batch-trial");await tick();
  assert.equal(p.node("#gp-all").checked,false);
  assert.doesNotMatch(p.count,/已选/);
  assert.ok(!p.calls.includes("runScope"));
  p.gp.close();
});

test("范围报告 · 普通列表单独恢复后切到失败页仍保留原始记录和最新提示",async()=>{
  for (const [kind,outcome,label] of [["token","yes","单独检查已通过"],["trial","no","已确认无资格"]]) {
    const p=await scopePage(2,kind);
    p.failures.push("a0");await p.finish({yes:1});
    const totals=p.totals;
    for (const id of ["a0","a1"]) {
      p.api.run=()=>({rows:[{id,outcome}]});
      p.click(kind,id);p.submit();await tick();
    }
    p.click("batch-failures");await tick();
    assert.ok(p.card("a0").includes(label));
    assert.match(p.card("a0"),/本批记录.*原始错误-a0/);
    assert.equal(p.totals,totals);
    p.click("dismiss-recovery","a0");
    p.click("batch-back");await tick();
    p.click("batch-failures");await tick();
    assert.ok(!p.card("a0").includes(label));
    p.gp.close();
  }
});

test("范围报告 · 仅其他页变更时不重复读列表，当前页变化和遗漏通知仍会同步",async()=>{
  const p=await scopePage(60);
  const timers=new Set(),fallback=p.sandbox.setTimeout;
  p.sandbox.setTimeout=(fn,ms)=>ms===1000?(timers.add(fn),fn):fallback(fn,ms);
  const flush=async()=>{for(const fn of timers) fn();timers.clear();await tick();};
  const start=p.calls.length;
  for(let n=1;n<=3;n++){p.advance({yes:n},["a"+n]);await flush();}
  assert.deepEqual(p.calls.slice(start),[]);
  p.rows[59].note="页面更新";
  p.advance({yes:4},["a59"]);await flush();
  assert.match(p.card("a59"),/页面更新/);
  p.advance({yes:6},["a1"]);await flush();
  p.advance({yes:7});await flush();
  p.advance({yes:28},Array.from({length:21},(_,i)=>"a"+i));await flush();
  assert.equal(p.calls.slice(start).filter(c=>c==="list").length,4);
  await p.finish({yes:60});
  assert.equal(p.calls.slice(start).filter(c=>c==="list").length,5);
  p.gp.close();
});

test("范围报告 · 搜索没有命中时不反复查询，按状态筛选仍刷新可能移入的账号",async()=>{
  const p=await scopePage(45);
  await p.search("no-such-row");
  const timers=[],fallback=p.sandbox.setTimeout;
  p.sandbox.setTimeout=(fn,ms)=>ms===1000?(timers.push(fn),fn):fallback(fn,ms);
  const flush=async()=>{while(timers.length) timers.shift()();await tick();};
  const n=p.queries.length;
  p.advance({yes:1});await flush();
  assert.equal(p.queries.length,n);
  await p.search("");
  p.events.change({target:{value:"retired",matches:()=>true}});await tick();
  p.rows[1].status="retired";
  p.advance({yes:1,invalid:1},["a1"]);await flush();
  assert.match(p.card("a1"),/已停用/);
  await p.finish({yes:44,invalid:1});
  p.gp.close();
});

test("范围报告 · 单项结果只记入原失败名单，已知成员无需反复核对",async()=>{
  const p=await scopePage(4);
  p.failures.push("a0","a2");await p.finish({yes:2});
  const seen=[];
  p.api.scopeFailureMember=({id})=>{seen.push(id);return id==="a0";};
  for(const id of ["a0","a0","a1"]){
    p.api.run=()=>({rows:[{id,outcome:"yes"}]});
    p.click("token",id);p.submit();await tick();
  }
  assert.deepEqual(seen,["a0","a1"]);
  p.click("batch-failures");await tick();
  assert.match(p.card("a0"),/单独检查已通过/);
  assert.doesNotMatch(p.records,/data-id="a1"/);
  p.gp.close();
});

test("范围报告 · 核对成员时离页或关闭报告不串批，后一次结果覆盖前一次",async()=>{
  for(const close of [true,false]){
    const p=await scopePage(4);
    p.failures.push("a0");await p.finish({yes:3});
    let done;
    p.api.scopeFailureMember=()=>new Promise(resolve=>{done=resolve;});
    for(const outcome of ["failed","yes"]){
      p.api.run=()=>({rows:[{id:"a0",outcome}]});
      p.click("token","a0");p.submit();await tick();
    }
    assert.equal(p.calls.filter(c=>c==="scopeFailureMember").length,1);
    if(close) p.click("dismiss-batch");
    p.gp.close();done(true);await tick();await p.open();
    if(close) assert.equal(p.report,"");
    else {
      p.click("batch-failures");await tick();
      assert.match(p.card("a0"),/单独检查已通过/);
    }
    p.gp.close();
  }
});

test("批量报告 · 同帧多个进度只画一次，结束立即显示并丢弃旧帧",async()=>{
  const p=await page(4);
  for(const a of p.rows) Object.assign(a,{status:"available",hasSession:true,renewable:true});
  await p.gp.refresh();
  const frames=new Map();let frame=0,taskId,finish;
  p.sandbox.window.requestAnimationFrame=fn=>{frames.set(++frame,fn);return frame;};
  p.sandbox.window.cancelAnimationFrame=id=>frames.delete(id);
  p.api.run=r=>new Promise(resolve=>{taskId=r.taskId;finish=resolve;});
  for(const a of p.rows)p.select(a.id);
  p.click("batch-trial");p.submit();await tick();
  const rows=p.rows.map((a,i)=>({id:a.id,outcome:i%2?"no":"yes"}));
  const send=result=>p.events.progress({payload:{taskId,stage:"done",id:result.id,result}});
  send(rows[0]);send(rows[1]);
  assert.equal(frames.size,1);
  for(const fn of frames.values())fn();frames.clear();
  assert.match(p.report,/2\/4/);
  send(rows[2]);
  const stale=[...frames.values()][0];
  finish({rows});await tick();
  assert.equal(frames.size,0);
  assert.match(p.report,/已完成/);
  assert.match(p.report,/4\/4/);
  p.click("dismiss-batch");stale();
  assert.equal(p.report,"");
  p.gp.close();
});

test("范围报告 · 进度不会丢弃已经在读取的有效页面，同页变更只补读一次",async()=>{
  const p=await scopePage(6);
  const realList=p.api.list;
  let complete;
  p.api.list=req=>new Promise(resolve=>{complete=()=>resolve(realList(req));});
  p.failures.push("a0");p.advance({});
  p.click("batch-failures");await tick();
  const timers=[];
  const set=p.sandbox.setTimeout;
  p.sandbox.setTimeout=(fn,ms)=>ms===250 ? timers.push(fn) : set(fn,ms);
  p.failures.push("a1");p.advance({});p.advance({yes:1});
  for(const fn of timers) fn();
  complete();await tick();
  assert.match(p.card("a0"),/原始错误-a0/);
  assert.equal(p.calls.filter(c=>c==="scopeFailures").length,2);
  complete();await tick();
  assert.match(p.card("a1"),/原始错误-a1/);
  p.api.list=realList;
  await p.finish({yes:4});
  p.gp.close();
});

test("范围报告 · 名单不变或仅下一页新增时不重读，当前页追加才刷新",async()=>{
  const p=await scopePage(60);
  p.failures.push(...p.rows.slice(0,20).map(a=>a.id));p.advance({});
  p.click("batch-failures");await tick();
  const before=p.calls.length;
  const timers=[];
  const set=p.sandbox.setTimeout;
  p.sandbox.setTimeout=(fn,ms)=>ms===250 ? timers.push(fn) : set(fn,ms);
  for(let i=1;i<=9;i++){
    p.advance({yes:i});
    while(timers.length) timers.shift()();
    await tick();
  }
  p.failures.push("a20");p.advance({yes:9});
  while(timers.length) timers.shift()();
  await tick();
  assert.match(p.pager,/1 \/ 2/);
  assert.deepEqual(p.calls.slice(before).filter(c=>c==="list"||c==="scopeFailures"),[]);
  p.click("next");await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],["a20"]);
  p.failures.push("a21");p.advance({yes:9});p.advance({yes:10});
  while(timers.length) timers.shift()();
  await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],["a20","a21"]);
  assert.equal(p.calls.slice(before).filter(c=>c==="scopeFailures").length,2);
  await p.finish({yes:38});p.gp.close();
});

test("范围报告 · 新的普通报告开始即释放上批后端明细，结束不重复释放",async()=>{
  const p=await scopePage(2);
  p.failures.push("a0");await p.finish({yes:1});
  p.click("batch-failures");await tick();p.select("a0");
  let finish;
  p.api.run=()=>new Promise(resolve=>{finish=resolve;});
  p.click("batch-trial");p.submit();await tick();
  assert.equal(p.calls.filter(c=>c==="dismissScopeReport").length,1);
  finish({rows:[{id:"a0",outcome:"no"}]});await tick();
  assert.equal(p.calls.filter(c=>c==="dismissScopeReport").length,1);
  p.gp.close();
});

test("本批失败账号单项恢复后保留原始名单及时间，隐私模式不泄露历史，关闭恢复提示后不重弹",async()=>{
  for(const [kind,outcome,title] of [["token","yes","单独检查已通过"],["trial","no","已确认无资格"]]){
    const p=await page(2);
    for(const row of p.rows)Object.assign(row,{hasSession:true,renewable:true,status:"available"});
    await p.gp.refresh();
    p.select("a0");p.select("a1");
    p.api.run=()=>({rows:p.rows.map(({id})=>({id,outcome:"failed",text:"原始失败-"+id,recordedAt:10000}))});
    p.click("batch-"+kind);p.submit();await tick();
    const stats=p.totals;
    p.click("batch-failures");await tick();
    p.api.run=()=>({rows:[{id:"a0",outcome}]});
    p.click(kind,"a0");p.submit();await tick();
    assert.equal(p.totals,stats);
    assert.match(p.card("a0"),/data-tone="success"/);
    assert.ok(p.card("a0").includes(title));
    assert.ok(p.card("a0").includes(p.sandbox.window.GptView.time(10000)));
    assert.match(p.card("a0"),/本批记录.*原始失败-a0/);
    assert.match(p.card("a1"),/原始失败-a1/);
    p.gp.close();await p.open();
    assert.equal(p.totals,stats);
    assert.deepEqual([...p.queries.at(-1).reportIds],["a0","a1"]);
    p.gp.context({...p.ctx,privacy:true});
    assert.doesNotMatch(p.records+p.report,/原始失败|example.test/);
    assert.ok(p.card("a0").includes(title));
    p.click("dismiss-recovery","a0");await p.gp.refresh();
    assert.ok(!p.card("a0").includes(title));
    p.click("dismiss-batch");await tick();
    assert.equal(p.report,"");
    assert.ok(!p.queries.at(-1).reportIds);
    assert.equal(p.calls.filter(a=>a==="run").length,2);
  }
});

test("本批失败筛选保留原筛选和页码，取消下一批确认不清空，关闭后忽略迟到的读取",async()=>{
  const p=await page(45);
  for(const row of p.rows)Object.assign(row,{hasSession:true,renewable:true,status:"available"});
  p.events.change({target:{value:"available",matches:()=>true}});
  await tick();
  await p.search("work");p.click("next");await tick();
  p.select("a24");
  p.api.run=()=>({rows:[{id:"a24",outcome:"failed",text:"本批失败原因"}]});
  p.click("batch-token");p.submit();await tick();
  const stats=p.totals;
  p.click("batch-failures");await tick();
  p.select("a24");p.click("batch-token");
  assert.equal(p.node(".gp-dialog").open,true);
  p.click("close");await tick();
  assert.equal(p.totals,stats);
  assert.equal(p.node("#gp-all").checked,true);
  const list=p.api.list;let finish;
  p.api.list=r=>r.reportIds?new Promise(resolve=>{finish=()=>resolve(list(r));}):list(r);
  const pending=p.gp.refresh();
  p.click("dismiss-batch");await tick();finish();await pending;
  assert.equal(p.report,"");
  assert.equal(p.queries.at(-1).page,2);
  assert.equal(p.queries.at(-1).filter,"available");
  assert.equal(p.queries.at(-1).query,"work");
  assert.match(p.pager,/2 \/ 3/);
  assert.equal(p.node("#gp-all").checked,false);
  assert.doesNotMatch(p.records,/本批失败原因/);
  assert.equal(p.calls.filter(a=>a==="run").length,1);
});

test("本批失败中新增第 21 项立即可翻页，不重复读取已满的第一页，最终更正为空恢复原列表",async()=>{
  const p=await page(23);
  const pick=()=>p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  pick();p.click("next");await tick();pick();
  let finish,taskId;
  p.api.run=r=>new Promise(resolve=>{finish=resolve;taskId=r.taskId;});
  p.click("batch-token");await tick();
  const progress=(id,actual=id)=>p.events.progress({payload:{id,taskId,stage:"done",
    result:{id:actual,outcome:"failed",text:id+"未确认",recordedAt:200}}});
  progress("a0","a1");
  assert.match(p.totals,/0\/23/);
  for(let i=0;i<20;i++)progress("a"+i);
  p.click("batch-failures");await tick();
  const before=p.queries.length;
  progress("a20");await tick();
  assert.match(p.pager,/1 \/ 2/);
  assert.equal(p.node("#gp-scope").textContent,"本批失败 21");
  assert.equal(p.queries.length,before);
  p.click("next");await tick();
  assert.deepEqual([...p.queries.at(-1).reportIds],["a20"]);
  finish({rows:p.rows.map(({id})=>({id,outcome:"skip"}))});await tick();
  assert.match(p.totals,/失败 0/);
  assert.equal(p.node("#gp-scope").hidden,true);
  assert.equal(p.queries.at(-1).page,2);
  assert.ok(!p.queries.at(-1).reportIds);
  assert.match(p.pager,/2 \/ 2/);
});

test("本批失败被停用、隔离、删除或禁止后保留计数，移除不可操作的旧选择，不拿其他账号补位",async()=>{
  const p=await page(6);
  const ids=["a0","a1","a2","a3","a4"];
  for(const id of ids)p.select(id);
  p.api.run=()=>({rows:ids.map(id=>({id,outcome:"failed",text:"本批未确认"+id,recordedAt:320}))});
  p.click("batch-token");await tick();
  p.click("batch-failures");await tick();
  const pick=()=>p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  pick();
  assert.match(p.count,/本页可选 5 · 已选 5/);
  p.rows[0].status="retired";
  p.rows[1].status="officialDisabled";
  p.rows[2].damaged=true;
  p.rows.splice(3,1);
  await p.gp.refresh();
  assert.match(p.totals,/失败 5/);
  assert.match(p.count,/本页可选 1 · 已选 1/);
  assert.equal(p.node("#gp-all").checked,true);
  assert.doesNotMatch(p.records,/data-pick="a[01235]"|u5@example|u3@example/);
  assert.match(p.records,/已隔离/);
  p.events.change({target:{id:"gp-all",checked:false,matches:()=>false}});pick();assert.match(p.count,/本页可选 1 · 已选 1/);
  p.rows.length=0;
  await p.gp.refresh();
  assert.match(p.totals,/失败 5/);
  assert.match(p.records,/本页账号已不可用/);
  assert.equal(p.node("#gp-all").disabled,true);
  assert.equal(p.node("#gp-actions [data-act=batch-token]").disabled,true);
  assert.equal(p.calls.filter(a=>a==="run").length,1);
});

test("本批全选仅选择可用项，禁用、删除和停用不参与，后来禁用的账号同步撤选",async()=>{
  const p=await page(20);
  const pick=()=>p.events.change({target:{id:"gp-all",checked:true,matches:()=>false}});
  p.api.run=()=>({rows:p.rows.map(({id})=>({id,outcome:"failed",text:"本批未确认",recordedAt:50}))});
  pick();p.click("batch-token");await tick();
  Object.assign(p.rows[0],{status:"officialDisabled",officialReason:"account_deactivated"});
  Object.assign(p.rows[1],{status:"officialDisabled",officialReason:"account_deleted"});
  p.rows[2].status="retired";
  p.click("batch-failures");await tick();
  pick();assert.equal(p.count,"本页可选 17 · 已选 17");
  Object.assign(p.rows[3],{status:"officialDisabled",officialReason:"account_deactivated"});
  await p.gp.refresh();
  assert.equal(p.count,"本页可选 16 · 已选 16");
  assert.equal(p.node("#gp-all").checked,true);
  assert.match(p.totals,/失败 20/);
  p.click("list");p.click("dismiss-batch");await tick();
  for(const id of ["a0","a1","a2","a3"]){
    assert.doesNotMatch(p.card(id),/data-pick/);
    assert.match(p.card(id),/type="checkbox"[^>]*disabled/);
    for(const action of ["token","trial","sessions"]) assert.ok(p.card(id).includes('data-act="'+action+'" disabled'));
  }
});

test("批量官方删除和禁用在当前页与其他页、已保存与未保存八种组合都只撤选一次",async()=>{
  for(const officialReason of ["account_deleted","account_deactivated"]){
    for(const saved of [true,false])for(const elsewhere of [true,false]){
      const p=await page(21);
      p.select("a20");p.click("next");await tick();p.select("a0");
      if(!elsewhere){p.click("prev");await tick();}
      let taskId,finish;
      p.api.run=r=>new Promise(resolve=>{finish=resolve;taskId=r.taskId;});
      p.click("batch-trial");await tick();
      const row={id:"a20",outcome:"failed",reason:saved?"officialDisabled":"officialUnsaved",
        officialReason,officialAt:650};
      if(saved)Object.assign(p.rows[20],{status:"officialDisabled",officialReason,officialAt:650});
      for(let repeat=0;repeat<2;repeat++){
        p.events.progress({payload:{taskId,id:row.id,stage:"done",result:row}});
        assert.match(p.totals,/官方禁用 1\s*失败 0/);
        assert.match(p.count,/已选 1 个/);
      }
      finish({rows:[row,{id:"a0",outcome:"skip"}]});await tick();
      p.click("dismiss-batch");await tick();
      if(elsewhere){p.click("prev");await tick();}
      assert.match(p.card("a20"),officialReason==="account_deleted"?/官方已删除账号/:/官方已禁用账号/);
      assert.equal(p.card("a20").includes("状态未保存"),!saved);
      assert.doesNotMatch(p.card("a20"),/data-pick/);
      assert.match(p.count,/已选 1 个/);
    }
  }
});

test("本批试用失败后单独检查其他项目不误报恢复，后续授权失效优先保护卡片",async()=>{
  const p=await page(1);
  Object.assign(p.rows[0],{hasSession:true,renewable:true,status:"available"});
  await p.gp.refresh();p.select("a0");
  p.api.run=()=>({rows:[{id:"a0",outcome:"failed",text:"试用查询超时",recordedAt:230}]});
  p.click("batch-trial");p.submit();await tick();
  p.click("batch-failures");await tick();
  p.api.run=()=>({rows:[{id:"a0",outcome:"yes",text:"Token 有效"}]});
  p.click("token","a0");p.submit();await tick();
  assert.match(p.card("a0"),/本批记录.*试用查询超时/);
  assert.doesNotMatch(p.card("a0"),/单独检查已通过/);
  p.api.run=()=>{
    Object.assign(p.rows[0],{status:"retired",hasSession:false,token:{value:false,checkedAt:400}});
    return {rows:[{id:"a0",outcome:"failed",reason:"invalidSession",invalidAt:400}]};
  };
  p.select("a0");p.click("trial","a0");p.submit();await tick();
  assert.match(p.card("a0"),/Token 已失效/);
  assert.match(p.card("a0"),/本批记录.*试用查询超时/);
  assert.doesNotMatch(p.card("a0"),/单独检查已通过|data-pick/);
  assert.match(p.count,/本页可选 0 · 已选 0/);
  assert.match(p.totals,/失败 1/);
  assert.equal(p.node("#gp-all").disabled,true);
});

test("本批视图收到顺序错误、重复或其他页账号时停止显示，重读成功后恢复本批",async()=>{
  const p=await page(3);
  p.select("a0");p.select("a1");
  p.api.run=()=>({rows:["a0","a1"].map(id=>({id,outcome:"failed",text:"失败原因"}))});
  p.click("batch-token");await tick();
  const list=p.api.list;
  for (const ids of [["a1","a0"],["a0","a0"],["a0","a2"]]){
    p.api.list=()=>list({reportIds:ids});
    if(p.node("#gp-scope").hidden){p.click("batch-failures");await tick();}
    else await p.gp.refresh();
    assert.doesNotMatch(p.records,/example.test|data-pick/);
    assert.match(p.records,/本批失败记录读取异常/);
    assert.match(p.totals,/失败 2/);
  }
  p.api.list=list;await p.gp.refresh();
  assert.match(p.records,/u0@example[\s\S]*u1@example/);
  assert.equal(p.calls.filter(a=>a==="run").length,1);
});

test("本批完成的最终更正在离页后到达，重进时只读一次原列表且不保留失效的筛选",async()=>{
  const p=await page(2);
  let finish,taskId;
  p.api.run=r=>new Promise(resolve=>{finish=resolve;taskId=r.taskId;});
  p.select("a0");p.select("a1");p.click("batch-token");await tick();
  p.events.progress({payload:{id:"a0",taskId,stage:"done",result:{id:"a0",outcome:"failed",text:"临时原因"}}});
  p.click("batch-failures");await tick();
  p.gp.close();const before=p.queries.length;
  finish({rows:[{id:"a0",outcome:"skip"},{id:"a1",outcome:"skip"}]});await tick();
  assert.equal(p.queries.length,before);
  await p.open();
  assert.equal(p.queries.length,before+1);
  assert.ok(!p.queries.at(-1).reportIds);
  assert.match(p.totals,/失败 0/);
  assert.equal(p.node("#gp-scope").hidden,true);
  assert.doesNotMatch(p.records,/临时原因/);
});

test("批量失败筛选期间开启隐私模式，返回原列表不恢复已清除的邮箱搜索词",async()=>{
  const p=await page(3);
  const input=p.node(".gp-search input");
  input.type="search";input.value=p.rows[0].email;
  p.events.input({target:input,inputType:"insertFromPaste"});await tick();
  p.select("a0");
  p.api.run=()=>({rows:[{id:"a0",outcome:"failed",text:"原始错误"}]});
  p.click("batch-token");await tick();p.click("batch-failures");await tick();
  p.gp.context({...p.ctx,privacy:true});
  p.click("batch-back");await tick();
  assert.equal(p.queries.at(-1).query,"");
  assert.equal(input.value,"");
  assert.equal(input.disabled,true);
  assert.doesNotMatch(p.records+p.report,/example.test|原始错误/);
  p.gp.context(p.ctx);
  assert.equal(input.value,"");
  assert.equal(input.disabled,false);
  assert.match(p.totals,/失败 1/);
});

test("下一批开始才覆盖本批失败筛选，迟到事件和清零的失败按钮不再切页",async()=>{
  const p=await page(2);
  let old;
  p.api.run=r=>{old=r.taskId;return {rows:[{id:"a0",outcome:"failed",text:"旧错误"}]};};
  p.select("a0");p.click("batch-token");await tick();
  p.click("batch-failures");await tick();p.select("a0");
  let finish;
  p.api.run=()=>new Promise(resolve=>{finish=resolve;});
  p.click("batch-trial");await tick();
  assert.equal(p.node("#gp-scope").hidden,true);
  assert.match(p.totals,/试用检查\s*检查中\s*0\/1/);
  assert.doesNotMatch(p.records,/旧错误/);
  p.events.progress({payload:{id:"a0",taskId:old,stage:"done",result:{id:"a0",outcome:"failed",text:"迟到错误"}}});
  assert.match(p.totals,/失败 0/);
  finish({rows:[{id:"a0",outcome:"no"}]});await tick();
  const before=p.queries.length;
  p.click("batch-failures");await tick();
  assert.equal(p.queries.length,before);
  assert.match(p.totals,/无资格 1/);
  assert.doesNotMatch(p.records,/旧错误|迟到错误/);
});

test("隐私切换后批量明细、失败提示和刷新错误不外泄原文", async () => {
  const p = await page(2);
  const raw = "PRIVATE-DETAIL <detail>";
  p.select("a0"); p.select("a1");
  p.api.run = () => ({rows:[{id:"a0",outcome:"failed",text:raw},{id:"a1",outcome:"skip",text:raw}]});
  p.click("batch-token"); await tick(); p.click("batch-failures"); await tick();
  assert.match(p.card("a0"),/PRIVATE-DETAIL &lt;detail&gt;/);
  assert.doesNotMatch(p.report,/PRIVATE-DETAIL|example.test/);
  p.gp.context({...p.ctx,privacy:true});
  assert.doesNotMatch(p.report+p.records,/PRIVATE-DETAIL|example.test/);
  assert.match(p.totals,/失败 1/);
  p.api.list = () => Promise.reject(raw);
  await p.gp.refresh();
  assert.doesNotMatch(p.records+p.report,/PRIVATE-DETAIL/);
  assert.match(p.records,/读取失败|刷新失败/);
});

test("连续打字只绘制一次加载提示，按回车立即提交，输入法选字时不抢先搜索", async () => {
  const p = await page();
  const target = p.node(".gp-search input");
  target.type = "search";
  const type = value => {
    target.value = value;
    p.events.input({target,inputType:"insertText"});
  };
  const enter = (isComposing = false) => p.events.keydown({target,key:"Enter",isComposing});
  type("w");
  p.node("#gp-records").innerHTML = "loading";
  type("wo"); type("work");
  assert.equal(p.records,"loading");
  enter(true);
  assert.equal(p.queries.length,1);
  enter(); enter();
  assert.equal(p.queries.at(-1).query,"work");
  await new Promise(resolve => setTimeout(resolve,140));
  assert.equal(p.queries.length,2);
  assert.match(p.count,/匹配 40 /);
});

test("粘贴完整搜索词立即查询，取消先前的输入计时，连续粘贴只接续最新条件", async () => {
  const p = await page();
  const list = p.api.list;
  let finish;
  p.api.list = req => req.query === "work" ? new Promise(resolve => {
    finish = () => resolve(list(req));
  }) : list(req);
  const input = (value,inputType) => p.events.input({inputType,target:{type:"search",value}});
  input("w","insertText");
  input("work","insertFromPaste");
  assert.deepEqual(p.queries.map(q => q.query),["","work"]);
  input("u40","insertFromPaste");
  input("unique","insertFromPaste");
  assert.equal(p.queries.length,2);
  finish();
  await tick();
  assert.deepEqual(p.queries.map(q => q.query),["","work","unique"]);
  assert.match(p.count,/匹配 1 /);
  await new Promise(resolve => setTimeout(resolve,140));
  assert.equal(p.queries.length,3);
});

test("关闭页面或开启隐私模式时，迟到的粘贴搜索不能重建卡片或暴露邮箱", async () => {
  for (const action of ["close","privacy"]) {
    const p = await page();
    const list = p.api.list;
    let finish;
    p.api.list = req => !req.query ? list(req) : new Promise(resolve => {
      finish = () => resolve(list(req));
    });
    p.events.input({inputType:"insertFromPaste",target:{type:"search",value:"unique"}});
    assert.equal(typeof finish,"function");
    if (action === "close") p.gp.close();
    else p.gp.context({...p.ctx,privacy:true});
    await tick();
    const html = p.records;
    finish();
    await tick();
    assert.equal(p.records,html);
    assert.doesNotMatch(p.records,/example\.test|unique/);
  }
});

test("搜索只保留一个在途读取和最后一项，旧查询结束后不能覆盖新条件", async () => {
  const p = await page(41);
  assert.deepEqual(p.queries,[{action:"list",page:1,query:"",filter:null}]);
  assert.equal((p.records.match(/data-pick=/g)||[]).length,20);
  assert.match(p.records,/u40@example/);
  assert.doesNotMatch(p.records,/u0@example/);
  const list = p.api.list;
  let late;
  p.api.list = req => req.query==="work" ? new Promise(resolve=>{late=()=>resolve(list(req));}) : list(req);
  await p.search("work");
  await p.search("u40");
  await p.search("uni");
  await p.search("unique");
  assert.deepEqual(p.queries.map(q=>q.query),["","work"]);
  late(); await tick();
  assert.deepEqual(p.queries.map(q=>q.query),["","work","unique"]);
  assert.equal(p.queries.at(-1).query,"unique");
  assert.match(p.count,/匹配 1 .*共 41/);
  assert.match(p.records,/u0@example/);
  assert.doesNotMatch(p.records,/u40@example/);
  assert.match(p.count,/匹配 1 .*共 41/);
});

test("旧搜索在新防抖期间返回不会重放旧条件，过期失败也不会清空新结果",async()=>{
  const p=await page(21);
  const list = p.api.list;
  let reject;
  p.api.list = req => req.query==="work" ? new Promise((_,fail)=>{reject=fail;}) : list(req);
  await p.search("work");
  const last=p.search("unique");
  reject("旧搜索失败");
  await last;
  assert.deepEqual(p.queries.map(q=>q.query),["","work","unique"]);
  assert.match(p.count,/匹配 1 /);
  assert.doesNotMatch(p.records,/旧搜索失败/);
});

test("隐私打开时撤销待返回的搜索，清空输入并拒绝迟到的详情", async () => {
  const p=await page();
  const list=p.api.list;
  let late;
  p.api.list=req=>req.query ? new Promise(resolve=>{late=()=>resolve(list(req));}) : list(req);
  await p.search("u40@");
  p.gp.context({...p.ctx,privacy:true});
  await tick();
  assert.equal(p.node(".gp-search input").value,"");
  assert.equal(p.queries.at(-1).query,"");
  late(); await tick();
  assert.doesNotMatch(p.records,/example\.test|unique|work|LINK01/);
  assert.match(p.count,/共 41/);
  assert.doesNotMatch(p.count,/匹配/);
});

test("重复房卡快照不重绘，选字与快速输入只读最后一次", async () => {
  const p=await page();
  const grid=p.node("#gp-records");
  const previous=grid.innerHTML;
  grid.innerHTML="unchanged";
  p.gp.context({...p.ctx,cards:p.ctx.cards.map(a=>({...a}))});
  assert.equal(grid.innerHTML,"unchanged");
  grid.innerHTML=previous;
  const target={type:"search",value:"w"};
  p.events.compositionstart({target});
  p.events.input({target});
  assert.equal(p.queries.length,1);
  p.events.compositionend({target});
  await Promise.all([p.search("wo"),p.search("work")]);
  assert.equal(p.queries.length,2);
  assert.equal(p.queries.at(-1).query,"work");
  p.search("unique");
  p.gp.close();
  await new Promise(resolve=>setTimeout(resolve,180));
  assert.equal(p.queries.length,2);
  await p.open();
  assert.equal(p.queries.at(-1).query,"unique");
  assert.match(p.count,/匹配 1 /);
});

test("末页唯一命中项编辑后回到上一页，并立即清除已移出的勾选", async () => {
  const p=await page(41);
  p.rows[0].note="work";
  await p.search("work");
  p.click("next"); await tick(); p.click("next"); await tick();
  p.select("a0");
  p.api.save=({form})=>Object.assign(p.rows[0],{note:form.note});
  p.click("details","a0"); p.click("edit");
  p.node("#gp-email").value=p.rows[0].email;
  p.submit({email:p.rows[0].email,note:"other"});
  await tick();
  assert.match(p.pager,/2 \/ 2/);
  assert.equal((p.records.match(/data-pick=/g)||[]).length,20);
  assert.match(p.count,/匹配 40 .*共 41/);
  assert.doesNotMatch(p.count,/已选/);
});

test("跨页已有的邮箱不能预览为可关联，迟到的查重结果不污染新表单",async () => {
  const p=await page(41);
  p.click("add");
  const input=p.node("#gp-email");
  input.id="gp-email";
  input.value="u0@example.test";
  p.events.input({target:input});
  const wait=()=>new Promise(resolve=>setTimeout(resolve,200));
  await wait();
  assert.match(p.node("#gp-link").textContent,/已有同邮箱账号/);
  let finish;
  p.api.contains=()=>new Promise(resolve=>{finish=resolve;});
  input.value="new@example.test";
  p.events.input({target:input}); await wait();
  p.click("close"); p.click("add");
  input.value="other@example.test";
  finish(true); await tick();
  assert.doesNotMatch(p.node("#gp-link").textContent,/已有同邮箱/);
});

test("无账号、无匹配和读取失败分别显示，拒绝全量或页码异常的响应",async () => {
  const p=await page(0);
  assert.match(p.records,/还没有 GPT 账号/);
  const full=await page(41);
  await full.search("absent");
  assert.match(full.records,/没有匹配的账号/);
  full.api.list=()=>({accounts:full.rows,readOnly:false,page:1,pages:3,total:41,matched:41,damaged:0});
  await full.gp.refresh();
  assert.match(full.records,/分页数据异常/);
  assert.doesNotMatch(full.records,/example\.test/);
});
