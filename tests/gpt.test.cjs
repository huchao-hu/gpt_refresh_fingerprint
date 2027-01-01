const test = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { runInNewContext } = require("node:vm");

const source = name => readFileSync(join(__dirname, "..", "ui", name), "utf8");
const controller = () => Array.from(source("index.html").matchAll(/<script src="(gpt(?:-[\w-]+)?\.js)"/g),
  match => source(match[1])).join("\n");
const window = {};
for (const name of ["mail-model.js", "gpt-model.js", "gpt-view.js", "gpt-subscription-menu.js", "gpt-subscription-progress.js", "gpt-subscription-view.js"]) {
  runInNewContext(source(name), { window, URL });
}
const { GptModel: model, GptView: view } = window;
function account(changes = {}) {
  return {
    id: "a", email: "A@example.test", note: "工作账号", status: "pending",
    token: { value: null }, trial: { value: null }, hasMfa: true, hasPassword: true,
    ...changes,
  };
}
function state(changes = {}) {
  return { privacy: false, selected: new Set(), links: new Map(), ...changes };
}
function assertBadge(html, tier, name = tier) {
  const meta = html.match(/<div class="gp-meta">([\s\S]*?)<\/div>/)?.[1].trim();
  assert.ok(meta?.startsWith(`<span class="plan-badge" data-plan="${tier}">${name}</span>`),meta);
  assert.doesNotMatch(meta,/上次|data-plan-key|gp-state/);
}

test("四种账号状态均可单独复制已保存的资料，复制与查看、勾选权限分离", () => {
  for (const status of ["pending","available","retired","officialDisabled"]) {
    const a = account({status});
    const html = view.card(a,state());
    assert.match(html,/data-act="email"[^>]*aria-label="复制邮箱"/);
    assert.equal((html.match(/data-act="copy"/g) || []).length,2,status);
    for (const label of ["登录密码","2FA 密钥"]) assert.ok(html.includes('aria-label="复制'+label+'"'));
    const locked = ["retired","officialDisabled"].includes(status);
    assert.equal(html.includes('data-act="reveal"'),!locked);
    assert.equal(html.includes("data-pick="),!locked);
    assert.doesNotMatch(view.card(a,state({privacy:true})),/data-act="(?:reveal|copy|email)"/);
    const readOnly = view.card(a,state({readOnly:true}));
    assert.match(readOnly,/data-act="email"/);
    assert.doesNotMatch(readOnly,/data-act="(?:reveal|copy)"/);
    for (const [key,label] of [["hasMfa","2FA 密钥"],["hasPassword","登录密码"]]) {
      const missing = view.card({...a,[key]:false},state());
      assert.equal((missing.match(/data-act="copy"/g) || []).length,1);
      assert.ok(!missing.includes('aria-label="复制'+label+'"'));
      assert.match(missing,/未设置/);
      assert.equal(missing.includes("补填"),!locked);
    }
  }
  assert.doesNotMatch(view.card(account({damaged:true}),state()),/data-act="(?:copy|email|reveal)"/);
});

test("官方禁用保留具体原因和发生时间，复制不会开放查看或检查权限", () => {
  assert.equal(model.labels.officialDisabled,"官方禁用");
  assert.equal(model.labels.retired,"已停用");
  for (const [officialReason,reason] of [["account_deleted","官方已删除账号"],["account_deactivated","官方已禁用账号"]]) {
    const a = account({status:"officialDisabled",officialReason,officialAt:600,hasSession:true,renewable:true,plan:"PLUS",
      token:{value:true,checkedAt:60},trial:{value:false,checkedAt:120},loginError:"PRIVATE",loginAttemptedAt:900});
    assert.equal(model.selectable(a),false);
    for (const privacy of [false,true]) {
      const html = view.card(a,state({privacy}));
      assert.match(html,/class="gp-state officialDisabled"/);
      assert.equal(html.split(reason).length,2);
      assert.ok(html.indexOf(reason) > html.indexOf("无试用资格"));
      assert.ok(html.indexOf("登录失败") > html.indexOf(reason));
      for (const stamp of [60,120,600,900]) assert.ok(html.includes(view.time(stamp)));
      assertBadge(html,"PLUS");
      assert.doesNotMatch(html,/undefined|已手动停用|data-pick|data-act="(?:details|edit|reveal|retire)"/);
      if (privacy) assert.doesNotMatch(html,/PRIVATE|工作账号|A@example/);
      assert.match(html,/data-act="login"[^>]*>.*重新登录/);
      for (const kind of ["token","trial"]) {
        assert.equal(model.canCheck(a,kind),false);
        assert.ok(html.includes(`data-act="${kind}" disabled`));
      }
    }
  }
  const unknown=view.card(account({status:"officialDisabled",loginAt:720}),state());
  assert.match(unknown,/官方禁用/);
  assert.doesNotMatch(unknown,/官方已删除账号|已手动停用/);
  assert.ok(!unknown.includes(view.time(720)));
});

function resultCells(html) {
  const cells = [...html.matchAll(/<div class="gp-result[ "][^>]*>([\s\S]*?)<\/div>/g)].map(m=>m[1]);
  assert.equal(cells.length,2);
  return cells;
}

test("两栏在提示上方，只有未获新结论的一栏标上次，确认时间和失败时间不混用",()=>{
  const a=account({status:"available",hasSession:true,renewable:true,plan:"PLUS",
    token:{value:true,checkedAt:120},trial:{value:false,checkedAt:300}});
  for (const kind of ["token","trial"]) {
    const entry={...a[kind],error:"请求超时",attemptedAt:540};
    const html=view.card({...a,[kind]:entry},state());
    const [left,right]=resultCells(html);
    assert.match(left,/Token 有效/);
    assert.match(right,/无试用资格/);
    assert.equal(left.includes(">上次<"),kind==="token");
    assert.equal(right.includes(">上次<"),kind==="trial");
    assert.ok(left.includes(view.time(120)) && right.includes(view.time(300)));
    assert.ok(!(left+right).includes(view.time(540)));
    assert.ok(html.indexOf("请求超时")>html.indexOf("无试用资格"));
    assert.ok(html.indexOf(view.time(540))>html.indexOf("无试用资格"));
    assert.ok(html.indexOf("<footer>")>html.indexOf("请求超时"));
  }
  const empty=view.card(account({token:{value:null,attemptedAt:540,error:"请求超时"}}),state());
  const [token]=resultCells(empty);
  assert.match(token,/暂无记录/);
  assert.doesNotMatch(token,/上次|Token 失效/);
  assert.ok(!token.includes(view.time(540)));
});

test("试用受限与明确无资格分开，登录失败后确认过的栏独立恢复",()=>{
  const a=account({hasSession:true,status:"available",loginError:"登录超时",loginAttemptedAt:400,
    token:{value:true,checkedAt:300},trial:{value:false,checkedAt:100}});
  assert.ok(resultCells(view.card(a,state())).every(s=>s.includes(">上次<")));
  a.token.checkedAt=500;
  for (const value of [false,true]) {
    a.trial={value,checkedAt:100,error:"原文",attemptedAt:520,restricted:true};
    const html=view.card(a,state());
    const [token,trial]=resultCells(html);
    assert.doesNotMatch(token,/上次/);
    assert.match(trial,/>上次</);
    assert.ok(trial.includes(value?"有试用资格":"无试用资格"));
    assert.equal(html.split("试用查询受限").length,2);
    assert.doesNotMatch(html,/原文|已手动停用/);
  }
  a.trial={value:false,checkedAt:640};
  assert.ok(resultCells(view.card(a,state())).every(s=>!s.includes(">上次<")));
  a.status="retired";
  a.token={value:false,checkedAt:720};
  const [token,trial]=resultCells(view.card(a,state()));
  assert.match(token,/Token 失效/);
  assert.doesNotMatch(token,/上次/);
  assert.match(trial,/>上次</);
});

test("没有可信时间的登录错误不能把已确认的 Token 和试用标为上次",()=>{
  for (const loginAttemptedAt of [undefined,0,-1,Number.MAX_SAFE_INTEGER]) {
    const a=account({status:"available",hasSession:true,loginError:"无法确认",loginAttemptedAt,
      token:{value:true,checkedAt:240,attemptedAt:240},trial:{value:false,checkedAt:300,attemptedAt:300}});
    const html=view.card(a,state());
    assert.ok(resultCells(html).every(cell=>!cell.includes(">上次<")));
    assert.doesNotMatch(html,/无法确认/);
    a.status="officialDisabled";
    assert.ok(resultCells(view.card(a,state())).every(cell=>cell.includes(">上次<")));
  }
});

test("前置校验未完成时两栏回看，独立校验成功只恢复 Token 栏",()=>{
  const a=account({status:"available",hasSession:true,
    token:{value:true,checkedAt:180},trial:{value:false,checkedAt:120,attemptedAt:360,error:"超时",precheckFailed:true}});
  const html=view.card(a,state());
  assert.ok(resultCells(html).every(cell=>cell.includes(">上次<")));
  assert.equal(html.split("超时").length,2);
  assert.match(html,/试用前 Token 校验失败/);
  a.token.checkedAt=480;
  const [left,right]=resultCells(view.card(a,state()));
  assert.doesNotMatch(left,/上次/);
  assert.match(right,/>上次</);
  const retry=account({status:"officialDisabled",officialAt:360,officialReason:"account_deleted",
    loginAttemptedAt:360,loginError:"登录中断"});
  assert.match(view.card(retry,state()),/登录中断/);
});

test("重新登录只确认了 Token，试用保留上次，无法核实时间时不伪造历史",()=>{
  const a=account({status:"available",hasSession:true,loginAt:500,token:{value:true,checkedAt:500},
    trial:{value:false,checkedAt:100}});
  const [left,right]=resultCells(view.card(a,state()));
  assert.doesNotMatch(left,/上次/);
  assert.match(right,/>上次<.*无试用资格/);
  a.trial.checkedAt=600;
  assert.doesNotMatch(resultCells(view.card(a,state()))[1],/上次/);
  a.token={value:true,checkedAt:Number.MAX_SAFE_INTEGER,error:"超时"};
  const absent=resultCells(view.card(a,state()))[0];
  assert.match(absent,/暂无记录/);
  assert.doesNotMatch(absent,/上次|Token 有效/);
});

test("官方跳过归入已跳过，新确认的官方限制不计入失败，更正同步原因和时间",()=>{
  const rows=[
    {id:"a",outcome:"skip",reason:"officialDisabled"},
    {id:"b",outcome:"failed",reason:"officialDisabled",officialAt:100,officialReason:"account_deleted"},
    {id:"c",outcome:"failed",reason:"officialUnsaved",officialAt:200,officialReason:"account_deactivated"},
  ];
  const report=model.reportData(rows);
  assert.equal(report.skipped.officialDisabled,1);
  assert.equal(report.counts.official,2);
  assert.equal(report.counts.skip,1);
  assert.equal(report.counts.failed,0);
  assert.equal(report.failures.length,0);
  assert.match(view.rowText("token",rows[0],true),/官方禁用.*跳过/);
  assert.match(view.rowText("trial",rows[1],true),/官方已删除账号/);
  assert.match(view.rowText("login",rows[2],true),/官方已禁用账号.*未保存/);
  const next={...rows[1],officialAt:500,officialReason:"account_deactivated"};
  model.finishReport(report,[rows[0],next,rows[2]]);
  assert.equal(report.byId.get("b"),next);
});

test("本批七条试用各计一次，需登录属于跳过，授权失效和官方限制独立",()=>{
  const r={kind:"trial",batch:true,total:7,...model.reportData()};
  const rows=[
    {id:"a",outcome:"failed",reason:"trialRestricted",recordedAt:100},
    {id:"b",outcome:"failed",text:"请求超时",recordedAt:110},
    {id:"c",outcome:"failed",reason:"invalidSession"},
    {id:"d",outcome:"failed",reason:"officialUnsaved"},
    {id:"e",outcome:"no"},
    {id:"f",outcome:"skip",reason:"retired"},
    {id:"g",outcome:"skip"},
  ];
  for (const row of rows) { model.addResult(r,row); model.addResult(r,row); }
  assert.deepEqual({...r.counts},{yes:0,no:1,invalid:1,official:1,skip:2,failed:2});
  assert.equal(r.skipped.login,1);
  assert.equal(model.reportState(r).pending,0);
  assert.deepEqual([...r.failures],["a","b"]);
  model.finishReport(r,[rows[1],{...rows[0],recordedAt:222},...rows.slice(2)]);
  assert.deepEqual([...r.failures],["b","a"]);
  assert.equal(r.history.get("a").recordedAt,222);
  assert.equal(r.counts.failed,2);
  assert.equal(r.skipped.login,1);
});

test("两种报告中授权失效均区分于普通失败，未保存的状态也不重复计数",()=>{
  for(const kind of ["trial","token"]){
    const r={kind,batch:true,total:5,...model.reportData()};
    model.finishReport(r,[
      {id:1,outcome:kind==="trial"?"failed":"no",reason:"invalidSession"},
      {id:2,outcome:"failed",reason:"invalidSessionUnsaved"},
      {id:3,outcome:"skip",reason:"officialDisabled"},
      {id:4,outcome:"skip",reason:"isolated"},
      {id:5,outcome:"failed",text:"未能读取结果"}
    ]);
    assert.equal(r.counts.invalid,2);
    assert.equal(r.counts.failed,1);
    assert.equal(r.counts.skip,2);
    assert.equal(r.skipped.login,0);
    assert.deepEqual([...r.failures],[5]);
    assert.equal(model.reportState(r).pending,0);
  }
});

test("关联只接受双方唯一的完整邮箱，不依赖当前分页", () => {
  const user = account();
  const cards = [{ email:" a@EXAMPLE.test ", accountKey: "A" }];
  assert.equal(model.associations(cards,[user]).get("a@example.test"), "A");
  assert.equal(model.associations(cards,[user,user]).get("a@example.test"), null);
  assert.equal(model.associations(cards.concat(cards),[user]).get("a@example.test"), null);
  assert.equal(model.associations([{email:"a***@example.test",accountKey:"a"}],[user]).size, 0);
  assert.equal(view.linked(state({links:null}),user.email),"暂时无法确认");
  assert.equal(view.linked(state({links:model.associations(cards,[user]),privacy:true}),user.email),"已隐藏");
});

test("本地报告分页和去重计数相互独立", () => {
  const report=model.reportData();
  for(let i=0;i<41;i++){
    const row={id:String(i),outcome:i%2?"no":"yes",planSource:"token"};
    model.addResult(report,row);
    model.addResult(report,row);
  }
  assert.equal(report.rows.length,41);
  assert.equal(report.counts.yes,21);
  assert.equal(report.counts.no,20);
  assert.equal(model.reportPage(report.rows,3,20).rows[0].id,"40");
  assert.equal(model.reportPage(report.rows,4,20).current,3);
  assert.equal(model.reportPage([],4,20).current,1);
});

function progressReport(kind,ids) {
  return {batch:true,kind,ids,total:ids.length,...model.reportData([],ids)};
}

test("批量报告 · 等待中的编号不当作结果，完成后不保留原始事件或未送达的编号",()=>{
  const data=progressReport("token",["a","b","c"]);
  const entry=id=>model.reportEntry(id,{batchReport:data});
  assert.equal(model.awaitingResult(data,"a"),true);
  assert.equal(entry("a"),undefined);
  assert.equal(entry("c"),undefined);
  const event=Object.freeze({id:"b",outcome:"yes",text:"正常",planSource:"token",renewed:true});
  assert.ok(model.addProgress(data,event));
  assert.equal(model.awaitingResult(data,"b"),false);
  assert.notEqual(entry("b"),event);
  assert.deepEqual({...entry("b")},event);
  assert.equal(data.plans.renewed,1);
  assert.equal(data.plans.token,1);
  assert.ok(model.addProgress(data,{id:"a",outcome:"failed",text:"本地错误"}));
  assert.equal(entry("a"),data.history.get("a"));
  assert.equal(model.awaitingResult(data,"a"),false);
  assert.equal(model.addProgress(data,{id:"a",outcome:"yes"}),false);
  model.compactReport(data,[{id:"a"},{id:"b"},{id:"c"}]);
  assert.equal(entry("c"),undefined);
  assert.equal(data.byId.size,1);
  assert.equal(model.reportState(data).pending,1);
});

test("批量报告 · 进度只接受预期内且未出现的编号，顺序一致无需位置记录",()=>{
  const data=progressReport("trial",["a","b"]);
  assert.equal(model.addProgress(data,{id:"c",outcome:"failed"}),false);
  assert.equal(model.addProgress(data,{id:"a",outcome:"yes"}),true);
  assert.equal(model.addProgress(data,{id:"a",outcome:"failed"}),false);
  assert.equal(model.addProgress(data,{id:"b",outcome:"no"}),true);
  assert.equal(model.reportState(data).pending,0);
  assert.equal(data.counts.failed,0);
  assert.equal(data.rows.length,2);
  assert.ok(!data.positions);
});

test("批量报告 · 仅顺序不同复用原统计与分页，真实更正和重复编号仍核对",()=>{
  const rows=Array.from({length:41},(_,i)=>({id:"r"+i,outcome:"failed",text:"原始"+i,recordedAt:i+1}));
  const data=progressReport("trial",rows.map(r=>r.id).reverse());
  rows.forEach(r=>model.addProgress(data,r));
  const {history,counts,failures}=data;
  const reply=rows.map(r=>({...r})).reverse();
  assert.equal(model.finishReport(data,reply),41);
  assert.equal(data.history,history);
  assert.equal(data.counts,counts);
  assert.equal(data.failures,failures);
  assert.deepEqual([...model.reportPage(data.failures,2,20).rows],rows.slice(20,40).map(r=>r.id));
  reply[0].recordedAt=99;
  assert.equal(model.finishReport(data,reply),0);
  assert.equal(data.history.get("r40").recordedAt,99);
  const duplicate=reply.map(r=>({...r}));
  duplicate[0]={...duplicate[1]};
  model.finishReport(data,duplicate);
  assert.equal(data.counts.failed,40);
  assert.equal(data.history.has("r40"),false);
});

test("批量报告 · 乱序进度缺少中间一项时只追加缺项，中途关闭释放位置记录",()=>{
  const rows=["a","b","c"].map(id=>({id,outcome:"failed",text:"本地错误"}));
  const data=progressReport("token",["a","b","c"]);
  model.addProgress(data,rows[2]);
  model.addProgress(data,rows[0]);
  assert.equal(model.finishReport(data,rows),2);
  assert.deepEqual([...data.failures],["c","a","b"]);
  assert.equal(data.counts.failed,3);
  model.compactReport(data);
  assert.ok(!data.positions);
});

test("批量报告 · 统计栏复用节点，同进度的统计修正也更新且不重复写数字",()=>{
  const w={GptModel:model,GptView:view};
  runInNewContext(source("gpt-report.js"),{window:w});
  const report={kind:"trial",taskId:1,batch:true,total:10,processed:1,...model.reportData()};
  report.counts.yes=1;
  const s=state({report,batchReport:report,busy:true});
  let lookups=0,writes=0;
  const vals=["yes","no","failed","pending","login"].map(stat=>({
    dataset:{stat},text:stat==="yes"?"1":stat==="pending"?"9":"0",
    get textContent(){return this.text;},set textContent(v){this.text=v;writes++;}
  }));
  const nodes={"progress":{},"[data-progress]":{},"[data-included]":{},".gp-remaining":{},
    "[data-act=batch-failures]":{disabled:true,setAttribute(){}}};
  const root={querySelector(k){lookups++;return nodes[k];},querySelectorAll:()=>vals};
  const box={set innerHTML(v){this.firstElementChild=root;}};
  const draw=()=>w.GptBatchView.draw(box,s);
  draw();
  const once=lookups;
  report.counts.no++;report.processed++;draw();
  assert.equal(writes,2);
  report.counts.no--;report.counts.failed++;draw();draw();
  assert.equal(vals[1].text,"0");
  assert.equal(vals[2].text,"1");
  assert.equal(nodes["[data-act=batch-failures]"].disabled,false);
  assert.equal(writes,4);
  assert.equal(lookups,once);
});

test("批量报告 · 仅保存已确认的本批失败变动，普通账号不累积历史标记",()=>{
  const data={scope:true,kind:"trial",...model.reportData(),historyEdits:new Map()};
  data.counts.failed=1;
  for(let i=0;i<1000;i++)model.supersedeResult(data,"other-"+i,{recoveredAt:1});
  assert.equal(data.historyEdits.size,0);
  data.history.set("known",{outcome:"failed",recordedAt:2});
  model.supersedeResult(data,"known",{recoveredAt:3});
  assert.equal(data.historyEdits.get("known").recoveredAt,3);
});

test("批量报告 · 没有原因码的错误只留必要字段，重复错误各自保留时间",()=>{
  const data={batch:true,kind:"trial",...model.reportData()};
  ["错误甲","错误甲","错误乙"].forEach((text,i)=>model.addResult(data,
    {id:String(i),outcome:"failed",text,recordedAt:123+i,note:"不应保留"}));
  model.compactReport(data);
  assert.deepEqual({...data.history.get("1")},{id:"1",outcome:"failed",text:"错误甲",recordedAt:124});
  assert.equal(data.history.get("0").recordedAt,123);
  assert.equal(data.history.get("2").text,"错误乙");
});

test("最终报告复用一致的进度，补齐漏报，并以最终的顺序、文案和统计为准", () => {
  const first = {id:"a",outcome:"yes",text:"确认",planSource:"token",renewed:true};
  const second = {id:"b",outcome:"cancelled",text:"已停止"};
  const data = model.reportData([first]);
  const {rows,byId} = data;
  assert.equal(model.finishReport(data,[{...first},second]),1);
  assert.equal(data.rows,rows);
  assert.equal(data.byId,byId);
  assert.equal(data.rows[0],first);
  assert.equal(data.counts.yes,1);
  assert.equal(data.counts.cancelled,1);
  assert.equal(data.plans.renewed,1);
  assert.equal(model.finishReport(data,[{...first},second]),2);
  assert.equal(model.finishReport(data,[{...first,text:"最终确认"},second]),0);
  assert.equal(data.byId.get("a").text,"最终确认");
  model.finishReport(data,[{id:"b",outcome:"no"},{id:"b",outcome:"yes"}]);
  assert.equal(data.rows.length,1);
  assert.equal(data.byId.has("a"),false);
  assert.equal(data.counts.no,1);
  assert.equal(data.counts.yes,0);
  assert.equal(data.counts.cancelled,undefined);
  assert.equal(data.plans.renewed,0);
});

test("隐私模式不展示邮箱备注、房卡键和敏感操作，普通视图转义用户内容", () => {
  const a = account({note:"<img src=bad>"});
  const links = new Map([["a@example.test","card-private"]]);
  const visible = view.card(a,state({links}));
  assert.match(visible,/&lt;img src=bad&gt;/);
  assert.doesNotMatch(visible,/<img/);
  assert.match(visible,/data-act="reveal"/);
  assert.match(visible,/card-private/);
  for (const render of [view.card,view.details]) {
    assert.doesNotMatch(render(a,state({privacy:true,links})),/example\.test|src=bad|card-private|data-act="(?:reveal|copy|edit|email)"/);
  }
  assert.doesNotMatch(view.card(a,state({readOnly:true})),/data-act="(?:reveal|copy|edit)"/);
});

test("接口失败时保留上次成功记录", () => {
  const a = account({ hasSession:true, token:{checkedAt:100,value:true,error:"超时"},trial:{checkedAt:101,value:false,error:"失败"},
    plan:"PLUS",planAt:99,planError:"本次未获取套餐" });
  const html = view.card(a,state());
  assert.match(html,/Token 检查失败/);
  assert.match(html,/上次 Token 有效/);
  assert.match(html,/上次 无试用资格/);
  assertBadge(html,"PLUS");
  assert.match(html,/本次未获取套餐/);
  assert.match(html,/待检查/);
  assert.doesNotMatch(html,/FREE/);
});

test("卡片只提示最新取消，详情分项保留取消和上次确认结果", () => {
  const error = "操作已取消";
  const a = account({loginError:error,loginCancelled:true,loginAttemptedAt:600,
    token:{checkedAt:100,attemptedAt:240,value:true,error,cancelled:true},
    trial:{checkedAt:101,attemptedAt:360,value:false,error,cancelled:true}});
  for (const render of [view.card,view.details]) {
    const html = render(a,state());
    assert.match(html,/登录已取消/);
    assert.match(html,/上次 Token 有效/);
    assert.match(html,/上次 无试用资格/);
    assert.doesNotMatch(html,/失败/);
  }
  assert.match(view.details(a,state()),/Token 检查已取消/);
  assert.match(view.details(a,state()),/试用查询已取消/);
  assert.doesNotMatch(view.card(a,state()),/Token 检查已取消|试用查询已取消/);
  assert.match(view.card(a,state()),/data-tone="info"/);
  assert.ok(view.card(a,state()).includes(view.time(600)));
});

test("不得从登录、套餐、成功历史或前端任务进度推算可用", () => {
  const a=account({hasSession:true,plan:"PLUS",token:{checkedAt:1,value:true}});
  for (const stage of ["login","token","trial","done"]) {
    const html = view.card(a,state({stage,stageId:a.id}));
    assert.match(html,/待检查/);
    assert.doesNotMatch(html,/>可用</);
  }
  assert.equal(model.canCheck(account(),"token"),false);
  assert.equal(model.canCheck(a,"token"),true);
  assert.equal(model.canCheck(a,"trial"),false);
  assert.equal(model.latest({...a,expiresAt:1},"token","").text,"Token 已到期");
  assert.equal(model.canCheck({...a,expiresAt:Date.now()/1000+3600},"trial"),true);
  assert.equal(model.canCheck({...a,token:{value:false},expiresAt:Date.now()/1000+3600},"trial"),false);
});

test("代理格式和批量结果独立分类", () => {
  for (const valid of ["","http://localhost:7890","https://name:pw@127.0.0.1:8443"]) assert.ok(model.validProxy(valid));
  for (const bad of ["file:///tmp/a","http://host/path","http://host:0","http://hi?test=1","invalid"]) assert.equal(model.validProxy(bad),false);
  const totals = model.reportData(["yes","no","skip","failed","yes"].map((outcome,id)=>({id,outcome}))).counts;
  assert.deepEqual({...totals},{yes:2,no:1,invalid:0,official:0,skip:1,failed:1});
});

test("登录和试用仅展示后台接口入口", () => {
  const app=controller();
  assert.doesNotMatch(app,/请在浏览器中完成授权|核对窗口|gp-usage/);
  assert.doesNotMatch(view.details(account(),state()),/用系统浏览器打开 ChatGPT/);
  assert.equal(model.validProxy("https://user:pw@proxy.example.org"),true);
});

test("后台接口失败时保留确认过的套餐与日期", () => {
  const a=account({ plan:"PLUS",planSource:"token",planAt:100,planError:"未收到套餐" });
  const html=view.card(a,state());
  assertBadge(html,"PLUS");
  assert.doesNotMatch(html,/Cockpit|在线用量/);
  const detail=view.details(a,state());
  assert.match(detail,/后台登录会话/);
  assert.match(detail,/Plus 一个月试用/);
  assert.ok(detail.includes(view.time(100)));
  assert.match(view.card(account({plan:"",planError:"未收到套餐",planHint:"PRO"}),state()),/未获取/);
  assert.doesNotMatch(view.card(account({plan:"",planError:"未收到套餐",planHint:"<script>"}),state()),/<script>/);
});

test("Token 检查只使用后台会话，不调用在线用量组件", () => {
  const app=controller();
  assert.doesNotMatch(app,/gp-web-plan|webPlan|在线用量|下载用量组件/);
  const a=account({hasSession:true, expiresAt:1, renewable:true, token:{value:true,checkedAt:100},
    planSource:"token",plan:"PLUS",planAt:100,refreshedAt:80});
  assert.doesNotMatch(view.card(a,state()),/本机|Cockpit/);
  assert.match(view.details(a,state()),/后台登录会话/);
  assert.doesNotMatch(app,/Cockpit|planHint/);
  assert.equal(model.canCheck(a,"trial"),true);
  assert.equal(model.canCheck({...a,token:{value:false}},"trial"),false);
  assert.match(view.details(a,state()),/最近续期/);
  assert.match(model.latest(a,"token","").text,/续期/);
  assert.equal(model.latest({...a,hasSession:false},"token","").text,"待登录");
  assert.equal(model.canCheck(a,"token"),true);
  assert.equal(model.canCheck(a,"trial"),true);
});

test("勾选和报告复用相同的最小摘要，不能保留备注、密文和错误详情", () => {
  const original = account({hasSession:true,renewable:false,token:{value:true,error:"详情"},
    note:"备注",password:"示例",mfa:"示例"});
  const small = model.picked(original);
  assert.equal(model.canCheck(small,"token"),true);
  assert.equal(small.email,original.email);
  assert.equal(small.token.value,true);
  assert.equal(small.token.error,undefined);
  for (const key of ["note","password","mfa","trial"]) assert.equal(key in small,false);
});

test("报告完成只保留本批失败历史和可见页状态，释放逐条结果和已选编号", () => {
  const ids = ["a","b","c","d","e"];
  const report = {kind:"trial",ids,batch:true,total:5,...model.reportData([
    {id:"a",outcome:"yes"}, {id:"b",outcome:"failed",reason:"trialRestricted",text:"本次受限",recordedAt:300,
      email:"redacted@example.test",note:"私有备注",extra:"不应保留"},
    {id:"c",outcome:"failed",reason:"invalidSessionUnsaved"}, {id:"d",outcome:"yes"}
  ],ids)};
  model.compactReport(report,[{id:"b"},{id:"c"},{id:"d"}]);
  assert.equal(model.awaitingResult(report,"e"),false);
  assert.equal(report.ids.length,0);
  assert.equal(report.rows.length,0);
  assert.equal(report.history.size,1);
  assert.deepEqual({...report.history.get("b")},{id:"b",outcome:"failed",reason:"trialRestricted",text:"本次受限",recordedAt:300});
  assert.equal(report.byId.size,2);
  assert.deepEqual({...report.byId.get("d")},{outcome:"yes"});
  assert.equal(model.reportEntry("a",{batchReport:report}),undefined);
  assert.equal(model.reportEntry("c",{batchReport:report}).reason,"invalidSessionUnsaved");
  assert.equal(model.reportState(report).processed,4);
  assert.equal(model.reportState(report).pending,1);
  assert.deepEqual([...report.failures],["b"]);
  model.supersedeResult(report,"c");
  assert.equal(model.reportEntry("c",{batchReport:report}),undefined);
});

test("报告全部失败时原地压缩，单项后续结果不改原批次计数、排序和时间", () => {
  const ids = ["b","a"];
  const report = {ids,kind:"token",batch:true,total:2,
    ...model.reportData(ids.map(id=>({id,outcome:"failed",recordedAt:123,text:"超时"})))};
  const index = report.history, first = index.get("b");
  assert.equal(report.rows[0],first);
  model.compactReport(report);
  assert.equal(report.history,index);
  assert.equal(index.get("b"),first);
  assert.equal(report.rows.length,0);
  const entry=model.supersedeResult(report,"a");
  assert.equal(model.reportEntry("a",{batchReport:report}),undefined);
  assert.equal(entry.recordedAt,123);
  assert.equal(report.history.get("a").text,"超时");
  assert.equal(report.counts.failed,2);
  assert.deepEqual([...report.failures],["b","a"]);
  assert.equal(model.reportState(report).pending,0);
});

test("批量进度只统计会话套餐与缺失结果", () => {
  const rows=[{outcome:"yes",planSource:"token",renewed:true},{outcome:"yes",planSource:"token"},
    {outcome:"yes",planSource:"missing"},{outcome:"failed"},{outcome:"no"},{outcome:"skip"}];
  assert.equal(model.planSummary(model.reportData(rows.map((row,id)=>({...row,id})))),"已续期 1　登录会话返回套餐 2　套餐未获取 1");
  assert.equal(model.planSummary(model.reportData([{id:1,outcome:"no"}])),"");
});

test("卡片套餐始终只显示名称，详情另列确认时间", () => {
  const row=account({token:{value:false,checkedAt:1,attemptedAt:101},
    trial:{value:true,checkedAt:4000,attemptedAt:4000},plan:"PLUS",planAt:42});
  for (const render of [view.card,view.details]) {
    const html=render(row,state());
    assert.match(html,/Token 失效/);
    assert.doesNotMatch(html,/上次 PLUS/);
    assert.ok(html.includes(view.time(1)) && html.includes(view.time(4000)));
    assert.ok(!html.includes(view.time(101)));
  }
  assertBadge(view.card(row,state()),"PLUS");
  assert.ok(view.details(row,state()).includes("PLUS · "+view.time(42)));
  assertBadge(view.card(account(),state()),"","待获取");
  assertBadge(view.card(account({planError:"未能读取"}),state()),"","未获取");
});

test("停用时可以单项复制和重新登录，授权与手动停用提示分开", () => {
  const a=account({status:"retired",hasSession:true,renewable:true,
    token:{value:true,checkedAt:123},trial:{value:false,checkedAt:456}});
  for (const plan of ["FREE","PLUS","PRO 100","ENTERPRISE"]) {
    const html=view.card({...a,plan},state());
    assertBadge(html,plan);
    assert.match(html,/已手动停用/);
    assert.match(html,/上次 Token 有效/);
    assert.match(html,/上次 无试用资格/);
    assert.match(html,/工作账号/);
    assert.doesNotMatch(html,/data-pick|data-act="(?:details|edit|reveal|retire)"/);
    assert.deepEqual([...html.matchAll(/<button[^>]*data-act="(\w+)"[^>]*>/g)].filter(([tag])=>!tag.includes("disabled")).map(m=>m[1]),["email","copy","copy","login"]);
    for (const kind of ["token","trial"]) {
      assert.equal(model.canCheck(a,kind),false);
      assert.ok(html.includes(`data-act="${kind}" disabled`));
    }
  }
  const expired=view.card({...a,token:{value:false,checkedAt:789}},state());
  assert.match(expired,/授权异常/);
  assert.match(expired,/Token 已失效，请重新登录/);
  assert.doesNotMatch(expired,/已手动停用/);
});

test("仅试用查询受限时两项检查均可用，保留上次结论而不误报无资格", () => {
  const a=account({status:"available",hasSession:true,renewable:true,plan:"PLUS",
    token:{value:true,checkedAt:300},trial:{error:"PRIVATE",restricted:true,attemptedAt:301,checkedAt:99,value:true}});
  const report={kind:"trial",batch:false,ids:[a.id],rows:[{id:a.id,outcome:"failed",reason:"trialRestricted",text:"PRIVATE"}]};
  for (const current of [report,null]) {
    const html=view.card(a,state({report:current,privacy:true}));
    assertBadge(html,"PLUS");
    assert.match(html,/试用查询受限/);
    assert.ok(html.includes("上次 有试用资格 · "+view.time(99)));
    assert.doesNotMatch(html,/无试用资格|PRIVATE|已停用|data-act="(?:token|trial)" disabled/);
  }
});

test("隔离行逐项保留可核实资料，损坏与未填写分开，绝不提供操作或房卡关系", () => {
  const a=account({damaged:true,method:"邮箱注册",sms:"",payment:null,plan:"PRO 100",planAt:17000,
    note:"私密备注<script>",loginAt:22000,refreshedAt:31000,expiresAt:41000,
    token:{value:true,checkedAt:46000},trial:{value:false,checkedAt:50000}});
  const html=view.card(a,state({links:new Map([["a@example.test","my-card"]])}));
  for (const label of [a.email,"私密备注&lt;script&gt;",a.method,"未设置","无法读取",a.plan,"Token 有效","无试用资格",
    ...[17000,22000,31000,41000,46000,50000].map(view.time)]) assert.ok(html.includes(label),label);
  assert.doesNotMatch(html,/data-id|data-pick|data-act|my-card|2FA|密码|<script>/);
  assert.match(view.card({...a,email:null},state()),/GPT 账号/);
  assert.doesNotMatch(view.card(a,state({privacy:true})),/私密备注|example\.test|邮箱注册|my-card/);
});

test("较晚的 Token 超时不能被历史试用受限提示遮住，隐私模式不泄露详情", () => {
  const a=account({status:"available",hasSession:true,method:"PRIVATE",sms:"PRIVATE",
    token:{value:true,checkedAt:100,attemptedAt:300,error:"校验超时"},
    trial:{value:true,checkedAt:80,attemptedAt:200,error:"试用查询受限",restricted:true}});
  const html=view.card(a,state());
  assert.match(html,/校验超时/);
  assert.match(resultCells(html)[1],/>上次<.*有试用资格/);
  assert.match(view.details(a,state()),/上次 试用查询受限/);
  assert.doesNotMatch(html,/本次未能确认试用资格|试用查询受限/);
  assert.doesNotMatch(view.details(a,state({privacy:true})),/PRIVATE|校验超时/);
});

test("隐私模式下隐藏隔离行账号与常规账号的敏感字段存在性", () => {
  const broken=account({damaged:true});
  const html=view.card(broken,state({privacy:true}));
  assert.match(html,/资料异常/);
  assert.doesNotMatch(html,/data-pick|data-act|example\.test/);
  const s=state({privacy:true});
  assert.equal(view.card(account(),s),view.card(account({hasPassword:false,hasMfa:false}),s));
});

test("新库只根据结构化标记区分取消与失败", () => {
  const a = account({ hasSession:true, token:{error:"操作已取消",cancelled:false} });
  assert.match(model.latest(a,"token","").text,/失败/);
});

test("单条记录时间超出可显示范围时，其余卡片和详情仍可渲染", () => {
  const stamp = Number.MAX_SAFE_INTEGER;
  const row = account({loginAt:stamp,token:{value:true,attemptedAt:stamp,checkedAt:stamp}});
  assert.equal(view.time(stamp),"—");
  assert.equal(view.time(-1),"—");
  const html = [row,account({email:"ok@example.test"})].map(a => view.card(a,state())).join("");
  assert.match(html,/ok@example\.test/);
  assert.doesNotMatch(view.details(row,state()),/Invalid Date|NaN/);
});

test("登录过程中按钮始终指向登录操作，单账号进度显示实际阶段", () => {
  const a = account({hasSession:true,renewable:true});
  const report = {kind:"login",batch:false,ids:[a.id],rows:[]};
  for (const [stage,hint] of [["mfa",/2FA/],["token",/校验 Token/]]) {
    const html = view.card(a,state({stage,stageId:a.id,busy:true,report}));
    const feedback = html.split('role="status"')[1];
    assert.ok(feedback);
    assert.match(feedback,hint);
    assert.match(html,/data-act="login"[^>]*aria-busy="true"/);
    assert.doesNotMatch(html,/data-act="token"[^>]*aria-busy="true"/);
  }
});

test("单账号提示不重复持久化的失败原因，仍显示历史结果和时间", () => {
  const a = account({hasSession:true,token:{value:true,checkedAt:123,error:"检查超时"}});
  const report = {kind:"token",batch:false,ids:[a.id],rows:[{id:a.id,outcome:"failed",text:"检查超时"}]};
  const html = view.card(a,state({report}));
  assert.equal(html.split("检查超时").length,2);
  assert.equal(html.split("Token 检查失败").length,2);
  assert.ok(html.includes("上次 Token 有效 · "+view.time(123)));
  report.rows[0].text = "私人内容 <test>";
  assert.doesNotMatch(view.card(a,state({report,privacy:true})),/私人内容/);
});

test("检查时区分新进度与上次记录，结束后套餐缺失的原因只显示一次", () => {
  const a = account({hasSession:true,plan:"PLUS",planAt:100,token:{value:true,checkedAt:123,attemptedAt:125}});
  const report = {kind:"token",batch:false,ids:[a.id],rows:[]};
  const html = view.card(a,state({report,busy:true,stageId:a.id,stage:"token"}));
  assert.match(html,/上次 Token 有效/);
  assert.match(html,/正在校验 Token/);
  a.planError = "本次未获取套餐";
  report.rows.push({id:a.id,outcome:"yes",planSource:"missing",text:"Token 有效 · 本次未获取套餐"});
  const done = view.card(a,state({report}));
  assertBadge(done,"PLUS");
  assert.equal(done.split(a.planError).length,2);
  assert.ok(done.includes(view.time(100)));
});

test("只有时间、没有明确结论的历史记录不能显示为失效或无资格", () => {
  for (const error of ["", "超时"]) {
    const record = {value:null,checkedAt:100,attemptedAt:120,error};
    const row = account({hasSession:true,token:record,trial:record});
    for (const render of [view.card,view.details]) {
      const html = render(row,state());
      assert.doesNotMatch(html,/Token 失效|无试用资格/);
      assert.match(html,/未确认/);
      assert.match(html,/暂无记录/);
      assert.doesNotMatch(html,/>上次</);
    }
  }
});

test("隐私模式按结果代码生成展示内容，不回显任意来源的错误和报告文本", () => {
  const raw = "PRIVATE-DETAIL <x>";
  const a = account({hasSession:true,planError:raw,loginError:raw,
    token:{checkedAt:101,attemptedAt:201,value:true,error:raw},
    trial:{checkedAt:102,attemptedAt:202,value:false,error:raw}});
  for (const outcome of ["failed","yes","no","skip","cancelled"]) {
    const report = {kind:"trial",batch:false,ids:[a.id],rows:[{id:a.id,outcome,text:raw}]};
    for (const render of [view.card,view.details]) {
      const html = render(a,state({report,privacy:true}));
      assert.doesNotMatch(html,/PRIVATE-DETAIL/);
      assert.match(html,/上次 Token 有效/);
      assert.match(html,/上次 无试用资格/);
    }
  }
  assert.doesNotMatch(view.card({...a,damaged:true,issue:raw},state({privacy:true})),/PRIVATE-DETAIL/);
  assert.match(view.card(a,state()),/PRIVATE-DETAIL &lt;x&gt;/);
});

test("试用成功和较早的 Token 异常分开标明本次和上次，保留两次时间", () => {
  const a = account({hasSession:true,token:{checkedAt:120,attemptedAt:240,value:true,error:"旧错误"},
    trial:{checkedAt:4000,attemptedAt:4000,value:true}});
  const report = {kind:"trial",batch:false,ids:[a.id],rows:[{id:a.id,outcome:"yes",text:"有试用资格"}]};
  for (const render of [view.card,view.details]) {
    const html = render(a,state({report}));
    assert.match(html,/上次 Token 检查失败/);
    assert.match(html,/本次.*有试用资格/);
    for (const stamp of [120,240,4000]) assert.ok(html.includes(view.time(stamp)));
    assert.match(render(a,state()),/上次 Token 检查失败/);
    const busy = render(a,state({busy:true,stageId:a.id,stage:"trialAuth",report:{...report,rows:[]}}));
    assert.match(busy,/上次 有试用资格|试用查询中/);
  }
});

test("取消以明确的状态为准，不匹配提示文本", () => {
  const a = account({loginError:"不同的文字",loginCancelled:true,loginAttemptedAt:300,
    token:{attemptedAt:100,error:"操作已取消",cancelled:false},
    trial:{attemptedAt:200,error:"不同的文字",cancelled:true}});
  assert.match(view.card(a,state()),/登录已取消/);
  a.trial.attemptedAt=400;
  assert.match(view.card(a,state()),/试用查询已取消/);
  a.token.attemptedAt=500;
  assert.match(view.card(a,state()),/Token 检查失败/);
  assert.match(view.details(a,state()),/试用查询已取消/);
  assert.match(view.details(a,state()),/Token 检查失败/);
  assert.doesNotMatch(view.card(a,state())+view.details(a,state()),/Token 检查已取消/);
});

test("同一秒的批量试用和历史 Token 错误按本次账号判断，其他账号不受影响", () => {
  const a = account({hasSession:true,token:{attemptedAt:301,error:"历史错误"},
    trial:{checkedAt:301,attemptedAt:301,value:true}});
  const report = {kind:"trial",batch:true,ids:["a","c"],rows:[
    {id:"a",outcome:"yes"},{id:"c",outcome:"skip"}
  ]};
  for (const render of [view.card,view.details]) {
    const html = render(a,state({report}));
    assert.match(html,/上次 Token 检查失败/);
    assert.match(html,/本次 有试用资格/);
    assert.doesNotMatch(html,/gp-feedback/);
    for (const id of ["b","c"]) {
      assert.doesNotMatch(render({...a,id},state({report})),/上次 Token 检查失败|本次 有试用资格/);
    }
  }
});

const subscription = window.GptSubscriptionView;
test("订阅并发 · 进度口径、百分比边界和容量提示", () => {
  const P = window.GptSubscriptionProgress;
  for (const x of ["0","-1","1.0","1e0","",null,"9007199254740993","1 2"]) assert.equal(P.limit(x),null);
  for (const n of [1,2,3,4,5,12,256]) assert.equal(P.limit(String(n)),n);
  const group={minutes:60,total:500000,confirmed:490000,noPaid:10000,automatic:489960,
    manualOnly:40,queued:6820,oldestAt:10,waiting:3028};
  const activity={revision:1,automatic:{running:9,queued:0},manual:{running:6,queued:2},preparing:2,saving:0};
  const status={at:268,activity,capacity:{saved:12,manualSaved:6,pendingWrites:0,estimatedPerHour:null,reason:null},groups:[group]};
  P.validate(status);
  const panel=P.view(status,group);
  assert.match(panel.coverage,/490,000 \/ 500,000/);
  assert.match(panel.coverage,/98%/);
  for (const text of ["489,960","40","10,000","6,820","3,028","4 分 18 秒","97.99%","暂无估算"])
    assert.ok(panel.detail.includes(text),text);
  assert.equal(panel.message,"");
  for(const text of ["自动排队 0","手动排队 2","9 / 12","6 / 6"]) assert.ok(panel.head.includes(text));
  assert.doesNotMatch(panel.head,/6,820|3,028/);
  assert.equal(P.view(status,{...group,minutes:65536,queued:100}).head,panel.head);
  assert.match(P.header(null,status.capacity),/自动排队 —/);
  assert.match(P.header(null,status.capacity),/手动排队 —/);
  const enough={...status,capacity:{...status.capacity,estimatedPerHour:1080}};
  P.validate(enough);
  assert.match(P.view(enough,group).detail,/约 1,080 次\/小时/);
  assert.match(P.view(enough,group).detail,/准备中 2/);
  assert.throws(()=>P.validate({...status,capacity:{...status.capacity,estimatedPerHour:-1}}));
  assert.equal(P.percent(499999,500000),">99.99%");
  assert.equal(P.percent(1,500000),"<0.01%");
  assert.equal(P.percent(500000,500000),"100%");
  const fewer={...status,capacity:{...status.capacity,saved:2}};
  assert.match(P.view(fewer,group).message,/已调低并发数/);
  assert.match(P.view({...status,groups:[]}).head,/刷新中/);
  for (const invalid of [{total:0},{confirmed:500001},{noPaid:490001},{waiting:null},{oldestAt:269}])
    assert.throws(()=>P.validate({...status,groups:[{...group,...invalid}]}));
});

test("订阅并发 · 待查询、明确免费和未确认保留上次结果，手动失败不改变计划", () => {
  const now=1800000000;
  const a=account({status:"available",plan:"FREE",token:{value:true},hasSession:true});
  const html=item=>subscription.row(a,state({subscriptions:{items:{a:item},minutes:60}}),now);
  const follow={schedule:{mode:"follow"},nextAt:now+30};
  assert.match(html(follow),/待查询/);
  assert.doesNotMatch(html(follow),/无付费订阅/);
  assert.match(html({...follow,confirmedAt:now,until:null}),/无付费订阅 · 已确认/);
  assert.doesNotMatch(html({...follow,confirmedAt:now+10,until:null}),/无付费订阅/);
  const failed=html({...follow,attemptedAt:now,confirmedAt:now-60,until:now-1,failure:"network"});
  for (const phrase of ["本次未确认","原到期","最近确认","下次","保留上次结果"]) assert.ok(failed.includes(phrase));
  assert.doesNotMatch(failed,/已过期|自动重试/);
  assert.match(html({...follow,nextAt:now}),/准备刷新/);
  assert.match(html({...follow,nextAt:now,pause:"authorization"}),/授权不可用/);
  assert.doesNotMatch(html({...follow,nextAt:now,pause:"authorization"}),/排队中/);
  const expiring=html({...follow,nextAt:null,pause:"expiry"});
  assert.match(expiring,/下次计划前授权将到期/);
  assert.doesNotMatch(expiring,/排队中|自动重试/);
  const recovered=html({...follow,retrying:true,until:null,confirmedAt:now,attemptedAt:now});
  assert.match(recovered,/无付费订阅 · 已确认/);
  assert.match(recovered,/下次刷新 /);
  assert.doesNotMatch(recovered,/自动重试/);
});

test("订阅间隔正整数可精确回显，设置页保留五档和自定义", () => {
  assert.deepEqual([...subscription.presets],[30,60,360,720,1440]);
  for (const value of ["","  ","0","-2","3.5","123e0","9007199254740992","3 分钟"]) {
    assert.equal(subscription.minuteValue(value),null);
  }
  for (const n of [1,60,90,1440,1441,2880,10080,65536,Number.MAX_SAFE_INTEGER]) assert.equal(subscription.minuteValue(String(n)),n);
  const planOptions = ["FREE","GO","PLUS","PRO","TEAM","BUSINESS","ENTERPRISE","EDU","UNKNOWN"];
  const html = subscription.settings({counts:[],plans:[],planOptions,minutes:60,concurrency:1,manualConcurrency:3});
  assert.equal((html.match(/data-plan="/g) || []).length,9);
  assert.deepEqual(Array.from(html.matchAll(/data-plan="([^"]+)"/g),match=>match[1]),planOptions);
  assert.doesNotMatch(html,/data-plan="[^"]+"\s+checked/);
  assert.match(html,/type="password"/);
});

test("关闭全局或取消套餐只影响跟随，失效、暂停和刷新数互斥", () => {
  const counts = [
    {plan:"PLUS",total:27,invalid:0,custom:false},
    {plan:"PRO",total:1,invalid:0,custom:false},
    {plan:"PRO",total:1,invalid:0,custom:true},
    {plan:"EDU",total:2,invalid:2,custom:false}
  ];
  const check = (on,plans,blocked=false) => ({...subscription.preview(counts,on,new Set(plans),blocked)});
  assert.deepEqual(check(true,["PLUS","PRO"]),{total:29,follow:28,custom:1,invalid:2,paused:0});
  assert.deepEqual(check(true,["PLUS"]),{total:28,follow:27,custom:1,invalid:2,paused:1});
  assert.deepEqual(check(true,[]),check(false,["PLUS","PRO"]));
  assert.equal(check(false,[]).total,1);
  assert.deepEqual(check(true,[],true),{total:0,follow:0,custom:0,invalid:2,paused:29});
});

test("订阅唤醒 · 精确到秒，到点准备，暂停、关闭和手动刷新不虚报进度", () => {
  const now = new Date(2026,11,30,16,30).getTime()/1000;
  const a = account({status:"available",token:{value:true},hasSession:true,expiresAt:now+7200});
  const item = {schedule:{mode:"follow"},nextAt:now+3600,until:now+86400*8};
  const row = (data,at=now,busy=false) => subscription.row(a,state({
    subscriptionBusy:new Map(busy ? [["a",{owner:"manual",phase:"querying"}]] : []),subscriptions:{minutes:60,items:{a:data}}
  }),at);
  assert.match(row(item),/下次刷新 2026-12-30 17:30:00/);
  assert.match(row({...item,nextAt:now+3617}),/下次刷新 17:30:17/);
  assert.equal(subscription.changedAt(a,item,now,now+30),false);
  assert.equal(subscription.changedAt(a,item,now,now+3600),true);
  assert.match(row(item,now+3600),/准备刷新/);
  assert.doesNotMatch(row(item,now+3600),/已到期|等待调度|等待空闲并发/);
  assert.doesNotMatch(row({...item,pause:"global"}),/下次刷新|准备刷新/);
  const off = row({...item,schedule:{mode:"off"},failure:"unconfirmed"});
  assert.match(off,/<span>已关闭<\/span>/);
  assert.match(off,/暂无确认记录/);
  assert.match(off,/未能确认订阅日期/);
  assert.doesNotMatch(off,/自动已关|gs-next|下次刷新|准备刷新/);
  assert.doesNotMatch(row(item,now,true),/下次刷新|准备刷新/);
  const select = {title:"准备刷新",setAttribute(k,v) { this[k]=v; }};
  const button = {setAttribute() {}};
  subscription.showBusy({
    setAttribute() {},
    querySelector(selector) {
      return selector === ".gs-schedule" ? select : selector === ".gs-message" ? {} : button;
    }
  });
  assert.doesNotMatch(select.title,/准备刷新/);
  assert.match(select["aria-label"],/正在刷新/);
});

test("订阅唤醒 · 按实际阻塞原因和任务阶段显示，手动排队独立", () => {
  const now=1800000000, a=account({status:"available",token:{value:true},hasSession:true});
  const render=(wait,phase,owner="automatic",delta=0)=>subscription.row(a,state({
    subscriptionWait:wait,
    subscriptionBusy:new Map(phase?[["a",{owner,phase,position:2}]]:[]),
    subscriptions:{minutes:60,items:{a:{schedule:{mode:"custom",minutes:1},nextAt:now+delta}}}
  }),now);
  for (const [wait,label] of [["capacity","等待空闲并发"],["writes","等待写入完成"],
      ["foreground","等待前台任务结束"],["storage","等待存储恢复"]]) {
    assert.ok(render(wait).includes(label));
    assert.ok(render(wait,"queued").includes(label));
    assert.ok(!render(wait,null,"automatic",10).includes(label));
    assert.ok(!render(wait,"queued","manual").includes(label));
  }
  assert.match(render("capacity","queued","manual"),/手动排队 · 第 2 位/);
  assert.match(render("capacity","preparing"),/准备刷新/);
  assert.match(render("capacity","querying"),/正在刷新/);
  assert.match(render("capacity","saving"),/正在保存结果/);
  assert.doesNotMatch(render("writes","saving"),/等待空闲并发|等待写入完成/);
});

test("订阅排队 · 仅手动等待可取消，切换只读后保留正确的队列和位置", () => {
  const a=account({status:"available",token:{value:true},hasSession:true});
  const render=(owner,phase="queued",readOnly=false)=>view.card(a,state({
    readOnly,subscriptionBusy:new Map([["a",{owner,phase,position:2}]]),
  }));
  assert.match(render("manual"),/手动排队 · 第 2 位/);
  assert.match(render("manual"),/data-act="subscription-cancel"/);
  assert.match(render("manual","queued",true),/手动排队 · 第 2 位/);
  assert.doesNotMatch(render("manual","queued",true),/subscription-cancel|自动排队中/);
  assert.match(render("automatic"),/自动排队中/);
  assert.match(render("automatic"),/立即提交手动刷新/);
  assert.doesNotMatch(render("manual"),/立即提交手动刷新/);
  assert.doesNotMatch(render("automatic"),/subscription-cancel|手动排队/);
  for (const phase of ["preparing","querying","saving"]) {
    assert.doesNotMatch(render("manual",phase),/subscription-cancel|排队/);
  }
});

test("订阅日期独立于 Token，过期与未确认分开，跨天跨年重试补齐日期", () => {
  const now = new Date(2026,11,30,16,30).getTime()/1000;
  const info = offset => subscription.display({until:now+offset},now);
  assert.equal(info(0).text,"已过期");
  assert.equal(info(3600).text,"订阅剩余 1 小时");
  assert.equal(info(86400*7).tone,"warn");
  assert.equal(info(86400*10).text,"订阅剩余 10 天");
  assert.equal(subscription.retry(now+60,now),"16:31");
  assert.equal(subscription.retry(now+86400,now),"12/31 16:30");
  assert.equal(subscription.retry(now+172800,now),"2027-01-01 16:30");
  const a = account({status:"available",token:{value:true},hasSession:true,expiresAt:now+86400});
  const row = item => subscription.row(a,state({subscriptions:{minutes:60,proxySet:true,items:{a:item}}}),now);
  const item = {failure:"proxy",schedule:{mode:"follow"},retrying:true,nextAt:now+3600};
  assert.match(row(item),/未获得订阅信息/);
  assert.doesNotMatch(row(item),/到期|已过期|剩余/);
  for (const until of [now-5400,now+5400]) {
    const html = row({...item,until});
    assert.match(html,/未确认/);
    assert.match(html,/2026-12-30 \d\d:\d\d/);
    assert.match(html,/17:30:00 使用原代理重试/);
    assert.doesNotMatch(html,/已过期|剩余/);
  }
  assert.doesNotMatch(row({...item,pause:"plan"}),/17:30/);
  const waiting = row({...item,failure:"",deferred:true,until:now-600});
  assert.match(waiting,/未确认/);
  assert.match(waiting,/代理连接失败，本轮暂停/);
  assert.match(waiting,/17:30:00 使用原代理重试/);
  assert.doesNotMatch(waiting,/已过期|订阅刷新失败/);
  assert.match(row({...item,pause:"global"}),/跟随已暂停/);
  assert.doesNotMatch(row({...item,schedule:{mode:"off"}}),/17:30/);
});

test("订阅刷新校验授权，套餐筛选不限制手动刷新", () => {
  const a = account({status:"available",hasSession:true,token:{value:true}});
  const s = state({subscriptions:{minutes:60,items:{a:{schedule:{mode:"follow"},pause:"plan"}}}});
  assert.equal(subscription.canRefresh(a,s,100),true);
  for (const change of [{status:"pending"},{status:"retired"},{status:"officialDisabled"},{hasSession:false},
      {token:{value:false}},{expiresAt:99,renewable:true},{logoutUnsaved:true},{damaged:true}]) {
    assert.equal(subscription.canRefresh({...a,...change},s,100),false);
  }
  for (const flag of ["readOnly","busy","sessionBusy"]) assert.equal(subscription.canRefresh(a,{...s,[flag]:true},100),false);
  s.subscriptions.proxyBlocked = true;
  assert.equal(subscription.canRefresh(a,s,100),false);
  s.subscriptions.proxyBlocked = false;
  s.subscriptions.items.a = {pause:"damaged"};
  assert.equal(subscription.canRefresh(a,s,100),false);
  assert.match(subscription.row(a,s,100),/此账号订阅记录异常，订阅刷新已暂停/);
  assert.equal(subscription.canRefresh({...a,id:"b"},s,100),true);
});

test("订阅菜单按需创建，间隔与两组并发共用数字校验，已停用只保留关闭操作", () => {
  const menu = window.GptSubscriptionMenu;
  const values = html => Array.from(html.matchAll(/data-choice="([^"]+)"/g), m=>m[1]);
  const personal = menu.choices(2880,60,false);
  assert.deepEqual(values(personal),["follow","30","60","360","720","1440","apply","off"]);
  assert.deepEqual(values(menu.choices(60,60,true)),["off"]);
  assert.deepEqual(values(menu.choices(1441,null,false)),["30","60","360","720","1440","apply"]);
  assert.deepEqual(values(menu.limits("12")),["2","4","8","12","16","edit"]);
  assert.match(personal,/value="2880"/);
  assert.doesNotMatch(personal+menu.limits(256),/1440 的整数|项|1[~～]/);
  assert.equal(menu.interval(1440),"24 小时");
  assert.equal(menu.interval(2880),"2 天");
  assert.equal(menu.interval(10080),"7 天");
  assert.equal(menu.interval(65536),"65536 分钟");
  const a=account({status:"available",token:{value:true},hasSession:true});
  const html=subscription.row(a,state({subscriptions:{minutes:60,items:{a:{schedule:{mode:"custom",minutes:2880}}}}}));
  assert.match(html,/自定义 · 2 天/);
  assert.doesNotMatch(html,/gs-minutes|data-choice|<select/);
});

test("订阅倒计时只更新跨过显示边界的账号，退出待核对时暂停刷新", () => {
  const time = new Date(2026,11,30,12,0).getTime()/1000;
  const a = account({status:"available",hasSession:true,token:{value:true},expiresAt:time+86400});
  const item = {schedule:{mode:"custom",minutes:360},until:time+86400*10+120};
  assert.equal(subscription.changedAt(a,item,time,time+60),false);
  assert.equal(subscription.changedAt(a,item,time,time+120),true);
  assert.equal(subscription.changedAt(a,null,time,time+86400),true);
  const failed = {...item,failure:"network",nextAt:time+300};
  assert.equal(subscription.changedAt(a,failed,time,time+240),false);
  assert.equal(subscription.changedAt(a,failed,time,time+300),true);
  const s = state({subscriptions:{items:{a:{...failed,pause:"authorization"}}}});
  assert.equal(subscription.canRefresh(a,s,time),false);
  assert.match(subscription.row(a,s,time),/自定义已暂停/);
  assert.doesNotMatch(subscription.row(a,s,time),/自动重试|使用原代理重试/);
});
