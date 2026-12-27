//! The live turn: one SSE connection to the daemon, and what it writes.
//!
//! A turn opens in the browser and runs to the end of the reply. The stream
//! reports the conversation it opened, appends the tokens of the reply, records
//! the tool calls, and closes when the turn is done. All of that is this
//! module's job, and it is why the stream lives here rather than in the chat
//! surface: the surface renders, this one talks to the daemon.
//!
//! The transcript pin is the one thing here that is not the stream's business,
//! and it is the one thing the stream must get right. The conversation a turn
//! opens is the conversation the reader's own send opened, and the refresh at
//! the end of that turn must not take the bottom of the pane back from a reader
//! who scrolled up while the reply was streaming. The rule lives in
//! `chat_scroll`; the stream records the event the rule needs.

use dioxus::prelude::*;

use super::chat_fold;
use super::chat_input::{stream_url, truncate_title};
use super::chat_reasoning;
use super::chat_recovery;
use super::chat_tool_events;
use super::{ChatMsg, ThinkingStep, fetch_conversation};
use crate::signal_alive::set_if_alive;

struct ResumeHooks {
    document: web_sys::Document,
    window: web_sys::Window,
    on_visibility: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
    on_online: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
}

impl Drop for ResumeHooks {
    fn drop(&mut self) {
        use wasm_bindgen::JsCast;
        let _ = self.document.remove_event_listener_with_callback(
            "visibilitychange",
            self.on_visibility.as_ref().unchecked_ref(),
        );
        let _ = self
            .window
            .remove_event_listener_with_callback("online", self.on_online.as_ref().unchecked_ref());
    }
}

struct WatchdogHandle {
    window: web_sys::Window,
    interval_id: i32,
    _cb: wasm_bindgen::closure::Closure<dyn FnMut()>,
}

impl Drop for WatchdogHandle {
    fn drop(&mut self) {
        self.window.clear_interval_with_handle(self.interval_id);
    }
}

thread_local! {
    static CURRENT_SOURCE: std::cell::RefCell<Option<std::rc::Rc<web_sys::EventSource>>> =
        const { std::cell::RefCell::new(None) };
    static RESUME_HOOKS: std::cell::RefCell<Option<ResumeHooks>> =
        const { std::cell::RefCell::new(None) };
    static WATCHDOG: std::cell::RefCell<Option<WatchdogHandle>> =
        const { std::cell::RefCell::new(None) };
    static STREAM_GEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static LAST_ACTIVITY_MS: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
    static CURRENT_ATTEMPT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

fn next_stream_gen() -> u64 {
    STREAM_GEN.with(|g| {
        let next = g.get().wrapping_add(1);
        g.set(next);
        next
    })
}

fn current_stream_gen() -> u64 {
    STREAM_GEN.with(std::cell::Cell::get)
}

fn note_stream_activity(reset_attempt: bool) {
    LAST_ACTIVITY_MS.with(|ts| ts.set(js_sys::Date::now()));
    if reset_attempt {
        CURRENT_ATTEMPT.with(|a| a.set(0));
    }
}

fn stop_watchdog() {
    WATCHDOG.with(|cell| {
        cell.borrow_mut().take();
    });
}

async fn sleep_ms(ms: u32) {
    if ms == 0 {
        return;
    }
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ =
                window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

pub(super) fn has_live_stream() -> bool {
    CURRENT_SOURCE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|s| s.ready_state() != web_sys::EventSource::CLOSED)
    })
}

pub(super) fn stop_resume_hooks() {
    stop_watchdog();
    RESUME_HOOKS.with(|cell| {
        cell.borrow_mut().take();
    });
}

/// Reconcile the active conversation when the tab returns to the foreground or regains network.
///
/// Mobile browsers often suspend or drop SSE connections while backgrounded; when the reader comes
/// back, this hook fetches durable history and re-attaches if the turn is still running.
pub(super) fn install_resume_hooks(api_base: String, targets: StreamTargets) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    stop_resume_hooks();
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };

    let vis_doc = document.clone();
    let vis_base = api_base.clone();
    let on_visibility = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
        maybe_reconcile_on_resume(&vis_doc, &vis_base, targets);
    });

    let net_doc = document.clone();
    let net_base = api_base;
    let on_online = Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
        maybe_reconcile_on_resume(&net_doc, &net_base, targets);
    });

    let _ = document.add_event_listener_with_callback(
        "visibilitychange",
        on_visibility.as_ref().unchecked_ref(),
    );
    let _ = window.add_event_listener_with_callback("online", on_online.as_ref().unchecked_ref());

    RESUME_HOOKS.with(|cell| {
        *cell.borrow_mut() = Some(ResumeHooks {
            document,
            window,
            on_visibility,
            on_online,
        });
    });
}

fn read_optional_id(signal: Signal<Option<String>>) -> Option<String> {
    signal.try_read().ok().and_then(|s| (*s).clone())
}

fn current_open_conv_id(targets: StreamTargets) -> Option<String> {
    read_optional_id(targets.session).or_else(|| read_optional_id(targets.active_conv_id))
}

fn maybe_reconcile_on_resume(document: &web_sys::Document, api_base: &str, targets: StreamTargets) {
    let conv_id = current_open_conv_id(targets);
    let last_activity = LAST_ACTIVITY_MS.with(std::cell::Cell::get);
    let now_ms = js_sys::Date::now();
    if !chat_recovery::should_refresh_on_resume(
        document.hidden(),
        conv_id.as_deref(),
        has_live_stream(),
        last_activity,
        now_ms,
    ) {
        return;
    }
    let Some(conv_id) = conv_id else {
        return;
    };
    // Close any quiet/half-open EventSource before reconciling so we do not hold duplicate streams.
    close_current_stream();
    let stream_gen = current_stream_gen();
    let base = api_base.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        reconcile_conversation(&base, &conv_id, targets, &base, 0, stream_gen).await;
    });
}

pub(super) fn close_current_stream() {
    let _ = next_stream_gen();
    stop_watchdog();
    CURRENT_SOURCE.with(|cell| {
        if let Some(s) = cell.borrow_mut().take() {
            s.close();
        }
    });
}

/// The chat state one live turn writes into.
///
/// Bundled rather than passed one-by-one: `open_stream` was already carrying five signals plus two
/// base URLs, and incognito wanted two more. Signals are `Copy`, so this is a plain regrouping with
/// no lifetime or ownership consequences — the SSE closures below each still capture only what they
/// touch.
#[derive(Clone, Copy)]
pub(super) struct StreamTargets {
    pub(super) messages: Signal<Vec<ChatMsg>>,
    pub(super) sending: Signal<bool>,
    pub(super) session: Signal<Option<String>>,
    /// Left untouched by an incognito turn — that session is not in the sidebar to be selected.
    pub(super) active_conv_id: Signal<Option<String>>,
    pub(super) should_set_title: Signal<bool>,
    /// Where an incognito turn records the session it opened, for the teardown paths.
    pub(super) ghost_session: Signal<Option<String>>,
    /// The transcript pin. The conversation the reader's own send opened is recorded
    /// here, so the refresh at the end of that turn is not read as a new open.
    pub(super) follow: Signal<super::chat_scroll::TranscriptStick>,
    /// Bumped when `create_agent` succeeds. The shelf reads it and refetches.
    pub(super) list_epoch: Signal<u64>,
}

pub(super) struct StreamTurnOptions {
    pub(super) profile: Option<String>,
    pub(super) model: Option<String>,
    pub(super) project: Option<String>,
}

struct ConnectOptions {
    opened_incognito: bool,
    // Explicit conversation id to reconcile when the stream ends badly. For sends this is `None`
    // and `on_err` falls back to `session`, which `on_session` populated as the first SSE event.
    reconcile: Option<String>,
    pending_project: Option<String>,
    attempt: u8,
}

pub(super) fn open_stream(
    api_base: &str,
    message: &str,
    targets: StreamTargets,
    api_base_for_title: &str,
    incognito: bool,
    turn: StreamTurnOptions,
) {
    let StreamTurnOptions {
        profile: pending_profile,
        model: pending_model,
        project: pending_project,
    } = turn;
    let encoded = urlencoding::encode(message);
    let url = stream_url(
        api_base,
        &encoded,
        targets.session.read().as_deref(),
        incognito,
        pending_profile.as_deref(),
        pending_model.as_deref(),
    );
    // **Whether this turn is opening a private session**, which is not the same question as whether
    // the mode is on. If `session` is already set we are continuing an existing conversation, and no
    // flag can retroactively make that one private. Conflating the two once destroyed a saved chat.
    let opened_incognito = incognito && targets.session.read().is_none();
    // A dropped send stream still has a detached turn running on the daemon; `on_err` resolves the
    // conversation id from `session` and either re-attaches or loads the finished reply.
    connect_stream(
        &url,
        api_base,
        targets,
        api_base_for_title,
        ConnectOptions {
            opened_incognito,
            reconcile: None,
            pending_project,
            attempt: 0,
        },
    );
}

/// Rejoin a turn already running for `conv_id`, without sending anything.
///
/// The reload path. The daemon replays what has already happened and then continues live, so the
/// answer being written while the page was gone still lands on screen. Never opens an incognito
/// session: attaching is by definition to a conversation that already exists.
pub(super) fn attach_stream(
    api_base: &str,
    conv_id: &str,
    targets: StreamTargets,
    api_base_for_title: &str,
) {
    attach_stream_attempt(api_base, conv_id, targets, api_base_for_title, 0);
}

fn attach_stream_attempt(
    api_base: &str,
    conv_id: &str,
    targets: StreamTargets,
    api_base_for_title: &str,
    attempt: u8,
) {
    let url = format!("{api_base}/api/conversations/{conv_id}/attach");
    connect_stream(
        &url,
        api_base,
        targets,
        api_base_for_title,
        ConnectOptions {
            opened_incognito: false,
            reconcile: Some(conv_id.to_string()),
            pending_project: None,
            attempt,
        },
    );
}

async fn reconcile_conversation(
    api_base: &str,
    conv_id: &str,
    mut targets: StreamTargets,
    api_base_for_title: &str,
    initial_attempt: u8,
    expected_gen: u64,
) {
    let mut attempt = initial_attempt;
    loop {
        if current_stream_gen() != expected_gen {
            return;
        }
        let still_open = current_open_conv_id(targets).as_deref() == Some(conv_id);
        match fetch_conversation(api_base, conv_id).await {
            Err(_) => match chat_recovery::decide_after_fetch_error(still_open, attempt) {
                chat_recovery::FetchErrorAction::Retry {
                    next_attempt,
                    delay_ms,
                } => {
                    attempt = next_attempt;
                    sleep_ms(delay_ms).await;
                    continue;
                }
                chat_recovery::FetchErrorAction::ClearSending => {
                    let _ = set_if_alive(&mut targets.sending, false);
                    return;
                }
                chat_recovery::FetchErrorAction::Ignore => return,
            },
            Ok(loaded) => {
                if current_stream_gen() != expected_gen
                    || current_open_conv_id(targets).as_deref() != Some(conv_id)
                {
                    return;
                }
                let mut rows = loaded.messages;
                if !loaded.turn_running && loaded.turn_unanswered {
                    rows.push(crate::components::chat_submission::unanswered_turn_note());
                }
                let _ = set_if_alive(&mut targets.messages, rows);
                match chat_recovery::decide_after_disconnect(loaded.turn_running, attempt) {
                    chat_recovery::DisconnectAction::Reattach {
                        next_attempt,
                        delay_ms,
                    } => {
                        let _ = set_if_alive(&mut targets.sending, true);
                        sleep_ms(delay_ms).await;
                        if current_stream_gen() != expected_gen
                            || current_open_conv_id(targets).as_deref() != Some(conv_id)
                        {
                            return;
                        }
                        attach_stream_attempt(
                            api_base,
                            conv_id,
                            targets,
                            api_base_for_title,
                            next_attempt,
                        );
                        return;
                    }
                    chat_recovery::DisconnectAction::PollAfter { delay_ms } => {
                        let _ = set_if_alive(&mut targets.sending, true);
                        sleep_ms(delay_ms).await;
                        continue;
                    }
                    chat_recovery::DisconnectAction::Settle => {
                        let _ = set_if_alive(&mut targets.sending, false);
                        return;
                    }
                }
            }
        }
    }
}

fn start_watchdog(
    stream_gen: u64,
    api_base: String,
    api_base_for_title: String,
    reconcile: Option<String>,
    targets: StreamTargets,
) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    stop_watchdog();
    let Some(window) = web_sys::window() else {
        return;
    };
    let cb = Closure::<dyn FnMut()>::new(move || {
        if current_stream_gen() != stream_gen || !has_live_stream() {
            stop_watchdog();
            return;
        }
        let last_activity = LAST_ACTIVITY_MS.with(std::cell::Cell::get);
        let now_ms = js_sys::Date::now();
        if !chat_recovery::is_stream_stalled(last_activity, now_ms, chat_recovery::STALL_TIMEOUT_MS)
        {
            return;
        }
        let live_session = read_optional_id(targets.session);
        let conv_id =
            chat_recovery::reconcile_conversation_id(reconcile.as_deref(), live_session.as_deref());
        let attempt = CURRENT_ATTEMPT.with(std::cell::Cell::get);
        close_current_stream();
        let next_gen = current_stream_gen();
        let Some(conv_id) = conv_id else {
            return;
        };
        let base = api_base.clone();
        let title_base = api_base_for_title.clone();
        wasm_bindgen_futures::spawn_local(async move {
            reconcile_conversation(&base, &conv_id, targets, &title_base, attempt, next_gen).await;
        });
    });
    if let Ok(interval_id) = window.set_interval_with_callback_and_timeout_and_arguments_0(
        cb.as_ref().unchecked_ref(),
        chat_recovery::WATCHDOG_INTERVAL_MS,
    ) {
        WATCHDOG.with(|cell| {
            *cell.borrow_mut() = Some(WatchdogHandle {
                window,
                interval_id,
                _cb: cb,
            });
        });
    }
}

/// Open an SSE connection at `url` and wire it into `targets`. Shared by the send path and the
/// reattach path, so a turn renders identically however this client came to be watching it.
fn connect_stream(
    url: &str,
    api_base: &str,
    targets: StreamTargets,
    api_base_for_title: &str,
    options: ConnectOptions,
) {
    let ConnectOptions {
        opened_incognito,
        reconcile,
        pending_project,
        attempt,
    } = options;
    let StreamTargets {
        mut messages,
        mut sending,
        mut session,
        mut active_conv_id,
        mut should_set_title,
        mut ghost_session,
        mut follow,
        list_epoch,
    } = targets;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{EventSource, MessageEvent};

    // Tear down any previous stream and watchdog before opening the new EventSource.
    close_current_stream();
    let stream_gen = current_stream_gen();
    CURRENT_ATTEMPT.with(|a| a.set(attempt));
    note_stream_activity(false);

    let ghost_base = api_base.to_string();
    let source = match EventSource::new(url) {
        Ok(s) => Rc::new(s),
        Err(_) => {
            sending.set(false);
            return;
        }
    };
    CURRENT_SOURCE.with(|cell| {
        *cell.borrow_mut() = Some(source.clone());
    });
    start_watchdog(
        stream_gen,
        api_base.to_string(),
        api_base_for_title.to_string(),
        reconcile.clone(),
        targets,
    );

    // heartbeat -> server-sent liveness pulse while a long tool call or thinking step is quiet.
    {
        let on_heartbeat = Closure::<dyn FnMut(MessageEvent)>::new(move |_e: MessageEvent| {
            note_stream_activity(true);
        });
        let _ = source
            .add_event_listener_with_callback("heartbeat", on_heartbeat.as_ref().unchecked_ref());
        on_heartbeat.forget();
    }

    // session -> record it, and (for a normal chat) set active_conv_id so the sidebar highlights it.
    {
        let on_session = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            note_stream_activity(false);
            if let Some(data) = e.data().as_string()
                && !data.is_empty()
            {
                session.set(Some(data.clone()));
                // The conversation this turn is in. The refresh at the end of the turn is
                // for it, and it must not take the bottom back from a reader who scrolled
                // up while the reply streamed.
                follow.write().note_sent_conversation(&data);
                if opened_incognito {
                    // Recorded as the ghost instead of the active conversation: it is not in the
                    // sidebar to be highlighted, and this is the id the teardown paths need. The
                    // `pagehide` mirror is set here too — this is the first moment there is anything
                    // to discard.
                    crate::components::incognito::remember(&ghost_base, &data);
                    ghost_session.set(Some(data));
                } else {
                    active_conv_id.set(Some(data));
                }
            }
        });
        let _ =
            source.add_event_listener_with_callback("session", on_session.as_ref().unchecked_ref());
        on_session.forget();
    }

    // token -> append delta to the last assistant message, creating one on first sight.
    {
        let on_token = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            note_stream_activity(true);
            if let Some(data) = e.data().as_string() {
                messages.with_mut(|m| match m.last_mut() {
                    Some(last) if last.role == "assistant" => {
                        chat_reasoning::append_token(last, &data);
                    }
                    _ => {
                        let mut created = ChatMsg::new_assistant(String::new());
                        chat_reasoning::append_token(&mut created, &data);
                        m.push(created);
                    }
                });
            }
        });
        let _ = source.add_event_listener_with_callback("token", on_token.as_ref().unchecked_ref());
        on_token.forget();
    }

    // tool_started -> append a pending ThinkingStep to the last assistant message (creating one if
    // needed). Payload decoding goes through the shared converged vocabulary
    // (chat_client_contract::SessionEvent — same decoder as the TUI/CLI).
    {
        let on_tool = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            note_stream_activity(true);
            if let Some(data) = e.data().as_string()
                && let Ok(chat_client_contract::SessionEvent {
                    kind: chat_client_contract::SessionEventKind::ToolStarted { name, args_preview },
                    ..
                }) = chat_client_contract::SessionEvent::from_sse_data("tool_started", &data)
            {
                let clean = chat_fold::clean_args(&args_preview);
                messages.with_mut(|m| match m.last_mut() {
                    Some(last) if last.role == "assistant" => {
                        last.thinking_steps.push(ThinkingStep {
                            tool_name: name,
                            tool_args: clean.clone(),
                            ok: None,
                            preview: String::new(),
                        });
                    }
                    _ => {
                        let mut msg = ChatMsg::new_assistant(String::new());
                        msg.thinking_steps.push(ThinkingStep {
                            tool_name: name,
                            tool_args: clean,
                            ok: None,
                            preview: String::new(),
                        });
                        m.push(msg);
                    }
                });
            }
        });
        let _ = source
            .add_event_listener_with_callback("tool_started", on_tool.as_ref().unchecked_ref());
        on_tool.forget();
    }

    // tool_finished -> close the pending step, and refetch the shelf when an agent was created.
    {
        let on_result = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            note_stream_activity(true);
            if let Some(data) = e.data().as_string() {
                chat_tool_events::note_tool_finished(&data, messages, list_epoch);
            }
        });
        let _ = source
            .add_event_listener_with_callback("tool_finished", on_result.as_ref().unchecked_ref());
        on_result.forget();
    }

    // session_finished -> close + stop + optionally set title.
    {
        let source_done = source.clone();
        let title_base = api_base_for_title.to_string();
        let on_done = Closure::<dyn FnMut(MessageEvent)>::new(move |_e: MessageEvent| {
            stop_watchdog();
            chat_reasoning::adopt_when_finished(title_base.clone(), session, messages);
            source_done.close();
            sending.set(false);
            CURRENT_SOURCE.with(|cell| *cell.borrow_mut() = None);

            // Skipped for incognito: a title exists to label a row in the sidebar, and an incognito
            // session has no row. Naming it would only mean sending the first thing the user typed
            // back over the wire for a field nobody will ever read.
            //
            // Keyed on `opened_incognito`, not the mode flag — the rule this file already states
            // elsewhere. With the mode armed but a *saved* chat open, that chat does have a row and
            // does want a title; reading the raw flag left it permanently untitled.
            if should_set_title() && !opened_incognito {
                should_set_title.set(false);
                let title_opt = messages
                    .read()
                    .iter()
                    .find(|m| m.role == "user")
                    .map(|m| truncate_title(&m.content));
                let conv_id_opt = session.read().clone();
                if let (Some(title), Some(conv_id)) = (title_opt, conv_id_opt) {
                    let base = title_base.clone();
                    let project_for_title = pending_project.clone();
                    web_sys::console::log_1(
                        &format!("[title] setting title for {}: {}", conv_id, title).into(),
                    );
                    wasm_bindgen_futures::spawn_local(async move {
                        let url = format!("{base}/api/conversations/{conv_id}");
                        let body = crate::components::project_data::title_patch_body(
                            &title,
                            project_for_title.as_deref(),
                        );
                        match crate::http::patch_json(&url, &body).await {
                            Ok(resp) => {
                                if !resp.status().is_success() {
                                    web_sys::console::log_1(
                                        &format!(
                                            "[title] PATCH failed: {} - {}",
                                            resp.status(),
                                            resp.text().await.unwrap_or_default()
                                        )
                                        .into(),
                                    );
                                }
                            }
                            Err(e) => {
                                web_sys::console::log_1(
                                    &format!("[title] PATCH error: {}", e).into(),
                                );
                            }
                        }
                    });
                } else {
                    web_sys::console::log_1(
                        &"[title] should_set_title was true but no user message or session".into(),
                    );
                }
            }
        });
        let _ = source
            .add_event_listener_with_callback("session_finished", on_done.as_ref().unchecked_ref());
        on_done.forget();
    }

    // failed -> replace in-flight message with error, close + stop. Payload is JSON {message}
    // (converged vocabulary); fall back to the raw data if it isn't.
    {
        let source_fail = source.clone();
        let on_fail = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
            let raw = e
                .data()
                .as_string()
                .unwrap_or_else(|| "stream error".into());
            let msg = match chat_client_contract::SessionEvent::from_sse_data("failed", &raw) {
                Ok(chat_client_contract::SessionEvent {
                    kind: chat_client_contract::SessionEventKind::Failed { message },
                    ..
                }) => message,
                _ => raw,
            };
            messages.with_mut(|m| m.push(ChatMsg::new_error(msg)));
            stop_watchdog();
            source_fail.close();
            sending.set(false);
            CURRENT_SOURCE.with(|cell| *cell.borrow_mut() = None);
        });
        let _ = source.add_event_listener_with_callback("failed", on_fail.as_ref().unchecked_ref());
        on_fail.forget();
    }

    // Native EventSource error (connection dropped, mobile sleep, or attach 409 after completion).
    //
    // Because daemon turns outlive the SSE connection, a drop says nothing about whether the reply
    // finished. Always reconcile against `/api/conversations/{id}`: re-attach if still running, or
    // show the durable reply if it already completed.
    {
        let source_err = source.clone();
        let reconcile_err = reconcile.clone();
        let reconcile_base = api_base.to_string();
        let reconcile_title_base = api_base_for_title.to_string();
        let on_err = Closure::<dyn FnMut(MessageEvent)>::new(move |_e: MessageEvent| {
            if current_stream_gen() != stream_gen {
                return;
            }
            let live_attempt = CURRENT_ATTEMPT.with(std::cell::Cell::get);
            stop_watchdog();
            source_err.close();
            CURRENT_SOURCE.with(|cell| *cell.borrow_mut() = None);
            let live_session = read_optional_id(session);
            let conv_id = chat_recovery::reconcile_conversation_id(
                reconcile_err.as_deref(),
                live_session.as_deref(),
            );
            let Some(conv_id) = conv_id else {
                let _ = set_if_alive(&mut sending, false);
                return;
            };
            let next_gen = next_stream_gen();
            let base = reconcile_base.clone();
            let title_base = reconcile_title_base.clone();
            wasm_bindgen_futures::spawn_local(async move {
                reconcile_conversation(
                    &base,
                    &conv_id,
                    targets,
                    &title_base,
                    live_attempt,
                    next_gen,
                )
                .await;
            });
        });
        source.set_onerror(Some(on_err.as_ref().unchecked_ref()));
        on_err.forget();
    }
}
