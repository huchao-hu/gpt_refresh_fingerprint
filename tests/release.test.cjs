const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const { tmpdir } = require("node:os");
const { join, dirname } = require("node:path");
const { createHash } = require("node:crypto");
const { plan, publish } = require("../.github/scripts/release.cjs");
const { setVersion } = require("../.github/scripts/set-version.cjs");

const push = { eventName: "push", ref: "refs/heads/master", repo: { owner: "test", repo: "test" } };
const tag = (name, sha) => ({ name, commit: { sha } });
const hash = data => createHash("sha256").update(data).digest("hex");
const exe = "CodexAegis.exe";
const zip = "CodexAegis-v0.1.1.zip";

function temp(t) {
  const dir = fs.mkdtempSync(join(tmpdir(), "guard-release-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function assets(t, archive = zip) {
  const dir = temp(t);
  const sums = [exe, archive].map(name => {
    const data = "test data for " + name;
    fs.writeFileSync(join(dir, name), data);
    return hash(data) + "  " + name;
  });
  fs.writeFileSync(join(dir, "SHA256SUMS.txt"), sums.join("\r\n") + "\r\n");
  return dir;
}

function mock(tags = [tag("v0.1.0", "previous")]) {
  const releases = [];
  const repos = {
    listTags: () => tags,
    listReleases: () => releases,
    async createRelease(args) {
      const data = { ...args, id: 1, assets: [], html_url: "test-url" };
      releases.push(data);
      return { data };
    },
    async uploadReleaseAsset({ name, data, headers }) {
      assert(releases[0].draft);
      assert.equal(headers["content-length"], data.length);
      assert.equal(headers["content-type"], name === exe ? "application/octet-stream" : name.endsWith(".zip") ? "application/zip" : "text/plain");
      releases[0].assets.push({ name, state: "uploaded", size: data.length, digest: "sha256:" + hash(data) });
    },
    async listReleaseAssets() { return { data: releases[0].assets }; },
    async getLatestRelease() { return { data: { tag_name: "v0.1.0" } }; },
    async compareCommitsWithBasehead() { return { data: { status: "ahead" } }; },
    async updateRelease(patch) {
      assert.equal(releases[0].assets.length, 3);
      return { data: Object.assign(releases[0], patch) };
    },
  };
  const git = { async createRef({ ref, sha }) { tags.push(tag(ref.slice(10), sha)); } };
  const github = { rest: { git, repos }, paginate: async method => method() };
  return { github, tags, releases, repos };
}

test("从最高正式标签按数字递增，忽略非正式标签", async () => {
  const { github, tags } = mock([]);
  assert.equal(await plan(github, push, "tip"), "0.0.1");
  tags.push(tag("v0.1.0", "a"), tag("v1.0.0-beta", "b"), tag("0.0.1", "c"));
  assert.equal(await plan(github, push, "tip"), "0.1.1");
  tags.push(tag("v0.1.9", "d"));
  assert.equal(await plan(github, push, "tip"), "0.1.10");
  tags.push(tag("v0.1.10", "e"));
  assert.equal(await plan(github, push, "tip"), "0.1.11");
});

test("手动试构建不需要远程接口，显式标签必须匹配提交", async () => {
  const manual = { eventName: "workflow_dispatch" };
  assert.equal(await plan(null, manual, "tip", "v1.2.3"), "1.2.3");
  await assert.rejects(plan(null, manual, "tip", "1.2.3\nx=y"), /无效/);
  const { github } = mock();
  const explicit = { ...push, ref: "refs/tags/v0.1.0" };
  assert.equal(await plan(github, explicit, "previous"), "0.1.0");
  await assert.rejects(plan(github, explicit, "other"), /其他提交/);
});

test("EXE 名称固定，ZIP 跟随版本，拒绝使用其他版本的压缩包", async t => {
  const { github, releases, tags } = mock();
  const archive = "CodexAegis-v0.1.10.zip";
  await assert.rejects(publish(github, push.repo, "tip", "0.1.10", assets(t)), /CodexAegis-v0\.1\.10\.zip/);
  assert.equal(tags.length, 1);
  await publish(github, push.repo, "tip", "0.1.10", assets(t, archive));
  assert.deepEqual(releases[0].assets.map(a => a.name), [exe, archive, "SHA256SUMS.txt"]);
  assert.equal(await plan(github, push, "tip"), "");
  releases[0].assets[1].name = zip;
  await assert.rejects(plan(github, push, "tip"), /附件不完整/);
});

test("改名前完整发布的版本仍能识别，缺少旧版附件时停止覆盖", async () => {
  const { github, releases } = mock();
  const old = ["gpt-refresh-fingerprint-windows-x64.exe", "gpt-refresh-fingerprint-windows-x64.zip", "SHA256SUMS.txt"]
    .map(name => ({ name, state: "uploaded", size: 1 }));
  releases.push({ tag_name: "v0.1.0", draft: false, assets: old });
  assert.equal(await plan(github, push, "previous"), "");
  old.shift();
  await assert.rejects(plan(github, push, "previous"), /附件不完整/);
});

test("只在临时副本同步两个包、Cargo.lock 和 Tauri 的版本", t => {
  const dir = temp(t);
  const manifests = ["src-tauri/Cargo.toml", "crates/guard-core/Cargo.toml"];
  for (const file of [...manifests, "Cargo.lock", "src-tauri/tauri.conf.json"]) {
    fs.mkdirSync(dirname(join(dir, file)), { recursive: true });
    fs.copyFileSync(join(__dirname, "..", file), join(dir, file));
  }
  const read = file => fs.readFileSync(join(dir, file), "utf8");
  const lock = read("Cargo.lock");
  setVersion(dir, "0.1.1");
  for (const file of manifests) assert.match(read(file), /^version = "0\.1\.1"/m);
  assert.equal(JSON.parse(read("src-tauri/tauri.conf.json")).version, "0.1.1");
  assert.equal(read("Cargo.lock"), lock.replace(/(name = "gpt-refresh-(?:core|fingerprint)"\s+version = )"[^"]+"/g, '$1"0.1.1"'));
});

test("先锁定提交，上传中断保留草稿，重跑补齐后跳过重复发版", async t => {
  const { github, repos, tags, releases } = mock();
  const dir = assets(t);
  const run = () => publish(github, push.repo, "tip", "0.1.1", dir);
  const upload = repos.uploadReleaseAsset;
  repos.uploadReleaseAsset = async args => {
    if (args.name === zip) throw Error("断网");
    return upload(args);
  };
  await assert.rejects(run(), /断网/);
  assert.equal(releases[0].draft, true);
  assert.equal(releases[0].assets.length, 1);
  assert.deepEqual(tags[1], tag("v0.1.1", "tip"));
  assert.equal(await plan(github, push, "tip"), "0.1.1");
  repos.uploadReleaseAsset = upload;
  assert.equal(await run(), "test-url");
  assert.equal(releases[0].draft, false);
  assert.equal(releases[0].make_latest, "true");
  assert.equal(await plan(github, push, "tip"), "");
  await run();
  assert.equal(releases.length, 1);
  assert.equal(await plan(github, push, "next"), "0.1.2");
});

test("标签冲突、校验失败均不公开，校验不通过时不创建标签", async t => {
  const { github, repos, tags, releases } = mock();
  const dir = assets(t);
  await assert.rejects(publish(github, push.repo, "other", "0.1.0", dir), /其他提交/);
  fs.appendFileSync(join(dir, exe), "changed");
  await assert.rejects(publish(github, push.repo, "tip", "0.1.1", dir), /不符/);
  assert.equal(tags.length, 1);
  repos.listReleaseAssets = async () => ({ data: [] });
  await assert.rejects(publish(github, push.repo, "tip", "0.1.1", assets(t)), /保留/);
  assert(releases[0].draft);
});

test("晚到的旧提交不能成为最新版本", async t => {
  const { github, repos, releases } = mock();
  repos.compareCommitsWithBasehead = async () => ({ data: { status: "behind" } });
  await publish(github, push.repo, "older", "0.1.1", assets(t));
  assert.equal(releases[0].make_latest, "false");
});
