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

render(); refresh(); setInterval(refresh, 2500);
