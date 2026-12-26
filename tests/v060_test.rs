//! Hermetic tests for the endpoints and parameters added in 0.6.0.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tripo3d_sdk::params::{
    ConvertModelParams, ImageToDepthParams, PrintAutofixParams, SegmentMaskSessionParams,
    SegmentMeshParams, TextToModelParams,
};
use tripo3d_sdk::{
    depth_kind, model_version, scale_mode, segment_mask_reply, segmentation_mode,
    texture_packaging, ClientOptions, Error, Printable, TaskStatus, TripoClient,
    UsageHistoryOptions,
};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client(server: &MockServer, timeout: Duration, retries: u32) -> TripoClient {
    TripoClient::new(ClientOptions {
        api_key: Some("test-key".into()),
        base_url: Some(server.uri()),
        timeout: Some(timeout),
        retries: Some(retries),
        ..Default::default()
    })
    .unwrap()
}

fn ok(data: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "code": 0, "data": data }))
}

async fn expect_post(server: &MockServer, route: &str, body: Value, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(route))
        .and(body_json(body))
        .respond_with(response)
        .expect(1)
        .mount(server)
        .await;
}

const SECOND: Duration = Duration::from_secs(1);

#[tokio::test]
async fn new_endpoints_and_parameters_send_their_payloads() {
    let server = MockServer::start().await;
    for (route, body) in [
        (
            "/generation/image-to-depth",
            json!({ "input": "file_img", "kind": "color", "process_res": 1008 }),
        ),
        (
            "/mesh/print-autofix",
            json!({ "input": "t1", "max_size_3d_printer": 100.0, "autofix_3d_printer": true }),
        ),
        (
            "/models/convert",
            json!({ "input": "t1", "format": "FBX", "scale_mode": "height", "scale_value": 0.2,
                    "texture_packaging": "zip" }),
        ),
        (
            "/mesh/segment",
            json!({ "input": "t1", "segmentation_mode": "color", "prompt": "by color" }),
        ),
        (
            "/generation/text-to-model",
            json!({ "prompt": "cat", "model": "v3.5-20261108", "upscale": true,
                    "metadata": { "team": "art" }, "external_task_id": "order-1" }),
        ),
    ] {
        expect_post(&server, route, body, ok(json!({ "task_id": "t" }))).await;
    }
    let c = client(&server, SECOND, 0);

    c.image_to_depth(ImageToDepthParams {
        kind: Some(depth_kind::COLOR.into()),
        process_res: Some(1008),
        ..ImageToDepthParams::new("file_img")
    })
    .await
    .unwrap();
    c.print_autofix(PrintAutofixParams {
        autofix_3d_printer: Some(true),
        ..PrintAutofixParams::new("t1", 100.0)
    })
    .await
    .unwrap();
    c.convert_model(ConvertModelParams {
        scale_mode: Some(scale_mode::HEIGHT.into()),
        scale_value: Some(0.2),
        texture_packaging: Some(texture_packaging::ZIP.into()),
        ..ConvertModelParams::new("t1", "FBX")
    })
    .await
    .unwrap();
    c.segment_mesh(SegmentMeshParams {
        segmentation_mode: Some(segmentation_mode::COLOR.into()),
        prompt: Some("by color".into()),
        ..SegmentMeshParams::new("t1")
    })
    .await
    .unwrap();
    c.text_to_model(TextToModelParams {
        model: Some(model_version::H3_5.into()),
        upscale: Some(true),
        metadata: HashMap::from([("team".into(), "art".into())]),
        external_task_id: Some("order-1".into()),
        ..TextToModelParams::new("cat")
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn invalid_params_are_rejected_without_calling_the_api() {
    let server = MockServer::start().await;
    let c = client(&server, SECOND, 0);
    let convert = ConvertModelParams::new("t", "STL");
    let color = SegmentMeshParams {
        segmentation_mode: Some(segmentation_mode::COLOR.into()),
        ..SegmentMeshParams::new("t")
    };
    let errors = [
        c.convert_model(ConvertModelParams {
            scale_mode: Some(scale_mode::HEIGHT.into()),
            ..convert.clone()
        })
        .await
        .unwrap_err(),
        c.convert_model(ConvertModelParams {
            scale_mode: Some(scale_mode::HEIGHT.into()),
            scale_value: Some(1.0),
            scale_factor: Some(2.0),
            ..convert
        })
        .await
        .unwrap_err(),
        c.segment_mesh(color.clone()).await.unwrap_err(),
        c.segment_mesh(SegmentMeshParams {
            prompt: Some("x".into()),
            ref_image: Some("file_m".into()),
            ..color
        })
        .await
        .unwrap_err(),
        c.print_autofix(PrintAutofixParams::new("t", 0.0))
            .await
            .unwrap_err(),
        c.image_to_depth(ImageToDepthParams::default())
            .await
            .unwrap_err(),
        c.create_segment_mask_session(SegmentMaskSessionParams::default())
            .await
            .unwrap_err(),
        c.send_segment_mask_message("s1", " ").await.unwrap_err(),
        c.get_segment_mask_session("").await.unwrap_err(),
        c.finish_segment_mask_session("s1", Some(0))
            .await
            .unwrap_err(),
        c.get_usage_history(UsageHistoryOptions::new("2026-10-01T00:00:00Z", ""))
            .await
            .unwrap_err(),
    ];
    for err in errors {
        assert!(matches!(err, Error::InvalidArgument(_)), "{err}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn task_decodes_cost_labels_and_new_outputs() {
    let task: tripo3d_sdk::Task = serde_json::from_value(json!({
        "task_id": "t1", "type": "autofix_3d_printer", "status": "success",
        "credits_consumed": 10, "cost_amount": "0.70", "currency": "CNY",
        "files_expired": false, "files_expire_at": "2026-12-09T00:00:00Z",
        "metadata": { "team": "art" }, "external_task_id": "order-1",
        "output": {
            "printable": { "watertight": false, "non_manifold": 3, "thinwall_ratio": -1 },
            "depth_image_url": "https://cdn/d.png", "mask_version": 2,
            "normalize_scale": 0.5, "normalize_translation": [1, 2.5, 3]
        }
    }))
    .unwrap();
    assert_eq!(task.cost_amount.as_deref(), Some("0.70"));
    assert_eq!(task.files_expired, Some(false));
    assert_eq!(task.metadata.unwrap()["team"], "art");
    assert_eq!(task.external_task_id.as_deref(), Some("order-1"));
    assert!(task.extra.is_empty(), "{:?}", task.extra);

    let output = task.output.unwrap();
    assert_eq!(
        output.printable,
        Some(Printable {
            watertight: false,
            non_manifold: 3,
            thinwall_ratio: -1.0
        })
    );
    assert_eq!(output.mask_version, Some(2));
    assert_eq!(output.normalize_translation, Some([1.0, 2.5, 3.0]));
    assert!(output.extra.is_empty(), "{:?}", output.extra);
}

#[tokio::test]
async fn get_usage_history_encodes_the_window() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/account/usage/history"))
        .and(query_param("start_time", "2026-10-01T00:00:00+08:00"))
        .and(query_param("end_time", "2026-11-01T00:00:00+08:00"))
        .and(query_param("page_size", "50"))
        .and(query_param("cursor", "a+b="))
        .respond_with(ok(json!({
            "items": [{ "task_id": "t1", "type": "text_to_model", "status": "success",
                        "created_at": "x", "credits_consumed": 30, "cost_amount": "2.10",
                        "currency": "CNY", "external_task_id": "order-1" }],
            "has_more": false, "next_cursor": null
        })))
        .expect(1)
        .mount(&server)
        .await;
    let page = client(&server, SECOND, 0)
        .get_usage_history(UsageHistoryOptions {
            page_size: Some(50),
            cursor: Some("a+b=".into()),
            ..UsageHistoryOptions::new("2026-10-01T00:00:00+08:00", "2026-11-01T00:00:00+08:00")
        })
        .await
        .unwrap();
    assert!(!page.has_more && page.next_cursor.is_none());
    assert_eq!(page.items[0].cost_amount.as_deref(), Some("2.10"));
    assert_eq!(page.items[0].external_task_id.as_deref(), Some("order-1"));
}

#[tokio::test]
async fn segment_mask_session_lifecycle() {
    let server = MockServer::start().await;
    let base = "/mesh/segment-mask/sessions";
    let session = json!({
        "session_id": "s1", "status": "ready", "turn_count": 1, "max_turns": 20, "max_masks": 8,
        "final_mask_version": null, "expires_at": "x", "created_at": "y", "masks": [],
        "messages": [{ "role": "assistant", "content": "hi", "created_at": "z" }]
    });
    let result = json!({ "session_id": "s1", "task_status": "success", "mask_version": 1,
                         "masks": 1, "llm_turns": 2, "charged_credits": 23 });
    expect_post(
        &server,
        base,
        json!({ "image": "file_img", "auto_analyze": false }),
        ok(session.clone()),
    )
    .await;
    expect_post(
        &server,
        &format!("{base}/s1/messages"),
        json!({ "content": "split it" }),
        ok(json!({ "type": "mask", "assistant_reply": "ok", "mask_version": 1, "mask_url": "u" })),
    )
    .await;
    let finish = format!("{base}/s1/finish");
    expect_post(
        &server,
        &finish,
        json!({ "mask_version": 1 }),
        ok(result.clone()),
    )
    .await;
    expect_post(&server, &finish, json!({}), ok(result)).await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/s1")))
        .respond_with(ok(session))
        .expect(1)
        .mount(&server)
        .await;
    let c = client(&server, SECOND, 0);

    let session = c
        .create_segment_mask_session(SegmentMaskSessionParams {
            auto_analyze: Some(false),
            ..SegmentMaskSessionParams::new("file_img")
        })
        .await
        .unwrap();
    assert_eq!(session.messages[0].content, "hi");
    let reply = c.send_segment_mask_message("s1", "split it").await.unwrap();
    assert_eq!(reply.reply_type, segment_mask_reply::MASK);
    c.get_segment_mask_session("s1").await.unwrap();
    let result = c
        .finish_segment_mask_session("s1", reply.mask_version)
        .await
        .unwrap();
    assert_eq!(result.task_status, TaskStatus::Success);
    assert_eq!(result.charged_credits, 23.0);
    c.finish_segment_mask_session("s1", None).await.unwrap();
}

async fn stream(events: &str) -> (tripo3d_sdk::Result<Option<u32>>, Vec<String>) {
    let server = MockServer::start().await;
    expect_post(
        &server,
        "/mesh/segment-mask/sessions/s1/messages",
        json!({ "content": "go", "stream": true }),
        ResponseTemplate::new(200).set_body_raw(events, "text/event-stream; charset=utf-8"),
    )
    .await;
    let mut progress = Vec::new();
    let reply = client(&server, SECOND, 0)
        .send_segment_mask_message_with_progress("s1", "go", |text| progress.push(text.to_string()))
        .await;
    (reply.map(|r| r.mask_version), progress)
}

#[tokio::test]
async fn segment_mask_messages_stream_progress() {
    let (reply, progress) = stream(concat!(
        "event: progress\r\ndata: {\"type\":\"progress\",\"assistant_reply\":\"绘制中\"}\r\n\r\n: ping\n\n",
        "event: mask\ndata: {\"type\":\"mask\",\"assistant_reply\":\"ok\",\"mask_version\":2}\n\n",
    ))
    .await;
    assert_eq!(reply.unwrap(), Some(2));
    assert_eq!(progress, ["绘制中"]);
}

#[tokio::test]
async fn segment_mask_messages_report_stream_failures() {
    let (reply, _) = stream(
        "event: error\ndata: {\"type\":\"error\",\"code\":1008,\"message\":\"unavailable\"}\n\n",
    )
    .await;
    assert!(matches!(reply, Err(Error::Api { code: 1008, .. })));

    let (reply, _) = stream("event: progress\ndata: {\"type\":\"progress\"}\n\n").await;
    assert!(matches!(
        reply,
        Err(Error::Request {
            indeterminate: true,
            ..
        })
    ));
}

#[tokio::test]
async fn messages_are_not_replayed_after_a_502_but_finishing_is() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let c = client(&server, SECOND, 1);
    c.send_segment_mask_message("s1", "go").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    c.finish_segment_mask_session("s1", None).await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn messages_outlast_a_short_client_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ok(json!({ "type": "reply", "assistant_reply": "hi" }))
                .set_delay(Duration::from_millis(300)),
        )
        .mount(&server)
        .await;
    let reply = client(&server, Duration::from_millis(50), 0)
        .send_segment_mask_message("s1", "go")
        .await
        .unwrap();
    assert_eq!(reply.assistant_reply, "hi");
}
