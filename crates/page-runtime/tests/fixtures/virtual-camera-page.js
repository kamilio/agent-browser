configuration => {
	if (!["https://app.zoom.us", "https://meet.google.com"].includes(location.origin) || !navigator.mediaDevices) return;
	const devices = navigator.mediaDevices;
	const original = devices.getUserMedia.bind(devices);
	const enumerate = devices.enumerateDevices.bind(devices);
	let preparation;
	let timer;
	let stream;
	let canvas;
	const outputs = new Set();
	let media;
	let overlay;
	let pending;
	let generation = 0;
	let drawFrame;
	let recordingStatus = null;
	let speechSource;
	let analyser;
	let speechSamples;
	let freqBins;
	let mouth = 0;
	let prevRms = 0;
	let viseme = "SIL";
	let visemeId = 0;
	let headFrame = 0;
	let tickCount = 0;
	let f1Hz = 0;
	let f2Hz = 0;
	let zcr = 0;
	let avatar = false;
	let avatarGeneration = 0;
	let customRig = null;
	let activeGesture = null;
	let gestureStartedAt = 0;
	let gestureDurationMs = 2050;
	let gestureExpiresAt = 0;
	const easeOutBack = (t, overshoot = 1.6) => {
		const c1 = overshoot, c3 = c1 + 1;
		return 1 + c3 * Math.pow(t - 1, 3) + c1 * Math.pow(t - 1, 2);
	};
	const easeInOutCubic = t => t < .5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
	const VISEME_CODES = ["SIL", "MBP", "AA", "EE", "OH", "OO", "FV", "TH_L", "CDGKNS"];
	const clearSpeechSource = source => {
		if (source && source !== speechSource) return;
		try { if (speechSource && analyser) speechSource.disconnect(analyser); } catch {}
		analyser?.disconnect(); speechSource = analyser = speechSamples = freqBins = undefined;
		mouth = 0; prevRms = 0; viseme = "SIL"; visemeId = 0; f1Hz = 0; f2Hz = 0; zcr = 0;
	};
	const classifyViseme = () => {
		let energy = 0;
		let crossings = 0;
		let hfDiff = 0;
		if (analyser && speechSamples) {
			analyser.getFloatTimeDomainData(speechSamples);
			let prev = 0;
			for (let i = 0; i < speechSamples.length; i++) {
				const s = speechSamples[i];
				energy += s * s;
				if (i > 0) {
					const d = s - prev;
					hfDiff += d * d;
					if ((s >= 0 && prev < 0) || (s < 0 && prev >= 0)) crossings++;
				}
				prev = s;
			}
			const rms = Math.sqrt(energy / speechSamples.length);
			zcr = crossings / (speechSamples.length - 1);
			const sibilance = hfDiff / Math.max(1e-6, energy);
			energy = Math.min(1, Math.max(0, rms - .008) * 7);
			if (freqBins) {
				analyser.getByteFrequencyData(freqBins);
				const sr = analyser.context?.sampleRate || 24000;
				const binHz = sr / analyser.fftSize;
				let f1Num = 0, f1Den = 1e-5, f2Num = 0, f2Den = 1e-5;
				for (let b = 1; b < freqBins.length; b++) {
					const hz = b * binHz;
					const mag = freqBins[b];
					if (hz >= 260 && hz <= 900) { f1Num += hz * mag; f1Den += mag; }
					else if (hz > 900 && hz <= 2500) { f2Num += hz * mag; f2Den += mag; }
				}
				f1Hz = f1Num / f1Den;
				f2Hz = f2Num / f2Den;
			}
			const dRms = rms - prevRms;
			prevRms = rms;
			if (energy < .02) { visemeId = 0; viseme = "SIL"; }
			else if (dRms > .035 && f1Hz < 520) { visemeId = 1; viseme = "MBP"; }
			else if (zcr > .34 && sibilance > .85) { visemeId = 8; viseme = "CDGKNS"; }
			else if (zcr > .24 && rms < .085 && sibilance > .55) { visemeId = 6; viseme = "FV"; }
			else if (f1Hz > 640) { visemeId = 2; viseme = "AA"; }
			else if (f2Hz > 1800 && f1Hz < 560) { visemeId = 3; viseme = "EE"; }
			else if (f2Hz < 1180 && f1Hz >= 470) { visemeId = 4; viseme = "OH"; }
			else if (f2Hz < 1150 && f1Hz < 470) { visemeId = 5; viseme = "OO"; }
			else { visemeId = 7; viseme = "TH_L"; }
		} else {
			visemeId = 0; viseme = "SIL";
		}
		mouth += (energy - mouth) * (energy > mouth ? .85 : .6);
		if (mouth < .001) mouth = 0;
		tickCount = (tickCount + 1) | 0;
		const mTick = tickCount % 150;
		if (mTick === 82 || mTick === 83) headFrame = 4; // natural soft blink every ~5.5s
		else if (mouth > .52 && (tickCount % 32) < 5) headFrame = 6; // occasional attentive nod on speech emphasis
		else if (mTick >= 115 && mTick <= 122) headFrame = 10; // occasional slight listening tilt
		else headFrame = (tickCount >> 4) % 3; // calm steady gaze ~85% of the time
	};
	const getPoseOffsets = f => {
		switch (f & 15) {
			case 1: return { dx: 0, dy: -2.2, deg: .35 };
			case 2: return { dx: .8, dy: -3.8, deg: .75 };
			case 3: return { dx: 0, dy: -.8, deg: 0 };
			case 4: return { dx: 0, dy: 0, deg: 0 };
			case 5: return { dx: .6, dy: 4.2, deg: 1.2 };
			case 6: return { dx: 1.2, dy: 8.5, deg: 2.4 };
			case 7: return { dx: 1.6, dy: 11.8, deg: 3.2 };
			case 8: return { dx: .8, dy: 5.2, deg: 1.4 };
			case 9: return { dx: 3.8, dy: 1.4, deg: 2.1 };
			case 10: return { dx: 7.6, dy: 2.8, deg: 4.0 };
			case 11: return { dx: 10.4, dy: 3.8, deg: 5.4 };
			case 12: return { dx: 4.8, dy: 1.8, deg: 2.5 };
			case 13: return { dx: -3.8, dy: -1.2, deg: -2.1 };
			case 14: return { dx: -9.6, dy: -2.8, deg: -5.0 };
			case 15: return { dx: -4.5, dy: -1.4, deg: -2.4 };
			default: return { dx: 0, dy: 0, deg: 0 };
		}
	};
	const drawAvatar = context => {
		classifyViseme();
		const pose = getPoseOffsets(headFrame);
		const swayX = pose.dx;
		const bobY = pose.dy;
		const tiltRad = (pose.deg * Math.PI) / 180;
		if (customRig?.backgroundImg) {
			context.drawImage(customRig.backgroundImg, 0, 0, 1280, 720);
		} else {
			context.fillStyle = "#101827"; context.fillRect(0, 0, 1280, 720);
		}
		const nowMs = performance.now();
		if (activeGesture && nowMs >= gestureExpiresAt) activeGesture = null;
		const baseHeadSprite = customRig?.headFrames?.[headFrame] || customRig?.animalImg;
		if (baseHeadSprite) {
			const S = 694, bx = 293, by = 40;
			let dx = 0, dy = Math.max(0, bobY), deg = 0, sx = 1, sy = 1, shX = 0, shY = 0;
			let drawFullGesture = false, overrideVis = null, pawMode = false, pawDx = 0, pawDy = 0, pawDeg = 0, pawScale = 1, pawShY = 0;
			if (activeGesture) {
				const el = Math.max(0, nowMs - gestureStartedAt), dur = gestureDurationMs || 2050, exitStart = dur - 160;
				if (activeGesture === "wave" || activeGesture === "thumbs-up") {
					pawMode = true;
					if (el < 130) {
						const u = el / 130, ps = easeOutBack(u, 1.15);
						overrideVis = u < .30 ? "SIL" : u < .60 ? "MBP" : "AA";
						pawDx = 0; pawDy = Math.max(0, (1 - ps) * 320); pawDeg = 0;
					} else if (el < exitStart) {
						const sec = (el - 130) / 1000; overrideVis = "AA";
						if (activeGesture === "wave") {
							const w = Math.sin(sec * 15);
							pawDx = w * 10; pawDy = 0; pawDeg = 0;
						} else {
							const p = Math.pow(Math.max(0, Math.sin(sec * 8.5)), 2);
							pawDx = 0; pawDy = -p * 14; pawDeg = 0;
						}
					} else {
						const u = Math.min(1, (el - exitStart) / 160), e = easeInOutCubic(u);
						overrideVis = u < .55 ? "AA" : u < .82 ? "MBP" : "SIL";
						pawDx = 0; pawDy = e * 320; pawDeg = 0;
					}
				} else {
					const isShock = activeGesture === "shocked", preV = isShock ? "OH" : "AA", relS = dur - 140;
					if (el < 70) {
						const u = el / 70;
						dy = 4 * Math.sin(u * Math.PI);
						overrideVis = u < .35 ? "MBP" : preV;
					} else if (el < relS) {
						const sec = (el - 70) / 1000; drawFullGesture = true;
						if (isShock) {
							const dec = Math.exp(-sec * 2.5), tr = Math.sin(sec * 45) * dec;
							dx = tr * 3.5; dy = 0;
						} else {
							const b = Math.abs(Math.sin(sec * 15));
							dx = 0; dy = (1 - b) * 7;
						}
					} else {
						const u = Math.min(1, (el - relS) / 140);
						overrideVis = u < .45 ? preV : u < .78 ? "MBP" : "SIL";
					}
				}
			}
			context.save();
			context.translate(640 + dx, 720 + Math.max(0, dy));
			context.rotate((deg * Math.PI) / 180);
			context.transform(sx, shY, shX, sy, 0, 0);
			context.translate(-640, -720);
			const gSprite = (drawFullGesture && activeGesture) ? customRig?.gesturePlates?.[activeGesture] : null;
			if (gSprite) {
				context.drawImage(gSprite, bx, by, S, S);
			} else {
				context.drawImage(baseHeadSprite, bx, by, S, S);
				const vCode = overrideVis || (visemeId > 0 ? viseme : "SIL");
				const visImg = vCode !== "SIL" ? customRig?.visemePlates?.[vCode] : null;
				if (visImg && customRig?.mouthAnchor) {
					const scale338 = S / 295;
					const pw = visImg.naturalWidth || 76, ph = visImg.naturalHeight || 56;
					const cx0 = Math.round(customRig.mouthAnchor.cx * 295) - Math.floor(pw / 2);
					const cy0 = Math.round(customRig.mouthAnchor.cy * 295) - Math.floor(ph / 2);
					context.drawImage(visImg, bx + cx0 * scale338, by + cy0 * scale338, pw * scale338, ph * scale338);
				}
				if (pawMode && activeGesture) {
					const pawImg = customRig?.gesturePlates?.[activeGesture + "-paw"] || customRig?.gesturePlates?.[activeGesture];
					if (pawImg) {
						const ex = bx + S * .18, ey = by + S * .90;
						context.save();
						if (!customRig?.gesturePlates?.[activeGesture + "-paw"]) {
							context.beginPath(); context.rect(bx - 120, by, S * .36 + 120, S); context.clip();
						}
						context.translate(ex + pawDx, ey + pawDy);
						context.rotate((pawDeg * Math.PI) / 180);
						context.transform(pawScale, pawShY, 0, pawScale, 0, 0);
						context.translate(-ex, -ey);
						context.drawImage(pawImg, bx, by, S, S);
						context.restore();
					}
				}
			}
			context.restore();
			return;
		}
		// While sprite layers are still loading, keep just the virtual background clean without any circular placeholder
	};
	const load = async configuration => {
		const element = document.createElement(configuration.video ? "video" : "img");
		if (configuration.video) { element.muted = true; element.loop = true; element.playsInline = true; }
		await new Promise((resolve, reject) => {
			const finish = error => {
				clearTimeout(timeout);
				element.onload = element.onloadeddata = element.onerror = null;
				if (error) { release(element); reject(new Error("Invalid virtual camera media")); } else resolve();
			};
			const timeout = setTimeout(() => finish(true), 10_000);
			element[configuration.video ? "onloadeddata" : "onload"] = () => finish();
			element.onerror = () => finish(true);
			element.src = configuration.source;
		});
		const width = element.videoWidth || element.naturalWidth;
		const height = element.videoHeight || element.naturalHeight;
		if (!width || !height || width * height > 16_777_216) { release(element); throw new Error("Virtual camera media exceeds 16 megapixels"); }
		return element;
	};
	const release = element => {
		if (!element) return;
		if (element.tagName === "VIDEO") { element.pause(); element.removeAttribute("src"); element.load(); }
		else element.removeAttribute("src");
	};
	const ready = () => preparation ??= (async () => {
		if (configuration.source) media = await load(configuration);
		if (configuration.video && media) await media.play();
		canvas = document.createElement("canvas");
		canvas.width = 1280; canvas.height = 720;
		const context = canvas.getContext("2d");
		const draw = () => {
			context.fillStyle = "black";
			context.fillRect(0, 0, canvas.width, canvas.height);
			const current = overlay ?? media;
			if (avatar && !overlay) drawAvatar(context);
			else if (!current) {
				context.fillStyle = "#171b22"; context.fillRect(0, 0, canvas.width, canvas.height);
				context.fillStyle = "#87929e"; context.font = "28px sans-serif"; context.textAlign = "center";
				context.fillText("Soundboard · Ready", canvas.width / 2, canvas.height / 2);
				return;
			}
			else {
				const width = current.videoWidth || current.naturalWidth;
				const height = current.videoHeight || current.naturalHeight;
				if (!width || !height) return;
				const scale = Math.min(canvas.width / width, canvas.height / height);
				context.drawImage(current, (canvas.width - width * scale) / 2, (canvas.height - height * scale) / 2, width * scale, height * scale);
			}
			if (configuration.showRecordingStatus && (media || avatar) && !overlay && recordingStatus) {
				context.save();
				context.fillStyle = "rgba(12, 17, 23, .9)";
				context.beginPath(); context.roundRect(1000, 628, 248, 60, 30); context.fill();
				context.fillStyle = recordingStatus === "recording" ? "#ff5263" : "#ffd479";
				if (recordingStatus === "recording") { context.beginPath(); context.arc(1030, 658, 9, 0, Math.PI * 2); context.fill(); }
				else { context.fillRect(1021, 648, 6, 20); context.fillRect(1033, 648, 6, 20); }
				context.fillStyle = "#fff"; context.font = "600 24px system-ui, sans-serif"; context.textAlign = "left";
				context.fillText(recordingStatus === "recording" ? "Recording" : "Paused", 1054, 666);
				context.restore();
			}
		};
		drawFrame = draw;
		stream = canvas.captureStream(15);
		draw();
		timer = setInterval(draw, 1000 / 15);
		return stream;
	})();
	devices.enumerateDevices = async () => [
		...(await enumerate()).filter(device => device.kind !== "videoinput"),
		{ deviceId: "notetaker-camera", groupId: "notetaker-camera", kind: "videoinput", label: "Notetaker virtual camera", toJSON() { return { deviceId: this.deviceId, groupId: this.groupId, kind: this.kind, label: this.label }; } },
	];
	devices.getUserMedia = async constraints => {
		if (!constraints?.video) return original(constraints);
		await ready();
		const video = canvas.captureStream(15);
		for (const output of outputs) if (output.getTracks().every(track => track.readyState === "ended")) outputs.delete(output);
		outputs.add(video);
		const result = constraints.audio ? await original({ ...constraints, video: false }) : new MediaStream();
		for (const track of video.getVideoTracks()) {
			const settings = track.getSettings.bind(track);
			track.getSettings = () => ({ ...settings(), deviceId: "notetaker-camera", groupId: "notetaker-camera" });
			const capabilities = track.getCapabilities.bind(track);
			track.getCapabilities = () => ({ ...capabilities(), deviceId: "notetaker-camera", groupId: "notetaker-camera" });
			result.addTrack(track);
		}
		return result;
	};
	globalThis.__notetakerCamera = {
		setAvatar: async enabled => {
			if (typeof enabled !== "boolean") throw new Error("Invalid avatar state");
			const current = ++avatarGeneration;
			if (enabled) await ready();
			if (current !== avatarGeneration) return false;
			if (enabled && !customRig && configuration.avatarLayers) {
				await globalThis.__notetakerCamera.setAvatarLayers(configuration.avatarLayers);
			}
			if (current !== avatarGeneration) return false;
			avatar = enabled;
			if (!enabled) clearSpeechSource();
			drawFrame?.();
			return true;
		},
		setAvatarLayers: async layers => {
			await ready();
			const backgroundImg = layers?.backgroundSource ? await load({ source: layers.backgroundSource, video: false }) : null;
			const animalImg = layers?.animalSource ? await load({ source: layers.animalSource, video: false }) : null;
			const visemePlates = {};
			if (layers?.visemeSources) {
				for (const [code, src] of Object.entries(layers.visemeSources)) {
					visemePlates[code] = await load({ source: src, video: false });
				}
			}
			const gesturePlates = {};
			if (layers?.gestureSources) {
				for (const [gId, src] of Object.entries(layers.gestureSources)) {
					gesturePlates[gId] = await load({ source: src, video: false });
				}
			}
			customRig = { backgroundImg, animalImg, visemePlates, gesturePlates, mouthAnchor: layers?.mouthAnchor || { cx: .5, cy: .56, rx: .082, ry: .046 } };
			drawFrame?.();
			return true;
		},
		setSpeechSource: source => {
			if (!avatar) return;
			clearSpeechSource(); speechSource = source;
			analyser = source.context.createAnalyser(); analyser.fftSize = 512;
			speechSamples = new Float32Array(analyser.fftSize);
			freqBins = new Uint8Array(analyser.frequencyBinCount);
			source.connect(analyser);
		},
		clearSpeechSource,
		avatarState: () => ({ enabled: avatar, mouth }),
		avatarDetails: () => ({ enabled: avatar, mouth, viseme, visemeId, headFrame, f1Hz, f2Hz, zcr, viCodes: VISEME_CODES }),
		triggerGesture: (gestureId, durationMs = 2050) => { activeGesture = gestureId || null; gestureStartedAt = performance.now(); gestureDurationMs = durationMs || 2050; gestureExpiresAt = activeGesture ? gestureStartedAt + gestureDurationMs : 0; drawFrame?.(); return activeGesture; },
		setRecordingStatus: status => { recordingStatus = status === "recording" || status === "paused" ? status : null; drawFrame?.(); },
		status: () => ({ source: stream?.getTracks().map(track => ({ state: track.readyState, settings: track.getSettings() })), outputs: [...outputs].map(output => output.getTracks().map(track => ({ state: track.readyState, settings: track.getSettings() }))) }),
		ready: async () => { await ready(); return true; },
		prepare: async configuration => {
			const current = ++generation;
			release(pending); pending = undefined; await ready();
			const loaded = await load(configuration);
			if (current !== generation) { release(loaded); return false; }
			pending = loaded; return true;
		},
		start: async () => {
			if (!pending) throw new Error("No camera media prepared");
			release(overlay); overlay = pending; pending = undefined;
			if (overlay.tagName === "VIDEO") await overlay.play();
			drawFrame();
		},
		restore: () => { generation++; release(pending); release(overlay); pending = overlay = undefined; drawFrame?.(); },
	};
	addEventListener("pagehide", () => {
		generation++;
		avatarGeneration++;
		clearInterval(timer);
		clearSpeechSource();
		for (const track of stream?.getTracks() ?? []) track.stop();
		for (const output of outputs) for (const track of output.getTracks()) track.stop();
		release(media); release(pending); release(overlay);
	}, { once: true });
}
