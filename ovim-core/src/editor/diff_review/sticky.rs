//! The heading of the file (or guided section) being read stays in view.
//!
//! Frontends pin the row returned by [`DiffReviewState::sticky_heading`] over
//! the first visible row once the heading itself has scrolled away, so a long
//! file never leaves the reviewer wondering which file they are in.

use super::DiffReviewState;
use std::collections::HashSet;

/// A heading to pin at the top of the review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickyHeading<'a> {
    /// Buffer line of the heading row.
    pub line: usize,
    /// Text of that row, exactly as the buffer shows it.
    pub text: &'a str,
}

/// First row of every file or section, in buffer order.
///
/// A summary row is an item of one row, so it starts its own run even when
/// the file it names follows directly. Comment rows belong to no item and do
/// not end the item they are attached to.
pub(super) fn item_starts(
    items: &[Option<String>],
    comment_rows: &[Option<u64>],
    stat_rows: &[(usize, usize)],
) -> Vec<usize> {
    let summary: HashSet<usize> = stat_rows.iter().map(|(row, _)| *row).collect();
    let mut starts = Vec::new();
    let mut previous: Option<&str> = None;
    for (line, item) in items.iter().enumerate() {
        if is_comment(comment_rows, line) {
            continue;
        }
        let item = item.as_deref();
        if item.is_some() && (item != previous || summary.contains(&line)) {
            starts.push(line);
        }
        previous = item;
    }
    starts
}

fn is_comment(comment_rows: &[Option<u64>], line: usize) -> bool {
    comment_rows.get(line).copied().flatten().is_some()
}

impl DiffReviewState {
    /// The heading a window draws over its first row: [`Self::sticky_heading`]
    /// unless that would hide the cursor line (`scrolloff=0`, a tiny window).
    pub fn pinned_heading(
        &self,
        top_line: usize,
        cursor_line: usize,
        height: usize,
    ) -> Option<StickyHeading<'_>> {
        if height < 2 || cursor_line == top_line {
            return None;
        }
        self.sticky_heading(top_line)
    }

    /// The heading to pin while `top_line` is the first visible buffer line.
    ///
    /// `None` when that line is the heading itself, or belongs to no file:
    /// the summary, the toolbar, the gap between two files and the footer.
    pub fn sticky_heading(&self, top_line: usize) -> Option<StickyHeading<'_>> {
        // A comment row continues the item of the source row it annotates.
        let owner_line = (0..=top_line)
            .rev()
            .find(|&line| !is_comment(&self.comment_rows, line))?;
        let owner = self.item_rows.get(owner_line)?.as_deref()?;
        let index = self.item_starts.partition_point(|&line| line <= top_line);
        let line = *self.item_starts.get(index.checked_sub(1)?)?;
        if line == top_line || self.item_rows.get(line)?.as_deref() != Some(owner) {
            return None;
        }
        Some(StickyHeading {
            line,
            text: self.text_lines.get(line)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(rows: &[Option<&str>]) -> Vec<Option<String>> {
        rows.iter().map(|row| row.map(str::to_string)).collect()
    }

    #[test]
    fn a_summary_row_and_the_file_it_names_are_separate_runs() {
        // One file: its summary row is directly followed (after a blank) by
        // its own heading, which must still count as a start.
        let rows = items(&[Some("file:a"), None, Some("file:a"), Some("file:a")]);
        assert_eq!(item_starts(&rows, &[], &[(0, 0)]), vec![0, 2]);
    }

    #[test]
    fn a_comment_row_does_not_restart_its_item() {
        let rows = items(&[Some("file:a"), Some("file:a"), None, Some("file:a")]);
        let comments = [None, None, Some(7), None];
        assert_eq!(item_starts(&rows, &comments, &[]), vec![0]);
    }

    #[test]
    fn adjacent_items_each_start_once() {
        let rows = items(&[
            Some("section:1"),
            Some("section:1"),
            Some("section:2"),
            None,
            Some("section:3"),
        ]);
        assert_eq!(item_starts(&rows, &[], &[]), vec![0, 2, 4]);
    }
}
