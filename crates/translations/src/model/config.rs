use crate::Error::{self, Corrupt, Unsupported};
use std::collections::BTreeMap;

pub(super) struct Config {
    pub dim: usize,
    pub ffn: usize,
    pub layers: usize,
    pub src: usize,
    pub tgt: usize,
    pub tied_embeddings: bool,
    pub export: String,
}

// Marian writes a flat, bounded mapping, with dim-vocabs the only list of numbers.
// Never expand aliases or native YAML tags from an untrusted model.
pub(super) fn parse(text: &str) -> Result<Config, Error> {
    let mut fields = BTreeMap::new();
    let mut lines = text.lines();
    let mut sizes = Vec::new();
    while let Some(line) = lines.next() {
        let (key, value) = line.split_once(':').ok_or(Corrupt("config mapping"))?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || fields.insert(key, value.trim()).is_some()
        {
            return Err(Corrupt("config key"));
        }
        if key == "dim-vocabs" {
            if !value.trim().is_empty() {
                return Err(Unsupported("dim-vocabs"));
            }
            for _ in 0..2 {
                sizes.push(
                    lines
                        .next()
                        .and_then(|s| s.strip_prefix("  - "))
                        .and_then(|n| n.parse::<usize>().ok())
                        .ok_or(Corrupt("dim-vocabs"))?,
                );
            }
        }
    }
    // The pinned Marian fork also consults this spelling at inference time.
    if fields
        .get("transformer-train-positions")
        .is_some_and(|&value| value != "false")
    {
        return Err(Unsupported("transformer-train-positions"));
    }
    let get = |k: &'static str| fields.get(k).copied().ok_or(Corrupt(k));
    let number = |k| get(k)?.parse::<usize>().map_err(|_| Corrupt(k));
    let export = get("version")?
        .split_ascii_whitespace()
        .next()
        .ok_or(Corrupt("version"))?;
    let export = export.strip_suffix(';').unwrap_or(export);
    let legacy = matches!(export, "v1.9.36" | "v1.9.56");
    let old_transformer = legacy || export == "v1.10.25";
    for (key, value) in [
        ("type", "transformer"),
        ("dec-cell", "ssru"),
        ("transformer-decoder-autoreg", "rnn"),
        ("enc-depth", "6"),
        ("transformer-heads", "8"),
        ("transformer-ffn-depth", "2"),
        ("transformer-ffn-activation", "relu"),
        ("transformer-preprocess", "\"\""),
        ("transformer-postprocess", "dan"),
        ("transformer-postprocess-emb", "d"),
        ("transformer-train-position-embeddings", "false"),
        ("transformer-no-projection", "false"),
        ("transformer-pool", "false"),
        ("transformer-tied-layers", "[]"),
        ("tied-embeddings-src", "false"),
        ("right-left", "false"),
        ("ulr", "false"),
        ("lemma-dim-emb", "0"),
        ("input-types", "[]"),
        ("layer-normalization", "false"),
    ] {
        if get(key)? != value {
            return Err(Unsupported(key));
        }
    }
    // Older exporters omitted these defaults. Always check explicit values.
    for (key, value, optional) in [
        ("transformer-postprocess-top", "\"\"", export == "v1.9.36"),
        ("output-omit-bias", "false", export == "v1.9.36"),
        ("transformer-rnn-projection", "false", old_transformer),
        ("transformer-no-bias", "false", old_transformer),
        ("transformer-no-affine", "false", old_transformer),
        ("transformer-decoder-dim-ffn", "0", old_transformer),
        ("transformer-decoder-ffn-depth", "0", old_transformer),
        ("factors-dim-emb", "0", legacy),
    ] {
        if (!optional || fields.contains_key(key)) && get(key)? != value {
            return Err(Unsupported(key));
        }
    }
    let (dim, ffn, layers) = (
        number("dim-emb")?,
        number("transformer-dim-ffn")?,
        number("dec-depth")?,
    );
    if !matches!(
        (dim, ffn, layers),
        (384, 1536, 4) | (256, 1536, 2) | (512, 2048, 2) | (512, 1536, 5)
    ) {
        return Err(Unsupported("network shape"));
    }
    let tied_embeddings = match (get("tied-embeddings-all")?, get("tied-embeddings")?) {
        ("true", "false") => true,
        ("false", "true") => false,
        _ => return Err(Unsupported("embedding tying")),
    };
    if sizes.len() != 2
        || !sizes.iter().all(|s| matches!(s, 16000 | 32000 | 64000))
        || (tied_embeddings && sizes[0] != sizes[1])
    {
        return Err(Unsupported("vocabulary size"));
    }
    Ok(Config {
        dim,
        ffn,
        layers,
        src: sizes[0],
        tgt: sizes[1],
        tied_embeddings,
        export: export.into(),
    })
}

#[test]
fn reject_learned_position_override() {
    assert!(matches!(
        parse("transformer-train-positions: true"),
        Err(Unsupported("transformer-train-positions"))
    ));
}

#[test]
fn old_nynorsk_defaults_do_not_override_explicit_settings() {
    let text = r#"version: v1.9.36 c9a2dcce
type: transformer
dec-cell: ssru
transformer-decoder-autoreg: rnn
enc-depth: 6
transformer-heads: 8
transformer-ffn-depth: 2
transformer-ffn-activation: relu
transformer-preprocess: ""
transformer-postprocess: dan
transformer-postprocess-emb: d
transformer-train-position-embeddings: false
transformer-no-projection: false
transformer-pool: false
transformer-tied-layers: []
tied-embeddings-src: false
right-left: false
ulr: false
lemma-dim-emb: 0
input-types: []
layer-normalization: false
dim-emb: 256
transformer-dim-ffn: 1536
dec-depth: 2
tied-embeddings-all: true
tied-embeddings: false
dim-vocabs:
  - 16000
  - 16000
"#;
    let config = parse(text).unwrap();
    assert_eq!((config.src, config.tgt, config.layers), (16000, 16000, 2));
    let later = text.replace("v1.9.36", "v1.10.25;")
        + "output-omit-bias: false\ntransformer-postprocess-top: \"\"\n";
    assert!(parse(&later).is_err());
    let later = later + "factors-dim-emb: 0\n";
    assert_eq!(parse(&later).unwrap().export, "v1.10.25");
    assert!(parse(&(later + "transformer-no-bias: true")).is_err());
    for field in [
        "transformer-postprocess-top: n",
        "output-omit-bias: true",
        "transformer-rnn-projection: true",
    ] {
        assert!(matches!(
            parse(&format!("{text}{field}")),
            Err(Unsupported(_))
        ));
    }
    for (from, to) in [
        ("v1.9.36", "v1.9.56"),
        ("v1.9.36", "v1.12.14"),
        ("16000", "15999"),
        ("dec-depth: 2", "dec-depth: 5"),
    ] {
        assert!(parse(&text.replace(from, to)).is_err());
    }
}
