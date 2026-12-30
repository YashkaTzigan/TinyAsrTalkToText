//! Literal, line-local transcript cleanup. Only the neighbourhood of a deletion is edited.
use std::collections::{HashMap, HashSet};

const MAX_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_CHARS: usize = 128;

pub fn default_dictionary() -> Vec<String> {
    [
        "ну",
        "вот",
        "типа",
        "короче",
        "как бы",
        "так сказать",
        "это самое",
        "в общем",
        "значит",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

fn line_break(c: char) -> bool {
    matches!(
        c,
        '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' | '\x0b' | '\x0c'
    )
}

fn horizontal(c: char) -> bool {
    c.is_whitespace() && !line_break(c)
}

// Compare case equivalents (including multi-character mappings) without normalizing
// accents or punctuation. Dotless i is not a default Unicode case equivalent of I.
fn key(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if horizontal(c) {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
        } else {
            for l in c.to_lowercase() {
                if l == 'ı' {
                    out.push(l);
                } else {
                    out.extend(l.to_uppercase().flat_map(char::to_lowercase));
                }
            }
        }
    }
    out
}

fn valid_entry(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= MAX_CHARS
        && !s
            .chars()
            .any(|c| line_break(c) || (c.is_control() && c != '\t'))
}

/// One phrase per line; preserve the spelling and order of the first occurrence.
/// Accept LF/CRLF, ignore blank lines, and reject invalid input atomically.
pub fn parse_dictionary(text: &str) -> Result<Vec<String>, String> {
    if text.len() > MAX_BYTES {
        return Err("Словарь превышает 64 КиБ.".into());
    }
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        let s = line.trim_matches(horizontal);
        if s.is_empty() {
            continue;
        }
        if !valid_entry(s) {
            return Err(format!(
                "Строка {}: не более {MAX_CHARS} символов, без управляющих знаков.",
                i + 1
            ));
        }
        if seen.insert(key(s)) {
            if entries.len() == MAX_ENTRIES {
                return Err(format!("Допустимо не более {MAX_ENTRIES} фраз."));
            }
            entries.push(s.to_owned());
        }
    }
    Ok(entries)
}

fn hyphen(c: char) -> bool {
    matches!(c, '-' | '‐' | '‑')
}
fn word(c: char) -> bool {
    c.is_alphanumeric()
        || c == '_'
        || matches!(c, '\u{0300}'..='\u{036f}' | '\u{0483}'..='\u{0489}' |
        '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{200c}'..='\u{200d}' |
        '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}')
}

#[derive(Clone, Copy)]
struct Token<'a> {
    raw: &'a str,
    start: usize,
}

// Keep a hyphen or apostrophe between word characters inside the token. An em dash
// between clauses, on the other hand, is punctuation, not part of a name.
fn tokens(line: &str) -> Vec<Token<'_>> {
    let mut it = line.char_indices().peekable();
    let mut result = Vec::new();
    while let Some((start, c)) = it.next() {
        if word(c) {
            while let Some(&(_, next)) = it.peek() {
                if word(next) {
                    it.next();
                } else if hyphen(next) || matches!(next, '\'' | '’') {
                    let mut look = it.clone();
                    look.next();
                    if !look.next().is_some_and(|(_, c)| word(c)) {
                        break;
                    }
                    it.next();
                } else {
                    break;
                }
            }
        } else if horizontal(c) {
            while it.next_if(|(_, c)| horizontal(*c)).is_some() {}
        }
        let end = it.peek().map_or(line.len(), |&(i, _)| i);
        result.push(Token {
            raw: &line[start..end],
            start,
        });
    }
    result
}

// A token trie avoids trying every phrase at every input word. A terminal may
// also have children: consume the longest complete phrase, not the first prefix.
#[derive(Default)]
struct Node {
    next: HashMap<String, usize>,
    terminal: bool,
}

fn compile_dictionary(entries: &[String]) -> Vec<Node> {
    let mut nodes = vec![Node::default()];
    // clean() is public too: never assume its caller used parse_dictionary().
    if entries.len() > MAX_ENTRIES
        || entries
            .iter()
            .try_fold(0usize, |n, s| n.checked_add(s.len()))
            .is_none_or(|n| n > MAX_BYTES)
    {
        return nodes;
    }
    for entry in entries {
        let s = entry.trim_matches(horizontal);
        if !valid_entry(s) {
            continue;
        }
        let mut n = 0;
        for t in tokens(s) {
            let new = nodes.len();
            n = *nodes[n].next.entry(key(t.raw)).or_insert(new);
            if n == new {
                nodes.push(Node::default());
            }
        }
        nodes[n].terminal = true;
    }
    nodes
}

fn hesitation(raw: &str) -> bool {
    if matches!(raw, "эм" | "Эм" | "эМ" | "ЭМ") {
        return true;
    }
    let mut chars = raw.chars();
    let first = match chars.next() {
        Some('м' | 'М') => 'м',
        Some('э' | 'Э') => 'э',
        _ => return false,
    };
    let mut count = 1;
    let mut dashed = false;
    for c in chars {
        if hyphen(c) {
            dashed = true;
        } else if c == first || (first == 'м' && c == 'М') || (first == 'э' && c == 'Э') {
            count += 1;
        } else {
            return false;
        }
    }
    count >= 3 || (dashed && count >= 2)
}

fn comma(c: char) -> bool {
    matches!(c, ',' | '，')
}
fn terminal(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '…' | '。' | '！' | '？')
}
fn opening(c: char) -> bool {
    matches!(c, '(' | '[' | '{' | '«' | '“' | '„' | '"')
}
fn closing(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '»' | '”' | '"')
}
fn sentence_start(left: &str) -> bool {
    let before = left.trim_end_matches(|c| horizontal(c) || opening(c) || matches!(c, '—' | '–'));
    before.is_empty()
        || before.trim_end_matches(closing).ends_with(terminal)
        || (before.ends_with(':') && left[before.len()..].contains(opening))
}

// Edit only the seam. Keep indentation and the original left-hand gap if two
// words meet; drop a pair of commas bracketing a parenthetical filler together.
fn splice(left: &mut String, tail: &str, last: bool) -> usize {
    let mut tail = tail;
    let mut wrapper_bytes = 0;
    // Remove a matching wrapper only when its entire content was removed.
    loop {
        let bare = left.trim_end_matches(horizontal);
        let Some(close) = bare.chars().next_back().and_then(|c| match c {
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            '«' => Some('»'),
            '“' => Some('”'),
            '„' => Some('“'),
            '"' => Some('"'),
            _ => None,
        }) else {
            break;
        };
        let inside = tail.trim_start_matches(|c| horizontal(c) || terminal(c) || comma(c));
        let Some(after) = inside.strip_prefix(close) else {
            break;
        };
        left.truncate(bare.char_indices().next_back().unwrap().0);
        wrapper_bytes += tail.len() - after.len();
        tail = after;
    }
    let at_start = sentence_start(left);
    let mut right = tail.trim_start_matches(|c| horizontal(c) || comma(c));
    if at_start {
        right = right.trim_start_matches(|c| {
            horizontal(c) || terminal(c) || comma(c) || matches!(c, ':' | ';')
        });
    }
    let mark = right.chars().next();
    let tight = mark.is_none_or(|c| terminal(c) || closing(c) || matches!(c, ':' | ';'));
    if !at_start {
        let bare = left.trim_end_matches(horizontal);
        if bare.ends_with(comma)
            && (tight || tail.trim_start_matches(horizontal).starts_with(comma))
        {
            left.truncate(bare.trim_end_matches(comma).len());
        }
        if tight {
            left.truncate(left.trim_end_matches(horizontal).len());
        } else if !left.ends_with(horizontal) && !left.ends_with(opening) {
            // Prefer the original spacing at the right seam, including tabs/NBSP.
            let removed = &tail[..tail.len() - right.len()];
            let gap = removed.trim_start_matches(|c| !horizontal(c));
            if !gap.is_empty() && gap.chars().all(horizontal) {
                left.push_str(gap);
            } else {
                left.push(' ');
            }
        }
    }
    let mut used = wrapper_bytes + tail.len() - right.len();
    if at_start && right.is_empty() && last {
        left.truncate(left.trim_end_matches(horizontal).len());
    }
    if at_start {
        let prefix = right.len()
            - right
                .trim_start_matches(|c| opening(c) || horizontal(c) || matches!(c, '—' | '–'))
                .len();
        if let Some(c) = right[prefix..].chars().next().filter(|c| c.is_lowercase()) {
            // Mixed-case names and identifiers already carry intentional casing.
            if !right[prefix..]
                .chars()
                .take_while(|c| word(*c))
                .any(char::is_uppercase)
            {
                left.push_str(&right[..prefix]);
                left.extend(c.to_uppercase());
                used += prefix + c.len_utf8();
            }
        }
    }
    used
}

fn clean_line(line: &str, sounds: bool, nodes: &[Node], out: &mut String) {
    let ts = tokens(line);
    let keys: Vec<_> = if nodes.len() > 1 {
        ts.iter().map(|t| key(t.raw)).collect()
    } else {
        Vec::new()
    };
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < ts.len() {
        let mut end = i + usize::from(sounds && hesitation(ts[i].raw));
        let mut n = 0;
        for (j, k) in keys.iter().enumerate().skip(i) {
            let Some(&child) = nodes[n].next.get(k) else {
                break;
            };
            n = child;
            // Punctuation-ended literals such as C++ must not consume a prefix of C++Builder.
            if nodes[n].terminal
                && !(ts.get(j + 1).is_some_and(|t| t.raw.starts_with(word))
                    || (i > 0 && ts[i - 1].raw.ends_with(word)))
            {
                end = j + 1;
            }
        }
        if end == i {
            i += 1;
            continue;
        }
        let start = ts[i].start;
        let stop = ts.get(end).map_or(line.len(), |t| t.start);
        if let Some(last) = spans.last_mut().filter(|last| {
            line[last.1..start]
                .chars()
                .all(|c| horizontal(c) || comma(c))
        }) {
            last.1 = stop;
        } else {
            spans.push((start, stop));
        }
        i = end;
    }
    if spans.is_empty() {
        out.push_str(line);
        return;
    }
    let mut cleaned = String::with_capacity(line.len());
    let mut cursor = 0;
    for (i, &(start, end)) in spans.iter().enumerate() {
        cleaned.push_str(&line[cursor..start]);
        let next = spans.get(i + 1).map_or(line.len(), |s| s.0);
        cursor = end + splice(&mut cleaned, &line[end..next], next == line.len());
    }
    cleaned.push_str(&line[cursor..]);
    out.push_str(&cleaned);
}

pub fn clean(text: &str, hesitations: bool, fillers: bool, dictionary: &[String]) -> String {
    let nodes = compile_dictionary(if fillers { dictionary } else { &[] });
    if !hesitations && nodes.len() == 1 {
        return text.to_owned();
    }
    let mut result = String::with_capacity(text.len());
    for part in text.split_inclusive(line_break) {
        let line = part.trim_end_matches(line_break);
        clean_line(line, hesitations, &nodes, &mut result);
        result.push_str(&part[line.len()..]);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_switches_and_editable_defaults() {
        let text = "Э-э, как бы открой файл.";
        let defaults = default_dictionary();
        for (sounds, fillers, expected) in [
            (false, false, text),
            (true, false, "Как бы открой файл."),
            (false, true, "Э-э, открой файл."),
            (true, true, "Открой файл."),
        ] {
            assert_eq!(clean(text, sounds, fillers, &defaults), expected);
        }
        assert_eq!(clean(text, true, true, &[]), "Как бы открой файл.");
        assert_eq!(parse_dictionary(&defaults.join("\r\n")).unwrap(), defaults);
    }

    #[test]
    fn sounds_and_punctuation() {
        for (input, expected) in [
            ("Э-э, открой файл", "Открой файл"),
            ("  ЭЭЭ... открой!", "  Открой!"),
            ("Я, э-э, открыл.", "Я открыл."),
            ("Я эм открыл.", "Я открыл."),
            ("Да, э-э!", "Да!"),
            ("Что? Ммм, не знаю…", "Что? Не знаю…"),
            ("Он сказал: «Э‑э, подожди!»", "Он сказал: «Подожди!»"),
            ("М-м-м, ЭМ, ммм…", ""),
            ("Эм, iPhone открыт", "iPhone открыт"),
            ("Эм, Мэри-Энн здесь", "Мэри-Энн здесь"),
            ("Было эм, ЭЭЭ, ммм тепло", "Было тепло"),
            ("эм? э-э. м-м-м", ""),
            ("Готово. Э-э...", "Готово."),
            (
                "Готово. Эм.   Не трогай  пробелы!",
                "Готово. Не трогай  пробелы!",
            ),
            ("Он (эм) ушёл.", "Он ушёл."),
            ("Скажи «э-э»!", "Скажи!"),
            ("«Эм?»", ""),
        ] {
            assert_eq!(clean(input, true, false, &[]), expected, "{input}");
        }
    }

    #[test]
    fn preserve_unmatched_bytes_and_word_boundaries() {
        let input = "  а м э А М Э, мм, ээ; Эмма, Эмануэль, Адам-Эм,\r\n\r\n\tТипаж, прототипа, ну-ка, кое‑как бы, O’Ну, _типа, типа2, эээ\u{301}.  ";
        assert_eq!(clean(input, true, true, &default_dictionary()), input);
        let input = "  До...\r\n\r\n\tЭм, открой.   Теперь   так!\u{2029}  эээ, да.\n";
        assert_eq!(
            clean(input, true, false, &[]),
            "  До...\r\n\r\n\tОткрой.   Теперь   так!\u{2029}  Да.\n"
        );
    }

    #[test]
    fn longest_literal_phrase_with_unicode_spacing_and_case() {
        for entries in ["как\nкак бы\nкак бы так", "как бы так\nкак бы\nкак"]
        {
            let d = parse_dictionary(entries).unwrap();
            assert_eq!(clean("КАК\tбы\u{a0}так, да!", false, true, &d), "Да!");
            assert_eq!(clean("Как быстро", false, true, &d), "Быстро");
        }
        let d = parse_dictionary("как бы\nЁЖ\nstraße\nΟΣ").unwrap();
        assert_eq!(
            clean("Как\nбы? Как, бы? Ёжик! Еж.", false, true, &d),
            "Как\nбы? Как, бы? Ёжик! Еж."
        );
        assert_eq!(
            clean("Ёж, STRASSE, ος, готово!", false, true, &d),
            "Готово!"
        );
    }

    #[test]
    fn punctuation_in_dictionary_is_literal() {
        let d = parse_dictionary("C++\na.b\n[да]\n(.*)\nкот-пёс").unwrap();
        let input = "C++Builder, axb, да, C+, суперкот-пёс, abc[да]xyz";
        assert_eq!(clean(input, false, true, &d), input);
        assert_eq!(
            clean("C++, A.B, [ДА], (.*), Кот-пёс, готово.", false, true, &d),
            "Готово."
        );
    }

    #[test]
    fn dictionary_validation_is_bounded_and_preserves_first_spelling() {
        assert_eq!(
            parse_dictionary("  Как  бы \r\n\nКАК\tБЫ\nЭх\n ЭХ\n").unwrap(),
            ["Как  бы", "Эх"]
        );
        assert!(parse_dictionary("  \n\t").unwrap().is_empty());
        assert!(parse_dictionary("да\0нет").is_err());
        assert!(parse_dictionary(&"я".repeat(MAX_CHARS)).is_ok());
        assert!(parse_dictionary(&"я".repeat(MAX_CHARS + 1)).is_err());
        assert!(parse_dictionary(&" ".repeat(MAX_BYTES + 1)).is_err());
        let all = (0..=MAX_ENTRIES).map(|i| i.to_string()).collect::<Vec<_>>();
        assert!(parse_dictionary(&all[..MAX_ENTRIES].join("\n")).is_ok());
        assert!(parse_dictionary(&all.join("\n")).is_err());
        assert_eq!(clean("0 эээ", true, true, &all), "0");
        assert_eq!(
            clean("нет", false, true, &["".into(), "нет\nда".into()]),
            "нет"
        );
    }
}
