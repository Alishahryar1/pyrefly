/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Tests for `$/cancelRequest` on type server requests.

use std::time::Duration;
use std::time::Instant;

use lsp_server::ErrorCode;
use lsp_server::RequestId;
use pyrefly_lsp_test::object_model::TestTelemetry;
use serde_json::json;
use tempfile::TempDir;

use crate::lsp::non_wasm::protocol::Message;
use crate::lsp::non_wasm::protocol::Notification;
use crate::lsp::non_wasm::protocol::Request;
use crate::lsp::non_wasm::protocol::Response;
use crate::test::tsp::tsp_interaction::object_model::InitializeSettings;
use crate::test::tsp::tsp_interaction::object_model::TspInteraction;
use crate::test::tsp::tsp_interaction::object_model::write_pyproject;

/// A type server request that is cancelled while it waits is answered as cancelled,
/// exactly once, and the server does not compute it.
#[test]
fn test_cancelled_request_is_answered_as_cancelled_and_not_computed() {
    let temp_dir = TempDir::new().unwrap();
    write_pyproject(temp_dir.path());
    let telemetry = TestTelemetry::new();
    let events = telemetry.subscribe();
    let mut tsp = TspInteraction::with_telemetry(telemetry);
    tsp.set_root(temp_dir.path().to_path_buf());
    let settings = InitializeSettings {
        configuration: Some(None),
        ..Default::default()
    };
    tsp.server
        .send_initialize(tsp.server.get_initialize_params(&settings));
    tsp.client.expect_any_message();
    tsp.server.send_initialized();
    // The server holds requests until it has the initial configuration, so the
    // cancellation arrives while the request waits.
    let Message::Request(configuration) = tsp.client.receive_any_message() else {
        panic!("Expected the initial workspace/configuration request");
    };

    let cancelled = RequestId::from(2);
    let request = |id: &RequestId| {
        Message::Request(Request {
            id: id.clone(),
            method: "typeServer/getSupportedProtocolVersion".to_owned(),
            params: json!(null),
            activity_key: None,
        })
    };
    tsp.server.send_message(request(&cancelled));
    tsp.server.send_message(Message::Notification(Notification {
        method: "$/cancelRequest".to_owned(),
        params: json!({"id": 2}),
        activity_key: None,
    }));
    tsp.server.send_message(Message::Response(Response {
        id: configuration.id,
        result: Some(json!([{}])),
        error: None,
    }));
    let response = tsp.client.receive_response_skip_notifications();
    assert_eq!(response.id, cancelled);
    assert_eq!(
        response.error.map(|error| error.code),
        Some(ErrorCode::RequestCanceled as i32)
    );

    // The server answers requests in order, so a second answer to the cancelled
    // request would arrive before this one.
    let later = RequestId::from(3);
    tsp.server.send_message(request(&later));
    assert_eq!(tsp.client.receive_response_skip_notifications().id, later);

    let deadline = Instant::now() + Duration::from_secs(60);
    let skipped = loop {
        let recorded = events.recv_deadline(deadline).unwrap();
        if recorded.event.request_id.as_deref() == Some("2")
            && let Some(reason) = recorded.event.cancel_reason
        {
            break reason.as_str();
        }
    };
    assert_eq!(skipped, "client", "the cancelled request should not run");
    tsp.shutdown();
}
