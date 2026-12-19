/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Tests for TSP (Type Server Protocol) request handlers

mod background_requests;
mod cancellation;
mod explicit_config;
#[cfg(unix)]
mod extra_connection;
mod get_python_search_paths;
mod get_snapshot;
mod get_supported_protocol_version;
mod get_type_queries;
mod initial_configuration;
mod initialize;
mod notebook;
mod object_model;
mod request_errors;
mod resolve_import;
mod snapshot_changed;
mod type_facts;
mod unopened_files;
