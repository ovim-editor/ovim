//! Embedded-language injection highlighting.
//!
//! Some grammars (Astro's frontmatter/script/style blocks, HTML/JS
//! interpolations) split embedded regions out into raw-text nodes rather
//! than highlighting them directly — the region needs to be re-parsed with
//! a different grammar entirely. Grammars that need this ship a
//! `injections.scm` query (`LanguageRegistry::get_injection_query`) that
//! marks each such region with a `#set! injection.language "..."`
//! directive; this module walks that query, parses each captured region
//! with the named language's own highlighter, and reports the results back
//! in the outer buffer's line/column coordinate space so callers can
//! overlay them onto the base highlights.

use crate::language_catalog::LanguageCatalog;

use super::highlighter::{rope_byte_slice_cow, RopeTextProvider, SyntaxHighlighter};
use super::theme::HighlightGroup;
use ropey::Rope;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use streaming_iterator::StreamingIterator;
use tree_sitter::{Query, QueryCursor, Tree};

/// A single embedded-language region with its own highlights, already
/// translated into the outer document's line/column coordinates.
#[derive(Debug)]
struct InjectedRegion {
    /// First line covered by this region (0-indexed).
    line_start: usize,
    /// One past the last line covered by this region.
    line_end: usize,
    /// Per-line highlights, index 0 == `line_start`.
    highlights: Vec<Vec<(Range<usize>, HighlightGroup)>>,
}

/// Cache of embedded-language injection highlights for a single buffer.
#[derive(Default)]
pub struct InjectionCache {
    regions: Vec<InjectedRegion>,
    version: u64,
    /// Whether `regions` reflects the latest document state (false after
    /// `invalidate()`, while keeping `highlighters` warm across edits).
    valid: bool,
    /// Cached per-language highlighters (Tree-sitter Parser + compiled Query)
    /// persisted across rebuilds so editing an Astro/embedded-language file
    /// does not recompile injected highlight queries on every edit.
    highlighters: HashMap<String, SyntaxHighlighter>,
}

impl std::fmt::Debug for InjectionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InjectionCache")
            .field("regions", &self.regions)
            .field("version", &self.version)
            .field("valid", &self.valid)
            .field("cached_languages", &self.highlighters.len())
            .finish()
    }
}

impl InjectionCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears stale injected regions after a buffer edit while keeping
    /// compiled per-language highlighters warm for the next rebuild.
    pub fn invalidate(&mut self) {
        self.regions.clear();
        self.valid = false;
    }

    /// Returns whether this cache holds up-to-date injection highlights.
    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// Rebuilds the cache from the host tree by running `injection_query`
    /// against it, re-parsing each captured region with the language named
    /// in its `#set! injection.language` directive.
    pub fn update_from_tree(
        &mut self,
        tree: &Tree,
        source: &str,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
    ) {
        self.update_from_tree_in_line_range(tree, source, injection_query, version, catalog, None);
    }

    /// Rope-aware analogue of [`Self::update_from_tree`]. Queries the host
    /// tree directly over the rope and slices only each captured region.
    pub fn update_from_tree_rope(
        &mut self,
        tree: &Tree,
        rope: &Rope,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
    ) {
        self.update_from_tree_in_line_range_rope(
            tree,
            rope,
            injection_query,
            version,
            catalog,
            None,
        );
    }

    /// Rebuilds injections that intersect a viewport. This keeps the
    /// synchronous post-input path proportional to visible content instead of
    /// reparsing every interpolation in an Astro document on each keystroke.
    pub fn update_from_tree_for_line_range(
        &mut self,
        tree: &Tree,
        source: &str,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
        line_range: Range<usize>,
    ) {
        self.update_from_tree_in_line_range(
            tree,
            source,
            injection_query,
            version,
            catalog,
            Some(line_range),
        );
    }

    /// Rope-aware analogue of [`Self::update_from_tree_for_line_range`].
    pub fn update_from_tree_for_line_range_rope(
        &mut self,
        tree: &Tree,
        rope: &Rope,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
        line_range: Range<usize>,
    ) {
        self.update_from_tree_in_line_range_rope(
            tree,
            rope,
            injection_query,
            version,
            catalog,
            Some(line_range),
        );
    }

    fn update_from_tree_in_line_range(
        &mut self,
        tree: &Tree,
        source: &str,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
        line_range: Option<Range<usize>>,
    ) {
        self.update_from_provider(
            tree,
            source.as_bytes(),
            |range| {
                let end = range.end.min(source.len());
                let start = range.start.min(end);
                Cow::Borrowed(&source[start..end])
            },
            injection_query,
            version,
            catalog,
            line_range,
        );
    }

    fn update_from_tree_in_line_range_rope(
        &mut self,
        tree: &Tree,
        rope: &Rope,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
        line_range: Option<Range<usize>>,
    ) {
        self.update_from_provider(
            tree,
            RopeTextProvider { rope },
            |range| rope_byte_slice_cow(rope, range),
            injection_query,
            version,
            catalog,
            line_range,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn update_from_provider<'a, I, P, F>(
        &mut self,
        tree: &Tree,
        text_provider: P,
        slice_bytes: F,
        injection_query: &Query,
        version: u64,
        catalog: &LanguageCatalog,
        line_range: Option<Range<usize>>,
    ) where
        I: AsRef<[u8]>,
        P: tree_sitter::TextProvider<I>,
        F: Fn(Range<usize>) -> Cow<'a, str>,
    {
        self.regions.clear();
        self.version = version;
        self.valid = true;

        let mut cursor = QueryCursor::new();
        if let Some(lines) = line_range {
            cursor.set_point_range(
                tree_sitter::Point {
                    row: lines.start,
                    column: 0,
                }..tree_sitter::Point {
                    row: lines.end,
                    column: 0,
                },
            );
        }
        let mut matches = cursor.matches(injection_query, tree.root_node(), text_provider);

        while let Some(m) = matches.next() {
            let language_name = injection_query
                .property_settings(m.pattern_index)
                .iter()
                .find(|prop| &*prop.key == "injection.language")
                .and_then(|prop| prop.value.as_deref());
            let Some(language_name) = language_name else {
                continue;
            };
            let Some(language) = catalog.detect_from_info_string(language_name) else {
                continue;
            };
            let Some(syntax) = language.syntax.as_ref() else {
                continue;
            };

            for capture in m.captures {
                let node = capture.node;
                let byte_range = node.byte_range();
                if byte_range.is_empty() {
                    continue;
                }
                let content = slice_bytes(byte_range);
                if content.trim().is_empty() {
                    continue;
                }

                let language_id = language.id();
                if !self.highlighters.contains_key(language_id) {
                    let Ok(highlighter) = SyntaxHighlighter::from_definition(language_id, syntax)
                    else {
                        continue;
                    };
                    self.highlighters
                        .insert(language_id.to_string(), highlighter);
                }
                let highlighter = self
                    .highlighters
                    .get_mut(language_id)
                    .expect("injected highlighter was just inserted");
                highlighter.parse(&content);
                let local_highlights = highlighter.highlights_for_all_lines(&content);
                if local_highlights.is_empty() {
                    continue;
                }

                // `Point::column` is a byte offset within the row here, since
                // parsing runs over UTF-8 bytes throughout — same convention
                // the local highlighter's own byte ranges use, so the two
                // compose with plain addition.
                let start = node.start_position();
                let line_start = start.row;
                let line_end = line_start + local_highlights.len();

                let highlights = local_highlights
                    .into_iter()
                    .enumerate()
                    .map(|(i, line)| {
                        let col_offset = if i == 0 { start.column } else { 0 };
                        line.into_iter()
                            .map(|(range, group)| {
                                (range.start + col_offset..range.end + col_offset, group)
                            })
                            .collect()
                    })
                    .collect();

                self.regions.push(InjectedRegion {
                    line_start,
                    line_end,
                    highlights,
                });
            }
        }
    }

    /// Injected highlights for `line_idx`, if any injection covers it.
    /// Column ranges are in the outer document's byte-offset-within-line
    /// space, ready to overlay onto that line's base highlights.
    pub fn highlights_for_line(
        &self,
        line_idx: usize,
    ) -> Option<&Vec<(Range<usize>, HighlightGroup)>> {
        for region in &self.regions {
            if line_idx >= region.line_start && line_idx < region.line_end {
                let rel = line_idx - region.line_start;
                if rel < region.highlights.len() {
                    return Some(&region.highlights[rel]);
                }
            }
        }
        None
    }

    /// Returns the cache version.
    pub fn version(&self) -> u64 {
        self.version
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{Language, LanguageRegistry};

    fn injection_cache_for(source: &str) -> InjectionCache {
        let ts_language = LanguageRegistry::get_tree_sitter_language(Language::Astro);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_language).unwrap();
        let tree = parser.parse(source, None).unwrap();

        let injection_query = Query::new(
            &ts_language,
            LanguageRegistry::get_injection_query(Language::Astro).unwrap(),
        )
        .unwrap();

        let mut cache = InjectionCache::new();
        cache.update_from_tree(
            &tree,
            source,
            &injection_query,
            1,
            &LanguageCatalog::built_in(),
        );
        cache
    }

    #[test]
    fn frontmatter_js_is_highlighted() {
        let source = "---\nconst title = \"Hello\";\n---\n\n<h1>{title}</h1>\n";
        let cache = injection_cache_for(source);

        // Line 1 is `const title = "Hello";` inside the frontmatter block.
        let highlights = cache
            .highlights_for_line(1)
            .expect("frontmatter line should have injected highlights");
        assert!(highlights
            .iter()
            .any(|(_, group)| *group == HighlightGroup::Keyword));
        assert!(highlights
            .iter()
            .any(|(_, group)| *group == HighlightGroup::String));
    }

    #[test]
    fn script_element_content_is_highlighted() {
        let source = "---\n---\n<script>\nconst x = 1;\n</script>\n";
        let cache = injection_cache_for(source);

        let highlights = cache
            .highlights_for_line(3)
            .expect("script content line should have injected highlights");
        assert!(highlights
            .iter()
            .any(|(_, group)| *group == HighlightGroup::Keyword));
    }

    #[test]
    fn html_line_outside_injection_has_no_entry() {
        let source = "---\n---\n<h1>Hi</h1>\n";
        let cache = injection_cache_for(source);
        assert!(cache.highlights_for_line(2).is_none());
    }

    #[test]
    fn viewport_rebuild_excludes_offscreen_injections() {
        let mut source = String::from("---\nconst seed = 1;\n---\n");
        for i in 0..100 {
            source.push_str(&format!("<p>{{seed + {i}}}</p>\n"));
        }

        let ts_language = LanguageRegistry::get_tree_sitter_language(Language::Astro);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_language).unwrap();
        let tree = parser.parse(&source, None).unwrap();
        let query = Query::new(
            &ts_language,
            LanguageRegistry::get_injection_query(Language::Astro).unwrap(),
        )
        .unwrap();
        let mut cache = InjectionCache::new();

        cache.update_from_tree_for_line_range(
            &tree,
            &source,
            &query,
            1,
            &LanguageCatalog::built_in(),
            20..30,
        );

        assert!(!cache.regions.is_empty());
        assert!(cache
            .regions
            .iter()
            .all(|region| region.line_start < 30 && region.line_end > 20));
        assert!(cache.highlights_for_line(5).is_none());
        assert!(cache.highlights_for_line(25).is_some());
        assert!(cache.highlights_for_line(80).is_none());
    }
    #[test]
    fn interpolation_heavy_astro_builds_all_injection_regions() {
        let mut source = String::from("---\nconst seed = 1;\n---\n");
        for i in 0..500 {
            source.push_str(&format!(
                "<div data-value={{seed + {i}}}>{{seed + {i}}}</div>\n"
            ));
        }

        let started = std::time::Instant::now();
        let cache = injection_cache_for(&source);
        eprintln!(
            "built {} Astro injection regions in {:?}",
            cache.regions.len(),
            started.elapsed()
        );

        assert_eq!(cache.regions.len(), 1001);
        assert!(cache.highlights_for_line(1).is_some());
        assert!(cache.highlights_for_line(502).is_some());
    }

    #[test]
    fn rope_update_matches_str_and_keeps_highlighters_across_invalidate() {
        let source = "---\nconst title = \"Hello\";\n---\n<script>\nconst x = 1;\n</script>\n";
        let ts_language = LanguageRegistry::get_tree_sitter_language(Language::Astro);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        let query = Query::new(
            &ts_language,
            LanguageRegistry::get_injection_query(Language::Astro).unwrap(),
        )
        .unwrap();
        let catalog = LanguageCatalog::built_in();
        let rope = Rope::from_str(source);

        let str_cache = injection_cache_for(source);
        let mut rope_cache = InjectionCache::new();
        rope_cache.update_from_tree_rope(&tree, &rope, &query, 1, &catalog);

        assert!(rope_cache.is_valid());
        assert_eq!(
            rope_cache.highlights_for_line(1),
            str_cache.highlights_for_line(1)
        );
        assert_eq!(
            rope_cache.highlights_for_line(4),
            str_cache.highlights_for_line(4)
        );
        let cached_langs = rope_cache.highlighters.len();
        assert!(cached_langs >= 1);

        rope_cache.invalidate();
        assert!(!rope_cache.is_valid());
        assert!(rope_cache.regions.is_empty());
        assert_eq!(
            rope_cache.highlighters.len(),
            cached_langs,
            "invalidate() must retain compiled embedded highlighters"
        );

        rope_cache.update_from_tree_for_line_range_rope(&tree, &rope, &query, 2, &catalog, 3..6);
        assert!(rope_cache.is_valid());
        assert!(rope_cache.highlights_for_line(1).is_none());
        assert_eq!(
            rope_cache.highlights_for_line(4),
            str_cache.highlights_for_line(4)
        );
    }
}
