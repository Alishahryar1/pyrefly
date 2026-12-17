/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use pyrefly_python::module_name::ModuleName;

pub(crate) mod ini;
pub(crate) mod pyproject;
pub(crate) mod regex_converter;
pub(crate) mod util;

fn parse_django_settings_module(raw: &str) -> Option<ModuleName> {
    let module = ModuleName::from_str(raw);
    module.is_importable().then_some(module)
}
