// 只在 main 的手动工作流中运行。CNB 保存公开 v1 名单，草稿保存可恢复的完整快照。
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { Cnb } from './lib/cnb.mjs';
import { DonorBackup } from './donors-backup.mjs';
import { edit, encode, FILE, LIMIT, parse, publish, TAG, validate } from './donors.mjs';

export const beijingDate = now => new Date(now + 8 * 3_600_000).toISOString().slice(0, 10);

function includesAll(doc, other) {
  const rows = new Map(doc.donations.map(d => [d.id, d]));
  return doc.updated_at >= other.updated_at && other.donations.every(d => isDeepStrictEqual(rows.get(d.id), d));
}

// 工作流用 donors-cnb 串行执行。写入前还要检查是否有人在备份期间从别处改过名单。
async function replace(cnb, current, next) {
  if (!isDeepStrictEqual(current, await cnb.read(TAG, FILE, LIMIT)))
    throw new Error('备份期间 CNB 已被其他操作修改，请先核对');
  await publish(cnb, next);
}

async function prune(backup, log) {
  try { await backup.prune(); }
  catch { log('::warning::名单已保存，旧快照清理失败，下次操作时重试'); }
}

export async function manage({ cnb, backup, inputs, run, attempt, today, seed, log = console.log }) {
  if (!/^\d+$/.test(run) || !/^\d+$/.test(attempt)) throw new Error('缺少工作流运行编号');
  const form = Object.fromEntries(Object.entries(inputs).map(([k, v]) => [k, (v ?? '').trim()]));
  const { mode, snapshot, ...fields } = form;
  const restore = mode === '恢复备份', init = mode === '初始化', only = mode === '仅备份';
  if ((restore || only || init) && (Object.values(fields).some(Boolean) || restore !== !!snapshot))
    throw new Error('备份、初始化时请留空其他字段，恢复时只填完整备份文件名');

  const name = `donors-${run}.json`;
  const current = await cnb.read(TAG, FILE, LIMIT);
  await backup.load();
  const [last, previous] = backup.files;
  // 重跑绝不重新应用表单。只允许补传本次已核对的快照，且线上仍须是原来的版本。
  if (attempt !== '1') {
    if (last?.name !== name) throw new Error('不会重新录入旧任务。请核对 CNB 后使用新表单');
    const latest = await backup.read(last);
    if (current?.equals(latest)) log('该快照已同步，无需重复操作');
    else {
      if (only || !current || !previous || !(await backup.read(previous)).equals(current))
        throw new Error('CNB 与原名单不符，请核对后使用恢复备份');
      await replace(cnb, current, latest);
      log(`已补传 ${name}，共 ${validate(latest)} 笔`);
    }
    return prune(backup, log);
  }

  let online;
  if (current) {
    try { online = parse(current); }
    catch (e) { if (!restore) throw e; } // 只允许用明确指定的有效备份修复损坏的名单
  } else if (!restore && !init) {
    throw new Error('CNB 名单不存在。请从草稿恢复，全新部署才使用初始化');
  }

  let next, id, latest;
  if (init) {
    const initial = parse(seed);
    if (last || (online && !includesAll(initial, online)))
      throw new Error('已有备份或线上有其他记录，不能从内置名单初始化');
    next = encode(initial, today);
  } else if (restore) {
    const saved = await backup.read(backup.files.find(f => f.name === snapshot));
    next = encode(parse(saved), today, online?.updated_at);
  } else if (only) {
    next = current;
  } else {
    // 日常增删改必须以最近一次已核对的名单为起点。
    if (last) latest = await backup.read(last);
    if (latest && !latest.equals(current))
      throw new Error(`CNB 与最新快照 ${last.name} 不同，请核对上次运行。可恢复备份，或确认以 CNB 为准后选择仅备份`);
    if (!latest && !includesAll(online, parse(seed)))
      throw new Error('首次录入发现 CNB 缺少内置记录，请核对后再初始化或仅备份');
    id = edit(online, form, today);
    next = encode(online, today);
  }

  // 首次迁移和手动恢复前保留原件。新快照回读成功后才允许变更 CNB。
  const changed = !current?.equals(next);
  if (changed && online && !latest)
    await backup.save(`donors-${run}-before.json`, current);
  if (!latest?.equals(next)) {
    await backup.save(name, next);
    log(`GitHub 草稿已备份并核对 ${name}`);
  }
  if (changed && !only) await replace(cnb, current, next);
  log(`${mode}完成${id ? '，记录 ID ' + id : ''}，共 ${validate(next)} 笔`);
  await prune(backup, log);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const env = process.env;
  if (env.GITHUB_EVENT_NAME !== 'workflow_dispatch' || env.GITHUB_REF !== 'refs/heads/main')
    throw new Error('只允许在 main 手动运行');
  if (!env.CNB_REPO || !env.CNB_TOKEN) throw new Error('请配置 CNB_REPO 和 CNB_TOKEN');
  await manage({
    cnb: new Cnb({ repo: env.CNB_REPO, token: env.CNB_TOKEN, fetch }),
    backup: new DonorBackup({ repo: env.GITHUB_REPOSITORY, token: env.GITHUB_TOKEN, fetch }),
    inputs: JSON.parse(readFileSync(env.GITHUB_EVENT_PATH, 'utf8')).inputs,
    run: env.GITHUB_RUN_ID, attempt: env.GITHUB_RUN_ATTEMPT, today: beijingDate(Date.now()),
    seed: readFileSync(new URL('../../data/donors.json', import.meta.url))
  });
}
