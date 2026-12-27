//! Daily "Today" focus view: quick capture, Now & Next 3 tasks, one-tap habits,
//! reminders snooze, and "Where was I?" context recovery.

use std::collections::HashMap;

use dioxus::prelude::*;

use crate::components::sidebar::Route;

pub mod api;
pub mod gestures;
pub mod model;
mod sheet;

use gestures::{
    SwipeOutcome, TouchDragState, begin_touch, browser_now_ms, finish_touch, swipe_bg_class,
    swipe_fg_class, update_touch,
};
use model::{
    RecentChatSummary, TodayHabit, TodayReminder, TodaySnapshot, TodayTask, habits_progress_label,
    tomorrow_ymd, visible_tasks,
};
use sheet::{TodayActionSheet, TodaySheetTarget};

fn first_touch_xy(e: &Event<TouchData>) -> Option<(f64, f64)> {
    let touches = e.data().touches();
    let changed = e.data().touches_changed();
    let pt = touches.first().or_else(|| changed.first())?;
    let coords = pt.client_coordinates();
    Some((coords.x, coords.y))
}

#[component]
pub fn Today(
    api_base: String,
    mut route: Signal<Route>,
    mut active_conv_id: Signal<Option<String>>,
    mut new_chat_nonce: Signal<u64>,
    mut pending_chat_prompt: Signal<Option<String>>,
) -> Element {
    let mut refresh = use_signal(|| 0u64);
    let mut capture_text = use_signal(String::new);
    let mut status_msg = use_signal(|| None::<String>);
    let mut undo_task = use_signal(|| None::<(String, String)>);
    let mut voice_recording = use_signal(|| false);
    let mut voice_busy = use_signal(|| false);
    let show_all_tasks = use_signal(|| false);

    let data = use_resource({
        let base = api_base.clone();
        move || {
            let _ = refresh();
            let base = base.clone();
            async move { api::fetch_today(&base).await }
        }
    });

    let add_task = {
        let base = api_base.clone();
        move |_| {
            let text = capture_text().trim().to_string();
            if text.is_empty() {
                return;
            }
            let base = base.clone();
            #[cfg(target_arch = "wasm32")]
            wasm_bindgen_futures::spawn_local(async move {
                match api::capture_task(&base, &text).await {
                    Ok(()) => {
                        capture_text.set(String::new());
                        status_msg.set(Some("Task saved.".into()));
                        refresh += 1;
                    }
                    Err(e) => status_msg.set(Some(e)),
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            {
                let _ = (base, text, &mut capture_text, &mut status_msg, &mut refresh);
            }
        }
    };

    let add_note = {
        let base = api_base.clone();
        move |_| {
            let text = capture_text().trim().to_string();
            if text.is_empty() {
                return;
            }
            let base = base.clone();
            #[cfg(target_arch = "wasm32")]
            wasm_bindgen_futures::spawn_local(async move {
                match api::capture_daily_note(&base, &text).await {
                    Ok(()) => {
                        capture_text.set(String::new());
                        status_msg.set(Some("Saved to today's note.".into()));
                        refresh += 1;
                    }
                    Err(e) => status_msg.set(Some(e)),
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            {
                let _ = (base, text, &mut capture_text, &mut status_msg, &mut refresh);
            }
        }
    };

    let brain_dump = {
        let base = api_base.clone();
        move |_| {
            let text = capture_text().trim().to_string();
            if text.is_empty() || voice_busy() {
                return;
            }
            let base = base.clone();
            #[cfg(target_arch = "wasm32")]
            wasm_bindgen_futures::spawn_local(async move {
                voice_busy.set(true);
                status_msg.set(Some("Sorting brain dump…".into()));
                match crate::voice::brain_dump_text(&base, &text).await {
                    Ok(res) => {
                        capture_text.set(String::new());
                        status_msg.set(Some(res.summary));
                        refresh += 1;
                    }
                    Err(e) => status_msg.set(Some(e)),
                }
                voice_busy.set(false);
            });
            #[cfg(not(target_arch = "wasm32"))]
            {
                let _ = (
                    base,
                    text,
                    &mut capture_text,
                    &mut status_msg,
                    &mut refresh,
                    &mut voice_busy,
                );
            }
        }
    };

    let toggle_voice_dump = {
        let base = api_base.clone();
        move |_| {
            if voice_busy() {
                return;
            }
            let base = base.clone();
            #[cfg(target_arch = "wasm32")]
            wasm_bindgen_futures::spawn_local(async move {
                if voice_recording() {
                    voice_recording.set(false);
                    voice_busy.set(true);
                    status_msg.set(Some("Transcribing and filing…".into()));
                    match crate::voice::stop_recording().await {
                        Ok(audio) => match crate::voice::brain_dump_audio(&base, &audio).await {
                            Ok(res) => {
                                status_msg
                                    .set(Some(format!("{} (\"{}\")", res.summary, res.transcript)));
                                refresh += 1;
                            }
                            Err(e) => status_msg.set(Some(e)),
                        },
                        Err(e) => status_msg.set(Some(e)),
                    }
                    voice_busy.set(false);
                    return;
                }
                let caps = crate::voice::capabilities();
                if caps.has_media_recorder {
                    match crate::voice::start_recording().await {
                        Ok(()) => {
                            voice_recording.set(true);
                            status_msg.set(Some("Recording… tap again to stop and file.".into()));
                        }
                        Err(e) => status_msg.set(Some(e)),
                    }
                } else if caps.has_speech_recognition {
                    voice_busy.set(true);
                    status_msg.set(Some("Listening…".into()));
                    match crate::voice::dictate_once().await {
                        Ok(spoken) if !spoken.trim().is_empty() => {
                            match crate::voice::brain_dump_text(&base, &spoken).await {
                                Ok(res) => {
                                    status_msg.set(Some(format!(
                                        "{} (\"{}\")",
                                        res.summary, res.transcript
                                    )));
                                    refresh += 1;
                                }
                                Err(e) => status_msg.set(Some(e)),
                            }
                        }
                        Ok(_) => status_msg.set(Some("No speech captured.".into())),
                        Err(e) => status_msg.set(Some(e)),
                    }
                    voice_busy.set(false);
                } else {
                    status_msg.set(Some(
                        "Microphone capture is not supported in this browser.".into(),
                    ));
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            {
                let _ = (
                    base,
                    &mut voice_recording,
                    &mut voice_busy,
                    &mut status_msg,
                    &mut refresh,
                );
            }
        }
    };

    let voice_btn_class = if voice_recording() {
        "today-btn today-btn-recording"
    } else {
        "today-btn"
    };
    let voice_btn_label = if voice_recording() {
        "Stop & file"
    } else if voice_busy() {
        "Filing…"
    } else {
        "Voice dump"
    };

    rsx! {
        div {
            class: "grok-page today-page",
            div {
                class: "today-header",
                h1 { class: "today-title", "Today" }
                p { class: "today-subtitle", "Capture fast. Focus on the next 3 things." }
            }

            div {
                class: "today-capture-bar",
                input {
                    class: "today-capture-input",
                    r#type: "text",
                    placeholder: "Brain dump: task, reminder, or quick thought…",
                    value: "{capture_text()}",
                    oninput: move |e| capture_text.set(e.value()),
                }
                div {
                    class: "today-capture-actions",
                    button {
                        class: "today-btn today-btn-primary",
                        r#type: "button",
                        onclick: add_task,
                        "+ Task"
                    }
                    button {
                        class: "today-btn",
                        r#type: "button",
                        onclick: add_note,
                        "+ Note"
                    }
                    button {
                        class: "today-btn",
                        r#type: "button",
                        disabled: voice_busy(),
                        onclick: brain_dump,
                        "Brain dump"
                    }
                    button {
                        class: "{voice_btn_class}",
                        r#type: "button",
                        disabled: voice_busy(),
                        onclick: toggle_voice_dump,
                        "{voice_btn_label}"
                    }
                    button {
                        class: "today-btn",
                        r#type: "button",
                        onclick: move |_| route.set(Route::Chat),
                        "Open Chat"
                    }
                }
            }

            if let Some(msg) = status_msg() {
                div { class: "today-status-banner",
                    span { "{msg}" }
                    if let Some((undo_id, _)) = undo_task() {
                        button {
                            class: "today-undo-btn",
                            r#type: "button",
                            onclick: {
                                let base = api_base.clone();
                                move |_| {
                                    let base = base.clone();
                                    let id = undo_id.clone();
                                    #[cfg(target_arch = "wasm32")]
                                    wasm_bindgen_futures::spawn_local(async move {
                                        match api::reopen_task(&base, &id).await {
                                            Ok(()) => {
                                                undo_task.set(None);
                                                status_msg.set(Some("Task restored.".into()));
                                                refresh += 1;
                                            }
                                            Err(e) => status_msg.set(Some(e)),
                                        }
                                    });
                                    #[cfg(not(target_arch = "wasm32"))]
                                    {
                                        let _ = (base, id, &mut undo_task, &mut status_msg, &mut refresh);
                                    }
                                }
                            },
                            "Undo"
                        }
                    }
                }
            }

            match &*data.read() {
                Some(Ok(snapshot)) => rsx! {
                    TodayBody {
                        api_base: api_base.clone(),
                        snapshot: snapshot.clone(),
                        show_all_tasks,
                        refresh,
                        status_msg,
                        undo_task,
                        route,
                        active_conv_id,
                        new_chat_nonce,
                        pending_chat_prompt,
                    }
                },
                Some(Err(err)) => rsx! {
                    div { class: "error-card",
                        p { class: "error-title", "Could not load Today" }
                        p { class: "error-detail", "{err}" }
                    }
                },
                None => rsx! {
                    div { class: "loading-center", div { class: "spinner" } }
                },
            }
        }
    }
}

#[component]
fn TodayBody(
    api_base: String,
    snapshot: TodaySnapshot,
    mut show_all_tasks: Signal<bool>,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
    mut undo_task: Signal<Option<(String, String)>>,
    route: Signal<Route>,
    active_conv_id: Signal<Option<String>>,
    new_chat_nonce: Signal<u64>,
    pending_chat_prompt: Signal<Option<String>>,
) -> Element {
    let mut extracting_note = use_signal(|| false);
    let mut extracted_excerpt = use_signal(|| None::<String>);
    let open_sheet = use_signal(|| None::<TodaySheetTarget>);
    let micro_steps = use_signal(HashMap::<String, String>::new);
    let (tasks, hidden_count) = visible_tasks(&snapshot.now_tasks, show_all_tasks());
    let already_extracted =
        snapshot.daily_note_excerpt.is_some() && extracted_excerpt() == snapshot.daily_note_excerpt;
    let tomorrow = tomorrow_ymd(&snapshot.date);
    let habit_summary = habits_progress_label(&snapshot.habits);

    rsx! {
        div {
            class: "today-grid",

            section {
                class: "today-card",
                div { class: "today-card-head",
                    h2 { class: "today-card-title", "Now & Next" }
                    span { class: "today-pill", "{snapshot.total_open_tasks} open" }
                }
                if tasks.is_empty() {
                    p { class: "today-empty", "Clear slate. Add one small thing above or take a breath." }
                } else {
                    p { class: "today-gesture-hint", "Swipe right: done · Swipe left: archive · Hold or ⋯ for more" }
                    ul { class: "today-list",
                        for task in tasks.iter().cloned() {
                            TaskRow {
                                key: "{task.id}",
                                api_base: api_base.clone(),
                                task,
                                micro_steps,
                                open_sheet,
                                undo_task,
                                refresh,
                                status_msg,
                            }
                        }
                    }
                    if hidden_count > 0 {
                        button {
                            class: "today-link-btn",
                            r#type: "button",
                            onclick: move |_| show_all_tasks.set(true),
                            "Show {hidden_count} more"
                        }
                    } else if show_all_tasks() && snapshot.now_tasks.len() > model::NOW_TASK_LIMIT {
                        button {
                            class: "today-link-btn",
                            r#type: "button",
                            onclick: move |_| show_all_tasks.set(false),
                            "Focus back on top 3"
                        }
                    }
                }
            }

            section {
                class: "today-card",
                div { class: "today-card-head",
                    h2 { class: "today-card-title", "Habits" }
                    span { class: "today-pill", "{habit_summary}" }
                }
                if snapshot.habits.is_empty() {
                    p { class: "today-empty", "No habits yet." }
                } else {
                    ul { class: "today-list",
                        for habit in snapshot.habits.iter().cloned() {
                            HabitRow {
                                key: "{habit.habit}",
                                api_base: api_base.clone(),
                                habit,
                                refresh,
                                status_msg,
                            }
                        }
                    }
                }
            }

            section {
                class: "today-card",
                div { class: "today-card-head",
                    h2 { class: "today-card-title", "Reminders" }
                    span { class: "today-pill", "{snapshot.reminders.len()} pending" }
                }
                if snapshot.reminders.is_empty() {
                    p { class: "today-empty", "No pending reminders." }
                } else {
                    p { class: "today-gesture-hint", "Swipe right: done · Swipe left: tomorrow · Hold or ⋯ for more" }
                    ul { class: "today-list",
                        for rem in snapshot.reminders.iter().cloned() {
                            ReminderRow {
                                key: "{rem.id}",
                                api_base: api_base.clone(),
                                reminder: rem,
                                micro_steps,
                                open_sheet,
                                refresh,
                                status_msg,
                            }
                        }
                    }
                }
            }

            section {
                class: "today-card",
                div { class: "today-card-head",
                    h2 { class: "today-card-title", "Where was I?" }
                    span { class: "today-pill", "{snapshot.date}" }
                }
                if let Some(excerpt) = &snapshot.daily_note_excerpt {
                    div { class: "today-note-block",
                        p { class: "today-note-excerpt", "{excerpt}" }
                        div { class: "today-note-actions",
                            button {
                                class: "today-chip-btn",
                                r#type: "button",
                                disabled: extracting_note() || already_extracted,
                                onclick: {
                                    let base = api_base.clone();
                                    let note_snapshot = excerpt.clone();
                                    move |_| {
                                        if extracting_note() || already_extracted {
                                            return;
                                        }
                                        let base = base.clone();
                                        let note_snapshot = note_snapshot.clone();
                                        #[cfg(target_arch = "wasm32")]
                                        wasm_bindgen_futures::spawn_local(async move {
                                            extracting_note.set(true);
                                            status_msg.set(Some("Extracting tasks from note…".into()));
                                            match crate::voice::extract_tasks_from_daily_note(&base).await {
                                                Ok(outcome) => {
                                                    if outcome.source != "fallback" {
                                                        extracted_excerpt.set(Some(note_snapshot));
                                                    }
                                                    status_msg.set(Some(outcome.summary));
                                                    refresh += 1;
                                                }
                                                Err(e) => status_msg.set(Some(e)),
                                            }
                                            extracting_note.set(false);
                                        });
                                        #[cfg(not(target_arch = "wasm32"))]
                                        {
                                            let _ = (base, note_snapshot, &mut extracting_note, &mut extracted_excerpt, &mut status_msg, &mut refresh);
                                        }
                                    }
                                },
                                if extracting_note() {
                                    "Extracting…"
                                } else if already_extracted {
                                    "Extracted"
                                } else {
                                    "Extract tasks"
                                }
                            }
                        }
                    }
                }
                if snapshot.recent_chats.is_empty() {
                    p { class: "today-empty", "No recent chats yet." }
                } else {
                    ul { class: "today-list",
                        for chat in snapshot.recent_chats.iter().cloned() {
                            RecentChatRow {
                                key: "{chat.id}",
                                chat,
                                route,
                                active_conv_id,
                            }
                        }
                    }
                }
            }
        }

        if let Some(target) = open_sheet() {
            TodayActionSheet {
                api_base: api_base.clone(),
                target,
                tomorrow,
                open_sheet,
                micro_steps,
                undo_task,
                refresh,
                status_msg,
                route,
                active_conv_id,
                new_chat_nonce,
                pending_chat_prompt,
            }
        }
    }
}

#[component]
fn TaskRow(
    api_base: String,
    task: TodayTask,
    micro_steps: Signal<HashMap<String, String>>,
    mut open_sheet: Signal<Option<TodaySheetTarget>>,
    mut undo_task: Signal<Option<(String, String)>>,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
) -> Element {
    let mut drag = use_signal(|| None::<TouchDragState>);
    let offset_x = drag().map(|d| d.offset_x).unwrap_or(0.0);
    let dragging = drag().map(|d| d.locked_horizontal).unwrap_or(false);
    let step = micro_steps().get(&format!("task:{}", task.id)).cloned();

    let task_for_menu = task.clone();
    let task_for_ctx = task.clone();
    let task_for_end = task.clone();
    let base_for_end = api_base.clone();

    let fg_cls = swipe_fg_class(dragging);
    let bg_cls = swipe_bg_class(offset_x);

    rsx! {
        li { class: "today-swipe-wrap",
            div { class: "{bg_cls}",
                span { class: "today-swipe-label left", "✓ Done" }
                span { class: "today-swipe-label right", "Archive" }
            }
            div {
                class: "{fg_cls}",
                style: "transform: translateX({offset_x}px);",
                ontouchstart: move |e| {
                    if let Some((x, y)) = first_touch_xy(&e) {
                        drag.set(Some(begin_touch(x, y, browser_now_ms())));
                    }
                },
                ontouchmove: move |e| {
                    if let Some((x, y)) = first_touch_xy(&e)
                        && let Some(mut state) = drag()
                    {
                        update_touch(&mut state, x, y);
                        drag.set(Some(state));
                    }
                },
                ontouchend: move |_| {
                    let Some(state) = drag.take() else {
                        return;
                    };
                    match finish_touch(state, browser_now_ms()) {
                        SwipeOutcome::Right => {
                            let base = base_for_end.clone();
                            let id = task_for_end.id.clone();
                            let label = task_for_end.text.clone();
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
                                let _ = (base, id, label, &mut undo_task, &mut status_msg, &mut refresh);
                            }
                        }
                        SwipeOutcome::Left => {
                            let base = base_for_end.clone();
                            let id = task_for_end.id.clone();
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
                        }
                        SwipeOutcome::LongPress => {
                            open_sheet.set(Some(TodaySheetTarget::Task(task_for_end.clone())));
                        }
                        SwipeOutcome::None => {}
                    }
                },
                ontouchcancel: move |_| drag.set(None),
                oncontextmenu: move |e| {
                    e.prevent_default();
                    open_sheet.set(Some(TodaySheetTarget::Task(task_for_ctx.clone())));
                },
                div { class: "today-row-main",
                    span { class: "today-row-text", "{task.text}" }
                    if let Some(due) = &task.due_date {
                        span { class: "today-meta", "due {due}" }
                    }
                    if let Some(s) = step {
                        span { class: "today-micro-step", "First 2-min step: {s}" }
                    }
                }
                button {
                    class: "today-more-btn",
                    r#type: "button",
                    title: "Task actions",
                    "aria-label": "Task actions",
                    onclick: move |_| open_sheet.set(Some(TodaySheetTarget::Task(task_for_menu.clone()))),
                    "⋯"
                }
            }
        }
    }
}

#[component]
fn HabitRow(
    api_base: String,
    habit: TodayHabit,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
) -> Element {
    let name = habit.habit.clone();
    let on_checkin = move |_| {
        let base = api_base.clone();
        let name = name.clone();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            match api::checkin_habit(&base, &name).await {
                Ok(()) => {
                    status_msg.set(Some(format!("Checked in: {name}")));
                    refresh += 1;
                }
                Err(e) => status_msg.set(Some(e)),
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (base, name, &mut refresh, &mut status_msg);
        }
    };

    rsx! {
        li { class: "today-row",
            div { class: "today-row-main",
                span { class: "today-row-text", "{habit.habit}" }
                span { class: "today-meta", "streak {habit.current_streak}d" }
            }
            if habit.checked_in_today {
                span { class: "today-done-badge", "Done" }
            } else {
                button { class: "today-chip-btn", r#type: "button", onclick: on_checkin, "Check in" }
            }
        }
    }
}

#[component]
fn ReminderRow(
    api_base: String,
    reminder: TodayReminder,
    micro_steps: Signal<HashMap<String, String>>,
    mut open_sheet: Signal<Option<TodaySheetTarget>>,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
) -> Element {
    let mut drag = use_signal(|| None::<TouchDragState>);
    let offset_x = drag().map(|d| d.offset_x).unwrap_or(0.0);
    let dragging = drag().map(|d| d.locked_horizontal).unwrap_or(false);
    let step = micro_steps().get(&format!("rem:{}", reminder.id)).cloned();

    let rem_for_menu = reminder.clone();
    let rem_for_ctx = reminder.clone();
    let rem_for_end = reminder.clone();
    let base_for_end = api_base.clone();

    let fg_cls = swipe_fg_class(dragging);
    let bg_cls = swipe_bg_class(offset_x);

    rsx! {
        li { class: "today-swipe-wrap",
            div { class: "{bg_cls}",
                span { class: "today-swipe-label left", "✓ Done" }
                span { class: "today-swipe-label right", "Tomorrow" }
            }
            div {
                class: "{fg_cls}",
                style: "transform: translateX({offset_x}px);",
                ontouchstart: move |e| {
                    if let Some((x, y)) = first_touch_xy(&e) {
                        drag.set(Some(begin_touch(x, y, browser_now_ms())));
                    }
                },
                ontouchmove: move |e| {
                    if let Some((x, y)) = first_touch_xy(&e)
                        && let Some(mut state) = drag()
                    {
                        update_touch(&mut state, x, y);
                        drag.set(Some(state));
                    }
                },
                ontouchend: move |_| {
                    let Some(state) = drag.take() else {
                        return;
                    };
                    match finish_touch(state, browser_now_ms()) {
                        SwipeOutcome::Right => {
                            let base = base_for_end.clone();
                            let id = rem_for_end.id;
                            #[cfg(target_arch = "wasm32")]
                            wasm_bindgen_futures::spawn_local(async move {
                                match api::complete_reminder(&base, id).await {
                                    Ok(()) => {
                                        status_msg.set(Some("Reminder completed.".into()));
                                        refresh += 1;
                                    }
                                    Err(e) => status_msg.set(Some(e)),
                                }
                            });
                            #[cfg(not(target_arch = "wasm32"))]
                            {
                                let _ = (base, id, &mut status_msg, &mut refresh);
                            }
                        }
                        SwipeOutcome::Left => {
                            let base = base_for_end.clone();
                            let id = rem_for_end.id;
                            #[cfg(target_arch = "wasm32")]
                            wasm_bindgen_futures::spawn_local(async move {
                                match api::tomorrow_reminder(&base, id).await {
                                    Ok(()) => {
                                        status_msg.set(Some("Moved reminder to tomorrow morning.".into()));
                                        refresh += 1;
                                    }
                                    Err(e) => status_msg.set(Some(e)),
                                }
                            });
                            #[cfg(not(target_arch = "wasm32"))]
                            {
                                let _ = (base, id, &mut status_msg, &mut refresh);
                            }
                        }
                        SwipeOutcome::LongPress => {
                            open_sheet.set(Some(TodaySheetTarget::Reminder(rem_for_end.clone())));
                        }
                        SwipeOutcome::None => {}
                    }
                },
                ontouchcancel: move |_| drag.set(None),
                oncontextmenu: move |e| {
                    e.prevent_default();
                    open_sheet.set(Some(TodaySheetTarget::Reminder(rem_for_ctx.clone())));
                },
                div { class: "today-row-main",
                    span { class: "today-row-text", "{reminder.title}" }
                    span { class: "today-meta", "{reminder.state}" }
                    if let Some(s) = step {
                        span { class: "today-micro-step", "First 2-min step: {s}" }
                    }
                }
                button {
                    class: "today-more-btn",
                    r#type: "button",
                    title: "Reminder actions",
                    "aria-label": "Reminder actions",
                    onclick: move |_| open_sheet.set(Some(TodaySheetTarget::Reminder(rem_for_menu.clone()))),
                    "⋯"
                }
            }
        }
    }
}

#[component]
fn RecentChatRow(
    chat: RecentChatSummary,
    mut route: Signal<Route>,
    mut active_conv_id: Signal<Option<String>>,
) -> Element {
    let id = chat.id.clone();
    rsx! {
        li { class: "today-row",
            button {
                class: "today-chat-link",
                r#type: "button",
                onclick: move |_| {
                    active_conv_id.set(Some(id.clone()));
                    route.set(Route::ChatSession);
                },
                "{chat.title}"
            }
        }
    }
}
