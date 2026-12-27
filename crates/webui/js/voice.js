// Browser-side voice capture (MediaRecorder) and Web Speech API dictation.
// Static ES module loaded via wasm-bindgen, matching js/push.js.

let activeRecorder = null;
let activeStream = null;
let recordedChunks = [];
let activeMimeType = "audio/webm";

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

export function voiceCapabilitiesJson() {
  const hasMediaRecorder =
    typeof navigator !== "undefined" &&
    !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia) &&
    typeof MediaRecorder !== "undefined";
  const hasSpeechRecognition =
    typeof window !== "undefined" &&
    !!(window.SpeechRecognition || window.webkitSpeechRecognition);
  return JSON.stringify({
    has_media_recorder: hasMediaRecorder,
    has_speech_recognition: hasSpeechRecognition,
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
