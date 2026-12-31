//! Small C-like lexer: only visible lines allocate spans; no syntax database.
use super::*;

/// Spans borrow the line; only pieces containing tabs are copied to expand them.
pub(super) fn selected_syntax<'a>(
    line: &'a str,
    in_comment: &mut bool,
    selection: Option<(usize, usize)>,
) -> Vec<Span<'a>> {
    let mut result = Vec::new();
    let mut offset = 0;
    let (a, b) = selection.unwrap_or((0, 0));
    scan(line, in_comment, |text, color| {
        let end = offset + text.len();
        // The token's ends plus at most the two selection edges.
        let mut cuts = [offset, end, end, end];
        let mut count = 2;
        for cut in [a, b] {
            if cut > offset && cut < end {
                cuts[count] = cut;
                count += 1;
            }
        }
        let cuts = &mut cuts[..count];
        cuts.sort_unstable();
        for pair in cuts.windows(2) {
            let style = if pair[0] >= a && pair[0] < b {
                Style::default().fg(theme::CANVAS).bg(theme::ACCENT)
            } else {
                Style::default().fg(color)
            };
            let piece: &'a str = &line[pair[0]..pair[1]];
            result.push(Span::styled(
                if piece.contains('\t') {
                    std::borrow::Cow::Owned(piece.replace('\t', "    "))
                } else {
                    std::borrow::Cow::Borrowed(piece)
                },
                style,
            ));
        }
        offset = end;
    });
    result
}

pub(super) fn comment_starts(lines: &[String]) -> Vec<bool> {
    let mut comment = false;
    lines
        .iter()
        .map(|line| {
            let before = comment;
            scan(line, &mut comment, |_, _| {});
            before
        })
        .collect()
}

fn scan(line: &str, comment: &mut bool, mut emit: impl FnMut(&str, Color)) {
    let mut i = 0;
    let mut include = false;
    while i < line.len() {
        let tail = &line[i..];
        let ch = tail.chars().next().unwrap();
        let (len, color) = if *comment || tail.starts_with("/*") {
            let start = if *comment { 0 } else { 2 };
            let end = tail[start..].find("*/").map(|p| start + p + 2);
            *comment = end.is_none();
            (end.unwrap_or(tail.len()), theme::COMMENT)
        } else if tail.starts_with("//") {
            (tail.len(), theme::COMMENT)
        } else if ch.is_whitespace() {
            // Keep indentation in one span, even on deeply nested source lines.
            (tail.len() - tail.trim_start().len(), theme::TEXT)
        } else if ch == '#' {
            let rest = tail[1..].trim_start();
            let name = rest
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap();
            include = matches!(name, "include" | "include_next");
            (tail.len() - rest.len() + name.len(), theme::VIOLET)
        } else if include
            && ch == '<'
            && let Some(end) = tail.find('>')
        {
            include = false;
            (end + 1, theme::STRING)
        } else if ch == '"' || ch == '\'' {
            include = false;
            let mut escaped = false;
            let mut end = tail.len();
            for (n, c) in tail.char_indices().skip(1) {
                if c == ch && !escaped {
                    end = n + c.len_utf8();
                    break;
                }
                escaped = c == '\\' && !escaped;
            }
            (end, theme::STRING)
        } else if ch.is_alphanumeric() || ch == '_' {
            include = false;
            let len = tail
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(tail.len());
            (len, word_color(&tail[..len], &tail[len..]))
        } else {
            include = false;
            (ch.len_utf8(), theme::MUTED)
        };
        emit(&line[i..i + len], color);
        i += len;
    }
}

fn word_color(word: &str, rest: &str) -> Color {
    match word {
        "if" | "else" | "for" | "while" | "return" | "goto" | "switch" | "case" | "default"
        | "break" | "continue" | "do" | "sizeof" | "typedef" | "struct" | "enum" | "union"
        | "class" | "namespace" | "template" | "using" | "public" | "private" | "protected" => {
            theme::VIOLET
        }
        "void" | "const" | "static" | "volatile" | "unsigned" | "signed" | "long" | "short"
        | "int" | "char" | "float" | "double" | "bool" | "extern" | "inline" | "restrict"
        | "constexpr" | "auto" | "typename" | "__IO" | "__I" | "__O" => theme::TYPE,
        _ if word.ends_with("_t") || word.ends_with("TypeDef") || word.ends_with("_Type") => {
            theme::TYPE
        }
        "NULL" | "true" | "false" | "nullptr" => theme::AMBER,
        _ if word.as_bytes()[0].is_ascii_digit() => theme::AMBER,
        _ if rest.trim_start().starts_with('(') => theme::ACCENT,
        // Keep common peripheral masks and enum values distinct from locals.
        _ if word.len() > 1
            && word.as_bytes()[0].is_ascii_uppercase()
            && word
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
        {
            theme::AMBER
        }
        _ => theme::TEXT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_source_separates_types_calls_literals_and_identifiers() {
        let line =
            r#"    if (port != nullptr) log_pin((GPIO_TypeDef *)port, GPIO_PIN_3, "PA3"); // LED"#;
        let tokens = selected_syntax(line, &mut false, None);
        for (text, color) in [
            ("    ", theme::TEXT),
            ("if", theme::VIOLET),
            ("port", theme::TEXT),
            ("nullptr", theme::AMBER),
            ("log_pin", theme::ACCENT),
            ("GPIO_TypeDef", theme::TYPE),
            ("GPIO_PIN_3", theme::AMBER),
            (r#""PA3""#, theme::STRING),
            ("// LED", theme::COMMENT),
        ] {
            assert!(
                tokens
                    .iter()
                    .any(|t| t.content == text && t.style.fg == Some(color)),
                "{text}"
            );
        }
    }

    #[test]
    fn header_paths_and_selection_keep_byte_offsets_and_comment_state() {
        let line = "# include <驱动/gpio.h>\t/* GPIO */";
        let mut comment = false;
        let tokens = selected_syntax(line, &mut comment, None);
        assert_eq!(tokens[0].content, "# include");
        assert_eq!(tokens[0].style.fg, Some(theme::VIOLET));
        assert_eq!(tokens[2].content, "<驱动/gpio.h>");
        assert_eq!(tokens[2].style.fg, Some(theme::STRING));
        let range = (line.find('动').unwrap(), line.find("IO").unwrap());
        let selected = selected_syntax(line, &mut comment, Some(range))
            .into_iter()
            .filter(|s| s.style.bg == Some(theme::ACCENT))
            .map(|s| s.content)
            .collect::<String>();
        assert_eq!(selected, "动/gpio.h>    /* GP");
        assert!(!comment);
    }

    #[test]
    fn comments_strings_unicode_and_scrolled_state_preserve_source() {
        let lines: Vec<String> = [
            "/* multiline",
            "comment */ int n = 42; // tail",
            "printf(\"中文 /* not a comment */ \\\"\");",
            "return n;",
        ]
        .map(str::to_owned)
        .into();
        let starts = comment_starts(&lines);
        assert_eq!(starts, [false, true, false, false]);
        for (line, mut state) in lines.iter().zip(starts) {
            let spans = selected_syntax(line, &mut state, None);
            assert_eq!(
                spans.iter().map(|s| s.content.as_ref()).collect::<String>(),
                *line
            );
        }
        let spans = selected_syntax(&lines[1], &mut true, None);
        assert_eq!(spans[0].style.fg, Some(theme::COMMENT));
        assert!(
            spans
                .iter()
                .any(|s| s.content == "42" && s.style.fg == Some(theme::AMBER))
        );
    }
}
