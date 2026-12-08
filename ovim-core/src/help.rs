//! `:help`: the user documentation, embedded at compile time, plus a
//! reference of every `:set` option, and the rules that turn a topic
//! (`signbase`, `:GitDiff`, `<Space>gd`, `options.md#wrap`) into a place to
//! show.

/// One page of the user documentation.
pub struct HelpPage {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub summary: &'static str,
    pub text: &'static str,
}

/// Pages in the order topics are searched: an earlier page wins a tie.
pub const PAGES: &[HelpPage] = &[
    HelpPage {
        name: "keys",
        aliases: &["keybindings", "keymap", "mappings", "leader", "keys.md"],
        summary: "Keys ovim adds to Vim's: LSP, search, git, run, debug, test, AI",
        text: include_str!("../../user-docs/keys.md"),
    },
    HelpPage {
        name: "options",
        aliases: &["set", "opt", "option", "options.md"],
        summary: "`:set` options with examples",
        text: include_str!("../../user-docs/options.md"),
    },
    HelpPage {
        name: "configuration",
        aliases: &["config", "init.lua", "lua", "configuration.md"],
        summary: "init.lua, languages.toml, pull base, git signs",
        text: include_str!("../../user-docs/configuration.md"),
    },
    HelpPage {
        name: "getting-started",
        aliases: &["start", "intro", "review", "getting-started.md"],
        summary: "Build, open files, the branch review, a first tour",
        text: include_str!("../../user-docs/getting-started.md"),
    },
    HelpPage {
        name: "project-tools",
        aliases: &["tools", "git", "project-tools.md"],
        summary: "Replace in files, pickers, completion, inlay hints, folds, git",
        text: include_str!("../../user-docs/project-tools.md"),
    },
    HelpPage {
        name: "running-and-debugging",
        aliases: &["run", "debug", "debugging", "running-and-debugging.md"],
        summary: "Run and debug code, breakpoints, run console, debug.toml",
        text: include_str!("../../user-docs/running-and-debugging.md"),
    },
    HelpPage {
        name: "languages",
        aliases: &["lsp", "language-support", "LANGUAGE_SUPPORT.md"],
        summary: "Supported languages, language servers, adding a language",
        text: include_str!("../../user-docs/LANGUAGE_SUPPORT.md"),
    },
    HelpPage {
        name: "ai",
        aliases: &["chat", "ai.md"],
        summary: "AI chat, providers, skills, API keys",
        text: include_str!("../../user-docs/ai.md"),
    },
    HelpPage {
        name: "headless",
        aliases: &["api", "automation", "session", "sessions", "headless.md"],
        summary: "Headless sessions, the REST API, CLI subcommands",
        text: include_str!("../../user-docs/headless.md"),
    },
    HelpPage {
        name: "mcp",
        aliases: &["MCP.md"],
        summary: "MCP tools and resources, client setup",
        text: include_str!("../../user-docs/MCP.md"),
    },
    HelpPage {
        name: "terminal",
        aliases: &["term", "shell", "terminal.md"],
        summary: "`:terminal`, `:shell` and `:!command`",
        text: include_str!("../../user-docs/terminal.md"),
    },
    HelpPage {
        name: "pseudocode",
        aliases: &["pseudo", "pseudocode.md"],
        summary: "The `:set pseudo` reading view",
        text: include_str!("../../user-docs/pseudocode.md"),
    },
    HelpPage {
        name: "troubleshooting",
        aliases: &["problems", "faq", "troubleshooting.md"],
        summary: "Common problems with sessions, language servers and dependencies",
        text: include_str!("../../user-docs/troubleshooting.md"),
    },
];

/// One `:set` option, for `:help {option}` and the option list in `:help`.
pub struct OptionHelp {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub summary: &'static str,
    /// The page that documents it, or "" when the summary is all there is.
    pub page: &'static str,
    /// A heading of that page (`## Wrap`) or text on the line to jump to.
    pub anchor: &'static str,
}

const fn opt(
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
    page: &'static str,
    anchor: &'static str,
) -> OptionHelp {
    OptionHelp {
        name,
        aliases,
        summary,
        page,
        anchor,
    }
}

/// Every option `:set` knows, alphabetically.
pub const OPTIONS: &[OptionHelp] = &[
    opt(
        "autocomplete",
        &["ac"],
        "Open the completion menu while typing",
        "project-tools",
        "## Completion",
    ),
    opt(
        "autocompletedelay",
        &["acl"],
        "Milliseconds of pause before completion opens",
        "project-tools",
        "## Completion",
    ),
    opt(
        "autocompletemin",
        &["acm"],
        "Identifier characters typed before completion opens",
        "project-tools",
        "## Completion",
    ),
    opt(
        "autoinstall",
        &[],
        "Missing language servers: prompt, auto or off",
        "languages",
        ":set autoinstall=prompt",
    ),
    opt(
        "backup",
        &["bk"],
        "Write a backup file before saving",
        "",
        "",
    ),
    opt(
        "blame",
        &[],
        "Show git blame beside each line (`:blame` toggles)",
        "configuration",
        "`:blame` separately",
    ),
    opt(
        "clipboard",
        &["cb"],
        "Share yank and put with the system clipboard",
        "options",
        "## Clipboard",
    ),
    opt(
        "copyindent",
        &["ci"],
        "Keep the exact whitespace of an existing indent",
        "options",
        "## Tabs and Indentation",
    ),
    opt("cursorline", &["cul"], "Highlight the cursor line", "", ""),
    opt(
        "debug_auto_reload",
        &["debugautoreload"],
        "Hot-swap saved files into a running debug session",
        "running-and-debugging",
        "## Debug and test options",
    ),
    opt(
        "debug_inline_values",
        &["debuginlinevalues"],
        "Show variable values inline while paused",
        "running-and-debugging",
        "## Debug and test options",
    ),
    opt(
        "expandtab",
        &["et"],
        "Insert spaces instead of tabs",
        "options",
        "## Tabs and Indentation",
    ),
    opt(
        "filetreereveal",
        &[],
        "`-` reveals the current file in the file tree",
        "getting-started",
        "## File Explorer",
    ),
    opt(
        "foldcolumn",
        &["fdc"],
        "Width of the fold column: N or auto[:N]",
        "project-tools",
        "The fold column",
    ),
    opt("ignorecase", &["ic"], "Case-insensitive search", "", ""),
    opt(
        "inlay_hints",
        &["inlayhints"],
        "Language-server inlay hints, globally or per language (lang=)",
        "project-tools",
        "## Inlay hints",
    ),
    opt("makeprg", &["mp"], "The program `:make` runs", "", ""),
    opt(
        "mapleader",
        &[],
        "The leader key (default Space)",
        "keys",
        "# Keys",
    ),
    opt(
        "margincolor",
        &[],
        "Background of the margins beside textwidth",
        "options",
        "## Margin Color",
    ),
    opt(
        "marginpadding",
        &[],
        "Unshaded columns between text and margin",
        "options",
        "### Margin Padding",
    ),
    opt(
        "markdownconceal",
        &["mdc"],
        "Hide markdown link and image syntax",
        "",
        "",
    ),
    opt(
        "modifiable",
        &["ma"],
        "Allow editing this buffer",
        "project-tools",
        "`modifiable` off",
    ),
    opt(
        "number",
        &["nu"],
        "Show line numbers",
        "options",
        "## Line Numbers",
    ),
    opt(
        "pseudocode",
        &["pseudo"],
        "Source-mapped reading view for Java and Markdown",
        "pseudocode",
        "# Pseudocode",
    ),
    opt(
        "pullbase",
        &[],
        "Branch the review and git signs compare against",
        "configuration",
        "### Diff review base",
    ),
    opt(
        "relativenumber",
        &["rnu"],
        "Number lines relative to the cursor",
        "options",
        "## Line Numbers",
    ),
    opt(
        "scroll",
        &[],
        "Lines Ctrl-D and Ctrl-U move",
        "options",
        "## Scrolling",
    ),
    opt(
        "scrolloff",
        &[],
        "Lines kept visible above and below the cursor",
        "options",
        "### scrolloff",
    ),
    opt(
        "shiftwidth",
        &["sw"],
        "Indent width of >>, << and auto-indent",
        "options",
        "## Tabs and Indentation",
    ),
    opt(
        "showmatch",
        &["sm"],
        "Highlight the matching bracket",
        "",
        "",
    ),
    opt(
        "sidescroll",
        &[],
        "Columns to scroll sideways when wrap is off",
        "options",
        "### sidescroll / sidescrolloff",
    ),
    opt(
        "sidescrolloff",
        &[],
        "Columns kept visible beside the cursor",
        "options",
        "### sidescroll / sidescrolloff",
    ),
    opt(
        "signbase",
        &[],
        "What gutter git signs compare against: pullbase or head",
        "configuration",
        "### Git signs",
    ),
    opt(
        "smartcase",
        &["scs"],
        "Case-sensitive search when the pattern has capitals",
        "",
        "",
    ),
    opt(
        "softtabstop",
        &["sts"],
        "Insert-mode Tab/Backspace width (-1 follows shiftwidth)",
        "options",
        "## Tabs and Indentation",
    ),
    opt(
        "swapfile",
        &["swf"],
        "Keep a swap file for crash recovery",
        "",
        "",
    ),
    opt(
        "tabstop",
        &["ts"],
        "Display width of a tab",
        "options",
        "## Tabs and Indentation",
    ),
    opt(
        "test_watch",
        &["testwatch"],
        "Run impacted tests on save",
        "running-and-debugging",
        "## Debug and test options",
    ),
    opt(
        "textwidth",
        &["tw"],
        "Maximum text width; content is centered (0 = full)",
        "options",
        "## Text Width",
    ),
    opt("wrap", &[], "Soft-wrap long lines", "options", "## Wrap"),
];

/// Where a topic points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpLocation {
    /// `None` is the generated index (`:help` alone).
    pub page: Option<&'static str>,
    pub needle: Needle,
}

/// What to put the cursor on inside the shown text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Needle {
    Top,
    /// A markdown heading: `## Wrap` matches exactly, a slug (`inlay-hints`)
    /// matches the heading GitHub would give that anchor.
    Heading(String),
    /// The first line containing this text (case-insensitive).
    Text(String),
}

pub fn page(name: &str) -> Option<&'static HelpPage> {
    PAGES.iter().find(|page| {
        page.name.eq_ignore_ascii_case(name)
            || page
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    })
}

pub fn option(name: &str) -> Option<&'static OptionHelp> {
    OPTIONS
        .iter()
        .find(|option| option.name == name || option.aliases.contains(&name))
}

/// The option a topic names: `wrap`, `'wrap'`, `nowrap`, `wrap=…`, `wrap?`,
/// `:set nowrap`, `inlay_hints lang=rust`.
fn option_in(topic: &str) -> Option<&'static OptionHelp> {
    let topic = topic.trim_start_matches(':');
    let topic = topic
        .strip_prefix("set ")
        .or_else(|| topic.strip_prefix("setlocal "))
        .or_else(|| topic.strip_prefix("unset "))
        .unwrap_or(topic)
        .trim_start();
    let name = topic
        .split(|c: char| c.is_whitespace() || "=?!&^+-".contains(c))
        .next()
        .unwrap_or("");
    option(name).or_else(|| name.strip_prefix("no").and_then(option))
}

/// Resolves a `:help` argument. `None` when nothing matches.
pub fn resolve(topic: &str) -> Option<HelpLocation> {
    let topic = topic.trim().trim_matches(|c| c == '\'' || c == '`').trim();
    if !topic.is_empty() && !topic.chars().any(char::is_alphanumeric) {
        return None;
    }
    if topic.is_empty() || matches!(topic, "help" | "index" | "ovim" | "contents") {
        return Some(HelpLocation {
            page: None,
            needle: Needle::Top,
        });
    }
    // A markdown link target: `options.md`, `project-tools.md#inlay-hints`.
    if let Some((file, anchor)) = topic.split_once('#') {
        if let Some(page) = page(file.rsplit('/').next().unwrap_or(file)) {
            return Some(HelpLocation {
                page: Some(page.name),
                needle: Needle::Heading(anchor.to_string()),
            });
        }
    }
    if let Some(option) = option_in(topic) {
        return Some(option_location(option));
    }
    if let Some(page) = page(topic.rsplit('/').next().unwrap_or(topic)) {
        return Some(HelpLocation {
            page: Some(page.name),
            needle: Needle::Top,
        });
    }
    // An Ex command or a key: where the docs first show it as code.
    let code = if let Some(command) = topic.strip_prefix(':') {
        format!("`:{}", command.split_whitespace().next().unwrap_or(command))
    } else {
        format!("`{topic}`")
    };
    let searches = [
        Needle::Text(code),
        Needle::Heading(topic.to_string()),
        Needle::Text(topic.to_string()),
    ];
    for needle in searches {
        if let Some(page) = PAGES
            .iter()
            .find(|page| find_line(page.text, &needle).is_some())
        {
            return Some(HelpLocation {
                page: Some(page.name),
                needle,
            });
        }
    }
    None
}

fn option_location(option: &OptionHelp) -> HelpLocation {
    if option.page.is_empty() {
        return HelpLocation {
            page: None,
            needle: Needle::Text(format!("{} ", option.name)),
        };
    }
    let needle = if option.anchor.starts_with('#') {
        Needle::Heading(option.anchor.to_string())
    } else {
        Needle::Text(option.anchor.to_string())
    };
    HelpLocation {
        page: Some(option.page),
        needle,
    }
}

/// GitHub's anchor for a heading: `Options (\`:set\`)` → `options-set`.
fn slug(heading: &str) -> String {
    heading
        .trim_start_matches('#')
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The 0-based line `needle` points at in `text`, if it is there.
pub fn find_line(text: &str, needle: &Needle) -> Option<usize> {
    match needle {
        Needle::Top => Some(0),
        Needle::Heading(wanted) => {
            let wanted_slug = slug(wanted);
            let headings = || {
                text.lines()
                    .enumerate()
                    .filter(|(_, line)| line.starts_with('#'))
            };
            headings()
                .find(|(_, line)| line.trim() == wanted.trim())
                .or_else(|| headings().find(|(_, line)| slug(line) == wanted_slug))
                .or_else(|| {
                    let wanted = wanted.trim_start_matches('#').trim().to_lowercase();
                    (!wanted.is_empty())
                        .then(|| headings().find(|(_, line)| line.to_lowercase().contains(&wanted)))
                        .flatten()
                })
                .map(|(index, _)| index)
        }
        Needle::Text(wanted) => {
            let wanted = wanted.to_lowercase();
            text.lines()
                .position(|line| line.to_lowercase().contains(&wanted))
        }
    }
}

/// The topic under column `col` of `line` in a help page: a link target, a
/// code span, or the word there.
pub fn topic_at(line: &str, col: usize) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    if col >= chars.len() {
        return None;
    }
    // `[text](target)`
    let mut index = 0;
    while let Some(open) = chars[index..]
        .iter()
        .position(|&c| c == '[')
        .map(|i| i + index)
    {
        let Some(close) = chars[open..]
            .iter()
            .position(|&c| c == ']')
            .map(|i| i + open)
        else {
            break;
        };
        if chars.get(close + 1) == Some(&'(') {
            if let Some(end) = chars[close..]
                .iter()
                .position(|&c| c == ')')
                .map(|i| i + close)
            {
                if (open..=end).contains(&col) {
                    let target: String = chars[close + 2..end].iter().collect();
                    if !target.starts_with("http") {
                        return Some(target);
                    }
                }
                index = end + 1;
                continue;
            }
        }
        index = close + 1;
    }
    // `code`
    let ticks: Vec<usize> = (0..chars.len()).filter(|&i| chars[i] == '`').collect();
    for pair in ticks.chunks(2) {
        if let [start, end] = pair {
            if (*start..=*end).contains(&col) && end > start {
                let code: String = chars[start + 1..*end].iter().collect();
                return (!code.trim().is_empty()).then(|| code.trim().to_string());
            }
        }
    }
    let is_word = |c: char| c.is_alphanumeric() || "_-:<>=!?&.#/".contains(c);
    if !is_word(chars[col]) {
        return None;
    }
    let start = (0..col)
        .rev()
        .take_while(|&i| is_word(chars[i]))
        .last()
        .unwrap_or(col);
    let end = (col..chars.len())
        .take_while(|&i| is_word(chars[i]))
        .last()
        .unwrap_or(col);
    let word: String = chars[start..=end].iter().collect();
    let word = word
        .trim_end_matches(['.', ',', ':', ';'])
        .trim_start_matches('#')
        .to_string();
    word.chars().any(char::is_alphanumeric).then_some(word)
}

/// The `:help` index. `value` reports an option's current setting the way
/// `:set {option}?` does.
pub fn index(value: impl Fn(&str) -> Option<String>) -> String {
    let mut text = String::from(
        "# ovim help\n\n\
         `:help {topic}` opens a page or jumps to an option, a command or a key:\n\
         `:help signbase`, `:help inlay_hints`, `:help :GitDiff`, `:help <Space>gd`.\n\
         In help, `K` follows the topic, option or link under the cursor, `:help`\n\
         returns here, and `:q` closes the help tab.\n\n\
         ## Pages\n\n",
    );
    for page in PAGES {
        text.push_str(&format!(
            "- [{}]({}.md): {}\n",
            page.name, page.name, page.summary
        ));
    }
    text.push_str(
        "\n## Options\n\n\
         Each option with its value in this session. `:set {option}?` shows one,\n\
         `:set {option}!` toggles an on/off option, and `:help {option}` explains it.\n\n\
         ```text\n",
    );
    for option in OPTIONS {
        let current = value(option.name)
            .map(|value| value.trim().replace("\n  ", ", "))
            .unwrap_or_default();
        text.push_str(&format!(
            "{:<20} {:<24} {}\n",
            option.name, current, option.summary
        ));
    }
    text.push_str("```\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(topic: &str) -> (Option<&'static str>, Option<usize>) {
        let location = resolve(topic).unwrap_or_else(|| panic!("no help for {topic}"));
        let text = location.page.map_or("", |name| page(name).unwrap().text);
        (location.page, find_line(text, &location.needle))
    }

    fn line_of(topic: &str) -> String {
        let (page_name, line) = location(topic);
        let page = page(page_name.unwrap()).unwrap();
        page.text.lines().nth(line.unwrap()).unwrap().to_string()
    }

    #[test]
    fn empty_topic_is_the_index() {
        assert_eq!(location(""), (None, Some(0)));
    }

    #[test]
    fn options_jump_to_their_section_in_every_spelling() {
        for topic in [
            "wrap",
            "'wrap'",
            "nowrap",
            "wrap?",
            ":set nowrap",
            "set wrap!",
        ] {
            assert_eq!(line_of(topic), "## Wrap", "{topic}");
        }
        assert_eq!(line_of("tw"), "## Text Width");
        assert_eq!(line_of("inlay_hints lang=rust"), "## Inlay hints");
        assert_eq!(line_of("signbase"), "### Git signs");
    }

    #[test]
    fn every_documented_option_anchor_exists() {
        for option in OPTIONS.iter().filter(|option| !option.page.is_empty()) {
            let location = option_location(option);
            let text = page(option.page)
                .unwrap_or_else(|| panic!("{}: no page {}", option.name, option.page))
                .text;
            assert!(
                find_line(text, &location.needle).is_some(),
                "{}: {:?} not found in {}",
                option.name,
                location.needle,
                option.page
            );
        }
    }

    #[test]
    fn pages_commands_keys_and_links_resolve() {
        assert_eq!(location("keys"), (Some("keys"), Some(0)));
        assert_eq!(location("lsp"), (Some("languages"), Some(0)));
        assert!(line_of(":GitDiff").contains("`:GitDiff"));
        assert!(line_of("<Space>gd").contains("`<Space>gd`"));
        assert_eq!(line_of("project-tools.md#inlay-hints"), "## Inlay hints");
        assert!(resolve("no-such-topic-anywhere").is_none());
    }

    #[test]
    fn topic_at_reads_links_code_and_words() {
        let line = "See [Inlay hints](project-tools.md#inlay-hints) and `:set signbase=head` now.";
        assert_eq!(
            topic_at(line, 6).as_deref(),
            Some("project-tools.md#inlay-hints")
        );
        assert_eq!(topic_at(line, 55).as_deref(), Some(":set signbase=head"));
        assert_eq!(topic_at(line, 76).as_deref(), Some("now"));
        assert_eq!(
            topic_at("wrap                 wrap", 2).as_deref(),
            Some("wrap")
        );
        assert_eq!(topic_at("a  b", 1), None);
        assert_eq!(
            topic_at("## Inlay hints", 0),
            None,
            "a heading marker is no topic"
        );
    }
}
