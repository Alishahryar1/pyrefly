/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! LSP requests that the server answers from a background queue.

use lsp_server::RequestId;
use lsp_types::Uri;
use serde_json::json;
use tempfile::TempDir;

use crate::lsp::non_wasm::protocol::Message;
use crate::lsp::non_wasm::protocol::Request;
use crate::test::tsp::tsp_interaction::object_model::TspInteraction;
use crate::test::tsp::tsp_interaction::object_model::write_pyproject;

/// Find-references runs on its own queue, which the type server must run too.
#[test]
fn test_references_get_a_response() {
    let temp_dir = TempDir::new().unwrap();
    write_pyproject(temp_dir.path());
    std::fs::write(temp_dir.path().join("main.py"), "def foo(): pass\nfoo()\n").unwrap();
    let uri = Uri::from_file_path(temp_dir.path().join("main.py"))
        .unwrap()
        .to_string();

    let mut tsp = TspInteraction::new();
    tsp.set_root(temp_dir.path().to_path_buf());
    tsp.initialize(Default::default());
    tsp.server.did_open("main.py");
    tsp.server.send_message(Message::Request(Request {
        id: RequestId::from(2),
        method: "textDocument/references".to_owned(),
        params: json!({
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": 0 },
            "context": { "includeDeclaration": true },
        }),
        activity_key: None,
    }));

    let response = tsp.client.receive_response_skip_notifications();
    assert_eq!(response.id, RequestId::from(2));
    let locations = response.result.unwrap();
    assert_eq!(
        locations.as_array().map(Vec::len),
        Some(2),
        "the definition and the call should both be found, got: {locations}"
    );
    tsp.shutdown();
}
