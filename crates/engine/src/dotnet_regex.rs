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
//! The fix has three layers:
//! 1. **Translate** the .NET spellings with exact Rust equivalents:
//!    `(?'name'…)` / `(?<name>…)` → `(?P<name>…)`, and `(?#…)` comments are
//!    stripped (they carry no semantics). Translated patterns compile and
//!    match exactly as .NET would.
//! 2. **Evaluate** lookahead/lookbehind, backreferences (`\1`, `\k<name>`)
//!    and atomic groups for real with the `fancy-regex` backtracking engine
//!    (DOC-4, 2026-12-11): those are valid .NET and now match instead of
//!    taking the false branch. A `fancy-regex` match error (the engine's
//!    1,000,000-step backtrack limit — .NET has none) logs and reports
//!    no-match rather than hanging or panicking.
//! 3. **Detect** the constructs neither engine can evaluate — conditionals
//!    (`(?(…)…|…)`; `fancy-regex` 0.16 rejects .NET's lookaround-condition
//!    spelling), balancing groups (`(?<a-b>…)`) and `\G` — and report them
//!    as [`UserRegex::UnsupportedDotNet`] instead of letting them reach
//!    `Regex::new`. Callers treat that as condition-false (jump to
//!    ELSE/ENDIF) and log the reason — deterministic and safe, never the
//!    TRUE branch. Patterns invalid in .NET too still fail compilation and
//!    keep the established panic path (C# throws `ArgumentException`; see
//!    ENG-9), so the two cases stay distinguishable.
//!
//! Still open: `\p{Is…}` .NET block names — those still fail compilation
//! today and take the invalid-pattern path (a known misclassification for
//! a valid-.NET pattern; needs a block-name table, not a new engine).

use regex::{Regex, RegexBuilder};

/// Result of translating a user-supplied .NET regex pattern for the `regex`
/// crate (or `fancy-regex`, for the backtracking constructs).
pub enum TranslatedPattern {
    /// The pattern, translated where needed, ready for `Regex::new` /
    /// `RegexBuilder`. Unchanged when no .NET-only spelling was present.
    Ready(String),
    /// The pattern, translated where needed, ready for
    /// `fancy_regex::RegexBuilder` — it uses lookahead/lookbehind,
    /// backreferences and/or atomic groups, which only the backtracking
    /// engine evaluates.
    Fancy(String),
    /// The pattern uses .NET-only syntax neither engine can evaluate.
    /// The `&'static str` names the construct for the log line.
    UnsupportedDotNet(&'static str),
}

/// Result of compiling a user-supplied .NET regex pattern.
pub enum UserRegex {
    /// Compiled and ready to match.
    Ready(Regex),
    /// Compiled with the `fancy-regex` backtracking engine and ready to
    /// match (lookaround / backreferences / atomic groups).
    Fancy(fancy_regex::Regex),
    /// Valid .NET syntax neither engine can evaluate (see
    /// [`TranslatedPattern::UnsupportedDotNet`]). Treat the condition as
    /// no-match; do not panic.
    UnsupportedDotNet(&'static str),
    /// Invalid in .NET too — compilation failed on the translated pattern.
    /// The original error message is kept for the panic message.
    Invalid(String),
}

/// Translate a user-supplied .NET pattern for the `regex` crate (or
/// `fancy-regex`, when the pattern needs a backtracking engine).
///
/// * `(?'name'…)` and `(?<name>…)` (valid .NET group names: ASCII letter or
///   `_` first, then ASCII letters/digits/`_`) become `(?P<name>…)`.
/// * `(?#…)` comments are stripped (they end at the first `)`).
/// * Lookahead/lookbehind, backreferences (`\1`, `\k<name>`, `\k'name'`)
///   and atomic groups route to [`TranslatedPattern::Fancy`] — the
///   `fancy-regex` engine evaluates them for real (verified against its
///   0.16 sources + a probe binary).
/// * Conditionals, balancing groups and `\G` return
///   [`TranslatedPattern::UnsupportedDotNet`] — the caller must not compile
///   the pattern at all. (Conditionals stay out even though `fancy-regex`
///   documents them: 0.16 rejects .NET's lookaround-condition spelling
///   `(?(?=…)…|…)` at parse time, so routing them would turn a valid-.NET
///   pattern into a spurious compile failure.)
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
    // Set when the pattern needs the backtracking engine (lookaround,
    // backrefs, atomic groups); the translated text is then compiled with
    // `fancy-regex` instead of the `regex` crate.
    let mut needs_fancy = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            if !in_class {
                match n {
                    // Numbered / named backreferences: `fancy-regex`
                    // evaluates them (both `\k<name>` and `\k'name'`).
                    '1'..='9' => needs_fancy = true,
                    'G' => {
                        return TranslatedPattern::UnsupportedDotNet(
                            "contiguous-match anchor (\\G)",
                        );
                    }
                    'k' if i + 2 < chars.len() && (chars[i + 2] == '<' || chars[i + 2] == '\'') => {
                        needs_fancy = true;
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
                            // Lookahead: `fancy-regex` evaluates it.
                            needs_fancy = true;
                            out.push('(');
                            out.push('?');
                            out.push(chars[i + 2]);
                            i += 3;
                        }
                        '<' => {
                            if i + 3 < chars.len() {
                                match chars[i + 3] {
                                    '=' | '!' => {
                                        // Lookbehind: `fancy-regex`
                                        // evaluates it.
                                        needs_fancy = true;
                                        out.push('(');
                                        out.push('?');
                                        out.push('<');
                                        out.push(chars[i + 3]);
                                        i += 4;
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
                            // Conditional: stays unsupported — `fancy-regex`
                            // 0.16 rejects .NET's lookaround-condition
                            // spelling `(?(?=…)…|…)` at parse time.
                            return TranslatedPattern::UnsupportedDotNet("conditional");
                        }
                        '>' => {
                            // Atomic group: `fancy-regex` evaluates it.
                            needs_fancy = true;
                            out.push('(');
                            out.push('?');
                            out.push('>');
                            i += 3;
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
    if needs_fancy {
        TranslatedPattern::Fancy(out)
    } else {
        TranslatedPattern::Ready(out)
    }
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

/// `Some(what)` when the pattern uses .NET-only syntax neither engine
/// can evaluate (conditionals, balancing groups, `\G`); `None` otherwise
/// (the pattern may still be invalid in both engines — that is
/// [`UserRegex::Invalid`]'s job, not this one's). Lookaround, backrefs
/// and atomic groups are NOT reported here: `fancy-regex` evaluates them.
pub fn unsupported_dotnet_syntax(pattern: &str) -> Option<&'static str> {
    match translate_dotnet_pattern(pattern) {
        TranslatedPattern::UnsupportedDotNet(what) => Some(what),
        TranslatedPattern::Ready(_) | TranslatedPattern::Fancy(_) => None,
    }
}

/// Evaluate a `fancy-regex` pattern: `Ok` is the real .NET answer. `Err`
/// is the backtracking engine giving up (default 1,000,000-step limit —
/// .NET has none, so this is a bounded divergence): log it and report
/// no-match rather than hang or panic.
pub fn fancy_is_match(re: &fancy_regex::Regex, text: &str) -> bool {
    match re.is_match(text) {
        Ok(matched) => matched,
        Err(e) => {
            eprintln!(
                "openrecorder: fancy-regex match failed ({e}); treating as no match (internal notes AC20)"
            );
            false
        }
    }
}

/// Compile a user-supplied .NET pattern the way the IF commands do:
/// translate .NET-only spellings first, then build (case-insensitively when
/// asked, matching the C# `RegexOptions.IgnoreCase` call sites). Patterns
/// using lookaround/backrefs/atomic groups are built with `fancy-regex`.
pub fn compile_user_regex(pattern: &str, case_insensitive: bool) -> UserRegex {
    match translate_dotnet_pattern(pattern) {
        TranslatedPattern::UnsupportedDotNet(what) => UserRegex::UnsupportedDotNet(what),
        TranslatedPattern::Ready(translated) => {
            match RegexBuilder::new(&translated)
                .case_insensitive(case_insensitive)
                .build()
            {
                Ok(re) => UserRegex::Ready(re),
                Err(e) => UserRegex::Invalid(e.to_string()),
            }
        }
        TranslatedPattern::Fancy(translated) => {
            match fancy_regex::RegexBuilder::new(&translated)
                .case_insensitive(case_insensitive)
                .build()
            {
                Ok(re) => UserRegex::Fancy(re),
                Err(e) => UserRegex::Invalid(e.to_string()),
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
            TranslatedPattern::Fancy(t) => {
                panic!("{pattern:?} unexpectedly needs fancy-regex: {t:?}")
            }
            TranslatedPattern::UnsupportedDotNet(what) => {
                panic!("{pattern:?} unexpectedly unsupported: {what}")
            }
        }
    }

    fn unsupported(pattern: &str) -> &'static str {
        match translate_dotnet_pattern(pattern) {
            TranslatedPattern::UnsupportedDotNet(what) => what,
            TranslatedPattern::Ready(t) => panic!("{pattern:?} unexpectedly translated to {t:?}"),
            TranslatedPattern::Fancy(t) => {
                panic!("{pattern:?} unexpectedly needs fancy-regex: {t:?}")
            }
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

    fn fancy(pattern: &str) -> String {
        match translate_dotnet_pattern(pattern) {
            TranslatedPattern::Fancy(t) => t,
            TranslatedPattern::Ready(t) => panic!("{pattern:?} unexpectedly plain: {t:?}"),
            TranslatedPattern::UnsupportedDotNet(what) => {
                panic!("{pattern:?} unexpectedly unsupported: {what}")
            }
        }
    }

    #[test]
    fn lookaround_routes_to_fancy() {
        assert_eq!(fancy("a(?=b)"), "a(?=b)");
        assert_eq!(fancy("a(?!b)"), "a(?!b)");
        assert_eq!(fancy("a(?<=b)"), "a(?<=b)");
        assert_eq!(fancy("a(?<!b)"), "a(?<!b)");
        // A lookahead after an escaped backslash still counts.
        assert_eq!(fancy("a\\\\(?=b)"), "a\\\\(?=b)");
    }

    #[test]
    fn backrefs_and_atomic_groups_route_to_fancy() {
        assert_eq!(fancy("(\\w)\\1"), "(\\w)\\1");
        assert_eq!(fancy("(\\w)\\9"), "(\\w)\\9");
        assert_eq!(fancy("(?<w>a)\\k<w>"), "(?P<w>a)\\k<w>");
        assert_eq!(fancy("(?<w>a)\\k'w'"), "(?P<w>a)\\k'w'");
        assert_eq!(fancy("(?>a)"), "(?>a)");
        // Named groups still translate inside a fancy pattern.
        assert_eq!(fancy("(?<w>a)(?=b)"), "(?P<w>a)(?=b)");
    }

    #[test]
    fn conditionals_balancing_and_contiguous_stay_unsupported() {
        assert_eq!(unsupported("(?(1)a|b)"), "conditional");
        assert_eq!(unsupported("(?(?=x)a|b)"), "conditional");
        assert_eq!(unsupported("(?<a-b>x)"), "balancing group");
        assert_eq!(unsupported("\\Gabc"), "contiguous-match anchor (\\G)");
    }

    #[test]
    fn ignores_escapes_and_character_classes() {
        // Escaped paren is literal text, not a group.
        assert_eq!(ready("a\\(?=b"), "a\\(?=b");
        // Lookahead syntax inside a class is literal text.
        assert_eq!(ready("[(?=x)]"), "[(?=x)]");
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
        // A lookahead is now a real (fancy) match, not "unsupported".
        assert!(matches!(
            compile_user_regex("a(?=b)", true),
            UserRegex::Fancy(_)
        ));
        // Unbalanced lookahead: invalid in .NET too.
        assert!(matches!(
            compile_user_regex("a(?=b", true),
            UserRegex::Invalid(_)
        ));
        // Conditionals / balancing / \G stay unsupported, not invalid.
        assert!(matches!(
            compile_user_regex("(?(1)a|b)", true),
            UserRegex::UnsupportedDotNet("conditional")
        ));
        assert!(matches!(
            compile_user_regex("(?<a-b>x)", true),
            UserRegex::UnsupportedDotNet("balancing group")
        ));
        assert!(matches!(
            compile_user_regex("\\Gabc", true),
            UserRegex::UnsupportedDotNet(_)
        ));
    }

    fn fancy_matches(pattern: &str, text: &str) -> bool {
        match compile_user_regex(pattern, true) {
            UserRegex::Fancy(re) => fancy_is_match(&re, text),
            other => panic!("{pattern:?} unexpectedly compiled as {}", describe(&other)),
        }
    }

    #[test]
    fn compile_user_regex_fancy_matches_lookaround_and_backrefs() {
        // Positive lookahead: the gated text must follow.
        assert!(fancy_matches("foo(?=bar)", "foobar"));
        assert!(!fancy_matches("foo(?=bar)", "foobaz"));
        // Negative lookahead.
        assert!(fancy_matches("foo(?!bar)", "foobaz"));
        assert!(!fancy_matches("foo(?!bar)", "foobar"));
        // Lookbehind: the gated text must precede.
        assert!(fancy_matches("(?<=b)a", "ba"));
        assert!(!fancy_matches("(?<=b)a", "ca"));
        assert!(fancy_matches("(?<!b)a", "ca"));
        assert!(!fancy_matches("(?<!b)a", "ba"));
        // Numbered backreference: doubled word.
        assert!(fancy_matches(r"(\w)\1", "aa"));
        assert!(!fancy_matches(r"(\w)\1", "ab"));
        // Named backreference, both .NET spellings.
        assert!(fancy_matches(r"(?<w>ab)\k<w>", "abab"));
        assert!(fancy_matches(r"(?<w>ab)\k'w'", "abab"));
        assert!(!fancy_matches(r"(?<w>ab)\k<w>", "abac"));
        // Case-insensitive applies to the fancy engine too.
        assert!(fancy_matches("notepad(?= - x)", "Notepad - x"));
        assert!(!fancy_matches("notepad(?= - x)", "Notepad - y"));
    }

    #[test]
    fn compile_user_regex_fancy_atomic_group_semantics() {
        // `(?>bc|b)` commits to its first alternative: on "abc" the group
        // takes "bc", leaving no 'c' for the tail (and no backtracking
        // into the group to retry "b"), while "abcc" matches. This is
        // the `fancy-regex` docs' own example, and .NET agrees.
        assert!(!fancy_matches("^a(?>bc|b)c$", "abc"));
        assert!(fancy_matches("^a(?>bc|b)c$", "abcc"));
    }

    fn describe(outcome: &UserRegex) -> &'static str {
        match outcome {
            UserRegex::Ready(_) => "ready",
            UserRegex::Fancy(_) => "fancy",
            UserRegex::UnsupportedDotNet(_) => "unsupported",
            UserRegex::Invalid(_) => "invalid",
        }
    }
}
