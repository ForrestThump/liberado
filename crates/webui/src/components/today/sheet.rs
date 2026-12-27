//! Compact bottom action sheet for Today task and reminder rows (opened by long-press,
//! right-click, or tapping the subtle `⋯` overflow button).

use std::collections::HashMap;

use dioxus::prelude::*;

use crate::components::sidebar::Route;

#[cfg(target_arch = "wasm32")]
use super::api;
use super::gestures::agent_prompt_for_task;
use super::model::{TodayReminder, TodayTask};

#[derive(Clone, Debug, PartialEq)]
pub enum TodaySheetTarget {
    Task(TodayTask),
    Reminder(TodayReminder),
}

#[component]
pub fn TodayActionSheet(
    api_base: String,
    target: TodaySheetTarget,
    tomorrow: Option<String>,
    mut open_sheet: Signal<Option<TodaySheetTarget>>,
    mut micro_steps: Signal<HashMap<String, String>>,
    mut undo_task: Signal<Option<(String, String)>>,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
    mut route: Signal<Route>,
    mut active_conv_id: Signal<Option<String>>,
    mut new_chat_nonce: Signal<u64>,
    mut pending_chat_prompt: Signal<Option<String>>,
) -> Element {
    let close = move |_| open_sheet.set(None);

    match target {
        TodaySheetTarget::Task(task) => {
            let task_id_done = task.id.clone();
            let task_label_done = task.text.clone();
            let base_done = api_base.clone();
            let on_done = move |_| {
                open_sheet.set(None);
                let base = base_done.clone();
                let id = task_id_done.clone();
                let label = task_label_done.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::complete_task(&base, &id).await {
                        Ok(()) => {
                            undo_task.set(Some((id, label)));
                            status_msg.set(Some("Task completed.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (
                        base,
                        id,
                        label,
                        &mut undo_task,
                        &mut status_msg,
                        &mut refresh,
                    );
                }
            };

            let task_id_tom = task.id.clone();
            let base_tom = api_base.clone();
            let tom_date = tomorrow.clone();
            let on_tomorrow = move |_| {
                let Some(date) = tom_date.clone() else {
                    return;
                };
                open_sheet.set(None);
                let base = base_tom.clone();
                let id = task_id_tom.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::snooze_task(&base, &id, &date).await {
                        Ok(()) => {
                            undo_task.set(None);
                            status_msg.set(Some("Moved to tomorrow.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (
                        base,
                        id,
                        date,
                        &mut undo_task,
                        &mut status_msg,
                        &mut refresh,
                    );
                }
            };

            let task_id_shrink = task.id.clone();
            let task_text_shrink = task.text.clone();
            let base_shrink = api_base.clone();
            let on_shrink = move |_| {
                open_sheet.set(None);
                let base = base_shrink.clone();
                let key = format!("task:{task_id_shrink}");
                let text = task_text_shrink.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    status_msg.set(Some("Finding a 2-minute first step…".into()));
                    match api::shrink_item(&base, &text).await {
                        Ok(step) => {
                            micro_steps.write().insert(key, step);
                            status_msg.set(None);
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, key, text, &mut micro_steps, &mut status_msg);
                }
            };

            let task_text_agent = task.text.clone();
            let on_send_agent = move |_| {
                open_sheet.set(None);
                let prompt = agent_prompt_for_task(&task_text_agent);
                active_conv_id.set(None);
                new_chat_nonce += 1;
                pending_chat_prompt.set(Some(prompt));
                route.set(Route::Chat);
            };

            let task_id_arch = task.id.clone();
            let base_arch = api_base.clone();
            let on_archive = move |_| {
                open_sheet.set(None);
                let base = base_arch.clone();
                let id = task_id_arch.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::archive_task(&base, &id).await {
                        Ok(()) => {
                            undo_task.set(None);
                            status_msg.set(Some("Task archived.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, id, &mut undo_task, &mut status_msg, &mut refresh);
                }
            };

            rsx! {
                div { class: "today-sheet-backdrop", onclick: close,
                    div {
                        class: "today-sheet",
                        onclick: move |e| e.stop_propagation(),
                        p { class: "today-sheet-title", "{task.text}" }
                        div { class: "today-sheet-actions",
                            button { class: "today-sheet-btn primary", r#type: "button", onclick: on_done, "Mark done" }
                            if tomorrow.is_some() {
                                button { class: "today-sheet-btn", r#type: "button", onclick: on_tomorrow, "Move to tomorrow" }
                            }
                            button { class: "today-sheet-btn", r#type: "button", onclick: on_shrink, "Shrink it (2-min step)" }
                            button { class: "today-sheet-btn accent", r#type: "button", onclick: on_send_agent, "Send to agent" }
                            button { class: "today-sheet-btn danger", r#type: "button", onclick: on_archive, "Archive" }
                            button { class: "today-sheet-btn subtle", r#type: "button", onclick: close, "Cancel" }
                        }
                    }
                }
            }
        }
        TodaySheetTarget::Reminder(rem) => {
            let id_done = rem.id;
            let base_done = api_base.clone();
            let on_done = move |_| {
                open_sheet.set(None);
                let base = base_done.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::complete_reminder(&base, id_done).await {
                        Ok(()) => {
                            status_msg.set(Some("Reminder completed.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, id_done, &mut status_msg, &mut refresh);
                }
            };

            let id_15 = rem.id;
            let base_15 = api_base.clone();
            let on_15m = move |_| {
                open_sheet.set(None);
                let base = base_15.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::snooze_reminder(&base, id_15, 15).await {
                        Ok(()) => {
                            status_msg.set(Some("Snoozed 15 minutes.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, id_15, &mut status_msg, &mut refresh);
                }
            };

            let id_tom = rem.id;
            let base_tom = api_base.clone();
            let on_tomorrow = move |_| {
                open_sheet.set(None);
                let base = base_tom.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    match api::tomorrow_reminder(&base, id_tom).await {
                        Ok(()) => {
                            status_msg.set(Some("Moved reminder to tomorrow morning.".into()));
                            refresh += 1;
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, id_tom, &mut status_msg, &mut refresh);
                }
            };

            let id_shrink = rem.id;
            let title_shrink = rem.title.clone();
            let base_shrink = api_base.clone();
            let on_shrink = move |_| {
                open_sheet.set(None);
                let base = base_shrink.clone();
                let key = format!("rem:{id_shrink}");
                let title = title_shrink.clone();
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    status_msg.set(Some("Finding a 2-minute first step…".into()));
                    match api::shrink_item(&base, &title).await {
                        Ok(step) => {
                            micro_steps.write().insert(key, step);
                            status_msg.set(None);
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let _ = (base, key, title, &mut micro_steps, &mut status_msg);
                }
            };

            let title_agent = rem.title.clone();
            let on_send_agent = move |_| {
                open_sheet.set(None);
                let prompt = agent_prompt_for_task(&title_agent);
                active_conv_id.set(None);
                new_chat_nonce += 1;
                pending_chat_prompt.set(Some(prompt));
                route.set(Route::Chat);
            };

            rsx! {
                div { class: "today-sheet-backdrop", onclick: close,
                    div {
                        class: "today-sheet",
                        onclick: move |e| e.stop_propagation(),
                        p { class: "today-sheet-title", "{rem.title}" }
                        div { class: "today-sheet-actions",
                            button { class: "today-sheet-btn primary", r#type: "button", onclick: on_done, "Mark done" }
                            button { class: "today-sheet-btn", r#type: "button", onclick: on_15m, "Snooze 15m" }
                            button { class: "today-sheet-btn", r#type: "button", onclick: on_tomorrow, "Move to tomorrow" }
                            button { class: "today-sheet-btn", r#type: "button", onclick: on_shrink, "Shrink it (2-min step)" }
                            button { class: "today-sheet-btn accent", r#type: "button", onclick: on_send_agent, "Send to agent" }
                            button { class: "today-sheet-btn subtle", r#type: "button", onclick: close, "Cancel" }
                        }
                    }
                }
            }
        }
    }
}
