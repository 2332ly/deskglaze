// 在 readme-stats 分支的工作目录运行。首次回填按现存 Star/Fork 的时间汇总，
// 之后每天记录 GitHub 实际总数，同一天重复运行只替换当天的快照。
import { readFileSync, writeFileSync } from 'node:fs';

const { stargazers_count, forks_count } = JSON.parse(readFileSync(0, 'utf8'));
const today = new Date().toISOString().slice(0, 10);
const [header, ...lines] = readFileSync('history.csv', 'utf8').trim().split(/\r?\n/);
if (header !== 'date,stars,forks') throw new Error('Unexpected history.csv header');
if (lines.at(-1)?.startsWith(today + ',')) lines.pop();
lines.push([today, stargazers_count, forks_count].join(','));

const rows = lines.map((line, i) => {
  const [date, stars, forks] = line.split(',');
  const time = Date.parse(date);
  if (!/^\d{4}-\d\d-\d\d,\d+,\d+$/.test(line) || !Number.isFinite(time) ||
      new Date(time).toISOString().slice(0, 10) !== date || (i && date <= lines[i - 1].slice(0, 10))) {
    throw new Error(`Invalid history.csv row ${i + 2}`);
  }
  return { date, time, stars: Number(stars), forks: Number(forks) };
});

function chart(data) {
  const first = data[0], last = data.at(-1);
  const format = n => n.toLocaleString('en-US');
  const x = time => Math.round(72 + 848 * (time - first.time) / (last.time - first.time || 1));
  // 两条曲线共用从零开始的刻度，横坐标按实际日期间隔排列。
  const peak = Math.max(1, ...data.map(d => Math.max(d.stars, d.forks)));
  const unit = Math.max(1, 10 ** Math.floor(Math.log10(peak / 4)));
  const step = Math.ceil(peak / (4 * unit)) * unit;
  const y = n => Math.round(300 - 216 * n / (4 * step));
  const grid = [0, 1, 2, 3, 4].map(i => `
    <path d="M72 ${y(i * step)}H920" stroke="currentColor" opacity=".2" stroke-dasharray="4 5"/>
    <text x="58" y="${y(i * step) + 5}" text-anchor="end">${format(i * step)}</text>`).join('');
  const day = 86400000;
  const span = (last.time - first.time) / day;
  const ticks = Math.min(span < 365 ? 7 : 5, span);
  const dates = Array.from({ length: ticks + 1 }, (_, i) => {
    const time = first.time + Math.round(span * i / (ticks || 1)) * day;
    const date = new Date(time).toISOString().slice(0, 10);
    return `<text x="${x(time)}" y="332" text-anchor="middle">${span < 365 ? date.slice(5) : date.slice(0, 7)}</text>`;
  }).join('\n    ');

  function series(key) {
    const points = data.map(d => `${x(d.time)},${y(d[key])}`).join(' ');
    return `
    <g class="${key}">
      <polygon points="72,300 ${points} 920,300" fill="url(#${key})"/>
      <polyline points="${points}" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linejoin="round" stroke-linecap="round"/>
      <circle cx="${x(last.time)}" cy="${y(last[key])}" r="11" opacity=".16"/>
      <circle cx="${x(last.time)}" cy="${y(last[key])}" r="5"/>
    </g>`;
  }

  return `<svg xmlns="http://www.w3.org/2000/svg" width="960" height="356" viewBox="0 0 960 356" role="img" aria-labelledby="title">
  <title id="title">DeskGlaze · ${last.stars} stars · ${last.forks} forks · ${last.date} UTC</title>
  <style>
    svg { font: 16px 'Segoe UI', Arial, sans-serif; color: #536882; fill: currentColor }
    .panel { fill: #f7faff; stroke: #dae5f1 }
    .stars { color: #2563db; fill: currentColor }
    .forks { color: #008273; fill: currentColor }
    .count { font-size: 25px; font-weight: 700 }
    @media (prefers-color-scheme: dark) {
      svg { color: #a4b6cd }
      .panel { fill: #111c2c; stroke: #2a3a50 }
      .stars { color: #75afff }
      .forks { color: #48dcc2 }
    }
  </style>
  <defs>
    ${['stars', 'forks'].map(key => `<linearGradient id="${key}" class="${key}" x2="0" y2="1">
      <stop stop-color="currentColor" stop-opacity=".19"/>
      <stop offset="1" stop-color="currentColor" stop-opacity=".01"/>
    </linearGradient>`).join('\n    ')}
  </defs>
  <rect class="panel" x=".5" y=".5" width="959" height="355" rx="20"/>
  <g class="stars">
    <path transform="translate(36 29)" d="M12 0 15.6 7.5 24 9 18 15 19.4 23.4 12 19.4 4.6 23.4 6 15 0 9 8.4 7.5Z"/>
    <text x="72" y="49">Stars<tspan class="count" dx="10">${format(last.stars)}</tspan></text>
  </g>
  <g class="forks">
    <g transform="translate(252 29)" stroke="currentColor" stroke-width="2.4" fill="none">
      <circle cx="4" cy="4" r="3"/><circle cx="20" cy="4" r="3"/><circle cx="12" cy="20" r="3"/>
      <path d="M4 7V9Q4 12 7 12H17Q20 12 20 9V7M12 12V17"/>
    </g>
    <text x="288" y="49">Forks<tspan class="count" dx="10">${format(last.forks)}</tspan></text>
  </g>
  <text x="920" y="47" text-anchor="end">${first.date} – ${last.date} UTC</text>
  <g>${grid}
    ${dates}
  </g>${series('stars')}${series('forks')}
</svg>\n`;
}

writeFileSync('trends.svg', chart(rows));
writeFileSync('history.csv', [header, ...lines].join('\n') + '\n');
