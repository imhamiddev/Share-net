const TOKEN = '__TOKEN__';
const APP_VERSION = '__VERSION__';

async function api(path, post) {
  const r = await fetch(path, post ? { method: 'POST', headers: { 'X-Token': TOKEN } } : {});
  const j = await r.json();
  if (j.ok === false) {
    const err = new Error(j.error || 'خطا');
    err.toString = () => err.message;
    throw err;
  }
  return j;
}
async function invoke(cmd, args) {
  switch (cmd) {
    case 'status': return api('/api/status');
    case 'connect': return api('/api/connect', true);
    case 'disconnect': return api('/api/disconnect', true);
    case 'install_phone_app': return api('/api/install', true);
    case 'app_version': return APP_VERSION;
    case 'download_and_run_update': window.open(args.url, '_blank'); return;
  }
}
const $ = (id) => document.getElementById(id);
let connected = false, busy = false;

function setBusy(v, text) {
  busy = v;
  document.body.classList.toggle('busy', v);
  if (text) $('sub').textContent = text;
}
function showError(msg) {
  const e = $('error');
  e.textContent = msg || '';
  e.classList.toggle('hidden', !msg);
}
function render() {
  document.body.classList.toggle('on', connected);
  $('title').textContent = connected ? 'متصل' : 'قطع';
  if (!busy) $('sub').textContent = connected
    ? 'کل کامپیوتر از اینترنت گوشی استفاده می‌کند'
    : 'گوشی را با کابل وصل کنید و دکمه را بزنید';
  if (!connected) $('ipbox').classList.add('hidden');
}

const GATES = {
  no_device: {
    badge: '!', cls: '', title: 'USB debugging روشن نیست؟',
    text: 'گوشی پیدا نشد. تا گوشی با USB debugging روشن وصل نشود، ShareNet فعال نمی‌شود.',
    steps: [
      'روی گوشی: تنظیمات ← درباره گوشی ← «شماره بیلد» (Build number) را ۷ بار بزنید تا گزینه‌های توسعه‌دهنده فعال شود',
      'تنظیمات ← گزینه‌های توسعه‌دهنده (Developer options) ← <b>USB debugging</b> را روشن کنید',
      'گوشی را با کابل <b>داده</b> (نه فقط شارژ) به PC وصل کنید و حالت USB را روی File Transfer بگذارید',
      'اگر باز هم پیدا نشد، درایور USB گوشی (یا Google USB Driver) را روی ویندوز نصب کنید',
    ],
  },
  unauthorized: {
    badge: '!', cls: '', title: 'اجازه دسترسی را تایید کنید',
    text: 'گوشی وصل است ولی هنوز اجازه نداده‌اید.',
    steps: [
      'صفحه گوشی را روشن و قفل را باز کنید',
      'در پیام «Allow USB debugging?» گزینه <b>Always allow from this computer</b> را تیک بزنید و Allow را بزنید',
    ],
  },
  no_app: {
    badge: '↓', cls: 'info', title: 'اپ روی گوشی نصب نیست',
    text: 'گوشی آماده است. اپ ShareNet را روی گوشی نصب کنید (حدود ۱ مگابایت).',
    steps: [],
  },
};

function showGate(kind) {
  const g = GATES[kind];
  $('gate').classList.remove('hidden');
  $('stage').classList.add('hidden');
  $('cards').classList.add('hidden');
  $('gateBadge').textContent = g.badge;
  $('gateBadge').className = 'gate-badge ' + g.cls;
  $('gateTitle').textContent = g.title;
  $('gateText').textContent = g.text;
  $('gateSteps').innerHTML = g.steps.map((x) => `<li><span>${x}</span></li>`).join('');
  $('install').classList.toggle('hidden', kind !== 'no_app');
  $('recheck').classList.toggle('hidden', kind === 'no_app');
}
function showMain() {
  $('gate').classList.add('hidden');
  $('stage').classList.remove('hidden');
  $('cards').classList.remove('hidden');
}

async function refresh() {
  if (busy) return;
  try {
    const s = await invoke('status');
    connected = s.connected;
    if (s.dropped) showError('ارتباط با گوشی قطع شد و اتصال بسته شد');
    if (connected || (s.device_state === 'ready' && s.app_installed)) {
      showMain();
      $('txtPhone').textContent = s.device ? 'متصل: ' + s.device : 'متصل';
    } else if (s.device_state === 'unauthorized') showGate('unauthorized');
    else if (s.device_state === 'ready') showGate('no_app');
    else showGate('no_device');
    render();
  } catch (e) { /* ignore transient errors */ }
}

$('recheck').addEventListener('click', async () => {
  const b = $('recheck'); b.disabled = true; b.textContent = 'در حال بررسی…';
  await refresh();
  b.disabled = false; b.textContent = 'بررسی دوباره';
});

$('orb').addEventListener('click', async () => {
  if (busy) return;
  showError('');
  if (connected) {
    setBusy(true, 'در حال قطع…');
    try { await invoke('disconnect'); } catch (e) { showError(String(e)); }
    connected = false; setBusy(false); render(); refresh();
    return;
  }
  setBusy(true, 'در حال اتصال…');
  try {
    const info = await invoke('connect');
    connected = true;
    if (info.ip) { $('ip').textContent = info.ip; $('ipbox').classList.remove('hidden'); }
  } catch (e) { showError(String(e)); connected = false; }
  setBusy(false); render();
});

$('install').addEventListener('click', async () => {
  showError(''); setBusy(true, 'در حال نصب روی گوشی…');
  try { await invoke('install_phone_app'); } catch (e) { showError(String(e)); }
  setBusy(false); refresh();
});

// ---- update check (every time the app opens)
const REPO = 'imhamiddev/Share-net';
function newer(a, b) { // is version a newer than b ?
  const p = (v) => v.replace(/^v/, '').split('.').map((x) => parseInt(x, 10) || 0);
  const x = p(a), y = p(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
  }
  return false;
}
let updateUrl = null;
async function checkUpdate() {
  try {
    const cur = await invoke('app_version');
    const r = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: 'application/vnd.github+json' } });
    if (!r.ok) return;
    const rel = await r.json();
    const asset = (rel.assets || []).find((a) => a.name.toLowerCase().endsWith('.exe'));
    if (asset && newer(rel.tag_name, cur)) {
      updateUrl = asset.browser_download_url;
      $('updateText').textContent = `نسخه جدید ${rel.tag_name} موجود است (نسخه شما ${cur})`;
      $('update').classList.remove('hidden');
    }
  } catch (e) { /* offline: ignore */ }
}
$('updateBtn').addEventListener('click', () => {
  if (!updateUrl) return;
  window.open(updateUrl, '_blank');
  $('updateText').textContent = 'دانلود شروع شد. بعد از دانلود، برنامه را ببندید و فایل نصب را اجرا کنید';
});

$('exit').addEventListener('click', async (e) => {
  e.preventDefault();
  try { await api('/api/exit', true); } catch (err) { /* ignore */ }
  document.body.innerHTML = '<div style="padding:40px;text-align:center;color:#8a94a8;font-family:sans-serif">برنامه بسته شد. می‌توانید این صفحه را ببندید.</div>';
});

render(); refresh();
    return;
  }
  setBusy(true, 'در حال اتصال…');
  try {
    const info = await invoke('connect');
    connected = true;
    if (info.ip) { $('ip').textContent = info.ip; $('ipbox').classList.remove('hidden'); }
  } catch (e) { showError(String(e)); connected = false; }
  setBusy(false); render();
});

$('install').addEventListener('click', async () => {
  showError(''); setBusy(true, 'در حال نصب روی گوشی…');
  try { await invoke('install_phone_app'); } catch (e) { showError(String(e)); }
  setBusy(false); refresh();
});

// ---- update check (every time the app opens)
const REPO = 'imhamiddev/Share-net';
function newer(a, b) { // is version a newer than b ?
  const p = (v) => v.replace(/^v/, '').split('.').map((x) => parseInt(x, 10) || 0);
  const x = p(a), y = p(b);
  for (let i = 0; i < Math.max(x.length, y.length); i++) {
    if ((x[i] || 0) !== (y[i] || 0)) return (x[i] || 0) > (y[i] || 0);
  }
  return false;
}
let updateUrl = null;
async function checkUpdate() {
  try {
    const cur = await invoke('app_version');
    const r = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, { headers: { Accept: 'application/vnd.github+json' } });
    if (!r.ok) return;
    const rel = await r.json();
    const asset = (rel.assets || []).find((a) => a.name.toLowerCase().endsWith('.exe'));
    if (asset && newer(rel.tag_name, cur)) {
      updateUrl = asset.browser_download_url;
      $('updateText').textContent = `نسخه جدید ${rel.tag_name} موجود است (نسخه شما ${cur})`;
      $('update').classList.remove('hidden');
    }
  } catch (e) { /* offline: ignore */ }
}
$('updateBtn').addEventListener('click', async () => {
  if (!updateUrl || busy) return;
  showError(''); setBusy(true, 'در حال دانلود به‌روزرسانی…');
  $('updateBtn').disabled = true;
  try { await invoke('download_and_run_update', { url: updateUrl }); }
  catch (e) { showError(String(e)); setBusy(false); $('updateBtn').disabled = false; render(); }
});

render(); refresh(); setInterval(refresh, 2500); checkUpdate();
