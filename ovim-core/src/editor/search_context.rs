use super::{search::Search, SingleLineInput};
use crate::mode::Mode;

/// Visual search state - saved when entering search from visual mode
#[derive(Debug, Clone)]
pub struct VisualSearchState {
    /// Original visual anchor position (line, col) when search was initiated
    pub anchor: (usize, usize),
    /// Original visual mode type (Visual, VisualLine, VisualBlock)
    pub mode: Mode,
}

/// Search-related state for the editor
#[derive(Debug, Clone)]
pub struct SearchContext {
    /// Editable search query (for / and ? commands).
    pub(super) search_input: SingleLineInput,
    /// Search direction: true for forward (/), false for backward (?)
    pub search_forward: bool,
    /// Current search state
    pub current_search: Option<Search>,
    /// Search start position (line, col) - saved when entering search mode, restored on ESC
    pub search_start_pos: Option<(usize, usize)>,
    /// Visual search state - saved when entering search from visual mode
    pub visual_search_state: Option<VisualSearchState>,
    /// Count typed before `/` or `?` (`3/foo<CR>` goes to the third match)
    pub search_count: Option<usize>,
    /// Operator waiting for the search to pick its motion (`d/foo<CR>`)
    pub search_operator: Option<super::Operator>,
    /// What `:s` ran last, for `:s`, `:&`, `:~`, `&` and `g&`
    pub last_substitute: Option<LastSubstitute>,
}

/// The pattern, replacement and flags of a `:substitute`, as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSubstitute {
    pub pattern: String,
    pub replacement: String,
    pub flags: String,
}

impl SearchContext {
    /// Create a new SearchContext with default values
    pub fn new() -> Self {
        Self {
            search_input: SingleLineInput::default(),
            search_forward: true,
            current_search: None,
            search_start_pos: None,
            visual_search_state: None,
            search_count: None,
            search_operator: None,
            last_substitute: None,
        }
    }
}

impl Default for SearchContext {
    fn default() -> Self {
        Self::new()
    }
}
