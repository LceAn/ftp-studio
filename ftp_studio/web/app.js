/* FTP Studio 前端逻辑 */
const $ = (id) => document.getElementById(id);
const api = async (path, opts = {}) => {
  const r = await fetch(path, opts);
  if (!r.ok) {
    let msg = r.statusText;
    try { msg = (await r.json()).detail || msg; } catch (_) {}
    throw new Error(msg);
  }
  return r.json().catch(() => null);
};
const post = (path, body) => api(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body ?? {}) });
const put = (path, body) => api(path, { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body ?? {}) });
const del = (path) => api(path, { method: 'DELETE' });

function toast(msg, type = '') {
  const t = $('toast');
  t.textContent = msg;
  t.className = 'toast show ' + type;
  clearTimeout(t._timer);
  t._timer = setTimeout(() => t.className = 'toast', 2800);
}

function fmtBytes(n) {
  if (!n || n < 0) return '0 B';
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  const i = Math.min(Math.floor(Math.log(n) / Math.log(1024)), u.length - 1);
  return (n / Math.pow(1024, i)).toFixed(i ? 1 : 0) + ' ' + u[i];
}
function fmtUptime(s) {
  if (!s) return '—';
  s = Math.floor(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  return h ? `${h}h ${m}m` : m ? `${m}m ${sec}s` : `${sec}s`;
}
function esc(s) {
  return String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

/* ---------- 导航 ---------- */
const TITLES = {
  dashboard: ['概览', '服务器实时状态与传输统计'],
  connections: ['连接管理', '查看活动连接与安全封禁'],
  users: ['用户与目录', '管理账号、权限和共享目录'],
  logs: ['日志', '实时事件流与审计记录'],
  settings: ['设置', '服务器参数与数据管理'],
};
document.querySelectorAll('.nav-item').forEach(btn => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('.nav-item').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    document.querySelectorAll('.view').forEach(v => v.classList.remove('active'));
    $('view-' + btn.dataset.view).classList.add('active');
    const [title, sub] = TITLES[btn.dataset.view];
    $('pageTitle').textContent = title;
    $('pageSub').textContent = sub;
    if (btn.dataset.view === 'connections') loadConnections();
    if (btn.dataset.view === 'users') loadUsers();
    if (btn.dataset.view === 'settings') loadSettings();
  });
});

/* ---------- 主题 ---------- */
function applyTheme(theme) {
  document.documentElement.setAttribute('data-theme', theme);
  $('themeBtn').textContent = theme === 'dark' ? '◐' : '◑';
}
$('themeBtn').addEventListener('click', async () => {
  const next = document.documentElement.getAttribute('data-theme') === 'dark' ? 'light' : 'dark';
  applyTheme(next);
  try { await put('/api/settings', { ui: { theme: next } }); } catch (_) {}
});

/* ---------- 状态 ---------- */
let state = { running: false };
function renderStatus(s) {
  state = s;
  const on = !!s.running;
  $('sideDot').classList.toggle('on', on);
  $('sideStatus').textContent = on ? '运行中' : '未运行';
  $('statusPill').classList.toggle('on', on);
  $('statusText').textContent = on ? '运行中' : '未运行';
  $('heroState').textContent = on ? '运行中' : '已停止';
  $('heroMeta').textContent = on ? `已服务 ${fmtUptime(s.uptime)} · ${s.connections} 个活动连接` : '点击左侧「启动服务」开始';
  $('ringLabel').textContent = on ? 'ON' : 'OFF';
  $('ringFg').style.strokeDashoffset = on ? '0' : '327';
  $('powerBtn').classList.toggle('stop', on);
  $('powerText').textContent = on ? '停止服务' : '启动服务';
  $('powerIcon').textContent = on ? '■' : '▶';
  $('kpiConn').textContent = s.connections ?? 0;
  $('kpiDown').textContent = fmtBytes(s.stats?.bytes_out);
  $('kpiUp').textContent = fmtBytes(s.stats?.bytes_in);
  $('kpiUptime').textContent = fmtUptime(s.uptime);
  $('navConn').textContent = s.connections ?? 0;
  $('epHost').textContent = _settings?.server?.host ?? '—';
  $('epPort').textContent = _settings?.server?.port ?? '—';
  $('epPassive').textContent = _settings?.server?.passive_ports || '默认';
  $('epConfig').textContent = s.config_path ?? '—';
  $('epConfig').title = s.config_path ?? '';
}
async function loadStatus() {
  try { renderStatus(await api('/api/status')); } catch (e) { toast(e.message, 'err'); }
}
$('powerBtn').addEventListener('click', async () => {
  const btn = $('powerBtn');
  btn.disabled = true;
  try {
    if (state.running) { await post('/api/server/stop'); toast('服务已停止', 'ok'); }
    else { await post('/api/server/start'); toast('服务已启动', 'ok'); }
    await loadStatus();
  } catch (e) { toast(e.message, 'err'); }
  finally { btn.disabled = false; }
});

/* ---------- 事件流 ---------- */
const ICONS = { connect: '↘', disconnect: '↖', login: '✓', login_failed: '✕', logout: '○', transfer: '⇄', server: '⏻', security: '⚠', error: '!', warning: '⚠', hello: '·' };
const LABELS = { connect: '连接', disconnect: '断开', login: '登录', login_failed: '登录失败', logout: '登出', transfer: '传输', server: '服务', security: '安全', error: '错误', warning: '警告', hello: '' };
function pushActivity(ev) {
  const box = $('activity');
  if (box.querySelector('.empty-state')) box.innerHTML = '';
  const el = document.createElement('div');
  el.className = 'act-item';
  const icon = ICONS[ev.type] || '·';
  let text = '';
  switch (ev.type) {
    case 'connect': text = `新连接 <b>${esc(ev.ip)}</b>`; break;
    case 'disconnect': text = `连接断开 <b>${esc(ev.ip)}</b>`; break;
    case 'login': text = `<b>${esc(ev.user)}</b> 登录成功 · ${esc(ev.ip)}`; break;
    case 'login_failed': text = `登录失败 <b>${esc(ev.user)}</b> · ${esc(ev.ip)}`; break;
    case 'transfer': text = `${ev.kind === 'upload' ? '上传' : '下载'} <b>${esc(ev.file?.split(/[\\/]/).pop())}</b> · ${fmtBytes(ev.size)}`; break;
    case 'server': text = esc(ev.message); break;
    case 'progress':
      text = `${ev.transfer?.direction === 'upload' ? '上传' : '下载'} <b>${esc(ev.transfer?.file?.split(/[\\/]/).pop())}</b> · ${fmtBytes(ev.transfer?.speed)}/s`;
      break;
    case 'security': text = `<b>安全</b> ${esc(ev.message)}`; break;
    case 'error': case 'warning': text = esc(ev.message); break;
    default: text = esc(JSON.stringify(ev).slice(0, 100));
  }
  el.innerHTML = `<span class="act-time">${esc(ev.ts)}</span><span class="act-icon">${icon}</span><span class="act-text">${text}</span>`;
  box.insertBefore(el, box.firstChild);
  while (box.children.length > 60) box.removeChild(box.lastChild);
  if (ev.type === 'connect' || ev.type === 'disconnect' || ev.type === 'login' || ev.type === 'login_failed' || ev.type === 'transfer') {
    loadStatus();
  }
}
/* ---------- 实时传输进度 ---------- */
const activeTransfers = new Map();
function renderTransfers() {
  const box = $('transferList');
  const list = [...activeTransfers.values()];
  $('transferCount').textContent = list.length + ' 个进行中';
  if (!list.length) {
    box.innerHTML = '<div class="empty-state">暂无传输任务 — 上传或下载文件时这里会显示进度</div>';
    return;
  }
  box.innerHTML = list.map(t => {
    const up = t.direction === 'upload';
    const name = esc(t.file?.split(/[\\/]/).pop() || '未知文件');
    const known = t.total > 0;
    const pct = known ? Math.min(t.percent || 0, 100) : 0;
    const pctText = known ? `${pct.toFixed(1)}%` : `${fmtBytes(t.transferred)} 已传`;
    return `<div class="transfer-item">
      <div class="transfer-top">
        <div class="transfer-dir ${up ? 'up' : 'down'}">${up ? '↑' : '↓'}</div>
        <div class="transfer-name" title="${esc(t.file)}">${name}</div>
        <div class="transfer-meta">${esc(t.user || '-')}@${esc(t.ip)}</div>
        <div class="transfer-speed">${fmtBytes(t.speed)}/s</div>
      </div>
      <div class="progress-track"><div class="progress-fill ${up ? 'up' : ''} ${known ? '' : 'indeterminate'}" style="width:${pct}%"></div></div>
      <div class="transfer-bottom"><span>${pctText}</span><span>${fmtBytes(t.transferred)}${known ? ' / ' + fmtBytes(t.total) : ''}</span></div>
    </div>`;
  }).join('');
}
function handleProgress(ev) {
  const t = ev.transfer;
  if (!t) return;
  if (t.done) {
    activeTransfers.delete(t.id);
  } else {
    activeTransfers.set(t.id, t);
  }
  renderTransfers();
}

function pushLog(ev) {
  const box = $('logbox');
  const el = document.createElement('div');
  el.className = 'log-line';
  let msg = ev.message || '';
  if (ev.user) msg = `user=${ev.user} ip=${ev.ip || '-'} ${msg}`;
  else if (ev.ip) msg = `ip=${ev.ip} ${msg}`;
  else if (ev.kind) msg = `${ev.kind} ${ev.file || ''} ${fmtBytes(ev.size)}`;
  el.innerHTML = `<span class="log-ts">${esc(ev.ts)}</span><span class="log-kind k-${esc(ev.type)}">${esc(LABELS[ev.type] || ev.type)}</span><span class="log-msg">${esc(msg)}</span>`;
  box.appendChild(el);
  while (box.children.length > 600) box.removeChild(box.firstChild);
  box.scrollTop = box.scrollHeight;
}
function connectEvents() {
  const es = new EventSource('/api/events');
  es.onmessage = (e) => {
    try {
      const ev = JSON.parse(e.data);
      if (ev.type === 'hello') return;
      if (ev.type === 'progress') { handleProgress(ev); return; }
      pushActivity(ev);
      pushLog(ev);
    } catch (_) {}
  };
  es.onerror = () => {};
}
$('clearLog').addEventListener('click', () => { $('logbox').innerHTML = ''; });

/* ---------- 连接 ---------- */
async function loadConnections() {
  try {
    const [conns, status] = await Promise.all([api('/api/connections'), api('/api/status')]);
    const body = $('connBody');
    if (!conns.length) { body.innerHTML = '<tr><td colspan="4" class="empty-state">暂无活动连接</td></tr>'; }
    else {
      body.innerHTML = conns.map(c => `<tr><td class="mono">${esc(c.user || '<未登录>')}</td><td class="mono">${esc(c.ip)}</td><td><span class="tag blue">${esc(c.command)}</span></td><td>${c.duration}s</td></tr>`).join('');
    }
    const bans = status.banned || [];
    $('banList').innerHTML = bans.length
      ? bans.map(b => `<div class="act-item"><span class="act-icon">⚠</span><span class="act-text"><b class="mono">${esc(b.ip)}</b> 封禁至 ${esc(b.until)}</span></div>`).join('')
      : '<div class="empty-state">无封禁 IP</div>';
  } catch (e) { toast(e.message, 'err'); }
}
$('refreshConn').addEventListener('click', loadConnections);

/* ---------- 用户 ---------- */
let users = [];
let settings = null;
let _settings = null;
const PERMS = [
  ['e', '进入目录'], ['l', '列出文件'], ['r', '下载文件'], ['a', '追加文件'],
  ['d', '删除文件'], ['f', '重命名'], ['m', '创建目录'], ['w', '上传文件'],
];
async function loadUsers() {
  try {
    users = await api('/api/users');
    const body = $('userBody');
    if (!users.length) { body.innerHTML = '<tr><td colspan="5" class="empty-state">暂无用户，点击「新建用户」添加</td></tr>'; return; }
    body.innerHTML = users.map(u => {
      const dirs = u.directories.length ? u.directories.map(d => `<span class="tag">${esc(d)}</span>`).join(' ') : '<span class="muted">未配置</span>';
      const permTags = PERMS.filter(([k]) => u.permissions.includes(k)).map(([k]) => k).join('');
      return `<tr>
        <td><b>${esc(u.username)}</b>${u.description ? `<div class="muted">${esc(u.description)}</div>` : ''}</td>
        <td>${dirs}</td>
        <td><code class="mono" style="color:var(--accent)">${esc(permTags)}</code></td>
        <td><span class="tag ${u.disabled ? 'red' : 'green'}">${u.disabled ? '已禁用' : '正常'}</span></td>
        <td><div class="row-actions"><button class="btn-mini" onclick="editUser('${u.id}')">编辑</button><button class="btn-mini danger" onclick="removeUser('${u.id}')">删除</button></div></td>
      </tr>`;
    }).join('');
  } catch (e) { toast(e.message, 'err'); }
}
window.editUser = (id) => openUserModal(users.find(u => u.id === id));
window.removeUser = async (id) => {
  if (!confirm('确定删除这个用户？')) return;
  try { await del('/api/users/' + id); toast('已删除', 'ok'); loadUsers(); } catch (e) { toast(e.message, 'err'); }
};

let editingId = null, editDirs = [];
function renderDirs() {
  $('dirList').innerHTML = editDirs.length
    ? editDirs.map((d, i) => `<div class="dir-item"><span>${esc(d)}${i === 0 ? ' <span class="tag green">主目录</span>' : ''}</span><button class="btn-mini danger" onclick="removeDir(${i})">✕</button></div>`).join('')
    : '<div class="muted" style="font-size:12px">尚未添加共享目录</div>';
}
window.removeDir = (i) => { editDirs.splice(i, 1); renderDirs(); };
function renderPerms(selected) {
  $('permGrid').innerHTML = PERMS.map(([k, label]) => `<label class="perm-item"><input type="checkbox" value="${k}" ${selected.includes(k) ? 'checked' : ''}>${label}</label>`).join('');
}
function openUserModal(user) {
  editingId = user?.id || null;
  $('modalTitle').textContent = user ? '编辑用户' : '新建用户';
  $('uName').value = user?.username || '';
  $('uPass').value = '';
  $('pwdHint').textContent = user ? '留空表示不修改密码' : '至少 6 位';
  $('uDisabled').checked = user?.disabled || false;
  editDirs = [...(user?.directories || [])];
  renderDirs();
  renderPerms(user?.permissions || 'elradfmw');
  $('userModal').classList.add('show');
}
$('addUserBtn').addEventListener('click', () => openUserModal(null));
$('closeModal').addEventListener('click', () => $('userModal').classList.remove('show'));
$('cancelUser').addEventListener('click', () => $('userModal').classList.remove('show'));
$('addDirBtn').addEventListener('click', () => {
  const v = $('newDir').value.trim();
  if (!v) return;
  editDirs.push(v); $('newDir').value = ''; renderDirs();
});
$('saveUser').addEventListener('click', async () => {
  const username = $('uName').value.trim();
  const password = $('uPass').value;
  if (!username) return toast('请输入用户名', 'err');
  if (!editingId && password.length < 6) return toast('密码至少 6 位', 'err');
  const permissions = [...$('permGrid').querySelectorAll('input:checked')].map(x => x.value).join('');
  const payload = { username, directories: editDirs, permissions, disabled: $('uDisabled').checked, description: '' };
  if (password) payload.password = password;
  try {
    if (editingId) await put('/api/users/' + editingId, payload);
    else await post('/api/users', payload);
    $('userModal').classList.remove('show');
    toast('已保存', 'ok');
    loadUsers(); loadStatus();
  } catch (e) { toast(e.message, 'err'); }
});

/* 目录浏览弹窗 */
let dirCallback = null;
async function openDirBrowser(cb) {
  dirCallback = cb;
  $('dirModal').classList.add('show');
  await browseDir('');
}
async function browseDir(path) {
  try {
    const data = await api('/api/fs/list?path=' + encodeURIComponent(path));
    $('dirPath').textContent = data.current;
    $('dirPath').dataset.path = data.current;
    $('dirItems').innerHTML = `<div class="dir-row" data-path="${esc(data.parent)}">📁 ..</div>` +
      data.items.map(i => `<div class="dir-row" data-path="${esc(i.path)}">📁 ${esc(i.name)}</div>`).join('');
    $('dirItems').querySelectorAll('.dir-row').forEach(row => {
      row.addEventListener('dblclick', () => browseDir(row.dataset.path));
    });
  } catch (e) { toast(e.message, 'err'); }
}
$('pickDir').addEventListener('click', () => openDirBrowser(p => {
  if (!editDirs.includes(p)) { editDirs.push(p); renderDirs(); }
  $('dirModal').classList.remove('show');
}));
$('closeDirModal').addEventListener('click', () => $('dirModal').classList.remove('show'));
$('cancelDir').addEventListener('click', () => $('dirModal').classList.remove('show'));
$('chooseDir').addEventListener('click', () => {
  const p = $('dirPath').dataset.path;
  if (dirCallback) dirCallback(p);
  $('dirModal').classList.remove('show');
});

/* ---------- 设置 ---------- */
async function loadSettings() {
  try {
    settings = await api('/api/settings');
    _settings = settings;
    const s = settings.server;
    $('setHost').value = s.host;
    $('setPort').value = s.port;
    $('setPassive').value = s.passive_ports || '';
    $('setMaxConn').value = s.max_connections;
    $('setMaxPerIp').value = s.max_connections_per_ip;
    $('setTimeout').value = s.idle_timeout;
    $('setAnon').checked = s.allow_anonymous;
    $('setActive').checked = s.active_mode;
    $('setBanner').value = s.banner;
    $('setTheme').value = settings.ui.theme;
    $('setAutoStart').checked = settings.ui.auto_start;
    applyTheme(settings.ui.theme);
    renderStatus(state);
  } catch (e) { toast(e.message, 'err'); }
}
$('saveSettings').addEventListener('click', async () => {
  const payload = {
    server: {
      host: $('setHost').value.trim() || '0.0.0.0',
      port: parseInt($('setPort').value) || 2121,
      passive_ports: $('setPassive').value.trim(),
      max_connections: parseInt($('setMaxConn').value) || 0,
      max_connections_per_ip: parseInt($('setMaxPerIp').value) || 0,
      idle_timeout: parseInt($('setTimeout').value) || 300,
      allow_anonymous: $('setAnon').checked,
      active_mode: $('setActive').checked,
      banner: $('setBanner').value.trim() || 'FTP Studio ready.',
    },
    ui: { theme: $('setTheme').value, auto_start: $('setAutoStart').checked },
  };
  try {
    await put('/api/settings', payload);
    applyTheme(payload.ui.theme);
    toast('设置已保存并生效', 'ok');
    await loadSettings(); await loadStatus();
  } catch (e) { toast(e.message, 'err'); }
});
$('backupBtn').addEventListener('click', () => { window.location.href = '/api/backup'; });
$('restoreInput').addEventListener('change', async (e) => {
  const f = e.target.files[0];
  if (!f) return;
  try {
    const data = JSON.parse(await f.text());
    await post('/api/restore', data);
    toast('配置已恢复', 'ok');
    await loadSettings(); await loadUsers(); await loadStatus();
  } catch (err) { toast('恢复失败: ' + err.message, 'err'); }
  e.target.value = '';
});

/* ---------- 启动 ---------- */
(async function init() {
  await loadSettings();
  await loadStatus();
  connectEvents();
  const history = await api('/api/events/history?limit=60').catch(() => []);
  history.forEach(ev => { pushLog(ev); });
  const active = await api('/api/transfers').catch(() => []);
  active.forEach(t => activeTransfers.set(t.id, t));
  renderTransfers();
})();
