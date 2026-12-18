/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Pyrefly's only library API is the experimental [`embed`] module. Everything else is
//! internal to Pyrefly.

// The wasm build has no `library` module, so items that only it re-exports look unreachable.
#![cfg_attr(not(target_arch = "wasm32"), warn(unreachable_pub))]
#![warn(clippy::all)]
#![allow(clippy::enum_variant_names)]
#![allow(clippy::manual_flatten)]
#![allow(clippy::match_like_matches_macro)]
#![allow(clippy::module_inception)]
#![allow(clippy::needless_lifetimes)]
#![allow(clippy::new_without_default)]
#![allow(clippy::should_implement_trait)]
#![allow(clippy::single_match)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::type_complexity)]
#![allow(clippy::wrong_self_convention)]
#![deny(clippy::cloned_instead_of_copied)]
#![deny(clippy::derive_partial_eq_without_eq)]
#![deny(clippy::inefficient_to_string)]
#![deny(clippy::mem_replace_option_with_some)]
#![deny(clippy::str_to_string)]
#![deny(clippy::trivially_copy_pass_by_ref)]

mod alt;
mod annotation;
mod binding;
#[cfg(not(target_arch = "wasm32"))]
mod commands;
pub mod embed;
mod error;
mod export;
mod lsp;
mod memory_project;
mod module;
#[doc(hidden)]
pub mod playground;
mod query;
mod report;
// Re-export the generated Cap'n Proto module at crate root, because the generated
// code references types via `crate::pysa_report_capnp::...`.
#[allow(clippy::all)]
use report::pysa::pysa_report_capnp;
mod solver;
mod state;
#[cfg(not(target_arch = "wasm32"))]
mod stubgen;
#[cfg(test)]
mod test;
#[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
mod tsp;

// `#[derive(TypeEq)]` generates `crate::equality` paths.
use pyrefly_types::equality;
pub use pyrefly_util::version::VERSION;

/// This interface is NOT stable and should not be relied upon.
/// It will change during minor version increments.
///
/// We name it `library` many times to make it longer than our real imports, and thus
/// to discourage Rust Analyzer from suggesting it for imports.
/// See https://github.com/rust-lang/rust-analyzer/issues/19689.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub mod library {
    pub mod library {
        pub mod library {
            pub mod library {
                pub use crate::binding::use_def::UseDefBench;
                pub use crate::commands::all::Command;
                pub use crate::commands::check::CheckArgs;
                pub use crate::commands::check::CheckResult;
                pub use crate::commands::check::FullCheckArgs;
                pub use crate::commands::check::Handles;
                pub use crate::commands::check::IncrementalCheckResult;
                pub use crate::commands::check::IncrementalChecker;
                pub use crate::commands::check::write_capped_errors_to_stdout;
                pub use crate::commands::check::write_serializable_errors_to_console;
                pub use crate::commands::config_finder::ConfigConfigurer;
                pub use crate::commands::config_finder::ConfigConfigurerWrapper;
                pub use crate::commands::config_finder::default_config_finder;
                pub use crate::commands::config_finder::default_config_finder_with_overrides;
                pub use crate::commands::files::FilesArgs;
                pub use crate::commands::files::UpsellDecision;
                pub use crate::commands::lsp::IndexingMode;
                pub use crate::commands::lsp::LspArgs;
                pub use crate::commands::lsp::filter_unrecognized_lsp_args;
                pub use crate::commands::lsp::run_lsp;
                pub use crate::commands::tsp::TspArgs;
                pub use crate::commands::tsp::run_tsp;
                pub use crate::commands::util;
                pub use crate::error::error::SerializableError;
                pub use crate::error::legacy::LegacyError;
                pub use crate::lsp::non_wasm::connection::Connection;
                pub use crate::lsp::non_wasm::external_provider::ExternalProvider;
                pub use crate::lsp::non_wasm::external_provider::NoExternalProvider;
                pub use crate::lsp::non_wasm::module_helpers::PathRemapper;
                pub use crate::lsp::non_wasm::module_helpers::ThriftRemapper;
                pub use crate::lsp::non_wasm::protocol::JsonRpcMessage;
                pub use crate::lsp::non_wasm::protocol::Message;
                pub use crate::lsp::non_wasm::protocol::Notification;
                pub use crate::lsp::non_wasm::protocol::Request;
                pub use crate::lsp::non_wasm::protocol::Response;
                pub use crate::lsp::non_wasm::type_error_display_status::TypeErrorDisplayStatusRequest;
                pub use crate::lsp::wasm::provide_type::ProvideType;
                pub use crate::module::bundled::BundledStub;
                pub use crate::module::third_party::get_bundled_third_party;
                pub use crate::module::typeshed::typeshed;
                pub use crate::query::Query;
                pub use crate::query::ResolveTargetError;
                pub use crate::query::TypeQueryDecorator;
                pub use crate::query::TypeQueryExpr;
                pub use crate::query::TypeQueryExprVisitor;
                pub use crate::query::TypeQueryStmt;
                pub use crate::query::TypeQueryStmtClassDef;
                pub use crate::query::TypeQueryStmtFunctionDef;
                pub use crate::query::TypeQueryStmtWalker;
                pub use crate::query::type_table::TypeTableResponseData;
                pub use crate::state::load::FileContents;
                pub use crate::state::require::Require;
                pub use crate::state::require::RequireLevels;
                pub use crate::state::state::CommittingTransaction;
                pub use crate::state::state::State;
                pub use crate::state::steps::Step;
                pub use crate::state::subscriber::TestSubscriber;
            }
        }
    }
}
