use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::iter::Peekable;

use proc_macro2::{Delimiter, Punct, Spacing, TokenStream, TokenTree, token_stream};
use quote::ToTokens;

#[derive(Debug)]
pub(super) struct Fingerprint {
    tokens: Vec<Token>,
    trigrams: HashMap<u64, usize>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum Token {
    Start,
    End,
    Identifier(usize),
    Keyword(Box<str>),
    Literal(Box<str>),
    Delimiter(char),
    Punctuation([char; 3]),
}

impl Fingerprint {
    /// Normalize a Rust function, assigning identifiers in first-use order.
    pub(super) fn from_source(code: &str) -> syn::Result<Self> {
        // This parser accepts free functions and methods, including `default fn`.
        // Printing the parsed tokens separates adjacent borrows and generic closers
        // while keeping compound operators joint.
        let function = syn::parse_str::<syn::ImplItemFn>(code)?;
        let tokens = normalize(function.to_token_stream());
        let mut trigrams = HashMap::new();
        for window in tokens.windows(3) {
            let mut hasher = DefaultHasher::new();
            window.hash(&mut hasher);
            *trigrams.entry(hasher.finish()).or_default() += 1;
        }
        Ok(Self { tokens, trigrams })
    }

    /// Score exact token matches and otherwise compare trigram counts with Dice similarity.
    #[expect(
        clippy::cast_precision_loss,
        reason = "approximate scores; exact matches are checked first"
    )]
    pub(super) fn similarity(&self, other: &Self) -> f32 {
        if self.tokens == other.tokens {
            return 1.0;
        }
        let (smaller, larger) = if self.trigrams.len() <= other.trigrams.len() {
            (&self.trigrams, &other.trigrams)
        } else {
            (&other.trigrams, &self.trigrams)
        };
        let shared: usize = smaller
            .iter()
            .map(|(gram, &count)| count.min(larger.get(gram).copied().unwrap_or_default()))
            .sum();
        // One trigram per source token after adding the two boundary markers.
        let total = (self.tokens.len() - 2) + (other.tokens.len() - 2);
        (2.0 * shared as f32 / total as f32).min(1.0 - f32::EPSILON)
    }
}

fn normalize(stream: TokenStream) -> Vec<Token> {
    let mut identifiers = HashMap::new();
    let mut tokens = vec![Token::Start];
    let mut parents = Vec::new();
    let mut trees = stream.into_iter().peekable();
    loop {
        match trees.next() {
            Some(TokenTree::Group(group)) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ('(', ')'),
                    Delimiter::Brace => ('{', '}'),
                    Delimiter::Bracket => ('[', ']'),
                    Delimiter::None => ('\0', '\0'),
                };
                tokens.push(Token::Delimiter(open));
                parents.push((trees, close));
                trees = group.stream().into_iter().peekable();
            }
            Some(TokenTree::Ident(ident)) => {
                let word = ident.to_string();
                if is_keyword(&word) || is_contextual_keyword(&word, tokens.last(), &mut trees) {
                    tokens.push(Token::Keyword(word.into_boxed_str()));
                } else {
                    let next_id = identifiers.len();
                    let name = word.strip_prefix("r#").unwrap_or(&word);
                    let id = *identifiers.entry(name.to_owned()).or_insert(next_id);
                    tokens.push(Token::Identifier(id));
                }
            }
            Some(TokenTree::Literal(literal)) => {
                tokens.push(Token::Literal(literal.to_string().into_boxed_str()));
            }
            Some(TokenTree::Punct(punct)) => {
                // Doc comments arrive as synthesized attributes. Explicit attributes stay.
                if punct.as_char() == '#'
                    && let Some(text) = punct.span().source_text()
                    && (text.starts_with("//") || text.starts_with("/*"))
                {
                    if text.starts_with("//!") || text.starts_with("/*!") {
                        drop(trees.next());
                    }
                    drop(trees.next());
                } else {
                    tokens.push(read_punctuation(&punct, &mut trees));
                }
            }
            None => {
                let Some((parent, close)) = parents.pop() else {
                    break;
                };
                tokens.push(Token::Delimiter(close));
                trees = parent;
            }
        }
    }
    tokens.push(Token::End);
    tokens
}

fn read_punctuation(first: &Punct, trees: &mut Peekable<token_stream::IntoIter>) -> Token {
    let first_char = first.as_char();
    let mut chars = [first_char, '\0', '\0'];
    // Opaque tokens (e.g. macro inputs) can still join independent punctuators.
    // Group compound operators, e.g. `-=` but not `=-`.
    if first.spacing() == Spacing::Joint
        && let Some(TokenTree::Punct(second)) = trees.next_if(|tree| {
            matches!(tree, TokenTree::Punct(punct) if matches!(
                (first_char, punct.as_char()),
                ('+' | '-' | '*' | '/' | '%' | '^' | '!' | '&' | '|' | '=' | '<' | '>', '=')
                    | ('-' | '=' | '>', '>')
                    | ('<', '<')
                    | ('&', '&')
                    | ('|', '|')
                    | (':', ':')
                    | ('.', '.')
            ))
        })
    {
        chars[1] = second.as_char();
        if second.spacing() == Spacing::Joint
            && let Some(TokenTree::Punct(third)) = trees.next_if(|tree| {
                matches!(tree, TokenTree::Punct(punct) if matches!(
                    (first_char, chars[1], punct.as_char()),
                    ('.', '.', '.' | '=') | ('<', '<', '=') | ('>', '>', '=')
                ))
            })
        {
            chars[2] = third.as_char();
        }
    }
    Token::Punctuation(chars)
}

fn is_keyword(word: &str) -> bool {
    #[rustfmt::skip]
    const KEYWORDS: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop",
        "match", "mod", "move", "mut", "pub", "ref", "return", "Self", "self",
        "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where",
        "while", "abstract", "become", "box", "do", "final", "gen", "macro", "override",
        "priv", "try", "typeof", "unsized", "virtual", "yield", "_",
    ];
    KEYWORDS.contains(&word)
}

fn is_contextual_keyword(
    word: &str,
    previous: Option<&Token>,
    trees: &mut Peekable<token_stream::IntoIter>,
) -> bool {
    match word {
        "raw" => {
            matches!(previous, Some(Token::Punctuation(['&', '\0' | '&', '\0'])))
                && matches!(trees.peek(), Some(TokenTree::Ident(ident)) if ident == "const" || ident == "mut")
        }
        "safe" => {
            matches!(trees.peek(), Some(TokenTree::Ident(ident)) if ident == "fn" || ident == "static")
        }
        "union" => {
            matches!(trees.peek(), Some(TokenTree::Ident(ident)) if !is_keyword(&ident.to_string()))
        }
        "macro_rules" => {
            // A definition has a name after `!`; an invocation has a group.
            matches!(trees.peek(), Some(TokenTree::Punct(punct)) if punct.as_char() == '!')
                && matches!(trees.clone().nth(1), Some(TokenTree::Ident(_)))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Fingerprint, Token};

    fn similarity(left: &str, right: &str) -> f32 {
        let left = Fingerprint::from_source(left).unwrap();
        let right = Fingerprint::from_source(right).unwrap();
        let score = left.similarity(&right);
        assert!((0.0..=1.0).contains(&score));
        assert_eq!(score.to_bits(), right.similarity(&left).to_bits());
        score
    }

    #[test]
    fn normalizes_formatting_comments_and_renames() {
        for (left, right) in [
            ("fn f(x:i32)->i32{x+x}", "fn g(y: i32) -> i32 { y + y }"),
            ("/// docs\nfn f(){//! docs\nx=-x;}", "fn f() { x = -x; }"),
            (
                "fn f() { x /* nested /* comment */ */ + x }",
                "fn g() { r#other + other }",
            ),
            ("fn f(){/* comment only */}", "fn f(){}"),
            (
                "pub fn first() { let value = &&0; }",
                "pub fn second() { let value = & &0; }",
            ),
            (
                "pub fn first(value: Vec<Vec<u32>>) {}",
                "pub fn second(value: Vec<Vec<u32> >) {}",
            ),
            ("fn f(){ m!(x=-y); }", "fn f(){ m!(x = -y); }"),
            (
                "pub fn first(raw: u8) -> u8 { raw }",
                "pub fn second(value: u8) -> u8 { value }",
            ),
            (
                "fn f(raw: u8) { let value = &raw; let ptr = &raw const raw; }",
                "fn g(input: u8) { let value = &input; let ptr = &raw const input; }",
            ),
            (
                "fn f(safe: u8, union: u8, macro_rules: u8) { safe + union as u8 + macro_rules; }",
                "fn g(a: u8, b: u8, c: u8) { a + b as u8 + c; }",
            ),
            (
                "fn f() { raw::safe::union::macro_rules!(); }",
                "fn g() { a::b::c::d!(); }",
            ),
        ] {
            assert_eq!(
                similarity(left, right).to_bits(),
                1.0_f32.to_bits(),
                "{left:?} vs {right:?}"
            );
        }
    }

    #[test]
    fn preserves_contextual_keywords_in_syntax() {
        for (source, keyword) in [
            ("fn f(x: u8) { let _ = &raw const x; }", "raw"),
            ("fn f(mut x: u8) { let _ = &raw mut x; }", "raw"),
            ("fn f() { unsafe extern \"C\" { safe fn g(); } }", "safe"),
            ("fn f() { union U { x: u8 } }", "union"),
            ("fn f() { macro_rules! m { () => {} } }", "macro_rules"),
        ] {
            let fingerprint = Fingerprint::from_source(source).unwrap();
            assert!(
                fingerprint.tokens.contains(&Token::Keyword(keyword.into())),
                "{source}"
            );
        }
    }

    #[test]
    fn preserves_token_differences() {
        for (left, right) in [
            ("fn f(){ x + x }", "fn f(){ x + y }"),
            ("fn f(){ m!(x += y); }", "fn f(){ m!(x + = y); }"),
            ("fn f(){ m!(x >>= y); }", "fn f(){ m!(x >> = y); }"),
            ("fn f(){ a && b }", "fn f(){ a & &b }"),
            ("fn f(){ x = 1 }", "fn f(){ x = 2 }"),
            ("fn f(){ x = true }", "fn f(){ x = false }"),
            ("fn f(){ (x) }", "fn f(){ [x] }"),
            ("fn f(){ return x }", "fn f(){ break x }"),
            ("#[doc = \"visible\"] fn f() {}", "fn f() {}"),
        ] {
            assert!(similarity(left, right) < 1.0, "{left:?} vs {right:?}");
        }
    }

    #[test]
    fn scores_small_edits_above_unrelated_code() {
        let source = "fn sum(a: i32, b: i32) -> i32 { let total = a + b; total }";
        let edited = "fn add(x: i32, y: i32) -> i32 { let result = x + y; result + 1 }";
        let unrelated = "fn f() { match animal { Bird => fly(), _ => walk() } }";
        assert!(similarity(source, edited) > 0.7);
        assert!(similarity(source, edited) > similarity(source, unrelated));
    }

    #[test]
    fn rejects_malformed_token_streams() {
        for source in ["fn broken(", "/*", "\"unterminated"] {
            assert!(Fingerprint::from_source(source).is_err(), "{source:?}");
        }
    }
}
