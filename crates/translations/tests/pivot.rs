use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use translations::{
    Error, GenerationMode, Model, PivotError, PivotFailure, PivotOptions, Spacing, TextFormat,
    from_pivot, pivot, pivot_detailed, to_pivot,
};

const ZH: &str = "zh-en--cjk_retrain_base-memory_cNY_yaJCStGwnTeXgW8A5w";
const JA: &str = "en-ja--llmaat_finetune10M_qe8_f2_ApiGGQIwTKuF9i_k3n9Q2Q";
fn model(key: &str, mapped: bool) -> Model {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../references/compat/models")
        .join(key);
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    if mapped {
        // SAFETY: locked local reference files stay immutable during testing.
        return unsafe { Model::from_mapped_dir(path) }.unwrap();
    }
    assert!(!mapped);
    Model::from_dir(path).unwrap()
}

#[test]
#[ignore = "requires locked zh-en and en-ja"]
fn handoff_survives_session_release_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let opts = PivotOptions {
        source: Spacing::Compact,
        target: Spacing::Compact,
        format: TextFormat::Faithful,
        sentence_nbsp: false,
    };
    let texts = ["明天见。后天好吗？", "   ", ""];
    let mut backends = vec![false];
    if cfg!(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    )) {
        backends.push(true);
    }
    for mapped in backends {
        let mut b = model(JA, mapped)
            .translator_with_mode(GenerationMode::Mozilla)
            .unwrap();
        let batch = {
            let mut a = model(ZH, mapped)
                .translator_with_mode(GenerationMode::Mozilla)
                .unwrap();
            to_pivot(&mut a, &texts, &cancel).unwrap()
        };
        let result = from_pivot(&mut b, batch, opts, &cancel).unwrap();
        assert_eq!(result[0].text, "また明日ね。翌日、いい?");
        assert_eq!(result[0].segments.len(), 2);
        assert_eq!(result[0].source_ranges, [0..12, 12..27]);
        assert_eq!(result[0].english_ranges, [0..17, 17..37]);
        assert!(
            result[1..]
                .iter()
                .all(|row| row.complete() && row.text.is_empty())
        );
        let mut a = model(ZH, mapped)
            .translator_with_mode(GenerationMode::Mozilla)
            .unwrap();
        let batch = to_pivot(&mut a, &texts, &cancel).unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            from_pivot(&mut b, batch, opts, &cancel),
            Err(PivotError::Shared(Error::Cancelled))
        ));
        cancel.store(false, Ordering::Relaxed);
        assert_eq!(
            pivot_detailed(&mut a, &mut b, &texts, opts, &cancel).unwrap(),
            result
        );
        assert_eq!(
            pivot(&mut a, &mut b, &texts, opts, &cancel).unwrap()[0],
            result[0].text
        );
    }
}

#[test]
#[ignore = "requires locked zh-en and en-ja"]
fn input_and_batch_limits() {
    let mut a = model(ZH, false).translator().unwrap();
    let mut b = model(JA, false).translator().unwrap();
    let opts = PivotOptions::default();
    let cancel = AtomicBool::new(false);
    let large = vec![b' '; (1 << 20) + 1];
    let texts: &[&[u8]] = &[b"", b"\xff", &large, "明天见。".as_bytes()];
    let out = pivot_detailed(&mut a, &mut b, texts, opts, &cancel).unwrap();
    assert_eq!(out[1].issue.unwrap().reason, PivotFailure::InvalidUtf8);
    assert_eq!(out[2].issue.unwrap().reason, PivotFailure::ResourceLimit);
    assert!(out[3].complete());
    assert!(
        matches!(pivot(&mut a,&mut b,texts,opts,&cancel),Err(PivotError::Input(e)) if e.input==1)
    );
    assert!(
        pivot(&mut a, &mut b, &[] as &[&str], opts, &cancel)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        pivot(&mut a, &mut b, &vec![""; 4096], opts, &cancel)
            .unwrap()
            .len(),
        4096
    );
    assert!(matches!(
        to_pivot(&mut a, &vec![""; 4097], &cancel),
        Err(PivotError::Shared(Error::ResourceLimit(_)))
    ));
    let spaces = &large[..1 << 20];
    assert!(to_pivot(&mut a, &[spaces], &cancel).is_ok());
    assert!(matches!(
        to_pivot(&mut a, &[spaces, b" "], &cancel),
        Err(PivotError::Shared(Error::ResourceLimit(_)))
    ));
    let many = "a\n".repeat(4097);
    let out = pivot_detailed(&mut a, &mut b, &[many.as_str(), ""], opts, &cancel).unwrap();
    assert_eq!(out[0].issue.unwrap().reason, PivotFailure::ResourceLimit);
    assert!(out[1].complete());
    assert!(matches!(
        to_pivot(&mut a, &[&many[..8192], "x"], &cancel),
        Err(PivotError::Shared(Error::ResourceLimit(_)))
    ));
}

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "macos", target_os = "android", target_env = "ohos")
))]
#[test]
#[ignore = "requires the fixed es-en install"]
fn mapped_session_survives_atomic_replacement_and_refuses_truncation() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/models/es-en");
    let root = std::env::temp_dir().join(format!("translations-install-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let name = "model.esen.intgemm.alphas.bin";
    for file in [name, "lex.50.50.esen.s2t.bin", "vocab.esen.spm"] {
        std::fs::copy(path.join(file), root.join(file)).unwrap();
    }
    // SAFETY: only the directory entry is replaced. The old inode has no
    // writers and remains live via the model's open handle.
    let mut session = unsafe { Model::from_mapped_dir(&root) }
        .unwrap()
        .translator()
        .unwrap();
    let replacement = root.join("replacement");
    std::fs::write(&replacement, [0u8; 3]).unwrap();
    std::fs::rename(&replacement, root.join(name)).unwrap();
    assert_eq!(session.translate("Hola, mundo.").unwrap(), "Hi, world.");
    // SAFETY: the replacement is another immutable test file.
    assert!(matches!(
        unsafe { Model::from_mapped_dir(&root) },
        Err(Error::Corrupt(_))
    ));
    drop(session);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "diagnostics")]
#[test]
#[ignore = "requires the locked es-en and en-da models"]
fn exact_32_token_batches_and_mid_decode_cancel() {
    let mut a = model("es-en--retrain_hr_HbNjJ60BTwmVTbhfFxuduA", false)
        .translator_with_mode(GenerationMode::Mozilla)
        .unwrap();
    let mut b = model("en-da--spring-2024_XUm0Ij8WSfabkKeKA_Xv_g", false)
        .translator_with_mode(GenerationMode::Mozilla)
        .unwrap();
    let cancel = AtomicBool::new(false);
    let opts = PivotOptions {
        format: TextFormat::Faithful,
        ..Default::default()
    };
    let text = "la ".repeat(31);
    for n in [31usize, 32, 33, 97] {
        let texts = vec![text.as_str(); n];
        let trace =
            translations::diagnostics::pivot(&mut a, &mut b, &texts, opts, &cancel).unwrap();
        assert_eq!(trace.results.len(), n);
        assert_eq!(trace.first.tokens.widths, vec![32; n.div_ceil(32)]);
        assert!(
            trace
                .first
                .tokens
                .batches
                .iter()
                .flatten()
                .copied()
                .eq((0..n).map(|i| (i, 0)))
        );
        for leg in [&trace.first, &trace.second] {
            assert!(
                leg.tokens
                    .widths
                    .iter()
                    .zip(&leg.tokens.batches)
                    .all(|(w, rows)| w * rows.len() <= 1024)
            );
        }
        for (index, row) in trace.results.iter().enumerate() {
            let problem = row.issue.unwrap();
            assert_eq!(problem.input, index);
            assert_eq!((problem.hop, problem.segment), (1, Some(0)));
            assert_eq!(
                problem.reason,
                PivotFailure::OutputLimit(translations::StopReason::LengthLimit)
            );
            assert_eq!(row.status, translations::PivotStatus::Partial);
            assert_eq!(row.text, trace.results[0].text);
            assert_eq!(row.segments, trace.results[0].segments);
            assert_eq!(row.first_stops, [translations::StopReason::LengthLimit]);
            assert_eq!(row.second_stops, [translations::StopReason::LengthLimit]);
        }
    }
    let before = pivot(&mut a, &mut b, &["Hola."], opts, &cancel).unwrap();
    std::thread::scope(|scope| {
        let handoff = to_pivot(&mut a, &vec![text.as_str(); 97], &cancel).unwrap();
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            cancel.store(true, Ordering::Release);
        });
        assert!(matches!(
            from_pivot(&mut b, handoff, opts, &cancel),
            Err(PivotError::Shared(Error::Cancelled))
        ));
    });
    cancel.store(false, Ordering::Relaxed);
    assert_eq!(
        pivot(&mut a, &mut b, &["Hola."], opts, &cancel).unwrap(),
        before
    );
}
