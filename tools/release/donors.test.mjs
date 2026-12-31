import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { sha } from './lib/util.mjs';
import { parse, validate } from './donors.mjs';
import { DonorBackup } from './donors-backup.mjs';
import { beijingDate, manage } from './donors-action.mjs';

const gift = { id: 1, date: '2024-02-29', amount: 990 };
const check = (donations, props = {}) => validate(Buffer.from(JSON.stringify({
  version: 1, updated_at: '2026-12-30', donations, ...props
})));

test('允许空榜、匿名、同一人多次捐赠', () => {
  const d = { ...gift, name: '小白', github: 'a-b', donor_id: 'a', message: '谢谢！' };
  assert.equal(check([]), 0);
  assert.equal(check([gift, { ...d, id: 2 }, { ...d, id: 3 }]), 3);
});

test('同步前拒绝重复、无效或带有额外信息的记录', () => {
  assert.throws(() => check([gift, gift]));
  assert.throws(() => check([gift], { version: 2 }));
  assert.throws(() => check([gift], { updated_at: '2024-02-28' }));
  for (const p of [{ id: 0 }, { date: '2025-02-29' }, { amount: 0 }, { amount: 9.9 },
    { name: ' ' }, { name: 'A', github: '../x' }, { donor_id: 'A' },
    { message: 'a\nb' }, { message: '字'.repeat(161) }, { transaction: '123' }]) {
    assert.throws(() => check([{ ...gift, ...p }]));
  }
  assert.throws(() => validate(Buffer.alloc((1 << 20) + 1)));
});

// 以同一个内存草稿模拟多次独立的 Actions 运行。只接受预期的 REST 请求。
const seed = Buffer.from(JSON.stringify({ version: 1, updated_at: '2026-12-30',
  donations: [{ ...gift, id: 7 }, gift] }));
const add = { mode: '新增', amount: '0.29' };
class World {
  online = seed;
  files = new Map();
  writes = 0;
  seq = 0;
  run = 0;
  cnb = {
    read: async (tag, name, max) => {
      assert.deepEqual([tag, name, max], ['donors-v1', 'donors.json', 1 << 20]);
      return this.online;
    },
    put: async (tag, name, bytes, opts) => {
      assert.deepEqual([tag, name, opts.over], ['donors-v1', 'donors.json', true]);
      assert.deepEqual(this.files.get(this.seq).bytes, bytes);
      if (this.down) throw new Error('CNB 断网');
      this.writes++;
      this.online = bytes;
    }
  };
  fetch = async (url, { method, headers, body }) => {
    const u = new URL(url), json = (o, status = 200) => Response.json(o, { status });
    if (u.host === 'release-assets.githubusercontent.com') {
      assert.equal(headers.Authorization, undefined);
      return new Response(this.files.get(Number(u.pathname.slice(1))).bytes);
    }
    assert.equal(headers.Authorization, 'Bearer test');
    const path = '/repos/org/app/releases';
    if (u.host === 'uploads.github.com') {
      assert.equal(method, 'POST');
      assert.equal(u.pathname, path + '/42/assets');
      if (this.failUpload) return new Response('', { status: 502 });
      const id = ++this.seq;
      const file = { id, state: 'uploaded', created_at: '2026-12-31T00:00:00Z',
        name: u.searchParams.get('name'), size: body.length, digest: 'sha256:' + sha(body) };
      this.files.set(id, { file, bytes: Buffer.from(body) });
      return json(file, 201);
    }
    assert.equal(u.host, 'api.github.com');
    if (u.pathname === path && method === 'GET') {
      if (this.page2 && u.searchParams.get('page') === '1') return json(Array(30).fill({ tag_name: 'v1.2.3' }));
      return json(this.release ? [this.release] : []);
    }
    if (u.pathname === path && method === 'POST') {
      assert.equal(this.release, undefined);
      const data = JSON.parse(body);
      assert.equal(data.draft, true);
      assert.equal(data.tag_name, 'donors-backup-v1');
      this.release = { ...data, id: 42, upload_url: 'https://uploads.github.com' + path + '/42/assets{?name,label}' };
      return json(this.release, 201);
    }
    if (u.pathname === path + '/42/assets' && method === 'GET')
      return json([...this.files.values()].map(x => x.file));
    if (u.pathname.startsWith(path + '/assets/')) {
      const id = Number(u.pathname.split('/').at(-1));
      if (method === 'DELETE') {
        assert.ok(this.files.delete(id));
        return new Response(null, { status: 204 });
      }
      assert.equal(method, 'GET');
      assert.equal(headers.Accept, 'application/octet-stream');
      if (this.corrupt === id) return new Response('bad');
      if (this.redirect) return Response.redirect('https://release-assets.githubusercontent.com/' + id);
      return new Response(this.files.get(id).bytes);
    }
    throw new Error('未预期的请求');
  };
  go(inputs, again) {
    return manage({ cnb: this.cnb, seed, backup: new DonorBackup({ repo: 'org/app', fetch: this.fetch, token: 'test', pause: 0 }),
      inputs, run: String(again ?? ++this.run), attempt: again ? '2' : '1', today: '2026-12-31', log() {} });
  }
}

test('北京时间、金额精度、匿名和公开字段，沿用 v1，首次先备份原件', async () => {
  assert.equal(beijingDate(Date.parse('2026-12-30T16:00Z')), '2026-12-31');
  const w = new World();
  await w.go(add);
  assert.deepEqual(w.files.get(1).bytes, seed);
  assert.deepEqual(w.files.get(2).bytes, w.online);
  assert.deepEqual(JSON.parse(w.online), { version: 1, updated_at: '2026-12-31',
    donations: [...parse(seed).donations, { id: 8, date: '2026-12-31', amount: 29 }] });
  w.redirect = w.page2 = true;
  const message = '谢谢！💛 $(echo hello) "引号"';
  await w.go({ ...add, name: ' 小明 ', amount: '9.9', message, date: '2026-12-29', github: 'a-b', donor_id: 'u1' });
  assert.deepEqual(parse(w.online).donations.at(-1), { id: 9, name: '小明', amount: 990, date: '2026-12-29', message, github: 'a-b', donor_id: 'u1' });
  assert.equal(w.files.size, 3);
  assert.equal(w.writes, 2);
});

test('修改未填字段保持原样，清空和删除须显式操作', async () => {
  const w = new World();
  await w.go({ ...add, name: 'A', message: '谢谢' });
  await w.go({ mode: '修改', id: '8', amount: '12', message: '-' });
  assert.deepEqual(parse(w.online).donations.at(-1), { id: 8, date: '2026-12-31', amount: 1200, name: 'A' });
  await w.go({ mode: '删除', id: '8' });
  assert.deepEqual(parse(w.online).donations, parse(seed).donations);
});

test('无效表单不会写 CNB，也不创建草稿', async () => {
  const w = new World();
  for (const amount of ['', '0', '0.00', '3.141', '-10', '1e2', '42949672.96']) await assert.rejects(w.go({ ...add, amount }));
  for (const f of [{ github: 'a' }, { donor_id: 'a' }, { date: '2027-01-01' }, { date: '2026-02-29' },
    { id: '1' }, { message: 'a\nb' }, { name: '\ud800' }, { snapshot: 'other' }]) await assert.rejects(w.go({ ...add, ...f }));
  for (const f of [{ mode: '删除' }, { mode: '删除', id: '1', name: 'a' }, { mode: '修改', id: '0' },
    { mode: '恢复备份' }, { mode: '仅备份', id: '1' }, { mode: '未知' }]) await assert.rejects(w.go(f));
  assert.equal(w.release, undefined);
  assert.equal(w.writes, 0);
});

test('CNB 上传失败后重跑只补传一次，旧任务和不一致的名单不能覆盖新数据', async () => {
  const w = new World();
  w.down = true;
  await assert.rejects(w.go(add), /断网/);
  w.down = false;
  await assert.rejects(w.go(add), /最新快照/);
  await w.go(add, 1);
  await w.go(add, 1);
  assert.equal(w.writes, 1);
  assert.equal(validate(w.online), 3);
  await w.go(add);
  await assert.rejects(w.go(add, 1), /旧任务/);
  assert.equal(validate(w.online), 4);
  assert.equal(w.writes, 2);
});

test('仅备份不发布，恢复按文件名选择快照，日期不倒退，可修复缺失或损坏的 CNB', async () => {
  const w = new World();
  await w.go({ mode: '仅备份' });
  assert.equal(w.writes, 0);
  await w.go(add);
  await assert.rejects(w.go({ mode: '恢复备份', snapshot: 'other.json' }), /找不到/);
  const restore = { mode: '恢复备份', snapshot: 'donors-1.json' };
  for (const [bytes, error] of [[w.online], [null, /不存在/], [Buffer.from('not json'), /JSON/]]) {
    w.online = bytes;
    if (error) await assert.rejects(w.go(add), error);
    await w.go(restore);
    assert.deepEqual(parse(w.online), { ...parse(seed), updated_at: '2026-12-31' });
  }
});

test('禁止自动用内置名单覆盖，初始化仅限首次且不能丢掉已有记录', async () => {
  const w = new World(), init = { mode: '初始化' };
  w.online = null;
  await assert.rejects(w.go(add), /不存在/);
  w.online = Buffer.from(JSON.stringify({ ...parse(seed), donations: [{ ...gift, id: 88 }] }));
  await assert.rejects(w.go(init), /其他记录/);
  await assert.rejects(w.go(add), /缺少内置/);
  w.online = null;
  await w.go(init);
  assert.equal(validate(w.online), 2);
  await assert.rejects(w.go(init), /已有备份/);
});

test('草稿上传或回读失败、误发布、上传主机异常时不动 CNB', async () => {
  const w = new World();
  w.failUpload = true;
  await assert.rejects(w.go(add), /502/);
  w.failUpload = false;
  w.corrupt = 1;
  await assert.rejects(w.go(add), /摘要/);
  w.corrupt = null;
  w.release.draft = false;
  await assert.rejects(w.go(add), /专用/);
  w.release.draft = true;
  w.release.upload_url = 'https://example.org/releases/42/assets';
  await assert.rejects(w.go(add), /地址异常/);
  assert.equal(w.writes, 0);
});

test('只轮转最近十份捐赠快照，保留其他附件', async () => {
  const w = new World();
  await w.go(add);
  w.files.get(1).file.name = 'other.json';
  for (let i = 0; i < 11; i++) await w.go(add);
  assert.equal(w.files.size, 11);
  assert.ok(w.files.has(1));
  assert.ok(!w.files.has(2));
  assert.equal(validate(w.online), 14);
});

test('备份期间 CNB 有外部更新时立即停止，确认仅备份后可继续录入', async () => {
  const w = new World();
  const external = Buffer.from(JSON.stringify({ ...parse(seed), donations: [gift] }));
  const read = w.cnb.read;
  let calls = 0;
  w.cnb.read = async (...args) => {
    if (++calls === 2) w.online = external;
    return read(...args);
  };
  await assert.rejects(w.go(add), /其他操作修改/);
  await assert.rejects(w.go(add, 1), /原名单不符/);
  assert.equal(w.writes, 0);
  await w.go({ mode: '仅备份' });
  assert.deepEqual(w.online, external);
  await w.go(add);
  assert.equal(validate(w.online), 2);
});

test('停用旧脚本直接发布，拒绝推送、PR 和非主分支触发维护', () => {
  function denied(file, args, env, error) {
    const result = spawnSync(process.execPath, [fileURLToPath(new URL(file, import.meta.url)), ...args],
      { env: { ...process.env, CNB_TOKEN: '', GITHUB_TOKEN: '', ...env }, encoding: 'utf8', windowsHide: true });
    assert.equal(result.status, 1);
    assert.match(result.stderr, error);
  }
  denied('./donors.mjs', ['--publish'], {}, /停用/);
  for (const [event, ref] of [['push', 'main'], ['pull_request', 'main'], ['workflow_dispatch', 'feature']])
    denied('./donors-action.mjs', [], { GITHUB_EVENT_NAME: event, GITHUB_REF: 'refs/heads/' + ref }, /只允许在 main 手动运行/);
});
