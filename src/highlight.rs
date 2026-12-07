//! A small tokenizer for code blocks: comments, strings, numbers and keywords. It runs once
//! when a post is saved, so pages carry plain spans and no highlighting script.

struct Syntax {
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    keywords: &'static [&'static str],
    ignore_case: bool,
}

const C_LIKE: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "from",
    "fun",
    "func",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "int",
    "interface",
    "let",
    "long",
    "namespace",
    "new",
    "null",
    "of",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "struct",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "type",
    "typeof",
    "undefined",
    "val",
    "var",
    "void",
    "while",
    "yield",
];

fn syntax(lang: &str) -> Option<Syntax> {
    let s = |line_comments, block_comment, quotes, keywords| Syntax { line_comments, block_comment, quotes, keywords, ignore_case: false };
    Some(match lang {
        "rust" | "rs" => s(
            &["//"],
            Some(("/*", "*/")),
            &['"'],
            &[
                "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if",
                "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct",
                "super", "trait", "true", "type", "unsafe", "use", "where", "while",
            ],
        ),
        "go" | "golang" => s(
            &["//"],
            Some(("/*", "*/")),
            &['"', '`'],
            &[
                "break",
                "case",
                "chan",
                "const",
                "continue",
                "default",
                "defer",
                "else",
                "fallthrough",
                "false",
                "for",
                "func",
                "go",
                "goto",
                "if",
                "import",
                "interface",
                "map",
                "nil",
                "package",
                "range",
                "return",
                "select",
                "struct",
                "switch",
                "true",
                "type",
                "var",
            ],
        ),
        "js" | "javascript" | "ts" | "typescript" | "jsx" | "tsx" => s(&["//"], Some(("/*", "*/")), &['"', '\'', '`'], C_LIKE),
        "c" | "cpp" | "h" | "java" | "kotlin" | "swift" | "php" | "csharp" | "cs" | "dart" => {
            s(&["//"], Some(("/*", "*/")), &['"', '\''], C_LIKE)
        }
        "python" | "py" => s(
            &["#"],
            None,
            &['"', '\''],
            &[
                "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False",
                "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise",
                "return", "True", "try", "while", "with", "yield",
            ],
        ),
        "sh" | "bash" | "shell" | "zsh" | "fish" | "console" => s(
            &["#"],
            None,
            &['"', '\''],
            &[
                "case", "do", "done", "elif", "else", "end", "esac", "export", "fi", "for", "function", "if", "in", "local", "return",
                "set", "then", "until", "while",
            ],
        ),
        "sql" => Syntax {
            line_comments: &["--"],
            block_comment: Some(("/*", "*/")),
            quotes: &['\''],
            keywords: &[
                "add",
                "all",
                "alter",
                "and",
                "as",
                "asc",
                "begin",
                "between",
                "by",
                "case",
                "check",
                "column",
                "commit",
                "constraint",
                "create",
                "default",
                "delete",
                "desc",
                "distinct",
                "drop",
                "else",
                "end",
                "exists",
                "foreign",
                "from",
                "group",
                "having",
                "in",
                "index",
                "inner",
                "insert",
                "into",
                "is",
                "join",
                "key",
                "left",
                "like",
                "limit",
                "not",
                "null",
                "offset",
                "on",
                "or",
                "order",
                "outer",
                "primary",
                "references",
                "right",
                "select",
                "set",
                "table",
                "then",
                "trigger",
                "union",
                "unique",
                "update",
                "values",
                "view",
                "when",
                "where",
                "with",
            ],
            ignore_case: true,
        },
        "nix" => s(
            &["#"],
            Some(("/*", "*/")),
            &['"'],
            &["else", "false", "if", "import", "in", "inherit", "let", "null", "rec", "then", "true", "with"],
        ),
        "toml" | "yaml" | "yml" | "ini" | "dockerfile" | "docker" => s(&["#"], None, &['"', '\''], &["false", "null", "true"]),
        "json" => s(&[], None, &['"'], &["false", "null", "true"]),
        _ => return None,
    })
}

fn escape_into(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn span(out: &mut String, class: &str, text: &str) {
    out.push_str("<span class=\"tk-");
    out.push_str(class);
    out.push_str("\">");
    escape_into(out, text);
    out.push_str("</span>");
}

/// Escaped HTML for a code block. A language this doesn't know comes back escaped and plain.
pub fn highlight(lang: &str, code: &str) -> String {
    let mut out = String::with_capacity(code.len() + code.len() / 4);
    let Some(syntax) = syntax(&lang.to_ascii_lowercase()) else {
        escape_into(&mut out, code);
        return out;
    };

    let mut i = 0;
    let mut word_start = true;
    while i < code.len() {
        let rest = &code[i..];
        let ch = rest.chars().next().unwrap_or(' ');

        // `#` only opens a comment at the start of a word, so `$#` and `a#b` stay code.
        let line = syntax.line_comments.iter().find(|m| rest.starts_with(**m) && (**m != "#" || word_start));
        if line.is_some() {
            let end = rest.find('\n').unwrap_or(rest.len());
            span(&mut out, "c", &rest[..end]);
            i += end;
            continue;
        }
        if let Some((open, close)) = syntax.block_comment
            && rest.starts_with(open)
        {
            let end = rest[open.len()..].find(close).map_or(rest.len(), |at| at + open.len() + close.len());
            span(&mut out, "c", &rest[..end]);
            i += end;
            continue;
        }
        if syntax.quotes.contains(&ch) {
            let mut end = rest.len();
            let mut escaped = false;
            for (at, c) in rest.char_indices().skip(1) {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == ch || (c == '\n' && ch != '`') {
                    end = at + if c == ch { c.len_utf8() } else { 0 };
                    break;
                }
            }
            span(&mut out, "s", &rest[..end]);
            i += end;
            word_start = false;
            continue;
        }
        if word_start && ch.is_ascii_digit() {
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_')).unwrap_or(rest.len());
            span(&mut out, "n", &rest[..end]);
            i += end;
            word_start = false;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
            let word = &rest[..end];
            let known = if syntax.ignore_case {
                syntax.keywords.iter().any(|k| k.eq_ignore_ascii_case(word))
            } else {
                syntax.keywords.contains(&word)
            };
            if known {
                span(&mut out, "k", word)
            } else {
                escape_into(&mut out, word)
            }
            i += end;
            word_start = false;
            continue;
        }
        escape_into(&mut out, &rest[..ch.len_utf8()]);
        word_start = !(ch.is_alphanumeric() || ch == '_' || ch == '$');
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_tokens() {
        let html = highlight("rust", "let n = 42; // count\nlet s = \"a<b\";");
        assert!(html.contains("<span class=\"tk-k\">let</span>"), "{html}");
        assert!(html.contains("<span class=\"tk-n\">42</span>"), "{html}");
        assert!(html.contains("<span class=\"tk-c\">// count</span>"), "{html}");
        assert!(html.contains("<span class=\"tk-s\">\"a&lt;b\"</span>"), "{html}");
    }

    #[test]
    fn shell_hash_inside_a_word_is_not_a_comment() {
        let html = highlight("sh", "echo $# a#b # real");
        assert_eq!(html.matches("tk-c").count(), 1, "{html}");
        assert!(html.contains("<span class=\"tk-c\"># real</span>"), "{html}");
    }

    #[test]
    fn every_listed_language_marks_its_own_comments_and_keywords() {
        let cases = [
            ("go", "func main() { // hi\n}", "func", "// hi"),
            ("ts", "const a = `x`; /* note */", "const", "/* note */"),
            ("java", "class A { /* note */ }", "class", "/* note */"),
            ("python", "def f(): # hi", "def", "# hi"),
            ("bash", "if true; then # hi", "then", "# hi"),
            ("sql", "SELECT 1 -- hi", "SELECT", "-- hi"),
            ("nix", "let a = 1; in a # hi", "let", "# hi"),
            ("yaml", "on: true # hi", "true", "# hi"),
        ];
        for (lang, code, keyword, comment) in cases {
            let html = highlight(lang, code);
            assert!(html.contains(&format!("<span class=\"tk-k\">{keyword}</span>")), "{lang}: {html}");
            assert!(html.contains(&format!("<span class=\"tk-c\">{comment}</span>")), "{lang}: {html}");
        }
        let json = highlight("json", "{\"a\": null, \"n\": 1.5}");
        assert!(json.contains("<span class=\"tk-k\">null</span>") && json.contains("<span class=\"tk-s\">\"a\"</span>"), "{json}");
        assert!(highlight("go", "s := `raw \"text\"`").contains("tk-s"));
    }

    #[test]
    fn unknown_language_is_only_escaped() {
        assert_eq!(highlight("brainfuck", "<+>&"), "&lt;+&gt;&amp;");
    }

    #[test]
    fn unterminated_string_and_non_ascii_do_not_panic() {
        highlight("js", "const s = \"héllo wörld");
        highlight("python", "x = 'ünïcödé' # ✓\n\"\"\"");
        highlight("rust", "/* never closed");
    }
}
