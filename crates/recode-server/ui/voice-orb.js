(() => {
  if (window.RecodeRoamVoice) return;

  let modalEl = null;
  let orbState = 'idle'; // idle | hearing | thinking | speaking
  let recognition = null;
  let wakeLock = null;
  let currentAudio = null;
  let currentAudioUrl = null;

  function token() {
    try { return sessionStorage.getItem('recode-session-token') || ''; } catch { return ''; }
  }

  function authHeaders(isWrite) {
    const h = {};
    const t = token();
    if (t) h['Authorization'] = `Bearer ${t}`;
    if (isWrite) h['Content-Type'] = 'application/json';
    return h;
  }

  async function api(path, method = 'GET', body = null) {
    const opts = { method, credentials: 'same-origin', headers: authHeaders(method !== 'GET') };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/voice-orb.css"]')) return;
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = '/voice-orb.css';
    document.head.appendChild(link);
  }

  async function registerLivePwa() {
    if (!('serviceWorker' in navigator)) return;
    const isSecure = location.protocol === 'https:' || location.hostname === '127.0.0.1' || location.hostname === 'localhost';
    if (!isSecure) return;
    try {
      await navigator.serviceWorker.register('/sw.js', { scope: '/' });
    } catch {}
  }

  function handleShareTargetParams() {
    const params = new URLSearchParams(location.search);
    const shared = [params.get('shared_title'), params.get('shared_text'), params.get('shared_url')]
      .filter(Boolean)
      .join('\n');
    if (!shared) return;
    const promptEl = document.getElementById('prompt');
    if (promptEl && !promptEl.value) {
      promptEl.value = shared;
      promptEl.dispatchEvent(new Event('input', { bubbles: true }));
    }
  }

  function setOrbState(next) {
    orbState = next;
    const orb = modalEl?.querySelector('#rc-voice-orb');
    const lbl = modalEl?.querySelector('#rc-voice-label');
    if (orb) orb.className = `rc-voice-orb is-${next}`;
    if (lbl) {
      lbl.textContent =
        next === 'hearing' ? 'Listening… (tap to stop or barge in)'
        : next === 'thinking' ? 'Sending to Recodeing…'
        : next === 'speaking' ? 'Speaking… (tap to barge in)'
        : 'Tap Orb to speak hands-free';
    }
  }

  function stopSpeaking() {
    if (currentAudio) {
      try { currentAudio.pause(); } catch {}
      currentAudio = null;
    }
    if (currentAudioUrl) {
      try { URL.revokeObjectURL(currentAudioUrl); } catch {}
      currentAudioUrl = null;
    }
    try { window.speechSynthesis?.cancel(); } catch {}
  }

  function base64ToBytes(b64) {
    const raw = atob(b64);
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
  }

  function urlBase64ToUint8Array(b64url) {
    const pad = '='.repeat((4 - (b64url.length % 4)) % 4);
    const b64 = (b64url + pad).replace(/-/g, '+').replace(/_/g, '/');
    return base64ToBytes(b64);
  }

  async function acquireWakeLock() {
    try {
      if (navigator.wakeLock && !wakeLock) {
        wakeLock = await navigator.wakeLock.request('screen');
      }
    } catch {}
  }

  function releaseWakeLock() {
    if (wakeLock) {
      try { void wakeLock.release(); } catch {}
      wakeLock = null;
    }
  }

  function unlockAudio() {
    try {
      const AC = window.AudioContext || window.webkitAudioContext;
      if (AC) {
        const ctx = new AC();
        if (ctx.state === 'suspended') void ctx.resume();
        void ctx.close();
      }
    } catch {}
  }

  async function speakText(text) {
    if (!text) return;
    stopSpeaking();
    setOrbState('speaking');
    try {
      const res = await api('/api/voice/speak', 'POST', { text });
      if (!res.fallback && res.audio_base64) {
        const blob = new Blob([base64ToBytes(res.audio_base64)], { type: res.mime || 'audio/mp4' });
        const url = URL.createObjectURL(blob);
        currentAudioUrl = url;
        const audio = new Audio(url);
        currentAudio = audio;
        const finish = () => {
          if (currentAudioUrl === url) {
            try { URL.revokeObjectURL(url); } catch {}
            currentAudioUrl = null;
          }
          setOrbState('idle');
        };
        audio.onended = finish;
        audio.onerror = finish;
        await audio.play();
        return;
      }
    } catch {}
    if ('speechSynthesis' in window) {
      const utter = new SpeechSynthesisUtterance(text);
      utter.onend = () => setOrbState('idle');
      utter.onerror = () => setOrbState('idle');
      window.speechSynthesis.speak(utter);
    } else {
      setOrbState('idle');
    }
  }

  function toggleVoiceListen() {
    unlockAudio();
    if (orbState === 'speaking') {
      // Barge-in: immediately interrupt playback and start listening.
      stopSpeaking();
    }
    if (orbState === 'hearing' && recognition) {
      try { recognition.stop(); } catch {}
      recognition = null;
      releaseWakeLock();
      setOrbState('idle');
      return;
    }
    const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SR) {
      const lbl = modalEl?.querySelector('#rc-voice-label');
      if (lbl) lbl.textContent = 'Browser Web Speech unavailable here; use local STT API.';
      return;
    }
    void acquireWakeLock();
    const rec = new SR();
    rec.lang = navigator.language || 'en-US';
    rec.interimResults = true;
    rec.continuous = false;
    recognition = rec;
    setOrbState('hearing');

    const transcriptEl = modalEl?.querySelector('#rc-voice-transcript');
    let finalText = '';
    rec.onresult = (ev) => {
      let interim = '';
      for (let i = ev.resultIndex; i < ev.results.length; i++) {
        const chunk = ev.results[i][0]?.transcript || '';
        if (ev.results[i].isFinal) finalText += chunk + ' ';
        else interim += chunk;
      }
      if (transcriptEl) transcriptEl.textContent = (finalText + interim).trim();
    };
    rec.onend = () => {
      recognition = null;
      releaseWakeLock();
      const text = finalText.trim();
      if (!text) {
        setOrbState('idle');
        return;
      }
      setOrbState('thinking');
      const promptEl = document.getElementById('prompt');
      const composer = document.getElementById('composer');
      if (promptEl) {
        promptEl.value = text;
        promptEl.dispatchEvent(new Event('input', { bubbles: true }));
        if (composer) composer.requestSubmit();
      }
      setTimeout(() => setOrbState('idle'), 900);
    };
    rec.onerror = () => {
      recognition = null;
      releaseWakeLock();
      setOrbState('idle');
    };
    rec.start();
  }

  function ensureModal() {
    if (modalEl) return modalEl;
    modalEl = document.createElement('div');
    modalEl.className = 'rc-roam-backdrop';
    modalEl.hidden = true;
    modalEl.innerHTML = `
      <div class="rc-roam-dialog" role="dialog" aria-label="Voice Orb, Multiplayer RBAC Shares & Roam Controls">
        <div class="rc-roam-head">
          <div>
            <strong>Voice Orb &amp; Roam Controls</strong>
            <span class="rc-roam-sub">Local CPU Voice · Multi-Subscriber RBAC Shares · PWA Push · Background macOS CU</span>
          </div>
          <button type="button" id="rc-roam-close">Close</button>
        </div>
        <p class="rc-roam-error" id="rc-roam-error" role="alert" hidden></p>
        <div class="rc-roam-grid">
          <section class="rc-roam-card">
            <h4>Hands-Free Voice Orb</h4>
            <div class="rc-voice-stage">
              <button type="button" id="rc-voice-orb" class="rc-voice-orb is-idle" aria-label="Toggle Voice Orb"></button>
              <div id="rc-voice-label" class="rc-roam-meta">Tap Orb to speak hands-free</div>
              <div id="rc-voice-transcript" class="rc-voice-transcript"></div>
              <div id="rc-voice-engines" class="rc-roam-meta"></div>
            </div>
          </section>
          <section class="rc-roam-card">
            <h4>Multiplayer RBAC Share Links</h4>
            <div class="rc-roam-row">
              <input id="rc-share-label" type="text" placeholder="Label (e.g. Phone, Reviewer)" />
              <select id="rc-share-role">
                <option value="viewer">Viewer (read-only)</option>
                <option value="participant">Participant (chat)</option>
                <option value="editor">Editor (chat &amp; controls)</option>
              </select>
              <button type="button" id="rc-share-create">Mint Link</button>
            </div>
            <div id="rc-share-new" class="rc-share-new" hidden></div>
            <div id="rc-share-list" class="rc-roam-list"></div>
          </section>
          <section class="rc-roam-card">
            <h4>Background macOS Computer Use &amp; Push Alerts</h4>
            <div class="rc-roam-row">
              <button type="button" id="rc-cu-toggle">Background CU: Off</button>
              <button type="button" id="rc-push-enable">Enable Browser Alerts</button>
            </div>
            <div id="rc-cu-status" class="rc-roam-meta"></div>
          </section>
        </div>
      </div>`;
    document.body.appendChild(modalEl);
    modalEl.querySelector('#rc-roam-close').addEventListener('click', () => { modalEl.hidden = true; });
    modalEl.addEventListener('click', (ev) => {
      if (ev.target === modalEl) modalEl.hidden = true;
    });
    modalEl.querySelector('#rc-voice-orb').addEventListener('click', toggleVoiceListen);
    modalEl.querySelector('#rc-share-create').addEventListener('click', async () => {
      const label = modalEl.querySelector('#rc-share-label').value.trim() || 'Collaborator';
      const role = modalEl.querySelector('#rc-share-role').value;
      showError('');
      try {
        const res = await api('/api/shares', 'POST', { label, role, scope: 'session', ttl_secs: 86400 });
        const box = modalEl.querySelector('#rc-share-new');
        box.hidden = false;
        box.textContent = `One-time ${role} link: ${res.share_url}`;
        await refreshPanels();
      } catch (err) {
        showError(err.message);
      }
    });
    modalEl.querySelector('#rc-cu-toggle').addEventListener('click', async () => {
      showError('');
      try {
        const cur = await api('/api/computer-use/status');
        await api('/api/computer-use/toggle', 'POST', { enabled: !cur.enabled, allowed_apps: cur.allowed_apps || [] });
        await refreshPanels();
      } catch (err) {
        showError(err.message);
      }
    });
    modalEl.querySelector('#rc-push-enable').addEventListener('click', async () => {
      showError('');
      try {
        if ('Notification' in window) {
          const perm = await Notification.requestPermission();
          if (perm !== 'granted') return;
        }
        await registerLivePwa();
        if ('serviceWorker' in navigator && 'PushManager' in window) {
          const reg = await navigator.serviceWorker.ready;
          const cfg = await api('/api/push/config');
          if (cfg.vapid_public_key) {
            const existing = await reg.pushManager.getSubscription();
            const sub = existing || await reg.pushManager.subscribe({
              userVisibleOnly: true,
              applicationServerKey: urlBase64ToUint8Array(cfg.vapid_public_key),
            });
            const jsonSub = sub.toJSON();
            if (jsonSub && jsonSub.endpoint && jsonSub.keys?.p256dh && jsonSub.keys?.auth) {
              await api('/api/push/subscribe', 'POST', {
                label: navigator.platform || 'Browser PWA',
                endpoint: jsonSub.endpoint,
                keys: { p256dh: jsonSub.keys.p256dh, auth: jsonSub.keys.auth },
              });
            }
          }
        }
      } catch (err) {
        showError(err.message);
      }
      await refreshPanels();
    });
    return modalEl;
  }

  function showError(msg) {
    const banner = modalEl?.querySelector('#rc-roam-error');
    if (!banner) return;
    banner.textContent = msg || '';
    banner.hidden = !msg;
  }

  async function refreshPanels() {
    const el = ensureModal();
    try {
      const [voice, shares, cu] = await Promise.all([
        api('/api/voice/status'),
        api('/api/shares'),
        api('/api/computer-use/status'),
      ]);
      el.querySelector('#rc-voice-engines').textContent =
        `Local STT: ${voice.local_stt || 'browser fallback'} · Local TTS: ${voice.local_tts || 'browser fallback'}`;
      const list = el.querySelector('#rc-share-list');
      list.textContent = '';
      for (const s of shares.shares || []) {
        if (s.revoked) continue;
        const row = document.createElement('div');
        row.className = 'rc-share-row';
        const info = document.createElement('span');
        info.textContent = `${s.label} (${s.role} · ${s.scope})`;
        const rev = document.createElement('button');
        rev.type = 'button';
        rev.textContent = 'Revoke';
        rev.addEventListener('click', async () => {
          await api(`/api/shares/${encodeURIComponent(s.id)}`, 'DELETE');
          await refreshPanels();
        });
        row.append(info, rev);
        list.appendChild(row);
      }
      const cuBtn = el.querySelector('#rc-cu-toggle');
      cuBtn.textContent = cu.enabled ? 'Background CU: Enabled' : 'Background CU: Off';
      el.querySelector('#rc-cu-status').textContent = cu.supported_platform
        ? (cu.enabled
            ? `${cu.env_override ? 'Forced on by RECODE_COMPUTER_USE=1' : 'Opted in'} · ${(cu.windows || []).length} background window(s) visible`
            : 'Disabled by default (explicit owner opt-in required)')
        : 'macOS-only background window capture';
    } catch {}
  }

  function mountTopbarButton() {
    if (document.getElementById('roam-voice-trigger')) return;
    const actions = document.querySelector('.top-actions');
    if (!actions) return;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'button quiet theme-trigger';
    btn.id = 'roam-voice-trigger';
    btn.title = 'Voice Orb, RBAC Share Links, PWA Push & Background Computer Use';
    btn.textContent = 'Voice & Roam';
    btn.addEventListener('click', () => void window.RecodeRoamVoice.open());
    actions.insertAdjacentElement('afterbegin', btn);
  }

  function init() {
    ensureStylesheet();
    mountTopbarButton();
    void registerLivePwa();
    handleShareTargetParams();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  window.RecodeRoamVoice = {
    async open() {
      ensureStylesheet();
      const el = ensureModal();
      el.hidden = false;
      await refreshPanels();
    },
    toggleVoiceListen,
    speakText,
  };
})();
