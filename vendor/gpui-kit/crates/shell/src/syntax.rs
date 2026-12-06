// HERDR: built-in pure-Rust syntax highlighting for script editors, adapted from Base's showcase.
use std::{collections::HashMap, ops::Range, sync::LazyLock};

use gpui::{Context, HighlightStyle, SharedString, Window};
use gpui_base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, Rope,
};
use syntect::{
    parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};

/// Loading the syntax definitions deserializes a few megabytes, so share one set
/// across every highlighter instance.
///
/// HERDR: bat's set through two-face (about 220 syntaxes, among them Nix, TOML,
/// TypeScript, Terraform and Dockerfile) instead of syntect's 75 defaults.
static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// A small, WASM-compatible example adapter for Base's parser-independent
/// highlighting API. Syntect identifies scopes; the application-owned resolver
/// supplies all colors and font styles.
pub(crate) struct SyntectHighlighter {
    language: SharedString,
    syntax: &'static SyntaxReference,
    /// Non-overlapping highlights, ordered by start offset.
    highlights: Vec<(Range<usize>, &'static str)>,
    fold_ranges: Vec<FoldRange>,
    /// Scope ids are cheap to compare but expensive to stringify, so remember
    /// the semantic name each one maps to.
    semantic_names: HashMap<Scope, Option<&'static str>>,
}

impl SyntectHighlighter {
    pub(crate) fn new(language: &str) -> Option<Self> {
        let syntax = find_syntax(language)?;

        Some(Self {
            language: language.to_owned().into(),
            syntax,
            highlights: Vec::new(),
            fold_ranges: Vec::new(),
            semantic_names: HashMap::new(),
        })
    }

    fn push_highlight(&mut self, range: Range<usize>, scopes: &ScopeStack) {
        if range.is_empty() {
            return;
        }

        let name = scopes.scopes.iter().rev().find_map(|scope| {
            *self
                .semantic_names
                .entry(*scope)
                .or_insert_with(|| semantic_name(*scope, self.syntax.name == "Markdown"))
        });
        if let Some(name) = name {
            self.highlights.push((range, name));
        }
    }

    fn reparse(&mut self, text: &str) {
        let mut parser = ParseState::new(self.syntax);
        let mut scopes = ScopeStack::new();
        let mut offset = 0;
        self.highlights.clear();

        for line in LinesWithEndings::from(text) {
            if let Ok(operations) = parser.parse_line(line, &SYNTAX_SET) {
                let mut cursor = 0;
                for (index, operation) in operations {
                    self.push_highlight(offset + cursor..offset + index, &scopes);
                    let _ = scopes.apply(&operation);
                    cursor = index;
                }
                self.push_highlight(offset + cursor..offset + line.len(), &scopes);
            }
            offset += line.len();
        }
    }
}

fn find_syntax(language: &str) -> Option<&'static SyntaxReference> {
    SYNTAX_SET
        .find_syntax_by_token(language)
        .or_else(|| SYNTAX_SET.find_syntax_by_extension(language))
}

impl InputHighlighter for SyntectHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        // `syntect` has no incremental mode, so the whole document is reparsed.
        // Read the rope once and reuse that string for folding too.
        let text = text.to_string();
        self.reparse(&text);
        self.fold_ranges = if folding {
            brace_fold_ranges(&text)
        } else {
            Vec::new()
        };
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        resolve_styles(&self.highlights, range, resolver)
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }

    fn fold_ranges_for_edit(&self, _: Range<usize>, _: &Rope) -> Vec<FoldRange> {
        self.fold_ranges.clone()
    }
}

/// Turn the highlights overlapping `range` into gap-free style runs.
///
/// `highlights` is ordered and non-overlapping, so the first candidate is found
/// by binary search instead of scanning the whole document on every frame.
fn resolve_styles(
    highlights: &[(Range<usize>, &'static str)],
    range: &Range<usize>,
    resolver: &dyn HighlightStyleResolver,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let first = highlights.partition_point(|(highlight, _)| highlight.end <= range.start);
    let mut runs = Vec::new();
    let mut cursor = range.start;

    for (highlight_range, name) in &highlights[first..] {
        if highlight_range.start >= range.end {
            break;
        }

        let start = highlight_range.start.max(range.start);
        let end = highlight_range.end.min(range.end);
        if start >= end || end <= cursor {
            continue;
        }
        if cursor < start {
            runs.push((cursor..start, HighlightStyle::default()));
        }
        runs.push((start..end, resolver.style(name).unwrap_or_default()));
        cursor = end;
    }

    if cursor < range.end {
        runs.push((cursor..range.end, HighlightStyle::default()));
    }
    runs
}

fn semantic_name(scope: Scope, markdown: bool) -> Option<&'static str> {
    let scope = scope.build_string();
    // Other grammars, including reStructuredText, use the same markup prefixes.
    if markdown && let Some(name) = markup_name(&scope) {
        return Some(name);
    }
    // HERDR: diff lines, in any grammar that marks them (Diff, patches in Git
    // commit messages).
    for (prefix, name) in [("markup.inserted", "inserted"), ("markup.deleted", "deleted"), ("markup.changed", "changed")] {
        if scope.starts_with(prefix) {
            return Some(name);
        }
    }
    let name = if scope.starts_with("comment") {
        "comment"
    } else if scope.starts_with("constant.character.escape") {
        "string.escape"
    } else if scope.starts_with("string.regexp") {
        "regexp"
    } else if scope.starts_with("string") {
        "string"
    } else if scope.starts_with("constant.numeric") {
        "number"
    } else if scope.starts_with("constant.language.boolean") {
        "boolean"
    } else if scope.starts_with("keyword.operator") {
        "operator"
    } else if scope.starts_with("keyword") || scope.starts_with("storage") {
        "keyword"
    // HERDR: the finer names VS Code themes color apart. Each falls back to a
    // coarse name (`code_fallback`), so a mod that sets only those still works.
    } else if scope.starts_with("entity.name.tag") {
        "tag"
    } else if scope.starts_with("entity.other.attribute-name") {
        "attribute"
    } else if scope.starts_with("support.type.property-name")
        || scope.starts_with("meta.object-literal.key")
        || scope.starts_with("variable.other.property")
        || scope.starts_with("variable.other.member")
        || scope.starts_with("variable.other.field")
    {
        "property"
    } else if scope.starts_with("entity.name.function") || scope.starts_with("support.function") {
        "function"
    } else if scope.starts_with("entity.name.namespace") || scope.starts_with("entity.name.module") {
        "namespace"
    } else if scope.starts_with("entity.name.type")
        || scope.starts_with("entity.name.class")
        || scope.starts_with("entity.name.enum")
        || scope.starts_with("entity.name.table")
        || scope.starts_with("support.type")
        || scope.starts_with("support.class")
    {
        "type"
    } else if scope.starts_with("variable.parameter") {
        "parameter"
    } else if scope.starts_with("variable.language") {
        "builtin"
    } else if scope.starts_with("entity.name.label") {
        "label"
    } else if scope.starts_with("variable") {
        "variable"
    } else if scope.starts_with("constant") {
        "constant"
    // HERDR: a comment's or a string's delimiters take its color, as in VS Code
    // themes, rather than the plain punctuation color.
    } else if scope.starts_with("punctuation.definition.comment") {
        "comment"
    } else if scope.starts_with("punctuation.definition.string") {
        "string"
    } else if scope.starts_with("punctuation.definition.variable") {
        "variable"
    } else if scope.starts_with("punctuation") {
        "punctuation"
    } else {
        return None;
    };
    Some(name)
}

/// HERDR: Markdown's scopes, so a Markdown editor shows its structure. A marker
/// (`#`, `**`, a list bullet) takes its construct's name rather than
/// `punctuation`, the way VS Code colors it. Lists and links name only their
/// marker and URL: the list item's own text stays plain.
fn markup_name(scope: &str) -> Option<&'static str> {
    const NAMES: &[(&[&str], &str)] = &[
        (
            &["markup.heading", "punctuation.definition.heading"],
            "heading",
        ),
        (&["markup.bold", "punctuation.definition.bold"], "strong"),
        (
            &["markup.italic", "punctuation.definition.italic"],
            "emphasis",
        ),
        (&["markup.raw", "punctuation.definition.raw"], "code"),
        (
            &["markup.quote", "punctuation.definition.blockquote"],
            "quote",
        ),
        (
            &[
                "markup.list.numbered.bullet",
                "markup.list.unnumbered.bullet",
                "punctuation.definition.list_item",
            ],
            "list",
        ),
        (&["markup.underline.link"], "link"),
    ];
    NAMES
        .iter()
        .find(|(prefixes, _)| prefixes.iter().any(|prefix| scope.starts_with(prefix)))
        .map(|(_, name)| *name)
}

/// HERDR: a Markdown name a mod gave no color takes the color of a code name,
/// so a mod that themes `keyword`, `string` and `comment` themes Markdown too.
fn markup_fallback(root: &str) -> Option<&'static str> {
    Some(match root {
        "heading" | "strong" | "list" => "keyword",
        "code" => "string",
        "quote" => "comment",
        "link" => "function",
        _ => return None,
    })
}

/// HERDR: the same for the finer code names, which older mods do not know.
fn code_fallback(root: &str) -> Option<&'static str> {
    Some(match root {
        "tag" | "label" | "builtin" => "keyword",
        "attribute" | "namespace" => "type",
        "property" | "parameter" => "variable",
        "regexp" => "string",
        _ => return None,
    })
}

/// HERDR: the syntax for a file, from an explicit language, then the file's
/// name (`Dockerfile`, `Makefile`), its extension, and its first line (a
/// shebang). Returns the syntax's name, which `EditorState`'s `language`
/// accepts too.
pub fn syntax_name_for(path: Option<&str>, language: Option<&str>, first_line: Option<&str>) -> Option<String> {
    resolve_syntax(path, language, first_line).map(|syntax| syntax.name.clone())
}

fn resolve_syntax(
    path: Option<&str>,
    language: Option<&str>,
    first_line: Option<&str>,
) -> Option<&'static SyntaxReference> {
    if let Some(syntax) = language.filter(|l| !l.is_empty()).and_then(find_syntax) {
        return Some(syntax);
    }
    if let Some(name) = path.and_then(|p| p.rsplit(['/', '\\']).next()).filter(|n| !n.is_empty()) {
        let by_name = SYNTAX_SET.find_syntax_by_extension(name).or_else(|| {
            let extension = name.rsplit_once('.').map(|(_, extension)| extension)?;
            SYNTAX_SET
                .find_syntax_by_extension(extension)
                .or_else(|| SYNTAX_SET.find_syntax_by_extension(&extension.to_ascii_lowercase()))
        });
        if by_name.is_some() {
            return by_name;
        }
    }
    first_line.and_then(|line| SYNTAX_SET.find_syntax_by_first_line(line))
}

/// HERDR: one line's highlights for a mod: `(start, end, name)`, with start and
/// end in UTF-16 code units from the line's start (JavaScript string offsets).
pub type LineHighlight = (usize, usize, &'static str);

/// HERDR: highlights a whole text for `herdr.highlight`, split into lines (at
/// `\n`; a trailing `\r` belongs to its line). Highlights that span lines (a
/// block comment, a multi-line string) are cut at each line end. None when no
/// syntax matches.
pub fn highlight_lines(
    path: Option<&str>,
    language: Option<&str>,
    text: &str,
) -> Option<(String, Vec<Vec<LineHighlight>>)> {
    let first_line = text.lines().next();
    let syntax = resolve_syntax(path, language, first_line)?;
    let mut highlighter = SyntectHighlighter {
        language: syntax.name.clone().into(),
        syntax,
        highlights: Vec::new(),
        fold_ranges: Vec::new(),
        semantic_names: HashMap::new(),
    };
    highlighter.reparse(text);
    let mut lines = Vec::new();
    let mut pending = highlighter.highlights.into_iter().peekable();
    let mut carried: Option<(Range<usize>, &'static str)> = None;
    let mut line_start = 0;
    for line in text.split('\n') {
        let line_end = line_start + line.len();
        let mut out = Vec::new();
        let utf16 = |byte: usize| line[..byte - line_start].encode_utf16().count();
        loop {
            let (range, name) = match carried.take() {
                Some(next) => next,
                None => match pending.next_if(|(range, _)| range.start < line_end) {
                    Some(next) => next,
                    None => break,
                },
            };
            let start = range.start.max(line_start);
            let end = range.end.min(line_end);
            if start < end {
                out.push((utf16(start), utf16(end), name));
            }
            if range.end > line_end + 1 {
                // The newline itself is not part of a line; continue after it.
                carried = Some((line_end + 1..range.end, name));
                break;
            }
        }
        lines.push(out);
        line_start = line_end + 1;
    }
    Some((syntax.name.clone(), lines))
}

fn brace_fold_ranges(text: &str) -> Vec<FoldRange> {
    let mut starts = Vec::new();
    let mut ranges = Vec::new();

    for (line_number, line) in text.lines().enumerate() {
        let mut chars = line.chars().peekable();
        let mut quoted = false;
        let mut escaped = false;
        while let Some(character) = chars.next() {
            if !quoted && character == '/' && chars.peek() == Some(&'/') {
                break;
            }
            if character == '"' && !escaped {
                quoted = !quoted;
            } else if !quoted && character == '{' {
                starts.push(line_number);
            } else if !quoted && character == '}' {
                if let Some(start_line) = starts.pop() {
                    if start_line < line_number {
                        ranges.push(FoldRange::new(start_line, line_number));
                    }
                }
            }
            escaped = quoted && character == '\\' && !escaped;
            if character != '\\' {
                escaped = false;
            }
        }
    }
    ranges
}

/// HERDR: style runs for a fenced code block in a TextView, in the colors an
/// editor shows without a `syntax` map. The fence's info string names the
/// language (`rust`, `sh`, `ts`, ...); without one, a shebang can. Empty when
/// neither matches a syntax.
pub fn code_block_styles(language: Option<&str>, code: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(syntax) = resolve_syntax(None, language, code.lines().next()) else {
        return Vec::new();
    };
    let mut highlighter = SyntectHighlighter {
        language: syntax.name.clone().into(),
        syntax,
        highlights: Vec::new(),
        fold_ranges: Vec::new(),
        semantic_names: HashMap::new(),
    };
    highlighter.reparse(code);
    let palette = SyntaxStyles::default();
    highlighter
        .highlights
        .iter()
        .filter_map(|(range, name)| palette.style(name).map(|style| (range.clone(), style)))
        .collect()
}

/// HERDR: semantic overrides fall back to readable, dark-editor defaults.
#[derive(Default)]
pub(crate) struct SyntaxStyles(pub std::collections::HashMap<String, gpui::Hsla>);

impl HighlightStyleResolver for SyntaxStyles {
    fn style(&self, name: &str) -> Option<HighlightStyle> {
        let root = name.split('.').next()?;
        let fallback = markup_fallback(root).or_else(|| code_fallback(root));
        let color = self
            .0
            .get(name)
            .or_else(|| self.0.get(root))
            .or_else(|| fallback.and_then(|fallback| self.0.get(fallback)))
            .copied()
            .or_else(|| {
                let rgb = match fallback.unwrap_or(root) {
                    "comment" => 0x7f848e,
                    "string" => 0x98c379,
                    "number" => 0xd19a66,
                    "keyword" => 0xc678dd,
                    "boolean" | "constant" => 0xe5c07b,
                    "function" => 0x61afef,
                    "type" => 0xe5c07b,
                    "operator" => 0x56b6c2,
                    "inserted" => 0x98c379,
                    "deleted" => 0xe06c75,
                    "changed" => 0xe5c07b,
                    // Unclassified identifiers and punctuation follow the theme foreground.
                    _ => return None,
                };
                Some(gpui::rgb(rgb).into())
            });
        let font_weight = matches!(root, "heading" | "strong").then_some(gpui::FontWeight::BOLD);
        let font_style = (root == "emphasis").then_some(gpui::FontStyle::Italic);
        (color.is_some() || font_weight.is_some() || font_style.is_some()).then(|| HighlightStyle {
            color,
            font_weight,
            font_style,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_styles_cover_the_requested_range_without_gaps() {
        let runs = resolve_styles(
            &[(2..4, "keyword"), (6..8, "string")],
            &(0..10),
            &SyntaxStyles::default(),
        );
        let ranges: Vec<_> = runs.into_iter().map(|(range, _)| range).collect();
        assert_eq!(ranges, vec![0..2, 2..4, 4..6, 6..8, 8..10]);
    }

    #[test]
    fn code_blocks_highlight_by_fence_or_shebang() {
        let rust = code_block_styles(Some("rust"), "fn main() {}");
        assert!(rust.iter().any(|(range, _)| range == &(0..2)), "{rust:?}");
        assert!(!code_block_styles(None, "#!/bin/sh\necho hi\n").is_empty());
        assert!(code_block_styles(None, "plain words").is_empty());
        let diff = code_block_styles(Some("diff"), "- old\n+ new\n");
        assert_eq!(diff.len(), 2, "{diff:?}");
        assert!(code_block_styles(Some("no-such-language"), "x = 1").is_empty());
    }

    #[test]
    fn semantic_overrides_and_nested_names_resolve() {
        let color = gpui::rgb(0xc678dd).into();
        let styles = SyntaxStyles(HashMap::from([("string".into(), color)]));
        assert_eq!(styles.style("string.escape").unwrap().color, Some(color));
        assert!(styles.style("keyword").is_some());
        assert!(find_syntax("rust").is_some());
        assert!(find_syntax("rs").is_some());
        assert!(find_syntax("unknown-language").is_none());
    }

    #[test]
    fn bat_syntaxes_are_available() {
        for language in ["nix", "toml", "ts", "tsx", "Dockerfile", "tf", "hcl", "Makefile", "zig", "kt", "proto"] {
            assert!(find_syntax(language).is_some(), "{language}");
        }
    }

    #[test]
    fn finer_names_fall_back_to_coarse_ones() {
        let color = gpui::rgb(0x112233).into();
        let styles = SyntaxStyles(HashMap::from([("variable".into(), color), ("type".into(), color)]));
        assert_eq!(styles.style("property").unwrap().color, Some(color));
        assert_eq!(styles.style("parameter").unwrap().color, Some(color));
        assert_eq!(styles.style("attribute").unwrap().color, Some(color));
        let own = gpui::rgb(0x445566).into();
        let styles = SyntaxStyles(HashMap::from([("variable".into(), color), ("property".into(), own)]));
        assert_eq!(styles.style("property").unwrap().color, Some(own));
    }

    #[test]
    fn delimiters_take_the_color_of_what_they_delimit() {
        let names = highlight_names("rs", "// c\nlet s = \"x\";\n");
        assert!(names.contains(&("//", "comment")), "{names:?}");
        assert!(names.contains(&("\"", "string")), "{names:?}");
    }

    #[test]
    fn nix_is_highlighted() {
        let text = "{ pkgs, ... }:\n# note\nlet x = \"s\"; in { a.b = 1; f = y: y; }\n";
        let names = highlight_names("nix", text);
        for expected in ["comment", "string", "keyword", "attribute"] {
            assert!(names.iter().any(|(_, name)| *name == expected), "{expected} in {names:?}");
        }
    }

    #[test]
    fn syntax_follows_name_extension_and_first_line() {
        assert_eq!(syntax_name_for(Some("/x/Makefile"), None, None).as_deref(), Some("Makefile"));
        assert_eq!(syntax_name_for(Some("a/b.rs"), None, None).as_deref(), Some("Rust"));
        assert_eq!(syntax_name_for(Some("a/B.RS"), None, None).as_deref(), Some("Rust"));
        assert!(syntax_name_for(Some("run"), None, Some("#!/usr/bin/env python3")).is_some());
        assert_eq!(syntax_name_for(Some("a.rs"), Some("python"), None).as_deref(), Some("Python"));
        assert!(syntax_name_for(Some("notes"), None, Some("plain")).is_none());
    }

    #[test]
    fn line_highlights_use_utf16_columns_and_split_at_line_ends() {
        let text = "/* 中\nx */ let y = 1;\n";
        let (language, lines) = highlight_lines(None, Some("rs"), text).unwrap();
        assert_eq!(language, "Rust");
        assert_eq!(lines.len(), 3);
        // "/* 中" is 4 UTF-16 units: the comment runs to the end of line 1 and
        // goes on at the start of line 2.
        assert!(lines[0].iter().any(|&(_, e, n)| e == 4 && n == "comment"), "{lines:?}");
        assert!(lines[1].iter().any(|&(s, _, n)| s == 0 && n == "comment"), "{lines:?}");
        assert!(lines[1].iter().any(|&(_, _, n)| n == "keyword"));
        assert!(lines[2].is_empty());
    }

    fn highlight_names<'a>(language: &str, text: &'a str) -> Vec<(&'a str, &'static str)> {
        let mut highlighter = SyntectHighlighter::new(language).unwrap();
        highlighter.reparse(text);
        highlighter
            .highlights
            .into_iter()
            .map(|(range, name)| (text[range].trim(), name))
            .filter(|(text, _)| !text.is_empty())
            .collect()
    }

    #[test]
    fn markdown_shows_its_structure() {
        let text =
            "# Title\n\n- item with `code` and **bold** and *it*\n\n> quote\n\n[x](http://x)\n";
        let names = highlight_names("markdown", text);
        assert_eq!(highlight_names("md", text), names);
        for expected in [
            ("#", "heading"),
            ("Title", "heading"),
            ("-", "list"),
            ("`", "code"),
            ("code", "code"),
            ("**", "strong"),
            ("bold", "strong"),
            ("it", "emphasis"),
            ("quote", "quote"),
            ("http://x", "link"),
        ] {
            assert!(names.contains(&expected), "{expected:?} not in {names:?}");
        }
        assert!(!names.iter().any(|(text, _)| text.contains("item with")));
    }

    #[test]
    fn restructuredtext_keeps_its_existing_syntax() {
        let names = highlight_names("rst", "**strong** and *emphasis* and ``literal``.\n");
        assert!(names.contains(&("**", "punctuation")), "{names:?}");
        assert!(
            !names
                .iter()
                .any(|(text, _)| matches!(*text, "strong" | "emphasis" | "literal")),
            "{names:?}"
        );
    }

    #[test]
    fn markdown_names_follow_code_colors_and_set_weight() {
        let keyword = gpui::rgb(0x112233).into();
        let heading = gpui::rgb(0x445566).into();
        let styles = SyntaxStyles(HashMap::from([("keyword".into(), keyword)]));
        let style = styles.style("heading").unwrap();
        assert_eq!(style.color, Some(keyword));
        assert_eq!(style.font_weight, Some(gpui::FontWeight::BOLD));
        assert_eq!(
            styles.style("emphasis").unwrap().font_style,
            Some(gpui::FontStyle::Italic)
        );
        assert!(styles.style("code").unwrap().color.is_some());

        let styles = SyntaxStyles(HashMap::from([
            ("keyword".into(), keyword),
            ("heading".into(), heading),
        ]));
        assert_eq!(styles.style("heading").unwrap().color, Some(heading));
    }
}
