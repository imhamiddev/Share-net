const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
let connected = false, busy = false, isAdmin = true;

// text swap with a small fade/slide, only when it really changed
function setText(el, text) {
  if (el.textContent === text) return;
  el.textContent = text;
  el.classList.remove('swap'); void el.offsetWidth; el.classList.add('swap');
}
function setBusy(v, text) {
  busy = v;
  document.body.classList.toggle('busy', v);
  if (text) setText($('sub'), text);
}
function showMsg(msg, info) {
  const e = $('error');
  e.textContent = msg || '';
  e.className = 'note' + (info ? ' info' : '') + (msg ? '' : ' hidden');
}
function render() {
  document.body.classList.toggle('on', connected);
  setText($('title'), connected ? 'وصله' : 'قطعه');
  if (!busy) setText($('sub'), connected
    ? 'کل کامپیوتر از اینترنت گوشی استفاده می‌کنه'
    : 'گوشی رو با کابل وصل کن و دکمه رو بزن');
  $('dot').className = 'dot' + (lastDevice ? ' ok' : '');
  if (!connected) $('ipbox').classList.add('hidden');
}
let lastDevice = false;

const GATES = {
  admin: {
    icon: '🔒', title: 'ShareNet دسترسی ادمین می‌خواد',
    text: 'برای ساختن کارت شبکه مجازی و رد کردن اینترنت گوشی از کل کامپیوتر، ویندوز باید اجازه بده. (برنامه‌هایی مثل PdaNet این اجازه رو موقع نصب می‌گیرن، ما موقع باز شدن.)',
    steps: ['روی دکمه پایین بزن', 'توی پنجره ویندوز روی «Yes» بزن', 'برنامه خودش دوباره باز می‌شه'],
  },
  no_device: {
    icon: '!', title: 'USB debugging روشن نیست؟',
    text: 'گوشی پیدا نشد. بدون اون، ShareNet کار نمی‌کنه.',
    steps: [
      'توی گوشی: تنظیمات ‹ درباره گوشی ‹ «شماره بیلد» رو ۷ بار بزن',
      'برو تو «گزینه‌های توسعه‌دهنده» و USB debugging رو روشن کن',
      'گوشی رو با کابل داده (نه فقط شارژ) وصل کن و حالت USB رو روی File Transfer بذار',
      'هنوز پیدا نشد؟ درایور USB گوشی رو روی ویندوز نصب کن',
    ],
  },
  unauthorized: {
    icon: '!', title: 'اجازه رو تایید کن',
    text: 'گوشی وصله ولی هنوز اجازه ندادی.',
    steps: [
      'صفحه گوشی رو روشن و قفلش رو باز کن',
      'توی پیام «Allow USB debugging?» تیک «Always allow» رو بزن و Allow رو بزن',
    ],
  },
  no_app: {
    icon: '↓', title: 'برنامه روی گوشی نصب نیست',
    text: 'گوشی آماده‌ست. فقط ShareNet رو روش نصب کن (حدود ۱ مگابایت).',
    steps: [],
  },
};

function showGate(kind) {
  const g = GATES[kind];
  const wasHidden = $('gate').classList.contains('hidden') || $('gate').dataset.kind !== kind;
  $('gate').dataset.kind = kind;
  $('gate').classList.remove('hidden');
  $('stage').classList.add('hidden');
  $('cards').classList.add('hidden');
  if (wasHidden) {
    $('gateIcon').textContent = g.icon;
    $('gateTitle').textContent = g.title;
    $('gateText').textContent = g.text;
    $('gateSteps').innerHTML = g.steps.map((x) => `<li><span>${x}</span></li>`).join('');
    // replay the entrance animation
    const el = $('gate'); el.style.animation = 'none'; void el.offsetWidth; el.style.animation = '';
  }
  $('install').classList.toggle('hidden', kind !== 'no_app');
  $('admin').classList.toggle('hidden', kind !== 'admin');
  $('recheck').classList.toggle('hidden', kind === 'no_app' || kind === 'admin');
}
function showMain() {
  const was = $('stage').classList.contains('hidden');
  $('gate').classList.add('hidden');
  $('stage').classList.remove('hidden');
  $('cards').classList.remove('hidden');
  if (was) { const el = $('stage'); el.style.animation = 'none'; void el.offsetWidth; el.style.animation = ''; }
}

async function refresh() {
  if (busy || !isAdmin) return;
  try {
    const s = await invoke('status');
    connected = s.connected;
    lastDevice = s.device_state === 'ready';
    if (s.dropped) {
      showMsg(s.dropped_reason === 'phone_stopped'
        ? 'اشتراک از طرف گوشی خاموش شد، پس اتصال هم بسته شد'
        : 'گوشی از کامپیوتر جدا شد و اتصال بسته شد', true);
    }
    if (connected || (s.device_state === 'ready' && s.app_installed)) {
      showMain();
      setText($('txtPhone'), s.device ? 'وصله: ' + s.device : 'وصله');
    } else if (s.device_state === 'unauthorized') showGate('unauthorized');
    else if (s.device_state === 'ready') showGate('no_app');
    else showGate('no_device');
    render();
  } catch (e) { /* ignore transient errors */ }
}

$('recheck').addEventListener('click', async () => {
  const b = $('recheck'); b.disabled = true; b.textContent = 'دارم چک می‌کنم…';
  await refresh();
  b.disabled = false; b.textContent = 'یه بار دیگه چک کن';
});

$('orb').addEventListener('click', async () => {
  if (busy) return;
  showMsg('');
  if (connected) {
    setBusy(true, 'دارم قطع می‌کنم…');
    try { await invoke('disconnect'); } catch (e) { showMsg(String(e)); }
    connected = false; setBusy(false); render(); refresh();
    return;
  }
  setBusy(true, 'دارم وصل می‌شم…');
  try {
    const info = await invoke('connect');
    connected = true;
    if (info.ip) { $('ip').textContent = info.ip; $('ipbox').classList.remove('hidden'); }
  } catch (e) { showMsg(String(e)); connected = false; }
  setBusy(false); render();
});

$('install').addEventListener('click', async () => {
  showMsg(''); setBusy(true, 'دارم روی گوشی نصب می‌کنم…');
  $('install').disabled = true;
  try { await invoke('install_phone_app'); } catch (e) { showMsg(String(e)); }
  $('install').disabled = false;
  setBusy(false); refresh();
});

$('admin').addEventListener('click', async () => {
  showMsg(''); $('admin').disabled = true;
  try { await invoke('restart_as_admin'); }
  catch (e) { showMsg(String(e)); $('admin').disabled = false; }
});

// ---- closing the window always asks first
function openClose() {
  $('modalText').textContent = connected
    ? 'اتصال قطع می‌شه و اشتراک روی گوشی هم خاموش می‌شه.'
    : 'مطمئنی می‌خوای ShareNet رو ببندی؟';
  $('modal').classList.remove('hidden');
  $('modalCancel').focus();
}
function closeModal() { $('modal').classList.add('hidden'); }
listen('close-requested', openClose);
$('modalCancel').addEventListener('click', closeModal);
$('modal').addEventListener('click', (e) => { if (e.target === $('modal')) closeModal(); });
$('modalOk').addEventListener('click', async () => {
  $('modalOk').disabled = true; $('modalOk').textContent = 'دارم می‌بندم…';
  try { await invoke('quit_app'); } catch (e) { closeModal(); }
});
document.addEventListener('keydown', (e) => { if (e.key === 'Escape') closeModal(); });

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
      $('updateText').textContent = `نسخه ${rel.tag_name} اومده`;
      $('update').classList.remove('hidden');
    }
  } catch (e) { /* offline: ignore */ }
}
$('updateBtn').addEventListener('click', async () => {
  if (!updateUrl || busy) return;
  showMsg(''); setBusy(true, 'دارم نسخه جدید رو دانلود می‌کنم…');
  $('updateBtn').disabled = true;
  try { await invoke('download_and_run_update', { url: updateUrl }); }
  catch (e) { showMsg(String(e)); setBusy(false); $('updateBtn').disabled = false; render(); }
});

(async function init() {
  render();
  try { isAdmin = await invoke('is_admin'); } catch (e) { isAdmin = true; }
  if (!isAdmin) { showGate('admin'); }
  else { refresh(); setInterval(refresh, 2500); }
  checkUpdate();
})();
