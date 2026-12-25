/// Zero-install responsive HTML5 Web Player embedded directly in `twister-core`.
/// Any device on the LAN (iOS Safari, Android Chrome, Windows/macOS/Linux browsers)
/// can open `http://<LAN_IP>:<PORT>` or scan the QR code to watch live via WHEP + danmaku.
pub const EMBEDDED_PLAYER_HTML: &str = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0, maximum-scale=1.0, user-scalable=no" />
  <title>Twister 局域网直播</title>
  <style>
    :root {
      --bg: #0b0e14;
      --panel: #131823;
      --panel-2: #1b2232;
      --border: #252f45;
      --text: #eef2ff;
      --muted: #8b97b1;
      --accent: #6366f1;
      --accent-2: #22d3ee;
      --live: #ef4444;
      --ok: #22c55e;
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    body {
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", sans-serif;
      background: var(--bg);
      color: var(--text);
      min-height: 100vh;
      display: flex;
      flex-direction: column;
    }
    header {
      height: 54px;
      padding: 0 16px;
      background: var(--panel);
      border-bottom: 1px solid var(--border);
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
    }
    .brand { display: flex; align-items: center; gap: 10px; font-weight: 700; font-size: 16px; }
    .dot { width: 10px; height: 10px; border-radius: 50%; background: var(--muted); }
    .dot.live { background: var(--live); box-shadow: 0 0 10px var(--live); animation: pulse 1.6s infinite; }
    @keyframes pulse { 0%,100%{opacity:1} 50%{opacity:.4} }
    .meta { display: flex; align-items: center; gap: 12px; font-size: 13px; color: var(--muted); }
    .badge {
      padding: 3px 8px;
      border-radius: 999px;
      background: var(--panel-2);
      border: 1px solid var(--border);
      color: var(--text);
      font-size: 12px;
    }
    main {
      flex: 1;
      display: grid;
      grid-template-columns: 1fr 320px;
      min-height: calc(100vh - 54px);
    }
    @media (max-width: 900px) {
      main { grid-template-columns: 1fr; grid-template-rows: auto 1fr; }
    }
    .stage {
      position: relative;
      background: #000;
      display: flex;
      flex-direction: column;
      justify-content: center;
      overflow: hidden;
    }
    video {
      width: 100%;
      height: 100%;
      max-height: calc(100vh - 104px);
      object-fit: contain;
      background: #000;
    }
    .danmaku-layer {
      position: absolute;
      inset: 0;
      pointer-events: none;
      overflow: hidden;
    }
    .dm-item {
      position: absolute;
      white-space: nowrap;
      font-weight: 600;
      font-size: 18px;
      text-shadow: 0 1px 4px rgba(0,0,0,.95);
      will-change: transform;
      animation: fly 7.5s linear forwards;
    }
    @keyframes fly {
      from { transform: translateX(100vw); }
      to { transform: translateX(-120%); }
    }
    .controls {
      height: 50px;
      background: rgba(19, 24, 35, .95);
      border-top: 1px solid var(--border);
      padding: 0 14px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
    }
    .btn {
      background: var(--panel-2);
      color: var(--text);
      border: 1px solid var(--border);
      border-radius: 8px;
      padding: 6px 12px;
      font-size: 13px;
      cursor: pointer;
    }
    .btn:hover { border-color: var(--accent); }
    .btn.primary { background: var(--accent); border-color: var(--accent); font-weight: 600; }
    .chat-panel {
      background: var(--panel);
      border-left: 1px solid var(--border);
      display: flex;
      flex-direction: column;
      min-height: 280px;
    }
    .chat-header {
      padding: 12px 14px;
      border-bottom: 1px solid var(--border);
      font-size: 14px;
      font-weight: 600;
      display: flex;
      justify-content: space-between;
    }
    .chat-list {
      flex: 1;
      overflow-y: auto;
      padding: 12px 14px;
      display: flex;
      flex-direction: column;
      gap: 8px;
      font-size: 13px;
    }
    .chat-msg { line-height: 1.45; word-break: break-word; }
    .chat-sender { color: var(--accent-2); font-weight: 600; margin-right: 6px; }
    .chat-form {
      padding: 10px;
      border-top: 1px solid var(--border);
      display: flex;
      gap: 8px;
    }
    input {
      background: var(--panel-2);
      border: 1px solid var(--border);
      color: var(--text);
      border-radius: 8px;
      padding: 8px 10px;
      font-size: 13px;
      outline: none;
    }
    input:focus { border-color: var(--accent); }
    .chat-form input { flex: 1; }
    .overlay-msg {
      position: absolute;
      inset: 0;
      display: flex;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: 12px;
      background: rgba(11,14,20,.82);
      z-index: 5;
      padding: 20px;
      text-align: center;
    }
    .announcement {
      padding: 7px 16px;
      background: linear-gradient(90deg, rgba(99,102,241,.22), rgba(34,211,238,.14));
      border-bottom: 1px solid rgba(99,102,241,.3);
      font-size: 13px;
      color: #e0e7ff;
    }
    .host-tag {
      display: inline-block;
      padding: 1px 5px;
      margin-right: 5px;
      border-radius: 4px;
      font-size: 10px;
      font-weight: 700;
      background: linear-gradient(135deg, #6366f1, #06b6d4);
      color: #fff;
    }
    .react-btn {
      background: rgba(255,255,255,.06);
      border: 1px solid var(--border);
      border-radius: 999px;
      width: 30px;
      height: 30px;
      cursor: pointer;
      font-size: 15px;
    }
    .hidden { display: none !important; }
    .stats-bar { font-size: 12px; color: var(--muted); display: flex; gap: 12px; }
  </style>
</head>
<body>
  <header>
    <div class="brand">
      <span id="liveDot" class="dot"></span>
      <span id="roomTitle">Twister 局域网直播</span>
    </div>
    <div class="meta">
      <span id="likeBadge" class="badge">❤️ 0</span>
      <span id="viewerBadge" class="badge">0 人观看</span>
      <span id="bitrateBadge" class="badge">0 kbps</span>
    </div>
  </header>
  <div id="annBar" class="announcement hidden"></div>

  <main>
    <section class="stage">
      <video id="video" autoplay playsinline muted controls></video>
      <div id="danmakuLayer" class="danmaku-layer"></div>

      <div id="authOverlay" class="overlay-msg hidden">
        <h3>该直播间需要房间密码</h3>
        <div style="display:flex;gap:8px;">
          <input id="pwdInput" type="password" placeholder="输入房间密码" />
          <button id="pwdSubmit" class="btn primary">进入</button>
        </div>
        <div id="pwdError" style="color:#f87171;font-size:13px;"></div>
      </div>

      <div id="statusOverlay" class="overlay-msg">
        <div id="statusText">正在连接局域网低延迟直播流...</div>
        <button id="reconnectBtn" class="btn primary">重新连接</button>
      </div>

      <div class="controls">
        <div class="stats-bar">
          <button class="react-btn" onclick="sendReact('❤️')">❤️</button>
          <button class="react-btn" onclick="sendReact('🔥')">🔥</button>
          <button class="react-btn" onclick="sendReact('👏')">👏</button>
          <span id="connState" style="margin-left:6px;">连接中</span>
          <span id="resStat">--</span>
        </div>
        <div style="display:flex;gap:8px;">
          <button id="unmuteBtn" class="btn">开启声音</button>
          <button id="dmToggleBtn" class="btn">弹幕: 开</button>
          <button id="fsBtn" class="btn">全屏</button>
        </div>
      </div>
    </section>

    <aside class="chat-panel">
      <div class="chat-header">
        <span>实时弹幕 / 聊天</span>
        <input id="nickInput" style="width:105px;padding:3px 7px;font-size:12px;" placeholder="昵称" value="局域网观众" />
      </div>
      <div id="chatList" class="chat-list"></div>
      <form id="chatForm" class="chat-form">
        <input id="chatInput" placeholder="发条弹幕一起聊..." autocomplete="off" />
        <button type="submit" class="btn primary">发送</button>
      </form>
    </aside>
  </main>

  <script>
    const video = document.getElementById('video');
    const liveDot = document.getElementById('liveDot');
    const roomTitle = document.getElementById('roomTitle');
    const viewerBadge = document.getElementById('viewerBadge');
    const bitrateBadge = document.getElementById('bitrateBadge');
    const connState = document.getElementById('connState');
    const resStat = document.getElementById('resStat');
    const statusOverlay = document.getElementById('statusOverlay');
    const statusText = document.getElementById('statusText');
    const authOverlay = document.getElementById('authOverlay');
    const pwdInput = document.getElementById('pwdInput');
    const pwdError = document.getElementById('pwdError');
    const danmakuLayer = document.getElementById('danmakuLayer');
    const chatList = document.getElementById('chatList');
    const chatInput = document.getElementById('chatInput');
    const nickInput = document.getElementById('nickInput');

    let roomId = new URLSearchParams(location.search).get('room') || 'live';
    let token = '';
    let pc = null;
    let ws = null;
    let danmakuEnabled = true;

    async function init() {
      const info = await fetch('/api/info').then(r => r.json());
      roomId = info.room.id;
      roomTitle.textContent = info.room.title;
      updateLive(info.room.isLive);
      viewerBadge.textContent = `${info.room.viewerCount} 人观看`;

      if (info.room.hasPassword) {
        statusOverlay.classList.add('hidden');
        authOverlay.classList.remove('hidden');
      } else {
        await connectAll();
      }
    }

    document.getElementById('pwdSubmit').onclick = async () => {
      const res = await fetch(`/api/rooms/${roomId}/verify`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ password: pwdInput.value })
      });
      if (res.ok) {
        const data = await res.json();
        token = data.token || '';
        authOverlay.classList.add('hidden');
        statusOverlay.classList.remove('hidden');
        await connectAll();
      } else {
        pwdError.textContent = '密码错误，请重试';
      }
    };

    async function connectAll() {
      connectWs();
      await connectWhep();
    }

    async function connectWhep() {
      if (pc) { try { pc.close(); } catch {} pc = null; }
      statusOverlay.classList.remove('hidden');
      statusText.textContent = '正在建立 WebRTC 低延迟连接...';
      connState.textContent = '连接中';

      pc = new RTCPeerConnection({ iceServers: [] });
      pc.addTransceiver('video', { direction: 'recvonly' });
      pc.addTransceiver('audio', { direction: 'recvonly' });

      pc.ontrack = (ev) => {
        if (ev.streams && ev.streams[0]) {
          video.srcObject = ev.streams[0];
          video.play().catch(() => {});
          statusOverlay.classList.add('hidden');
        }
      };

      pc.onconnectionstatechange = () => {
        connState.textContent = pc.connectionState;
        if (pc.connectionState === 'connected') {
          statusOverlay.classList.add('hidden');
        } else if (pc.connectionState === 'failed' || pc.connectionState === 'disconnected') {
          statusOverlay.classList.remove('hidden');
          statusText.textContent = '连接已断开，2 秒后自动重连...';
          setTimeout(() => { if (!pc || pc.connectionState !== 'connected') connectWhep(); }, 2000);
        }
      };

      try {
        const offer = await pc.createOffer();
        await pc.setLocalDescription(offer);
        await new Promise((resolve) => {
          if (pc.iceGatheringState === 'complete') return resolve();
          const t = setTimeout(resolve, 400);
          pc.addEventListener('icegatheringstatechange', () => {
            if (pc.iceGatheringState === 'complete') { clearTimeout(t); resolve(); }
          });
        });
        const q = token ? `?token=${encodeURIComponent(token)}` : '';
        const res = await fetch(`/api/rooms/${roomId}/whep${q}`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/sdp' },
          body: (pc.localDescription && pc.localDescription.sdp) || offer.sdp
        });
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        const answerSdp = await res.text();
        await pc.setRemoteDescription({ type: 'answer', sdp: answerSdp });
      } catch (e) {
        statusText.textContent = `连接失败: ${e.message}`;
      }
    }

    function connectWs() {
      if (ws) { try { ws.close(); } catch {} }
      const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const q = token ? `?token=${encodeURIComponent(token)}` : '';
      ws = new WebSocket(`${proto}//${location.host}/ws/rooms/${roomId}${q}`);
      ws.onmessage = (ev) => {
        const msg = JSON.parse(ev.data);
        if (msg.type === 'roomState') {
          roomTitle.textContent = msg.payload.title;
          updateLive(msg.payload.isLive);
          viewerBadge.textContent = `${msg.payload.viewerCount} 人观看`;
          document.getElementById('likeBadge').textContent = `❤️ ${msg.payload.likeCount || 0}`;
          const ann = document.getElementById('annBar');
          if (msg.payload.announcement) { ann.textContent = '📢 ' + msg.payload.announcement; ann.classList.remove('hidden'); }
          else { ann.classList.add('hidden'); }
        } else if (msg.type === 'viewerCount') {
          viewerBadge.textContent = `${msg.payload.count} 人观看`;
        } else if (msg.type === 'streamStatus') {
          updateLive(msg.payload.isLive);
        } else if (msg.type === 'stats') {
          bitrateBadge.textContent = `${msg.payload.estimatedBitrateKbps} kbps`;
          viewerBadge.textContent = `${msg.payload.viewerCount} 人观看`;
        } else if (msg.type === 'chatHistory') {
          chatList.innerHTML = '';
          msg.payload.forEach(m => appendChat(m, false));
        } else if (msg.type === 'chatCleared') {
          chatList.innerHTML = '';
        } else if (msg.type === 'reaction') {
          document.getElementById('likeBadge').textContent = `❤️ ${msg.payload.totalLikes}`;
        } else if (msg.type === 'chat') {
          appendChat(msg.payload, true);
        }
      };
    }

    function sendReact(emoji) {
      if (ws && ws.readyState === 1) {
        ws.send(JSON.stringify({ type: 'reaction', payload: { emoji } }));
      }
    }

    function updateLive(isLive) {
      liveDot.classList.toggle('live', !!isLive);
    }

    function appendChat(m, fly) {
      const div = document.createElement('div');
      div.className = 'chat-msg';
      if (m.isHost) {
        const tag = document.createElement('span');
        tag.className = 'host-tag';
        tag.textContent = '主播';
        div.append(tag);
      }
      const s = document.createElement('span');
      s.className = 'chat-sender';
      s.textContent = m.sender + ':';
      const c = document.createElement('span');
      c.textContent = m.content;
      div.append(s, c);
      chatList.appendChild(div);
      chatList.scrollTop = chatList.scrollHeight;

      if (fly && danmakuEnabled) {
        const dm = document.createElement('div');
        dm.className = 'dm-item';
        dm.style.top = `${8 + Math.random() * 68}%`;
        dm.style.color = m.color || '#ffffff';
        dm.textContent = m.content;
        danmakuLayer.appendChild(dm);
        setTimeout(() => dm.remove(), 7600);
      }
    }

    document.getElementById('chatForm').onsubmit = (e) => {
      e.preventDefault();
      const content = chatInput.value.trim();
      if (!content || !ws || ws.readyState !== 1) return;
      ws.send(JSON.stringify({
        type: 'chat',
        payload: { sender: nickInput.value || '局域网观众', content, color: '#ffffff' }
      }));
      chatInput.value = '';
    };

    document.getElementById('reconnectBtn').onclick = () => connectWhep();
    document.getElementById('unmuteBtn').onclick = () => {
      video.muted = !video.muted;
      document.getElementById('unmuteBtn').textContent = video.muted ? '开启声音' : '静音';
    };
    document.getElementById('dmToggleBtn').onclick = () => {
      danmakuEnabled = !danmakuEnabled;
      document.getElementById('dmToggleBtn').textContent = `弹幕: ${danmakuEnabled ? '开' : '关'}`;
    };
    document.getElementById('fsBtn').onclick = () => {
      if (document.fullscreenElement) document.exitFullscreen();
      else document.querySelector('.stage').requestFullscreen?.();
    };

    setInterval(() => {
      if (video.videoWidth > 0) {
        resStat.textContent = `${video.videoWidth}×${video.videoHeight}`;
      }
    }, 1000);

    init();
  </script>
</body>
</html>
"#;
