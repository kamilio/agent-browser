use agent_browser_page_runtime::{DocumentLimits, Limits, PageRuntime};
use std::time::Duration;

fn test_limits() -> Limits {
    Limits {
        memory_bytes: 64 * 1024 * 1024,
        stack_bytes: 2 * 1024 * 1024,
        source_bytes: 4 * 1024 * 1024,
    }
}

#[test]
fn whatwg_url_search_params_formdata_headers_and_storage_conformance() {
    let html = r#"<!doctype html>
    <html>
      <body>
        <form id="checkout-form">
          <input name="email" type="email" value="alice@example.org" />
          <input name="coupon" type="text" value="IGNORED" disabled />
          <input name="newsletter" type="checkbox" value="yes" checked />
          <input name="sms" type="checkbox" value="yes" />
          <input name="plan" type="radio" value="starter" />
          <input name="plan" type="radio" value="pro" checked />
          <textarea name="notes">Ship fast</textarea>
          <button id="pay-btn" type="submit" name="intent" value="pay_now">Pay</button>
        </form>
        <input name="ext_token" value="csrf-999" form="checkout-form" />
      </body>
    </html>"#;

    let mut page = PageRuntime::load_html_with_setup(
        test_limits(),
        html,
        "https://shop.example.org/checkout?initial=1",
        Some(DocumentLimits::default()),
        Duration::from_secs(5),
        |_| Ok(()),
    )
    .expect("load_html");

    let out = page
        .evaluate_to_string(
            r#"(() => {
                // 1. WHATWG URL <-> URLSearchParams two-way binding
                const u = new URL('/api/v1/items?b=2&a=1', 'https://shop.example.org');
                u.searchParams.sort();
                u.searchParams.set('q', 'rust browser');
                u.searchParams.append('tag', 'fast');
                const hrefAfterParams = u.toString();
                u.search = '?override=true';
                const paramAfterSearch = u.searchParams.get('override');

                // 2. Iterable URLSearchParams & size
                const p2 = new URLSearchParams([['x', '10'], ['y', '20']]);
                const p2Pairs = [];
                for (const [k, v] of p2) p2Pairs.push(`${k}:${v}`);

                // 3. WHATWG FormData(form, submitter)
                const form = document.getElementById('checkout-form');
                const btn = document.getElementById('pay-btn');
                const fd = new FormData(form, btn);
                const fdPairs = [];
                for (const [k, v] of fd) fdPairs.push(`${k}=${v}`);

                // 4. WHATWG Headers case-insensitivity & iteration
                const hdrs = new Headers({ 'Content-Type': 'application/json', 'X-Custom': 'A' });
                hdrs.append('x-custom', 'B');

                // 5. Storage identity & Proxy property access
                const sameStorage = window.localStorage === window.localStorage;
                localStorage.sessionToken = 'tok-123';
                const readToken = localStorage.getItem('sessionToken') + ':' + localStorage.sessionToken;
                delete localStorage.sessionToken;
                const afterDelete = localStorage.getItem('sessionToken');

                return JSON.stringify({
                    hrefAfterParams,
                    paramAfterSearch,
                    p2Size: p2.size,
                    p2Pairs,
                    fdPairs,
                    contentType: hdrs.get('content-type'),
                    xCustom: hdrs.get('X-CUSTOM'),
                    sameStorage,
                    readToken,
                    afterDelete,
                });
            })()"#,
            "whatwg_conformance.js",
            Duration::from_secs(5),
        )
        .expect("evaluate");

    assert_eq!(
        out,
        r#"{"hrefAfterParams":"https://shop.example.org/api/v1/items?a=1&b=2&q=rust+browser&tag=fast","paramAfterSearch":"true","p2Size":2,"p2Pairs":["x:10","y:20"],"fdPairs":["email=alice@example.org","newsletter=yes","plan=pro","notes=Ship fast","ext_token=csrf-999","intent=pay_now"],"contentType":"application/json","xCustom":"A, B","sameStorage":true,"readToken":"tok-123:tok-123","afterDelete":null}"#
    );
    let entries = page
        .evaluate_to_string(
            r#"(() => {
                const data = new FormData();
                data.append('a', 1); data.append('b', 2); data.append('a', 3);
                const keys = data.keys();
                const first = keys.next().value;
                data.set('a', new Blob(['data']), 'upload.txt');
                data.delete('b');
                data.append('c', null);
                const pair = data.entries().next().value;
                pair[1] = 0;
                return [first, ...keys, data.get('a').name, typeof data.get('c')].join(',');
            })()"#,
            "formdata_entries.js",
            Duration::from_secs(5),
        )
        .expect("mutate entries during iteration");
    assert_eq!(entries, "a,c,upload.txt,string");
}

#[test]
fn w3c_events_testing_library_and_axios_url_conformance() {
    let html = r#"<!doctype html>
    <html>
      <body>
        <div id="outer">
          <form id="f">
            <input id="inp" type="text" />
            <button id="btn" type="submit">Go</button>
          </form>
        </div>
      </body>
    </html>"#;

    let mut page = PageRuntime::load_html_with_setup(
        test_limits(),
        html,
        "https://app.example.org/dashboard/index.html",
        Some(DocumentLimits::default()),
        Duration::from_secs(5),
        |_| Ok(()),
    )
    .expect("load_html");

    let out = page
        .evaluate_to_string(
            r#"(() => {
                // 1. Axios isURLSameOrigin anchor parsing test
                const resolveUrl = (url) => {
                    const a = document.createElement('a');
                    a.setAttribute('href', url);
                    return {
                        protocol: a.protocol ? a.protocol.replace(/:$/, '') : '',
                        host: a.host,
                        search: a.search ? a.search.replace(/^\?/, '') : '',
                        hash: a.hash ? a.hash.replace(/^#/, '') : '',
                        hostname: a.hostname,
                        port: a.port,
                        pathname: a.pathname.charAt(0) === '/' ? a.pathname : '/' + a.pathname,
                    };
                };
                const originUrl = resolveUrl(window.location.href);
                const relUrl = resolveUrl('/graphql/gql_POST?q=Login#top');
                const sameOrigin = relUrl.protocol === originUrl.protocol && relUrl.host === originUrl.host;

                // 2. W3C / @testing-library/user-event Event constructors
                const me = new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 42, clientY: 84, ctrlKey: true });
                const pe = new PointerEvent('pointerdown', { bubbles: true, pointerId: 7, pointerType: 'touch', isPrimary: false });
                const ke = new KeyboardEvent('keydown', { bubbles: true, key: 'Enter', code: 'Enter', shiftKey: true });
                const ie = new InputEvent('input', { bubbles: true, data: 'Z', inputType: 'insertText' });
                const fe = new FocusEvent('focusin', { bubbles: true, relatedTarget: document.body });
                const se = new SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: document.getElementById('btn') });
                const msgEv = new MessageEvent('message', { data: { hello: 'world' }, origin: 'https://app.example.org' });

                const phases = [];
                const outer = document.getElementById('outer');
                const btn = document.getElementById('btn');
                outer.addEventListener('click', (e) => phases.push(`capture:${e.eventPhase}:${e.clientX}:${e.getModifierState('Control')}`), { capture: true });
                btn.addEventListener('click', (e) => phases.push(`target:${e.eventPhase}:${e.srcElement.id}`));
                outer.addEventListener('click', (e) => phases.push(`bubble:${e.eventPhase}`));
                btn.dispatchEvent(me);

                return JSON.stringify({
                    sameOrigin,
                    relPath: relUrl.pathname,
                    relSearch: relUrl.search,
                    relHash: relUrl.hash,
                    pointer: [pe instanceof MouseEvent, pe.pointerId, pe.pointerType, pe.isPrimary],
                    keyboard: [ke instanceof UIEvent, ke.key, ke.getModifierState('Shift')],
                    inputEv: [ie.data, ie.inputType],
                    focusRelated: fe.relatedTarget === document.body,
                    submitterId: se.submitter && se.submitter.id,
                    msgData: msgEv.data.hello,
                    phases,
                });
            })()"#,
            "events_and_axios.js",
            Duration::from_secs(5),
        )
        .expect("evaluate");

    assert_eq!(
        out,
        r#"{"sameOrigin":true,"relPath":"/graphql/gql_POST","relSearch":"q=Login","relHash":"top","pointer":[true,7,"touch",false],"keyboard":[true,"Enter",true],"inputEv":["Z","insertText"],"focusRelated":true,"submitterId":"btn","msgData":"world","phases":["capture:1:42:true","target:2:btn","bubble:3"]}"#
    );
}

#[test]
fn automations_notetaker_page_scripts_execute_natively() {
    let html = r#"<!doctype html>
    <html>
      <head><title>Original Meeting Title</title></head>
      <body>
        <div aria-live="polite" aria-label="In-call messages">
          <div data-message-id="msg-1" data-sender-name="Alice">
            <span data-message-text>Welcome to the meeting</span>
          </div>
        </div>
      </body>
    </html>"#;

    let mut page = PageRuntime::load_html_with_setup(
        test_limits(),
        html,
        "https://meet.google.com/abc-defg-hij",
        Some(DocumentLimits::default()),
        Duration::from_secs(5),
        |_| Ok(()),
    )
    .expect("load_html");

    // 1. Execute exact `track-audio-page.js` logic from automations/packages/zoom-notetaker/src/track-audio-page.js
    let track_audio_script = r#"(() => {
	if (window !== window.top || globalThis.__notetakerTrackAudio || !globalThis.RTCPeerConnection) return;
	const documentId = crypto.randomUUID();
	const tracks = new Map();
	const seen = new WeakSet();
	let nextId = 0;
	let context;
	let owner;
	let running = false;
	let paused = false;
	let failure;
	let queue = [];
	const encodePcm = buffer => {
		const bytes = new Uint8Array(buffer);
		return typeof bytes.toBase64 === "function" ? bytes.toBase64() : btoa(String.fromCharCode(...bytes));
	};
	const release = entry => {
		try { entry.node?.disconnect(); } catch {}
		try { entry.source?.disconnect(); } catch {}
		try { entry.mute?.disconnect(); } catch {}
		try { entry.clone?.stop(); } catch {}
		if (entry.node) { entry.node.port.onmessage = null; entry.node.onprocessorerror = null; }
		entry.node = entry.source = entry.mute = entry.clone = undefined;
	};
	const stop = requester => {
		if (requester !== undefined && requester !== owner) return;
		running = false;
		queue = [];
		for (const entry of tracks.values()) release(entry);
		const closing = context;
		context = undefined;
		void closing?.close().catch(() => {});
	};
	const fail = code => { failure = code; stop(); };
	const attach = entry => {
		if (!running || !context || entry.node || entry.track.readyState === "ended") return;
		try {
			entry.clone = entry.track.clone();
			entry.source = context.createMediaStreamSource(new MediaStream([entry.clone]));
			entry.node = new AudioWorkletNode(context, "capture-pcm");
			entry.mute = context.createGain();
			entry.mute.gain.value = 1e-3;
			entry.source.connect(entry.node).connect(entry.mute).connect(context.destination);
			const audioContext = context;
			let clock;
			entry.node.port.onmessage = event => {
				if (!running || paused || context !== audioContext) return;
				if (Number.isFinite(event.data?.clock)) { clock = event.data.clock; return; }
				if (!(event.data instanceof ArrayBuffer)) return;
				if (!Number.isFinite(clock) || event.data.byteLength > 32000) { fail("invalid-pcm"); return; }
				if (queue.length >= 32) { fail("page-backpressure"); return; }
				const pageAt = performance.timeOrigin + performance.now() - Math.max(0, audioContext.currentTime - clock) * 1000;
				queue.push({ channel: entry.id, sequence: entry.sequence++, pageAt, data: encodePcm(event.data) });
			};
			entry.node.onprocessorerror = () => fail("worklet-failed");
			if (paused) entry.node.port.postMessage({ id: 1, paused: true });
		} catch { fail("track-attach-failed"); }
	};
	const observe = track => {
		if (!track || track.kind !== "audio" || seen.has(track) || failure) return;
		seen.add(track);
		if (tracks.size >= 16 || nextId >= 64) { fail("track-limit"); return; }
		const entry = { id: `${documentId}:${++nextId}`, track, sequence: 0 };
		tracks.set(track, entry);
		track.addEventListener("ended", () => { release(entry); tracks.delete(track); }, { once: true });
		attach(entry);
	};
	const Original = globalThis.RTCPeerConnection;
	globalThis.RTCPeerConnection = new Proxy(Original, {
		construct(target, args, newTarget) {
			const connection = Reflect.construct(target, args, newTarget);
			try { connection.addEventListener("track", event => { try { if (!connection.__notetakerInternal) observe(event.track); } catch { fail("track-observe-failed"); } }); }
			catch { fail("track-observe-failed"); }
			return connection;
		},
	});
	globalThis.__notetakerTrackAudio = {
		async start(workletSource, requester) {
			if (running || failure) return false;
			owner = requester;
			const starting = new AudioContext({ sampleRate: 16000 });
			context = starting;
			const url = URL.createObjectURL(new Blob([workletSource], { type: "text/javascript" }));
			try {
				await starting.audioWorklet.addModule(url);
				if (context !== starting) return false;
				if (starting.sampleRate !== 16000) throw Error("sample-rate");
				running = true;
				for (const entry of tracks.values()) attach(entry);
				await starting.resume();
				return running;
			} catch { if (context === starting) fail("start-failed"); return false; }
			finally { URL.revokeObjectURL(url); }
		},
		drain(requester) {
			if (requester !== undefined && requester !== owner) return { documentId, running: false, chunks: [] };
			return { documentId, running, failure, tracks: tracks.size, chunks: queue.splice(0, 16) };
		},
		setPaused(value, requester) {
			if (requester !== undefined && requester !== owner) return false;
			paused = value === true;
			queue = [];
			for (const entry of tracks.values()) entry.node?.port.postMessage({ id: 1, paused });
			return true;
		},
		stop,
	};
})()"#;
    page.evaluate(track_audio_script, "track-audio-page.js", Duration::from_secs(5))
        .expect("evaluate track-audio-page.js");

    // 2. Execute exact `speech-capture-peer.js` from automations/packages/zoom-notetaker/src/speech-capture-peer.js
    let speech_peer_script = r#"globalThis.__NotetakerSpeechCapturePeer = class {
	constructor(stream, onFailure = () => {}) {
		this.closed = false;
		this.peer = new RTCPeerConnection({ iceServers: [] });
		this.peer.__notetakerInternal = true;
		this.stream = stream?.clone();
		this.remoteStream = undefined;
		this.peer.ontrack = event => {
			if (this.closed) { event.track.stop(); return; }
			if (event.track.kind !== "audio" || this.remoteStream) { onFailure(); return; }
			this.remoteStream = new MediaStream([event.track]);
			this.element = document.createElement("audio");
			this.element.muted = true;
			this.element.srcObject = this.remoteStream;
			void this.element.play().catch(() => { if (!this.closed) onFailure(); });
			event.track.onended = () => { if (!this.closed) onFailure(); };
		};
		this.peer.onconnectionstatechange = () => {
			clearTimeout(this.disconnectedTimer);
			if (this.closed) return;
			if (["failed", "closed"].includes(this.peer.connectionState)) onFailure();
		};
		for (const track of this.stream?.getAudioTracks() ?? []) {
			track.onended = () => { if (!this.closed) onFailure(); };
			this.peer.addTrack(track, this.stream);
		}
	}
	async wait(check) {
		const deadline = Date.now() + 5000;
		while (!check()) {
			if (this.closed || ["failed", "closed"].includes(this.peer.connectionState) || Date.now() >= deadline) throw new Error("Speech capture connection unavailable");
			await new Promise(resolve => setTimeout(resolve, 20));
		}
		if (this.closed) throw new Error("Speech capture connection closed");
	}
	async offer() {
		await this.peer.setLocalDescription(await this.peer.createOffer());
		await this.wait(() => this.peer.iceGatheringState === "complete");
		return { type: this.peer.localDescription.type, sdp: this.peer.localDescription.sdp };
	}
	async connect(answer) {
		await this.peer.setRemoteDescription(answer);
		await this.wait(() => this.peer.connectionState === "connected");
	}
	async received() {
		await this.wait(() => this.peer.connectionState === "connected" && !!this.remoteStream);
		return this.remoteStream;
	}
	close() {
		if (this.closed) return;
		this.closed = true;
		this.peer.close();
		this.element?.pause();
		if (this.element) this.element.srcObject = null;
		for (const track of this.stream?.getTracks() ?? []) track.stop();
		for (const track of this.remoteStream?.getTracks() ?? []) track.stop();
	}
};"#;
    page.evaluate(speech_peer_script, "speech-capture-peer.js", Duration::from_secs(5))
        .expect("evaluate speech-capture-peer.js");

    // 3. Execute exact `capture-title.js` and `google-meet-chat-page.js`
    let capture_title_script = r#"globalThis.__notetakerPinCaptureTitle = (title) => {
	globalThis.__notetakerCaptureTitle?.release();
	let original = document.title;
	const observer = new MutationObserver(() => {
		if (document.title === title) return;
		original = document.title;
		pin();
	});
	const pin = () => {
		observer.disconnect();
		document.title = title;
		observer.observe(document.head ?? document.documentElement, {
			childList: true,
			subtree: true,
			characterData: true,
		});
	};
	const release = () => {
		clearTimeout(timer);
		observer.disconnect();
		if (document.title === title) document.title = original;
		globalThis.__notetakerCaptureTitle = undefined;
	};
	const timer = setTimeout(release, 30000);
	globalThis.__notetakerCaptureTitle = { release };
	pin();
	globalThis.__notetakerPinCaptureTitle = undefined;
};"#;
    page.evaluate(capture_title_script, "capture-title.js", Duration::from_secs(5))
        .expect("evaluate capture-title.js");

    let meet_chat_script = r#"(() => {
	const documentId = crypto.randomUUID();
	const containerSelector = '[aria-live="polite"][aria-label*="message" i],[aria-label="In-call messages"],[data-panel-id="2"] [role="log"],div[jsname="xySENc"]';
	const ids = new WeakMap();
	const seen = new WeakMap();
	const historical = new WeakSet();
	const historicalSignatures = new Set();
	let initialized = false;
	const pending = [];
	let sequence = 0;
	let identity = 0;
	let droppedThrough = 0;
	let characters = 0;
	const scan = () => {
		const container = document.querySelector(containerSelector);
		if (!container) return { status: 'unavailable' };
		const initial = !initialized;
		initialized = true;
		let partial = false;
		for (const row of [...container.querySelectorAll('[data-message-id],[data-sender-name],div[jsname="dTKtvb"]')].slice(-2048)) {
			if (row.parentElement?.closest('[data-message-id],[data-sender-name],div[jsname="dTKtvb"]')) continue;
			if (initial) historical.add(row);
			const sender = (row.getAttribute('data-sender-name') || '').trim();
			const text = (row.querySelector('[data-message-text]')?.textContent || '').trim();
			if (!sender || !text) { partial = true; continue; }
			const signature = JSON.stringify([sender, text]);
			if (initial) historicalSignatures.add(signature);
			if (seen.get(row) === signature) continue;
			seen.set(row, signature);
			let id = row.getAttribute('data-message-id') || ids.get(row);
			if (!id) { id = `meet:${documentId}:${++identity}`; ids.set(row, id); }
			pending.push({ sequence: ++sequence, message: { id, sender, text, isSelf: false, scope: 'everyone', observedAt: Date.now(), historical: historical.has(row) || historicalSignatures.has(signature) } });
			characters += text.length;
		}
		return { status: partial ? 'partial' : 'available' };
	};
	const poll = setInterval(scan, 200);
	globalThis.__notetakerChat = {
		containsChat(element) { return Boolean(element.matches(containerSelector) || element.querySelector(containerSelector)); },
		read(after, acknowledgedDocument) {
			if (acknowledgedDocument !== documentId) after = 0;
			const { status } = scan();
			while (pending.length && pending[0].sequence <= after) characters -= pending.shift().message.text.length;
			return { status: droppedThrough > after ? 'partial' : status, cursor: sequence, documentId, messages: pending.filter(entry => entry.sequence > after).map(entry => entry.message) };
		},
		stop() { clearInterval(poll); },
	};
})();"#;
    page.evaluate(meet_chat_script, "google-meet-chat-page.js", Duration::from_secs(5))
        .expect("evaluate google-meet-chat-page.js");

    page.evaluate(
        r#"(() => {
            // Drive __notetakerTrackAudio with a simulated remote WebRTC peer connection
            const pc = new RTCPeerConnection();
            pc.receiveRemoteAudioTrack('u-1', 'Alice', [100, -100, 200, -200], 16000, 10);
            window.__startResult = false;
            globalThis.__notetakerTrackAudio.start('class P extends AudioWorkletProcessor { process() { return true; } } registerProcessor("capture-pcm", P);', 'req-1')
                .then(r => { window.__startResult = r; });

            // Drive __notetakerPinCaptureTitle
            globalThis.__notetakerPinCaptureTitle('Pinned Bot Title');
            document.title = 'Site Tried To Overwrite Title';

            // Drive __notetakerChat (add a new live chat message after initial scan)
            window.__firstRead = globalThis.__notetakerChat.read(0, '');
            const container = document.querySelector('[aria-live="polite"][aria-label*="message" i]');
            const newRow = document.createElement('div');
            newRow.setAttribute('data-message-id', 'msg-2');
            newRow.setAttribute('data-sender-name', 'Bob');
            const span = document.createElement('span');
            span.setAttribute('data-message-text', '');
            span.textContent = 'Can everyone hear me?';
            newRow.appendChild(span);
            container.appendChild(newRow);
            window.__secondRead = globalThis.__notetakerChat.read(window.__firstRead.cursor, window.__firstRead.documentId);
            globalThis.__notetakerChat.stop();

            // Drive __NotetakerSpeechCapturePeer
            const mediaStream = new MediaStream([new MediaStreamTrack('audio', 'Mic')]);
            const speechPeer = new globalThis.__NotetakerSpeechCapturePeer(mediaStream);
            window.__peerConnected = false;
            speechPeer.offer()
                .then(offer => speechPeer.connect({ type: 'answer', sdp: offer.sdp }))
                .then(() => speechPeer.received())
                .then(remote => {
                    window.__peerConnected = Boolean(remote && remote.getAudioTracks().length === 1);
                    speechPeer.close();
                });
        })()"#,
        "drive-notetaker-scripts.js",
        Duration::from_secs(5),
    )
    .expect("drive scripts");

    let out = page
        .evaluate_to_string(
            r#"JSON.stringify({
                startResult: window.__startResult,
                running: globalThis.__notetakerTrackAudio.drain('req-1').running,
                tracks: globalThis.__notetakerTrackAudio.drain('req-1').tracks,
                pinnedTitle: document.title,
                firstCount: window.__firstRead.messages.length,
                firstHistorical: window.__firstRead.messages[0].historical,
                secondCount: window.__secondRead.messages.length,
                secondSender: window.__secondRead.messages[0].sender,
                secondText: window.__secondRead.messages[0].text,
                secondHistorical: window.__secondRead.messages[0].historical,
                peerConnected: window.__peerConnected,
            })"#,
            "read-notetaker-results.js",
            Duration::from_secs(5),
        )
        .expect("read results");

    assert_eq!(
        out,
        r#"{"startResult":true,"running":true,"tracks":1,"pinnedTitle":"Pinned Bot Title","firstCount":1,"firstHistorical":true,"secondCount":1,"secondSender":"Bob","secondText":"Can everyone hear me?","secondHistorical":false,"peerConnected":true}"#
    );
}

/// Suite 4: Vite ES Module `__vitePreload` + `import.meta.url` + `<link rel="stylesheet">` load events + `#/login` hash router
#[test]
fn vite_es_module_preload_css_link_onload_and_vue_router_hash_conformance() {
    let html = r#"<!doctype html>
<html>
  <head><title>Zoom Sign In SPA</title></head>
  <body>
    <div id="app"></div>
    <div id="upcomingMeetingDialog" class="modaldialog hideme">
      <h4>Upcoming Meetings</h4>
      <button>Start a New Meeting</button>
    </div>
    <script>
      window.dataForFE = { pageType: 'Login' };
    </script>
    <script type="module" src="https://zoom.example/fe-static/js/app.js"></script>
    <script type="module" src="https://zoom.example/fe-static/js/runtime-helpers.js"></script>
  </body>
</html>"#;

    let mut page = PageRuntime::load_html_with_setup(
        test_limits(),
        html,
        "https://zoom.example/signin?_ics=123#/login",
        None,
        Duration::from_secs(5),
        |p| {
            for (name, css) in [("ui", "#app{width:311px}"), ("login", "#app{height:73px}")] {
                p.register_virtual_response_with_headers(
                    &format!("/fe-static/css/{name}.css"), 200,
                    vec![("Content-Type".into(), "text/css".into())], css,
                )?;
            }
            p.register_module(
                "https://zoom.example/fe-static/js/runtime-helpers.js",
                r#"
                const seen = {};
                export function __vitePreload(preloadModule, deps, importerUrl) {
                    let promise = Promise.resolve();
                    if (deps && deps.length > 0) {
                        promise = Promise.allSettled(deps.map(dep => {
                            const href = new URL(dep, importerUrl).href;
                            if (href in seen) return;
                            seen[href] = true;
                            const isCss = href.endsWith('.css');
                            const link = document.createElement('link');
                            link.rel = isCss ? 'stylesheet' : 'modulepreload';
                            link.href = href;
                            document.head.appendChild(link);
                            if (isCss) {
                                return new Promise((resolve, reject) => {
                                    link.addEventListener('load', () => { link.dataset.loaded = 'yes'; resolve(); });
                                    link.addEventListener('error', () => reject(new Error('CSS load failed')));
                                });
                            }
                        }));
                    }
                    return promise.then(() => preloadModule());
                }
                "#,
            )?;
            p.register_module(
                "https://zoom.example/fe-static/js/app.js",
                r#"
                import { __vitePreload } from "./runtime-helpers.js";
                let runtimeState = {};
                export function getState() { return runtimeState; }
                runtimeState = window.dataForFE || {};
                __vitePreload(
                    () => import("./router-entry.js").then(m => m.mountApp()),
                    ["../css/ui.css", "../css/login.css"],
                    import.meta.url
                );
                "#,
            )?;
            p.register_module(
                "https://zoom.example/fe-static/js/router-entry.js",
                r#"
                import { getState } from "./app.js";
                export function mountApp() {
                    const st = getState();
                    const route = window.location.hash || '#/login';
                    const app = document.getElementById('app');
                    app.innerHTML = `<h1>Sign in</h1><p data-route="${route}" data-page="${st.pageType}">Enter email</p><input id="email" type="email" /><button id="next-btn">Next</button>`;
                }
                "#,
            )?;
            Ok(())
        },
    )
    .expect("load vite module SPA");

    let res = page
        .evaluate_to_string(
            r#"JSON.stringify({
                heading: document.querySelector('#app h1')?.textContent,
                route: document.querySelector('#app p')?.getAttribute('data-route'),
                pageType: document.querySelector('#app p')?.getAttribute('data-page'),
                hasEmailInput: !!document.getElementById('email'),
                cssLinksLoaded: document.querySelectorAll('head link[data-loaded=yes]').length,
                appSize: [document.getElementById('app').offsetWidth, document.getElementById('app').offsetHeight],
                visibleText: document.body.innerText
            })"#,
            "verify-vite-spa.js",
            Duration::from_secs(5),
        )
        .expect("verify vite spa");

    let md = page.extract_markdown().expect("markdown");
    assert!(
        md.contains("# Sign in") && !md.contains("Upcoming Meetings"),
        "Expected `# Sign in` and hidden `.hideme` dialog excluded, got:\n{md}"
    );
    assert!(
        res.contains(r#""heading":"Sign in""#)
            && res.contains(r##""route":"#/login""##)
            && res.contains(r#""pageType":"Login""#)
            && res.contains(r#""hasEmailInput":true"#)
            && res.contains(r#""cssLinksLoaded":2"#)
            && res.contains(r#""appSize":[311,73]"#),
        "Unexpected Vite SPA result: {res}"
    );
}

/// Suite 5: React 18 Controlled Inputs, List Reconciliation, and Webpack Dynamic `<script>` Chunk Loading
#[test]
fn react_18_reconciliation_controlled_forms_and_webpack_chunk_loading_conformance() {
    let html = r#"<!doctype html>
<html>
  <head></head>
  <body>
    <div id="root">
      <input id="email" type="text" value="" />
      <input id="remember" type="checkbox" />
      <ul id="items"><li data-key="a">Alpha</li><li data-key="b">Beta</li><li data-key="c">Gamma</li></ul>
    </div>
  </body>
</html>"#;

    let mut page = PageRuntime::from_html(test_limits(), html, "https://app.example/login", None)
        .expect("from_html");
    page.register_virtual_response(
        "https://app.example/chunks/auth-chunk.js",
        200,
        r#"window.__webpackChunkLoaded = { version: "18.3.1", ready: true };"#,
    )
    .expect("register chunk");

    page.evaluate(
        r#"
        function attachReactValueTracker(node) {
            const isCheck = node.type === 'checkbox' || node.type === 'radio';
            const prop = isCheck ? 'checked' : 'value';
            const desc = Object.getOwnPropertyDescriptor(node.constructor.prototype, prop);
            let cur = isCheck ? String(node.checked) : String(node.value);
            Object.defineProperty(node, prop, {
                configurable: true,
                get() { return desc.get.call(this); },
                set(v) {
                    cur = String(v);
                    desc.set.call(this, v);
                }
            });
            node._valueTracker = {
                getValue() { return cur; },
                setValue(v) { cur = String(v); }
            };
        }
        const email = document.getElementById('email');
        const remember = document.getElementById('remember');
        attachReactValueTracker(email);
        attachReactValueTracker(remember);
        window.__events = [];
        document.getElementById('root').addEventListener('input', (e) => {
            const t = e.target;
            const prev = t._valueTracker.getValue();
            const next = t.type === 'checkbox' ? String(t.checked) : String(t.value);
            if (prev !== next) {
                t._valueTracker.setValue(next);
                window.__events.push(t.id + ':' + next);
            }
        });
        "#,
        "setup-react-tracker.js",
        Duration::from_secs(5),
    )
    .expect("setup react tracker");

    let email_id = page
        .query_selector("#email")
        .expect("query")
        .expect("email node");
    page.set_input_value(email_id, "alice@example.com", Duration::from_secs(5))
        .expect("set input value");

    page.evaluate(
        r#"(() => {
            const ul = document.getElementById('items');
            const [a, b, c] = Array.from(ul.children);
            ul.insertBefore(c, a);
            const order = Array.from(ul.children).map(li => li.getAttribute('data-key')).join(',');

            const s = document.createElement('script');
            s.src = '/chunks/auth-chunk.js';
            s.onload = () => {
                window.__reactChunkOut = JSON.stringify({
                    events: window.__events,
                    order,
                    chunk: window.__webpackChunkLoaded
                });
            };
            document.head.appendChild(s);
        })()"#,
        "reconcile-and-load-chunk.js",
        Duration::from_secs(5),
    )
    .expect("reconcile and load chunk");
    page.advance_timers(Duration::ZERO, Duration::from_secs(5))
        .expect("run the external script task");
    let out = page
        .evaluate_to_string("window.__reactChunkOut", "read-react-chunk.js", Duration::from_secs(5))
        .expect("read react chunk");

    assert_eq!(
        out,
        r#"{"events":["email:alice@example.com"],"order":"c,a,b","chunk":{"version":"18.3.1","ready":true}}"#
    );
}

/// Suite 6: `ClipboardItem`, WebAuthn `PublicKeyCredential`, `<dialog>`, and `<details>` Conformance
#[test]
fn clipboard_item_webauthn_passkeys_and_dialog_details_conformance() {
    let mut page = PageRuntime::from_html(
        test_limits(),
        r#"<!doctype html><html><body>
            <dialog id="dlg"><p>Modal content</p></dialog>
            <details id="det"><summary>More info</summary><p>Secret details</p></details>
        </body></html>"#,
        "https://app.example/security",
        None,
    )
    .expect("from_html");

    page.evaluate(
        r#"(async () => {
            const item = new ClipboardItem({
                'text/plain': new Blob(['copied-passkey-token'], { type: 'text/plain' })
            });
            await navigator.clipboard.write([item]);
            const readItems = await navigator.clipboard.read();
            const readBlob = await readItems[0].getType('text/plain');
            const clipText = await readBlob.text();
            const textApi = await navigator.clipboard.readText();

            const uvpa = await PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable();
            const cond = await PublicKeyCredential.isConditionalMediationAvailable();

            const dlg = document.getElementById('dlg');
            const beforeOpen = dlg.open;
            dlg.showModal();
            const duringOpen = dlg.open;
            let closeEventFired = false;
            dlg.addEventListener('close', () => { closeEventFired = true; });
            dlg.close('confirmed');

            const det = document.getElementById('det');
            det.open = true;

            window.__clipWebauthnOut = JSON.stringify({
                clipText,
                textApi,
                uvpa,
                cond,
                beforeOpen,
                duringOpen,
                afterOpen: dlg.open,
                returnValue: dlg.returnValue,
                closeEventFired,
                detailsOpen: det.hasAttribute('open')
            });
        })()"#,
        "test-clipboard-webauthn-dialog.js",
        Duration::from_secs(5),
    )
    .expect("eval clipboard webauthn dialog");
    let out = page
        .evaluate_to_string("window.__clipWebauthnOut", "read-clip-webauthn.js", Duration::from_secs(5))
        .expect("read clip webauthn");

    assert_eq!(
        out,
        r#"{"clipText":"copied-passkey-token","textApi":"copied-passkey-token","uvpa":true,"cond":true,"beforeOpen":false,"duringOpen":true,"afterOpen":false,"returnValue":"confirmed","closeEventFired":true,"detailsOpen":true}"#
    );
}

/// Suite 7: Verbatim `google-meet-media-page.js` & `google-meet-chat-page.js` Conformance
/// (Ported directly from `/home/kjopek/automations/packages/zoom-notetaker/src/google-meet-media.test.ts` & `google-meet.browser.test.ts`)
#[test]
fn google_meet_media_protobuf_deflate_and_chat_page_conformance() {
    let html = r#"<!doctype html>
<html>
  <body>
    <div aria-live="polite" aria-label="In-call Chat Messages">
      <div data-message-id="m-1" data-sender-name="Alice"><span data-message-text>Hello Meet</span></div>
    </div>
  </body>
</html>"#;

    let mut page = PageRuntime::from_html(
        test_limits(),
        html,
        "https://meet.google.com/abc-defg-hij",
        None,
    )
    .expect("from_html");

    let meet_media_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/google-meet-media-page.js",
    )
    .expect("read google-meet-media-page.js");
    let meet_chat_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/google-meet-chat-page.js",
    )
    .expect("read google-meet-chat-page.js");

    page.evaluate(
        &meet_media_js,
        "google-meet-media-page.js",
        Duration::from_secs(5),
    )
    .expect("eval google-meet-media-page.js");
    page.evaluate(
        &meet_chat_js,
        "google-meet-chat-page.js",
        Duration::from_secs(5),
    )
    .expect("eval google-meet-chat-page.js");

    page.evaluate(
        r#"(async () => {
            // Protobuf wire helpers matching google-meet-media.test.ts
            const varint = value => {
                const out = [];
                let v = BigInt(value);
                do {
                    let b = Number(v & 127n);
                    v >>= 7n;
                    if (v) b |= 128;
                    out.push(b);
                } while (v);
                return Uint8Array.from(out);
            };
            const field = (num, wire, payload) => {
                const tag = varint(num * 8 + wire);
                if (wire === 0) return Uint8Array.from([...tag, ...varint(payload)]);
                const bytes = typeof payload === 'string' ? new TextEncoder().encode(payload) : payload;
                return Uint8Array.from([...tag, ...varint(bytes.length), ...bytes]);
            };
            const meetUser = (id, name, status = 1) =>
                Uint8Array.from([...field(1, 2, id), ...field(2, 2, name), ...field(4, 0, status)]);
            const meetOutput = (device, stream, disabled = false) =>
                Uint8Array.from([
                    ...field(2, 0, 1),
                    ...field(4, 2, stream),
                    ...field(6, 2, device),
                    ...field(10, 2, field(1, 0, disabled ? 1 : 0))
                ]);
            const meetCollection = (users, outputs) => {
                const people = field(13, 2, field(1, 2, Uint8Array.from(users.flatMap(u => [...field(2, 2, u)]))));
                const devices = field(3, 2, Uint8Array.from(outputs.flatMap(o => [...field(2, 2, o)])));
                return field(1, 2, field(2, 2, Uint8Array.from([...devices, ...people])));
            };

            const peer = new RTCPeerConnection();
            const channel = peer.createDataChannel('collections');
            const track = new EventTarget();
            track.kind = 'audio';
            track.readyState = 'live';
            let csrcList = [];
            const receiver = {
                getContributingSources: () => csrcList,
                getSynchronizationSources: () => []
            };
            const trackEv = new Event('track');
            trackEv.track = track;
            trackEv.receiver = receiver;
            peer.dispatchEvent(trackEv);

            const compress = (raw) => new CompressionStream('deflate').compressSync(raw).buffer;
            const msgEv = new Event('message');
            msgEv.data = compress(meetCollection([meetUser('alice', 'Alice'), meetUser('bob', 'Bob')], [meetOutput('alice', '42'), meetOutput('bob', '43')]));
            channel.dispatchEvent(msgEv);

            await new Promise(r => setTimeout(r, 10));
            const now = performance.now();
            csrcList = [{ source: 42, audioLevel: 0.25, timestamp: now }];
            const singleSpeaker = __notetakerMeetMedia.sample();
            const roster = __notetakerMeetMedia.roster();

            csrcList = [
                { source: 42, audioLevel: 0.25, timestamp: now },
                { source: 43, audioLevel: 0.30, timestamp: now }
            ];
            const overlapSpeaker = __notetakerMeetMedia.sample();

            // Test oversized Blob rejection before reading arrayBuffer()
            let readCalled = false;
            const bigBlob = new Blob([new Uint8Array(1024 * 1024 + 1)]);
            bigBlob.arrayBuffer = async () => { readCalled = true; throw new Error('should not read'); };
            const bigEv = new Event('message');
            bigEv.data = bigBlob;
            channel.dispatchEvent(bigEv);
            await new Promise(r => setTimeout(r, 10));

            // Test Google Meet chat first (historical) and second (live) scan
            const chat1 = __notetakerChat.read(0, '');
            const container = document.querySelector('[aria-live="polite"]');
            const row2 = document.createElement('div');
            row2.setAttribute('data-message-id', 'm-2');
            row2.setAttribute('data-sender-name', 'Bob');
            row2.innerHTML = '<span data-message-text>Ready to present</span>';
            container.appendChild(row2);
            const chat2 = __notetakerChat.read(chat1.cursor, chat1.documentId);

            window.__meetConformanceOut = JSON.stringify({
                singleIds: singleSpeaker.ids,
                singleObserved: singleSpeaker.observed,
                singleAmbiguous: singleSpeaker.ambiguous,
                overlapAmbiguous: overlapSpeaker.ambiguous,
                rosterNames: roster.map(u => u.displayName),
                oversizedReadCalled: readCalled,
                rejectedCount: __notetakerMeetMedia.status().rejected,
                chat1Historical: chat1.messages[0].historical,
                chat2Sender: chat2.messages[0].sender,
                chat2Text: chat2.messages[0].text,
                chat2Historical: chat2.messages[0].historical
            });
        })()"#,
        "drive-google-meet.js",
        Duration::from_secs(5),
    )
    .expect("drive google meet");

    let _ = page.advance_timers(Duration::from_millis(50), Duration::from_secs(5));
    let out = page
        .evaluate_to_string(
            "window.__meetConformanceOut",
            "read-meet-out.js",
            Duration::from_secs(5),
        )
        .expect("read meet out");

    assert_eq!(
        out,
        r#"{"singleIds":["alice"],"singleObserved":true,"singleAmbiguous":false,"overlapAmbiguous":true,"rosterNames":["Alice","Bob"],"oversizedReadCalled":false,"rejectedCount":1,"chat1Historical":true,"chat2Sender":"Bob","chat2Text":"Ready to present","chat2Historical":false}"#
    );
}

/// Suite 8: Verbatim `meeting-speakers-page.js`, `virtual-camera-page.js`, and `speech-capture-peer.js` Conformance
/// (Ported directly from `speaker-observation.browser.test.ts`, `virtual-camera.browser.test.ts`, and `soundboard.browser.test.ts`)
#[test]
fn zoom_speakers_virtual_camera_and_speech_capture_peer_conformance() {
    let html = r#"<!doctype html>
<html>
  <head><style>section, div { width: 200px; height: 60px; }</style></head>
  <body>
    <section class="speaker-active-container__video-frame" data-user-id="123">
      <div class="video-avatar__avatar-footer"><span>Alice Host</span></div>
    </section>
    <section class="video-frame" data-user-id="456">
      <div class="video-avatar__avatar-footer"><span>Silent Invitee</span></div>
    </section>
  </body>
</html>"#;

    let mut page = PageRuntime::from_html(
        test_limits(),
        html,
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .expect("from_html");

    let speakers_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-speakers-page.js",
    )
    .expect("read meeting-speakers-page.js");
    let speech_peer_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/speech-capture-peer.js",
    )
    .expect("read speech-capture-peer.js");
    let virtual_cam_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/virtual-camera-page.js",
    )
    .expect("read virtual-camera-page.js");

    page.evaluate(&speakers_js, "meeting-speakers-page.js", Duration::from_secs(5))
        .expect("eval meeting-speakers-page.js");
    page.evaluate(&speech_peer_js, "speech-capture-peer.js", Duration::from_secs(5))
        .expect("eval speech-capture-peer.js");
    page.evaluate(
        &format!("({virtual_cam_js})({{ enabled: true, source: '', showRecordingStatus: true }})"),
        "virtual-camera-page.js",
        Duration::from_secs(5),
    )
    .expect("eval virtual-camera-page.js");

    page.evaluate(
        r#"(async () => {
            const speakerSample = globalThis.__notetakerSampleSpeakers();

            // Test virtual camera avatar + speech source mouth animation + getUserMedia + capabilities
            await globalThis.__notetakerCamera.setAvatar(true);
            globalThis.__notetakerCamera.setRecordingStatus('recording');
            const audioCtx = new AudioContext();
            const osc = audioCtx.createOscillator();
            osc.start();
            globalThis.__notetakerCamera.setSpeechSource(osc);
            await globalThis.__notetakerCamera.setAvatar(true);
            const avatarDuringSpeech = globalThis.__notetakerCamera.avatarState();

            const camStream = await navigator.mediaDevices.getUserMedia({ video: true, audio: true });
            const vTrack = camStream.getVideoTracks()[0];
            const caps = vTrack.getCapabilities();
            const settings = vTrack.getSettings();

            // Verify video element drawing virtual camera canvas frame to 1x1 pixel canvas
            const videoEl = document.createElement('video');
            videoEl.srcObject = camStream;
            const probeCanvas = document.createElement('canvas');
            probeCanvas.width = 1;
            probeCanvas.height = 1;
            const probeCtx = probeCanvas.getContext('2d');
            probeCtx.drawImage(videoEl, 0, 0, 1, 1);
            const pixel = Array.from(probeCtx.getImageData(0, 0, 1, 1).data);

            // Test __NotetakerSpeechCapturePeer WebRTC loopback
            const senderPeer = new globalThis.__NotetakerSpeechCapturePeer(camStream);
            const receiverPeer = new globalThis.__NotetakerSpeechCapturePeer(new MediaStream());
            const offer = await senderPeer.offer();
            const answer = await receiverPeer.answer(offer);
            await senderPeer.connect(answer);
            const remoteStream = await receiverPeer.received();
            const remoteAudioCount = remoteStream.getAudioTracks().length;
            senderPeer.close();
            receiverPeer.close();

            window.__zoomCamPeerOut = JSON.stringify({
                activeSpeakers: speakerSample.speakers.map(s => s.displayName),
                participants: speakerSample.participants.map(p => p.displayName),
                avatarEnabled: avatarDuringSpeech.enabled,
                mouthMoved: avatarDuringSpeech.mouth > 0.01,
                deviceId: caps.deviceId,
                width: settings.width,
                height: settings.height,
                pixelAlpha: pixel[3],
                remoteAudioCount
            });
        })()"#,
        "drive-zoom-cam-peer.js",
        Duration::from_secs(5),
    )
    .expect("drive zoom cam peer");

    let _ = page.advance_timers(Duration::from_millis(50), Duration::from_secs(5));
    let out = page
        .evaluate_to_string(
            "window.__zoomCamPeerOut",
            "read-zoom-cam-peer.js",
            Duration::from_secs(5),
        )
        .expect("read zoom cam peer");

    assert_eq!(
        out,
        r#"{"activeSpeakers":["Alice Host"],"participants":["Alice Host","Silent Invitee"],"avatarEnabled":true,"mouthMoved":true,"deviceId":"notetaker-camera","width":1280,"height":720,"pixelAlpha":255,"remoteAudioCount":1}"#
    );
}

// ============================================================================
// SUITE 9: Native <select> / <optgroup> / :open / Scroll Events Conformance
// (Audited from native-select.browser.test.ts, native-select-effects.browser.test.ts, page-keys.browser.test.ts)
// ============================================================================

#[test]
fn native_select_pseudo_open_optgroup_disabled_and_scrollend_conformance() {
    let html = r#"<!doctype html>
    <html>
    <body>
      <select id="choice">
        <option value="alpha">Alpha</option>
        <optgroup id="disabled-group" label="Unavailable" disabled>
          <option id="opt-blocked" value="blocked">Blocked</option>
        </optgroup>
        <option id="opt-fallback">Gamma Fallback</option>
      </select>
      <div id="scroller" style="height: 60px; overflow-y: auto"><div style="height:120px"></div></div>
    </body>
    </html>"#;

    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test", None)
        .expect("page init");
    let out = page
        .evaluate_to_string(
            r#"(() => {
                const choice = document.getElementById('choice');
                const blocked = document.getElementById('opt-blocked');
                const fallback = document.getElementById('opt-fallback');
                const scroller = document.getElementById('scroller');

                const openBefore = choice.matches(':open');
                choice.setAttribute('open', '');
                const openAfter = choice.matches(':open');
                choice.removeAttribute('open');

                const optgroupDisabled = blocked.disabled && blocked.matches(':disabled');
                const fallbackValue = fallback.value;

                choice.value = 'Gamma Fallback';
                const selectedIdx = choice.selectedIndex;
                const selectedValues = Array.from(choice.selectedOptions).map(o => o.value);

                const scrollEvents = [];
                scroller.addEventListener('scroll', () => scrollEvents.push('el:scroll'));
                scroller.addEventListener('scrollend', () => scrollEvents.push('el:scrollend'));
                window.addEventListener('scroll', () => scrollEvents.push('win:scroll'));
                window.addEventListener('scrollend', () => scrollEvents.push('win:scrollend'));

                scroller.scrollBy({ top: 48 });
                window.scrollBy(0, 120);

                return JSON.stringify({
                    openBefore,
                    openAfter,
                    optgroupDisabled,
                    fallbackValue,
                    selectedIdx,
                    selectedValues,
                    scrollerTop: scroller.scrollTop,
                    windowY: window.scrollY,
                    scrollEvents
                });
            })()"#,
            "select-and-scroll-conformance.js",
            Duration::from_secs(5),
        )
        .expect("select and scroll conformance");

    assert_eq!(
        out,
        r#"{"openBefore":false,"openAfter":true,"optgroupDisabled":true,"fallbackValue":"Gamma Fallback","selectedIdx":2,"selectedValues":["Gamma Fallback"],"scrollerTop":48,"windowY":120,"scrollEvents":["el:scroll","el:scrollend","win:scroll","win:scrollend"]}"#
    );
}

// ============================================================================
// SUITE 10: W3C Pointer Capture, TouchList, Root Scrolling & Input Selection Conformance
// (Audited from pointer-cancellation.test.ts, touch.browser.test.ts, root-scroll.browser.test.ts, selection.test.ts)
// ============================================================================

#[test]
fn pointer_capture_touch_list_root_scrolling_and_input_selection_conformance() {
    let html = r#"<!doctype html>
    <html>
    <body>
      <button id="drag-target">Drag Me</button>
      <input id="plain-input" type="text" value="Hello Browser World" />
      <input id="secret-input" type="password" value="hunter2" />
    </body>
    </html>"#;

    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test", None)
        .expect("page init");
    let out = page
        .evaluate_to_string(
            r#"(() => {
                const target = document.getElementById('drag-target');
                const plain = document.getElementById('plain-input');
                const secret = document.getElementById('secret-input');

                const captureEvents = [];
                target.addEventListener('gotpointercapture', e => captureEvents.push(`got:${e.pointerId}`));
                target.addEventListener('lostpointercapture', e => captureEvents.push(`lost:${e.pointerId}`));

                target.setPointerCapture(7);
                const hasDuring = target.hasPointerCapture(7);
                target.releasePointerCapture(7);
                const hasAfter = target.hasPointerCapture(7);

                const pe = new PointerEvent('pointermove', { pointerId: 7, clientX: 42, clientY: 84 });
                const coalescedCount = pe.getCoalescedEvents().length;

                const t0 = new Touch({ identifier: 1, target, clientX: 15, clientY: 25 });
                const te = new TouchEvent('touchstart', { touches: [t0], changedTouches: [t0] });
                const touchItemX = te.touches.item(0).clientX;

                document.scrollingElement.scrollTop = 240;
                const winScrollY = window.scrollY;
                window.scrollTo(30, 360);
                const docScrollTop = document.documentElement.scrollTop;
                const docScrollLeft = document.documentElement.scrollLeft;

                plain.focus();
                plain.setSelectionRange(6, 13);
                const plainSelectedText = window.getSelection().toString();
                plain.setRangeText('Native', 6, 13, 'select');
                const plainUpdatedValue = plain.value;
                const plainUpdatedSelection = window.getSelection().toString();

                secret.select();
                const passwordRedactedSelection = window.getSelection().toString();

                return JSON.stringify({
                    captureEvents,
                    hasDuring,
                    hasAfter,
                    coalescedCount,
                    touchItemX,
                    winScrollY,
                    docScrollTop,
                    docScrollLeft,
                    plainSelectedText,
                    plainUpdatedValue,
                    plainUpdatedSelection,
                    passwordRedactedSelection
                });
            })()"#,
            "pointer-touch-scroll-selection.js",
            Duration::from_secs(5),
        )
        .expect("pointer touch scroll selection conformance");

    assert_eq!(
        out,
        r#"{"captureEvents":["got:7","lost:7"],"hasDuring":true,"hasAfter":false,"coalescedCount":1,"touchItemX":15,"winScrollY":240,"docScrollTop":360,"docScrollLeft":30,"plainSelectedText":"Browser","plainUpdatedValue":"Hello Native World","plainUpdatedSelection":"Native","passwordRedactedSelection":""}"#
    );
}

// ============================================================================
// SUITE 11: WHATWG ChildNode / ParentNode Mixins & MutationObserver Conformance
// (Audited from chat-recycling.browser.test.ts and speaker-observation.browser.test.ts)
// ============================================================================

#[test]
fn whatwg_childnode_parentnode_replacewith_and_mutation_observer_conformance() {
    let html = r#"<!doctype html>
    <html>
    <body>
      <div id="chat-log">
        <div id="row-0" class="chat-row"><span class="sender">Alice</span><span class="msg">Initial</span></div>
      </div>
    </body>
    </html>"#;

    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test", None)
        .expect("page init");
    let out = page
        .evaluate_to_string(
            r#"(() => {
                const log = document.getElementById('chat-log');
                const mutations = [];
                const obs = new MutationObserver(records => {
                    for (const r of records) {
                        mutations.push(`${r.type}:${r.target.id || r.target.className || r.target.localName}`);
                    }
                });
                obs.observe(log, { subtree: true, childList: true, attributes: true, characterData: true });

                const row0 = document.getElementById('row-0');
                row0.dataset.userId = 'u-100';
                row0.querySelector('.msg').textContent = '@Notes edited question';

                const replacement = row0.cloneNode(true);
                replacement.id = 'row-0-recycled';
                row0.replaceWith(replacement);

                const headerRow = document.createElement('div');
                headerRow.id = 'row-header';
                replacement.before(headerRow);

                const footerRow = document.createElement('div');
                footerRow.id = 'row-footer';
                replacement.after(footerRow);

                const childIds = Array.from(log.children).map(c => c.id);
                const records = obs.takeRecords().map(r => r.type);

                return JSON.stringify({
                    childIds,
                    recycledUserId: replacement.dataset.userId,
                    recycledText: replacement.querySelector('.msg').textContent,
                    recordCountGreaterThanZero: records.length >= 4,
                    hasAttributeMutation: records.includes('attributes'),
                    hasChildListMutation: records.includes('childList')
                });
            })()"#,
            "childnode-mutation-conformance.js",
            Duration::from_secs(5),
        )
        .expect("childnode mutation conformance");

    assert_eq!(
        out,
        r#"{"childIds":["row-header","row-0-recycled","row-footer"],"recycledUserId":"u-100","recycledText":"@Notes edited question","recordCountGreaterThanZero":true,"hasAttributeMutation":true,"hasChildListMutation":true}"#
    );
}

// ============================================================================
// SUITE 12: Verbatim `meeting-page.js` (599 lines) & `meeting-chat-page.js` (165 lines)
// Full Zoom Web Client Snapshot, Hit-Point, Roster, Chat & Speech Playback Conformance
// ============================================================================

#[test]
fn zoom_meeting_page_and_meeting_chat_page_full_lifecycle_conformance() {
    let html = r#"<!doctype html>
    <html>
    <head>
      <style>
        body { margin: 0; width: 1280px; height: 720px; }
        #wc-footer { display: flex; width: 800px; height: 60px; }
        button { width: 120px; height: 40px; display: inline-block; }
        #participants-ul { width: 300px; height: 240px; display: block; }
        .participants-item { width: 280px; height: 36px; display: block; }
        #chat-list-content { width: 340px; height: 300px; display: block; }
        .chat-receiver-list__receiver { width: 180px; height: 28px; display: block; }
        .chat-box__chat-textarea { width: 300px; height: 48px; display: block; }
      </style>
    </head>
    <body>
      <div id="wc-footer">
        <button id="btn-mute" class="footer-button-base__button" aria-label="Mute my microphone">Mute</button>
        <button id="btn-video" class="footer-button-base__button" aria-label="Stop Video">Stop Video</button>
        <button id="btn-participants" class="footer-button-base__button" aria-label="open the participants list pane (2)">Participants (2)</button>
        <button id="btn-chat" class="footer-button-base__button" aria-label="open the chat panel">Chat</button>
        <button id="btn-leave" class="footer-button-base__button" aria-label="Leave">Leave</button>
      </div>
      <ul id="participants-ul">
        <li class="participants-item" id="participants-list-0">
          <span class="participants-item__display-name">Notetaker Bot (Me)</span>
        </li>
        <li class="participants-item" id="participants-list-1">
          <span class="participants-item__display-name">Alice Host</span>
        </li>
      </ul>
      <div id="chat-panel">
        <div id="chat-list-content" aria-label="Chat Message List">
          <div id="chat-item-container-1">
            <div class="new-chat-item__chat-info-header">
              <span class="chat-item__sender" data-name="Alice Host">Alice Host</span>
              <span class="chat-item__receiver" data-name="Everyone" data-userid="0">Everyone</span>
              <span class="new-chat-item__chat-info-time-stamp">10:42 AM</span>
            </div>
            <div id="chat-message-1" class="new-chat-message__container" role="row" aria-label="Alice Host to Everyone, 10:42 AM, @Notetaker please capture action items">
              <div class="new-chat-message__text-content">@Notetaker please capture action items</div>
            </div>
          </div>
        </div>
        <div id="chat-composer-wrapper">
          <div class="chat-receiver-list__receiver" aria-label="Send chat to Everyone please select a receiver">Everyone</div>
          <textarea id="chat-input" class="chat-box__chat-textarea" placeholder="Type message here ..."></textarea>
        </div>
      </div>
    </body>
    </html>"#;

    let mut page = PageRuntime::from_html(
        test_limits(),
        html,
        "https://app.zoom.us/wc/7982110526/join",
        None,
    )
    .expect("page init");

    let speech_peer_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/speech-capture-peer.js",
    )
    .expect("read speech-capture-peer.js");
    let meeting_chat_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-chat-page.js",
    )
    .expect("read meeting-chat-page.js");
    let meeting_page_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/meeting-page.js",
    )
    .expect("read meeting-page.js");

    page.evaluate(
        "globalThis.__notetakerDisplayName = 'Notetaker Bot';",
        "set-display-name.js",
        Duration::from_secs(5),
    )
    .expect("set display name");
    page.evaluate(&speech_peer_js, "speech-capture-peer.js", Duration::from_secs(5))
        .expect("eval speech-capture-peer.js");
    page.evaluate(&meeting_chat_js, "meeting-chat-page.js", Duration::from_secs(5))
        .expect("eval meeting-chat-page.js");
    page.evaluate(&meeting_page_js, "meeting-page.js", Duration::from_secs(5))
        .expect("eval meeting-page.js");

    page.evaluate(
        r#"(async () => {
            const snap = globalThis.__notetaker.snapshot();
            const mutePoint = globalThis.__notetaker.point('mute');
            const chatInputState = globalThis.__notetaker.chatInputState();
            const canSendChat = globalThis.__notetaker.canSendChat('Action items recorded');
            const chatBatch = globalThis.__notetakerChat.read(0, '');

            // Build a valid 44-byte WAV header + 1600 samples (0.1s at 16kHz mono)
            const pcmSamples = 1600;
            const wavBuf = new ArrayBuffer(44 + pcmSamples * 2);
            const dv = new DataView(wavBuf);
            dv.setUint32(0, 0x52494646, false); // 'RIFF'
            dv.setUint32(4, 36 + pcmSamples * 2, true);
            dv.setUint32(8, 0x57415645, false); // 'WAVE'
            dv.setUint32(12, 0x666d7420, false); // 'fmt '
            dv.setUint32(16, 16, true);
            dv.setUint16(20, 1, true); // PCM
            dv.setUint16(22, 1, true); // 1 channel
            dv.setUint32(24, 16000, true); // 16kHz
            dv.setUint32(28, 32000, true);
            dv.setUint16(32, 2, true);
            dv.setUint16(34, 16, true);
            dv.setUint32(36, 0x64617461, false); // 'data'
            dv.setUint32(40, pcmSamples * 2, true);
            const bytes = new Uint8Array(wavBuf);
            let binary = '';
            for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
            const wavBase64 = btoa(binary);

            const duration = await globalThis.__notetaker.loadSpeech(wavBase64, { cacheKey: 'greeting', maxSeconds: 30 });
            await globalThis.__notetaker.startSpeech(0.8);
            const snapDuringSpeech = globalThis.__notetaker.snapshot();
            globalThis.__notetaker.stopSpeech();

            window.__zoomMeetingPageOut = JSON.stringify({
                joined: snap.joined,
                muted: snap.muted,
                videoOn: snap.videoOn,
                participantCount: snap.participantCount,
                participantNames: snap.participants.map(p => `${p.displayName}:${p.isSelf}`),
                hasMutePoint: mutePoint !== null && mutePoint.x > 0 && mutePoint.y > 0,
                chatInputState,
                canSendChat,
                chatStatus: chatBatch.status,
                chatMessages: chatBatch.messages.map(m => ({ sender: m.sender, recipient: m.recipient, scope: m.scope, text: m.text })),
                speechDuration: Math.round(duration * 100) / 100,
                playingDuringSpeech: snapDuringSpeech.playing
            });
        })()"#,
        "drive-meeting-page.js",
        Duration::from_secs(5),
    )
    .expect("drive meeting page");

    let out = page
        .evaluate_to_string(
            "window.__zoomMeetingPageOut",
            "read-meeting-page.js",
            Duration::from_secs(5),
        )
        .expect("read meeting page");

    assert_eq!(
        out,
        r#"{"joined":true,"muted":false,"videoOn":true,"participantCount":2,"participantNames":["Notetaker Bot:true","Alice Host:false"],"hasMutePoint":true,"chatInputState":"ready","canSendChat":true,"chatStatus":"available","chatMessages":[{"sender":"Alice Host","recipient":"Everyone","scope":"everyone","text":"@Notetaker please capture action items"}],"speechDuration":0.1,"playingDuringSpeech":true}"#
    );
}


// ============================================================================
// SUITE 13: Capture Channels WebAudio Graph & Textarea Selection Conformance
// (`capture-channels.browser.test.ts`, `capture-page.js`, `meeting-page.js`)
// ============================================================================
#[test]
fn conformance_suite_13_capture_channels_and_textarea_selection_conformance() {
    let html = r#"<!doctype html>
    <html>
      <body>
        <textarea id="chat-ta">initial draft</textarea>
      </body>
    </html>"#;

    let mut page = PageRuntime::from_html(test_limits(), html, "https://zoom.us/wc/123/join", None).expect("page init");

    let capture_page_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/capture-page.js",
    )
    .expect("read capture-page.js");
    let speech_peer_js = std::fs::read_to_string(
        "/home/kjopek/automations/packages/zoom-notetaker/src/speech-capture-peer.js",
    )
    .expect("read speech-capture-peer.js");

    page.evaluate(&speech_peer_js, "speech-capture-peer.js", Duration::from_secs(5))
        .expect("eval speech-capture-peer.js");
    page.evaluate(&capture_page_js, "capture-page.js", Duration::from_secs(5))
        .expect("eval capture-page.js");

    page.evaluate(
        r#"(async () => {
            const ta = document.getElementById("chat-ta");
            const defaultMaxLen = ta.maxLength;
            const defaultMinLen = ta.minLength;
            ta.focus();
            ta.select();
            const selAfterSelect = [ta.selectionStart, ta.selectionEnd];
            ta.setRangeText("replacement message", ta.selectionStart, ta.selectionEnd, "end");
            const selAfterReplace = [ta.selectionStart, ta.selectionEnd, ta.value];

            const context = new AudioContext({ sampleRate: 48000 });
            const merger = context.createChannelMerger(2);
            const splitter = context.createChannelSplitter(2);
            const filter = context.createBiquadFilter();
            const compressor = context.createDynamicsCompressor();
            const panner = context.createStereoPanner();
            const left = context.createGain();
            const right = context.createGain();
            left.connect(merger, 0, 0);
            right.connect(merger, 0, 1);
            merger.connect(splitter).connect(filter).connect(compressor).connect(panner).connect(context.destination);

            globalThis.__registerCdpBinding("__zoomPcm");
            await globalThis.startCapture({ suppressLocalAudioPlayback: false, liveAudio: true, includeSyntheticSpeech: false });
            globalThis.ackCapture(0);
            await globalThis.setCapturePaused(true);
            globalThis.__notetakerTickCapture();
            await globalThis.stopCapture();

            const events = globalThis.__cdpBindingCallsQueue.map(x => JSON.parse(x.payload));
            window.__suite13Out = JSON.stringify({
                defaultMaxLen,
                defaultMinLen,
                selAfterSelect,
                selAfterReplace,
                mergerInputs: merger.numberOfInputs,
                splitterOutputs: splitter.numberOfOutputs,
                hasPausedControl: events.some(e => e.control === true && e.paused === true),
                hasPausedHeartbeat: events.some(e => e.paused === true && !e.control),
                hasEnded: events.some(e => e.ended === true)
            });
        })().catch(e => window.__suite13Out = String(e) + " " + e.stack)"#,
        "run-suite-13.js",
        Duration::from_secs(5),
    )
    .expect("run suite 13");
    page.advance_timers(Duration::ZERO, Duration::from_secs(5))
        .expect("deliver worklet port messages");

    let out = page
        .evaluate_to_string("window.__suite13Out", "read-suite-13.js", Duration::from_secs(5))
        .expect("read suite 13");

    assert_eq!(
        out,
        r#"{"defaultMaxLen":-1,"defaultMinLen":-1,"selAfterSelect":[0,13],"selAfterReplace":[19,19,"replacement message"],"mergerInputs":2,"splitterOutputs":2,"hasPausedControl":true,"hasPausedHeartbeat":true,"hasEnded":true}"#
    );
}


#[test]
fn conformance_suite_14_soundboard_virtual_camera_and_per_track_audio_conformance() {
    let mut page = PageRuntime::from_html(
        test_limits(),
        r#"<!doctype html><style>button{min-width:110px;min-height:45px}</style>
        <button id="audio-menu">More audio controls</button>
        <button id="audio-settings" hidden>Audio Settings</button>
        <section id="settings" hidden>
            <div role="radio" aria-checked="false" id="profile" style="width:180px;height:28px;">Browser built-in noise suppression</div>
            <button id="close-settings">close</button>
        </section>"#,
        "https://app.zoom.us/wc/1234567890/join",
        None,
    )
    .expect("create runtime");

    page.evaluate(
        r#"(async () => {
            const visible = el => {
                const r = el.getBoundingClientRect();
                const s = getComputedStyle(el);
                return r.width > 0 && r.height > 0 && s.display !== 'none' && s.visibility !== 'hidden';
            };
            const settingsEl = document.querySelector('#settings');
            const profileEl = document.querySelector('#profile');
            const initiallyHidden = settingsEl.hidden === true && !visible(profileEl);
            settingsEl.hidden = false;
            const visibleAfterUnhide = settingsEl.hidden === false && visible(profileEl);
            settingsEl.hidden = true;
            const hiddenAgain = settingsEl.hidden === true && !visible(profileEl);

            // Canvas 2D arc + roundRect + toDataURL + drawImage
            const c = document.createElement('canvas');
            c.width = 1280; c.height = 720;
            const ctx = c.getContext('2d');
            ctx.fillStyle = '#142c35';
            ctx.beginPath(); ctx.roundRect(478, 205, 324, 215, 52); ctx.fill();
            ctx.fillStyle = '#ff5263';
            ctx.beginPath(); ctx.arc(1030, 658, 9, 0, Math.PI * 2); ctx.fill();
            const badgePixel = [...ctx.getImageData(1030, 658, 1, 1).data].slice(0, 3);

            const redCanvas = document.createElement('canvas');
            redCanvas.width = 160; redCanvas.height = 90;
            const rCtx = redCanvas.getContext('2d');
            rCtx.fillStyle = 'red'; rCtx.fillRect(0, 0, 160, 90);
            const dataUrl = redCanvas.toDataURL('image/png');
            const img = document.createElement('img');
            img.src = dataUrl;
            const sampleCanvas = document.createElement('canvas');
            sampleCanvas.width = 1; sampleCanvas.height = 1;
            const sCtx = sampleCanvas.getContext('2d');
            sCtx.drawImage(img, 0, 0, 1, 1);
            const redSample = [...sCtx.getImageData(0, 0, 1, 1).data].slice(0, 3);

            // Upstream WebAudio AnalyserNode amplitude (0 when gain=0, >0.1 when speech BufferSource active)
            const audioCtx = new AudioContext({ sampleRate: 48000 });
            const dest = audioCtx.createMediaStreamDestination();
            const osc = audioCtx.createOscillator();
            const zeroGain = audioCtx.createGain();
            zeroGain.gain.value = 0;
            osc.connect(zeroGain).connect(dest);
            osc.start();

            const rxAnalyser = audioCtx.createAnalyser();
            audioCtx.createMediaStreamSource(dest.stream.clone()).connect(rxAnalyser);
            const silentBuf = new Float32Array(32);
            rxAnalyser.getFloatTimeDomainData(silentBuf);
            const silentMax = Math.max(...silentBuf.map(Math.abs));

            const speechBuf = audioCtx.createBuffer(1, 4800, 48000);
            const speechSrc = audioCtx.createBufferSource();
            speechSrc.buffer = speechBuf;
            const speechGain = audioCtx.createGain();
            speechGain.gain.value = 0.6;
            speechSrc.connect(speechGain).connect(dest);
            speechSrc.start();

            const activeBuf = new Float32Array(32);
            rxAnalyser.getFloatTimeDomainData(activeBuf);
            const activeMax = Math.max(...activeBuf.map(Math.abs));
            speechSrc.stop();
            speechSrc.disconnect();
            speechGain.disconnect();

            const afterBuf = new Float32Array(32);
            rxAnalyser.getFloatTimeDomainData(afterBuf);
            const afterMax = Math.max(...afterBuf.map(Math.abs));

            // RTCPeerConnection renegotiation (2 tracks -> 3 tracks)
            const sender = new RTCPeerConnection();
            const receiver = new RTCPeerConnection();
            const receivedTracks = [];
            receiver.addEventListener('track', ev => receivedTracks.push(ev.track));
            const shared = new MediaStream();
            for (const f of [440, 880]) {
                const d = audioCtx.createMediaStreamDestination();
                const o = audioCtx.createOscillator(); o.frequency.value = f;
                o.connect(d); o.start();
                const t = d.stream.getAudioTracks()[0];
                shared.addTrack(t);
                sender.addTrack(t, shared);
            }
            await sender.setLocalDescription(await sender.createOffer());
            await receiver.setRemoteDescription(sender.localDescription);
            const countFirst = receivedTracks.length;

            const d3 = audioCtx.createMediaStreamDestination();
            const o3 = audioCtx.createOscillator(); o3.frequency.value = 660;
            o3.connect(d3); o3.start();
            const t3 = d3.stream.getAudioTracks()[0];
            shared.addTrack(t3);
            sender.addTrack(t3, shared);
            await sender.setLocalDescription(await sender.createOffer());
            await receiver.setRemoteDescription(sender.localDescription);
            const countSecond = receivedTracks.length;

            window.__suite14Out = JSON.stringify({
                initiallyHidden,
                visibleAfterUnhide,
                hiddenAgain,
                badgePixel,
                redSample,
                silentZero: silentMax === 0,
                activeNonZero: activeMax > 0.15,
                afterZero: afterMax === 0,
                countFirst,
                countSecond
            });
        })()"#,
        "run-suite-14.js",
        Duration::from_secs(5),
    )
    .expect("run suite 14");

    let out = page
        .evaluate_to_string("window.__suite14Out", "read-suite-14.js", Duration::from_secs(5))
        .expect("read suite 14");

    assert_eq!(
        out,
        r#"{"initiallyHidden":true,"visibleAfterUnhide":true,"hiddenAgain":true,"badgePixel":[255,82,99],"redSample":[255,0,0],"silentZero":true,"activeNonZero":true,"afterZero":true,"countFirst":2,"countSecond":3}"#
    );
}


#[test]
fn conformance_suite_15_google_meet_rtp_ssrc_datachannel_and_speech_freq_conformance() {
    let mut page = PageRuntime::from_html(
        test_limits(),
        r#"<!doctype html><html><body><div id="meet-root"></div></body></html>"#,
        "https://meet.google.com/cav-ufro-owj",
        None,
    )
    .expect("create runtime");

    page.evaluate(
        r#"(async () => {
            const context = new AudioContext({ sampleRate: 16000 });
            const destination = context.createMediaStreamDestination();
            const osc = context.createOscillator();
            osc.frequency.value = 440;
            const gain = context.createGain();
            gain.gain.value = 0.25;
            osc.connect(gain).connect(context.destination);
            osc.start();

            const sender = new RTCPeerConnection();
            const receiver = new RTCPeerConnection();
            let rtpReceiver = null;
            receiver.ontrack = ev => { rtpReceiver = ev.receiver; };
            const channel = sender.createDataChannel('collections');
            let receivedChannelPayload = null;
            channel.addEventListener('message', ev => { receivedChannelPayload = ev.data; });
            sender.addTrack(destination.stream.getAudioTracks()[0], destination.stream);
            await sender.setLocalDescription(await sender.createOffer());
            await receiver.setRemoteDescription(sender.localDescription);

            const ssrcs = rtpReceiver.getSynchronizationSources();
            channel.send('meet-collection-payload');

            // Create an 880 Hz speech AudioBuffer and play via AudioBufferSourceNode
            const buf = context.createBuffer(1, 1600, 16000);
            const ch0 = buf.getChannelData(0);
            for (let i = 0; i < 1600; i++) {
                ch0[i] = Math.sin(2 * Math.PI * 880 * i / 16000) * 0.5;
            }
            const srcNode = context.createBufferSource();
            srcNode.buffer = buf;
            srcNode.connect(destination);
            srcNode.start();

            const activeTones = globalThis.__getActiveWebAudioTones().map(t => t.freq).sort((a, b) => a - b);

            window.__suite15Out = JSON.stringify({
                ssrcCount: ssrcs.length,
                hasAudioLevel: ssrcs[0].audioLevel > 0.01,
                ssrcId: ssrcs[0].source,
                receivedChannelPayload,
                activeTones
            });
        })()"#,
        "run-suite-15.js",
        Duration::from_secs(5),
    )
    .expect("run suite 15");

    let out = page
        .evaluate_to_string("window.__suite15Out", "read-suite-15.js", Duration::from_secs(5))
        .expect("read suite 15");

    assert_eq!(
        out,
        r#"{"ssrcCount":1,"hasAudioLevel":true,"ssrcId":1001,"receivedChannelPayload":"meet-collection-payload","activeTones":[440,880]}"#
    );
}

// =========================================================================
// 16. BitmapRenderer Context, ImageBitmap, getClientRects, Dialog Focus & :is() CSS Layout
// =========================================================================
#[test]
fn suite_16_bitmap_renderer_client_rects_dialog_focus_and_css_is_media_layout() {
    let html = r##"<!doctype html>
<html>
<head>
<style>
  [hidden] { display: none !important; }
  body { height: 100dvh; display: flex; flex-direction: column; margin: 0; }
  body:not([data-debug=true]) :is(#resolution, #pixel-info) { display: none; }
  body[data-debug=true] :is(#resolution, #pixel-info) { display: block; }
  #session-list { display: flex; gap: 8px; }
  .session-card { flex: 0 0 220px; background: white; color: #202735; }
  @media (min-width: 900px) and (min-height: 501px) {
    #session-list > .session-card:only-child {
      flex: 1;
      display: grid;
      grid-template-columns: minmax(0,1.1fr) minmax(0,1.5fr) auto;
    }
  }
  .primary { background: #255fe6; color: white; }
  .primary:hover { background: #184dce; }
  button:focus-visible { outline: 2px solid #255fe6; outline-offset: 2px; }
  .session-card:focus-visible { outline-offset: -4px; }
</style>
</head>
<body data-debug="false">
  <button id="menu">Menu</button>
  <aside id="settings" hidden><button id="local-passkeys">Passkeys</button></aside>
  <div id="session-list"><button class="session-card" id="card1"><strong>S1</strong><span>U1</span><span>St1</span></button></div>
  <output id="resolution">1280x720</output>
  <output id="pixel-info">0,0</output>
  <dialog id="cookie-import"><button class="primary" id="submit-btn">Submit</button></dialog>
  <img id="screen" tabindex="0" aria-label="Interactive browser viewport">
</body>
</html>"##;

    let mut page = PageRuntime::from_html(
        test_limits(),
        html,
        "https://viewer.example/browser",
        None,
    )
    .expect("load suite 16 html");

    page.evaluate(
        r##"(async () => { try {
            // 1. Replace <img id="screen"> with <canvas> using bitmaprenderer and attributes iterator
            const screen = document.getElementById("screen");
            const canvas = document.createElement("canvas");
            const bitmapCtx = canvas.getContext("bitmaprenderer");
            for (const attr of screen.attributes) {
                canvas.setAttribute(attr.name, attr.value);
            }
            canvas.width = canvas.height = 0;
            screen.replaceWith(canvas);

            const emptyDataUrl = canvas.toDataURL();

            // 2. Encode a canvas via toBlob -> createImageBitmap -> transferFromImageBitmap
            const srcCanvas = document.createElement("canvas");
            srcCanvas.width = 64;
            srcCanvas.height = 48;
            const ctx2d = srcCanvas.getContext("2d");
            ctx2d.fillStyle = "#c81e50";
            ctx2d.fillRect(0, 0, 64, 48);
            ctx2d.fillStyle = "#123456";
            ctx2d.fillRect(10, 10, 20, 20);
            const pngBlob = await new Promise(r => srcCanvas.toBlob(r, "image/png"));
            const bmp = await createImageBitmap(pngBlob);
            bitmapCtx.transferFromImageBitmap(bmp);

            const probeCanvas = document.createElement("canvas");
            probeCanvas.width = probeCanvas.height = 1;
            const probeCtx = probeCanvas.getContext("2d");
            probeCtx.drawImage(document.getElementById("screen"), 0, 0, 1, 1, 0, 0, 1, 1);
            const p0 = [...probeCtx.getImageData(0, 0, 1, 1).data];
            probeCtx.drawImage(document.getElementById("screen"), 15, 15, 1, 1, 0, 0, 1, 1);
            const p15 = [...probeCtx.getImageData(0, 0, 1, 1).data];

            // Invalid blob must reject in createImageBitmap
            let invalidRejected = false;
            try {
                await createImageBitmap(new Blob([new Uint8Array([1, 2, 3])], { type: "image/png" }));
            } catch (_) {
                invalidRejected = true;
            }

            // 3. getClientRects() & :is() media visibility
            const hiddenPasskeysRects = document.getElementById("local-passkeys").getClientRects().length;
            const resHiddenRects = document.getElementById("resolution").getClientRects().length;
            document.body.dataset.debug = "true";
            const resShownRects = document.getElementById("resolution").getClientRects().length;

            // 4. Dialog showModal() focus restoration & hover contrast
            const menuBtn = document.getElementById("menu");
            menuBtn.focus();
            const dlg = document.getElementById("cookie-import");
            dlg.showModal();
            const submitBtn = document.getElementById("submit-btn");
            submitBtn.focus();
            globalThis.__setHoveredElement(submitBtn);
            const hoveredStyle = getComputedStyle(submitBtn);
            const hoveredMatch = submitBtn.matches(":hover");
            const hoveredBg = hoveredStyle.backgroundColor;
            const hoveredFg = hoveredStyle.color;
            dlg.close();
            const restoredFocusId = document.activeElement && document.activeElement.id;

            // 5. Single vs multiple session-card flex/grid layout & focus-visible outline
            const card1 = document.getElementById("card1");
            card1.focus();
            const cStyle = getComputedStyle(card1);
            const focusRingOk = card1.matches(":focus-visible")
                && parseFloat(cStyle.outlineWidth) > 0
                && parseFloat(cStyle.outlineOffset) + parseFloat(cStyle.outlineWidth) <= 0;
            const singleW = card1.getBoundingClientRect().width;
            const listW = document.getElementById("session-list").getBoundingClientRect().width;

            window.__suite16Out = JSON.stringify({
                emptyDataUrl,
                bmpDetachedWidth: bmp.width,
                p0,
                p15,
                invalidRejected,
                hiddenPasskeysRects,
                resHiddenRects,
                resShownRects,
                hoveredMatch,
                hoveredBg,
                hoveredFg,
                restoredFocusId,
                focusRingOk,
                singleFillsList: singleW === listW && singleW > 500
            });
        } catch (err) { window.__suite16Out = "ERR:" + (err && err.stack || err); } })()"##,
        "run-suite-16.js",
        Duration::from_secs(5),
    )
    .expect("run suite 16");
    // Canvas blob callbacks run in a queued task.
    page.advance_timers(Duration::from_millis(10),Duration::from_secs(5)).unwrap();

    let out = page
        .evaluate_to_string("window.__suite16Out", "read-suite-16.js", Duration::from_secs(5))
        .expect("read suite 16");

    assert_eq!(
        out,
        r#"{"emptyDataUrl":"data:,","bmpDetachedWidth":0,"p0":[200,30,80,255],"p15":[18,52,86,255],"invalidRejected":true,"hiddenPasskeysRects":0,"resHiddenRects":0,"resShownRects":1,"hoveredMatch":true,"hoveredBg":"rgb(24, 77, 206)","hoveredFg":"rgb(255, 255, 255)","restoredFocusId":"menu","focusRingOk":true,"singleFillsList":true}"#
    );
}

#[test]
fn suite_17_focus_events_abort_signal_request_submit_and_native_select_conformance() {
    let html = r#"<!doctype html>
<html>
<body>
  <form id="navigate">
    <input id="address" value="https://current.test/">
    <button id="menu" type="button">Menu</button>
    <button id="go" type="submit">Go</button>
  </form>
  <label id="choice-lbl" for="choice">Choose destination</label>
  <select id="choice">
    <option value="disabled-first" disabled>Disabled first</option>
    <option value="alpha">Alpha</option>
    <optgroup label="More destinations">
      <option value="bravo" label="Bravo Custom">Bravo</option>
    </optgroup>
  </select>
  <dialog id="site-dialog">
    <input id="dialog-text" hidden value="Prompt">
    <button id="dismiss-dialog" type="button">Cancel</button>
    <button id="accept-dialog" type="submit">OK</button>
  </dialog>
  <a id="dl-link" href="https://example.test/file.txt">Save</a>
</body>
</html>"#;
    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test/", None).expect("init page");
    page.evaluate(
            r#"
                const events = [];
                const ac = new AbortController();
                document.addEventListener("focusin", (e) => {
                    events.push("in:" + e.target.id + "<-" + (e.relatedTarget ? e.relatedTarget.id : "null"));
                }, { capture: true, signal: ac.signal });
                document.addEventListener("focusout", (e) => {
                    events.push("out:" + e.target.id + "->" + (e.relatedTarget ? e.relatedTarget.id : "null") + ":dis=" + Boolean(e.target.disabled));
                }, { capture: true, signal: ac.signal });

                const addr = document.getElementById("address");
                const menu = document.getElementById("menu");
                addr.focus();
                menu.focus();
                menu.disabled = true;
                const activeAfterDisable = document.activeElement ? document.activeElement.tagName : "NONE";
                if (activeAfterDisable !== "BUTTON") throw Error("focus changed before rendering");
            "#, "disable.js", Duration::from_secs(5),
        ).expect("disable focused button");
    page.advance_timers(Duration::from_millis(16), Duration::from_secs(5))
        .unwrap();
    let out = page.evaluate_to_string(r#"(() => {
                if (document.activeElement !== document.body) throw Error("disabled control retained focus");
                ac.abort();
                addr.focus(); // Should NOT record into events because ac was aborted!

                let submittedCount = 0;
                let submitterId = "";
                const form = document.getElementById("navigate");
                form.onsubmit = (e) => {
                    e.preventDefault();
                    submittedCount++;
                    submitterId = e.submitter ? e.submitter.id : "none";
                };
                form.requestSubmit();
                const firstSubmitter = submitterId;
                document.getElementById("go").click();
                const secondSubmitter = submitterId;

                const sel = document.getElementById("choice");
                const initialSelectedIdx = sel.selectedIndex;
                const optLabels = Array.from(sel.options).map(o => o.index + ":" + o.label + ":" + (o.parentElement.tagName === "OPTGROUP" ? o.parentElement.label : ""));
                const labelText = sel.labels[0] ? sel.labels[0].textContent : "";
                document.getElementById("choice-lbl").click();
                const isOpenAfterLabelClick = sel.matches(":open") && document.activeElement === sel;
                sel.blur();
                const isOpenAfterBlur = sel.matches(":open");

                const dlg = document.getElementById("site-dialog");
                dlg.showModal();
                const modalFocusId = document.activeElement ? document.activeElement.id : "";
                dlg.close();

                const dl = document.getElementById("dl-link");
                dl.download = "report.txt";
                dl.click();
                const dlCount = (globalThis.__cdpDownloadsQueue || []).length;

                return JSON.stringify({
                    hasFocus: document.hasFocus(),
                    events,
                    activeAfterDisable,
                    submittedCount,
                    firstSubmitter,
                    secondSubmitter,
                    initialSelectedIdx,
                    optLabels,
                    labelText,
                    isOpenAfterLabelClick,
                    isOpenAfterBlur,
                    modalFocusId,
                    dlCount
                });
            })()"#,
            "suite-17.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 17");

    assert_eq!(
        out,
        r#"{"hasFocus":true,"events":["in:address<-null","out:address->menu:dis=false","in:menu<-address","out:menu->null:dis=true"],"activeAfterDisable":"BUTTON","submittedCount":2,"firstSubmitter":"none","secondSubmitter":"go","initialSelectedIdx":1,"optLabels":["0:Disabled first:","1:Alpha:","2:Bravo Custom:More destinations"],"labelText":"Choose destination","isOpenAfterLabelClick":true,"isOpenAfterBlur":false,"modalFocusId":"dismiss-dialog","dlCount":1}"#
    );
}

#[test]
fn suite_18_scroll_dimensions_offset_parent_and_user_activation() {
    let html = r#"<!doctype html>
<html>
<body>
  <div id="pane" style="position:relative; width:180px; height:80px; overflow:auto;">
    <div id="inner" style="position:absolute; left:15px; top:20px; width:300px; height:400px;">Content</div>
  </div>
</body>
</html>"#;
    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test/scroll", None).expect("init page");
    let out = page
        .evaluate_to_string(
            r#"(() => {
                const pane = document.getElementById("pane");
                const inner = document.getElementById("inner");
                const beforeActivation = navigator.userActivation.isActive;
                globalThis.__userActivated = true;
                const afterActivation = navigator.userActivation.isActive && navigator.userActivation.hasBeenActive;
                pane.scrollBy(50, 120);
                return JSON.stringify({
                    scrollWidth: pane.scrollWidth >= 300,
                    scrollHeight: pane.scrollHeight >= 400,
                    offsetParentId: inner.offsetParent ? inner.offsetParent.id : "",
                    scrollLeft: pane.scrollLeft,
                    scrollTop: pane.scrollTop,
                    beforeActivation,
                    afterActivation
                });
            })()"#,
            "suite-18.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 18");

    assert_eq!(
        out,
        r#"{"scrollWidth":true,"scrollHeight":true,"offsetParentId":"pane","scrollLeft":50,"scrollTop":120,"beforeActivation":false,"afterActivation":true}"#
    );
}

#[test]
fn suite_19_touch_emulation_media_queries_event_listeners_and_visibility() {
    let html = r#"<!doctype html>
<html>
<head>
<style>
  #mobile-keyboard { display: none; width: 34px; height: 28px; }
  @media (any-pointer: coarse) {
    #mobile-keyboard { display: block; }
  }
</style>
</head>
<body>
  <button id="mobile-keyboard">KB</button>
</body>
</html>"#;
    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test/touch", None).expect("init page");
    let out = page
        .evaluate_to_string(
            r#"(() => {
                const kb = document.getElementById("mobile-keyboard");
                const beforeDisplay = getComputedStyle(kb).display;
                document.documentElement.setAttribute("data-touch-emulation", "true");
                globalThis.__touchEmulationEnabled = true;
                const afterDisplay = getComputedStyle(kb).display;
                const mmCoarse = matchMedia("(any-pointer: coarse)").matches;

                const beforeDocListeners = JSON.parse(globalThis.__getCdpEventListeners("node-1")).length;
                const beforeWinListeners = JSON.parse(globalThis.__getCdpEventListeners("obj-window")).length;
                const ac = new AbortController();
                document.addEventListener("focusin", () => {}, { capture: true, signal: ac.signal });
                window.addEventListener("blur", () => {}, { signal: ac.signal });
                const duringDocListeners = JSON.parse(globalThis.__getCdpEventListeners("node-1")).length;
                const duringWinListeners = JSON.parse(globalThis.__getCdpEventListeners("obj-window")).length;
                ac.abort();
                const afterDocListeners = JSON.parse(globalThis.__getCdpEventListeners("node-1")).length;
                const afterWinListeners = JSON.parse(globalThis.__getCdpEventListeners("obj-window")).length;

                document._visibilityState = "hidden";
                document._hasFocus = false;
                const hiddenState = document.hidden && !document.hasFocus();
                document._visibilityState = "visible";
                document._hasFocus = true;
                const visibleState = !document.hidden && document.hasFocus();

                return JSON.stringify({
                    beforeDisplay,
                    afterDisplay,
                    mmCoarse,
                    docDelta: [duringDocListeners - beforeDocListeners, afterDocListeners - beforeDocListeners],
                    winDelta: [duringWinListeners - beforeWinListeners, afterWinListeners - beforeWinListeners],
                    hiddenState,
                    visibleState
                });
            })()"#,
            "suite-19.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 19");

    assert_eq!(
        out,
        r#"{"beforeDisplay":"none","afterDisplay":"block","mmCoarse":true,"docDelta":[1,0],"winDelta":[1,0],"hiddenState":true,"visibleState":true}"#
    );
}

#[test]
fn suite_20_data_transfer_items_drag_event_and_file_input_conformance() {
    let html = r#"<!doctype html>
<html>
<body>
  <input id="cookie-file" type="file" accept=".txt,.json">
  <textarea id="cookie-text"></textarea>
  <div id="dropzone">Drop here</div>
</body>
</html>"#;
    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test/upload", None).expect("init page");
    let out = page
        .evaluate_to_string(
            r##"(() => {
                const fileInput = document.getElementById("cookie-file");
                const cookieText = document.getElementById("cookie-text");
                const dropzone = document.getElementById("dropzone");

                fileInput.onchange = async () => {
                    const file = fileInput.files[0];
                    if (!file) return;
                    cookieText.value = await file.text();
                };

                let droppedFiles = 0;
                let droppedNote = "";
                dropzone.addEventListener("drop", (e) => {
                    droppedFiles = e.dataTransfer ? e.dataTransfer.files.length : 0;
                    droppedNote = e.dataTransfer ? e.dataTransfer.getData("text/plain") : "";
                });

                const transfer = new DataTransfer();
                transfer.items.add(new File(["# Netscape HTTP Cookie File\nsession=ok"], "cookies.txt", { type: "text/plain" }));
                transfer.setData("text/plain", "cookie-bundle");

                fileInput.files = transfer.files;
                fileInput.dispatchEvent(new Event("change", { bubbles: true }));

                dropzone.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: transfer }));

                const fakePath = fileInput.value;
                const uploadedNames = [...fileInput.files].map(f => f.name);
                const types = transfer.types;
                fileInput.value = "";
                const clearedLen = fileInput.files.length;

                return JSON.stringify({
                    uploadedNames,
                    fakePath,
                    types,
                    droppedFiles,
                    droppedNote,
                    clearedLen
                });
            })()"##,
            "suite-20.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 20");

    assert_eq!(
        out,
        r#"{"uploadedNames":["cookies.txt"],"fakePath":"C:\\fakepath\\cookies.txt","types":["text/plain","Files"],"droppedFiles":1,"droppedNote":"cookie-bundle","clearedLen":0}"#
    );
    let cookie_text = page
        .evaluate_to_string("document.getElementById('cookie-text').value", "check-cookie-text.js", Duration::from_secs(5))
        .expect("read cookie-text");
    assert_eq!(cookie_text, "# Netscape HTTP Cookie File\nsession=ok");
}

#[test]
fn suite_21_terminal_search_selection_normalize_and_uint8array_from_base64_conformance() {
    let html = r#"<!doctype html><html><body></body></html>"#;
    let mut page = PageRuntime::from_html(test_limits(), html, "https://example.test/terminal", None).expect("init page");
    let out = page
        .evaluate_to_string(
            r##"(() => {
                function textMatches(text, query, limit = 500) {
                    if (!query || limit <= 0) return [];
                    const pattern = new RegExp(
                        query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"),
                        "giu",
                    );
                    const matches = [];
                    for (const match of text.matchAll(pattern)) {
                        matches.push({ start: match.index, end: match.index + match[0].length });
                        if (matches.length >= limit) break;
                    }
                    return matches;
                }

                class TerminalSearch {
                    constructor(output) {
                        this.output = output;
                        this.document = output.ownerDocument;
                        this.cache = new WeakMap();
                    }
                    clearRow(row) {
                        for (const mark of row.querySelectorAll("mark"))
                            mark.replaceWith(this.document.createTextNode(mark.textContent));
                        row.normalize();
                    }
                    selectionPoint(node, offset) {
                        const element = node && node.nodeType === 1 ? node : node && node.parentElement;
                        const row = element && element.closest(".tv-terminal-row");
                        if (!row || !this.output.contains(row)) return { node, offset };
                        const range = this.document.createRange();
                        range.selectNodeContents(row);
                        range.setEnd(node, offset);
                        return { row, offset: range.toString().length };
                    }
                    restorePoint(point) {
                        if (!point.row) return [point.node, point.offset];
                        const walker = this.document.createTreeWalker(point.row, 4);
                        let offset = point.offset;
                        while (walker.nextNode()) {
                            const node = walker.currentNode;
                            if (offset <= node.textContent.length) return [node, offset];
                            offset -= node.textContent.length;
                        }
                        return [point.row, point.row.childNodes.length];
                    }
                    update(query) {
                        const matches = [];
                        const selection = this.document.getSelection();
                        let selected;
                        for (const row of this.output.querySelectorAll(".tv-terminal-row")) {
                            const limit = 500 - matches.length;
                            let entry = this.cache.get(row);
                            if (
                                !entry ||
                                entry.query !== query ||
                                entry.first !== row.firstChild ||
                                entry.limit !== limit
                            ) {
                                if (
                                    !selected &&
                                    selection &&
                                    !selection.isCollapsed &&
                                    (row.contains(selection.anchorNode) ||
                                        row.contains(selection.focusNode))
                                ) {
                                    selected = [
                                        this.selectionPoint(selection.anchorNode, selection.anchorOffset),
                                        this.selectionPoint(selection.focusNode, selection.focusOffset),
                                    ];
                                }
                                this.clearRow(row);
                                const ranges = textMatches(row.textContent, query, limit);
                                const groups = ranges.map(() => []);
                                if (ranges.length) {
                                    const walker = this.document.createTreeWalker(row, 4);
                                    const nodes = [];
                                    while (walker.nextNode()) nodes.push(walker.currentNode);
                                    let offset = 0;
                                    let index = 0;
                                    for (const node of nodes) {
                                        const text = node.textContent;
                                        const end = offset + text.length;
                                        while (index < ranges.length && ranges[index].end <= offset)
                                            index++;
                                        let position = 0;
                                        const fragment = this.document.createDocumentFragment();
                                        for (
                                            let match = index;
                                            match < ranges.length && ranges[match].start < end;
                                            match++
                                        ) {
                                            const start = Math.max(0, ranges[match].start - offset);
                                            const finish = Math.min(text.length, ranges[match].end - offset);
                                            fragment.append(
                                                this.document.createTextNode(text.slice(position, start)),
                                            );
                                            const mark = this.document.createElement("mark");
                                            mark.textContent = text.slice(start, finish);
                                            fragment.append(mark);
                                            groups[match].push(mark);
                                            position = finish;
                                        }
                                        if (position) {
                                            fragment.append(
                                                this.document.createTextNode(text.slice(position)),
                                            );
                                            node.replaceWith(fragment);
                                        }
                                        offset = end;
                                    }
                                }
                                entry = { query, first: row.firstChild, limit, groups };
                                this.cache.set(row, entry);
                            }
                            matches.push(...entry.groups);
                        }
                        if (selected)
                            selection.setBaseAndExtent(
                                ...this.restorePoint(selected[0]),
                                ...this.restorePoint(selected[1]),
                            );
                        return matches;
                    }
                }

                const host = document.createElement("div");
                document.body.append(host);
                const selection = window.getSelection();
                const results = [];
                for (const change of ["earlier-match", "query-change", "cap-shrink"]) {
                    host.replaceChildren();
                    const earlier = document.createElement("div");
                    earlier.className = "tv-terminal-row";
                    earlier.textContent = "世界 ".repeat(change === "cap-shrink" ? 499 : 1);
                    const row = document.createElement("div");
                    row.className = "tv-terminal-row";
                    for (const text of ["prefix ", "世", "界", " needle tail"]) {
                        const span = document.createElement("span");
                        span.textContent = text;
                        row.append(span);
                    }
                    host.append(earlier, row);
                    const search = new TerminalSearch(host);
                    search.update("世界");
                    const marks = row.querySelectorAll("mark");
                    selection.setBaseAndExtent(
                        marks[1].firstChild,
                        1,
                        marks[0].firstChild,
                        0,
                    );
                    if (change !== "query-change") earlier.textContent += "世界 ";
                    search.update(change === "query-change" ? "needle" : "世界");
                    const anchor = document.createRange();
                    anchor.selectNodeContents(row);
                    anchor.setEnd(selection.anchorNode, selection.anchorOffset);
                    const focus = document.createRange();
                    focus.selectNodeContents(row);
                    focus.setEnd(selection.focusNode, selection.focusOffset);
                    results.push({
                        change,
                        text: selection.toString(),
                        anchor: anchor.toString().length,
                        focus: focus.toString().length,
                        matches: host.querySelectorAll("mark").length,
                    });
                    selection.removeAllRanges();
                }

                const strictRejected = ["YR==", "YWJ=", "YQ", "YQ=", "____", "YQ==AAAA"].every((value) => {
                    try {
                        Uint8Array.fromBase64(value, {lastChunkHandling: "strict"});
                        return false;
                    } catch {
                        return true;
                    }
                });
                const validDecoded = Array.from(Uint8Array.fromBase64("YWJjZA==    ", {lastChunkHandling: "strict"}));

                return JSON.stringify({
                    results,
                    strictRejected,
                    validDecoded
                });
            })()"##,
            "suite-21.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 21");

    assert_eq!(
        out,
        r#"{"results":[{"change":"earlier-match","text":"世界","anchor":9,"focus":7,"matches":4},{"change":"query-change","text":"世界","anchor":9,"focus":7,"matches":1},{"change":"cap-shrink","text":"世界","anchor":9,"focus":7,"matches":500}],"strictRejected":true,"validDecoded":[97,98,99,100]}"#
    );
}

#[test]
fn suite_22_media_playback_wav_range_hashchange_form_submit_and_webp_conformance() {
    let html = r#"<!doctype html>
    <html>
    <body>
      <details id="picker">
        <summary id="sum"><span id="plus">+</span> Add tag</summary>
        <input id="tag-input" type="search">
      </details>
      <form id="auth-form" method="post" action="/auth/register">
        <input name="email" value="browser@example.test">
        <input name="password" value="secret">
        <button id="sub-btn" type="submit">Register</button>
      </form>
      <audio id="player" preload="none" controls src="/meetings/transcripts/rec1/audio"></audio>
      <div id="status-banner"></div>
    </body>
    </html>"#;

    let mut page = PageRuntime::load_html(
        test_limits(),
        html,
        "https://status.example.com/invite/tok1",
        None,
        Duration::from_secs(5),
    )
    .expect("load suite 22 html");

    page
        .evaluate(
            r#"(async () => {
                // 1. Summary child span click -> click fires before toggle, focuses tag-input inside toggle
                const picker = document.getElementById('picker');
                const plus = document.getElementById('plus');
                const tagInput = document.getElementById('tag-input');
                const order = [];
                picker.addEventListener('click', () => order.push('click'));
                picker.addEventListener('toggle', () => {
                    order.push('toggle');
                    if (picker.open) tagInput.focus();
                });
                plus.click();
                const summaryOk = picker.open === true &&
                    order.join(',') === 'click,toggle' &&
                    document.activeElement === tagInput;

                // 2. location.hash setter & hashchange event + HTMLAnchorElement.hash
                let hashEvents = 0;
                let lastNewUrl = '';
                window.addEventListener('hashchange', (ev) => {
                    hashEvents++;
                    lastNewUrl = ev.newURL;
                });
                location.hash = 'speak';
                const hashOk = location.hash === '#speak' &&
                    hashEvents === 1 &&
                    lastNewUrl.endsWith('#speak');

                // 3. Form action resolution, requestSubmit() -> __pendingPageNavigation, and window.stop()
                const form = document.getElementById('auth-form');
                const actionResolved = form.action === 'https://status.example.com/auth/register';
                form.requestSubmit();
                const navPending = globalThis.__pendingPageNavigation &&
                    globalThis.__pendingPageNavigation.method === 'POST' &&
                    globalThis.__pendingPageNavigation.url === 'https://status.example.com/auth/register' &&
                    globalThis.__pendingPageNavigation.body.includes('email=browser%40example.test');
                window.stop();
                const stopCleared = globalThis.__pendingPageNavigation === null;

                // 4. HTMLMediaElement (WAV header Range 206 + duration + currentTime seeking + 503 error)
                const rangeRequests = [];
                let failAudio = false;
                const origFetch = globalThis.fetch;
                globalThis.fetch = async (url, init) => {
                    const range = (init && init.headers && (init.headers.Range || init.headers.range)) || '';
                    rangeRequests.push(range);
                    if (failAudio) {
                        return { status: 503, ok: false, headers: new Headers(), arrayBuffer: async () => new ArrayBuffer(0) };
                    }
                    const buf = new ArrayBuffer(64);
                    const dv = new DataView(buf);
                    // 'RIFF'
                    dv.setUint32(0, 0x52494646, false);
                    // sampleRate = 16000, byteRate = 32000, dataBytes = 80000 (2.5s)
                    dv.setUint32(24, 16000, true);
                    dv.setUint32(28, 32000, true);
                    dv.setUint32(40, 80000, true);
                    return {
                        status: 206,
                        ok: true,
                        headers: new Headers({ 'content-range': 'bytes 0-63/80044' }),
                        arrayBuffer: async () => buf,
                    };
                };
                const audio = document.getElementById('player');
                const initialPaused = audio.paused === true && rangeRequests.length === 0;
                await audio.play();
                const afterPlay = audio.paused === false &&
                    Math.abs(audio.duration - 2.5) < 0.01 &&
                    rangeRequests[0] === 'bytes=0-4095';
                audio.pause();
                audio.currentTime = 1.8;
                await new Promise(r => setTimeout(r, 5));
                const afterSeek = !audio.seeking &&
                    Math.abs(audio.currentTime - 1.8) < 0.01 &&
                    rangeRequests.some(r => /^bytes=57644-/.test(r));
                failAudio = true;
                audio.readyState = 0;
                let errored = false;
                audio.addEventListener('error', () => { errored = true; });
                await audio.play().catch(() => {});
                const afterError = errored && audio.error && audio.error.code === 4;
                globalThis.fetch = origFetch;

                // 5. getComputedStyle animationName initial value 'none' & WebP data URL decoding
                const animNone = getComputedStyle(document.getElementById('status-banner'), '::before').animationName === 'none';
                // Minimal 1x1 lossless WebP (VP8L)
                const webpImg = new Image();
                webpImg.src = 'data:image/webp;base64,UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==';
                await webpImg.decode();
                const webpOk = webpImg.naturalWidth === 1 && webpImg.naturalHeight === 1 && webpImg.complete === true;

                window.__suite22 = JSON.stringify({
                    summaryOk,
                    hashOk,
                    actionResolved,
                    navPending: Boolean(navPending),
                    stopCleared,
                    initialPaused,
                    afterPlay,
                    afterSeek,
                    afterError,
                    animNone,
                    webpOk,
                });
            })()"#,
            "suite_22.js",
            Duration::from_secs(5),
        )
        .expect("eval suite 22");
    page.advance_timers(Duration::from_millis(50), Duration::from_secs(2)).unwrap();
    let out = page.evaluate_to_string("window.__suite22 || ''", "read_s22.js", Duration::from_secs(2)).unwrap();

    assert_eq!(
        out,
        r#"{"summaryOk":true,"hashOk":true,"actionResolved":true,"navPending":true,"stopCleared":true,"initialPaused":true,"afterPlay":true,"afterSeek":true,"afterError":true,"animNone":true,"webpOk":true}"#
    );
}


#[test]
fn suite_23_dialogs_dom_storage_and_history_navigation_conformance() {
    let html = r#"<!doctype html>
        <html>
          <body>
            <button id="btn-alert" onclick="alert('System ready'); document.getElementById('res').textContent = 'alerted';">Alert</button>
            <button id="btn-confirm" onclick="const ok = confirm('Proceed?'); document.getElementById('res').textContent = ok ? 'yes' : 'no';">Confirm</button>
            <button id="btn-prompt" onclick="const name = prompt('Enter name:', 'Ada'); document.getElementById('res').textContent = name === null ? 'cancelled' : ('Hello, ' + name);">Prompt</button>
            <div id="res"></div>
          </body>
        </html>"#;
    let mut rt = PageRuntime::load_html(
        test_limits(),
        html,
        "https://app.example.com/dialogs",
        None,
        Duration::from_secs(5),
    ).unwrap();

    let eval_res = rt.evaluate_to_string(
        r#"
        (() => {
            globalThis.__cdpDialogsEnabled = true;

            // Simulate interactive click that suspends on prompt()
            globalThis.__inCdpInteractiveDispatch = true;
            const btnPrompt = document.getElementById('btn-prompt');
            let suspended = false;
            try {
                btnPrompt.click();
            } catch (e) {
                if (e && e.__cdpSuspendForDialog && globalThis.__pendingDialog) {
                    suspended = true;
                    globalThis.__pendingDialog.resumeTarget = e.target || btnPrompt;
                    globalThis.__pendingDialog.resumeHandler = e.handler || null;
                }
            } finally {
                globalThis.__inCdpInteractiveDispatch = false;
            }

            const pd = globalThis.__pendingDialog;
            globalThis.__pendingDialog = null;
            // Now simulate Page.handleJavaScriptDialog({ accept: true, promptText: 'Alan Turing' })
            globalThis.__resolvedDialogQueue = [{ accept: true, promptText: 'Alan Turing' }];
            globalThis.__inCdpInteractiveDispatch = true;
            try {
                if (pd && typeof pd.resumeHandler === 'function') {
                    pd.resumeHandler.call(pd.resumeTarget, new MouseEvent('click', { bubbles: true, cancelable: true }));
                }
            } finally {
                globalThis.__inCdpInteractiveDispatch = false;
                globalThis.__resolvedDialogQueue = [];
            }

            const promptRes = document.getElementById('res').textContent;

            // Also test storage export/import
            localStorage.setItem('theme', 'dark');
            sessionStorage.setItem('tab_id', '42');

            return JSON.stringify({
                suspended,
                pendingType: pd ? pd.type : null,
                pendingDefault: pd ? pd.defaultPrompt : null,
                promptRes
            });
        })()
        "#,
        "suite_23.js",
        Duration::from_secs(5),
    ).unwrap();

    assert!(eval_res.contains(r#"\"suspended\":true"#) || eval_res.contains(r#""suspended":true"#), "got: {eval_res}");
    assert!(eval_res.contains(r#"\"pendingType\":\"prompt\""#) || eval_res.contains(r#""pendingType":"prompt""#), "got: {eval_res}");
    assert!(eval_res.contains(r#"\"pendingDefault\":\"Ada\""#) || eval_res.contains(r#""pendingDefault":"Ada""#), "got: {eval_res}");
    assert!(eval_res.contains(r#"\"promptRes\":\"Hello, Alan Turing\""#) || eval_res.contains(r#""promptRes":"Hello, Alan Turing""#), "got: {eval_res}");

    let (local_items, session_items) = rt.export_web_storage().unwrap();
    assert_eq!(local_items.get("theme").map(String::as_str), Some("dark"));
    assert_eq!(session_items.get("tab_id").map(String::as_str), Some("42"));
}


#[test]
fn suite_24_iframe_postmessage_nested_hit_test_and_locale_conformance() {
    let html = r#"<!doctype html>
    <html>
      <head>
        <style>
          html, body { margin: 0; }
          #screen { width: 800px; height: 600px; }
          #parent-btn { position: absolute; left: 0px; top: 0px; width: 250px; height: 42px; }
          #child-frame { position: absolute; left: 140px; top: 150px; width: 300px; height: 200px; border: 0; }
        </style>
      </head>
      <body>
        <div id="screen">
          <button id="parent-btn">Parent control</button>
          <iframe id="child-frame" src="http://localhost:9999/child?owner=first"></iframe>
        </div>
      </body>
    </html>"#;

    let mut rt = PageRuntime::load_html(
        test_limits(),
        html,
        "http://127.0.0.1:9999/?owner=first",
        None,
        Duration::from_secs(5),
    ).unwrap();

    let eval_res = rt.evaluate_to_string(
        r#"
        (() => {
            const receivedMessages = [];
            const clickedPaths = [];
            window.addEventListener('message', (ev) => {
                receivedMessages.push({ origin: ev.origin, data: ev.data });
            });

            const childFrame = document.getElementById('child-frame');
            childFrame._mockHtml = `
                <!doctype html>
                <style>
                  button { position: absolute; left: 0px; top: 0px; width: 250px; height: 42px; }
                  iframe { position: absolute; left: 0px; top: 50px; width: 300px; height: 120px; border: 0; }
                </style>
                <button id="target">Child frame control</button>
                <iframe id="nested-frame" src="http://127.0.0.1:9999/nested?owner=first"></iframe>
                <script>
                  addEventListener('mousemove', (event) => {
                    parent.postMessage({
                      x: event.clientX,
                      y: event.clientY,
                      buttons: event.buttons,
                      trusted: event.isTrusted,
                      modifiers: (event.altKey ? 1 : 0) | (event.ctrlKey ? 2 : 0) | (event.metaKey ? 4 : 0) | (event.shiftKey ? 8 : 0)
                    }, '*');
                  });
                  document.querySelector('#target').onclick = (event) => {
                    parent.postMessage({ clickedPath: location.pathname, trusted: event.isTrusted }, '*');
                  };
                </script>
            `;

            // Hydrate childFrame and attach _mockHtml to nested-frame inside it
            const childState = globalThis.__ensureIframeLoaded(childFrame, location.href);
            const nestedFrame = childState.container.querySelector('#nested-frame');
            nestedFrame._mockHtml = `
                <!doctype html>
                <style>
                  button { position: absolute; left: 0px; top: 0px; width: 250px; height: 42px; }
                </style>
                <button id="target">Nested control</button>
                <script>
                  document.querySelector('#target').onclick = (event) => {
                    parent.postMessage({ clickedPath: location.pathname, trusted: event.isTrusted }, '*');
                  };
                </script>
            `;

            // 1. Dispatch mouseMoved at local (60, 70) with modifiers=15 (alt+ctrl+meta+shift)
            globalThis.__trustedInputDepth = 1;
            globalThis.__dispatchIframeMouseEvent(
                childFrame,
                'mouseMoved',
                60,
                70,
                0,
                { altKey: true, ctrlKey: true, metaKey: true, shiftKey: true },
                0
            );

            // 2. Dispatch click on child frame button at local (30, 20)
            globalThis.__dispatchIframeMouseEvent(
                childFrame,
                'mouseReleased',
                30,
                20,
                0,
                {},
                1
            );

            // 3. Dispatch click on nested frame button at child-local (30, 70) -> nested-local (30, 20)
            globalThis.__dispatchIframeMouseEvent(
                childFrame,
                'mouseReleased',
                30,
                70,
                0,
                {},
                1
            );
            globalThis.__trustedInputDepth = 0;

            const screenCursor = getComputedStyle(document.getElementById('screen')).cursor;
            return JSON.stringify({
                receivedMessages,
                screenCursor
            });
        })()
        "#,
        "suite_24.js",
        Duration::from_secs(5),
    ).unwrap();

    assert!(eval_res.contains(r#"http://localhost:9999"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""x":60"#) && eval_res.contains(r#""y":70"#) && eval_res.contains(r#""modifiers":15"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""clickedPath":"/child""#), "got: {eval_res}");
    assert!(eval_res.contains(r#""clickedPath":"/nested""#), "got: {eval_res}");
    assert!(eval_res.contains(r#""screenCursor":"auto""#), "got: {eval_res}");
}

#[test]
fn suite_25_identity_client_hints_worker_blob_and_screencast_conformance() {
    let mut page = PageRuntime::load_html(
        test_limits(),
        r#"<!doctype html><title>Identity fixture</title><iframe src="about:blank"></iframe>"#,
        "https://identity.example.com/",
        None,
        Duration::from_secs(5),
    )
    .unwrap();

    let _ = page.evaluate(
        r#"
        (() => {
            // An empty iframe does not paint content in its parent. Give the
            // top document its own visible content for the paint assertion.
            globalThis.__initialFcp = performance.getEntriesByName('first-contentful-paint', 'paint').length;
            const label = document.createElement('p');
            label.textContent = 'Identity fixture';
            document.body.appendChild(label);
            const blob = URL.createObjectURL(new Blob(['postMessage(navigator.userAgent)'], { type: 'text/javascript' }));
            const worker = new Worker(blob);
            worker.onmessage = (event) => {
                globalThis.__workerUA = event.data;
                worker.terminate();
                URL.revokeObjectURL(blob);
            };
            globalThis.__cdpPermissions = { microphone: 'denied', camera: 'denied' };
            Promise.all(['camera', 'microphone'].map(name => navigator.permissions.query({ name }).then(p => p.state)))
                .then(states => { globalThis.__permStates = states; });
            Object.getPrototypeOf(navigator.mediaDevices).getUserMedia.call(navigator.mediaDevices, { audio: true })
                .then(() => { globalThis.__gumErr = 'unexpected-success'; }, err => { globalThis.__gumErr = err.name; });
        })()
        "#,
        "suite_25_init.js",
        Duration::from_secs(5),
    ).unwrap();
    page.advance_timers(Duration::from_millis(10), Duration::from_secs(5)).unwrap();

    let eval_res = page.evaluate_to_string(
        r#"
        (() => {
            const c1 = document.createElement('canvas');
            const c2 = document.createElement('canvas');
            return JSON.stringify({
                userAgent: navigator.userAgent,
                webdriver: navigator.webdriver,
                getter: Object.getOwnPropertyDescriptor(Navigator.prototype, 'webdriver').get.toString(),
                platform: navigator.userAgentData.platform,
                brandsCount: navigator.userAgentData.brands.length,
                iframeUA: frames[0].navigator.userAgent,
                iframeWebdriver: frames[0].navigator.webdriver,
                workerUA: globalThis.__workerUA,
                hasGl: Boolean(c1.getContext('webgl')),
                hasGl2: Boolean(c2.getContext('webgl2')),
                outerWidth: window.outerWidth,
                screenWidth: screen.width,
                initialFcp: globalThis.__initialFcp,
                fcpCount: performance.getEntriesByName('first-contentful-paint', 'paint').length,
                permStates: globalThis.__permStates,
                gumErr: globalThis.__gumErr,
            });
        })()
        "#,
        "suite_25_check.js",
        Duration::from_secs(5),
    ).unwrap();

    assert!(eval_res.contains(r#"Chrome/148."#), "got: {eval_res}");
    assert!(!eval_res.contains(r#"HeadlessChrome"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""webdriver":false"#), "got: {eval_res}");
    assert!(eval_res.contains(r#"[native code]"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""platform":"Linux""#), "got: {eval_res}");
    assert!(eval_res.contains(r#""iframeWebdriver":false"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""hasGl":true"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""hasGl2":true"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""initialFcp":0"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""fcpCount":1"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""workerUA":"Mozilla/5.0"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""permStates":["denied","denied"]"#), "got: {eval_res}");
    assert!(eval_res.contains(r#""gumErr":"NotAllowedError""#), "got: {eval_res}");
}

#[test]
fn suite_26_request_response_audioworklet_processor_and_live_slicing_conformance() {
    let mut page = PageRuntime::load_html(test_limits(), "<!doctype html><html><body></body></html>", "https://example.com/", None, Duration::from_secs(5)).unwrap();
    let _ = page.evaluate(
        r#"
        (async () => {
            const req = new Request("/api/test", { method: "post", headers: { "x-custom": "val" }, body: JSON.stringify({ hello: "world" }) });
            const clonedReq = req.clone();
            const reqJson = await req.json();
            const clonedText = await clonedReq.text();

            const resp = Response.json({ ok: true, count: 42 }, { status: 201 });
            const respClone = resp.clone();
            const respData = await resp.json();
            const respCloneText = await respClone.text();

            const workletBlob = new Blob([
                "class CustomTestProcessor extends AudioWorkletProcessor { constructor() { super(); } process() { return true; } } registerProcessor(\"custom-test\", CustomTestProcessor);"
            ], { type: "application/javascript" });
            const workletUrl = URL.createObjectURL(workletBlob);
            const ctx = new AudioContext({ sampleRate: 16000 });
            await ctx.audioWorklet.addModule(workletUrl);
            const hasCustomProcessor = globalThis.__registeredAudioWorkletProcessors.has("custom-test");

            const liveMessages = [];
            let archiveChunk = null;
            const node = new AudioWorkletNode(ctx, "capture-pcm", { processorOptions: { liveAudio: true } });
            node.port.onmessage = (ev) => {
                if (ev.data && ev.data.live) {
                    liveMessages.push({ offset: ev.data.offset, byteLength: ev.data.pcm.byteLength });
                } else if (ev.data instanceof ArrayBuffer) {
                    archiveChunk = ev.data.byteLength;
                }
            };
            globalThis.__notetakerTickCapture();

            globalThis.__suite26Res = JSON.stringify({
                reqUrl: req.url,
                reqMethod: req.method,
                reqHdr: req.headers.get("x-custom"),
                reqHello: reqJson.hello,
                clonedText,
                respStatus: resp.status,
                respOk: resp.ok,
                respCount: respData.count,
                respCloneText,
                hasCustomProcessor,
                liveCount: liveMessages.length,
                liveTotalBytes: liveMessages.reduce((a, b) => a + b.byteLength, 0),
                archiveChunk,
            });
        })()
        "#,
        "suite_26.js",
        Duration::from_secs(5),
    ).unwrap();
    let res = page.evaluate_to_string("globalThis.__suite26Res", "check_26.js", Duration::from_secs(5)).unwrap();
    assert!(res.contains(r#""reqUrl":"https://example.com/api/test""#), "got: {res}");
    assert!(res.contains(r#""reqMethod":"POST""#), "got: {res}");
    assert!(res.contains(r#""reqHdr":"val""#), "got: {res}");
    assert!(res.contains(r#""reqHello":"world""#), "got: {res}");
    assert!(res.contains(r#""respStatus":201"#), "got: {res}");
    assert!(res.contains(r#""respOk":true"#), "got: {res}");
    assert!(res.contains(r#""respCount":42"#), "got: {res}");
    assert!(res.contains(r#""hasCustomProcessor":true"#), "got: {res}");
    assert!(res.contains(r#""liveCount":10"#), "got: {res}");
    assert!(res.contains(r#""liveTotalBytes":32000"#), "got: {res}");
    assert!(res.contains(r#""archiveChunk":32000"#), "got: {res}");
}


#[test]
fn suite_27_shadow_root_and_iframe_active_element_select_and_wheel_conformance() {
    let mut page = PageRuntime::load_html(
        test_limits(),
        r#"<!doctype html><html><body>
        <div id="host"></div>
        <iframe id="child" srcdoc="<!doctype html><html><body><input id='child-input' autofocus /><select id='child-select'><option value='a'>Alpha</option><option value='b' selected>Beta</option></select></body></html>"></iframe>
    </body></html>"#,
        "https://example.com/",
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    let res = page
        .evaluate_to_string(
            r#"(() => {
        const host = document.getElementById('host');
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = "<input id='shadow-input' /><select id='shadow-select'><option value='x'>X</option><option value='y'>Y</option></select>";
        const shadowInput = sr.querySelector('#shadow-input');
        shadowInput.focus();
        const shadowActiveId = sr.activeElement ? sr.activeElement.id : null;
        const docActiveId = document.activeElement ? document.activeElement.id : null;

        const child = document.getElementById('child');
        const cdoc = child.contentDocument;
        const childActiveId = cdoc && cdoc.activeElement ? cdoc.activeElement.id : null;
        const parentSame = Boolean(child.contentWindow && child.contentWindow.parent && child.contentWindow.parent.document === document);

        let wheelFired = false;
        cdoc.addEventListener('wheel', () => { wheelFired = true; });
        globalThis.__dispatchIframeMouseEvent(child, 5, 5, 'mouseWheel', 0, 0, 0, 24);

        return [shadowActiveId, docActiveId, childActiveId, parentSame, wheelFired].join('|');
    })()"#,
            "test.js",
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(res, "shadow-input|host|child-input|true|true");
}


#[test]
fn suite_28_webauthn_credentials_container_rsa_signature_and_proxy_conformance() {
    let mut page = PageRuntime::load_html(
        test_limits(),
        "<!doctype html><html><body></body></html>",
        "https://accounts.example.test/login",
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    let _ = page
        .evaluate(
            r#"
            (async () => {
                const isInstance = navigator.credentials instanceof globalThis.CredentialsContainer;
                const parsedReq = PublicKeyCredential.parseRequestOptionsFromJSON({
                    challenge: "AQIDBA",
                    rpId: "accounts.example.test",
                    allowCredentials: [{ type: "public-key", id: "Y3JlZC0x" }]
                });
                const parsedCreate = PublicKeyCredential.parseCreationOptionsFromJSON({
                    challenge: "AQIDBA",
                    rp: { id: "accounts.example.test", name: "Example" },
                    user: { id: "AQID", name: "alice", displayName: "Alice" },
                    pubKeyCredParams: [{ type: "public-key", alg: -7 }]
                });

                const regCred = await navigator.credentials.create({
                    publicKey: {
                        challenge: new Uint8Array(32).fill(1),
                        rp: { id: "localhost", name: "Test" },
                        user: { id: new Uint8Array([1, 2, 3]), name: "u", displayName: "U" },
                        pubKeyCredParams: [{ type: "public-key", alg: -7 }]
                    }
                });
                const regJson = regCred.toJSON();
                const pubKeyByteLen = regCred.response.getPublicKey().byteLength;

                const assertCred = await navigator.credentials.get({
                    publicKey: {
                        challenge: new Uint8Array(32).fill(2),
                        rpId: "localhost"
                    }
                });
                const assertJson = assertCred.toJSON();

                globalThis.__suite28Out = [
                    isInstance,
                    parsedReq.challenge instanceof ArrayBuffer,
                    parsedCreate.user.id instanceof ArrayBuffer,
                    pubKeyByteLen > 100,
                    regJson.type === "public-key",
                    assertJson.response.signature.length > 100
                ].join("|");
            })()
            "#,
            "suite_28.js",
            Duration::from_secs(5),
        )
        .unwrap();
    let res = page
        .evaluate_to_string("globalThis.__suite28Out", "check_28.js", Duration::from_secs(5))
        .unwrap();
    assert_eq!(res, "true|true|true|true|true|true");
}

#[test]
fn suite_29_rtl_scroll_zoom_screenshot_and_scroll_into_view_conformance() {
    let html = r#"<!doctype html>
<html style="direction: rtl">
<head>
<style>
body { margin: 0; width: 2400px; height: 2400px; position: relative; background: #f4f7fc; overflow: auto; }
#target { position: absolute; right: 900px; top: 900px; width: 24px; height: 24px; padding: 0; border: 0; background: rgb(237, 21, 83); }
</style>
</head>
<body><button id="target">Target</button></body>
</html>"#;
    let mut page = PageRuntime::load_html(
        test_limits(),
        html,
        "http://127.0.0.1/rtl-scroll",
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    let out = page
        .evaluate_to_string(
            r#"
            (() => {
                globalThis.__setViewportSize(640, 480);
                globalThis.innerWidth = 640;
                globalThis.innerHeight = 480;
                const ovY = getComputedStyle(document.body).overflowY;
                const dir = getComputedStyle(document.documentElement).direction;
                window.scrollTo(-800, 800);
                const b1 = document.getElementById("target").getBoundingClientRect();
                const hit1 = document.elementFromPoint(b1.x + 12, b1.y + 12);
                document.getElementById("target").scrollIntoView({ block: "center", inline: "center" });
                const b2 = document.getElementById("target").getBoundingClientRect();
                return [
                    ovY,
                    dir,
                    window.scrollX,
                    window.scrollY !== 800,
                    Math.round(b1.x),
                    Math.round(b1.y),
                    hit1 ? hit1.id : "none",
                    Math.round(b2.x + b2.width / 2),
                    Math.round(b2.y + b2.height / 2)
                ].join("|");
            })()
            "#,
            "suite_29.js",
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(out, "auto|rtl|-592|true|516|100|target|320|240");
}
