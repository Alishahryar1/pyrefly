/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! How the server treats messages that are queued behind each other. Most tests hold
//! the initial `workspace/configuration` response, so that the server processes the
//! messages sent before it as one burst.

use lsp_server::ErrorCode;
use lsp_server::RequestId;
use lsp_types::Uri;
use pyrefly_lsp_test::Message;
use pyrefly_lsp_test::Request;
use pyrefly_lsp_test::object_model::InitializeSettings;
use pyrefly_lsp_test::object_model::LspInteraction;
use pyrefly_lsp_test::object_model::LspInteractionArgs;
use pyrefly_lsp_test::object_model::TestTelemetry;
use pyrefly_util::fs_anyhow::write;
use serde_json::json;
use tempfile::TempDir;

use crate::test::lsp::lsp_interaction::util::start_without_initial_configuration_response;
use crate::test::util::get_test_files_root;

fn basic_interaction() -> (LspInteraction, Uri, TempDir) {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().join("basic");
    let scope_uri = Uri::from_file_path(&root).unwrap();
    let mut interaction = LspInteraction::new();
    interaction.set_root(root);
    (interaction, scope_uri, test_files_root)
}

// bug = "A request is dropped because an unrelated file was opened after it."
#[test]
fn test_unrelated_did_open_drops_queued_request() {
    let (interaction, scope_uri, _root) = basic_interaction();
    let configuration = start_without_initial_configuration_response(&interaction, &scope_uri);

    interaction.client.did_open("foo.py");
    let folding_range = interaction.client.folding_range("foo.py");
    interaction.client.did_open("bar.py");
    configuration.send_configuration_response(json!([{}]));

    folding_range
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    interaction.shutdown().unwrap();
}

// bug = "A request is dropped because an unrelated file was closed after it."
#[test]
fn test_unrelated_did_close_drops_queued_request() {
    let (interaction, scope_uri, _root) = basic_interaction();
    let configuration = start_without_initial_configuration_response(&interaction, &scope_uri);

    interaction.client.did_open("foo.py");
    interaction.client.did_open("bar.py");
    let folding_range = interaction.client.folding_range("foo.py");
    interaction.client.did_close("bar.py");
    configuration.send_configuration_response(json!([{}]));

    folding_range
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    interaction.shutdown().unwrap();
}

// bug = "A request is dropped because its file was saved, although saving changes no contents."
#[test]
fn test_did_save_drops_queued_request() {
    let (interaction, scope_uri, _root) = basic_interaction();
    let configuration = start_without_initial_configuration_response(&interaction, &scope_uri);

    interaction.client.did_open("foo.py");
    let hover = interaction.client.hover("foo.py", 8, 2);
    interaction.client.did_save("foo.py");
    configuration.send_configuration_response(json!([{}]));

    hover
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    interaction.shutdown().unwrap();
}

// bug = "A file opened and closed in one burst is never opened, so requests in between miss its contents."
#[test]
fn test_request_between_open_and_close_sees_open_contents() {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().to_path_buf();
    write(&root.join("baz.py"), "x = 1\n").unwrap();
    let scope_uri = Uri::from_file_path(&root).unwrap();
    let mut interaction = LspInteraction::new();
    interaction.set_root(root.clone());
    let configuration = start_without_initial_configuration_response(&interaction, &scope_uri);

    let uri = Uri::from_file_path(root.join("baz.py")).unwrap();
    interaction
        .client
        .did_open_uri(&uri, "python", "x = 1\ny = x\n");
    let definition = interaction.client.definition("baz.py", 1, 4);
    interaction.client.did_close("baz.py");
    configuration.send_configuration_response(json!([{}]));

    // The open contents define `x` on line 0, but the server never opened the file and
    // the file on disk has no line 1.
    definition.expect_response(json!(null)).unwrap();
    interaction.shutdown().unwrap();
}

// bug = "A request whose parameters fail to parse is never answered."
#[test]
fn test_malformed_request_params_get_a_response() {
    let (interaction, _scope_uri, _root) = basic_interaction();
    interaction
        .initialize(InitializeSettings::default())
        .unwrap();

    interaction.client.did_open("foo.py");
    let malformed = RequestId::from("malformed".to_owned());
    interaction.client.send_message(Message::Request(Request {
        id: malformed.clone(),
        method: "pyrefly/textDocument/docstringRanges".to_owned(),
        params: json!({"foo": 1}),
        activity_key: None,
    }));
    let hover = interaction.client.hover("foo.py", 8, 2);

    // The server answers requests in order, so a response to the malformed request
    // would arrive before the hover response.
    let hover_id = hover.id().clone();
    let malformed_answered = interaction
        .client
        .expect_message("hover response", |msg| match msg {
            Message::Response(x) if x.id == malformed => Some(Ok(true)),
            Message::Response(x) if x.id == hover_id => Some(Ok(false)),
            _ => None,
        })
        .unwrap();
    assert!(!malformed_answered);
    interaction.shutdown().unwrap();
}

/// Telemetry records why a request was not answered, so drops by queued mutations can
/// be told apart from client cancellations.
#[test]
fn test_cancel_reason_telemetry() {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().join("basic");
    let scope_uri = Uri::from_file_path(&root).unwrap();
    let telemetry = TestTelemetry::new();
    let telemetry_events = telemetry.subscribe();
    let mut interaction = LspInteraction::new_with_args(LspInteractionArgs {
        telemetry: Box::new(telemetry),
        ..Default::default()
    });
    interaction.set_root(root);
    let configuration = start_without_initial_configuration_response(&interaction, &scope_uri);

    interaction.client.did_open("foo.py");
    let dropped = interaction.client.folding_range("foo.py");
    interaction.client.did_open("bar.py");
    let cancelled = interaction.client.hover("foo.py", 8, 2);
    interaction.client.cancel_request(cancelled.id());
    configuration.send_configuration_response(json!([{}]));

    let dropped_id = dropped.id().to_string();
    let cancelled_id = cancelled.id().to_string();
    dropped
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    cancelled
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    interaction.shutdown().unwrap();

    let reasons: Vec<_> = telemetry_events
        .try_iter()
        .filter_map(|recorded| {
            let request_id = recorded.event.request_id.clone()?;
            let reason = recorded.event.cancel_reason?;
            Some((request_id, reason.as_str()))
        })
        .collect();
    assert_eq!(
        reasons,
        vec![(dropped_id, "queued_mutation"), (cancelled_id, "client")]
    );
}
