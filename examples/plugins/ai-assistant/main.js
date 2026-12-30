// Only read files owned by this plugin. No network, tokens, shell, logs or prompt content.
const L = (zh, en) => desk.lang === 'zh' ? zh : en;
const sources = ['codex', 'claude', 'local'];
const states = {
  waiting: [100, 'E7BA', L('待确认', 'Waiting'), '#FF9F0A'],
  error: [95, 'E783', L('失败', 'Failed'), '#FF453A'],
  running: [75, 'E916', L('执行中', 'Running'), '#64D2FF'],
  done: [60, 'E73E', L('完成', 'Done'), '#30D158'],
};
const brief = t => typeof t === 'string' ? t.replace(/[\x00-\x1f]/g, ' ').slice(0, 48).trim() : '';
let signature, tasks = [];
async function read(name) {
  try {
    const data = JSON.parse(await desk.files.readText(name + '.json'));
    const { state, at, progress, used, limit } = data;
    if (!Object.hasOwn(states, state) || !Number.isSafeInteger(at)) return;
    const age = Date.now() - at;
    if (age < -60000 || age > 86400000) return;
    const [priority, icon, status, color] = states[state];
    const text = brief(data.label) || name;
    const sub = status + (state === 'running' && Number.isInteger(progress) && progress >= 0 && progress <= 100 ? ' ' + progress + '%' : '');
    const quota = Number.isFinite(used) && used >= 0 && Number.isFinite(limit) && limit > 0
      ? used + '/' + limit + (brief(data.reset) ? ' · ' + brief(data.reset) : '') : '';
    return {name, at, state, priority, icon, text, sub, color, quota};
  } catch { return undefined; }
}
function render() {
  const pending = tasks.filter(t => t.state === 'running' || desk.storage.get(t.name + '.read') !== t.at);
  const top = pending[0];
  const rows = [{tag:'title', text:L('AI 助手', 'AI assistant'), right:L('最近 24 小时', 'Last 24 hours')}];
  for (const t of tasks) {
    rows.push({tag:'row', text:t.text, right:t.sub, icon:t.icon});
    if (t.quota) rows.push({tag:'row', text:L('用量', 'Usage'), right:t.quota});
    if (pending.includes(t) && t.state !== 'running') rows.push({tag:'button', text:L('标记已读', 'Dismiss'), act:t.name});
  }
  if (!tasks.length) rows.push({tag:'row', text:L('等待本地任务上报', 'Waiting for a local report')});
  desk.panel(rows);
  desk.bar(top ? {icon:top.icon, text:top.text + ' · ' + top.sub, color:top.color, priority:top.priority, compactText:top.sub}
               : {icon:'E99A', text:'AI', priority:10});
  desk.island(top ? {icon:top.icon, text:top.text, sub:top.sub, color:top.color, level:top.priority >= 90 ? 'urgent' : 'active'} : null);
}
desk.on('act', ({act}) => {
  const task = tasks.find(t => t.name === act);
  if (task && task.state !== 'running') {
    desk.storage.set(task.name + '.read', task.at);
    render();
  }
});
async function poll() {
  try {
    const next = (await Promise.all(sources.map(read))).filter(Boolean).sort((a,b) => b.priority - a.priority || b.at - a.at);
    const key = JSON.stringify(next);
    if (signature === key) return;
    tasks = next;
    for (const t of tasks) {
      if (t.state === 'running' || Date.now() - t.at > 60000 || desk.storage.get(t.name + '.alert') === t.at) continue;
      desk.storage.set(t.name + '.alert', t.at);
      desk.notification.show({text:t.text, sub:t.sub, icon:t.icon});
    }
    render();
    signature = key;
  } finally { setTimeout(poll, 4000); }
}
poll();
