//! .NET regex syntax vs the `regex` crate (internal notes AC20 / DOC-4).
//!
//! The original evaluates user patterns with .NET `Regex`, whose syntax is
//! a superset of the Rust `regex` crate's: lookahead/lookbehind
//! (`(?=…)`, `(?!…)`, `(?<=…)`, `(?<!…)`), backreferences (`\1`, `\k<name>`),
//! conditionals (`(?(…)…|…)`), balancing groups (`(?<a-b>…)`), atomic groups
//! (`(?>…)`), the contiguous-match anchor (`\G`), .NET named-group spellings
//! (`(?'name'…)` / `(?<name>…)`) and .NET Unicode block names
//! (`\p{IsGreekandCoptic}`).
//!
//! Before this module the three IF commands disagreed on a pattern the
//! `regex` crate rejects: IF WINDOW EXISTS returned silent `false`, while
//! IF WINDOW IN FOCUS and IF PROCESS EXISTS panicked into the playback
//! engine's `catch_unwind`, which shows "Error executing command" and
//! continues at the NEXT command — i.e. inside the IF body, the TRUE branch
//! — for a pattern that is perfectly valid .NET. A condition that cannot be
//! evaluated must never execute its gated body.
//!
//! The fix has two layers:
//! 1. **Translate** the .NET spellings with exact Rust equivalents:
//!    `(?'name'…)` / `(?<name>…)` → `(?P<name>…)`, and `(?#…)` comments are
//!    stripped (they carry no semantics). Translated patterns compile and
//!    match exactly as .NET would.
//! 2. **Detect** the constructs with no Rust equivalent and report them as
//!    [`UserRegex::UnsupportedDotNet`] instead of letting them reach
//!    `Regex::new`. Callers treat that as condition-false (jump to
//!    ELSE/ENDIF) and log the reason — deterministic and safe, never the
//!    TRUE branch. Patterns invalid in .NET too still fail compilation and
//!    keep the established panic path (C# throws `ArgumentException`; see
//!    ENG-9), so the two cases stay distinguishable.
//!
//! Still open (needs a `fancy-regex` swap or a block-name table): evaluating
//! lookaround/backreferences for real, and `\p{Is…}` .NET block names —
//! those still fail compilation today and take the invalid-pattern path.

use regex::{Regex, RegexBuilder};

/// Result of translating a user-supplied .NET regex pattern for the `regex`
/// crate.
pub enum TranslatedPattern {
    /// The pattern, translated where needed, ready for `Regex::new` /
    /// `RegexBuilder`. Unchanged when no .NET-only spelling was present.
    Ready(String),
    /// The pattern uses .NET-only syntax the `regex` crate cannot evaluate.
    /// The `&'static str` names the construct for the log line.
    UnsupportedDotNet(&'static str),
}

/// Result of compiling a user-supplied .NET regex pattern.
pub enum UserRegex {
    /// Compiled and ready to match.
    Ready(Regex),
    /// Valid .NET syntax the `regex` crate cannot evaluate (see
    /// [`TranslatedPattern::UnsupportedDotNet`]). Treat the condition as
    /// no-match; do not panic.
    UnsupportedDotNet(&'static str),
    /// Invalid in .NET too — `Regex::new` failed on the translated pattern.
    /// The original error is kept for the panic message.
    Invalid(regex::Error),
}

/// Translate a user-supplied .NET pattern for the `regex` crate.
///
/// * `(?'name'…)` and `(?<name>…)` (valid .NET group names: ASCII letter or
///   `_` first, then ASCII letters/digits/`_`) become `(?P<name>…)`.
/// * `(?#…)` comments are stripped (they end at the first `)`).
/// * Lookahead/lookbehind, backreferences, conditionals, balancing groups,
///   atomic groups and `\G` return
///   [`TranslatedPattern::UnsupportedDotNet`] — the caller must not compile
///   the pattern at all.
/// * Everything else is passed through unchanged, including `(?P<name>…)`,
///   inline flags and character classes. Escaped parentheses and anything
///   inside `[...]` is never mistaken for group syntax.
///
/// A numeric group name (`(?<1>…)`) is left untouched: .NET reads it as a
/// numbered group, the `regex` crate rejects `(?P<1>`, and the pattern then
/// takes the invalid-pattern path like any other uncompilable pattern.
pub fn translate_dotnet_pattern(pattern: &str) -> TranslatedPattern {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    let mut in_class = false;
    // `]` right after `[` or `[^` is a literal, not the class close.
    let mut class_first = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            if !in_class {
                match n {
                    '1'..='9' => {
                        return TranslatedPattern::UnsupportedDotNet("backreference");
                    }
                    'G' => {
                        return TranslatedPattern::UnsupportedDotNet(
                            "contiguous-match anchor (\\G)",
                        );
                    }
                    'k' if i + 2 < chars.len() && (chars[i + 2] == '<' || chars[i + 2] == '\'') => {
                        return TranslatedPattern::UnsupportedDotNet("named backreference");
                    }
                    _ => {}
                }
            }
            out.push(c);
            out.push(n);
            i += 2;
            continue;
        }
        if in_class {
            if c == ']' && !class_first {
                in_class = false;
            }
            if c != '^' || !class_first {
                class_first = false;
            }
            out.push(c);
            i += 1;
            continue;
        }
        match c {
            '[' => {
                in_class = true;
                class_first = true;
                out.push(c);
                i += 1;
            }
            '(' => {
                if i + 1 < chars.len() && chars[i + 1] == '?' {
                    if i + 2 >= chars.len() {
                        out.push(c);
                        i += 1;
                        continue;
                    }
                    match chars[i + 2] {
                        '=' | '!' => {
                            return TranslatedPattern::UnsupportedDotNet("lookahead");
                        }
                        '<' => {
                            if i + 3 < chars.len() {
                                match chars[i + 3] {
                                    '=' | '!' => {
                                        return TranslatedPattern::UnsupportedDotNet("lookbehind");
                                    }
                                    _ => {
                                        // `(?<name>…)` or `(?<a-b>…)` balancing.
                                        match translate_angle_group(&chars, i) {
                                            AngleGroup::Translated { replacement, end } => {
                                                out.push_str(&replacement);
                                                i = end;
                                            }
                                            AngleGroup::Unsupported(what) => {
                                                return TranslatedPattern::UnsupportedDotNet(what);
                                            }
                                            AngleGroup::LeaveAsIs => {
                                                out.push(c);
                                                i += 1;
                                            }
                                        }
                                    }
                                }
                            } else {
                                out.push(c);
                                i += 1;
                            }
                        }
                        '(' => {
                            return TranslatedPattern::UnsupportedDotNet("conditional");
                        }
                        '>' => {
                            return TranslatedPattern::UnsupportedDotNet("atomic group");
                        }
                        '#' => {
                            // `(?#comment)` — ends at the first `)`.
                            match chars[i + 3..].iter().position(|&c| c == ')') {
                                Some(rel) => {
                                    i += 3 + rel + 1;
                                }
                                None => {
                                    out.push(c);
                                    i += 1;
                                }
                            }
                        }
                        '\'' => {
                            // `(?'name'…)` — .NET's other named-group
                            // spelling (`(?` + `'name'`).
                            match translate_quote_group(&chars, i) {
                                QuoteGroup::Translated { replacement, end } => {
                                    out.push_str(&replacement);
                                    i = end;
                                }
                                QuoteGroup::LeaveAsIs => {
                                    out.push(c);
                                    i += 1;
                                }
                            }
                        }
                        _ => {
                            out.push(c);
                            i += 1;
                        }
                    }
                } else {
                    out.push(c);
                    i += 1;
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    TranslatedPattern::Ready(out)
}

enum AngleGroup {
    Translated { replacement: String, end: usize },
    Unsupported(&'static str),
    LeaveAsIs,
}

/// Translate `(?<name>…)` starting at `chars[start] == '('`.
/// `end` is the index just past the closing `>`.
fn translate_angle_group(chars: &[char], start: usize) -> AngleGroup {
    // chars[start..] == "(?<" + name + ">" + ...
    let mut j = start + 3;
    let mut name = String::new();
    while j < chars.len() && chars[j] != '>' {
        name.push(chars[j]);
        j += 1;
    }
    if j >= chars.len() {
        return AngleGroup::LeaveAsIs;
    }
    if name.contains('-') {
        return AngleGroup::Unsupported("balancing group");
    }
    if valid_group_name(&name) {
        AngleGroup::Translated {
            replacement: format!("(?P<{name}>"),
            end: j + 1,
        }
    } else {
        AngleGroup::LeaveAsIs
    }
}

enum QuoteGroup {
    Translated { replacement: String, end: usize },
    LeaveAsIs,
}

/// Translate `(?'name'…)` starting at `chars[start] == '('`.
/// `end` is the index just past the closing `'`.
fn translate_quote_group(chars: &[char], start: usize) -> QuoteGroup {
    // chars[start..] == "(?'" + name + "'" + ...
    let mut j = start + 3;
    let mut name = String::new();
    while j < chars.len() && chars[j] != '\'' {
        name.push(chars[j]);
        j += 1;
    }
    if j >= chars.len() {
        return QuoteGroup::LeaveAsIs;
    }
    if valid_group_name(&name) {
        QuoteGroup::Translated {
            replacement: format!("(?P<{name}>"),
            end: j + 1,
        }
    } else {
        QuoteGroup::LeaveAsIs
    }
}

/// .NET group names translated here: ASCII letter or `_` first, then ASCII
/// letters, digits or `_`. Anything else is left for `Regex::new` to reject
/// (numeric names, empty names, names with other characters).
fn valid_group_name(name: &str) -> bool {
    let mut it = name.chars();
    match it.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    it.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `Some(what)` when the pattern uses .NET-only syntax the `regex` crate
/// cannot evaluate; `None` otherwise (the pattern may still be invalid in
/// both engines — that is [`UserRegex::Invalid`]'s job, not this one's).
pub fn unsupported_dotnet_syntax(pattern: &str) -> Option<&'static str> {
    match translate_dotnet_pattern(pattern) {
        TranslatedPattern::UnsupportedDotNet(what) => Some(what),
        TranslatedPattern::Ready(_) => None,
    }
}

/// Compile a user-supplied .NET pattern the way the IF commands do:
/// translate .NET-only spellings first, then build (case-insensitively when
/// asked, matching the C# `RegexOptions.IgnoreCase` call sites).
pub fn compile_user_regex(pattern: &str, case_insensitive: bool) -> UserRegex {
    match translate_dotnet_pattern(pattern) {
        TranslatedPattern::UnsupportedDotNet(what) => UserRegex::UnsupportedDotNet(what),
        TranslatedPattern::Ready(translated) => {
            match RegexBuilder::new(&translated)
                .case_insensitive(case_insensitive)
                .build()
            {
                Ok(re) => UserRegex::Ready(re),
                Err(e) => UserRegex::Invalid(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(pattern: &str) -> String {
        match translate_dotnet_pattern(pattern) {
            TranslatedPattern::Ready(t) => t,
            TranslatedPattern::UnsupportedDotNet(what) => {
                panic!("{pattern:?} unexpectedly unsupported: {what}")
            }
        }
    }

    fn unsupported(pattern: &str) -> &'static str {
        match translate_dotnet_pattern(pattern) {
            TranslatedPattern::UnsupportedDotNet(what) => what,
            TranslatedPattern::Ready(t) => panic!("{pattern:?} unexpectedly translated to {t:?}"),
        }
    }

    #[test]
    fn translates_dotnet_named_groups() {
        assert_eq!(ready("(?'word'foo)"), "(?P<word>foo)");
        assert_eq!(ready("(?<word>foo)"), "(?P<word>foo)");
        assert_eq!(ready("(?i)(?<w>not)epad"), "(?i)(?P<w>not)epad");
        assert_eq!(ready("(?<a>x)(?<b>y)"), "(?P<a>x)(?P<b>y)");
        // Already-Rust spelling passes through unchanged.
        assert_eq!(ready("(?P<word>foo)"), "(?P<word>foo)");
        // Underscore/digit names are valid; numeric-only names are left
        // for Regex::new to reject (numbered groups in .NET).
        assert_eq!(ready("(?<_w1>x)"), "(?P<_w1>x)");
        assert_eq!(ready("(?<1>x)"), "(?<1>x)");
        assert_eq!(ready("(?<>x)"), "(?<>x)");
    }

    #[test]
    fn detects_lookaround() {
        assert_eq!(unsupported("a(?=b)"), "lookahead");
        assert_eq!(unsupported("a(?!b)"), "lookahead");
        assert_eq!(unsupported("a(?<=b)"), "lookbehind");
        assert_eq!(unsupported("a(?<!b)"), "lookbehind");
    }

    #[test]
    fn detects_backrefs_conditionals_balancing_atomic() {
        assert_eq!(unsupported("(\\w)\\1"), "backreference");
        assert_eq!(unsupported("(\\w)\\9"), "backreference");
        assert_eq!(unsupported("(?<w>a)\\k<w>"), "named backreference");
        assert_eq!(unsupported("(?<w>a)\\k'w'"), "named backreference");
        assert_eq!(unsupported("(?(1)a|b)"), "conditional");
        assert_eq!(unsupported("(?(?=x)a|b)"), "conditional");
        assert_eq!(unsupported("(?<a-b>x)"), "balancing group");
        assert_eq!(unsupported("(?>a)"), "atomic group");
        assert_eq!(unsupported("\\Gabc"), "contiguous-match anchor (\\G)");
    }

    #[test]
    fn ignores_escapes_and_character_classes() {
        // Escaped paren is literal text, not a group.
        assert_eq!(ready("a\\(?=b"), "a\\(?=b");
        // Lookahead syntax inside a class is literal text.
        assert_eq!(ready("[(?=x)]"), "[(?=x)]");
        // A real lookahead after an escaped backslash still counts.
        assert_eq!(unsupported("a\\\\(?=b)"), "lookahead");
        // `]` right after `[` / `[^` is literal, not the class close.
        assert_eq!(ready("[]a]"), "[]a]");
        assert_eq!(ready("[^]a]"), "[^]a]");
        // Backrefs inside a class are .NET octal escapes, not backrefs.
        assert_eq!(ready("[\\1]"), "[\\1]");
    }

    #[test]
    fn strips_dotnet_comments() {
        assert_eq!(ready("a(?#note)b"), "ab");
        assert_eq!(ready("(?#only)"), "");
        // Unterminated comment is left for Regex::new to reject.
        assert_eq!(ready("a(?#note"), "a(?#note");
    }

    #[test]
    fn plain_patterns_pass_through() {
        assert_eq!(ready("notepad"), "notepad");
        assert_eq!(ready("(?i)note.*"), "(?i)note.*");
        assert_eq!(ready("(?:a|b)+"), "(?:a|b)+");
        assert_eq!(ready("a{2,3}"), "a{2,3}");
        assert_eq!(ready(""), "");
    }

    #[test]
    fn compile_user_regex_named_group_matches() {
        let re = match compile_user_regex("(?<w>not)epad", true) {
            UserRegex::Ready(re) => re,
            other => panic!(
                "unexpected outcome for named-group pattern: {}",
                describe(&other)
            ),
        };
        assert!(re.is_match("Notepad"));
        assert!(!re.is_match("wordpad"));
    }

    #[test]
    fn compile_user_regex_invalid_stays_invalid() {
        assert!(matches!(
            compile_user_regex("[", true),
            UserRegex::Invalid(_)
        ));
        assert!(matches!(
            compile_user_regex("(?<w>not)epad", true),
            UserRegex::Ready(_)
        ));
        assert!(matches!(
            compile_user_regex("a(?=b)", true),
            UserRegex::UnsupportedDotNet("lookahead")
        ));
    }

    fn describe(outcome: &UserRegex) -> &'static str {
        match outcome {
            UserRegex::Ready(_) => "ready",
            UserRegex::UnsupportedDotNet(_) => "unsupported",
            UserRegex::Invalid(_) => "invalid",
        }
    }
}
