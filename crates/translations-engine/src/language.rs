use crate::{Code, Result, Stage, error};
use translations::Spacing;

// Only listed regions and default scripts may be dropped.
const TAGS: &[(&str, &str, &str)] = &[
    ("af", "latn", "za"),
    ("ar", "arab", "sa eg ae ma dz iq jo kw qa"),
    ("az", "latn", "az"),
    ("be", "cyrl", "by"),
    ("bg", "cyrl", "bg"),
    ("bn", "beng", "bd in"),
    ("bs", "latn", "ba"),
    ("ca", "latn", "es"),
    ("cs", "latn", "cz"),
    ("da", "latn", "dk"),
    ("de", "latn", "de at ch"),
    ("el", "grek", "gr"),
    ("en", "latn", "us gb au ca nz in sg ie za ph hk"),
    ("es", "latn", "es mx ar us 419 co cl pe ve"),
    ("et", "latn", "ee"),
    ("eu", "latn", "es"),
    ("fa", "arab", "ir"),
    ("fi", "latn", "fi"),
    ("fr", "latn", "fr ca ch be lu mc"),
    ("gl", "latn", "es"),
    ("gu", "gujr", "in"),
    ("hbs", "", ""),
    ("he", "hebr", "il"),
    ("hi", "deva", "in"),
    ("hr", "latn", "hr"),
    ("hu", "latn", "hu"),
    ("id", "latn", "id"),
    ("is", "latn", "is"),
    ("it", "latn", "it ch"),
    ("ja", "jpan", "jp"),
    ("kn", "knda", "in"),
    ("ko", "kore", "kr"),
    ("lt", "latn", "lt"),
    ("lv", "latn", "lv"),
    ("ml", "mlym", "in"),
    ("mr", "deva", "in"),
    ("ms", "latn", "my"),
    ("nb", "latn", "no"),
    ("nl", "latn", "nl be"),
    ("nn", "latn", "no"),
    ("no", "latn", "no"),
    ("pl", "latn", "pl"),
    ("pt", "latn", "pt br ao mz"),
    ("ro", "latn", "ro"),
    ("ru", "cyrl", "ru"),
    ("sk", "latn", "sk"),
    ("sl", "latn", "si"),
    ("sq", "latn", "al"),
    ("sr", "cyrl", "rs"),
    ("sv", "latn", "se"),
    ("ta", "taml", "in lk"),
    ("te", "telu", "in"),
    ("th", "thai", "th"),
    ("tl", "latn", "ph"),
    ("tr", "latn", "tr"),
    ("ug", "arab", "cn"),
    ("uk", "cyrl", "ua"),
    ("ur", "arab", "pk"),
    ("vi", "latn", "vn"),
    ("zh", "hans", "cn sg tw hk mo"),
];
// Controlled BCP-47 legacy/OS aliases mapped to canonical Mozilla codes.
fn alias(base: &str) -> &str {
    match base {
        "iw" => "he",
        "in" => "id",
        "fil" => "tl",
        _ => base,
    }
}
pub fn normalize(raw: &str) -> Result<&'static str> {
    if raw.is_empty() || raw.len() > 255 || !raw.is_ascii() {
        return Err(error(Code::InvalidArgument, Stage::Resolve));
    }
    let tag = raw.to_ascii_lowercase().replace('_', "-");
    if tag
        .split('-')
        .any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(error(Code::InvalidArgument, Stage::Resolve));
    }
    let unsupported = || error(Code::UnsupportedLanguage, Stage::Resolve);
    let mut pieces = tag.split('-').peekable();
    let base = alias(pieces.next().unwrap());
    let &(lang, script, regions) = TAGS.iter().find(|r| r.0 == base).ok_or_else(unsupported)?;
    let explicit = pieces.next_if(|s| s.len() == 4);
    let region = pieces.next();
    let region_ok = |r: &str| {
        regions.split_ascii_whitespace().any(|x| x == r)
            || (lang == "zh" && explicit.is_some() && matches!(r, "us" | "gb" | "ca" | "au" | "my"))
    };
    if pieces.next().is_some() || region.is_some_and(|r| !region_ok(r)) {
        return Err(unsupported());
    }
    if lang == "zh"
        && (explicit == Some("hant")
            || explicit.is_none() && matches!(region, Some("tw" | "hk" | "mo")))
    {
        return Ok("zh_hant");
    }
    if explicit.is_some_and(|s| s != script) {
        return Err(unsupported());
    }
    Ok(lang)
}
pub(super) fn spacing(lang: &str) -> Spacing {
    match lang {
        "zh" | "zh_hant" | "ja" => Spacing::Compact,
        "th" => Spacing::Preserve,
        code if TAGS.iter().any(|r| r.0 == code) => Spacing::Space,
        _ => Spacing::Preserve,
    }
}
