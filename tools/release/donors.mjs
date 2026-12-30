// data/donors.json 是唯一手工维护的文件。提交前可在本地运行 node tools/release/donors.mjs。
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { Cnb } from './lib/cnb.mjs';

function check(ok, reason) {
  if (!ok) throw new Error(`donors.json: ${reason}`);
}
function date(s) {
  if (typeof s !== 'string' || !/^[1-9]\d{3}-\d{2}-\d{2}$/.test(s)) return false;
  const t = Date.parse(s);
  return Number.isFinite(t) && new Date(t).toISOString().slice(0, 10) === s;
}
const number = n => Number.isInteger(n) && n > 0 && n <= 0xffffffff;
const fields = (o, keys) => o && typeof o === 'object' && Object.keys(o).every(k => keys.includes(k));
const text = (s, max) => typeof s === 'string' && s.trim() && !/\p{Cc}/u.test(s) && [...s].length <= max;

export function validate(bytes) {
  check(bytes.length <= 1 << 20, '文件不能超过 1 MiB');
  const doc = JSON.parse(new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes));
  check(fields(doc, ['version', 'updated_at', 'donations']) && doc.version === 1 && Array.isArray(doc.donations), '检查版本和字段');
  check(date(doc.updated_at), 'updated_at 应为 YYYY-MM-DD');
  const ids = new Set();
  for (const [i, d] of doc.donations.entries()) {
    const row = `第 ${i + 1} 笔`;
    check(fields(d, ['id', 'name', 'amount', 'date', 'donor_id', 'github', 'message']), row + ' 包含未知字段');
    check(number(d.id) && !ids.has(d.id), row + ' id 重复或无效');
    ids.add(d.id);
    check(number(d.amount), row + ' amount 应为正整数，单位分');
    check(date(d.date) && d.date <= doc.updated_at, row + ' 日期无效或晚于 updated_at');
    for (const [key, max] of [['name', 48], ['message', 160], ['donor_id', 64]]) {
      if (key in d) check(text(d[key], max), `${row} ${key} 应为 1–${max} 个字符的单行文字`);
    }
    if ('github' in d) check(typeof d.github === 'string' && /^[a-zA-Z0-9-]{1,39}$/.test(d.github), row + ' github 应为用户名');
    check(d.name || (!d.github && !d.donor_id), row + ' 匿名记录请去掉 github 和 donor_id');
  }
  return ids.size;
}

export async function publish(cnb, bytes) {
  validate(bytes);
  return cnb.put('donors-v1', 'donors.json', bytes, {
    over: true, info: { name: '捐赠感谢榜', body: '由 GitHub 上的 data/donors.json 自动同步。' }
  });
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const bytes = readFileSync(new URL('../../data/donors.json', import.meta.url));
  if (process.argv.includes('--publish')) {
    const { CNB_REPO: repo, CNB_TOKEN: token } = process.env;
    check(repo && token, '缺少 CNB_REPO 或 CNB_TOKEN');
    const changed = await publish(new Cnb({ repo, token, fetch }), bytes);
    console.log(changed ? 'CNB 已同步并校验' : 'CNB 已是最新');
  } else {
    console.log(`通过校验，共 ${validate(bytes)} 笔捐赠`);
  }
}
