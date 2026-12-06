const { invoke } = window.__TAURI__.core;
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

async function refresh() {
  if (busy) return;
  try {
    const s = await invoke('status');
    connected = s.connected;
    const ph = $('dotPhone'), ap = $('dotApp');
    if (s.device_state === 'ready') {
      ph.className = 'dot ok'; $('txtPhone').textContent = 'متصل: ' + s.device;
    } else if (s.device_state === 'unauthorized') {
      ph.className = 'dot bad'; $('txtPhone').textContent = 'روی گوشی USB debugging را تایید کنید';
    } else {
      ph.className = 'dot bad'; $('txtPhone').textContent = 'گوشی پیدا نشد';
    }
    const ready = s.device_state === 'ready';
    ap.className = 'dot ' + (ready ? (s.app_installed ? 'ok' : 'bad') : '');
    $('txtApp').textContent = !ready ? '—' : (s.app_installed ? 'نصب شده' : 'نصب نیست');
    $('install').classList.toggle('hidden', !(ready && !s.app_installed));
    render();
  } catch (e) { /* ignore transient errors */ }
}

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
$('updateBtn').addEventListener('click', async () => {
  if (!updateUrl || busy) return;
  showError(''); setBusy(true, 'در حال دانلود به‌روزرسانی…');
  $('updateBtn').disabled = true;
  try { await invoke('download_and_run_update', { url: updateUrl }); }
  catch (e) { showError(String(e)); setBusy(false); $('updateBtn').disabled = false; render(); }
});

render(); refresh(); setInterval(refresh, 2500); checkUpdate();
