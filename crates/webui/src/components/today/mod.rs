//! ADHD-first "Today" focus view: quick capture, Now & Next 3 tasks, one-tap habits,
//! reminders snooze, and "Where was I?" context recovery.

use dioxus::prelude::*;

use crate::components::sidebar::Route;

pub mod api;
pub mod model;

use model::{
    RecentChatSummary, TodayHabit, TodayReminder, TodaySnapshot, TodayTask, habits_progress_label,
    tomorrow_ymd, visible_tasks,
};

#[component]
pub fn Today(
    api_base: String,
    mut route: Signal<Route>,
    mut active_conv_id: Signal<Option<String>>,
) -> Element {
    let mut refresh = use_signal(|| 0u64);
    let mut capture_text = use_signal(String::new);
    let mut status_msg = use_signal(|| None::<String>);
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
                        onclick: move |_| route.set(Route::Chat),
                        "Open Chat"
                    }
                }
            }

            if let Some(msg) = status_msg() {
                p { class: "today-status-banner", "{msg}" }
            }

            match &*data.read() {
                Some(Ok(snapshot)) => rsx! {
                    TodayBody {
                        api_base: api_base.clone(),
                        snapshot: snapshot.clone(),
                        show_all_tasks,
                        refresh,
                        status_msg,
                        route,
                        active_conv_id,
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
    refresh: Signal<u64>,
    status_msg: Signal<Option<String>>,
    route: Signal<Route>,
    active_conv_id: Signal<Option<String>>,
) -> Element {
    let (tasks, hidden_count) = visible_tasks(&snapshot.now_tasks, show_all_tasks());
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
                    ul { class: "today-list",
                        for task in tasks.iter().cloned() {
                            TaskRow {
                                key: "{task.id}",
                                api_base: api_base.clone(),
                                task,
                                tomorrow: tomorrow.clone(),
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
                    ul { class: "today-list",
                        for rem in snapshot.reminders.iter().cloned() {
                            ReminderRow {
                                key: "{rem.id}",
                                api_base: api_base.clone(),
                                reminder: rem,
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
                    p { class: "today-note-excerpt", "{excerpt}" }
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
    }
}

#[component]
fn TaskRow(
    api_base: String,
    task: TodayTask,
    tomorrow: Option<String>,
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
) -> Element {
    let task_id = task.id.clone();
    let complete_base = api_base.clone();
    let on_complete = move |_| {
        let base = complete_base.clone();
        let id = task_id.clone();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            match api::complete_task(&base, &id).await {
                Ok(()) => {
                    status_msg.set(Some("Task completed.".into()));
                    refresh += 1;
                }
                Err(e) => status_msg.set(Some(e)),
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (base, id, &mut refresh, &mut status_msg);
        }
    };

    let snooze_id = task.id.clone();
    let snooze_base = api_base.clone();
    let snooze_date = tomorrow.clone();
    let on_snooze = move |_| {
        let Some(date) = snooze_date.clone() else {
            return;
        };
        let base = snooze_base.clone();
        let id = snooze_id.clone();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            match api::snooze_task(&base, &id, &date).await {
                Ok(()) => {
                    status_msg.set(Some("Moved to tomorrow.".into()));
                    refresh += 1;
                }
                Err(e) => status_msg.set(Some(e)),
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (base, id, date, &mut refresh, &mut status_msg);
        }
    };

    rsx! {
        li { class: "today-row",
            div { class: "today-row-main",
                span { class: "today-row-text", "{task.text}" }
                if let Some(due) = &task.due_date {
                    span { class: "today-meta", "due {due}" }
                }
            }
            div { class: "today-row-actions",
                button { class: "today-chip-btn", r#type: "button", onclick: on_complete, "Done" }
                if tomorrow.is_some() {
                    button { class: "today-chip-btn", r#type: "button", onclick: on_snooze, "Tomorrow" }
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
    mut refresh: Signal<u64>,
    mut status_msg: Signal<Option<String>>,
) -> Element {
    let id = reminder.id;
    let on_snooze = move |_| {
        let base = api_base.clone();
        #[cfg(target_arch = "wasm32")]
        wasm_bindgen_futures::spawn_local(async move {
            match api::snooze_reminder(&base, id, 60).await {
                Ok(()) => {
                    status_msg.set(Some("Snoozed 1 hour.".into()));
                    refresh += 1;
                }
                Err(e) => status_msg.set(Some(e)),
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (base, id, &mut refresh, &mut status_msg);
        }
    };

    rsx! {
        li { class: "today-row",
            div { class: "today-row-main",
                span { class: "today-row-text", "{reminder.title}" }
                span { class: "today-meta", "{reminder.state}" }
            }
            button { class: "today-chip-btn", r#type: "button", onclick: on_snooze, "+1h" }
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
