// GitHub 草稿只供维护者恢复名单。按 release ID 管理附件，绝不发布草稿或创建 Git 提交。
import { GitHub } from './lib/github.mjs';
import { Fail, HOSTS, once, pull, retry } from './lib/net.mjs';
import { REPO, sha } from './lib/util.mjs';
import { LIMIT, validate } from './donors.mjs';

const TAG = 'donors-backup-v1', TITLE = '捐赠感谢榜备份（请勿发布）';
const snapshot = /^donors-\d+(-before)?\.json$/;
const validId = id => Number.isSafeInteger(id) && id > 0;

export class DonorBackup {
  constructor({ repo, token, fetch, pause = 1000 }) {
    if (!REPO.test(repo) || !token) throw new Error('缺少 GitHub 仓库或令牌');
    this.gh = new GitHub({ token, fetch, pause });
    this.path = `/repos/${repo}/releases`;
    this.files = [];
  }

  async request(path, { method = 'GET', body, download = false, upload } = {}) {
    const url = upload ?? `https://api.github.com${this.path}${path}`;
    const headers = { Authorization: `Bearer ${this.gh.token}`,
      Accept: download ? 'application/octet-stream' : 'application/vnd.github+json',
      'X-GitHub-Api-Version': '2022-11-28' };
    if (body) headers['Content-Type'] = 'application/json';
    const r = await once(this.gh.fetch, url, { method, headers, body, max: LIMIT });
    if (download && r.status === 302) {
      // 临时下载链接不带 GitHub 令牌。
      return pull(this.gh.fetch, r.headers.get('location'), HOSTS.github, { max: LIMIT, pause: this.gh.pause });
    }
    if (r.status !== (download ? 200 : method === 'DELETE' ? 204 : 201))
      throw new Fail(`GitHub 草稿 ${method} 返回 ${r.status}`, r.status);
    if (download) return r.body;
    if (r.body.length) return JSON.parse(r.body);
  }

  // 按标签查单个发布的接口只返回已发布版本，必须带写权限分页查找草稿。
  async load() {
    for (let page = 1; ; page++) {
      const { json } = await this.gh.api(`${this.path}?per_page=30&page=${page}`);
      for (const release of json) {
        if (release.tag_name !== TAG && release.name !== TITLE) continue;
        if (this.release) throw new Error('捐赠备份草稿不唯一，请核对 Releases');
        this.use(release);
      }
      if (json.length < 30) break;
    }
    if (!this.release) return;
    for (let page = 1; ; page++) {
      const { json } = await this.gh.api(`${this.path}/${this.release.id}/assets?per_page=100&page=${page}`);
      this.files.push(...json.filter(a => snapshot.test(a.name) && a.state === 'uploaded' && validId(a.id)));
      if (json.length < 100) break;
    }
    this.files.sort((a, b) => b.created_at.localeCompare(a.created_at) || b.id - a.id);
  }

  use(release) {
    if (!validId(release.id) || release.draft !== true || release.tag_name !== TAG)
      throw new Error('捐赠备份必须是专用的 GitHub 草稿，请检查是否误发布或更名');
    this.release = release;
  }

  async read(file) {
    if (!file || !validId(file.id) || !snapshot.test(file.name)) throw new Error('找不到指定的捐赠快照');
    const bytes = await retry(() => this.request(`/assets/${file.id}`, { download: true }), this.gh.pause);
    if (bytes.length !== file.size || (file.digest && file.digest !== 'sha256:' + sha(bytes)))
      throw new Error('GitHub 备份长度或摘要不符');
    validate(bytes);
    return bytes;
  }

  async save(name, bytes) {
    validate(bytes);
    if (!snapshot.test(name)) throw new Error('备份文件名不对');
    if (!this.release) {
      this.use(await this.request('', { method: 'POST', body: JSON.stringify({
        tag_name: TAG, name: TITLE, draft: true, body: '仅供 donors 工作流备份和恢复。请保持草稿状态，不要发布。'
      }) }));
    }
    const url = new URL(this.release.upload_url.split('{')[0]);
    if (url.origin !== 'https://uploads.github.com' || !url.pathname.endsWith(`/releases/${this.release.id}/assets`))
      throw new Error('GitHub 草稿上传地址异常');
    url.searchParams.set('name', name);
    const file = await this.request('', { method: 'POST', upload: url.href, body: bytes });
    if (file.name !== name || file.state !== 'uploaded' || !(await this.read(file)).equals(bytes))
      throw new Error('GitHub 草稿备份回读不一致，已停止');
    this.files.unshift(file);
  }

  // 确认新名单已在两端落盘后才轮转，仅清理本工作流命名的快照。
  async prune() {
    for (const file of this.files.slice(10)) await this.request(`/assets/${file.id}`, { method: 'DELETE' });
  }
}
