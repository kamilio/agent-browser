// Test stimulus for independent Chromium participants; never installed in the native receiver.
export function installZoomAcceptanceSource() {
  const context = new AudioContext({ sampleRate: 48000 });
  const destination = context.createMediaStreamDestination();
  // Keep emitting silence between tones, as a real microphone does.
  const silence = context.createOscillator(),
    gain = context.createGain();
  gain.gain.value = 0;
  silence.connect(gain).connect(destination);
  silence.start();
  const canvas = document.createElement("canvas");
  canvas.width = 640;
  canvas.height = 360;
  const paint = canvas.getContext("2d");
  let frame = 0;
  const draw = () => {
    for (let y = 0; y < 6; y++)
      for (let x = 0; x < 10; x++) {
        paint.fillStyle = `hsl(${((globalThis.__zoomAcceptance?.fullFrame ? frame : 0) + x * 31 + y * 47) % 360} 80% 55%)`;
        paint.fillRect(x * 64, y * 60, 64, 60);
      }
    paint.fillStyle = "white";
    paint.fillRect((frame * 7) % 608, 170, 32, 40);
    frame++;
  };
  draw();
  const video = canvas.captureStream(30);
  const timer = setInterval(draw, 1000 / 30);
  let audioRequests = 0,
    videoRequests = 0;
  navigator.mediaDevices.getUserMedia = async (constraints) => {
    if (constraints.audio) audioRequests++;
    if (constraints.video) videoRequests++;
    await context.resume();
    const stream = new MediaStream();
    if (constraints.audio)
      for (const track of destination.stream.clone().getAudioTracks()) {
        const settings = track.getSettings.bind(track);
        track.getSettings = () => ({
          ...settings(),
          deviceId: "notetaker-microphone",
          groupId: "notetaker-microphone",
          echoCancellation: false,
          noiseSuppression: false,
          autoGainControl: false,
        });
        stream.addTrack(track);
      }
    if (constraints.video) for (const track of video.clone().getVideoTracks()) stream.addTrack(track);
    return stream;
  };
  globalThis.__zoomAcceptance = {
    fullFrame: true,
    async play(encoded) {
      await context.resume();
      const bytes = Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0));
      const pcm = new DataView(bytes.buffer);
      const buffer = context.createBuffer(1, bytes.length / 2, 24000);
      const samples = buffer.getChannelData(0);
      for (let i = 0; i < samples.length; i++) samples[i] = pcm.getInt16(i * 2, true) / 32768;
      const source = context.createBufferSource();
      source.buffer = buffer;
      source.connect(destination);
      const ended = new Promise((resolve) => (source.onended = resolve));
      const audioStart = context.currentTime,
        wallStart = performance.now();
      source.start(audioStart + 0.05);
      await ended;
      source.disconnect();
      return {
        samples: samples.length,
        sampleRate: buffer.sampleRate,
        state: context.state,
        wallSeconds: (performance.now() - wallStart) / 1000,
        audioSeconds: context.currentTime - audioStart,
      };
    },
    async configureAudio() {
      const visible = (e) => e.getBoundingClientRect().width > 0 && e.getBoundingClientRect().height > 0;
      const name = (e) => e.getAttribute("aria-label") || e.textContent.trim();
      const button = (pattern) =>
        [...document.querySelectorAll('button,[role="button"]')].find(
          (e) => visible(e) && pattern.test(name(e)),
        );
      const profile = () =>
        [...document.querySelectorAll('[role="radio"]')].find(
          (e) => visible(e) && name(e) === "Browser built-in noise suppression",
        );
      const wait = async (check) => {
        const until = Date.now() + 5000;
        while (!check()) {
          if (Date.now() >= until) throw Error("Audio profile unavailable");
          await new Promise((resolve) => setTimeout(resolve, 50));
        }
      };
      try {
        if (!profile()) {
          if (!button(/^Audio Settings$/)) button(/^More audio controls$/)?.click();
          await wait(() => button(/^Audio Settings$/));
          button(/^Audio Settings$/).click();
          await wait(profile);
        }
        if (profile().getAttribute("aria-checked") !== "true") profile().click();
        await wait(() => profile()?.getAttribute("aria-checked") === "true");
        return true;
      } finally {
        (document.querySelector("button.settings-dialog__close") ?? button(/^Close$/i))?.click();
      }
    },
    snapshot: () => ({ frames: frame, audioState: context.state, audioRequests, videoRequests }),
    close() {
      silence.stop();
      clearInterval(timer);
      video.getTracks().forEach((track) => track.stop());
      return context.close();
    },
  };
}
