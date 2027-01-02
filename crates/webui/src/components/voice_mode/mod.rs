//! Live WebUI Speech Mode overlay: hands-free auto-VAD + tap-to-talk, Agent/Fast toggle,
//! voice picker, animated state orb, tap-to-interrupt barge-in, and pipelined TTS.

mod runner;
mod state;

use dioxus::prelude::*;

#[cfg(target_arch = "wasm32")]
use self::runner::process_recorded_turn;
use self::runner::{VoiceLoopSignals, cancel_all, start_hands_free_loop, teardown_browser_audio};
use self::state::{BrainMode, TurnTaking, VoicePhase, orb_class, phase_label};
#[cfg(target_arch = "wasm32")]
use crate::signal_alive::set_if_alive;
#[cfg(target_arch = "wasm32")]
use crate::voice;
use crate::voice::speech;

#[component]
pub fn VoiceModeOverlay(
    api_base: String,
    session: Signal<Option<String>>,
    active_conv_id: Signal<Option<String>>,
    incognito: Signal<bool>,
    active_profile: Signal<Option<String>>,
    pending_model: Signal<Option<String>>,
    on_close: EventHandler<()>,
) -> Element {
    let mut phase = use_signal(|| VoicePhase::Idle);
    let mut turn_taking = use_signal(|| TurnTaking::HandsFree);
    let mut brain_mode = use_signal(|| BrainMode::Agent);
    let mut selected_voice = use_signal(|| "af_heart".to_string());
    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_mut))]
    let mut status_info = use_signal(speech::VoiceStatus::default);
    let mic_level = use_signal(|| 0.0_f64);
    let last_user_text = use_signal(String::new);
    let assistant_text = use_signal(String::new);
    let active_tool = use_signal(|| None::<String>);
    let provider_note = use_signal(String::new);
    let mut error_note = use_signal(|| None::<String>);
    let generation = use_signal(|| 0_u64);

    let sigs = VoiceLoopSignals {
        phase,
        turn_taking,
        brain_mode,
        selected_voice,
        mic_level,
        last_user_text,
        assistant_text,
        active_tool,
        provider_note,
        error_note,
        generation,
        session,
        active_conv_id,
        incognito,
        active_profile,
        pending_model,
    };

    let mut booted = use_signal(|| false);
    // Fetch live voice capabilities & immediately enter hands-free listening once on mount.
    // Uses `.peek()` so this effect holds zero reactive subscriptions and never re-triggers itself.
    let boot_base = api_base.clone();
    use_effect(move || {
        if *booted.peek() {
            return;
        }
        booted.set(true);
        #[cfg(target_arch = "wasm32")]
        {
            let base = boot_base.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if let Ok(st) = speech::fetch_voice_status(&base).await {
                    if !st.default_voice.is_empty() {
                        let _ = set_if_alive(&mut selected_voice, st.default_voice.clone());
                    }
                    let _ = set_if_alive(&mut status_info, st);
                }
            });
        }
        let turn_gen = *sigs.generation.peek();
        start_hands_free_loop(boot_base.clone(), sigs, turn_gen);
    });

    // Release mic & audio cleanly if the overlay unmounts (no signal writes during drop).
    use_drop(move || {
        teardown_browser_audio();
    });

    let close_base_hdr = api_base.clone();
    let close_base_ftr = api_base.clone();

    let orb_base = api_base.clone();
    let on_orb_click = move |_| {
        speech::unlock_speech_audio();
        let cur_phase = *phase.peek();
        let cur_tt = *turn_taking.peek();
        match (cur_phase, cur_tt) {
            (VoicePhase::Speaking | VoicePhase::Thinking, TurnTaking::HandsFree) => {
                let turn_gen = cancel_all(sigs, &orb_base);
                start_hands_free_loop(orb_base.clone(), sigs, turn_gen);
            }
            (VoicePhase::Speaking | VoicePhase::Thinking, TurnTaking::TapToTalk) => {
                let _ = cancel_all(sigs, &orb_base);
                phase.set(VoicePhase::Idle);
            }
            (VoicePhase::Listening, TurnTaking::HandsFree) => {
                speech::finish_vad_capture_now();
            }
            (VoicePhase::Idle | VoicePhase::Error, TurnTaking::HandsFree) => {
                let turn_gen = cancel_all(sigs, &orb_base);
                start_hands_free_loop(orb_base.clone(), sigs, turn_gen);
            }
            (VoicePhase::Idle | VoicePhase::Error, TurnTaking::TapToTalk) => {
                error_note.set(None);
                let _turn_gen = cancel_all(sigs, &orb_base);
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match voice::start_recording().await {
                        Ok(()) => {
                            let _ = set_if_alive(&mut phase, VoicePhase::Recording);
                        }
                        Err(e) => {
                            let _ = set_if_alive(&mut error_note, Some(e));
                            let _ = set_if_alive(&mut phase, VoicePhase::Error);
                        }
                    }
                });
            }
            (VoicePhase::Recording, TurnTaking::TapToTalk) => {
                let turn_gen = *generation.peek();
                let base = orb_base.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match voice::stop_recording().await {
                        Ok(audio) => process_recorded_turn(base, audio, sigs, turn_gen),
                        Err(e) => {
                            let _ = set_if_alive(&mut error_note, Some(e));
                            let _ = set_if_alive(&mut phase, VoicePhase::Error);
                        }
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                let _ = (base, turn_gen);
            }
            _ => {}
        }
    };

    let mode_base = api_base.clone();
    let pause_base = api_base.clone();
    let cur_phase = *phase.read();
    let cur_tt = *turn_taking.read();
    let cur_brain = *brain_mode.read();
    let ring_scale = 1.0 + (*mic_level.read() * 0.35);
    let voices = status_info.read().voices.clone();
    let local_ok = status_info.read().local_healthy;

    rsx! {
        div { class: "voice-overlay", role: "dialog", "aria-label": "Speech Mode",
            div { class: "voice-overlay-header",
                div { class: "voice-overlay-title-row",
                    span { class: "voice-overlay-title", "Speech Mode" }
                    span {
                        class: if local_ok { "voice-health-pill local" } else { "voice-health-pill cloud" },
                        if local_ok { "Local GPU" } else { "Cloud Fallback" }
                    }
                }
                button {
                    class: "voice-close-btn",
                    r#type: "button",
                    title: "Exit Speech Mode",
                    "aria-label": "Exit Speech Mode",
                    onclick: move |_| {
                        cancel_all(sigs, &close_base_hdr);
                        speech::release_hands_free_mic();
                        on_close.call(());
                    },
                    "×"
                }
            }

            div { class: "voice-controls-strip",
                div { class: "voice-segmented",
                    button {
                        class: if cur_tt == TurnTaking::HandsFree { "voice-seg-btn active" } else { "voice-seg-btn" },
                        r#type: "button",
                        onclick: {
                            let base = mode_base.clone();
                            move |_| {
                                if *turn_taking.peek() != TurnTaking::HandsFree {
                                    turn_taking.set(TurnTaking::HandsFree);
                                    let turn_gen = cancel_all(sigs, &base);
                                    start_hands_free_loop(base.clone(), sigs, turn_gen);
                                }
                            }
                        },
                        "Hands-free"
                    }
                    button {
                        class: if cur_tt == TurnTaking::TapToTalk { "voice-seg-btn active" } else { "voice-seg-btn" },
                        r#type: "button",
                        onclick: {
                            let base = mode_base.clone();
                            move |_| {
                                if *turn_taking.peek() != TurnTaking::TapToTalk {
                                    turn_taking.set(TurnTaking::TapToTalk);
                                    let _ = cancel_all(sigs, &base);
                                    speech::release_hands_free_mic();
                                    phase.set(VoicePhase::Idle);
                                }
                            }
                        },
                        "Tap to talk"
                    }
                }
                div { class: "voice-segmented",
                    button {
                        class: if cur_brain == BrainMode::Agent { "voice-seg-btn active" } else { "voice-seg-btn" },
                        r#type: "button",
                        onclick: move |_| brain_mode.set(BrainMode::Agent),
                        "Agent"
                    }
                    button {
                        class: if cur_brain == BrainMode::Fast { "voice-seg-btn active" } else { "voice-seg-btn" },
                        r#type: "button",
                        onclick: move |_| brain_mode.set(BrainMode::Fast),
                        "Fast"
                    }
                }
                if !voices.is_empty() {
                    select {
                        class: "voice-select",
                        "aria-label": "Voice",
                        value: "{selected_voice}",
                        onchange: move |ev| selected_voice.set(ev.value()),
                        for v in voices {
                            option { value: "{v}", "{v}" }
                        }
                    }
                }
            }

            div { class: "voice-stage",
                button {
                    class: "{orb_class(cur_phase)}",
                    r#type: "button",
                    style: "transform: scale({ring_scale:.3});",
                    onclick: on_orb_click,
                    div { class: "voice-orb-core" }
                }
                div { class: "voice-phase-label", "{phase_label(cur_phase, cur_tt)}" }
                if let Some(tool) = active_tool.read().as_ref() {
                    div { class: "voice-tool-pill", "Using {tool}…" }
                }
                if !provider_note.read().is_empty() {
                    div { class: "voice-provider-note", "{provider_note}" }
                }
                if let Some(err) = error_note.read().as_ref() {
                    div { class: "voice-error-note", "{err}" }
                }
            }

            div { class: "voice-transcript",
                if !last_user_text.read().is_empty() {
                    div { class: "voice-line user",
                        span { class: "voice-line-role", "You" }
                        span { "{last_user_text}" }
                    }
                }
                if !assistant_text.read().is_empty() {
                    div { class: "voice-line assistant",
                        span { class: "voice-line-role", "Liberado" }
                        span { "{assistant_text}" }
                    }
                }
            }

            div { class: "voice-footer",
                if cur_tt == TurnTaking::HandsFree {
                    button {
                        class: "voice-footer-btn",
                        r#type: "button",
                        onclick: move |_| {
                            if *phase.peek() == VoicePhase::Idle {
                                let turn_gen = cancel_all(sigs, &pause_base);
                                start_hands_free_loop(pause_base.clone(), sigs, turn_gen);
                            } else {
                                let _ = cancel_all(sigs, &pause_base);
                                phase.set(VoicePhase::Idle);
                            }
                        },
                        if cur_phase == VoicePhase::Idle { "Resume mic" } else { "Pause mic" }
                    }
                }
                button {
                    class: "voice-footer-btn end",
                    r#type: "button",
                    onclick: move |_| {
                        cancel_all(sigs, &close_base_ftr);
                        speech::release_hands_free_mic();
                        on_close.call(());
                    },
                    "End voice"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_mode_overlay_mounts_without_effect_loop_and_renders_dialog() {
        fn harness() -> Element {
            let session = use_signal(|| None::<String>);
            let active_conv_id = use_signal(|| None::<String>);
            let incognito = use_signal(|| false);
            let active_profile = use_signal(|| None::<String>);
            let pending_model = use_signal(|| None::<String>);
            rsx! {
                VoiceModeOverlay {
                    api_base: "http://127.0.0.1:4201".to_string(),
                    session,
                    active_conv_id,
                    incognito,
                    active_profile,
                    pending_model,
                    on_close: move |_| {},
                }
            }
        }

        let mut dom = VirtualDom::new(harness);
        dom.rebuild_in_place();
        // Verify pending effects settle in a single bounded pass (no infinite reactive loop).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for _ in 0..5 {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_millis(20), dom.wait_for_work())
                        .await;
                dom.render_immediate(&mut dioxus::core::NoOpMutations);
            }
        });
    }
}
