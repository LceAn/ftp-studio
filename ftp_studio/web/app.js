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
  shares: ['共享目录', '以目录为主体分配账号与权限'],
  users: ['账号', '管理登录账号（身份与密码）'],
  accounts: ['登录映射', '客户端实际使用的 FTP 登录名'],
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
    if (btn.dataset.view === 'shares') loadShares();
    if (btn.dataset.view === 'users') loadUsers();
    if (btn.dataset.view === 'accounts') loadAccounts();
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
  try {
    await put('/api/settings', { ui: { theme: next } });
    applyTheme(next);
    $('setTheme').value = next;
  } catch (err) { toast(err.message, 'err'); }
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
  $('heroMeta').textContent = on ? `已服务 ${fmtUptime(s.uptime)} · ${s.connections} 个活动连接` : '点击「启动服务」开始';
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

/* ---------- 共享目录（主体） ---------- */
let users = [], shares = [], accounts = [];
let settings = null;
let _settings = null;
const PERM_LABELS = {
  e: '进入', l: '列目录', r: '下载', a: '追加',
  d: '删除', f: '重命名', m: '建目录', w: '上传',
};
const PRESETS = {
  read: 'elr',
  write: 'elradfmw',
  full: 'elradfmw',
};

async function loadShares() {
  try {
    [shares, users] = await Promise.all([api('/api/shares'), api('/api/users')]);
    const grid = $('shareGrid');
    if (!shares.length) {
      grid.innerHTML = '<div class="card"><div class="empty-state">还没有共享目录 — 点下方按钮添加</div><div style="text-align:center;padding-bottom:24px"><button class="btn-primary" onclick="openShareModal(null)">+ 添加共享目录</button></div></div>';
      return;
    }
    grid.innerHTML = shares.map(s => {
      const grants = s.grants.length
        ? s.grants.map(g => `<div class="grant-row"><span class="grant-user">${esc(g.username)}</span><span class="grant-perm" title="${[...g.permissions].map(k=>PERM_LABELS[k]).join(' / ')}">${esc(g.permissions)}</span></div>`).join('')
        : '<div class="muted" style="font-size:12px;padding:8px 0">尚未授权任何账号</div>';
      return `<div class="share-card ${s.enabled ? '' : 'disabled'}">
        <div class="share-head">
          <div class="share-ico">▤</div>
          <div class="share-title">
            <h3>${esc(s.name)} ${s.enabled ? '' : '<span class="tag red">已停用</span>'}</h3>
            <div class="share-path ${s.path_exists ? '' : 'missing'}" title="${esc(s.path)}">${esc(s.path)}${s.path_exists ? '' : '  ⚠ 路径不存在'}</div>
          </div>
        </div>
        <div class="share-body">
          <div class="share-body-label">授权账号 · ${s.grants.length}</div>
          ${grants}
        </div>
        <div class="share-actions">
          <button class="btn-mini" onclick="openShareModal('${s.id}')">编辑授权</button>
          <button class="btn-mini danger" onclick="removeShare('${s.id}')">删除</button>
        </div>
      </div>`;
    }).join('') + '<div class="share-card" style="border-style:dashed;display:grid;place-items:center;min-height:180px"><button class="btn-primary" onclick="openShareModal(null)">+ 添加共享目录</button></div>';
  } catch (e) { toast(e.message, 'err'); }
}
window.removeShare = async (id) => {
  if (!confirm('确定删除这个共享目录？账号授权也会一并移除。')) return;
  try { await del('/api/shares/' + id); toast('已删除', 'ok'); loadShares(); loadStatus(); } catch (e) { toast(e.message, 'err'); }
};

let editingShareId = null;
function renderGrantList() {
  const box = $('grantList');
  if (!users.length) {
    box.innerHTML = '<div class="muted" style="font-size:12px">请先到「账号」页创建账号</div>';
    return;
  }
  box.innerHTML = users.map(u => {
    const g = editGrants.find(x => x.user_id === u.id);
    const perms = g ? g.permissions : '';
    return `<div class="grant-edit">
      <input type="checkbox" id="grant_${u.id}" ${g ? 'checked' : ''} onchange="toggleGrant('${u.id}',this.checked)">
      <span class="name">${esc(u.username)}${u.disabled ? ' <span class="tag red">禁用</span>' : ''}</span>
      <input type="text" id="perm_${u.id}" value="${esc(perms)}" placeholder="elradfmw" ${g ? '' : 'disabled'} title="权限位 e进入 l列目录 r下载 a追加 d删除 f重命名 m建目录 w上传">
    </div>`;
  }).join('') + `<div class="perm-presets" style="margin-top:4px">
    <button class="preset-btn" onclick="applyPreset('read')">只读 elr</button>
    <button class="preset-btn" onclick="applyPreset('write')">读写 elradfmw</button>
    <button class="preset-btn" onclick="applyPreset('none')">清空勾选</button>
  </div>`;
}
let editGrants = [];
window.toggleGrant = (uid, checked) => {
  if (checked) {
    if (!editGrants.find(x => x.user_id === uid)) editGrants.push({ user_id: uid, permissions: 'elradfmw' });
  } else {
    editGrants = editGrants.filter(x => x.user_id !== uid);
  }
  renderGrantList();
};
window.applyPreset = (kind) => {
  if (kind === 'none') { editGrants = []; renderGrantList(); return; }
  editGrants.forEach(g => { g.permissions = PRESETS[kind] || 'elradfmw'; });
  renderGrantList();
};
function collectGrants() {
  return users.filter(u => $('grant_' + u.id)?.checked).map(u => ({
    user_id: u.id,
    permissions: $('perm_' + u.id)?.value.trim() || 'elradfmw',
  }));
}
window.openShareModal = (id) => {
  editingShareId = id;
  const s = shares.find(x => x.id === id);
  $('shareModalTitle').textContent = s ? '编辑共享目录' : '添加共享目录';
  $('sName').value = s?.name || '';
  $('sPath').value = s?.path || '';
  $('sEnabled').checked = s ? s.enabled : true;
  $('sDesc').value = s?.description || '';
  editGrants = s ? s.grants.map(g => ({ user_id: g.user_id, permissions: g.permissions })) : [];
  renderGrantList();
  $('shareModal').classList.add('show');
};
$('closeShareModal').addEventListener('click', () => $('shareModal').classList.remove('show'));
$('cancelShare').addEventListener('click', () => $('shareModal').classList.remove('show'));
$('saveShare').addEventListener('click', async () => {
  const payload = {
    name: $('sName').value.trim(),
    path: $('sPath').value.trim(),
    enabled: $('sEnabled').checked,
    description: $('sDesc').value.trim(),
    grants: collectGrants(),
  };
  if (!payload.name) return toast('请输入显示名称', 'err');
  if (!payload.path) return toast('请输入目录路径', 'err');
  try {
    if (editingShareId) await put('/api/shares/' + editingShareId, payload);
    else await post('/api/shares', payload);
    $('shareModal').classList.remove('show');
    toast('已保存', 'ok');
    loadShares(); loadStatus();
  } catch (e) { toast(e.message, 'err'); }
});

/* ---------- 账号（只管身份） ---------- */
async function loadUsers() {
  try {
    [users, shares] = await Promise.all([api('/api/users'), api('/api/shares')]);
    const body = $('userBody');
    if (!users.length) { body.innerHTML = '<tr><td colspan="5" class="empty-state">暂无账号，点击「新建账号」添加</td></tr>'; return; }
    body.innerHTML = users.map(u => {
      const shareNames = u.shares.length
        ? u.shares.map(s => `<span class="tag">${esc(s.name)}</span>`).join(' ')
        : '<span class="muted">未授权任何目录</span>';
      return `<tr>
        <td><b>${esc(u.username)}</b></td>
        <td><span class="tag ${u.disabled ? 'red' : 'green'}">${u.disabled ? '已禁用' : '正常'}</span></td>
        <td>${shareNames}</td>
        <td class="muted">${esc(u.description || '')}</td>
        <td><div class="row-actions"><button class="btn-mini" onclick="editUser('${u.id}')">编辑</button><button class="btn-mini danger" onclick="removeUser('${u.id}')">删除</button></div></td>
      </tr>`;
    }).join('');
  } catch (e) { toast(e.message, 'err'); }
}
window.editUser = (id) => openUserModal(users.find(u => u.id === id));
window.removeUser = async (id) => {
  if (!confirm('确定删除这个账号？该账号在所有目录上的授权也会移除。')) return;
  try { await del('/api/users/' + id); toast('已删除', 'ok'); loadUsers(); loadShares(); loadStatus(); } catch (e) { toast(e.message, 'err'); }
};

let editingUserId = null;
function openUserModal(user) {
  editingUserId = user?.id || null;
  $('modalTitle').textContent = user ? '编辑账号' : '新建账号';
  $('uName').value = user?.username || '';
  $('uPass').value = '';
  $('uDesc').value = user?.description || '';
  $('pwdHint').textContent = user ? '留空表示不修改密码' : '至少 6 位';
  $('uDisabled').checked = user?.disabled || false;
  $('userModal').classList.add('show');
}
$('addUserBtn').addEventListener('click', () => openUserModal(null));
$('closeModal').addEventListener('click', () => $('userModal').classList.remove('show'));
$('cancelUser').addEventListener('click', () => $('userModal').classList.remove('show'));
$('saveUser').addEventListener('click', async () => {
  const username = $('uName').value.trim();
  const password = $('uPass').value;
  if (!username) return toast('请输入用户名', 'err');
  if (!editingUserId && password.length < 6) return toast('密码至少 6 位', 'err');
  const payload = {
    username,
    disabled: $('uDisabled').checked,
    description: $('uDesc').value.trim(),
  };
  if (password) payload.password = password;
  try {
    if (editingUserId) await put('/api/users/' + editingUserId, payload);
    else await post('/api/users', payload);
    $('userModal').classList.remove('show');
    toast('已保存 — 记得到「共享目录」给这个账号授权', 'ok');
    loadUsers(); loadShares(); loadStatus();
  } catch (e) { toast(e.message, 'err'); }
});

/* ---------- 登录映射（只读） ---------- */
async function loadAccounts() {
  try {
    accounts = await api('/api/accounts');
    const body = $('accountBody');
    if (!accounts.length) { body.innerHTML = '<tr><td colspan="5" class="empty-state">暂无映射 — 先在共享目录里授权账号</td></tr>'; return; }
    body.innerHTML = accounts.map(a => `<tr>
      <td><code class="mono" style="color:var(--accent);font-weight:600">${esc(a.ftp_username)}</code></td>
      <td>${esc(a.username)}</td>
      <td><span class="tag">${esc(a.share_name)}</span></td>
      <td class="mono muted">${esc(a.path)}</td>
      <td><code class="mono" style="color:var(--purple)">${esc(a.permissions)}</code></td>
    </tr>`).join('');
  } catch (e) { toast(e.message, 'err'); }
}
$('refreshAccounts').addEventListener('click', loadAccounts);

/* ---------- 目录浏览弹窗 ---------- */
let dirCallback = null;
let dirCurrentPath = '';

async function openDirBrowser(cb, initial = '') {
  dirCallback = cb;
  $('dirModal').classList.add('show');
  await browseDir(initial);
}

async function browseDir(path) {
  try {
    const data = await api('/api/fs/list?path=' + encodeURIComponent(path));
    dirCurrentPath = data.current || '';
    $('dirPath').textContent = data.current || '选择磁盘驱动器';
    $('dirPath').dataset.path = data.current;
    $('dirPathInput').value = data.current;

    // 盘符快捷栏
    const drives = data.drives || [];
    const activeDrive = data.current ? data.current.substring(0, 2).toUpperCase() : '';
    $('dirDrives').innerHTML = drives.map(d =>
      `<button class="drive-chip ${d.substring(0,2).toUpperCase() === activeDrive ? 'active' : ''}" data-path="${esc(d)}">${esc(d)}</button>`
    ).join('');
    $('dirDrives').querySelectorAll('.drive-chip').forEach(btn => {
      btn.addEventListener('click', () => browseDir(btn.dataset.path));
    });

    // 上一级按钮：盘符根时回到「磁盘列表」
    $('dirUpBtn').disabled = !data.parent;
    $('dirUpBtn').textContent = data.parent === '__DRIVES__' ? '← 磁盘列表' : '↑ 上一级';
    $('dirUpBtn').onclick = () => {
      if (!data.parent) return;
      browseDir(data.parent === '__DRIVES__' ? '' : data.parent);
    };

    // 目录列表
    let html = '';
    if (data.parent) {
      const upPath = data.parent === '__DRIVES__' ? '' : data.parent;
      const upLabel = data.parent === '__DRIVES__' ? '磁盘列表' : '上一级';
      html += `<div class="dir-row" data-path="${esc(upPath)}" data-dir="1">📁 <b>..</b> <span class="muted">${upLabel}</span></div>`;
    }
    html += data.items.map(i => i.is_dir
      ? `<div class="dir-row" data-path="${esc(i.path)}" data-dir="1">📁 ${esc(i.name)}</div>`
      : `<div class="dir-row file">📄 ${esc(i.name)}</div>`
    ).join('');
    if (!html) html = '<div class="empty-state">点击上方盘符（如 D:\）进入磁盘</div>';
    $('dirItems').innerHTML = html;
    $('dirItems').querySelectorAll('[data-dir="1"]').forEach(row => {
      row.addEventListener('dblclick', () => browseDir(row.dataset.path));
    });
  } catch (e) { toast(e.message, 'err'); }
}

async function goPath() {
  const v = $('dirPathInput').value.trim();
  if (!v) { await browseDir(''); return; }
  await browseDir(v);
}
$('goPathBtn').addEventListener('click', goPath);
$('dirPathInput').addEventListener('keydown', e => { if (e.key === 'Enter') goPath(); });
$('pickShareDir').addEventListener('click', () => {
  const initial = $('sPath').value.trim() || '';
  openDirBrowser(p => {
    $('sPath').value = p;
    if (!$('sName').value.trim()) $('sName').value = p.split(/[\\/]/).filter(Boolean).pop() || p;
    $('dirModal').classList.remove('show');
  }, initial);
});
$('closeDirModal').addEventListener('click', () => $('dirModal').classList.remove('show'));
$('cancelDir').addEventListener('click', () => $('dirModal').classList.remove('show'));
$('chooseDir').addEventListener('click', () => {
  if (!dirCurrentPath) return toast('请先进入一个目录', 'err');
  if (dirCallback) dirCallback(dirCurrentPath);
  $('dirModal').classList.remove('show');
});

/* ---------- 设置 ---------- */
$('reloadCfgBtn').addEventListener('click', async () => {
  try {
    const r = await post('/api/config/reload');
    toast(r.changed ? '已从文件重新加载并生效' : '文件没有变化', 'ok');
    await loadSettings();
    await loadStatus();
    await loadShares();
    await loadUsers();
  } catch (e) { toast(e.message, 'err'); }
});
async function loadSettings() {
  try {
    const status = await api('/api/status').catch(() => ({}));
    if (status.config_path) {
      $('cfgPathFull').textContent = status.config_path;
      $('cfgPath').textContent = status.config_path.split(/[\\/]/).pop();
    }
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
  for (const field of document.querySelectorAll('#view-settings input[type=number]')) {
    if (field.value === '' || !field.reportValidity()) {
      field.focus();
      return toast('请核对端口、连接数和超时时间', 'err');
    }
  }
  if (!$('setHost').value.trim()) {
    $('setHost').focus();
    return toast('请填写监听地址', 'err');
  }
  const payload = {
    server: {
      host: $('setHost').value.trim(),
      port: $('setPort').valueAsNumber,
      passive_ports: $('setPassive').value.trim(),
      max_connections: $('setMaxConn').valueAsNumber,
      max_connections_per_ip: $('setMaxPerIp').valueAsNumber,
      idle_timeout: $('setTimeout').valueAsNumber,
      allow_anonymous: $('setAnon').checked,
      active_mode: $('setActive').checked,
      banner: $('setBanner').value.trim() || 'FTP Studio ready.',
    },
    ui: { theme: $('setTheme').value, auto_start: $('setAutoStart').checked },
  };
  try {
    const result = await put('/api/settings', payload);
    applyTheme(payload.ui.theme);
    toast(result.restarted ? `已保存并重启，当前端口 ${payload.server.port}` : '设置已保存', 'ok');
    await loadSettings(); await loadStatus();
  } catch (e) { toast(e.message, 'err'); }
});
$('backupBtn').addEventListener('click', () => { window.location.href = '/api/backup'; });
const review = $('restoreReview');
const choose = $('chooseRestore');
const restore = $('restoreConfirm');
let pending = null;
let restoring = false;

choose.addEventListener('click', () => $('restoreInput').click());
review.addEventListener('cancel', event => { if (restoring) event.preventDefault(); });
review.addEventListener('close', () => {
  pending = null;
  $('restoreDiff').replaceChildren();
  choose.focus();
});
$('restoreCancel').addEventListener('click', () => review.close());

$('restoreInput').addEventListener('change', async event => {
  const file = event.target.files[0];
  event.target.value = '';
  if (!file || pending || choose.disabled) return;
  choose.disabled = true;
  try {
    const data = JSON.parse(await file.text());
    const preview = await post('/api/restore/preview', data);
    $('restoreFile').textContent = file.name;
    const rows = [['账号', 'users'], ['共享目录', 'shares'], ['登录映射', 'accounts'], ['监听地址', 'host'], ['端口', 'port']];
    $('restoreDiff').replaceChildren(...rows.map(([label, key]) => {
      const row = document.createElement('tr');
      const name = document.createElement('th');
      name.scope = 'row';
      name.textContent = label;
      row.append(name);
      for (const item of [preview.before, preview.after]) row.insertCell().textContent = item[key];
      if (preview.before[key] !== preview.after[key]) row.className = 'changed';
      return row;
    }));
    $('restoreHint').textContent = '确认后，原配置将备份到同一目录，账号、授权和设置将一起替换。' +
      (preview.restart ? '运行中的服务会重启，当前传输将中断。' : '本次恢复无需重启服务。');
    $('restoreError').textContent = '';
    pending = { data, revision: preview.revision };
    restore.disabled = false;
    review.showModal();
  } catch (err) {
    pending = null;
    toast(err instanceof SyntaxError ? '请使用有效的 JSON 备份' : err.message, 'err');
  } finally { choose.disabled = false; }
});

restore.addEventListener('click', async () => {
  if (!pending || restoring) return;
  restoring = true;
  restore.disabled = $('restoreCancel').disabled = true;
  try {
    const result = await post(`/api/restore?revision=${pending.revision}`, pending.data);
    review.close();
    $('restoreResult').textContent = `已恢复。原配置保存在同一目录的 ${result.backup}。`;
    toast('配置已恢复', 'ok');
    await Promise.all([loadSettings(), loadUsers(), loadShares(), loadAccounts(), loadStatus()]);
  } catch (err) {
    $('restoreError').textContent = err.message;
  } finally {
    restoring = false;
    $('restoreCancel').disabled = false;
  }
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
