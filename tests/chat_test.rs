//! Hermetic tests for the chat endpoints.

use serde_json::{json, Value};
use std::time::Duration;
use tripo3d_sdk::{
    chat_error, ChatCompletion, ChatCompletionParams, ChatContentPart, ChatMessage, ChatTool,
    ChatToolCall, ClientOptions, Error, Result, TripoClient,
};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PATH: &str = "/openai/chat/completions";

fn client(server: &MockServer) -> TripoClient {
    TripoClient::new(ClientOptions {
        api_key: Some("k".into()),
        base_url: Some(server.uri()),
        // Shorter than the delay in the timeout test.
        timeout: Some(Duration::from_millis(200)),
        retries: Some(1),
        ..Default::default()
    })
    .unwrap()
}

fn params() -> ChatCompletionParams {
    ChatCompletionParams::new("m", vec![ChatMessage::user("hi")])
}

fn reply() -> Value {
    json!({
        "id": "c1", "created": 7, "model": "m", "object": "chat.completion",
        "choices": [{ "index": 0, "finish_reason": "stop",
            "message": { "role": "assistant", "content": "Hi", "reasoning_content": "think" } }],
        "usage": { "prompt_tokens": 9, "completion_tokens": 2, "total_tokens": 11,
            "prompt_tokens_details": { "cached_tokens": 4 },
            "completion_tokens_details": { "reasoning_tokens": 1 } }
    })
}

#[tokio::test]
async fn create_chat_completion_sends_params_and_outlasts_the_client_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(PATH))
        .and(body_json(json!({
            "model": "m", "max_completion_tokens": 64, "tool_choice": "auto",
            "tools": [{ "type": "function", "function":
                { "name": "f", "description": "d", "parameters": { "type": "object" } } }],
            "messages": [
                { "role": "user", "content": [
                    { "type": "text", "text": "see" },
                    { "type": "image_url", "image_url": { "url": "https://x/a.png" } },
                    { "type": "file", "file":
                        { "filename": "a.pdf", "file_data": "data:application/pdf;base64,AA==" } }] },
                { "role": "assistant", "content": null, "reasoning_content": "why", "tool_calls":
                    [{ "id": "k", "type": "function", "function": { "name": "f", "arguments": "{}" } }] },
                { "role": "tool", "content": "42", "tool_call_id": "k" }
            ]
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(reply())
                .insert_header("X-Tripo-Task-Id", "t1")
                .set_delay(Duration::from_millis(400)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let mut call = ChatToolCall {
        id: "k".into(),
        call_type: "function".into(),
        ..Default::default()
    };
    call.function.name = "f".into();
    call.function.arguments = "{}".into();
    let result = client(&server)
        .create_chat_completion(ChatCompletionParams {
            max_completion_tokens: Some(64),
            tool_choice: Some("auto".into()),
            tools: vec![ChatTool::function("f", "d", json!({ "type": "object" }))],
            extra: [("stream".to_string(), json!(true))].into(),
            ..ChatCompletionParams::new(
                "m",
                vec![
                    ChatMessage::user(vec![
                        ChatContentPart::text("see"),
                        ChatContentPart::image("https://x/a.png"),
                        ChatContentPart::file("a.pdf", "data:application/pdf;base64,AA=="),
                    ]),
                    ChatMessage {
                        role: "assistant".into(),
                        reasoning_content: Some("why".into()),
                        tool_calls: vec![call],
                        ..Default::default()
                    },
                    ChatMessage::tool("k", "42"),
                ],
            )
        })
        .await
        .unwrap();
    assert_eq!(result.text(), "Hi");
    assert_eq!(result.task_id.as_deref(), Some("t1"));
    let usage = result.usage.unwrap();
    assert_eq!(usage.prompt_tokens_details.cached_tokens, 4);
    assert_eq!(usage.completion_tokens_details.reasoning_tokens, 1);
}

async fn stream(events: String) -> (Result<ChatCompletion>, String, usize) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(PATH))
        .and(body_json(json!({
            "model": "m", "messages": [{ "role": "user", "content": "hi" }],
            "stream": true, "stream_options": { "include_usage": true }
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Tripo-Task-Id", "t1")
                .set_body_raw(events, "text/event-stream;charset=UTF-8"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let (mut text, mut chunks) = (String::new(), 0);
    let result = client(&server)
        .stream_chat_completion(params(), |chunk| {
            text.push_str(chunk.text());
            chunks += 1;
        })
        .await;
    (result, text, chunks)
}

#[tokio::test]
async fn stream_chat_completion_assembles_the_reply() {
    let chunk = |choice: Value| {
        let data = json!({ "id": "c1", "created": 7, "model": "m", "choices": [choice] });
        format!("data: {data}\n\n")
    };
    let delta = |delta: Value| chunk(json!({ "index": 0, "delta": delta }));
    // Like the real server: a comment, a doubled blank line, and no blank
    // line after [DONE].
    let events = [
        ": keep-alive\n\n".to_string(),
        delta(json!({ "role": "assistant", "reasoning_content": "th" })),
        delta(json!({ "reasoning_content": "ink", "content": "你" })),
        delta(json!({ "content": "好" })),
        delta(json!({ "tool_calls": [{ "index": 0, "id": "a", "type": "function", "function": { "name": "f", "arguments": "" } }] })),
        delta(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"n\":" } }] })),
        delta(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "1}" } },
            { "index": 1, "id": "b", "function": { "name": "g", "arguments": "{}" } }] })),
        chunk(json!({ "index": 0, "finish_reason": "tool_calls", "delta": {} })),
        "\n".to_string(),
        format!("data: {}\n\n", json!({ "id": "c1", "created": 7, "model": "m", "choices": [],
            "usage": { "prompt_tokens": 9, "completion_tokens": 2, "total_tokens": 11 } })),
    ]
    .concat();
    for done in ["data: [DONE]\n", "data: [DONE]"] {
        let (result, text, chunks) = stream(format!("{events}{done}")).await;
        let result = result.unwrap();
        assert_eq!((text.as_str(), chunks), ("你好", 8));
        assert_eq!(result.text(), "你好");
        assert_eq!(result.id, "c1");
        assert_eq!(result.task_id.as_deref(), Some("t1"));
        assert_eq!(result.usage.as_ref().unwrap().total_tokens, 11);
        let choice = &result.choices[0];
        assert_eq!(choice.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(
            serde_json::to_value(&choice.message).unwrap(),
            json!({
                "role": "assistant", "content": "你好", "reasoning_content": "think",
                "tool_calls": [
                    { "id": "a", "type": "function", "function": { "name": "f", "arguments": "{\"n\":1}" } },
                    { "id": "b", "type": "function", "function": { "name": "g", "arguments": "{}" } }
                ]
            })
        );
    }
}

#[tokio::test]
async fn stream_chat_completion_reports_failures() {
    let (result, ..) =
        stream("data: {\"error\":{\"message\":\"boom\",\"code\":\"upstream_error\"}}\n\n".into())
            .await;
    assert!(
        matches!(&result, Err(Error::Chat { code: Some(c), status: Some(200), .. }) if c == chat_error::UPSTREAM),
        "{result:?}"
    );
    let (result, ..) = stream("data: {\"id\":\"c\",\"choices\":[]}\n\n".into()).await;
    assert!(matches!(
        result,
        Err(Error::Request {
            indeterminate: true,
            ..
        })
    ));
}

async fn fail_with(response: ResponseTemplate) -> (Error, usize) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(response)
        .mount(&server)
        .await;
    let err = client(&server)
        .create_chat_completion(params())
        .await
        .unwrap_err();
    (err, server.received_requests().await.unwrap().len())
}

#[tokio::test]
async fn chat_errors_are_typed_and_retried_only_when_it_helps() {
    for (status, error, expected_calls) in [
        (
            429,
            json!({ "code": "rate_limit_exceeded", "message": "slow" }),
            2,
        ),
        (
            429,
            json!({ "code": "insufficient_quota", "message": "empty" }),
            1,
        ),
        (
            502,
            json!({ "code": "upstream_error", "message": "bad" }),
            1,
        ),
        (
            400,
            json!({ "type": "invalid_request_error", "param": "metadata", "message": "no" }),
            1,
        ),
    ] {
        let (err, calls) = fail_with(
            ResponseTemplate::new(status)
                .insert_header("Retry-After", "0")
                .insert_header("X-Request-Id", "r1")
                .set_body_json(json!({ "error": error })),
        )
        .await;
        let Error::Chat {
            code,
            param,
            status: got,
            request_id,
            ..
        } = err
        else {
            panic!("expected Error::Chat, got {err}");
        };
        assert_eq!(code.as_deref(), error["code"].as_str());
        assert_eq!(param.as_deref(), error["param"].as_str());
        assert_eq!(got, Some(status));
        assert_eq!(request_id.as_deref(), Some("r1"));
        assert_eq!(calls, expected_calls, "{error}");
    }
    // A bare 502 from a proxy says nothing about billing.
    let (err, _) = fail_with(ResponseTemplate::new(502)).await;
    assert!(matches!(
        err,
        Error::Request {
            indeterminate: true,
            ..
        }
    ));
    // Errors raised before the chat handler use the regular envelope.
    let envelope = json!({ "code": 4001, "message": "No endpoint found" });
    let (err, _) = fail_with(ResponseTemplate::new(404).set_body_json(envelope)).await;
    assert!(matches!(err, Error::Api { code: 4001, .. }), "{err}");
}

#[tokio::test]
async fn list_chat_models_and_local_validation() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/openai/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{ "id": "gpt-4.1-mini", "object": "model", "created": 1, "owned_by": "openai" }]
        })))
        .mount(&server)
        .await;
    let c = client(&server);
    let models = c.list_chat_models().await.unwrap();
    assert_eq!(models[0].id, "gpt-4.1-mini");
    assert_eq!(models[0].owned_by, "openai");

    let no_model = ChatCompletionParams::new("", vec![ChatMessage::user("hi")]);
    let no_messages = ChatCompletionParams::new("m", vec![]);
    for p in [no_model, no_messages] {
        let err = c.create_chat_completion(p.clone()).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));
        let err = c.stream_chat_completion(p, |_| {}).await.unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}
