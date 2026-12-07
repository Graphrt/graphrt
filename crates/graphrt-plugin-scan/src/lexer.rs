//! A small JavaScript lexer for the code rules (design layer 6, phase 1: lexical, not an AST).
//!
//! It produces identifiers, string literals, numbers and punctuation with their line, and skips comments, so
//! a rule never fires on `// eval(x)` or on the word `eval` inside a string. Template literals are split into
//! their text and the tokens of their `${}` expressions. A regular expression literal is skipped as one token.
//! It does not check syntax: on input it cannot follow (an unterminated string or comment) it stops and says
//! so, and the caller treats the file as not fully analysed.

/// What a token is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    /// An identifier or keyword.
    Ident(String),
    /// The text of a string literal or of the text part of a template literal (escapes kept as written,
    /// except `\\` + quote).
    Str(String),
    /// A number.
    Num,
    /// A regular expression literal.
    Regex,
    /// One punctuation character.
    Punct(char),
}

/// A token and the 1 based line it starts on.
#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub tok: Tok,
    pub line: u32,
}

/// The result of lexing one file.
#[derive(Debug, Default)]
pub(crate) struct Lexed {
    pub tokens: Vec<Token>,
    /// The lexer could not follow the file to its end.
    pub incomplete: bool,
}

const REGEX_AFTER_KEYWORDS: [&str; 11] =
    ["return", "typeof", "case", "of", "delete", "void", "throw", "new", "else", "do", "in"];

pub(crate) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte >= 0x80
}

fn is_ident_part(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

struct Cursor<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
}

impl Cursor<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.src.get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn done(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn bump(&mut self) -> u8 {
        let byte = self.peek(0);
        self.pos += 1;
        if byte == b'\n' {
            self.line = self.line.saturating_add(1);
        }
        byte
    }
}

/// Lexes `source`. Non UTF-8 bytes are kept inside identifiers and strings as lossy text.
pub(crate) fn lex(source: &[u8]) -> Lexed {
    let mut cursor = Cursor { src: source, pos: 0, line: 1 };
    let mut out = Lexed::default();
    // Brace depth of each open `${` of a template literal.
    let mut templates: Vec<u32> = Vec::new();
    if cursor.peek(0) == b'#' && cursor.peek(1) == b'!' {
        while !cursor.done() && cursor.peek(0) != b'\n' {
            cursor.bump();
        }
    }
    while !cursor.done() {
        let byte = cursor.peek(0);
        let line = cursor.line;
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => {
                cursor.bump();
            }
            b'/' if cursor.peek(1) == b'/' => {
                while !cursor.done() && cursor.peek(0) != b'\n' {
                    cursor.bump();
                }
            }
            b'/' if cursor.peek(1) == b'*' => {
                cursor.bump();
                cursor.bump();
                loop {
                    if cursor.done() {
                        out.incomplete = true;
                        return out;
                    }
                    if cursor.peek(0) == b'*' && cursor.peek(1) == b'/' {
                        cursor.bump();
                        cursor.bump();
                        break;
                    }
                    cursor.bump();
                }
            }
            b'"' | b'\'' => match read_string(&mut cursor, byte) {
                Some(text) => out.tokens.push(Token { tok: Tok::Str(text), line }),
                None => {
                    out.incomplete = true;
                    return out;
                }
            },
            b'`' => {
                cursor.bump();
                if !read_template_text(&mut cursor, &mut out, &mut templates, line) {
                    out.incomplete = true;
                    return out;
                }
            }
            b'}' if templates.last() == Some(&0) => {
                cursor.bump();
                templates.pop();
                let text_line = cursor.line;
                if !read_template_text(&mut cursor, &mut out, &mut templates, text_line) {
                    out.incomplete = true;
                    return out;
                }
            }
            b'/' if regex_allowed(&out.tokens) => {
                if !skip_regex(&mut cursor) {
                    out.incomplete = true;
                    return out;
                }
                out.tokens.push(Token { tok: Tok::Regex, line });
            }
            b'0'..=b'9' => {
                while is_ident_part(cursor.peek(0)) || cursor.peek(0) == b'.' && cursor.peek(1) != b'.' {
                    cursor.bump();
                }
                out.tokens.push(Token { tok: Tok::Num, line });
            }
            _ if is_ident_start(byte) => {
                let start = cursor.pos;
                while is_ident_part(cursor.peek(0)) {
                    cursor.bump();
                }
                let text = String::from_utf8_lossy(source.get(start..cursor.pos).unwrap_or(&[])).into_owned();
                out.tokens.push(Token { tok: Tok::Ident(text), line });
            }
            _ => {
                cursor.bump();
                let ch = char::from(byte);
                match ch {
                    '{' => {
                        if let Some(depth) = templates.last_mut() {
                            *depth += 1;
                        }
                    }
                    '}' => {
                        if let Some(depth) = templates.last_mut() {
                            *depth = depth.saturating_sub(1);
                        }
                    }
                    _ => {}
                }
                out.tokens.push(Token { tok: Tok::Punct(ch), line });
            }
        }
    }
    if !templates.is_empty() {
        out.incomplete = true;
    }
    out
}

/// A `/` starts a regular expression unless the previous token ends an operand.
fn regex_allowed(tokens: &[Token]) -> bool {
    match tokens.last().map(|token| &token.tok) {
        None => true,
        Some(Tok::Punct(ch)) => !matches!(ch, ')' | ']'),
        Some(Tok::Ident(word)) => REGEX_AFTER_KEYWORDS.contains(&word.as_str()),
        Some(Tok::Str(_) | Tok::Num | Tok::Regex) => false,
    }
}

fn skip_regex(cursor: &mut Cursor<'_>) -> bool {
    cursor.bump();
    let mut in_class = false;
    loop {
        if cursor.done() {
            return false;
        }
        match cursor.bump() {
            b'\\' => {
                cursor.bump();
            }
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => break,
            b'\n' => return false,
            _ => {}
        }
    }
    while is_ident_part(cursor.peek(0)) {
        cursor.bump();
    }
    true
}

/// Reads a quoted string, the cursor on the opening quote. `None` when it is not closed on its line.
fn read_string(cursor: &mut Cursor<'_>, quote: u8) -> Option<String> {
    cursor.bump();
    let mut text = Vec::new();
    loop {
        if cursor.done() {
            return None;
        }
        let byte = cursor.bump();
        if byte == quote {
            break;
        }
        if byte == b'\n' {
            return None;
        }
        if byte == b'\\' {
            let next = cursor.bump();
            match next {
                b'\n' | b'\r' => {}
                b'n' => text.push(b'\n'),
                b't' => text.push(b'\t'),
                b'\\' | b'"' | b'\'' | b'`' | b'/' => text.push(next),
                other => {
                    text.push(b'\\');
                    text.push(other);
                }
            }
        } else {
            text.push(byte);
        }
    }
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// Reads template text up to the closing backtick or the next `${`, the cursor just after the opening
/// backtick or the closing brace. `false` when the file ends first.
fn read_template_text(cursor: &mut Cursor<'_>, out: &mut Lexed, templates: &mut Vec<u32>, line: u32) -> bool {
    let mut text = Vec::new();
    loop {
        if cursor.done() {
            return false;
        }
        let byte = cursor.bump();
        match byte {
            b'`' => {
                out.tokens.push(Token { tok: Tok::Str(String::from_utf8_lossy(&text).into_owned()), line });
                return true;
            }
            b'$' if cursor.peek(0) == b'{' => {
                cursor.bump();
                out.tokens.push(Token { tok: Tok::Str(String::from_utf8_lossy(&text).into_owned()), line });
                templates.push(0);
                return true;
            }
            b'\\' => {
                let next = cursor.bump();
                if next != b'\n' {
                    text.push(next);
                }
            }
            other => text.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(source: &str) -> Vec<String> {
        lex(source.as_bytes())
            .tokens
            .into_iter()
            .map(|token| match token.tok {
                Tok::Ident(word) => word,
                Tok::Str(text) => format!("\"{text}\""),
                Tok::Num => "#".to_owned(),
                Tok::Regex => "/re/".to_owned(),
                Tok::Punct(ch) => ch.to_string(),
            })
            .collect()
    }

    #[test]
    fn comments_and_the_text_of_strings_are_not_code() {
        assert_eq!(words("a // eval(x)\n/* eval(y) */ b"), ["a", "b"]);
        assert_eq!(words("f('eval(x)')"), ["f", "(", "\"eval(x)\"", ")"]);
    }

    #[test]
    fn templates_keep_their_expressions_as_code() {
        assert_eq!(
            words("`a${b}c${d({e:1})}f`"),
            ["\"a\"", "b", "\"c\"", "d", "(", "{", "e", ":", "#", "}", ")", "\"f\""]
        );
    }

    #[test]
    fn a_regex_is_one_token_and_a_division_is_not() {
        assert_eq!(words("x = /a[/]b/g.test(y)"), ["x", "=", "/re/", ".", "test", "(", "y", ")"]);
        assert_eq!(words("a / b / c"), ["a", "/", "b", "/", "c"]);
    }

    #[test]
    fn an_unterminated_string_or_comment_marks_the_file_incomplete() {
        assert!(lex(b"a = 'x").incomplete);
        assert!(lex(b"/* x").incomplete);
        assert!(lex(b"`${a").incomplete);
        assert!(!lex(b"a = 1;").incomplete);
    }

    #[test]
    fn lines_are_counted() {
        let lexed = lex(b"a\n\nb");
        assert_eq!(lexed.tokens.iter().map(|token| token.line).collect::<Vec<_>>(), [1, 3]);
    }
}
