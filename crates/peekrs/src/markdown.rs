//! A small Markdown reader for the text preview.
//!
//! This is not a CommonMark implementation and has no intention of becoming
//! one: it recognises the handful of constructs that carry a `.md` file's
//! structure - headings, lists, quotes, fenced code, rules - plus the inline
//! emphasis markers, and hands the window a list of styled lines. Anything it
//! does not know stays literal text.

/// How a span of text is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Text,
    /// `**bold**` or `*italic*`; both are drawn with the bold face.
    Strong,
    /// `` `code` `` - monospace, tinted.
    Code,
}

/// The role of a whole source line, which decides font size, indent and colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    H1,
    H2,
    H3,
    Body,
    /// Bullet list item; the marker is drawn by the window.
    Bullet,
    /// Numbered list item, carrying its own number.
    Numbered(u32),
    Quote,
    /// Fenced code block, drawn verbatim in a monospace face.
    Code,
    /// `---`, `***`; drawn as a hairline.
    Rule,
    /// `- [ ]` / `- [x]`; the box is drawn by the window.
    Task(bool),
    /// One row of a pipe table; the cells are laid out as aligned columns.
    Table {
        header: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub indent: i32,
    pub spans: Vec<(Span, String)>,
}

impl Line {
    fn plain(kind: Kind, indent: i32, text: String) -> Line {
        Line {
            kind,
            indent,
            spans: vec![(Span::Text, text)],
        }
    }

    /// Text of the line with the styling dropped, used by the tests.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.spans.iter().map(|(_, text)| text.as_str()).collect()
    }
}

/// Parses `body` into display lines. Empty input yields no lines.
pub fn parse(body: &str) -> Vec<Line> {
    let raw: Vec<&str> = body.split('\n').collect();
    let mut lines = Vec::new();
    let mut fenced = false;
    let mut index = 0;

    while index < raw.len() {
        let line = raw[index].trim_end_matches('\r').trim_end();
        let trimmed = line.trim_start();
        let indent = indent_of(line);
        let current = index;
        index += 1;

        if trimmed.starts_with("```") {
            // The fence itself is not content: the code block is drawn as a
            // band, so a divider line here would only cut it in half.
            fenced = !fenced;
            continue;
        }

        if fenced {
            lines.push(Line::plain(Kind::Code, indent, line.to_string()));
            continue;
        }

        // A pipe table is recognised by its header row followed by the
        // `|---|---|` separator; everything up to the next non-pipe line
        // belongs to it.
        if trimmed.starts_with('|') && is_table_separator(raw.get(current + 1).copied()) {
            lines.push(table_row(trimmed, true));
            index = current + 2;
            while index < raw.len() {
                let row = raw[index].trim_end_matches('\r').trim();
                if !row.starts_with('|') {
                    break;
                }
                lines.push(table_row(row, false));
                index += 1;
            }
            continue;
        }

        if trimmed.is_empty() {
            lines.push(Line::plain(Kind::Body, 0, String::new()));
            continue;
        }

        if is_rule(trimmed) {
            lines.push(Line::plain(Kind::Rule, 0, String::new()));
            continue;
        }

        if let Some((level, rest)) = heading(trimmed) {
            let kind = match level {
                1 => Kind::H1,
                2 => Kind::H2,
                _ => Kind::H3,
            };
            lines.push(Line {
                kind,
                indent: 0,
                spans: inline(rest),
            });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('>') {
            let rest = rest.trim_start();
            lines.push(Line {
                kind: Kind::Quote,
                indent,
                spans: inline(rest),
            });
            continue;
        }

        if let Some((marker, rest)) = bullet(trimmed) {
            let _ = marker;
            let (kind, rest) = task(rest);
            lines.push(Line {
                kind,
                indent,
                spans: inline(rest),
            });
            continue;
        }

        if let Some((number, rest)) = numbered(trimmed) {
            lines.push(Line {
                kind: Kind::Numbered(number),
                indent,
                spans: inline(rest),
            });
            continue;
        }

        lines.push(Line {
            kind: Kind::Body,
            indent,
            spans: inline(trimmed),
        });
    }

    lines
}

/// `| a | b |` becomes one span per cell; the window pads them into columns.
fn table_row(text: &str, header: bool) -> Line {
    let body = text.trim_start_matches('|').trim_end_matches('|');
    let cells: Vec<(Span, String)> = body
        .split('|')
        .map(|cell| {
            // Cells are drawn in one fixed-cell face, so styling inside them
            // cannot be honoured; the markers are dropped, the words stay.
            let plain: String = inline(cell.trim())
                .iter()
                .map(|(_, text)| text.as_str())
                .collect();
            (Span::Text, plain)
        })
        .collect();
    Line {
        kind: Kind::Table { header },
        indent: 0,
        spans: cells,
    }
}

/// `|---|:--:|` under a header row: dashes, colons, pipes and spaces only, and
/// at least one dash.
fn is_table_separator(line: Option<&str>) -> bool {
    let Some(line) = line else {
        return false;
    };
    let text = line.trim();
    !text.is_empty()
        && text.contains('-')
        && text.chars().all(|ch| matches!(ch, '-' | ':' | '|' | ' '))
}

/// Splits a list item's checkbox off, if it has one.
fn task(rest: &str) -> (Kind, &str) {
    let text = rest.trim_start();
    for (marker, checked) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(after) = text.strip_prefix(marker) {
            if after.starts_with(' ') {
                return (Kind::Task(checked), after.trim_start());
            }
        }
    }
    (Kind::Bullet, rest)
}

/// Splits one line into typed spans, dropping the markers themselves.
fn inline(text: &str) -> Vec<(Span, String)> {
    let mut spans: Vec<(Span, String)> = Vec::new();
    let mut current = String::new();
    let mut style = Span::Text;

    let push = |style: Span, current: &mut String, spans: &mut Vec<(Span, String)>| {
        if !current.is_empty() {
            spans.push((style, std::mem::take(current)));
        }
    };

    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];

        match ch {
            '`' => {
                push(style, &mut current, &mut spans);
                style = if style == Span::Code {
                    Span::Text
                } else {
                    Span::Code
                };
                index += 1;
            }
            '*' => {
                // `**` and `*` both toggle the bold face; the marker is dropped.
                let doubles = chars.get(index + 1) == Some(&'*');
                push(style, &mut current, &mut spans);
                style = if style == Span::Strong {
                    Span::Text
                } else {
                    Span::Strong
                };
                index += if doubles { 2 } else { 1 };
            }
            '[' => {
                // `[label](url)` keeps the label and drops the target.
                if let Some(close) = chars[index..].iter().position(|c| *c == ']') {
                    let after = index + close + 1;
                    if chars.get(after) == Some(&'(') {
                        if let Some(end) = chars[after..].iter().position(|c| *c == ')') {
                            current.extend(&chars[index + 1..index + close]);
                            index = after + end + 1;
                            continue;
                        }
                    }
                }
                current.push(ch);
                index += 1;
            }
            '!' if chars.get(index + 1) == Some(&'[') => {
                // `![alt](src)`: the preview only shows text, so the alt text is
                // all that survives - the bang is dropped and the label is
                // handled by the branch above.
                index += 1;
            }
            _ => {
                current.push(ch);
                index += 1;
            }
        }
    }

    push(style, &mut current, &mut spans);
    spans
}

fn heading(text: &str) -> Option<(u8, &str)> {
    let hashes = text.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &text[hashes..];
    if !rest.starts_with(' ') && !rest.is_empty() {
        return None;
    }
    Some((hashes as u8, rest.trim()))
}

fn is_rule(text: &str) -> bool {
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|ch| ch == '-')
            || compact.chars().all(|ch| ch == '*')
            || compact.chars().all(|ch| ch == '_'))
}

fn bullet(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    let marker = chars.next()?;
    if !matches!(marker, '-' | '*' | '+') {
        return None;
    }
    let rest = chars.as_str();
    rest.starts_with(' ').then(|| (marker, rest.trim_start()))
}

fn numbered(text: &str) -> Option<(u32, &str)> {
    let digits: String = text.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let rest = &text[digits.len()..];
    let rest = rest.strip_prefix(['.', ')'])?;
    rest.starts_with(' ')
        .then(|| (digits.parse().unwrap_or(1), rest.trim_start()))
}

fn indent_of(line: &str) -> i32 {
    let spaces = line.chars().take_while(|ch| *ch == ' ').count();
    (spaces / 2) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_headings_and_lists() {
        let lines = parse("# Title\n- one\n2. two\n> quote\n");
        assert_eq!(lines[0].kind, Kind::H1);
        assert_eq!(lines[0].text(), "Title");
        assert_eq!(lines[1].kind, Kind::Bullet);
        assert_eq!(lines[1].text(), "one");
        assert_eq!(lines[2].kind, Kind::Numbered(2));
        assert_eq!(lines[2].text(), "two");
        assert_eq!(lines[3].kind, Kind::Quote);
        assert_eq!(lines[3].text(), "quote");
    }

    #[test]
    fn fenced_code_keeps_its_text_verbatim() {
        let lines = parse("```\nlet a = **b**;\n```\n");
        let code = lines
            .iter()
            .find(|line| line.kind == Kind::Code)
            .expect("code line");
        assert_eq!(code.text(), "let a = **b**;");
    }

    #[test]
    fn inline_markers_become_spans() {
        let spans = inline("a **b** `c` [d](http://x)");
        assert_eq!(spans[0], (Span::Text, "a ".to_string()));
        assert_eq!(spans[1], (Span::Strong, "b".to_string()));
        assert_eq!(spans[2], (Span::Text, " ".to_string()));
        assert_eq!(spans[3], (Span::Code, "c".to_string()));
        assert!(spans.iter().any(|(_, text)| text.contains('d')));
        assert!(!spans.iter().any(|(_, text)| text.contains("http")));
    }

    #[test]
    fn plain_text_passes_through() {
        let lines = parse("在资源管理器里按空格\n");
        assert_eq!(lines[0].kind, Kind::Body);
        assert_eq!(lines[0].text(), "在资源管理器里按空格");
    }

    #[test]
    fn rule_lines_are_recognised() {
        assert!(is_rule("---"));
        assert!(is_rule("* * *"));
        assert!(!is_rule("- item"));
    }

    #[test]
    fn tables_split_into_cells() {
        let lines = parse("| a | b |\n|---|:--:|\n| 1 | 2 |\n");
        assert_eq!(lines[0].kind, Kind::Table { header: true });
        assert_eq!(lines[0].spans.len(), 2);
        assert_eq!(lines[0].spans[0].1, "a");
        assert_eq!(lines[1].kind, Kind::Table { header: false });
        assert_eq!(lines[1].spans[1].1, "2");
        // Inline markers inside a cell are dropped, not printed.
        let styled = parse("| **a** | `b` |\n|---|---|\n");
        assert_eq!(styled[0].spans[0].1, "a");
        assert_eq!(styled[0].spans[1].1, "b");
        // The separator row itself is not content.
        let rows = lines
            .iter()
            .filter(|line| matches!(line.kind, Kind::Table { .. }))
            .count();
        assert_eq!(rows, 2);
    }

    #[test]
    fn task_items_carry_their_state() {
        let lines = parse("- [ ] todo\n- [x] done\n");
        assert_eq!(lines[0].kind, Kind::Task(false));
        assert_eq!(lines[0].text(), "todo");
        assert_eq!(lines[1].kind, Kind::Task(true));
        assert_eq!(lines[1].text(), "done");
    }

    #[test]
    fn image_alt_text_survives_the_bang() {
        let spans = inline("see ![a cat](pic.png) here");
        let text: String = spans.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(text, "see a cat here");
    }
}
