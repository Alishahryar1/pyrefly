/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

pub(crate) mod all;
mod bazel_check;
mod buck_check;
pub(crate) mod check;
pub(crate) mod config_finder;
#[cfg(not(target_arch = "wasm32"))]
mod coverage;
mod dump_config;
pub(crate) mod files;
mod filter_errors;
#[cfg(not(target_arch = "wasm32"))]
mod infer;
#[cfg(not(target_arch = "wasm32"))]
mod init;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod lsp;
#[cfg(not(target_arch = "wasm32"))]
mod query;
#[cfg(not(target_arch = "wasm32"))]
mod stubgen;
#[cfg(not(target_arch = "wasm32"))]
mod suppress;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod tsp;
#[cfg(not(target_arch = "wasm32"))]
pub mod util;
