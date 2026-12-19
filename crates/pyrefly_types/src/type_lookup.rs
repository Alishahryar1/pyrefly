/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Inert representation of a deferred type lookup application.

use std::iter;

use pyrefly_derive::TypeEq;
use pyrefly_derive::TypeOrd;
use pyrefly_derive::Visit;
use pyrefly_derive::VisitMut;

use crate::class::Class;
use crate::types::Type;

/// A lookup application, not the class or a runtime subscription value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, TypeEq, TypeOrd)]
pub struct TypeLookupApplication {
    /// Declaration identity, not a type operand.
    pub class: Class,
    pub args: TypeLookupArgs,
}

/// Semantic type operands in subscription order, before wrapping them in `TypeForm`.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, TypeEq, TypeOrd, Visit, VisitMut
)]
pub enum TypeLookupArgs {
    Unary(Type),
    Binary(Type, Type),
}

impl TypeLookupArgs {
    pub fn iter(&self) -> impl Iterator<Item = &Type> {
        let (first, second) = match self {
            Self::Unary(first) => (first, None),
            Self::Binary(first, second) => (first, Some(second)),
        };
        iter::once(first).chain(second)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Type> {
        let (first, second) = match self {
            Self::Unary(first) => (first, None),
            Self::Binary(first, second) => (first, Some(second)),
        };
        iter::once(first).chain(second)
    }
}
