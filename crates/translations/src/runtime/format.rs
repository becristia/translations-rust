use super::pivot::{Boundary, PivotOptions, Spacing, TextFormat};
use crate::tokenizer::rewrap::{embedded, punctuation};

#[derive(Default)]
pub(super) struct Evidence {
    pub before: Option<char>,
    pub after: Option<char>,
    pub whitespace: String,
    embedded: bool,
}

impl Evidence {
    pub fn at(source: &str, end: usize, start: usize) -> Self {
        let left = source[..end].trim_end().len();
        let right = source.len() - source[start..].trim_start().len();
        let after = source[right..].chars().next();
        Self {
            before: source[..left].chars().next_back(),
            after,
            embedded: left == right && after.is_some_and(|c| embedded(&source[..left], c)),
            whitespace: source[left..right].to_owned(),
        }
    }

    fn connected(&self) -> bool {
        let (Some(a), Some(b)) = (self.before, self.after) else {
            return true;
        };
        let connector = |c| "-/@.:_".contains(c);
        self.embedded
            || (a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric())
            || (a.is_numeric() && b.is_numeric())
            || connector(a)
            || connector(b)
    }
}

fn ordinary(gap: &str, options: PivotOptions) -> bool {
    gap.chars()
        .all(|c| c == ' ' || (options.sentence_nbsp && c == '\u{a0}'))
}

/// Only resolve ordinary spacing between two visible pieces. Runs of empty
/// outputs keep their original outer margins and all structural whitespace.
pub(super) struct Composer {
    options: PivotOptions,
    text: String,
    visible: bool,
    space: bool,
    skipped: bool,
    sentence: bool,
}

impl Composer {
    pub fn new(options: PivotOptions) -> Self {
        Self {
            options,
            text: String::new(),
            visible: false,
            space: false,
            skipped: false,
            sentence: false,
        }
    }

    pub fn push(&mut self, gap: &str, kind: Boundary, evidence: &Evidence, piece: &str) {
        let opts = self.options;
        if opts.format == TextFormat::Faithful || opts.target == Spacing::Preserve {
            self.text.push_str(gap);
        } else if !self.visible && !self.skipped {
            // Only the very first gap is the original leading margin.
            self.text.push_str(gap);
            self.skipped = piece.is_empty();
        } else if piece.is_empty() || self.skipped {
            self.sentence |= kind == Boundary::Sentence;
            if ordinary(gap, opts) {
                self.space |= !gap.is_empty();
            } else {
                self.text.push_str(gap);
                self.space = false;
            }
            if piece.is_empty() {
                self.skipped = true;
                return;
            }
            // Neither a forced cut nor a punctuation cut proves anything
            // about two pieces that were not adjacent in the source.
            let spaced = if self.sentence {
                opts.target == Spacing::Space
            } else {
                self.space
            };
            if self.visible
                && spaced
                && !self.text.ends_with(char::is_whitespace)
                && !piece.starts_with(char::is_whitespace)
            {
                self.text.push(' ');
            }
            self.space = false;
            self.skipped = false;
            self.sentence = false;
        } else {
            let join = separator(opts, kind, evidence, gap, &self.text, piece);
            self.text.push_str(join);
        }
        self.visible |= !piece.is_empty();
        self.text.push_str(piece);
    }

    pub fn finish(mut self, tail: &str) -> String {
        self.text.push_str(tail);
        self.text
    }
}

pub(super) fn separator<'a>(
    options: PivotOptions,
    boundary: Boundary,
    evidence: &'a Evidence,
    gap: &'a str,
    left: &str,
    right: &str,
) -> &'a str {
    if options.format == TextFormat::Faithful || options.target == Spacing::Preserve {
        return gap;
    }
    let (Some(a), Some(b)) = (left.chars().next_back(), right.chars().next()) else {
        return gap;
    };
    let spaced = options.target == Spacing::Space;
    if a.is_whitespace() || b.is_whitespace() {
        return gap;
    }
    if boundary == Boundary::Forced
        && gap.is_empty()
        && !evidence.whitespace.is_empty()
        && (spaced || !ordinary(&evidence.whitespace, options))
    {
        return &evidence.whitespace;
    }
    match boundary {
        Boundary::Sentence if ordinary(gap, options) => {
            if !spaced {
                ""
            } else if gap.is_empty() || gap.contains('\u{a0}') {
                " "
            } else {
                gap
            }
        }
        Boundary::Forced
            if gap.is_empty()
                && options.source == Spacing::Compact
                && spaced
                && !evidence.connected()
                && (a.is_alphanumeric() || ")]}»”’」』】）〉》'\"".contains(a))
                && (b.is_alphanumeric() || "([{«“‘「『【（〈《'\"".contains(b)) =>
        {
            " "
        }
        Boundary::Punctuation
            if gap.is_empty()
                && spaced
                && punctuation(a)
                && b.is_alphanumeric()
                && !evidence.connected() =>
        {
            " "
        }
        _ => gap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regression_decimal_comma_is_not_a_clause_break() {
        let opts = PivotOptions {
            target: Spacing::Space,
            ..Default::default()
        };
        assert_eq!(
            separator(
                opts,
                Boundary::Punctuation,
                &Evidence::at("1,000", 2, 2),
                "",
                "1,",
                "000"
            ),
            ""
        );
    }

    #[test]
    fn natural_only_changes_proven_boundaries() {
        use Boundary::*;
        let opts = PivotOptions {
            source: Spacing::Compact,
            target: Spacing::Space,
            ..Default::default()
        };
        let han = Evidence::at("经济部", 6, 6);
        assert_eq!(
            separator(
                opts,
                Sentence,
                &han,
                "",
                "It rained today.",
                "Please bring an umbrella."
            ),
            " "
        );
        assert_eq!(
            separator(opts, Forced, &han, "", "Economy", "announced"),
            " "
        );
        assert_eq!(
            separator(opts, Character, &han, "", "inter", "national"),
            ""
        );
        assert_eq!(
            separator(
                opts,
                Punctuation,
                &Evidence::at("a,b", 2, 2),
                "",
                "left,",
                "right"
            ),
            " "
        );
        for (text, pos) in [
            ("international", 5),
            ("a-b", 2),
            ("a/b", 2),
            ("a@b", 2),
            ("a.b", 2),
            ("a_b", 2),
            ("1234", 2),
        ] {
            assert_eq!(
                separator(
                    opts,
                    Forced,
                    &Evidence::at(text, pos, pos),
                    "",
                    "left",
                    "right"
                ),
                ""
            );
        }
        assert_eq!(
            separator(
                opts,
                Forced,
                &Evidence::at("in  the", 2, 2),
                "",
                "in",
                "the"
            ),
            "  "
        );
        let compact = PivotOptions {
            target: Spacing::Compact,
            ..opts
        };
        for gap in ["\n  ", "\t", "\u{a0}", "\r\n"] {
            assert_eq!(separator(compact, Sentence, &han, gap, "有。", "好"), gap);
        }
        assert_eq!(separator(compact, Sentence, &han, "  ", "有。", "好"), "");
        assert_eq!(
            separator(
                PivotOptions {
                    sentence_nbsp: true,
                    ..compact
                },
                Sentence,
                &han,
                "\u{a0}",
                "有。",
                "好"
            ),
            ""
        );
        // Forced split must never double edge whitespace, clobber structural gap,
        // or inject ordinary ASCII spaces into Compact targets.
        let space_ev = Evidence::at("in the", 2, 2);
        assert_eq!(separator(opts, Forced, &space_ev, "", "in ", "the"), "");
        assert_eq!(separator(opts, Forced, &space_ev, "\n", "in", "the"), "\n");
        assert_eq!(
            separator(compact, Forced, &space_ev, "", "你好", "世界"),
            ""
        );
        assert_eq!(
            separator(
                compact,
                Forced,
                &Evidence::at("a\tb", 1, 1),
                "",
                "你好",
                "世界"
            ),
            "\t"
        );
    }
}
