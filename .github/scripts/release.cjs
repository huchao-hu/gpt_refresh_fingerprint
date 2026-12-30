"use strict";

const { createHash } = require("node:crypto");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { stableTag, validate } = require("./set-version.cjs");

function assetTypes(tag) {
  return {
    ["CodexAegis-Setup-" + tag + ".exe"]: "application/octet-stream",
    ["CodexAegis-" + tag + ".zip"]: "application/zip",
    "SHA256SUMS.txt": "text/plain",
  };
}

function compare(a, b) {
  const left = a.slice(1).split(".").map(Number);
  const right = b.slice(1).split(".").map(Number);
  return left[0] - right[0] || left[1] - right[1] || left[2] - right[2];
}

async function tagsFor(github, repo) {
  const tags = await github.paginate(github.rest.repos.listTags, { ...repo, per_page: 100 });
  return tags.filter(t => stableTag.test(t.name)).sort((a, b) => compare(b.name, a.name));
}

async function releaseFor(github, repo, tag) {
  // 按标签查询的接口看不到草稿。发布任务具备写权限，可从列表中恢复草稿。
  const releases = await github.paginate(github.rest.repos.listReleases, { ...repo, per_page: 100 });
  const matching = releases.filter(r => r.tag_name === tag);
  if (matching.length > 1) throw new Error(tag + " 存在多个发布记录，请检查草稿");
  const previous = releases
    .filter(r => !r.draft && !r.prerelease && stableTag.test(r.tag_name) && compare(r.tag_name, tag) < 0)
    .sort((a, b) => compare(b.tag_name, a.tag_name))[0];
  return { release: matching[0], previous: previous?.tag_name };
}

function complete(release) {
  if (!release || release.draft) return false;
  // 只在识别已公开的历史版本时兼容原命名，不混用新旧附件。
  const legacy = ["gpt-refresh-fingerprint-windows-x64.exe", "gpt-refresh-fingerprint-windows-x64.zip", "SHA256SUMS.txt"];
  const uploaded = new Set(release.assets.filter(a => a.state === "uploaded" && a.size > 0).map(a => a.name));
  const hasAll = names => names.every(name => uploaded.has(name));
  const portable = ["CodexAegis.exe", "CodexAegis-" + release.tag_name + ".zip", "SHA256SUMS.txt"];
  if (!hasAll([...Object.keys(assetTypes(release.tag_name)), "latest.json"]) && !hasAll(portable) && !hasAll(legacy)) {
    throw new Error(release.tag_name + " 已公开但附件不完整，停止自动覆盖");
  }
  return true;
}

async function plan(github, context, commit, manualVersion) {
  if (context.eventName === "workflow_dispatch") {
    const requested = manualVersion?.trim().replace(/^v/, "");
    return validate(requested || require("../../src-tauri/tauri.conf.json").version);
  }

  const tags = await tagsFor(github, context.repo);
  const explicit = context.ref.startsWith("refs/tags/");
  const tag = explicit ? context.ref.slice("refs/tags/".length)
    : tags.find(t => t.commit.sha === commit)?.name;
  if (tag) {
    const version = validate(tag.slice(1));
    if (tags.find(t => t.name === tag)?.commit.sha !== commit) {
      throw new Error(tag + " 不存在或已指向其他提交");
    }
    const { release } = await releaseFor(github, context.repo, tag);
    return complete(release) ? "" : version;
  }

  const [major, minor, patch] = (tags[0]?.name || "v0.0.0").slice(1).split(".");
  return validate([major, minor, Number(patch) + 1].join("."));
}

function readAssets(dir, tag) {
  const assets = Object.entries(assetTypes(tag)).map(([name, type]) => {
    const data = readFileSync(join(dir, name));
    if (!data.length) throw new Error(name + " 是空文件");
    const digest = "sha256:" + createHash("sha256").update(data).digest("hex");
    return { name, type, data, digest };
  });
  const expected = assets.slice(0, -1).map(a => a.digest.slice(7) + "  " + a.name).join("\n");
  if (assets.at(-1).data.toString("ascii").replaceAll("\r\n", "\n").trimEnd() !== expected) {
    throw new Error("SHA256SUMS.txt 与下载的产物不符");
  }
  return assets;
}

function matches(remote, local) {
  return remote?.state === "uploaded" && remote.size === local.data.length && remote.digest === local.digest;
}

// 直接推送 master 时可能没有合并的 PR。用真实提交和使用说明里的改动生成正文。
function releaseNotes(repo, tag, base, changes) {
  const url = "https://github.com/" + repo.owner + "/" + repo.repo;
  const lines = ["## 本次更新", ""];
  const patch = changes.files?.find(f => f.filename === "使用与构建说明.md")?.patch || "";
  const highlights = patch.split(/\r?\n/)
    .filter(line => /^\+- \*\*[^*]+\*\*[： ]\S/.test(line) && line.length <= 500)
    .slice(0, 10)
    .map(line => line.slice(1));
  if (highlights.length) lines.push(...new Set(highlights), "", "### 提交记录", "");

  const commits = changes.commits || [];
  const visible = commits.filter(c => !/^Merge (pull request|branch|remote-tracking branch) /.test(c.commit.message));
  const entries = visible.length ? visible : commits;
  // 限制超长推送的正文，完整历史仍可从底部的对比链接查看。
  for (const { sha, commit } of entries.slice(-50)) {
    const [subject, ...body] = commit.message.trim().split(/\r?\n/);
    const details = body.map(s => s.trim()).filter(s => s && !/^(?:[\w-]+-by|Change-Id):/i.test(s));
    const link = "[" + sha.slice(0, 7) + "](" + url + "/commit/" + sha + ")";
    lines.push("- " + (subject || "更新代码").slice(0, 240) + " · " + link);
    for (const detail of details.slice(0, 4)) {
      lines.push("  - " + detail.replace(/^[-*] +/, "").slice(0, 160));
    }
  }
  if (entries.length > 50 || changes.total_commits > commits.length) {
    lines.push("", "仅展示最近的部分提交，全部改动见下方链接。");
  }
  if (base) lines.push("", "[查看完整改动（" + base + " → " + tag + "）](" + url + "/compare/" + base + "..." + tag + ")");
  return lines.join("\n");
}

async function publish(github, repo, commit, version, dir) {
  const tag = "v" + validate(version);
  const { repos, git } = github.rest;
  const tags = await tagsFor(github, repo);
  const existing = tags.find(t => t.name === tag);
  if (existing && existing.commit.sha !== commit) throw new Error(tag + " 已指向其他提交");
  const records = await releaseFor(github, repo, tag);
  let release = records.release;
  if (release && (!existing || (release.draft && release.target_commitish !== commit))) {
    throw new Error(tag + " 的发布记录与本次提交不匹配");
  }
  if (complete(release)) return release.html_url;

  const assets = readAssets(dir, tag);
  const setup = assets[0].name;
  const signature = readFileSync(join(dir, setup + ".sig"), "utf8").trim();
  if (!signature) throw new Error("缺少安装包签名");
  // 先锁定成功构建的提交。即使后续上传失败，重跑也能找回同一个版本。
  if (!existing) await git.createRef({ ...repo, ref: "refs/tags/" + tag, sha: commit });
  if (!release) {
    const result = await repos.createRelease({
      ...repo, tag_name: tag, target_commitish: commit, name: tag,
      draft: true,
    });
    release = result.data;
  }
  // 清单与发布页共用同一份说明，更新客户端只下载有版本号的固定附件。
  const { body, latest } = await describeRelease(repos, repo, records, release, tag, commit, tags);
  const url = "https://github.com/" + repo.owner + "/" + repo.repo + "/releases/download/" + tag + "/" + setup;
  const data = Buffer.from(JSON.stringify({
    version, notes: body, platforms: { "windows-x86_64": { url, signature } },
  }, null, 2));
  assets.push({ name: "latest.json", type: "application/json", data,
    digest: "sha256:" + createHash("sha256").update(data).digest("hex") });
  const params = { ...repo, release_id: release.id };
  for (const asset of assets) {
    const old = release.assets.find(a => a.name === asset.name);
    if (matches(old, asset)) continue;
    if (old) await repos.deleteReleaseAsset({ ...repo, asset_id: old.id });
    await repos.uploadReleaseAsset({
      ...params, name: asset.name, data: asset.data,
      headers: { "content-type": asset.type, "content-length": asset.data.length },
    });
  }
  const { data: uploaded } = await repos.listReleaseAssets(params);
  if (!assets.every(a => matches(uploaded.find(u => u.name === a.name), a))) {
    throw new Error("附件校验失败，已保留 " + tag + " 草稿");
  }

  // 上传过程中标签可能被手动移动，发布前重新核对。旧任务补发不能取代新版。
  const current = await tagsFor(github, repo);
  if (current.find(t => t.name === tag)?.commit.sha !== commit) {
    throw new Error(tag + " 标签发生变化，已停止发布");
  }
  const result = await repos.updateRelease({ ...params, body, draft: false, make_latest: String(latest && current[0].name === tag) });
  return result.data.html_url;
}

async function describeRelease(repos, repo, records, release, tag, commit, tags) {
  let latest = !tags.length || compare(tags[0].name, tag) <= 0;
  let base = records.previous;
  if (latest) {
    const published = await repos.getLatestRelease(repo).catch(err => {
      if (err.status !== 404) throw err;
    });
    const name = published?.data.tag_name;
    if (stableTag.test(name) && compare(name, tag) < 0) base = name;
  }
  let changes;
  if (base) {
    const diff = await repos.compareCommitsWithBasehead({ ...repo, basehead: base + "..." + commit });
    changes = diff.data;
    if (changes.status === "behind") latest = false;
  }
  if (!changes || changes.total_commits === 0 || changes.commits?.length === 0) {
    const { data } = await repos.getCommit({ ...repo, ref: commit });
    changes = { commits: [data], files: data.files };
    base = undefined;
  }
  // 重跑时保留人工编辑的草稿，只替换空正文或 GitHub 默认的单条对比链接。
  const draft = release.body?.trim();
  const body = draft && !/^\*\*Full Changelog\*\*:\s*https:\/\/\S+$/i.test(draft)
    ? draft : releaseNotes(repo, tag, base, changes);
  return { body, latest };
}

module.exports = { plan, publish, releaseNotes };
