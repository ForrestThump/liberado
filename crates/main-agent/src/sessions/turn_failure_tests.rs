//! A failed turn writes one short note and emits that same sentence.

use super::super::turn_failure::{TURN_ERROR_AUTHOR, public_turn_failure};
use super::super::*;
use super::test_fixtures::*;
use liberado_executor::AgentEvent;

const TOKEN: &str = "123456789:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";

fn transport_with_token() -> SessionError {
    SessionError::Exec(ExecError::Provider(ProviderError::Transport(format!(
        "https://api.telegram.org/bot{TOKEN}/getUpdates"
    ))))
}

#[test]
fn the_public_sentence_does_not_echo_the_cause() {
    let transport = public_turn_failure(&transport_with_token());
    assert_eq!(
        transport,
        "The model provider failed before it could reply."
    );
    assert!(!transport.contains(TOKEN), "{transport}");

    let unknown = SessionError::Exec(ExecError::Provider(ProviderError::InvalidRequest(format!(
        "unknown model '{TOKEN}'"
    ))));
    let unknown_text = public_turn_failure(&unknown);
    assert_eq!(
        unknown_text,
        "The model rejected this request. Check the model name and try again."
    );
    assert!(!unknown_text.contains("AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw"));

    let internal = SessionError::Exec(ExecError::Internal("tool crashed"));
    assert_eq!(
        public_turn_failure(&internal),
        "This turn failed before it could finish."
    );
}

struct FailingSessions {
    sessions: Arc<ChatSessions>,
    _dir: tempfile::TempDir,
}

async fn sessions_that_fail(error: ProviderError) -> FailingSessions {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SessionStore::open(dir.path()).await);
    let provider = Arc::new(MockProvider::new("mock"));
    provider.push_error(error);
    let executor = Executor::new(provider, Budget::default());
    FailingSessions {
        sessions: Arc::new(ChatSessions::new(
            store,
            executor,
            Arc::new(no_tools_runtime()),
        )),
        _dir: dir,
    }
}

async fn wait_for_error(rx: &mut tokio::sync::broadcast::Receiver<AgentEvent>) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match rx.recv().await {
                Ok(AgentEvent::Error(message)) => return message,
                Ok(_) => continue,
                Err(error) => panic!("turn channel ended before the error event: {error}"),
            }
        }
    })
    .await
    .expect("the failed turn emits an error event")
}

#[tokio::test]
async fn a_provider_failure_is_persisted_and_emitted_without_the_secret() {
    let failing = sessions_that_fail(ProviderError::Transport(format!(
        "https://api.telegram.org/bot{TOKEN}/getUpdates"
    )))
    .await;
    let sessions = &failing.sessions;
    let id = sessions.create(None).await.unwrap();
    let (_replay, mut rx) = sessions.start_or_attach(id, "hello");

    let emitted = wait_for_error(&mut rx).await;
    assert_eq!(emitted, "The model provider failed before it could reply.");
    assert!(!emitted.contains(TOKEN), "{emitted}");

    let retired = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while sessions.turn_running(id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        retired.is_ok(),
        "the running entry is retired after the failure"
    );
    assert!(
        !sessions.last_turn_unanswered(id).await,
        "an error note is a reply, so the turn is not unanswered"
    );

    let nodes = sessions.history_nodes(id).await.unwrap();
    let note = nodes
        .iter()
        .find(|node| matches!(&node.author, Author::Named(name) if name == TURN_ERROR_AUTHOR))
        .expect("the failure note is on the transcript");
    assert_eq!(note.message.content, emitted);
    assert!(
        !note
            .message
            .content
            .contains("AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw")
    );
}

#[tokio::test]
async fn an_unknown_model_persists_the_rejection_sentence() {
    let failing = sessions_that_fail(ProviderError::InvalidRequest(format!(
        "unknown model '{TOKEN}'"
    )))
    .await;
    let sessions = &failing.sessions;
    let id = sessions.create(None).await.unwrap();
    let result = sessions.turn(id, "hello").await.unwrap_err();
    assert_eq!(
        public_turn_failure(&result),
        "The model rejected this request. Check the model name and try again."
    );
    let nodes = sessions.history_nodes(id).await.unwrap();
    let note = nodes
        .iter()
        .find(|node| matches!(&node.author, Author::Named(name) if name == TURN_ERROR_AUTHOR))
        .expect("the failure note is on the transcript");
    assert_eq!(
        note.message.content,
        "The model rejected this request. Model 'mock'. Check the model name and try again."
    );
    assert!(
        !note.message.content.contains(TOKEN),
        "the note must not copy the provider body: {}",
        note.message.content
    );
}

#[tokio::test]
async fn a_rejected_model_names_the_profile_and_the_model() {
    let failing = sessions_that_fail(ProviderError::InvalidRequest(format!(
        "unknown model 'deepseek/deepseek-v4-flash' {TOKEN}"
    )))
    .await;
    let sessions = &failing.sessions;
    let id = sessions
        .create_with_grant(
            None,
            liberado_session::SessionGrant {
                profile: Some("budget-bot".into()),
                model: Some("deepseek/deepseek-v4-flash".into()),
                ..liberado_session::SessionGrant::default()
            },
        )
        .await
        .unwrap();
    let (_replay, mut rx) = sessions.start_or_attach(id, "hello");
    let emitted = wait_for_error(&mut rx).await;
    assert_eq!(
        emitted,
        "The model rejected this request. Profile 'budget-bot', model \
         'deepseek/deepseek-v4-flash'. Check the model name and try again."
    );
    assert!(!emitted.contains(TOKEN), "{emitted}");

    let retired = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while sessions.turn_running(id) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        retired.is_ok(),
        "the running entry is retired after the failure"
    );

    let nodes = sessions.history_nodes(id).await.unwrap();
    let note = nodes
        .iter()
        .find(|node| matches!(&node.author, Author::Named(name) if name == TURN_ERROR_AUTHOR))
        .expect("the failure note is on the transcript");
    assert_eq!(note.message.content, emitted);
}

#[tokio::test]
async fn failed_turns_are_stripped_from_next_model_request_but_kept_in_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SessionStore::open(dir.path()).await);
    let provider = Arc::new(MockProvider::new("mock"));
    provider.push(CompletionResponse::text("Hi there."));
    provider.push_error(ProviderError::RateLimited);
    provider.push(CompletionResponse::text("You have 2 open tasks."));
    let executor = Executor::new(provider.clone(), Budget::default());
    let sessions = ChatSessions::new(store, executor, Arc::new(no_tools_runtime()));

    let id = sessions.create(None).await.unwrap();
    assert_eq!(sessions.turn(id, "hello").await.unwrap(), "Hi there.");
    assert!(
        sessions
            .turn(id, "What open tasks do I have?")
            .await
            .is_err()
    );
    assert_eq!(
        sessions
            .turn(id, "What open tasks do I have?")
            .await
            .unwrap(),
        "You have 2 open tasks."
    );

    // The retry request must carry Turn 1 + the retried prompt only — never the failed prompt or
    // the synthetic rate-limit error note.
    let retry_req = &provider.received_requests()[2];
    let roles_and_text: Vec<(Role, &str)> = retry_req
        .messages
        .iter()
        .filter(|m| m.role != Role::System)
        .map(|m| (m.role, m.content.as_str()))
        .collect();
    assert_eq!(
        roles_and_text,
        vec![
            (Role::User, "hello"),
            (Role::Assistant, "Hi there."),
            (Role::User, "What open tasks do I have?"),
        ]
    );
    assert!(
        !retry_req
            .messages
            .iter()
            .any(|m| m.content.contains("rate limited")),
        "error note must not enter model context"
    );

    // Durable history still retains the failed prompt and error note so the UI shows what happened.
    let nodes = sessions.history_nodes(id).await.unwrap();
    assert!(
        nodes
            .iter()
            .any(|n| matches!(&n.author, Author::Named(name) if name == TURN_ERROR_AUTHOR)),
        "error note must stay in durable history"
    );
    assert_eq!(
        nodes
            .iter()
            .filter(|n| matches!(n.author, Author::User)
                && n.message.content == "What open tasks do I have?")
            .count(),
        2,
        "both user attempts remain in durable history"
    );
}

#[test]
fn strip_failed_turns_drops_partial_tool_steps_without_touching_completed_turns() {
    use liberado_conversation_store::MessageNode;
    use liberado_provider::ToolInvocation;
    use serde_json::json;

    let conv_id = Ulid::new();
    let make = |author: Author, message: Message| MessageNode {
        id: Ulid::new(),
        conversation_id: conv_id,
        parent_id: None,
        author,
        message,
        model: None,
        reasoning: None,
        created_at: liberado_common::UtcStamp::now(),
    };

    let mut tool_call_msg = Message::assistant("");
    tool_call_msg.tool_calls.push(ToolInvocation {
        id: "call_1".into(),
        name: "life_list_tasks".into(),
        arguments: json!({}),
    });

    let nodes = vec![
        make(Author::System, Message::system("sys")),
        make(Author::User, Message::user("first")),
        make(Author::Assistant, Message::assistant("done")),
        make(Author::User, Message::user("partial failed")),
        make(Author::Assistant, tool_call_msg),
        make(Author::Tool, Message::tool_result("call_1", "[]")),
        make(
            Author::Named(TURN_ERROR_AUTHOR.into()),
            Message::assistant("The model is rate limited."),
        ),
        make(Author::User, Message::user("retry")),
    ];

    let stripped = super::super::turn_failure::strip_failed_turns(nodes);
    let summary: Vec<(&str, &str)> = stripped
        .iter()
        .map(|n| {
            let tag = match n.author {
                Author::System => "sys",
                Author::User => "user",
                Author::Assistant => "asst",
                Author::Tool => "tool",
                Author::Named(_) => "named",
            };
            (tag, n.message.content.as_str())
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("sys", "sys"),
            ("user", "first"),
            ("asst", "done"),
            ("user", "retry"),
        ]
    );
}
