/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Utilities to deal with LSP details.

use lsp_server::ErrorCode;
use lsp_server::RequestId;
use lsp_server::ResponseError;
use lsp_types::ClientCapabilities;
use lsp_types::ResourceOperationKind;
use serde::de::DeserializeOwned;

use crate::lsp::non_wasm::protocol::Notification;
use crate::lsp::non_wasm::protocol::Request;
use crate::lsp::non_wasm::protocol::Response;

pub(crate) fn as_notification<T>(x: &Notification) -> Option<Result<T::Params, serde_json::Error>>
where
    T: lsp_types::Notification,
    T::Params: DeserializeOwned,
{
    if x.method == T::METHOD.as_str() {
        match serde_json::from_value(x.params.clone()) {
            Ok(params) => Some(Ok(params)),
            Err(err) => Some(Err(err)),
        }
    } else {
        None
    }
}

/// The parameters of `x` if it is a `T` request, or the `InvalidParams` response that
/// answers it if they do not parse.
pub(crate) fn as_request<T>(x: &Request) -> Option<Result<T::Params, Response>>
where
    T: lsp_types::Request,
    T::Params: DeserializeOwned,
{
    if x.method == T::METHOD.as_str() {
        Some(serde_json::from_value(x.params.clone()).map_err(|error| {
            Response::new_err(
                x.id.clone(),
                ErrorCode::InvalidParams as i32,
                error.to_string(),
            )
        }))
    } else {
        None
    }
}

pub(crate) fn as_request_response_pair<T>(
    request: &Request,
    response: &Response,
) -> Option<(T::Params, Result<T::Result, serde_json::Error>)>
where
    T: lsp_types::Request,
    T::Params: DeserializeOwned,
    T::Result: DeserializeOwned,
{
    if response.id != request.id {
        return None;
    }
    let params = as_request::<T>(request)?.ok()?;
    let result = response.result.clone().map(serde_json::from_value)?;
    Some((params, result))
}

/// Create a new `Notification` object with the correct name from the given params.
pub(crate) fn new_notification<T>(params: T::Params) -> Notification
where
    T: lsp_types::Notification,
{
    Notification {
        method: T::METHOD.as_str().to_owned(),
        params: serde_json::to_value(&params).unwrap(),
        activity_key: None,
    }
}

pub(crate) fn new_response<T>(id: RequestId, params: anyhow::Result<T>) -> Response
where
    T: serde::Serialize,
{
    match params {
        Ok(params) => Response {
            id,
            result: Some(serde_json::to_value(params).unwrap()),
            error: None,
        },
        Err(e) => Response {
            id,
            result: None,
            error: Some(ResponseError {
                code: 0,
                message: format!("{e:#?}"),
                data: None,
            }),
        },
    }
}

/// Whether the client accepts `documentChanges` in a `WorkspaceEdit`.
pub(crate) fn supports_workspace_edit_document_changes(capabilities: &ClientCapabilities) -> bool {
    capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.workspace_edit.as_ref())
        .and_then(|workspace_edit| workspace_edit.document_changes)
        .unwrap_or(false)
}

/// Whether the client accepts every resource operation in `required` in a `WorkspaceEdit`.
pub(crate) fn supports_workspace_edit_resource_ops(
    capabilities: &ClientCapabilities,
    required: &[ResourceOperationKind],
) -> bool {
    let supported = capabilities
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.workspace_edit.as_ref())
        .and_then(|workspace_edit| workspace_edit.resource_operations.as_ref());
    required
        .iter()
        .all(|kind| supported.is_some_and(|ops| ops.contains(kind)))
}
