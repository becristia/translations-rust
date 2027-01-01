//! Re-encode bounded substrings of one annotated pivot sentence. Never split
//! the original ID stream into independently decoded chunks.
use super::{Error, MAX_PIVOT_TOKENS, MAX_SEGMENTS, Segment, Vocab, codec::Token, split::is_mark};
use std::{
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};

const CONTENT: usize = MAX_PIVOT_TOKENS - 1;
const TRIES: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boundary {
    Sentence,
    Forced,
    Whitespace,
    Punctuation,
    Character,
}

pub(crate) struct Part {
    pub segment: Segment,
    pub range: Range<usize>,
    pub boundary: Boundary,
}

pub(crate) fn punctuation(c: char) -> bool {
    ".,;:!?。，、；：！？".contains(c)
}

/// A separator inside a number or an ASCII host is not a clause break.
pub(crate) fn embedded(left: &str, right: char) -> bool {
    let mut chars = left.chars().rev();
    let mark = chars.next();
    let previous = chars.next();
    match mark {
        Some('.') => {
            previous.is_some_and(|c| c.is_ascii_alphanumeric()) && right.is_ascii_alphanumeric()
        }
        Some(',' | '，' | ':' | '：') => {
            previous.is_some_and(char::is_numeric) && right.is_numeric()
        }
        _ => false,
    }
}

fn safe(left: char, right: char) -> bool {
    let regional = |c| matches!(c, '\u{1f1e6}'..='\u{1f1ff}');
    !is_mark(right)
        && !matches!(right, '\u{200d}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}')
        && left != '\u{200d}'
        && !(regional(left) && regional(right))
}

// Only cut at a complete source group. In particular, no cut *within* a
// user symbol, a byte fallback run, or an expanded normalization.
#[derive(Clone, Copy)]
struct Cut {
    end: usize,
    next: usize,
    kind: Boundary,
    // Punctuation followed by a gap ranks above a plain word gap, but both
    // must replay their exact whitespace when composed.
    clause_gap: bool,
}

fn cuts(text: &str, tokens: &[Token]) -> Vec<Cut> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut url_end = 0;
    let mut url = false;
    for pair in tokens.windows(2) {
        let end = pair[0].end as usize;
        if end <= last
            || end >= text.len()
            || pair[1].start as usize != end
            || !text.is_char_boundary(end)
        {
            continue;
        }
        let left = text[..end].chars().next_back().unwrap();
        let right = text[end..].chars().next().unwrap();
        if !safe(left, right) || left.is_whitespace() {
            continue;
        }
        // Scan each whitespace-delimited run at most once, even on long URLs.
        if end >= url_end && !right.is_whitespace() {
            let start = text[..end].rfind(char::is_whitespace).unwrap_or(0);
            url_end = end
                + text[end..]
                    .find(char::is_whitespace)
                    .unwrap_or(text.len() - end);
            let run = &text[start..url_end];
            url = run.contains("://") || run.contains('@') || run.trim_start().starts_with("www.");
        }
        let (kind, next) = if right.is_whitespace() {
            let next = text.len() - text[end..].trim_start().len();
            if next == text.len() || !safe(' ', text[next..].chars().next().unwrap()) {
                continue;
            }
            (Boundary::Whitespace, next)
        } else if punctuation(left) && !url && !embedded(&text[..end], right) {
            (Boundary::Punctuation, end)
        } else {
            (Boundary::Character, end)
        };
        out.push(Cut {
            end,
            next,
            kind,
            clause_gap: next > end && punctuation(left),
        });
        last = end;
    }
    out
}

fn choose(cuts: &[Cut], upper: usize, len: usize) -> Option<Cut> {
    if upper == len {
        return Some(Cut {
            end: len,
            next: len,
            kind: Boundary::Character,
            clause_gap: false,
        });
    }
    let window = &cuts[..cuts.partition_point(|cut| cut.end <= upper)];
    let last = window.last()?;
    if last.end == upper && last.kind == Boundary::Whitespace {
        return Some(*last);
    }
    if let Some(cut) = window.iter().rev().find(|c| c.clause_gap) {
        return Some(*cut);
    }
    for kind in [Boundary::Whitespace, Boundary::Punctuation] {
        if let Some(cut) = window.iter().rev().find(|c| c.kind == kind) {
            return Some(*cut);
        }
    }
    Some(*last)
}

fn split(
    text: &str,
    tokens: &[Token],
    base: usize,
    eos: u32,
    cancel: &AtomicBool,
    mut encode: impl FnMut(&str) -> Result<Vec<Token>, Error>,
) -> Result<Vec<Part>, Error> {
    let candidates = cuts(text, tokens);
    let mut available = candidates.as_slice();
    let mut remaining = tokens;
    let mut budget = text
        .len()
        .checked_mul(TRIES)
        .ok_or(Error::ResourceLimit("rewrap bytes"))?;
    let mut result = Vec::new();
    let mut start = 0;
    let mut boundary = Boundary::Sentence;
    while start < text.len() {
        if result.len() >= MAX_SEGMENTS {
            return Err(Error::ResourceLimit("rewrapped segments"));
        }
        let mut upper = if remaining.len() <= CONTENT {
            text.len()
        } else {
            remaining[CONTENT - 1].end as usize
        };
        let mut accepted = None;
        for _ in 0..TRIES {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let cut = choose(available, upper, text.len())
                .ok_or(Error::ResourceLimit("unsafe pivot boundary"))?;
            if cut.end <= start {
                return Err(Error::ResourceLimit("pivot cursor"));
            }
            budget = budget
                .checked_sub(cut.end - start)
                .ok_or(Error::ResourceLimit("rewrap bytes"))?;
            let ids = encode(&text[start..cut.end])?;
            if !ids.is_empty() && ids.len() <= CONTENT {
                accepted = Some((cut, ids));
                break;
            }
            upper = cut.end - 1;
        }
        let (cut, ids) = accepted.ok_or(Error::ResourceLimit("rewrap attempts"))?;
        result.push(Part {
            segment: Segment::new(&ids, base + start, eos, false),
            range: base + start..base + cut.end,
            boundary,
        });
        boundary = cut.kind;
        start = cut.next;
        // Zero-width tokens at the next start belong to the unconsumed group.
        remaining = &remaining[remaining
            .partition_point(|t| (t.end as usize) <= start && (t.start as usize) < start)..];
        available = &available[available.partition_point(|cut| cut.end <= start)..];
    }
    Ok(result)
}

pub(crate) fn encode(
    vocab: &Vocab,
    text: &str,
    base: usize,
    guarded: bool,
    cancel: &AtomicBool,
    width: &mut usize,
) -> Result<Vec<Part>, Error> {
    let tokens = vocab.encode_cancellable(text, cancel)?;
    *width = tokens.len() + 1;
    if tokens.is_empty() && guarded {
        return Ok(Vec::new());
    }
    if tokens.len() <= CONTENT {
        let offset = if tokens.is_empty() {
            base + text.len()
        } else {
            base
        };
        return Ok(vec![Part {
            segment: Segment::new(&tokens, offset, vocab.eos, false),
            range: base..base + text.len(),
            boundary: Boundary::Sentence,
        }]);
    }
    if !guarded {
        return Err(Error::ResourceLimit("pivot width"));
    }
    split(text, &tokens, base, vocab.eos, cancel, |piece| {
        vocab.encode_cancellable(piece, cancel)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vocab {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/compat/models/en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g/vocab.enda.spm");
        Vocab::parse(std::fs::read(file).unwrap()).unwrap()
    }

    #[test]
    #[ignore = "requires the locked en-da vocabulary"]
    fn regression_prefer_clean_word_boundaries_over_embedded_punctuation() {
        let v = vocab();
        for (prefix, words) in [
            ("example.com", 151),
            ("99,123", 151),
            ("3,14", 151),
            ("https://a.co/a:b", 147),
        ] {
            let text = format!(
                "{prefix} {}{}",
                "in ".repeat(words),
                "uncharacteristicallylongwordwithoutspaces".repeat(3)
            );
            let tokens = v.encode(&text).unwrap();
            let upper = tokens[CONTENT - 1].end as usize;
            assert!(!text[upper..].starts_with(' '));
            let parts = encode(&v, &text, 0, true, &AtomicBool::new(false), &mut 0).unwrap();
            assert_eq!(
                parts[0].range.end,
                text[..upper].rfind(' ').unwrap(),
                "{prefix}"
            );
            assert_eq!(parts[1].boundary, Boundary::Whitespace);
            assert_eq!(parts[1].range.start, parts[0].range.end + 1);
        }
    }

    #[test]
    fn no_gap_protects_numbers_and_hosts() {
        for text in [
            "3.14",
            "1,000",
            "12:30",
            "example.com",
            "www.a.com/q?id=1",
            "test@example.com",
        ] {
            let tokens = (0..text.len() as u32)
                .map(|start| Token {
                    id: 1,
                    start,
                    end: start + 1,
                })
                .collect::<Vec<_>>();
            assert!(
                !cuts(text, &tokens)
                    .iter()
                    .any(|cut| cut.kind == Boundary::Punctuation),
                "{text}"
            );
        }
    }

    #[test]
    fn regression_punctuation_with_gap_keeps_its_rank() {
        let text = "End. one two long";
        let tokens = (0..text.len() as u32)
            .map(|start| Token {
                id: 1,
                start,
                end: start + 1,
            })
            .collect::<Vec<_>>();
        let list = cuts(text, &tokens);
        let chosen = choose(&list, 14, text.len()).unwrap();
        assert_eq!((chosen.end, chosen.next), (4, 5));
        let exact = choose(&list, 12, text.len()).unwrap();
        assert_eq!((exact.end, exact.next), (12, 13));
    }

    #[test]
    #[ignore = "requires the locked en-da vocabulary"]
    fn exact_anchor_and_original_gaps() {
        let v = vocab();
        let cancel = AtomicBool::new(false);
        for gap in [" ", "  ", "\u{a0}"] {
            let text = format!("{}{gap}the city", "in ".repeat(159).trim_end());
            let mut width = 0;
            let parts = encode(&v, &text, 0, true, &cancel, &mut width).unwrap();
            assert_eq!(width, 162);
            assert_eq!(parts.len(), 2);
            assert_eq!(parts[0].range, 0..476);
            assert_eq!(parts[1].range.start, 476 + gap.len());
            assert_eq!(parts[1].boundary, Boundary::Whitespace);
            assert_eq!(
                [parts[0].segment.ids.len(), parts[1].segment.ids.len()],
                [160, 3]
            );
            assert_eq!(
                format!(
                    "{}{gap}{}",
                    &text[parts[0].range.clone()],
                    &text[parts[1].range.clone()]
                ),
                text
            );
        }
        for n in [127, 128, 129, 135, 159, 160, 161, 256, 1025] {
            let text = "in ".repeat(n - 1);
            let mut width = 0;
            let parts = encode(&v, &text, 0, true, &cancel, &mut width).unwrap();
            assert_eq!(width, n);
            assert_eq!(parts.len() == 1, n <= 160);
            assert!(parts.iter().all(|p| p.segment.ids.len() <= 160));
            assert_eq!(
                encode(&v, &text, 0, false, &cancel, &mut width).is_ok(),
                n <= 160
            );
        }
        for text in [
            "a".repeat(2048),
            "a".repeat(4096),
            "e\u{301}👩🏽‍🚀__source__".repeat(100),
        ] {
            let tokens = v.encode(&text).unwrap();
            let mut total = 0;
            let parts = split(&text, &tokens, 0, v.eos, &cancel, |s| {
                total += s.len();
                v.encode(s)
            })
            .unwrap();
            assert!(total <= 8 * text.len());
            assert!(parts[0].range.end <= tokens[158].end as usize);
            assert_eq!(
                parts
                    .iter()
                    .map(|p| &text[p.range.clone()])
                    .collect::<String>(),
                text
            );
            assert!(
                parts
                    .iter()
                    .all(|p| p.segment.ids.len() <= 160 && !p.range.is_empty())
            );
        }
    }

    #[test]
    fn bounded_retries_and_unsafe_cuts() {
        let cancel = AtomicBool::new(false);
        let text = "x".repeat(256);
        let tokens: Vec<_> = (0..256)
            .map(|i| Token {
                id: 1,
                start: i,
                end: i + 1,
            })
            .collect();
        let mut tries = 0;
        assert!(matches!(
            split(&text, &tokens, 0, 0, &cancel, |s| {
                tries += 1;
                assert_eq!(s.len(), 160 - tries);
                Ok((0..160)
                    .map(|i| Token {
                        id: 1,
                        start: i,
                        end: i + 1,
                    })
                    .collect())
            }),
            Err(Error::ResourceLimit("rewrap attempts"))
        ));
        assert_eq!(tries, 8);
        let zero: Vec<_> = (0..200)
            .map(|_| Token {
                id: 1,
                start: 0,
                end: 0,
            })
            .collect();
        assert!(matches!(
            split("🎵", &zero, 0, 0, &cancel, |_| panic!()),
            Err(Error::ResourceLimit(_))
        ));
        assert!(!safe('a', '\u{301}'));
        assert!(!safe('👩', '🏽'));
        assert!(!safe('\u{200d}', '🚀'));
        assert!(!safe('🇨', '🇳'));
        assert!(matches!(
            split(&text, &tokens, 0, 0, &AtomicBool::new(true), |_| panic!()),
            Err(Error::Cancelled)
        ));
    }
}
