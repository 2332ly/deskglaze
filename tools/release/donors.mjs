// 客户端 v1 格式。仓库中的文件仅作内置名单，线上维护入口见 donors-action.mjs。
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

export const TAG = 'donors-v1', FILE = 'donors.json', LIMIT = 1 << 20;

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
const text = (s, max) => typeof s === 'string' && s.trim() && s.isWellFormed() && !/\p{Cc}/u.test(s) && [...s].length <= max;

export function parse(bytes) {
  check(bytes.length <= LIMIT, '文件不能超过 1 MiB');
  let doc;
  try { doc = JSON.parse(new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes)); }
  catch { throw new Error('donors.json: 无效的 UTF-8 或 JSON'); }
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
  return doc;
}

export const validate = bytes => parse(bytes).donations.length;

// 只拼十进制数字，避免浮点乘法舍入（例如 0.29 元）。
function cents(value) {
  const m = /^(\d+)(?:\.(\d{1,2}))?$/.exec(value);
  check(m, '请按元填写金额，最多两位小数');
  const amount = Number(m[1] + (m[2] ?? '').padEnd(2, '0'));
  check(number(amount), '金额应在 0.01 至 42949672.95 元之间');
  return amount;
}

export function edit(doc, form, today) {
  const { mode, id, amount, date: day, snapshot, ...optional } = form;
  check(['新增', '修改', '删除'].includes(mode) && !snapshot, '检查操作及备份文件名');
  const rows = doc.donations;
  let row;
  if (mode === '新增') {
    check(!id, '新增时无需填写记录 ID');
    row = { id: rows.reduce((max, d) => Math.max(max, d.id), 0) + 1, date: today };
    rows.push(row);
  } else {
    const index = rows.findIndex(d => String(d.id) === id);
    check(index >= 0, '找不到该记录 ID');
    row = rows[index];
    if (mode === '删除') {
      check(!amount && !day && !Object.values(optional).some(Boolean), '删除时只填记录 ID');
      rows.splice(index, 1);
      return row.id;
    }
  }
  check(mode === '新增' || amount || day || Object.values(optional).some(Boolean), '请填写要修改的字段');
  if (mode === '新增' || amount) row.amount = cents(amount);
  if (day) row.date = day;
  check(date(row.date) && row.date <= today, '请填写有效收款日期，不能晚于今天');
  for (const key of ['name', 'message', 'github', 'donor_id']) {
    const value = optional[key];
    if (mode === '修改' && value === '-') delete row[key];
    else if (value) row[key] = value;
  }
  return row.id;
}

export function encode(doc, today, previous = '') {
  // 恢复旧快照时也不能让 updated_at 倒退，否则已缓存新名单的客户端会拒收。
  doc.updated_at = [doc.updated_at, today, previous].sort().at(-1);
  const bytes = Buffer.from(JSON.stringify(doc, null, 2) + '\n');
  validate(bytes);
  return bytes;
}

export async function publish(cnb, bytes) {
  validate(bytes);
  return cnb.put(TAG, FILE, bytes, {
    over: true, info: { name: '捐赠感谢榜', body: '由 donors 工作流维护，客户端读取的固定入口。' }
  });
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  check(process.argv.length === 2, '已停用从仓库发布，请使用 donors 工作流表单');
  const bytes = readFileSync(new URL('../../data/donors.json', import.meta.url));
  console.log(`内置名单通过校验，共 ${validate(bytes)} 笔捐赠`);
}
