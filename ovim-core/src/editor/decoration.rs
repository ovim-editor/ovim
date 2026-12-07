use crate::color::Color;
use crate::edit::Edit;
use crate::edit_log::EditLog;
use ropey::Rope;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

/// `Rope::line_to_char` panics past the last line. Decorations can outlive
/// the text they were computed for (an LSP edit shrank the buffer, a cursor
/// is stale), so lookups clamp to the end of the rope instead.
fn line_start_char(rope: &Rope, line: usize) -> usize {
    rope.try_line_to_char(line)
        .unwrap_or_else(|_| rope.len_chars())
}

// Phase-05 Step F: `adjust_for_edits` has been removed. Decorations are now
// immutable after placement — `char_offset` and `source_version` are frozen at
// creation time. The renderer projects positions on demand by calling the
// `*_projected` accessors, which replay `edit_log.edits_since(source_version)`
// through `project_offset`. The accumulator was a transitional aid during
// Steps D-E to validate projection against an authoritative mutation-based
// source of truth; with projection proven correct, projection is now the only
// path.

/// Where a decoration appears relative to buffer text.
///
/// Positions are stored as **absolute char offsets** into the rope.
/// This allows edits to adjust positions with simple arithmetic
/// (shift forward for inserts, backward for deletes) without any
/// line/col conversion.  The line number and line-relative char index
/// are derived at query time from the rope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecorationPlacement {
    /// Inserted inline at a buffer position. Affects display width,
    /// cursor positioning, and wrap calculation.
    Inline {
        /// Absolute char offset in the rope.
        char_offset: usize,
    },
    /// Appended after the code text on a line. Does not affect cursor.
    /// Rendered after wrapping (first visual row only).
    EndOfLine {
        /// Char offset of the start of the target line in the rope.
        char_offset: usize,
    },
}

impl DecorationPlacement {
    /// Absolute char offset into the rope.
    pub fn char_offset(&self) -> usize {
        match self {
            Self::Inline { char_offset } | Self::EndOfLine { char_offset } => *char_offset,
        }
    }

    pub fn is_inline(&self) -> bool {
        matches!(self, Self::Inline { .. })
    }

    /// Derive the line number from the rope.
    pub fn line(&self, rope: &Rope) -> usize {
        let offset = self.char_offset().min(rope.len_chars());
        rope.char_to_line(offset)
    }

    /// Derive the line-relative char index from the rope.
    pub fn char_idx(&self, rope: &Rope) -> usize {
        let offset = self.char_offset().min(rope.len_chars());
        let line = rope.char_to_line(offset);
        offset - line_start_char(rope, line)
    }
}

/// The source that produced a decoration, for filtering and replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecorationSource {
    InlayHint,
    Diagnostic,
    /// `textDocument/codeLens` actions (`▶ Run | ▶ Debug`).
    CodeLens,
    /// `⋯ N lines` marker at the end of a closed fold's header line.
    Fold,
    /// Inline live variable values shown while stopped in the debugger.
    DebugValue,
    /// Inline test pass/fail/duration badges rendered next to test declarations.
    TestResult,
}

/// Visual style for a decoration, independent of ratatui.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecorationStyle {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub italic: bool,
    pub bold: bool,
    pub underline: bool,
}

impl DecorationStyle {
    pub fn new(fg: Color) -> Self {
        Self {
            fg: Some(fg),
            bg: None,
            italic: false,
            bold: false,
            underline: false,
        }
    }

    pub fn with_bg(mut self, bg: Color) -> Self {
        self.bg = Some(bg);
        self
    }

    pub fn with_italic(mut self) -> Self {
        self.italic = true;
        self
    }
}

/// A single piece of virtual text attached to a buffer position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoration {
    pub placement: DecorationPlacement,
    pub source: DecorationSource,
    pub text: String,
    /// Display width in terminal columns (precomputed).
    pub display_width: usize,
    pub style: DecorationStyle,
    /// Sort priority within the same position (lower = rendered first).
    pub priority: u8,
    /// Buffer version that this decoration's `char_offset` was computed
    /// against. Populated from the originating LSP request's `buffer_version`
    /// at construction and **never mutated** after that — the projection path
    /// reads `edit_log.edits_since(source_version)` to compute the live offset
    /// on demand. See module docs for the Step-F invariant.
    pub source_version: u64,
}

/// Project a decoration's source-version char offset forward through a sequence
/// of edits, yielding the offset it should occupy after those edits are applied.
///
/// Phase-05 Step F makes this the single source of truth for decoration
/// positions. Decorations store an immutable `(char_offset, source_version)`
/// pair at placement time; the renderer calls this function with
/// `edit_log.edits_since(source_version)` on every frame to compute live
/// positions.
///
/// # Semantics
///
/// For each edit, the offset is transformed as follows:
///
/// - `Edit::Insert { offset: X, text }` of char-length `N`:
///   - if `pos >= X`, the anchor was at or after the insertion point — shift forward by `N`.
///   - otherwise unchanged.
///     Note: `pos == X` shifts forward (inclusive-before semantics).
/// - `Edit::Delete { offset: X, text }` of char-length `N`, with `end = X + N`:
///   - if `pos >= end`, the anchor was past the deleted region — shift back by `N`.
///   - if `X < pos < end`, the anchor sat strictly inside the deleted region — return `None`
///     (the decoration has been eaten by the deletion).
///   - otherwise (`pos <= X`) unchanged.
///
/// An empty edit slice is a no-op: returns `Some(source_offset)`.
pub fn project_offset(source_offset: usize, edits: &[&Edit]) -> Option<usize> {
    let mut pos = source_offset;
    for edit in edits {
        match edit {
            Edit::Insert { offset, text } => {
                let len = text.chars().count();
                if pos >= *offset {
                    pos += len;
                }
            }
            Edit::Delete { offset, text } => {
                let len = text.chars().count();
                let end = *offset + len;
                if pos >= end {
                    pos -= len;
                } else if pos > *offset {
                    // Strictly inside the deleted region — decoration is lost.
                    return None;
                }
                // pos <= offset: unchanged (anchor lived before the delete).
            }
        }
    }
    Some(pos)
}

/// Per-line decoration index for efficient lookup during rendering.
///
/// Decorations are grouped by line (at the **source version**, based on their
/// frozen `char_offset`) and sorted by position within each line. The
/// `generation` counter increments whenever the set is replaced or cleared
/// (via `replace_source` / `clear`) so the renderer's line cache can
/// invalidate when a fresh LSP response lands. Edits do **not** bump the
/// generation — they don't mutate decoration state. Render cache
/// invalidation on buffer edits is handled by the buffer version, which the
/// line cache already keys on.
#[derive(Debug)]
pub struct DecorationMap {
    lines: BTreeMap<usize, Vec<Decoration>>,
    pub generation: u64,
    /// Like `generation`, but bumped only when an *inline* decoration is
    /// added or removed. Inline text changes how a line wraps; end-of-line
    /// text (diagnostics, code lenses, fold markers) cannot, so layout caches
    /// key on this one.
    inline_generation: u64,
    /// The latest [`Self::projected`] result and what it was computed for.
    projection: Mutex<Option<(ProjectionKey, Arc<ProjectedDecorations>)>>,
}

/// What a projection depends on: the buffer text and edit log it was
/// projected through, and the decoration set.
type ProjectionKey = (crate::buffer::BufferId, usize, u64);

impl Clone for DecorationMap {
    fn clone(&self) -> Self {
        Self {
            lines: self.lines.clone(),
            generation: self.generation,
            inline_generation: self.inline_generation,
            projection: Mutex::new(None),
        }
    }
}

impl Default for DecorationMap {
    fn default() -> Self {
        Self::new()
    }
}

impl DecorationMap {
    pub fn new() -> Self {
        Self {
            lines: BTreeMap::new(),
            generation: 0,
            inline_generation: 0,
            projection: Mutex::new(None),
        }
    }

    /// Changes whenever inline decorations (which affect wrapping and cursor
    /// columns) are added or removed; see the field docs.
    pub fn inline_generation(&self) -> u64 {
        self.inline_generation
    }

    /// Replace all decorations from a given source.
    /// The rope is needed to derive line numbers for the index.
    /// Returns true if the set actually changed.
    pub fn replace_source(
        &mut self,
        source: DecorationSource,
        decorations: Vec<Decoration>,
        rope: &Rope,
    ) -> bool {
        // Remove old decorations from this source.
        let mut any_removed = false;
        let mut inline_changed = false;
        self.lines.retain(|_, line_decs| {
            let before = line_decs.len();
            line_decs.retain(|d| {
                let keep = d.source != source;
                inline_changed |= !keep && d.placement.is_inline();
                keep
            });
            if line_decs.len() != before {
                any_removed = true;
            }
            !line_decs.is_empty()
        });

        let any_added = !decorations.is_empty();
        inline_changed |= decorations.iter().any(|d| d.placement.is_inline());

        // Insert new decorations, keyed by line derived from char_offset.
        for dec in decorations {
            let line = dec.placement.line(rope);
            self.lines.entry(line).or_default().push(dec);
        }

        // Sort each affected line by position then priority.
        Self::sort_all_lines(&mut self.lines);

        if any_removed || any_added {
            self.generation = self.generation.wrapping_add(1);
            if inline_changed {
                self.inline_generation = self.inline_generation.wrapping_add(1);
            }
            true
        } else {
            false
        }
    }

    /// Get all decorations for a line, sorted by position then priority.
    pub fn for_line(&self, line: usize) -> &[Decoration] {
        self.lines.get(&line).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Iterate over every decoration in the map, yielding `(line, &Decoration)`
    /// pairs in line-then-position order.
    ///
    /// Useful for callers that need to enumerate the full set — e.g. projecting
    /// the decoration state into a snapshot for the REST API.
    pub fn iter_all(&self) -> impl Iterator<Item = (usize, &Decoration)> {
        self.lines
            .iter()
            .flat_map(|(line, decs)| decs.iter().map(move |d| (*line, d)))
    }

    /// Get only inline decorations for a line.
    pub fn inline_for_line(&self, line: usize) -> Vec<&Decoration> {
        self.for_line(line)
            .iter()
            .filter(|d| matches!(d.placement, DecorationPlacement::Inline { .. }))
            .collect()
    }

    /// Get only end-of-line decorations for a line.
    pub fn eol_for_line(&self, line: usize) -> Vec<&Decoration> {
        self.for_line(line)
            .iter()
            .filter(|d| matches!(d.placement, DecorationPlacement::EndOfLine { .. }))
            .collect()
    }

    /// Returns `(char_idx, display_width)` pairs for inline decorations on a
    /// line, sorted by char_idx.  Used by WrapMap to account for decoration
    /// widths when computing wrap points.
    pub fn inline_decorations_for_line(&self, line: usize, rope: &Rope) -> Vec<(usize, usize)> {
        let line_start = line_start_char(rope, line);
        self.for_line(line)
            .iter()
            .filter_map(|d| match &d.placement {
                DecorationPlacement::Inline { char_offset } => {
                    Some((char_offset.saturating_sub(line_start), d.display_width))
                }
                _ => None,
            })
            .collect()
    }

    /// Total display width of inline decorations on a line that render to the
    /// **left** of the given char index.
    ///
    /// A decoration is "to the left" when its anchor `idx < char_idx`, or when
    /// `idx == char_idx` *and there is a buffer character at that position*
    /// (`idx < line_content_len`). The renderer inserts the decoration between
    /// the buffer spans at `idx`, so when `idx` lands on a real character the
    /// decoration sits before that character (and thus before a cursor sitting
    /// on it). But an end-of-line hint anchored at `idx == line_content_len`
    /// renders *after* all content via the renderer's append-after-content
    /// fallthrough — so an insert-mode cursor at `char_idx == line_content_len`
    /// (the position `A` lands on) is to the *left* of that hint, and its width
    /// must not be counted. (OV-00260)
    pub fn inline_width_before(&self, line: usize, char_idx: usize, rope: &Rope) -> usize {
        let line_start = line_start_char(rope, line);
        let line_len = crate::display::line_content_len(rope, line);
        self.for_line(line)
            .iter()
            .filter_map(|d| match &d.placement {
                DecorationPlacement::Inline { char_offset } => {
                    let idx = char_offset.saturating_sub(line_start);
                    if idx < char_idx || (idx == char_idx && idx < line_len) {
                        Some(d.display_width)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .sum()
    }

    // -----------------------------------------------------------------
    // Projection
    //
    // Projection is the *only* path the renderer / wrap map / cursor math use.
    // Decorations are immutable after placement (see the module header — the
    // old `adjust_for_edits` accumulator was removed in Phase-05 Step F):
    // `char_offset` and `source_version` are frozen at creation. To find a
    // decoration's *live* position, `project_all` projects its stored
    // `char_offset` forward through `edit_log.edits_since(source_version)`
    // and groups the results by line.
    //
    // When a decoration was just placed against the current buffer version,
    // `edits_since(source_version)` is empty and the projected offset equals
    // the stored one (the steady-state, no-edits-yet case). After subsequent
    // edits, projection replays them; a decoration whose anchor was engulfed
    // by a delete is dropped.
    //
    // The `rope` argument is always the **current** rope (post-edit); line
    // indices are derived by calling `char_to_line` on the projected offset so
    // a decoration whose anchor has crossed a line boundary shows up on the
    // correct line without mutation.
    //
    // Projecting costs one pass over every decoration, so it is done once per
    // text/decoration change (`projected`), never once per line.
    // -----------------------------------------------------------------

    /// Project a single decoration's stored offset through the edit log.
    ///
    /// Returns `Some(offset)` if projection succeeds, `None` if a delete
    /// engulfed the anchor since `source_version`. If the log has evicted the
    /// history for that version we fall back to the stored offset — the
    /// decoration will be slightly wrong until a fresh LSP response lands,
    /// but this matches the existing "stale is better than blank" policy.
    fn project_decoration(dec: &Decoration, log: &EditLog) -> Option<usize> {
        let stored = dec.placement.char_offset();
        match log.edits_since(dec.source_version) {
            Some(edits) => project_offset(stored, &edits),
            None => Some(stored),
        }
    }

    /// Clear all decorations (e.g., on buffer switch).
    pub fn clear(&mut self) {
        if !self.lines.is_empty() {
            if self.iter_all().any(|(_, d)| d.placement.is_inline()) {
                self.inline_generation = self.inline_generation.wrapping_add(1);
            }
            self.lines.clear();
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Returns true if there are no decorations at all.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Sort decorations within each line: inline before EOL, then by
    /// char_offset, then by priority.
    fn sort_all_lines(lines: &mut BTreeMap<usize, Vec<Decoration>>) {
        for line_decs in lines.values_mut() {
            sort_decorations_in_line(line_decs);
        }
    }

    /// [`Self::project_all`], shared until the text or the decorations change.
    /// Wrap layout, cursor math and rendering all read the same projection, so
    /// a keystroke that moves the cursor projects nothing.
    ///
    /// `version` is the version of the buffer that owns `rope` and `log`: the
    /// projection is reused only while buffer, version and decoration set are
    /// the same.
    pub fn projected(
        &self,
        buffer: crate::buffer::BufferId,
        version: usize,
        rope: &Rope,
        log: &EditLog,
    ) -> Arc<ProjectedDecorations> {
        let key = (buffer, version, self.generation);
        let mut memo = self
            .projection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((cached, projection)) = memo.as_ref() {
            if *cached == key {
                return projection.clone();
            }
        }
        let projection = Arc::new(self.project_all(rope, log));
        *memo = Some((key, projection.clone()));
        projection
    }

    /// Project every decoration through `log` once and group results by their
    /// projected line. The renderer can then look up per-line decorations in
    /// O(log L) without re-scanning `iter_all()` per visible line.
    pub fn project_all(&self, rope: &Rope, log: &EditLog) -> ProjectedDecorations {
        let mut by_line: BTreeMap<usize, Vec<Decoration>> = BTreeMap::new();
        for (_, dec) in self.iter_all() {
            let Some(projected) = Self::project_decoration(dec, log) else {
                continue;
            };
            let projected_line = if projected <= rope.len_chars() {
                rope.char_to_line(projected)
            } else {
                rope.char_to_line(rope.len_chars())
            };
            let mut cloned = dec.clone();
            match &mut cloned.placement {
                DecorationPlacement::Inline { char_offset }
                | DecorationPlacement::EndOfLine { char_offset } => {
                    *char_offset = projected;
                }
            }
            by_line.entry(projected_line).or_default().push(cloned);
        }
        for line_decs in by_line.values_mut() {
            sort_decorations_in_line(line_decs);
        }
        ProjectedDecorations { by_line }
    }
}

/// Sort a single line's decorations: inline before EOL, then by `char_offset`,
/// then by priority.
fn sort_decorations_in_line(line_decs: &mut [Decoration]) {
    line_decs.sort_by(|a, b| {
        let pos_a = match &a.placement {
            DecorationPlacement::Inline { char_offset } => (0, *char_offset),
            DecorationPlacement::EndOfLine { .. } => (1, usize::MAX),
        };
        let pos_b = match &b.placement {
            DecorationPlacement::Inline { char_offset } => (0, *char_offset),
            DecorationPlacement::EndOfLine { .. } => (1, usize::MAX),
        };
        pos_a.cmp(&pos_b).then(a.priority.cmp(&b.priority))
    });
}

/// Snapshot of decorations projected through the edit log for a single render
/// pass. Built once at the start of rendering (see
/// [`DecorationMap::project_all`]) so the per-visible-line lookups don't have
/// to re-scan `iter_all()` and re-project each decoration.
///
/// The `char_offset` inside each decoration has already been projected forward.
#[derive(Debug, Default, Clone)]
pub struct ProjectedDecorations {
    by_line: BTreeMap<usize, Vec<Decoration>>,
}

impl ProjectedDecorations {
    /// Decorations whose projected line equals `line`, in sort order.
    pub fn for_line(&self, line: usize) -> &[Decoration] {
        self.by_line.get(&line).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// A 64-bit fingerprint of the decorations on `line`, suitable for
    /// per-line render cache invalidation. Lines with no decorations always
    /// hash to the same value, so unrelated lines don't invalidate when an
    /// LSP push only touches a different line.
    pub fn line_hash(&self, line: usize) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for dec in self.for_line(line) {
            dec.placement.char_offset().hash(&mut hasher);
            // text differentiates same-position decorations (e.g. inlay hint
            // label changes); display_width covers width-affecting changes.
            dec.text.hash(&mut hasher);
            dec.display_width.hash(&mut hasher);
            // Style/source don't affect rendered output if text is identical,
            // but include them to be safe — they're cheap to fold in.
            match dec.placement {
                DecorationPlacement::Inline { .. } => 0u8.hash(&mut hasher),
                DecorationPlacement::EndOfLine { .. } => 1u8.hash(&mut hasher),
            }
        }
        hasher.finish()
    }

    /// Lines (ascending) that carry at least one inline decoration.
    pub fn inline_lines(&self) -> impl Iterator<Item = usize> + '_ {
        self.by_line
            .iter()
            .filter(|(_, decorations)| decorations.iter().any(|d| d.placement.is_inline()))
            .map(|(&line, _)| line)
    }

    /// EOL decorations for the given projected line.
    pub fn eol_for_line(&self, line: usize) -> Vec<&Decoration> {
        self.for_line(line)
            .iter()
            .filter(|d| matches!(d.placement, DecorationPlacement::EndOfLine { .. }))
            .collect()
    }

    /// `(char_idx_in_line, display_width)` pairs for inline decorations on
    /// the given projected line, sorted by char_idx (matches the storage order
    /// produced by `project_all`).
    pub fn inline_decorations_for_line(&self, line: usize, rope: &Rope) -> Vec<(usize, usize)> {
        let line_start = line_start_char(rope, line);
        self.for_line(line)
            .iter()
            .filter_map(|d| match d.placement {
                DecorationPlacement::Inline { char_offset } => {
                    Some((char_offset.saturating_sub(line_start), d.display_width))
                }
                _ => None,
            })
            .collect()
    }

    /// Total display width of inline decorations on `line` that render to the
    /// left of `char_idx`. Mirrors `DecorationMap::inline_width_before` but
    /// operates on projected offsets.
    pub fn inline_width_before(&self, line: usize, char_idx: usize, rope: &Rope) -> usize {
        let line_start = line_start_char(rope, line);
        let line_len = crate::display::line_content_len(rope, line);
        self.for_line(line)
            .iter()
            .filter_map(|d| match d.placement {
                DecorationPlacement::Inline { char_offset } => {
                    let idx = char_offset.saturating_sub(line_start);
                    if idx < char_idx || (idx == char_idx && idx < line_len) {
                        Some(d.display_width)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .sum()
    }
}

// ---------------------------------------------------------------------------
// LSP → Decoration conversion helpers
// ---------------------------------------------------------------------------

/// Convert LSP inlay hints into inline decorations with rope-anchored offsets.
///
/// `line_text` returns the text of a given line (without trailing newline).
/// Used to convert LSP UTF-16 offsets to char indices.
/// The rope is used to compute absolute char offsets from (line, char_idx).
/// `source_version` is the buffer version the hints were computed against
/// (from the originating LSP request's `buffer_version`); stored on each
/// produced decoration so the projected accessors can replay later edits.
pub fn decorations_from_inlay_hints<F>(
    hints: &[lsp_types::InlayHint],
    rope: &Rope,
    line_text: F,
    source_version: u64,
) -> Vec<Decoration>
where
    F: Fn(usize) -> String,
{
    let hint_style = DecorationStyle::new(Color::Rgb(120, 120, 140)).with_italic();

    hints
        .iter()
        .map(|hint| {
            let line = hint.position.line as usize;
            let utf16_col = hint.position.character;
            // Convert UTF-16 offset → char index.
            let text_for_line = line_text(line);
            let char_idx = crate::lsp::utf16_to_char_col(&text_for_line, utf16_col);
            // Convert to absolute rope char offset.
            let char_offset = if line < rope.len_lines() {
                line_start_char(rope, line) + char_idx
            } else {
                rope.len_chars()
            };

            let label = match &hint.label {
                lsp_types::InlayHintLabel::String(s) => s.clone(),
                lsp_types::InlayHintLabel::LabelParts(parts) => {
                    parts.iter().map(|p| &*p.value).collect::<String>()
                }
            };

            let text = if hint.padding_right.unwrap_or(false) {
                format!("{} ", label)
            } else {
                label
            };

            // Inlay-hint labels are rendered verbatim (no tab expansion), so the
            // tab_width passed here is immaterial — pass 1. A server that put a
            // literal `\t` in a label would desync this width from what the
            // terminal advances; vanishingly rare and not handled.
            let display_width = crate::display::display_width(&text, 1);

            Decoration {
                placement: DecorationPlacement::Inline { char_offset },
                source: DecorationSource::InlayHint,
                text,
                display_width,
                style: hint_style.clone(),
                priority: 10,
                source_version,
            }
        })
        .collect()
}

/// Diagnostic severity icon and colors, matching the existing renderer style.
///
/// Missing or out-of-range severity is treated as `ERROR` — consistent with
/// `diagnostic_counts` and VS Code's behavior. (OV-00270)
fn diagnostic_style(
    severity: Option<lsp_types::DiagnosticSeverity>,
) -> (&'static str, DecorationStyle) {
    use lsp_types::DiagnosticSeverity;
    let error_style = || {
        (
            "",
            DecorationStyle::new(Color::Red)
                .with_bg(Color::Rgb(60, 20, 20))
                .with_italic(),
        )
    };
    match severity {
        Some(DiagnosticSeverity::WARNING) => (
            "",
            DecorationStyle::new(Color::Yellow)
                .with_bg(Color::Rgb(60, 50, 20))
                .with_italic(),
        ),
        Some(DiagnosticSeverity::INFORMATION) => (
            "",
            DecorationStyle::new(Color::Cyan)
                .with_bg(Color::Rgb(20, 40, 60))
                .with_italic(),
        ),
        Some(DiagnosticSeverity::HINT) => (
            "",
            DecorationStyle::new(Color::Gray)
                .with_bg(Color::Rgb(40, 40, 40))
                .with_italic(),
        ),
        // ERROR, missing severity, or any unknown value.
        _ => error_style(),
    }
}

/// Convert LSP diagnostics into end-of-line decorations with rope-anchored offsets.
///
/// Only the first (highest-severity) diagnostic per line is converted,
/// matching the existing renderer behavior.
/// `source_version` is the buffer version the diagnostics were computed
/// against (from the originating refresh's `buffer_version`); stored on each
/// produced decoration so the projected accessors can replay later edits.
pub fn decorations_from_diagnostics(
    diagnostics: &[lsp_types::Diagnostic],
    rope: &Rope,
    source_version: u64,
) -> Vec<Decoration> {
    use std::collections::HashMap;

    // Group by line, keep highest severity per line.
    let mut best_per_line: HashMap<usize, &lsp_types::Diagnostic> = HashMap::new();
    for diag in diagnostics {
        let line = diag.range.start.line as usize;
        let entry = best_per_line.entry(line).or_insert(diag);
        let severity_ord = |s: Option<lsp_types::DiagnosticSeverity>| -> u32 {
            match s {
                Some(lsp_types::DiagnosticSeverity::WARNING) => 2,
                Some(lsp_types::DiagnosticSeverity::INFORMATION) => 3,
                Some(lsp_types::DiagnosticSeverity::HINT) => 4,
                // ERROR, missing, or unknown severity → ranked as ERROR. (OV-00270)
                _ => 1,
            }
        };
        let entry_sev = severity_ord(entry.severity);
        let this_sev = severity_ord(diag.severity);
        if this_sev < entry_sev {
            *entry = diag;
        }
    }

    best_per_line
        .into_iter()
        .map(|(line, diag)| {
            let (icon, style) = diagnostic_style(diag.severity);
            // First line only, with any tabs flattened to a space: this text is
            // appended to the rendered line verbatim (no tab expansion), so a
            // stray `\t` would desync `display_width` / the wrap map from where
            // the terminal's tab stop actually lands.
            let msg = diag.message.lines().next().unwrap_or("").replace('\t', " ");
            let text = format!("{} {}", icon, msg);
            let display_width = crate::display::display_width(&text, 1);

            let priority = match diag.severity {
                Some(lsp_types::DiagnosticSeverity::WARNING) => 1,
                Some(lsp_types::DiagnosticSeverity::INFORMATION) => 2,
                // ERROR, missing, or unknown severity → highest priority. (OV-00270)
                _ => 0,
            };

            // Anchor to the start of the line in the rope.
            let char_offset = if line < rope.len_lines() {
                line_start_char(rope, line)
            } else {
                rope.len_chars()
            };

            Decoration {
                placement: DecorationPlacement::EndOfLine { char_offset },
                source: DecorationSource::Diagnostic,
                text,
                display_width,
                style,
                priority,
                source_version,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test rope: "let x = 1;\nlet y = 2;\nlet z = 3;\n"
    ///   line 0: chars  0..11  "let x = 1;\n"
    ///   line 1: chars 11..22  "let y = 2;\n"
    ///   line 2: chars 22..33  "let z = 3;\n"
    fn test_rope() -> Rope {
        Rope::from_str("let x = 1;\nlet y = 2;\nlet z = 3;\n")
    }

    fn inline_at(char_offset: usize, text: &str, source: DecorationSource) -> Decoration {
        let display_width = text.len(); // ASCII for tests
        Decoration {
            placement: DecorationPlacement::Inline { char_offset },
            source,
            text: text.to_string(),
            display_width,
            style: DecorationStyle::new(Color::Gray).with_italic(),
            priority: 0,
            source_version: 0,
        }
    }

    fn eol_at(char_offset: usize, text: &str, source: DecorationSource) -> Decoration {
        let display_width = text.len();
        Decoration {
            placement: DecorationPlacement::EndOfLine { char_offset },
            source,
            text: text.to_string(),
            display_width,
            style: DecorationStyle::new(Color::Red),
            priority: 0,
            source_version: 0,
        }
    }

    #[test]
    fn replace_source_inserts_and_retrieves() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        let gen_before = map.generation;

        // char 5 on line 0 = offset 5; char 10 on line 2 = offset 22+10=32
        map.replace_source(
            DecorationSource::InlayHint,
            vec![
                inline_at(5, ": String", DecorationSource::InlayHint),
                inline_at(32, "count: ", DecorationSource::InlayHint),
            ],
            &rope,
        );

        assert_eq!(map.for_line(0).len(), 1);
        assert_eq!(map.for_line(0)[0].text, ": String");
        assert_eq!(map.for_line(2).len(), 1);
        assert!(map.for_line(1).is_empty());
        assert!(map.generation > gen_before);
    }

    #[test]
    fn replace_source_replaces_only_same_source() {
        let rope = test_rope();
        let mut map = DecorationMap::new();

        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, ": String", DecorationSource::InlayHint)],
            &rope,
        );
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(
                0,
                "error: unused variable",
                DecorationSource::Diagnostic,
            )],
            &rope,
        );

        assert_eq!(map.for_line(0).len(), 2);

        // Replace inlay hints with new set
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(3, ": i32", DecorationSource::InlayHint)],
            &rope,
        );

        assert_eq!(map.for_line(0).len(), 2);
        // Inline (InlayHint) should be first, then EOL (Diagnostic)
        assert_eq!(map.for_line(0)[0].text, ": i32");
        assert_eq!(map.for_line(0)[1].text, "error: unused variable");
    }

    #[test]
    fn replace_source_with_empty_removes_all_from_source() {
        let rope = test_rope();
        let mut map = DecorationMap::new();

        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, ": String", DecorationSource::InlayHint)],
            &rope,
        );
        let gen_before = map.generation;

        map.replace_source(DecorationSource::InlayHint, vec![], &rope);

        assert!(map.for_line(0).is_empty());
        assert!(map.generation > gen_before);
    }

    #[test]
    fn no_op_replace_does_not_bump_generation() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        let generation = map.generation;

        map.replace_source(DecorationSource::Diagnostic, vec![], &rope);

        assert_eq!(map.generation, generation);
    }

    #[test]
    fn inline_width_before() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        // line 0 content is "let x = 1;" (10 chars). char_idx 3 = offset 3 (a
        // real character: 'x'); char_idx 10 = offset 10 (== line content length,
        // i.e. an end-of-line hint, like a trailing return-type annotation).
        map.replace_source(
            DecorationSource::InlayHint,
            vec![
                inline_at(3, ": i32", DecorationSource::InlayHint), // 5 cols at char 3
                inline_at(10, ": String", DecorationSource::InlayHint), // 8 cols at char 10 (EOL)
            ],
            &rope,
        );

        // Before any hint
        assert_eq!(map.inline_width_before(0, 2, &rope), 0);
        // Cursor sits on 'x' (char 3): the hint inserted at char 3 renders to
        // its left, so it counts.
        assert_eq!(map.inline_width_before(0, 3, &rope), 5);
        // Between hints
        assert_eq!(map.inline_width_before(0, 7, &rope), 5);
        // Cursor at char 10 == end of line (where insert-mode `A` lands): the
        // EOL hint renders *after* the cursor, so only the inline hint at char 3
        // counts. (OV-00260 — the old `<=` wrongly returned 13 here.)
        assert_eq!(map.inline_width_before(0, 10, &rope), 5);
        // Different line
        assert_eq!(map.inline_width_before(1, 10, &rope), 0);
    }

    #[test]
    fn eol_hint_not_counted_for_cursor_at_eol() {
        // Regression for OV-00260: an inlay hint anchored at the end of a line
        // (the common return-type / inferred-type position) must not shift the
        // insert-mode cursor that sits at the same char index — the hint
        // renders to the right of that cursor.
        let rope = test_rope(); // line 0 content "let x = 1;" → 10 chars
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(10, ": i32", DecorationSource::InlayHint)],
            &rope,
        );
        let log = crate::edit_log::EditLog::new();

        // Cursor at the last real char (normal-mode `$`): unaffected.
        assert_eq!(map.inline_width_before(0, 9, &rope), 0);
        assert_eq!(
            map.project_all(&rope, &log)
                .inline_width_before(0, 9, &rope),
            0
        );
        // Cursor one past the last char (insert-mode `A`): still unaffected.
        assert_eq!(map.inline_width_before(0, 10, &rope), 0);
        assert_eq!(
            map.project_all(&rope, &log)
                .inline_width_before(0, 10, &rope),
            0
        );
    }

    #[test]
    fn inline_generation_ignores_end_of_line_sources() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(0, "error", DecorationSource::Diagnostic)],
            &rope,
        );
        assert_eq!(
            map.inline_generation(),
            0,
            "EOL text cannot change wrapping"
        );
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, ": i32", DecorationSource::InlayHint)],
            &rope,
        );
        let with_hint = map.inline_generation();
        assert_ne!(with_hint, 0);
        map.replace_source(DecorationSource::Fold, vec![], &rope);
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(11, "other", DecorationSource::Diagnostic)],
            &rope,
        );
        assert_eq!(map.inline_generation(), with_hint);
        map.replace_source(DecorationSource::InlayHint, vec![], &rope);
        assert_ne!(map.inline_generation(), with_hint, "removing a hint counts");
        let removed = map.inline_generation();
        map.clear();
        assert_eq!(map.inline_generation(), removed, "no inline left to clear");
    }

    /// The projection is computed once per (buffer, version, decoration set)
    /// and shared until one of them changes.
    #[test]
    fn projection_is_shared_until_the_text_or_the_decorations_change() {
        let rope = test_rope();
        let log = crate::edit_log::EditLog::new();
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, ": i32", DecorationSource::InlayHint)],
            &rope,
        );
        let first = map.projected(1, 7, &rope, &log);
        assert!(Arc::ptr_eq(&first, &map.projected(1, 7, &rope, &log)));
        assert_eq!(first.for_line(0).len(), 1);
        assert!(!Arc::ptr_eq(&first, &map.projected(1, 8, &rope, &log)));
        let again = map.projected(1, 8, &rope, &log);
        assert!(!Arc::ptr_eq(&again, &map.projected(2, 8, &rope, &log)));
        let before = map.projected(2, 8, &rope, &log);
        map.replace_source(DecorationSource::InlayHint, vec![], &rope);
        let after = map.projected(2, 8, &rope, &log);
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(after.for_line(0).is_empty());
    }

    #[test]
    fn inline_for_line_and_eol_for_line() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, ": String", DecorationSource::InlayHint)],
            &rope,
        );
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(0, "unused variable", DecorationSource::Diagnostic)],
            &rope,
        );

        assert_eq!(map.inline_for_line(0).len(), 1);
        assert_eq!(map.eol_for_line(0).len(), 1);
    }

    #[test]
    fn sort_order_inline_before_eol_then_by_position() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(0, "error", DecorationSource::Diagnostic)],
            &rope,
        );
        map.replace_source(
            DecorationSource::InlayHint,
            vec![
                inline_at(10, "b_hint", DecorationSource::InlayHint),
                inline_at(3, "a_hint", DecorationSource::InlayHint),
            ],
            &rope,
        );

        let decs = map.for_line(0);
        assert_eq!(decs.len(), 3);
        // Inline at char 3 first
        assert_eq!(decs[0].text, "a_hint");
        // Inline at char 10 second
        assert_eq!(decs[1].text, "b_hint");
        // EOL last
        assert_eq!(decs[2].text, "error");
    }

    #[test]
    fn clear_empties_and_bumps_generation() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        map.replace_source(
            DecorationSource::InlayHint,
            vec![inline_at(5, "hint", DecorationSource::InlayHint)],
            &rope,
        );
        let gen_before = map.generation;

        map.clear();

        assert!(map.is_empty());
        assert!(map.generation > gen_before);
    }

    #[test]
    fn clear_on_empty_map_is_noop() {
        let mut map = DecorationMap::new();
        let generation = map.generation;

        map.clear();

        assert_eq!(map.generation, generation);
    }

    #[test]
    fn iter_all_yields_every_decoration_in_line_order() {
        let rope = test_rope();
        let mut map = DecorationMap::new();
        // Two inline hints on line 0, one EOL diagnostic on line 1.
        map.replace_source(
            DecorationSource::InlayHint,
            vec![
                inline_at(3, "a", DecorationSource::InlayHint),
                inline_at(7, "b", DecorationSource::InlayHint),
            ],
            &rope,
        );
        map.replace_source(
            DecorationSource::Diagnostic,
            vec![eol_at(11, "err", DecorationSource::Diagnostic)],
            &rope,
        );

        let collected: Vec<(usize, String)> = map
            .iter_all()
            .map(|(line, d)| (line, d.text.clone()))
            .collect();

        // BTreeMap walks lines in ascending order; within a line, the sort
        // order established by `sort_all_lines` is preserved.
        assert_eq!(collected.len(), 3);
        assert_eq!(collected[0], (0, "a".to_string()));
        assert_eq!(collected[1], (0, "b".to_string()));
        assert_eq!(collected[2], (1, "err".to_string()));
    }

    #[test]
    fn iter_all_empty_map_is_empty() {
        let map = DecorationMap::new();
        assert_eq!(map.iter_all().count(), 0);
    }

    #[test]
    fn decorations_from_inlay_hints_sets_source_version() {
        let rope = Rope::from_str("let x = 1;\n");
        let hints = vec![lsp_types::InlayHint {
            position: lsp_types::Position::new(0, 5),
            label: lsp_types::InlayHintLabel::String(": i32".to_string()),
            kind: None,
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right: None,
            data: None,
        }];

        let decs = decorations_from_inlay_hints(
            &hints,
            &rope,
            |line_idx| crate::display::line_content(&rope, line_idx),
            42,
        );

        assert_eq!(decs.len(), 1);
        assert_eq!(
            decs[0].source_version, 42,
            "hints should carry the request's buffer_version forward"
        );
        assert_eq!(decs[0].placement.char_offset(), 5);
        assert!(matches!(
            decs[0].placement,
            DecorationPlacement::Inline { .. }
        ));
    }

    // -----------------------------------------------------------------
    // project_offset — pure projection tests (single source of truth
    // for decoration position transforms; see module docs).
    // -----------------------------------------------------------------

    fn ins(offset: usize, text: &str) -> Edit {
        Edit::Insert {
            offset,
            text: text.to_string(),
        }
    }

    fn del(offset: usize, text: &str) -> Edit {
        Edit::Delete {
            offset,
            text: text.to_string(),
        }
    }

    fn refs(edits: &[Edit]) -> Vec<&Edit> {
        edits.iter().collect()
    }

    #[test]
    fn project_offset_empty_edits_is_identity() {
        assert_eq!(project_offset(5, &[]), Some(5));
        assert_eq!(project_offset(0, &[]), Some(0));
        assert_eq!(project_offset(usize::MAX / 2, &[]), Some(usize::MAX / 2));
    }

    #[test]
    fn project_offset_insert_before_shifts_forward() {
        let edits = [ins(0, "abc")];
        // Anchor at 5, insert 3 chars at 0 → anchor moves to 8.
        assert_eq!(project_offset(5, &refs(&edits)), Some(8));
    }

    #[test]
    fn project_offset_insert_after_anchor_unchanged() {
        let edits = [ins(10, "abc")];
        // Anchor at 5, insert at 10 (strictly after) → unchanged.
        assert_eq!(project_offset(5, &refs(&edits)), Some(5));
    }

    #[test]
    fn project_offset_insert_at_anchor_shifts_forward() {
        // Inclusive-before semantics: an insertion *at* the anchor offset shifts
        // the anchor forward (`off >= offset`), so a hint stays to the right of
        // text typed at its anchor position.
        let edits = [ins(5, "X")];
        assert_eq!(project_offset(5, &refs(&edits)), Some(6));
    }

    #[test]
    fn project_offset_delete_before_shifts_back() {
        let edits = [del(0, "abc")];
        // Anchor at 10, delete 3 chars from [0, 3) → anchor moves to 7.
        assert_eq!(project_offset(10, &refs(&edits)), Some(7));
    }

    #[test]
    fn project_offset_delete_after_anchor_unchanged() {
        let edits = [del(20, "abc")];
        // Anchor at 10, delete at 20 → unchanged.
        assert_eq!(project_offset(10, &refs(&edits)), Some(10));
    }

    #[test]
    fn project_offset_delete_strictly_inside_returns_none() {
        // Delete [4, 9) — anchor at 5, 6, 7, 8 is strictly inside → None.
        let edits = [del(4, "x = 1")];
        assert_eq!(project_offset(5, &refs(&edits)), None);
        assert_eq!(project_offset(6, &refs(&edits)), None);
        assert_eq!(project_offset(8, &refs(&edits)), None);
    }

    #[test]
    fn project_offset_delete_at_start_boundary_unchanged() {
        // Delete [4, 9) — anchor at 4 (equal to start) is treated as "before
        // the delete" and kept unchanged (pos >= end false, pos > offset
        // false → else branch).
        let edits = [del(4, "x = 1")];
        assert_eq!(project_offset(4, &refs(&edits)), Some(4));
    }

    #[test]
    fn project_offset_delete_at_end_boundary_shifts_back() {
        // Delete [4, 9) — anchor at 9 (equal to end) passes the `>= end`
        // branch and shifts back by the delete length.
        let edits = [del(4, "x = 1")];
        assert_eq!(project_offset(9, &refs(&edits)), Some(4));
    }

    #[test]
    fn project_offset_multi_edit_composes_left_to_right() {
        // Anchor at 10.
        // 1. Insert "ab" at 0 → anchor at 12.
        // 2. Delete "xy" at [5, 7) → anchor at 12 (past end, shift back by 2) = 10.
        // 3. Insert "c" at 10 → anchor at 11 (inclusive-before).
        let edits = [ins(0, "ab"), del(5, "xy"), ins(10, "c")];
        assert_eq!(project_offset(10, &refs(&edits)), Some(11));
    }

    #[test]
    fn project_offset_multi_edit_drops_when_later_delete_engulfs() {
        // Anchor at 5. First edit leaves it there; second deletes [3, 8) which
        // engulfs it.
        let edits = [ins(20, "tail"), del(3, "abcde")];
        assert_eq!(project_offset(5, &refs(&edits)), None);
    }

    #[test]
    fn decorations_from_diagnostics_sets_source_version() {
        let rope = Rope::from_str("let x = 1;\n");
        let diags = vec![lsp_types::Diagnostic {
            range: lsp_types::Range::new(
                lsp_types::Position::new(0, 4),
                lsp_types::Position::new(0, 5),
            ),
            severity: Some(lsp_types::DiagnosticSeverity::ERROR),
            message: "bad".to_string(),
            ..lsp_types::Diagnostic::default()
        }];

        let decs = decorations_from_diagnostics(&diags, &rope, 7);

        assert_eq!(decs.len(), 1);
        assert_eq!(
            decs[0].source_version, 7,
            "diagnostics should carry the refresh's buffer_version forward"
        );
        assert!(matches!(
            decs[0].placement,
            DecorationPlacement::EndOfLine { .. }
        ));
    }

    #[test]
    fn diagnostics_missing_severity_treated_as_error() {
        // OV-00270: a diagnostic with no severity is styled, prioritized, and
        // ranked like an ERROR (matching VS Code / `diagnostic_counts`).
        let rope = Rope::from_str("let x = 1;\nlet y = 2;\n");
        let diags = vec![
            lsp_types::Diagnostic {
                range: lsp_types::Range::new(
                    lsp_types::Position::new(0, 0),
                    lsp_types::Position::new(0, 1),
                ),
                severity: None,
                message: "no severity".to_string(),
                ..lsp_types::Diagnostic::default()
            },
            // On line 1: a WARNING plus a no-severity item — the no-severity
            // one must win the "highest severity per line" pick.
            lsp_types::Diagnostic {
                range: lsp_types::Range::new(
                    lsp_types::Position::new(1, 0),
                    lsp_types::Position::new(1, 1),
                ),
                severity: Some(lsp_types::DiagnosticSeverity::WARNING),
                message: "just a warning".to_string(),
                ..lsp_types::Diagnostic::default()
            },
            lsp_types::Diagnostic {
                range: lsp_types::Range::new(
                    lsp_types::Position::new(1, 2),
                    lsp_types::Position::new(1, 3),
                ),
                severity: None,
                message: "outranks the warning".to_string(),
                ..lsp_types::Diagnostic::default()
            },
        ];

        // `diagnostic_style(None)` must match `diagnostic_style(ERROR)` exactly.
        assert_eq!(
            diagnostic_style(None),
            diagnostic_style(Some(lsp_types::DiagnosticSeverity::ERROR)),
            "missing severity must be styled as ERROR"
        );
        assert_ne!(
            diagnostic_style(None).1.fg,
            diagnostic_style(Some(lsp_types::DiagnosticSeverity::WARNING))
                .1
                .fg,
            "and not as WARNING"
        );

        let decs = decorations_from_diagnostics(&diags, &rope, 0);
        assert_eq!(decs.len(), 2, "one EOL decoration per line");
        for d in &decs {
            assert_eq!(d.priority, 0, "missing-severity diags get ERROR priority");
            assert_eq!(
                d.style.fg,
                Some(Color::Red),
                "missing-severity diags get the ERROR color"
            );
        }
        // The line-1 winner is the no-severity item, not the WARNING.
        // Line 1 of "let x = 1;\nlet y = 2;\n" starts at char 11.
        let line1 = decs
            .iter()
            .find(|d| d.placement.char_offset() == 11)
            .expect("a line-1 decoration");
        assert!(
            line1.text.contains("outranks the warning"),
            "no-severity item should outrank the WARNING on line 1, got: {:?}",
            line1.text
        );
    }
}
