use serde_json::Value;
use std::path::Path;
use translations::{Error, GenerationMode, Model, StopReason, Translator};

fn load(name: &str) -> Model {
    Model::from_dir(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../references/models")
            .join(name),
    )
    .unwrap()
}

#[test]
#[ignore = "requires the pinned es-en set"]
fn spanish_requests() {
    let mut session = load("es-en")
        .translator_with_mode(GenerationMode::Mozilla)
        .unwrap();
    let expected = include_str!("fixtures/es-en.expected.jsonl").lines();
    for (index, (row, refline)) in include_str!("fixtures/es.jsonl")
        .lines()
        .zip(expected)
        .enumerate()
    {
        let sample: Value = serde_json::from_str(row).unwrap();
        let expected: Value = serde_json::from_str(refline).unwrap();
        let input = sample["input"].as_str().unwrap();
        let result = session.translate_detailed(input).unwrap();
        assert_eq!(result.text, sample["output"], "request {index}");
        let stops: Vec<String> = result.stops.iter().map(|s| format!("{s:?}")).collect();
        assert_eq!(
            serde_json::json!(stops),
            expected["stop"][0],
            "stops {index}"
        );
        match session.translate(input) {
            Ok(s) => {
                assert!(!result.stops.contains(&StopReason::LengthLimit));
                assert_eq!(s, result.text)
            }
            Err(Error::OutputLimit) => assert!(result.stops.contains(&StopReason::LengthLimit)),
            Err(e) => panic!("{index}: {e}"),
        }
    }
}

#[test]
#[ignore = "requires the pinned es-en set"]
fn reuse_and_failure() {
    let mut a = load("es-en").translator().unwrap();
    let hello = "Hola, mundo.";
    assert_eq!(a.translate(hello).unwrap(), "Hi, world.");
    assert_eq!(
        a.translate("Esta es una prueba de traducción.").unwrap(),
        "This is a translation test."
    );
    assert!(matches!(
        a.translate(&"a".repeat((1 << 20) + 1)),
        Err(Error::ResourceLimit(_))
    ));
    assert_eq!(
        a.translate("__source__ hola __target__").unwrap(),
        "snattling it snattling"
    );
    for (text, expected) in [
        ("__source__ __source__", StopReason::LengthLimit),
        ("__source__ __target__ __target__", StopReason::Repetition),
    ] {
        let partial = a.translate_detailed(text).unwrap();
        assert_eq!(partial.stops, [expected]);
        assert!(!partial.text.is_empty());
        assert!(matches!(a.translate(text), Err(Error::OutputLimit)));
    }
    assert_eq!(
        a.translate("la la la la la la").unwrap(),
        "la la la la la la"
    );
    assert_eq!(a.translate(hello).unwrap(), "Hi, world.");
}

#[test]
#[ignore = "requires the pinned zh-en-android and en-zh sets"]
fn guarded_translation_completes_a_cutoff_and_stops_a_loop() {
    let zh = load("zh-en-android");
    let sentence = "经济产业省回应称，苹果推迟发布报告“非常令人遗憾”。";
    let original = zh
        .translator_with_mode(GenerationMode::Mozilla)
        .unwrap()
        .translate_detailed(sentence)
        .unwrap();
    assert_eq!(original.stops, [StopReason::LengthLimit]);
    let mut session = zh.translator().unwrap();
    assert_eq!(
        session.translate(sentence).unwrap(),
        original.text + " report."
    );
    let mut en = Translator::from_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../references/models/en-zh"),
    )
    .unwrap();
    let loop_text = "Hello, 世界.";
    let partial = en.translate_detailed(loop_text).unwrap();
    assert_eq!(partial.stops, [StopReason::Repetition]);
    assert!(matches!(en.translate(loop_text), Err(Error::OutputLimit)));
}

#[test]
#[ignore = "requires all six pinned sets"]
fn compatibility() {
    let mut android = None;
    for name in ["da-en", "en-zh", "zh-en-android", "zh-en-desktop", "tr-en"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../references/models")
            .join(name);
        let model = Model::from_bytes(translations::ModelBytes::from_dir(path).unwrap()).unwrap();
        assert_eq!(model.info().shared, name != "en-zh");
        let mut session = model.translator_with_mode(GenerationMode::Mozilla).unwrap();
        drop(model);
        let cases = std::fs::read_to_string(format!("tests/fixtures/{name}.jsonl")).unwrap();
        let expected =
            std::fs::read_to_string(format!("tests/fixtures/{name}.expected.jsonl")).unwrap();
        for _ in 0..2 {
            for (row, record) in cases.lines().zip(expected.lines()) {
                let row: Value = serde_json::from_str(row).unwrap();
                let record: Value = serde_json::from_str(record).unwrap();
                let y = session
                    .translate_detailed(row["input"].as_str().unwrap())
                    .unwrap();
                assert_eq!(y.text, row["output"], "{name}");
                let stops: Vec<_> = y.stops.iter().map(|v| format!("{v:?}")).collect();
                assert_eq!(serde_json::json!(stops), record["stop"][0]);
            }
        }
        if name == "zh-en-android" {
            android = Some(session)
        } else if name == "zh-en-desktop" {
            assert_eq!(session.translate("你好，世界。").unwrap(), "Hello, world.");
            assert_eq!(
                android.take().unwrap().translate("你好，世界。").unwrap(),
                "Hello, the world."
            );
        }
    }
}

#[test]
#[ignore = "requires the pinned es-en set"]
fn batch_cancel_and_isolation() {
    use std::sync::atomic::AtomicBool;
    let model = load("es-en");
    let mut s = model.translator().unwrap();
    assert!(s.translate_batch(&[]).unwrap().is_empty());
    let texts = ["Hola, mundo.", "", "Esta es una prueba de traducción."];
    let result = s.translate_batch(&texts).unwrap();
    assert_eq!(result, ["Hi, world.", "", "This is a translation test."]);
    assert!(
        matches!(s.translate_batch(&["","__source__ __target__ __target__"]),Err(Error::Batch{index:1,source}) if matches!(*source,Error::OutputLimit))
    );
    let signal = AtomicBool::new(true);
    assert!(matches!(
        s.translate_cancellable("Hola, mundo.", &signal),
        Err(Error::Cancelled)
    ));
    let mut second = model.translator().unwrap();
    drop(model);
    std::thread::scope(|pool| {
        let handle = pool.spawn(|| second.translate_batch(&texts).unwrap());
        assert_eq!(s.translate_batch(&texts).unwrap(), result);
        assert_eq!(handle.join().unwrap(), result);
    });
}
