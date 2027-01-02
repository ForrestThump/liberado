//! Async Speech Mode turn loop: VAD/tap capture -> STT -> streaming LLM -> sentence-chunked TTS.

use dioxus::prelude::*;

use super::state::{BrainMode, TurnTaking, VoicePhase};
#[cfg(target_arch = "wasm32")]
use super::state::{ThinkStripper, VoiceTurnEvent, build_turn_request, parse_turn_event};
#[cfg(target_arch = "wasm32")]
use crate::signal_alive::{set_if_alive, with_mut_if_alive};
use crate::voice::{self, speech};

#[derive(Clone, Copy)]
pub(super) struct VoiceLoopSignals {
    pub phase: Signal<VoicePhase>,
    pub turn_taking: Signal<TurnTaking>,
    pub brain_mode: Signal<BrainMode>,
    pub selected_voice: Signal<String>,
    pub mic_level: Signal<f64>,
    pub last_user_text: Signal<String>,
    pub assistant_text: Signal<String>,
    pub active_tool: Signal<Option<String>>,
    pub provider_note: Signal<String>,
    pub error_note: Signal<Option<String>>,
    pub generation: Signal<u64>,
    pub session: Signal<Option<String>>,
    pub active_conv_id: Signal<Option<String>>,
    pub incognito: Signal<bool>,
    pub active_profile: Signal<Option<String>>,
    pub pending_model: Signal<Option<String>>,
}

/// Stop all browser mic/stream/playback handles without touching Dioxus signals (safe in `use_drop`).
pub(super) fn teardown_browser_audio() {
    speech::abort_vad_capture();
    voice::cancel_recording();
    speech::abort_voice_stream();
    speech::stop_playback();
    speech::release_hands_free_mic();
}

/// Immediately cancel active capture, SSE stream, and TTS playback (barge-in or close).
/// Uses `.peek()` for every signal read so calling this inside hooks/effects never subscribes them.
pub(super) fn cancel_all(mut sigs: VoiceLoopSignals, api_base: &str) -> u64 {
    let next_gen = sigs.generation.peek().wrapping_add(1);
    sigs.generation.set(next_gen);
    speech::abort_vad_capture();
    voice::cancel_recording();
    speech::abort_voice_stream();
    speech::stop_playback();
    sigs.mic_level.set(0.0);
    sigs.active_tool.set(None);
    if matches!(*sigs.brain_mode.peek(), BrainMode::Agent)
        && let Some(id) = sigs.session.peek().clone()
    {
        let cancel_url = format!("{api_base}/api/conversations/{id}/cancel");
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            let _ = crate::http::post_empty(&cancel_url).await;
        });
        #[cfg(not(target_arch = "wasm32"))]
        let _ = cancel_url;
    }
    next_gen
}

pub(super) fn start_hands_free_loop(api_base: String, sigs: VoiceLoopSignals, expected_gen: u64) {
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        run_hands_free_loop(api_base, sigs, expected_gen).await;
    });
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (api_base, sigs, expected_gen);
}

#[cfg(target_arch = "wasm32")]
pub(super) fn process_recorded_turn(
    api_base: String,
    audio: voice::RecordedAudio,
    sigs: VoiceLoopSignals,
    expected_gen: u64,
) {
    wasm_bindgen_futures::spawn_local(async move {
        let _ = run_single_turn(&api_base, audio, sigs, expected_gen).await;
        if is_alive(sigs, expected_gen)
            && sigs
                .phase
                .try_peek()
                .map(|p| *p != VoicePhase::Error)
                .unwrap_or(false)
        {
            let _ = set_if_alive(&mut { sigs.phase }, VoicePhase::Idle);
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn is_alive(sigs: VoiceLoopSignals, expected_gen: u64) -> bool {
    sigs.generation
        .try_peek()
        .map(|g| *g == expected_gen)
        .unwrap_or(false)
}

#[cfg(target_arch = "wasm32")]
async fn run_hands_free_loop(api_base: String, mut sigs: VoiceLoopSignals, expected_gen: u64) {
    loop {
        if !is_alive(sigs, expected_gen)
            || sigs
                .turn_taking
                .try_peek()
                .map(|t| *t != TurnTaking::HandsFree)
                .unwrap_or(true)
        {
            return;
        }
        let _ = set_if_alive(&mut sigs.error_note, None);
        let _ = set_if_alive(&mut sigs.phase, VoicePhase::Listening);
        let mut level_sig = sigs.mic_level;
        let capture = speech::capture_vad_utterance(1200, 30000, move |lvl| {
            let _ = set_if_alive(&mut level_sig, lvl);
        })
        .await;
        let _ = set_if_alive(&mut sigs.mic_level, 0.0);
        if !is_alive(sigs, expected_gen) {
            return;
        }
        match capture {
            Ok(speech::VadCapture::Cancelled) => return,
            Ok(speech::VadCapture::Empty) => continue,
            Ok(speech::VadCapture::Audio(audio)) => {
                if !run_single_turn(&api_base, audio, sigs, expected_gen).await {
                    return;
                }
            }
            Err(err) => {
                let _ = set_if_alive(&mut sigs.error_note, Some(err));
                let _ = set_if_alive(&mut sigs.phase, VoicePhase::Error);
                return;
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
async fn run_single_turn(
    api_base: &str,
    audio: voice::RecordedAudio,
    mut sigs: VoiceLoopSignals,
    expected_gen: u64,
) -> bool {
    let _ = set_if_alive(&mut sigs.phase, VoicePhase::Transcribing);
    let _ = set_if_alive(&mut sigs.active_tool, None);
    let stt = match speech::transcribe_audio_detail(api_base, &audio).await {
        Ok(r) => r,
        Err(err) => {
            if is_alive(sigs, expected_gen) {
                let _ = set_if_alive(&mut sigs.error_note, Some(err));
                let _ = set_if_alive(&mut sigs.phase, VoicePhase::Error);
            }
            return false;
        }
    };
    if !is_alive(sigs, expected_gen) {
        return false;
    }
    let spoken = stt.text.trim().to_string();
    if spoken.is_empty() {
        return true;
    }
    let _ = set_if_alive(&mut sigs.last_user_text, spoken.clone());
    let _ = set_if_alive(&mut sigs.assistant_text, String::new());
    let _ = set_if_alive(&mut sigs.phase, VoicePhase::Thinking);
    let stt_label = if stt.provider.is_empty() {
        stt.model.clone()
    } else {
        stt.provider.clone()
    };
    let _ = set_if_alive(&mut sigs.provider_note, format!("STT: {stt_label}"));

    stream_and_speak(api_base, &spoken, &stt_label, sigs, expected_gen).await
}

#[cfg(target_arch = "wasm32")]
async fn stream_and_speak(
    api_base: &str,
    spoken: &str,
    stt_label: &str,
    mut sigs: VoiceLoopSignals,
    expected_gen: u64,
) -> bool {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    let (Ok(brain_mode), Ok(session_val), Ok(incognito), Ok(profile_val), Ok(model_val)) = (
        sigs.brain_mode.try_peek().map(|v| *v),
        sigs.session.try_peek().map(|v| v.clone()),
        sigs.incognito.try_peek().map(|v| *v),
        sigs.active_profile.try_peek().map(|v| v.clone()),
        sigs.pending_model.try_peek().map(|v| v.clone()),
    ) else {
        return false;
    };
    let (url, body_json) = build_turn_request(
        api_base,
        brain_mode,
        spoken,
        session_val.as_deref(),
        incognito,
        profile_val.as_deref(),
        model_val.as_deref(),
    );

    let queue: Rc<RefCell<VecDeque<String>>> = Rc::new(RefCell::new(VecDeque::new()));
    let stream_done: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let chunker = Rc::new(RefCell::new(voice::chunker::SentenceChunker::new()));
    let think_stripper = Rc::new(RefCell::new(ThinkStripper::default()));
    let failed_msg: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let llm_label: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

    // Spawn speaker task to synthesize & play chunks as soon as sentences complete.
    let speak_queue = Rc::clone(&queue);
    let speak_done = Rc::clone(&stream_done);
    let speak_base = api_base.to_string();
    let speak_stt = stt_label.to_string();
    let speak_llm = Rc::clone(&llm_label);
    let speaker_finished = Rc::new(RefCell::new(false));
    let speaker_finished_flag = Rc::clone(&speaker_finished);
    wasm_bindgen_futures::spawn_local(async move {
        drain_tts_queue(
            &speak_base,
            &speak_stt,
            speak_llm,
            speak_queue,
            speak_done,
            sigs,
            expected_gen,
        )
        .await;
        *speaker_finished_flag.borrow_mut() = true;
    });

    let q_cb = Rc::clone(&queue);
    let c_cb = Rc::clone(&chunker);
    let t_cb = Rc::clone(&think_stripper);
    let f_cb = Rc::clone(&failed_msg);
    let l_cb = Rc::clone(&llm_label);
    let mut s_session = sigs.session;
    let mut s_active = sigs.active_conv_id;
    let mut s_text = sigs.assistant_text;
    let mut s_tool = sigs.active_tool;

    let stream_res = speech::post_sse_stream(&url, &body_json, move |ev, data| {
        if !is_alive(sigs, expected_gen) {
            return;
        }
        match parse_turn_event(&ev, &data) {
            VoiceTurnEvent::Session(id) => {
                let _ = set_if_alive(&mut s_session, Some(id.clone()));
                if !incognito {
                    let _ = set_if_alive(&mut s_active, Some(id));
                }
            }
            VoiceTurnEvent::Meta { provider, .. } => {
                *l_cb.borrow_mut() = provider;
            }
            VoiceTurnEvent::Token(delta) => {
                let visible = t_cb.borrow_mut().push(&delta);
                if !visible.is_empty() {
                    let _ = with_mut_if_alive(&mut s_text, |cur| cur.push_str(&visible));
                    for sentence in c_cb.borrow_mut().push(&visible) {
                        q_cb.borrow_mut().push_back(sentence);
                    }
                }
            }
            VoiceTurnEvent::ToolStarted(name) => {
                let _ = set_if_alive(&mut s_tool, Some(name));
            }
            VoiceTurnEvent::ToolFinished(_) => {
                let _ = set_if_alive(&mut s_tool, None);
            }
            VoiceTurnEvent::Failed(msg) => {
                *f_cb.borrow_mut() = Some(msg);
            }
            VoiceTurnEvent::Finished | VoiceTurnEvent::Ignore => {}
        }
    })
    .await;

    let leftover = think_stripper.borrow_mut().finish();
    if !leftover.is_empty() {
        let _ = with_mut_if_alive(&mut sigs.assistant_text, |cur| cur.push_str(&leftover));
        for sentence in chunker.borrow_mut().push(&leftover) {
            queue.borrow_mut().push_back(sentence);
        }
    }
    if let Some(tail) = chunker.borrow_mut().flush() {
        queue.borrow_mut().push_back(tail);
    }
    *stream_done.borrow_mut() = true;

    if !is_alive(sigs, expected_gen) {
        return false;
    }
    if let Err(err) = stream_res {
        let _ = set_if_alive(&mut sigs.error_note, Some(err));
        let _ = set_if_alive(&mut sigs.phase, VoicePhase::Error);
        return false;
    }
    if let Some(err) = failed_msg.borrow().clone() {
        let _ = set_if_alive(&mut sigs.error_note, Some(err));
        let _ = set_if_alive(&mut sigs.phase, VoicePhase::Error);
        return false;
    }
    while !*speaker_finished.borrow() {
        if !is_alive(sigs, expected_gen) {
            return false;
        }
        sleep_ms(60).await;
    }
    is_alive(sigs, expected_gen)
}

#[cfg(target_arch = "wasm32")]
async fn drain_tts_queue(
    api_base: &str,
    stt_label: &str,
    llm_label: std::rc::Rc<std::cell::RefCell<String>>,
    queue: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<String>>>,
    stream_done: std::rc::Rc<std::cell::RefCell<bool>>,
    mut sigs: VoiceLoopSignals,
    expected_gen: u64,
) {
    loop {
        if !is_alive(sigs, expected_gen) {
            return;
        }
        let next = queue.borrow_mut().pop_front();
        let Some(sentence) = next else {
            if *stream_done.borrow() {
                return;
            }
            sleep_ms(50).await;
            continue;
        };
        let Ok(voice_id) = sigs.selected_voice.try_peek().map(|v| v.clone()) else {
            return;
        };
        let voice_opt = if voice_id.trim().is_empty() {
            None
        } else {
            Some(voice_id.as_str())
        };
        let _ = set_if_alive(&mut sigs.phase, VoicePhase::Speaking);
        match speech::synthesize_speech(api_base, &sentence, voice_opt).await {
            Ok(audio) => {
                if !is_alive(sigs, expected_gen) {
                    return;
                }
                let tts_tag = if audio.provider.is_empty() {
                    audio.model.clone()
                } else {
                    audio.provider.clone()
                };
                let llm_tag = llm_label.borrow().clone();
                let summary = if llm_tag.is_empty() {
                    format!("STT: {stt_label} · TTS: {tts_tag}")
                } else {
                    format!("STT: {stt_label} · LLM: {llm_tag} · TTS: {tts_tag}")
                };
                let _ = set_if_alive(&mut sigs.provider_note, summary);
                if speech::play_audio(&audio).await.ok().as_deref() == Some("interrupted") {
                    return;
                }
            }
            Err(_) => {
                if !is_alive(sigs, expected_gen) {
                    return;
                }
                let _ = set_if_alive(
                    &mut sigs.provider_note,
                    format!("STT: {stt_label} · TTS: browser"),
                );
                if speech::speak_browser(&sentence).await == "interrupted" {
                    return;
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}
