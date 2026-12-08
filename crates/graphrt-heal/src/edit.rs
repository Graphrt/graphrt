//! The proposal as text edits, and the diff a person reads.
//!
//! A model does not return a whole workflow, and not a diff either (models
//! get hunk headers wrong). It returns a few edits, each a piece of the file
//! exactly as it is and what to put there. That keeps the change minimal by
//! construction: whatever the edits do not name stays byte for byte, comments
//! included. The diff is made here, from the file before and after.

use serde::{Deserialize, Serialize};

/// Most edits one proposal may hold. A fix that needs more is not a small one.
pub const MAX_EDITS: usize = 8;
/// Largest workflow file the healer reads or writes.
pub const MAX_FILE_BYTES: usize = 512 * 1024;
/// Lines of context around a change in a diff.
const CONTEXT: usize = 3;
/// A file whose line-by-line comparison would be bigger than this (lines x lines) gets one block diff.
const MAX_DIFF_CELLS: usize = 4_000_000;

/// Replace the text `find` with `replace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// A piece of the file exactly as it is. It must occur once.
    pub find: String,
    /// What to put in its place. May be empty (removes `find`).
    pub replace: String,
}

/// An edit that cannot be applied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The proposal has no edits.
    #[error("the proposal has no edits")]
    Empty,
    /// More edits than a small fix needs.
    #[error("the proposal has {0} edits, at most {MAX_EDITS} are accepted")]
    TooMany(usize),
    /// `find` is empty.
    #[error("edit {0} has an empty `find`")]
    EmptyFind(usize),
    /// `find` is not in the file.
    #[error("edit {0}: the text to replace is not in the workflow: {1:?}")]
    NotFound(usize, String),
    /// `find` is in the file more than once, so it is not clear which one is meant.
    #[error("edit {0}: the text to replace occurs {1} times, include more of the line to make it unique: {2:?}")]
    Ambiguous(usize, usize, String),
    /// Two edits change the same part of the file.
    #[error("edits {0} and {1} overlap")]
    Overlap(usize, usize),
    /// The edits change nothing.
    #[error("the edits leave the workflow as it was")]
    NoChange,
    /// The result is larger than a workflow file may be.
    #[error("the edited workflow is larger than {MAX_FILE_BYTES} bytes")]
    TooLarge,
}

/// Apply `edits` to `text`. Every `find` is looked up in the original text, so the edits
/// do not depend on the order they are listed in.
///
/// # Errors
/// An edit that is empty, absent, ambiguous or overlapping, or edits that change nothing.
pub fn apply(text: &str, edits: &[Edit]) -> Result<String, EditError> {
    if edits.is_empty() {
        return Err(EditError::Empty);
    }
    if edits.len() > MAX_EDITS {
        return Err(EditError::TooMany(edits.len()));
    }
    // (start, end, edit index)
    let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(edits.len());
    for (index, edit) in edits.iter().enumerate() {
        let number = index + 1;
        if edit.find.is_empty() {
            return Err(EditError::EmptyFind(number));
        }
        let mut found = text.match_indices(&edit.find).map(|(start, _)| start);
        let Some(start) = found.next() else {
            return Err(EditError::NotFound(number, clip(&edit.find)));
        };
        let more = found.count();
        if more > 0 {
            return Err(EditError::Ambiguous(number, more + 1, clip(&edit.find)));
        }
        spans.push((start, start + edit.find.len(), number));
    }
    spans.sort_unstable();
    for pair in spans.windows(2) {
        if let [(_, end, first), (start, _, second)] = pair
            && start < end
        {
            return Err(EditError::Overlap(*first, *second));
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, number) in &spans {
        out.push_str(text.get(at..*start).unwrap_or_default());
        let replace = edits.get(number - 1).map_or("", |edit| edit.replace.as_str());
        out.push_str(replace);
        at = *end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    if out == text {
        return Err(EditError::NoChange);
    }
    if out.len() > MAX_FILE_BYTES {
        return Err(EditError::TooLarge);
    }
    Ok(out)
}

fn clip(text: &str) -> String {
    const LIMIT: usize = 120;
    if text.chars().count() <= LIMIT {
        text.to_owned()
    } else {
        format!("{}...", text.chars().take(LIMIT).collect::<String>())
    }
}

/// A unified diff of `old` to `new`, headed with `path`. Empty when they are equal.
pub fn unified_diff(path: &str, old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let ops = if a.len().saturating_mul(b.len()) > MAX_DIFF_CELLS { block_ops(&a, &b) } else { lcs_ops(&a, &b) };
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    for hunk in hunks(&ops) {
        out.push_str(&render_hunk(&ops, &a, &b, hunk));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Keep,
    Del,
    Add,
}

/// The lines in common are the longest common subsequence.
fn lcs_ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    let (n, m) = (a.len(), b.len());
    let width = m + 1;
    // table[i * width + j] = length of the LCS of a[i..] and b[j..]
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let value = if a.get(i) == b.get(j) {
                table.get((i + 1) * width + j + 1).copied().unwrap_or(0) + 1
            } else {
                let down = table.get((i + 1) * width + j).copied().unwrap_or(0);
                let right = table.get(i * width + j + 1).copied().unwrap_or(0);
                down.max(right)
            };
            if let Some(cell) = table.get_mut(i * width + j) {
                *cell = value;
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = Vec::with_capacity(n + m);
    while i < n && j < m {
        if a.get(i) == b.get(j) {
            ops.push(Op::Keep);
            i += 1;
            j += 1;
        } else if table.get((i + 1) * width + j).copied().unwrap_or(0)
            >= table.get(i * width + j + 1).copied().unwrap_or(0)
        {
            ops.push(Op::Del);
            i += 1;
        } else {
            ops.push(Op::Add);
            j += 1;
        }
    }
    ops.extend(std::iter::repeat_n(Op::Del, n - i));
    ops.extend(std::iter::repeat_n(Op::Add, m - j));
    ops
}

/// For files too big to compare line by line: the common head and tail, and one block between.
fn block_ops(a: &[&str], b: &[&str]) -> Vec<Op> {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count().min(a.len().min(b.len()) - head);
    let mut ops = vec![Op::Keep; head];
    ops.extend(std::iter::repeat_n(Op::Del, a.len() - head - tail));
    ops.extend(std::iter::repeat_n(Op::Add, b.len() - head - tail));
    ops.extend(std::iter::repeat_n(Op::Keep, tail));
    ops
}

/// A range of `ops` to show: changes with their context.
fn hunks(ops: &[Op]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (index, op) in ops.iter().enumerate() {
        if *op == Op::Keep {
            continue;
        }
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(ops.len());
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = end,
            _ => out.push((start, end)),
        }
    }
    out
}

fn render_hunk(ops: &[Op], a: &[&str], b: &[&str], (start, end): (usize, usize)) -> String {
    let before = |upto: usize| ops.iter().take(upto).filter(|op| **op != Op::Add).count();
    let after = |upto: usize| ops.iter().take(upto).filter(|op| **op != Op::Del).count();
    let (mut i, mut j) = (before(start), after(start));
    let (old_start, new_start) = (i + 1, j + 1);
    let mut body = String::new();
    let (mut old_len, mut new_len) = (0, 0);
    for op in ops.iter().take(end).skip(start) {
        match op {
            Op::Keep => {
                body.push_str(&format!(" {}\n", a.get(i).copied().unwrap_or_default()));
                i += 1;
                j += 1;
                old_len += 1;
                new_len += 1;
            }
            Op::Del => {
                body.push_str(&format!("-{}\n", a.get(i).copied().unwrap_or_default()));
                i += 1;
                old_len += 1;
            }
            Op::Add => {
                body.push_str(&format!("+{}\n", b.get(j).copied().unwrap_or_default()));
                j += 1;
                new_len += 1;
            }
        }
    }
    format!("@@ -{old_start},{old_len} +{new_start},{new_len} @@\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(find: &str, replace: &str) -> Edit {
        Edit { find: find.into(), replace: replace.into() }
    }

    #[test]
    fn an_edit_replaces_the_text_it_names_and_leaves_the_rest() {
        let text = "a: 1  # keep me\nb: row.amount\nc: 3\n";
        let out = apply(text, &[edit("row.amount", "row.total")]);
        assert_eq!(out.as_deref(), Ok("a: 1  # keep me\nb: row.total\nc: 3\n"));
    }

    #[test]
    fn several_edits_do_not_depend_on_their_order() {
        let text = "x: one\ny: two\n";
        let forward = apply(text, &[edit("one", "1"), edit("two", "2")]);
        let backward = apply(text, &[edit("two", "2"), edit("one", "1")]);
        assert_eq!(forward, backward);
        assert_eq!(forward.as_deref(), Ok("x: 1\ny: 2\n"));
    }

    #[test]
    fn text_that_is_not_there_or_not_unique_is_refused() {
        assert!(matches!(apply("a: 1\n", &[edit("zzz", "y")]), Err(EditError::NotFound(1, _))));
        assert!(matches!(apply("a: x\nb: x\n", &[edit("x", "y")]), Err(EditError::Ambiguous(1, 2, _))));
        assert_eq!(apply("a: 1\n", &[edit("", "y")]), Err(EditError::EmptyFind(1)));
    }

    #[test]
    fn overlapping_edits_are_refused() {
        assert_eq!(apply("abcdef", &[edit("abcd", "x"), edit("cdef", "y")]), Err(EditError::Overlap(1, 2)));
    }

    #[test]
    fn no_edits_too_many_edits_and_no_change_are_refused() {
        assert_eq!(apply("a", &[]), Err(EditError::Empty));
        let many: Vec<Edit> = (0..=MAX_EDITS).map(|i| edit("a", &i.to_string())).collect();
        assert_eq!(apply("a", &many), Err(EditError::TooMany(MAX_EDITS + 1)));
        assert_eq!(apply("a: 1\n", &[edit("a", "a")]), Err(EditError::NoChange));
    }

    #[test]
    fn the_diff_shows_only_the_changed_lines_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let new = "1\n2\n3\n4\n5\nsix\n7\n8\n9\n10\n";
        let diff = unified_diff("wf.yaml", old, new);
        assert_eq!(diff, "--- a/wf.yaml\n+++ b/wf.yaml\n@@ -3,7 +3,7 @@\n 3\n 4\n 5\n-6\n+six\n 7\n 8\n 9\n");
    }

    #[test]
    fn equal_texts_have_no_diff() {
        assert_eq!(unified_diff("wf.yaml", "a\n", "a\n"), "");
    }

    #[test]
    fn two_far_apart_changes_make_two_hunks() {
        let old: String = (1..=30).map(|i| format!("{i}\n")).collect();
        let new = old.replacen("2\n", "two\n", 1).replacen("29\n", "twenty-nine\n", 1);
        let diff = unified_diff("w", &old, &new);
        assert_eq!(diff.matches("@@ -").count(), 2);
        assert!(diff.contains("-2\n+two\n"));
        assert!(diff.contains("-29\n+twenty-nine\n"));
    }

    #[test]
    fn a_file_too_big_to_compare_still_gets_a_diff() {
        let a: Vec<String> = (0..2500).map(|i| format!("line {i}")).collect();
        let mut b = a.clone();
        if let Some(line) = b.get_mut(1200) {
            *line = "changed".into();
        }
        let (old, new) = (a.join("\n") + "\n", b.join("\n") + "\n");
        let diff = unified_diff("big.yaml", &old, &new);
        assert!(diff.contains("-line 1200\n+changed\n"));
    }
}
