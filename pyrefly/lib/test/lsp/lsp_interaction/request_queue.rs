/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! How the server treats messages that are queued behind each other. Most tests hold
//! the initial `workspace/configuration` response, so that the server processes the
//! messages sent before it as one burst.

use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::Receiver;
use crossbeam_channel::Sender;
use lsp_server::ErrorCode;
use lsp_server::RequestId;
use lsp_types::Range;
use lsp_types::SymbolInformation;
use lsp_types::Uri;
use pyrefly_lsp_test::Message;
use pyrefly_lsp_test::Request;
use pyrefly_lsp_test::object_model::ExternalProvider;
use pyrefly_lsp_test::object_model::InitializeSettings;
use pyrefly_lsp_test::object_model::LspInteraction;
use pyrefly_lsp_test::object_model::LspInteractionArgs;
use pyrefly_lsp_test::object_model::TestTelemetry;
use pyrefly_util::fs_anyhow::write;
use pyrefly_util::telemetry::SubTaskTelemetry;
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

/// A request whose parameters fail to parse is answered with `InvalidParams`.
#[test]
fn test_malformed_request_params_get_a_response() {
    let (interaction, _scope_uri, _root) = basic_interaction();
    interaction
        .initialize(InitializeSettings::default())
        .unwrap();

    for method in [
        "pyrefly/textDocument/docstringRanges",
        "pyrefly/textDocument/typeErrorDisplayStatus",
    ] {
        let id = RequestId::from(method.to_owned());
        interaction.client.send_message(Message::Request(Request {
            id: id.clone(),
            method: method.to_owned(),
            params: json!({"foo": 1}),
            activity_key: None,
        }));
        interaction
            .client
            .expect_response_error_code(id, ErrorCode::InvalidParams as i32)
            .unwrap();
    }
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
    // The cancellation is answered when it arrives, before the held burst runs.
    cancelled
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    dropped
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    // The main loop records the cancelled request when it dequeues it, which can be
    // after the client has its answer.
    let mut reasons = Vec::new();
    while reasons.len() < 2 {
        let recorded = telemetry_events
            .recv_timeout(Duration::from_secs(60))
            .unwrap();
        if let (Some(request_id), Some(reason)) = (
            recorded.event.request_id.clone(),
            recorded.event.cancel_reason,
        ) {
            reasons.push((request_id, reason.as_str()));
        }
    }
    assert_eq!(
        reasons,
        vec![(dropped_id, "queued_mutation"), (cancelled_id, "client")]
    );
    interaction.shutdown().unwrap();
}

/// Blocks the external symbol search until the test releases it.
struct BlockingSymbols {
    started: Sender<()>,
    release: Receiver<()>,
}

impl ExternalProvider for BlockingSymbols {
    fn find_references(
        &self,
        _qualified_name: &str,
        _source_uri: &Uri,
        _timeout: Duration,
        _telemetry: Option<SubTaskTelemetry>,
    ) -> anyhow::Result<Vec<(Uri, Vec<Range>)>> {
        Ok(Vec::new())
    }

    fn workspace_symbols(
        &self,
        _query: &str,
        _workspace_uri: &Uri,
        timeout: Duration,
        _telemetry: Option<SubTaskTelemetry>,
    ) -> anyhow::Result<Vec<SymbolInformation>> {
        self.started.send(()).unwrap();
        self.release.recv_timeout(timeout).unwrap();
        Ok(Vec::new())
    }
}

/// Starts a server whose external symbol search blocks until the test sends on the
/// returned `release` channel. Returns the interaction, the `started` receiver that
/// the search signals on, and `release`.
fn blocking_symbols_interaction(
    root: &std::path::Path,
) -> (LspInteraction, Receiver<()>, Sender<()>) {
    let scope_uri = Uri::from_file_path(root).unwrap();
    let (started, started_receiver) = crossbeam_channel::unbounded();
    let (release, release_receiver) = crossbeam_channel::unbounded();
    let mut interaction = LspInteraction::new_with_external_references(
        LspInteractionArgs::default(),
        Arc::new(BlockingSymbols {
            started,
            release: release_receiver,
        }),
    );
    interaction.set_root(root.to_path_buf());
    interaction
        .initialize(InitializeSettings {
            workspace_folders: Some(vec![("test".to_owned(), scope_uri)]),
            ..Default::default()
        })
        .unwrap();
    (interaction, started_receiver, release)
}

fn hover_request(id: RequestId, root: &std::path::Path) -> Message {
    Message::Request(Request {
        id,
        method: "textDocument/hover".to_owned(),
        params: json!({
            "textDocument": { "uri": Uri::from_file_path(root.join("foo.py")).unwrap().to_string() },
            "position": { "line": 8, "character": 2 },
        }),
        activity_key: None,
    })
}

/// A cancellation is answered when it arrives, even while the main loop is still
/// running the request, and the request's own answer is then discarded.
#[test]
fn test_cancellation_of_running_request_is_answered_immediately() {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().join("basic");
    let (interaction, started, release) = blocking_symbols_interaction(&root);

    let symbols = interaction.client.send_workspace_symbol("foo");
    started.recv_timeout(Duration::from_secs(60)).unwrap();
    interaction.client.cancel_request(symbols.id());
    let symbols_id = symbols.id().clone();
    symbols
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();

    release.send(()).unwrap();
    // The server answers requests in order, so a second answer to the cancelled
    // request would arrive before the hover response.
    interaction.client.did_open("foo.py");
    let hover = interaction.client.hover("foo.py", 8, 2);
    let hover_id = hover.id().clone();
    let answered_twice = interaction
        .client
        .expect_message("hover response", |msg| match msg {
            Message::Response(x) if x.id == symbols_id => Some(Ok(true)),
            Message::Response(x) if x.id == hover_id => Some(Ok(false)),
            _ => None,
        })
        .unwrap();
    assert!(!answered_twice, "a cancelled request must be answered once");
    interaction.shutdown().unwrap();
}

/// The specifications let a client reuse the ID of a request once it is answered. No
/// client we know of does, but a reused ID must get the new request's answer, not the
/// answer of the cancelled request that is still running.
#[test]
fn test_reused_id_of_cancelled_request_gets_its_own_answer() {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().join("basic");
    let (interaction, started, release) = blocking_symbols_interaction(&root);
    interaction.client.did_open("foo.py");

    let symbols = interaction.client.send_workspace_symbol("foo");
    started.recv_timeout(Duration::from_secs(60)).unwrap();
    interaction.client.cancel_request(symbols.id());
    let reused_id = symbols.id().clone();
    symbols
        .expect_response_error_code(ErrorCode::RequestCanceled as i32)
        .unwrap();
    interaction
        .client
        .send_message(hover_request(reused_id.clone(), &root));
    release.send(()).unwrap();

    // The workspace symbol search would answer with a list; the hover answers with an
    // object.
    let result = interaction
        .client
        .expect_message("response to the reused ID", |msg| match msg {
            Message::Response(x) if x.id == reused_id => Some(Ok(x.result)),
            _ => None,
        })
        .unwrap();
    assert!(
        result
            .as_ref()
            .is_some_and(|result| result.get("contents").is_some()),
        "the reused ID should be answered by the hover, got: {result:?}"
    );

    // The server answers requests in order, so a second answer to the reused ID would
    // arrive before this response.
    let marker = interaction.client.hover("foo.py", 8, 2);
    let marker_id = marker.id().clone();
    let answered_twice = interaction
        .client
        .expect_message("marker response", |msg| match msg {
            Message::Response(x) if x.id == reused_id => Some(Ok(true)),
            Message::Response(x) if x.id == marker_id => Some(Ok(false)),
            _ => None,
        })
        .unwrap();
    assert!(!answered_twice, "the reused ID must be answered once");
    interaction.shutdown().unwrap();
}

/// A request with the ID of a request that is still unanswered is rejected, and the
/// first request still gets its own answer. No client we know of sends one.
#[test]
fn test_duplicate_id_of_unanswered_request_is_rejected() {
    let test_files_root = get_test_files_root();
    let root = test_files_root.path().join("basic");
    let (interaction, started, release) = blocking_symbols_interaction(&root);

    let symbols = interaction.client.send_workspace_symbol("foo");
    started.recv_timeout(Duration::from_secs(60)).unwrap();
    let id = symbols.id().clone();
    interaction
        .client
        .send_message(hover_request(id.clone(), &root));
    interaction
        .client
        .expect_response_error_code(id, ErrorCode::InvalidRequest as i32)
        .unwrap();

    release.send(()).unwrap();
    symbols.expect_response(json!([])).unwrap();
    interaction.shutdown().unwrap();
}
