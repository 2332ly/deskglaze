import { test } from 'node:test';
import assert from 'node:assert/strict';
import { validate } from './donors.mjs';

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
