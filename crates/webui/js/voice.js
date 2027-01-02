// Browser-side voice capture (MediaRecorder), hands-free Web Audio VAD,
// audio playback with instant barge-in interrupt, Web Speech API fallback,
// and AbortController-backed POST SSE streaming for Speech Mode.
// Static ES module loaded via wasm-bindgen, matching js/push.js.

let activeRecorder = null;
let activeStream = null;
let recordedChunks = [];
let activeMimeType = "audio/webm";

// Hands-free Speech Mode state
let vadStream = null;
let vadAudioCtx = null;
let vadAbortFn = null;
let vadFinishNowFn = null;
let currentAudio = null;
let currentAudioResolve = null;
let currentAudioUrl = null;
let activeSseAbort = null;

function pickSupportedMimeType() {
  if (typeof MediaRecorder === "undefined") {
    return "";
  }
  const candidates = [
    "audio/webm;codecs=opus",
    "audio/webm",
    "audio/mp4",
    "audio/ogg;codecs=opus",
  ];
  for (const mime of candidates) {
    if (
      typeof MediaRecorder.isTypeSupported === "function" &&
      MediaRecorder.isTypeSupported(mime)
    ) {
      return mime;
    }
  }
  return "";
}

function stopActiveTracks() {
  if (activeStream) {
    for (const track of activeStream.getTracks()) {
      try {
        track.stop();
      } catch (_e) {
        /* best effort */
      }
    }
    activeStream = null;
  }
}

function blobToBase64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onloadend = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(new Error("Could not read recorded audio"));
    reader.readAsDataURL(blob);
  });
}

function base64ToBlob(b64, mime) {
  const binary = atob(b64);
  const len = binary.length;
  const bytes = new Uint8Array(len);
  for (let i = 0; i < len; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mime || "audio/wav" });
}

export function voiceCapabilitiesJson() {
  const hasMediaRecorder =
    typeof navigator !== "undefined" &&
    !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia) &&
    typeof MediaRecorder !== "undefined";
  const hasSpeechRecognition =
    typeof window !== "undefined" &&
    !!(window.SpeechRecognition || window.webkitSpeechRecognition);
  const hasSpeechSynthesis =
    typeof window !== "undefined" && typeof window.speechSynthesis !== "undefined";
  return JSON.stringify({
    has_media_recorder: hasMediaRecorder,
    has_speech_recognition: hasSpeechRecognition,
    has_speech_synthesis: hasSpeechSynthesis,
  });
}

export async function startAudioRecording() {
  if (
    typeof navigator === "undefined" ||
    !navigator.mediaDevices ||
    !navigator.mediaDevices.getUserMedia ||
    typeof MediaRecorder === "undefined"
  ) {
    throw new Error("Microphone recording is not supported in this browser.");
  }
  if (activeRecorder && activeRecorder.state === "recording") {
    return;
  }
  stopActiveTracks();
  recordedChunks = [];
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  activeStream = stream;
  const preferred = pickSupportedMimeType();
  const recorder = preferred
    ? new MediaRecorder(stream, { mimeType: preferred })
    : new MediaRecorder(stream);
  activeMimeType = recorder.mimeType || preferred || "audio/webm";
  recorder.ondataavailable = (event) => {
    if (event.data && event.data.size > 0) {
      recordedChunks.push(event.data);
    }
  };
  activeRecorder = recorder;
  recorder.start();
}

export function stopAudioRecordingJson() {
  return new Promise((resolve, reject) => {
    const recorder = activeRecorder;
    if (!recorder || recorder.state === "inactive") {
      stopActiveTracks();
      activeRecorder = null;
      reject(new Error("No active recording."));
      return;
    }
    const mime = activeMimeType || recorder.mimeType || "audio/webm";
    recorder.onstop = async () => {
      try {
        const blob = new Blob(recordedChunks, { type: mime });
        recordedChunks = [];
        activeRecorder = null;
        stopActiveTracks();
        if (blob.size === 0) {
          reject(new Error("Recording was empty — try speaking a bit longer."));
          return;
        }
        const audioBase64 = await blobToBase64(blob);
        resolve(
          JSON.stringify({
            audio_base64: audioBase64,
            mime_type: mime,
          })
        );
      } catch (err) {
        stopActiveTracks();
        activeRecorder = null;
        reject(err);
      }
    };
    recorder.onerror = (event) => {
      stopActiveTracks();
      activeRecorder = null;
      reject(
        new Error(
          (event && event.error && event.error.message) || "Audio recording failed."
        )
      );
    };
    recorder.stop();
  });
}

export function cancelAudioRecording() {
  if (activeRecorder && activeRecorder.state !== "inactive") {
    try {
      activeRecorder.onstop = null;
      activeRecorder.stop();
    } catch (_e) {
      /* best effort */
    }
  }
  activeRecorder = null;
  recordedChunks = [];
  stopActiveTracks();
}

export function dictateOnceJson() {
  return new Promise((resolve, reject) => {
    const Ctor =
      typeof window !== "undefined" &&
      (window.SpeechRecognition || window.webkitSpeechRecognition);
    if (!Ctor) {
      reject(new Error("Browser dictation is not supported here — try the mic recorder."));
      return;
    }
    const rec = new Ctor();
    rec.continuous = false;
    rec.interimResults = false;
    rec.maxAlternatives = 1;
    let settled = false;
    rec.onresult = (event) => {
      settled = true;
      let transcript = "";
      for (let i = 0; i < event.results.length; i++) {
        const item = event.results[i];
        if (item && item[0] && item[0].transcript) {
          transcript += (transcript ? " " : "") + item[0].transcript.trim();
        }
      }
      resolve(JSON.stringify({ text: transcript.trim() }));
    };
    rec.onerror = (event) => {
      if (!settled) {
        settled = true;
        reject(new Error("Dictation error: " + (event && event.error ? event.error : "unknown")));
      }
    };
    rec.onend = () => {
      if (!settled) {
        settled = true;
        resolve(JSON.stringify({ text: "" }));
      }
    };
    try {
      rec.start();
    } catch (err) {
      reject(err);
    }
  });
}

// ── Speech Mode: Web Audio Auto-VAD ─────────────────────────────────────────

export function unlockSpeechAudio() {
  try {
    const Ctx = window.AudioContext || window.webkitAudioContext;
    if (Ctx && !vadAudioCtx) {
      vadAudioCtx = new Ctx();
    }
    if (vadAudioCtx && vadAudioCtx.state === "suspended") {
      vadAudioCtx.resume().catch(() => {});
    }
  } catch (_e) {
    /* best effort */
  }
}

async function ensureHandsFreeStream() {
  if (vadStream) {
    const live = vadStream.getAudioTracks().some((t) => t.readyState === "live");
    if (live) {
      return vadStream;
    }
  }
  if (
    typeof navigator === "undefined" ||
    !navigator.mediaDevices ||
    !navigator.mediaDevices.getUserMedia ||
    typeof MediaRecorder === "undefined"
  ) {
    throw new Error("Microphone recording is not supported in this browser.");
  }
  vadStream = await navigator.mediaDevices.getUserMedia({
    audio: {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
    },
  });
  return vadStream;
}

export function abortVadCapture() {
  if (vadAbortFn) {
    const fn = vadAbortFn;
    vadAbortFn = null;
    vadFinishNowFn = null;
    fn();
  }
}

export function finishVadCaptureNow() {
  if (vadFinishNowFn) {
    const fn = vadFinishNowFn;
    vadFinishNowFn = null;
    fn();
  }
}

export function releaseHandsFreeMic() {
  abortVadCapture();
  if (vadStream) {
    for (const track of vadStream.getTracks()) {
      try {
        track.stop();
      } catch (_e) {
        /* best effort */
      }
    }
    vadStream = null;
  }
  if (vadAudioCtx) {
    try {
      vadAudioCtx.close();
    } catch (_e) {
      /* best effort */
    }
    vadAudioCtx = null;
  }
}

export async function captureVadUtteranceJson(silenceMs, maxMs, onLevel) {
  abortVadCapture();
  const stream = await ensureHandsFreeStream();
  const Ctx = window.AudioContext || window.webkitAudioContext;
  if (!vadAudioCtx && Ctx) {
    vadAudioCtx = new Ctx();
  }
  if (vadAudioCtx && vadAudioCtx.state === "suspended") {
    await vadAudioCtx.resume().catch(() => {});
  }

  return new Promise((resolve, reject) => {
    const preferred = pickSupportedMimeType();
    const recorder = preferred
      ? new MediaRecorder(stream, { mimeType: preferred })
      : new MediaRecorder(stream);
    const mime = recorder.mimeType || preferred || "audio/webm";
    const chunks = [];
    let settled = false;
    let heardSpeech = false;
    let speechStartAt = 0;
    let lastVoiceAt = 0;
    const startedAt = Date.now();

    let source = null;
    let analyser = null;
    let timeData = null;
    if (vadAudioCtx) {
      try {
        source = vadAudioCtx.createMediaStreamSource(stream);
        analyser = vadAudioCtx.createAnalyser();
        analyser.fftSize = 512;
        source.connect(analyser);
        timeData = new Uint8Array(analyser.fftSize);
      } catch (_e) {
        analyser = null;
      }
    }

    let timer = null;
    const cleanup = () => {
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
      if (source) {
        try {
          source.disconnect();
        } catch (_e) {
          /* best effort */
        }
        source = null;
      }
      if (typeof onLevel === "function") {
        try {
          onLevel(0.0);
        } catch (_e) {
          /* ignore */
        }
      }
      vadAbortFn = null;
      vadFinishNowFn = null;
    };

    const finish = (cancelled) => {
      if (settled) return;
      settled = true;
      cleanup();
      if (cancelled) {
        recorder.onstop = null;
        if (recorder.state !== "inactive") {
          try {
            recorder.stop();
          } catch (_e) {
            /* ignore */
          }
        }
        resolve(JSON.stringify({ cancelled: true }));
        return;
      }
      if (recorder.state !== "inactive") {
        try {
          recorder.stop();
        } catch (err) {
          reject(err);
        }
      } else {
        resolve(JSON.stringify({ empty: true }));
      }
    };

    vadAbortFn = () => finish(true);
    vadFinishNowFn = () => {
      heardSpeech = true;
      finish(false);
    };

    recorder.ondataavailable = (ev) => {
      if (ev.data && ev.data.size > 0) {
        chunks.push(ev.data);
      }
    };

    recorder.onstop = async () => {
      try {
        const blob = new Blob(chunks, { type: mime });
        if (!heardSpeech || blob.size < 256) {
          resolve(JSON.stringify({ empty: true }));
          return;
        }
        const audioBase64 = await blobToBase64(blob);
        resolve(
          JSON.stringify({
            audio_base64: audioBase64,
            mime_type: mime,
            cancelled: false,
            empty: false,
          })
        );
      } catch (err) {
        reject(err);
      }
    };

    recorder.onerror = (ev) => {
      if (!settled) {
        settled = true;
        cleanup();
        reject(new Error((ev && ev.error && ev.error.message) || "VAD recording failed."));
      }
    };

    recorder.start(200);

    const speechThreshold = 0.028;
    const minSpeechMs = 280;
    const maxWaitNoSpeechMs = Math.max(maxMs || 25000, 15000);
    const silenceLimit = silenceMs || 1200;

    timer = setInterval(() => {
      if (settled) return;
      const now = Date.now();
      let rms = 0;
      if (analyser && timeData) {
        analyser.getByteTimeDomainData(timeData);
        let sum = 0;
        for (let i = 0; i < timeData.length; i++) {
          const v = (timeData[i] - 128) / 128;
          sum += v * v;
        }
        rms = Math.sqrt(sum / timeData.length);
      }
      if (typeof onLevel === "function") {
        try {
          onLevel(Math.min(1.0, rms * 8.0));
        } catch (_e) {
          /* ignore */
        }
      }
      if (rms >= speechThreshold) {
        if (!heardSpeech) {
          heardSpeech = true;
          speechStartAt = now;
        }
        lastVoiceAt = now;
      }
      if (heardSpeech && now - speechStartAt >= minSpeechMs && now - lastVoiceAt >= silenceLimit) {
        finish(false);
        return;
      }
      if (heardSpeech && now - speechStartAt >= (maxMs || 30000)) {
        finish(false);
        return;
      }
      if (!heardSpeech && now - startedAt >= maxWaitNoSpeechMs) {
        finish(false);
      }
    }, 60);
  });
}

// ── Speech Mode: Audio Playback & Barge-In ──────────────────────────────────

function releaseCurrentAudioUrl() {
  if (currentAudioUrl) {
    try {
      URL.revokeObjectURL(currentAudioUrl);
    } catch (_e) {
      /* ignore */
    }
    currentAudioUrl = null;
  }
}

export function stopVoicePlayback() {
  if (currentAudio) {
    try {
      currentAudio.onended = null;
      currentAudio.onerror = null;
      currentAudio.pause();
      currentAudio.src = "";
    } catch (_e) {
      /* best effort */
    }
    currentAudio = null;
  }
  releaseCurrentAudioUrl();
  if (currentAudioResolve) {
    const res = currentAudioResolve;
    currentAudioResolve = null;
    res("interrupted");
  }
  if (typeof window !== "undefined" && window.speechSynthesis) {
    try {
      window.speechSynthesis.cancel();
    } catch (_e) {
      /* ignore */
    }
  }
}

export function playAudioBase64(b64, mime) {
  stopVoicePlayback();
  return new Promise((resolve, reject) => {
    try {
      const blob = base64ToBlob(b64, mime);
      const url = URL.createObjectURL(blob);
      currentAudioUrl = url;
      const audio = new Audio(url);
      audio.playsInline = true;
      currentAudio = audio;
      currentAudioResolve = resolve;
      audio.onended = () => {
        currentAudio = null;
        currentAudioResolve = null;
        releaseCurrentAudioUrl();
        resolve("ended");
      };
      audio.onerror = () => {
        currentAudio = null;
        currentAudioResolve = null;
        releaseCurrentAudioUrl();
        reject(new Error("Audio playback failed."));
      };
      const playPromise = audio.play();
      if (playPromise && typeof playPromise.catch === "function") {
        playPromise.catch((err) => {
          currentAudio = null;
          currentAudioResolve = null;
          releaseCurrentAudioUrl();
          reject(err);
        });
      }
    } catch (err) {
      releaseCurrentAudioUrl();
      reject(err);
    }
  });
}

export function speakBrowserTts(text) {
  stopVoicePlayback();
  return new Promise((resolve) => {
    if (typeof window === "undefined" || !window.speechSynthesis || !text.trim()) {
      resolve("unsupported");
      return;
    }
    const utter = new SpeechSynthesisUtterance(text);
    currentAudioResolve = resolve;
    utter.onend = () => {
      currentAudioResolve = null;
      resolve("ended");
    };
    utter.onerror = () => {
      currentAudioResolve = null;
      resolve("error");
    };
    try {
      window.speechSynthesis.speak(utter);
    } catch (_e) {
      currentAudioResolve = null;
      resolve("error");
    }
  });
}

// ── Speech Mode: POST SSE Stream with AbortController ───────────────────────

export function abortVoiceStream() {
  if (activeSseAbort) {
    try {
      activeSseAbort.abort();
    } catch (_e) {
      /* ignore */
    }
    activeSseAbort = null;
  }
}

export async function postSseStream(url, bodyJson, csrfHeader, csrfToken, onEvent) {
  abortVoiceStream();
  const controller = new AbortController();
  activeSseAbort = controller;
  const headers = { "content-type": "application/json", accept: "text/event-stream" };
  if (csrfHeader && csrfToken) {
    headers[csrfHeader] = csrfToken;
  }
  const resp = await fetch(url, {
    method: "POST",
    headers,
    body: bodyJson,
    credentials: "same-origin",
    signal: controller.signal,
  });
  if (!resp.ok) {
    let detail = "HTTP " + resp.status;
    try {
      const errJson = await resp.json();
      if (errJson && errJson.error) detail = String(errJson.error);
    } catch (_e) {
      /* ignore */
    }
    throw new Error(detail);
  }
  if (!resp.body) {
    throw new Error("Streaming response body unavailable.");
  }
  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let buf = "";
  let eventName = "message";
  let dataLines = [];

  const flushEvent = () => {
    if (dataLines.length === 0) return;
    const payload = dataLines.join("\n");
    dataLines = [];
    const name = eventName || "message";
    eventName = "message";
    if (typeof onEvent === "function") {
      onEvent(name, payload);
    }
  };

  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl).replace(/\r$/, "");
        buf = buf.slice(nl + 1);
        if (line === "") {
          flushEvent();
        } else if (line.startsWith(":")) {
          continue;
        } else if (line.startsWith("event:")) {
          eventName = line.slice(6).trim();
        } else if (line.startsWith("data:")) {
          const rest = line.slice(5);
          dataLines.push(rest.startsWith(" ") ? rest.slice(1) : rest);
        }
      }
    }
    flushEvent();
  } finally {
    if (activeSseAbort === controller) {
      activeSseAbort = null;
    }
  }
}
