/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Type source information for hover display.
//!
//! This module provides functionality to display where a type came from,
//! such as narrowing conditions or first-use inference sites.

use lsp_types::Uri;
#[cfg(target_arch = "wasm32")]
use pyrefly_build::handle::Handle;
use pyrefly_util::lined_buffer::DisplayPos;
#[cfg(target_arch = "wasm32")]
use ruff_text_size::TextSize;

#[cfg(target_arch = "wasm32")]
use crate::state::state::Transaction;

/// Set the URL fragment to a position suitable for editor navigation.
/// Handles both regular source files (`L{line},{col}`) and notebook cells
/// (`{cell},L{line},{col}`).
pub(crate) fn set_display_pos_fragment(url: &mut Uri, pos: DisplayPos) {
    let fragment = if let Some(cell) = pos.cell() {
        format!(
            "{},L{},{}",
            cell.get(),
            pos.line_within_cell().get(),
            pos.column()
        )
    } else {
        format!("L{},{}", pos.line_within_file().get(), pos.column())
    };
    url.set_fragment(Some(&fragment));
}

// Type source tracking is only available on non-wasm targets because it requires
// Uri::from_file_path which is not available in wasm builds.
#[cfg(not(target_arch = "wasm32"))]
mod impl_ {
    use lsp_types::Uri;
    use pyrefly_build::handle::Handle;
    use pyrefly_graph::index::Idx;
    use pyrefly_python::ast::Ast;
    use pyrefly_python::module::Module;
    use pyrefly_python::short_identifier::ShortIdentifier;
    use pyrefly_types::facet::UnresolvedFacetChain;
    use pyrefly_types::facet::UnresolvedFacetKind;
    use ruff_python_ast::AnyNodeRef;
    use ruff_python_ast::Expr;
    use ruff_python_ast::ExprContext;
    use ruff_text_size::Ranged;
    use ruff_text_size::TextRange;
    use ruff_text_size::TextSize;
    use starlark_map::Hashed;
    use starlark_map::small_set::SmallSet;

    use crate::binding::binding::Binding;
    use crate::binding::binding::FirstUse;
    use crate::binding::binding::Key;
    use crate::binding::bindings::Bindings;
    use crate::binding::narrow::AtomicNarrowOp;
    use crate::binding::narrow::NarrowOp;
    use crate::binding::narrow::identifier_and_chain_for_expr;
    use crate::lsp::wasm::type_source::set_display_pos_fragment;
    use crate::state::lsp::IdentifierContext;
    use crate::state::state::Transaction;

    fn format_type_source_location(module: &Module, range: TextRange) -> String {
        let display_pos = module.display_pos(range.start());
        let location = display_pos.to_string();
        let Ok(mut url) = Uri::from_file_path(module.path().as_path()) else {
            return location;
        };
        set_display_pos_fragment(&mut url, display_pos);
        format!("[{}]({})", location, url)
    }

    fn format_code_snippet(module: &Module, range: TextRange) -> Option<String> {
        if range.is_empty() {
            return None;
        }
        let snippet = module.code_at(range);
        let cleaned = snippet
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('`', "'");
        if cleaned.is_empty() {
            return None;
        }
        const MAX_LEN: usize = 80;
        let mut truncated = cleaned;
        if truncated.chars().count() > MAX_LEN {
            let max_chars = MAX_LEN.saturating_sub(3);
            let end_byte = truncated
                .char_indices()
                .nth(max_chars)
                .map(|(idx, _)| idx)
                .unwrap_or_else(|| truncated.len());
            truncated.truncate(end_byte);
            truncated.push_str("...");
        }
        Some(truncated)
    }

    /// At most this many of the narrows a read sees are listed, the latest ones; the earlier ones
    /// are counted.
    const MAX_NARROW_SOURCES: usize = 10;

    /// Whether `op` narrows the facet `facet` of its name: it narrows the name itself, the facet,
    /// or a facet that contains it or that it contains. A placeholder narrows nothing, and the
    /// positional slot of a class pattern may be any attribute.
    fn narrows_facet(op: &NarrowOp, facet: &UnresolvedFacetChain) -> bool {
        match op {
            NarrowOp::Atomic(_, AtomicNarrowOp::Placeholder) => false,
            NarrowOp::Atomic(None, _) => true,
            NarrowOp::Atomic(Some(subject), _) => subject
                .chain
                .facets()
                .iter()
                .zip(facet.facets().iter())
                .all(|(a, b)| {
                    a == b
                        || matches!(a, UnresolvedFacetKind::MatchArg { .. })
                        || matches!(b, UnresolvedFacetKind::MatchArg { .. })
                }),
            NarrowOp::And(ops) | NarrowOp::Or(ops) => ops.iter().any(|op| narrows_facet(op, facet)),
            NarrowOp::JoinBranch(x) => narrows_facet(&x.op, facet),
        }
    }

    /// The narrows a read sees, earliest first: a test such as `a and b` narrows a name once per
    /// operand, each narrow continuing the one before. For a read of `facet` of the name, only the
    /// narrows of that facet.
    fn narrow_sources_for_key(
        bindings: &Bindings,
        module: &Module,
        start_idx: Idx<Key>,
        facet: Option<&UnresolvedFacetChain>,
    ) -> Vec<String> {
        let mut sources = Vec::new();
        let mut earlier = 0;
        let mut current = start_idx;
        let mut seen = SmallSet::new();
        while seen.insert(current) {
            match bindings.get(current) {
                binding if let Some(next) = binding.forward_target() => current = next,
                Binding::Narrow(prior, op, _) => {
                    let Key::Narrow(x) = bindings.idx_to_key(current) else {
                        break;
                    };
                    if facet.is_none_or(|facet| narrows_facet(op, facet)) {
                        if sources.len() == MAX_NARROW_SOURCES {
                            earlier += 1;
                        } else {
                            let (name, op_range, _) = x.as_ref();
                            let location = format_type_source_location(module, *op_range);
                            let mut msg = format!("Narrowed by condition at {location}");
                            if let Some(snippet) = op
                                .as_python_snippet(name, &|range| {
                                    format_code_snippet(module, range)
                                })
                                .or_else(|| format_code_snippet(module, *op_range))
                            {
                                msg.push_str(&format!(": `{snippet}`"));
                            }
                            sources.push(msg);
                        }
                    }
                    current = *prior;
                }
                _ => break,
            }
        }
        match earlier {
            0 => {}
            1 => sources.push("Narrowed by 1 earlier condition".to_owned()),
            _ => sources.push(format!("Narrowed by {earlier} earlier conditions")),
        }
        sources.reverse();
        sources
    }

    /// The facet of its name that the attribute expression with `range` reads, such as `.a` of
    /// `x.a`.
    fn attribute_facet(
        transaction: &Transaction<'_>,
        handle: &Handle,
        range: TextRange,
    ) -> Option<UnresolvedFacetChain> {
        let ast = transaction.get_ast(handle)?;
        Ast::locate_node(&ast, range.start())
            .into_iter()
            .find_map(|node| match node {
                AnyNodeRef::ExprAttribute(attribute) if attribute.range() == range => {
                    identifier_and_chain_for_expr(&Expr::Attribute(attribute.clone()))
                        .map(|(_, chain)| chain)
                }
                _ => None,
            })
    }

    fn definition_short_identifier(bindings: &Bindings, idx: Idx<Key>) -> Option<ShortIdentifier> {
        let mut current = idx;
        let mut seen = SmallSet::new();
        loop {
            if seen.contains(&current) {
                return None;
            }
            seen.insert(current);
            let current_key = bindings.idx_to_key(current);
            if let Key::Definition(short_identifier) = current_key {
                return Some(*short_identifier);
            }
            match bindings.get(current) {
                Binding::Narrow(next, ..) => current = *next,
                binding if let Some(next) = binding.forward_target() => current = next,
                Binding::LoopPhi(phi) => current = phi.entering,
                // A value that a join takes only where its path is live is defined where the
                // value is.
                Binding::Gated(x) => current = x.1,
                // All branches of a Phi node originate from the same variable definition,
                // so any branch will lead to the same Key::Definition. We follow the first.
                Binding::Phi(_, branches, _) if !branches.is_empty() => {
                    current = branches[0].value_key;
                }
                _ => return None,
            }
        }
    }

    fn first_use_source_for_key(
        bindings: &Bindings,
        module: &Module,
        idx: Idx<Key>,
        hover_position: TextSize,
    ) -> Option<String> {
        let def_identifier = definition_short_identifier(bindings, idx)?;
        let key = Key::Definition(def_identifier);
        if !bindings.is_valid_key(&key) {
            return None;
        }
        let idx = bindings.key_to_idx(&key);
        match bindings.get(idx) {
            Binding::NameAssign(na) if let FirstUse::UsedBy(use_idx) = na.first_use => {
                let use_range = bindings.idx_to_key(use_idx).range();
                if use_range.contains(hover_position) {
                    return None;
                }
                let location = format_type_source_location(module, use_range);
                let mut msg = format!("Inferred from first use at {location}");
                if let Some(snippet) = format_code_snippet(module, use_range) {
                    msg.push_str(&format!(": `{snippet}`"));
                }
                Some(msg)
            }
            _ => None,
        }
    }

    /// Collect type source information (narrowing, first-use inference) for hover display.
    pub(crate) fn type_sources_for_hover(
        transaction: &Transaction<'_>,
        handle: &Handle,
        position: TextSize,
    ) -> Vec<String> {
        let Some(answers) = transaction.get_answers(handle) else {
            return Vec::new();
        };
        let bindings = answers.bindings();
        let Some(module) = transaction.get_module_info(handle) else {
            return Vec::new();
        };
        let Some(identifier_with_context) = transaction.identifier_at(handle, position) else {
            return Vec::new();
        };
        let attribute_range = match &identifier_with_context.context {
            IdentifierContext::Attribute { range, .. } => Some(*range),
            _ => None,
        };
        let idx = match &identifier_with_context.context {
            IdentifierContext::Expr(expr_context) => match expr_context {
                ExprContext::Store => bindings.key_to_idx_hashed_opt(Hashed::new(
                    &Key::Definition(ShortIdentifier::new(&identifier_with_context.identifier)),
                )),
                ExprContext::Load | ExprContext::Del | ExprContext::Invalid => {
                    bindings.read_target(ShortIdentifier::new(&identifier_with_context.identifier))
                }
            },
            // Attribute hover should surface narrowing attached to the containing facet expression
            // (`obj.field`) using the base variable's current flow binding.
            IdentifierContext::Attribute {
                base_identifier: Some(base_identifier),
                expr_context: ExprContext::Load | ExprContext::Invalid,
                ..
            } => bindings.read_target(ShortIdentifier::new(base_identifier)),
            _ => return Vec::new(),
        };
        let Some(idx) = idx else {
            return Vec::new();
        };
        if let Some(range) = attribute_range {
            let facet = attribute_facet(transaction, handle, range);
            return narrow_sources_for_key(bindings, &module, idx, facet.as_ref());
        }
        let mut sources = narrow_sources_for_key(bindings, &module, idx, None);
        if let Some(first_use_source) = first_use_source_for_key(bindings, &module, idx, position) {
            sources.push(first_use_source);
        }
        sources
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use impl_::type_sources_for_hover;

#[cfg(target_arch = "wasm32")]
pub(crate) fn type_sources_for_hover(
    _transaction: &Transaction<'_>,
    _handle: &Handle,
    _position: TextSize,
) -> Vec<String> {
    Vec::new()
}
