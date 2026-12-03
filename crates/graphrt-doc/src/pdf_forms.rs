//! Prepares the content of a PDF page for text extraction.
//!
//! The extractor ignores the `'` and `"` text operators, and it follows every
//! `Do` into a Form XObject with plain recursion, so a form that draws itself
//! (directly or through other forms) overflows the stack and aborts the
//! process. Both are fixed here, on the loaded document, before a page is
//! extracted:
//!
//! - `s '` becomes `T* s Tj` and `aw ac s "` becomes `aw Tw ac Tc T* s Tj`
//!   (the definitions of the PDF specification), in the page and in every Form
//!   XObject it draws, however deeply nested.
//! - A `Do` that would recurse (a cycle) or nest forms deeper than
//!   [`MAX_FORM_DEPTH`] is dropped.
//!
//! Content that needs neither is left byte for byte as it was, and so is
//! content that cannot be decoded (the extractor then reports it as before).

use std::collections::{HashMap, HashSet};

use pdf_extract::content::{Content, Operation};
use pdf_extract::{Dictionary, Document, Object, ObjectId};

/// How deep Form XObjects may nest (a page drawing a form that draws a form
/// ...), counting the page. Real documents nest a few levels at most.
const MAX_FORM_DEPTH: usize = 16;

/// A content stream the extractor runs: a page or a Form XObject.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Node {
    Page(ObjectId),
    Form(ObjectId),
}

/// Progress of the walk over one (stream, resources) pair.
#[derive(Clone, Copy)]
enum Mark {
    /// On the current path: reaching it again is a cycle.
    Active,
    /// Finished, with the longest chain of forms below it (itself included).
    Done(usize),
}

/// Rewrites `page`'s content and the content of the forms it draws, see the module docs.
pub(crate) fn prepare_page(doc: &mut Document, page: ObjectId) {
    let mut walker = Walker { doc, ops: HashMap::new(), dropped: HashMap::new(), marks: HashMap::new() };
    walker.visit(Node::Page(page), Node::Page(page), 1);
    let edits = walker.into_edits();
    for (node, bytes) in edits {
        match node {
            // Best effort: on failure the content stays as it was.
            Node::Page(id) => {
                let _ = doc.change_page_content(id, bytes);
            }
            Node::Form(id) => doc.change_content_stream(id, bytes),
        }
    }
}

struct Walker<'a> {
    doc: &'a Document,
    /// Decoded content of every stream visited (absent: it did not decode).
    ops: HashMap<Node, Vec<Operation>>,
    /// Indices of the `Do` operations to drop, per stream.
    dropped: HashMap<Node, HashSet<usize>>,
    /// A form with no `/Resources` uses those of the stream drawing it, so the
    /// same form is a different walk state under each resource owner.
    marks: HashMap<(Node, Node), Mark>,
}

impl Walker<'_> {
    /// Walks `node` (running with the resources of `owner`) and returns the
    /// height of the form chain below it. `depth` counts `node` itself.
    fn visit(&mut self, node: Node, owner: Node, depth: usize) -> usize {
        self.marks.insert((node, owner), Mark::Active);
        self.load(node);
        let edges = self.edges(node, owner);
        let mut height = 1;
        for (index, target) in edges {
            let child = Node::Form(target);
            let child_owner = if self.own_resources(target).is_some() { child } else { owner };
            let child_height = match self.marks.get(&(child, child_owner)) {
                Some(Mark::Active) => None,
                Some(Mark::Done(h)) => Some(*h),
                None if depth >= MAX_FORM_DEPTH => None,
                None => Some(self.visit(child, child_owner, depth + 1)),
            };
            match child_height {
                Some(h) if h < MAX_FORM_DEPTH => height = height.max(h + 1),
                _ => {
                    self.dropped.entry(node).or_default().insert(index);
                }
            }
        }
        self.marks.insert((node, owner), Mark::Done(height));
        height
    }

    /// Decodes the content of `node` once.
    fn load(&mut self, node: Node) {
        if self.ops.contains_key(&node) {
            return;
        }
        let bytes = match node {
            Node::Page(id) => self.doc.get_page_content(id).ok(),
            Node::Form(id) => self
                .doc
                .get_object(id)
                .and_then(Object::as_stream)
                .ok()
                .map(|s| s.decompressed_content().unwrap_or_else(|_| s.content.clone())),
        };
        if let Some(content) = bytes.and_then(|b| Content::decode(&b).ok()) {
            self.ops.insert(node, content.operations);
        }
    }

    /// The `Do` operations of `node` that draw a Form XObject, as (operation index, form).
    fn edges(&self, node: Node, owner: Node) -> Vec<(usize, ObjectId)> {
        let Some(operations) = self.ops.get(&node) else {
            return Vec::new();
        };
        operations
            .iter()
            .enumerate()
            .filter(|(_, op)| op.operator == "Do")
            .filter_map(|(index, op)| {
                let name = op.operands.first()?.as_name().ok()?;
                Some((index, self.form_named(owner, name)?))
            })
            .collect()
    }

    /// The Form XObject `name` refers to in the resources of `owner`.
    fn form_named(&self, owner: Node, name: &[u8]) -> Option<ObjectId> {
        let resources: Vec<&Dictionary> = match owner {
            Node::Page(page) => {
                let (inline, referenced) = self.doc.get_page_resources(page).ok()?;
                inline.into_iter().chain(referenced.iter().filter_map(|id| self.doc.get_dictionary(*id).ok())).collect()
            }
            Node::Form(form) => self.own_resources(form).into_iter().collect(),
        };
        resources.into_iter().find_map(|resources| {
            let xobjects = self.dict_of(resources.get(b"XObject").ok()?)?;
            let Object::Reference(id) = xobjects.get(name).ok()? else {
                return None;
            };
            self.is_form(*id).then_some(*id)
        })
    }

    fn is_form(&self, id: ObjectId) -> bool {
        self.doc
            .get_object(id)
            .and_then(Object::as_stream)
            .is_ok_and(|s| s.dict.get(b"Subtype").and_then(Object::as_name).is_ok_and(|n| n == b"Form"))
    }

    /// The `/Resources` dictionary of a form, when it has one.
    fn own_resources(&self, form: ObjectId) -> Option<&Dictionary> {
        let stream = self.doc.get_object(form).and_then(Object::as_stream).ok()?;
        self.dict_of(stream.dict.get(b"Resources").ok()?)
    }

    /// The dictionary behind `object`, following one reference.
    fn dict_of<'d>(&'d self, object: &'d Object) -> Option<&'d Dictionary> {
        match object {
            Object::Dictionary(dict) => Some(dict),
            Object::Reference(id) => self.doc.get_object(*id).ok()?.as_dict().ok(),
            _ => None,
        }
    }

    /// The new content of every stream that needs a rewrite.
    fn into_edits(self) -> Vec<(Node, Vec<u8>)> {
        let Walker { ops, dropped, .. } = self;
        let mut edits = Vec::new();
        for (node, operations) in ops {
            let drop = dropped.get(&node);
            let has_quote = operations.iter().any(|op| matches!(op.operator.as_str(), "'" | "\""));
            if !has_quote && drop.is_none_or(HashSet::is_empty) {
                continue;
            }
            let mut rewritten: Vec<Operation> = Vec::with_capacity(operations.len() + 2);
            for (index, op) in operations.into_iter().enumerate() {
                if drop.is_some_and(|d| d.contains(&index)) {
                    continue;
                }
                expand_operation(op, &mut rewritten);
            }
            if let Ok(bytes) = (Content { operations: rewritten }).encode() {
                edits.push((node, bytes));
            }
        }
        edits
    }
}

/// Pushes `op` onto `out`, with `'` and `"` replaced by what they stand for.
fn expand_operation(op: Operation, out: &mut Vec<Operation>) {
    let is_quote = op.operator == "'";
    let is_double_quote = op.operator == "\"";
    if !(is_quote || is_double_quote) {
        out.push(op);
        return;
    }
    let mut operands = op.operands;
    let Some(text) = operands.pop() else {
        // Malformed (no string operand): drop it like the extractor did.
        return;
    };
    if is_double_quote && operands.len() == 2 {
        let char_spacing = operands.pop();
        let word_spacing = operands.pop();
        if let (Some(aw), Some(ac)) = (word_spacing, char_spacing) {
            out.push(Operation::new("Tw", vec![aw]));
            out.push(Operation::new("Tc", vec![ac]));
        }
    }
    out.push(Operation::new("T*", Vec::new()));
    out.push(Operation::new("Tj", vec![text]));
}
