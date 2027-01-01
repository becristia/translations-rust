mod common;
use common::*;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
};
use translations::injection::with_token;
use translations_engine::*;

fn root() -> PathBuf {
    std::env::var_os("ENGINE_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../references/compat/models")
        })
}
fn real() -> TranslationEngine {
    let data = catalog("test-mobile", "");
    engine(&data, installs(&data, &root()))
}
#[test]
#[ignore = "requires locked Mac reference installs"]
fn dual_residency_and_results() {
    let data = catalog("test-mobile", "");
    let installed = installs(&data, &root());
    let mut configs = vec![EngineConfig::owned()];
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    // SAFETY: tests hold the fixed reference data read-only.
    configs.push(unsafe { EngineConfig::mapped() });
    for config in configs.drain(..) {
        let e = TranslationEngine::open(
            config,
            Inventory {
                catalog: &data,
                installed: installed.clone(),
            },
        )
        .unwrap();
        let p = plan(&e, &Options::new("zh-CN", "ja"));
        let c = Cancel::new();
        assert_eq!(
            e.preload(&p, &c).unwrap(),
            [Preload::Loaded, Preload::Loaded]
        );
        for _ in 0..20 {
            let r = e.translate(&p, "明天见。后天好吗？", &c).unwrap();
            assert!(r.complete());
            assert_eq!(r.text, "また明日ね。翌日、いい?");
            assert_eq!(r.second_stops, [StopReason::Eos, StopReason::Eos]);
        }
        let m = e.memory_stats();
        assert_eq!((m.loads, m.resident, m.cold_peak), (2, 2, 1));
        assert!(m.idle_sessions > 0);
        assert_eq!(
            e.preload(&p, &c).unwrap(),
            [Preload::Resident, Preload::Resident]
        );
        assert_eq!(e.unload(&p.legs[1].model.key.content), Release::Released);
        assert_eq!(
            e.preload(&p, &c).unwrap(),
            [Preload::Resident, Preload::Loaded]
        );
        let r = e.translate(&p, "明天见。后天好吗？", &c).unwrap();
        assert!(e.trim_memory(0).released > 0);
        e.close();
        e.close();
        assert_eq!(e.memory_stats().resident, 0);
        assert_eq!(r.text, "また明日ね。翌日、いい?");
    }
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn actual_simultaneous_cold_borrows() {
    let e = real();
    let p = plan(&e, &Options::new("es", "en"));
    let start = Arc::new(Barrier::new(16));
    thread::scope(|scope| {
        for _ in 0..16 {
            scope.spawn(|| {
                start.wait();
                assert_eq!(
                    e.translate(&p, "Hola, mundo.", &Cancel::new())
                        .unwrap()
                        .text,
                    "Hi, world."
                );
            });
        }
    });
    assert_eq!(e.memory_stats().loads, 1);
    let a = plan(&e, &Options::new("no", "en"));
    let b = plan(&e, &Options::new("nb", "en"));
    let other = plan(&e, &Options::new("ja", "zh"));
    let c = Cancel::new();
    thread::scope(|scope| {
        for p in [&a, &b, &other] {
            scope.spawn(|| e.preload(p, &c).unwrap());
        }
    });
    let stats = e.memory_stats();
    assert_eq!((stats.loads, stats.cold_peak), (4, 1));
    e.invalidate(Invalidate::Revoke(a.legs[0].model.key.clone()))
        .unwrap();
    assert_eq!(e.preload(&b, &c).unwrap(), [Preload::Resident]);
    assert_eq!(e.preload(&a, &c).unwrap_err().code, Code::StalePlan);
}
#[test]
#[ignore = "requires locked Mac reference installs"]
fn direct_alias_and_local_errors() {
    let e = real();
    let o = Options::new("es", "en");
    let p = plan(&e, &o);
    let c = Cancel::new();
    let text = "__source__ __target__ __target__";
    let err = e.translate(&p, text, &c).unwrap_err();
    assert_eq!(
        (err.code, err.input, err.hop, err.segment, err.stop),
        (
            Code::OutputLimit,
            Some(0),
            Some(1),
            Some(0),
            Some(StopReason::Repetition)
        )
    );
    let d = e.translate_detailed(&p, text, &c).unwrap();
    assert_eq!(d.status, Status::Partial);
    assert_eq!(d.text, "snalt snalt snalt");
    let mut legacy = o.clone();
    legacy.mode = GenerationMode::Mozilla;
    let m = plan(&e, &legacy);
    assert_eq!(m.format, TextFormat::Faithful);
    let raw = e.translate(&m, text, &c).unwrap();
    assert!(!raw.complete());
    for p in [p, plan(&e, &Options::new("es", "da"))] {
        let huge = vec![0u8; (1 << 20) + 1];
        let excess = "Hola.\n".repeat(4097);
        let inputs: [&[u8]; 6] = [b"Hola.", b" ", b"\xff", &huge, excess.as_bytes(), b"Hola."];
        let r = e.translate_batch_detailed(&p, &inputs, &c).unwrap();
        assert_eq!(r[0].text, r[5].text);
        assert!(r[1].complete() && r[1].text.is_empty());
        for (i, code) in [
            (2, Code::InvalidUtf8),
            (3, Code::ResourceLimit),
            (4, Code::ResourceLimit),
        ] {
            let err = r[i].error.as_ref().unwrap();
            assert_eq!((err.input, err.code), (Some(i), code));
        }
        let err = e.translate_batch(&p, &inputs, &c).unwrap_err();
        assert_eq!(err.input, Some(2));
        let blank = " ".repeat(1 << 19);
        assert_eq!(
            e.translate_batch_detailed(&p, &[blank.as_str(), &blank, "x"], &c)
                .unwrap_err()
                .code,
            Code::ResourceLimit
        );
        assert!(e.translate(&p, "Hola.", &c).unwrap().complete());
    }
}
#[test]
#[ignore = "requires locked Mac reference installs"]
fn isolated_subtitle_failures_at_public_entry() {
    let e = real();
    let p = plan(&e, &Options::new("es", "da"));
    let c = Cancel::new();
    for (hop, token, multi, code, status) in [
        (1, 1000, false, Code::OutputLimit, Status::Failed),
        (2, 1000, false, Code::OutputLimit, Status::Partial),
        (1, 0, false, Code::EmptyPivot, Status::Failed),
        (1, 0, true, Code::IncompletePivot, Status::Partial),
    ] {
        let single = if multi {
            "Hola.\nHola.\nHola."
        } else {
            "Hola."
        };
        let mut texts = vec!["Hola."; 20];
        texts[16] = single;
        let i = usize::from(multi);
        let err = with_token(hop, 1 + i, token, || e.translate(&p, single, &c)).unwrap_err();
        // EOS-only English is detected on re-encoding with the second vocabulary.
        let detection_hop = if token == 0 { 2 } else { hop as u8 };
        assert_eq!(
            (err.code, err.hop, err.segment),
            (code, Some(detection_hop), Some(i))
        );
        let one = with_token(hop, 1 + i, token, || e.translate_detailed(&p, single, &c)).unwrap();
        assert_eq!(one.status, status);
        let err = with_token(hop, 17 + i, token, || e.translate_batch(&p, &texts, &c)).unwrap_err();
        assert_eq!((err.code, err.input), (code, Some(16)));
        let rows = with_token(hop, 17 + i, token, || {
            e.translate_batch_detailed(&p, &texts, &c)
        })
        .unwrap();
        assert_eq!(rows.iter().filter(|r| r.complete()).count(), 19);
        assert_eq!(rows[16].status, status);
        assert_eq!(rows[16].error.as_ref().unwrap().code, code);
        if multi {
            assert_eq!(rows[16].skipped_empty, [1]);
            assert_eq!(
                rows[16]
                    .segments
                    .iter()
                    .map(|s| s.parent)
                    .collect::<Vec<_>>(),
                [0, 2]
            )
        }
        if status == Status::Failed {
            assert!(rows[16].second_stops.is_empty());
            assert!(rows[16].text.is_empty())
        }
    }
    assert_eq!(e.memory_stats().loads, 2)
}
#[test]
#[ignore = "requires locked Mac reference installs"]
fn failed_load_is_quarantined_and_new_install_recovers() {
    let data = catalog("test-mobile", "");
    let mut local = installs(&data, &root());
    let o = Options::new("hu", "en");
    let e = engine(&data, local.clone());
    let p = plan(&e, &o);
    let key = p.legs[0].model.key.content;
    let i = local.iter().position(|i| i.content == key).unwrap();
    let dir = local[i].directory.clone();
    local[i].directory = root().join("es-en--retrain_hr_HbNjJ60BTwmVTbhfFxuduA");
    local[i].generation += 1;
    e.update_inventory(&data, local.clone()).unwrap();
    let plan_bad = plan(&e, &o);
    let c = Cancel::new();
    let error = e.translate(&plan_bad, "Jó reggelt!", &c).unwrap_err();
    assert_eq!(
        (error.code, error.stage, error.hop),
        (Code::IntegrityError, Stage::Load, Some(1))
    );
    assert_eq!(error.packages, [key]);
    assert_eq!(e.memory_stats().loads, 1);
    let next = plan(&e, &o);
    assert_ne!(next.legs[0].model.key.content, key);
    assert_eq!(next.repair, [key]);
    local[i].directory = dir;
    local[i].generation += 1;
    e.update_inventory(&data, local).unwrap();
    let p = plan(&e, &o);
    assert_eq!(p.legs[0].model.key.content, key);
    assert!(e.translate(&p, "Jó reggelt!", &c).unwrap().complete());
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn no_install_serves_nb_and_plan_survives_unrelated_install() {
    let data = catalog("test-mobile", "");
    let cat = Catalog::parse(&data).unwrap();
    let no = cat
        .models()
        .find(|m| m.package().starts_with("no-en--") && m.approved)
        .unwrap();
    let nn = cat
        .models()
        .find(|m| m.package().starts_with("nn-en--"))
        .unwrap();
    assert!(!nn.approved);
    let mut d = vec![Installation::verified(
        no.key.content,
        1,
        root().join(no.package()),
    )];
    let e = engine(&data, d.clone());
    let p = plan(&e, &Options::new("nb-NO", "en"));
    let c = Cancel::new();
    let original = e.translate_detailed(&p, "God morgen.", &c).unwrap();
    assert_eq!(original.plan.legs[0].model.key.direction.0.as_ref(), "nb");
    assert_ne!(original.plan.legs[0].model.key, no.key);
    assert_eq!(p.legs[0].model.key.content, no.key.content);
    d.push(Installation::verified(
        nn.key.content,
        1,
        root().join(nn.package()),
    ));
    e.update_inventory(&data, d).unwrap();
    // Nightly installation is not an authorization grant.
    assert_eq!(
        e.resolve(&Options::new("nn", "en")).unwrap_err().code,
        Code::ModelNotAllowed
    );
    e.invalidate(Invalidate::Revoke(no.key.clone())).unwrap();
    let again = e.translate_detailed(&p, "God morgen.", &c).unwrap();
    assert_eq!(original.detail, again.detail);
    assert_eq!(e.memory_stats().loads, 1);
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn resolved_plan_keeps_both_installations_during_reload() {
    let data = catalog("test-mobile", "");
    let mut d = installs(&data, &root());
    let e = engine(&data, d.clone());
    let o = Options::new("zh", "ja");
    let old = plan(&e, &o);
    let key = old.legs[1].model.key.content;
    let c = Cancel::new();
    let i = d.iter().position(|i| i.content == key).unwrap();
    d[i].generation += 1;
    let new_root = root().join("unavailable-test-install");
    assert!(!new_root.exists());
    d[i].directory = new_root;
    // Trigger an ordinary inventory update after the request is admitted.
    // No sleeps or assumptions about the speed of the decoder.
    struct Update<'a> {
        e: &'a TranslationEngine,
        data: &'a [u8],
        pending: std::cell::RefCell<Option<Vec<Installation>>>,
        calls: std::cell::Cell<usize>,
    }
    impl AsRef<[u8]> for Update<'_> {
        fn as_ref(&self) -> &[u8] {
            self.calls.set(self.calls.get() + 1);
            if self.calls.get() == 2 {
                self.e
                    .update_inventory(self.data, self.pending.borrow_mut().take().unwrap())
                    .unwrap();
            }
            "明天见。后天好吗？".as_bytes()
        }
    }
    let update = Update {
        e: &e,
        data: &data,
        pending: std::cell::RefCell::new(Some(d)),
        calls: std::cell::Cell::new(0),
    };
    let a = e.translate(&old, &update, &c).unwrap();
    assert!(update.pending.borrow().is_none());
    assert_eq!(a.text, "また明日ね。翌日、いい?");
    assert_eq!(
        e.translate(&old, "x", &c).unwrap_err().code,
        Code::StalePlan
    );
    let new = plan(&e, &o);
    let fail = e.translate(&new, "x", &c).unwrap_err();
    assert_eq!((fail.code, fail.hop), (Code::IntegrityError, Some(2)));
    assert_eq!(e.memory_stats().resident, 1);
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn regression_bad_batch_does_not_load_models() {
    let e = real();
    let c = Cancel::new();
    let huge = vec![b' '; (1 << 20) + 1];
    for mode in [GenerationMode::Guarded, GenerationMode::Mozilla] {
        for dst in ["en", "da"] {
            let mut o = Options::new("es", dst);
            o.mode = mode;
            let p = plan(&e, &o);
            for (bad, code) in [
                (&b"\xff"[..], Code::InvalidUtf8),
                (&huge[..], Code::ResourceLimit),
            ] {
                let mut batch = vec![&b"Hola."[..]; 20];
                batch[16] = bad;
                let err = e.translate_batch(&p, &batch, &c).unwrap_err();
                assert_eq!((err.input, err.code), (Some(16), code));
                assert_eq!(e.memory_stats().loads, 0);
            }
        }
    }
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn regression_empty_direct_and_pivot_output() {
    let e = real();
    for (dst, hop) in [("en", 1), ("da", 2)] {
        let p = plan(&e, &Options::new("es", dst));
        let c = Cancel::new();
        let text = "Hola. Hola. Hola.";
        let expected = e.translate(&p, "Hola. Hola.", &c).unwrap().text.clone();
        let out = with_token(hop, 2, 0, || e.translate_detailed(&p, text, &c)).unwrap();
        assert_eq!(out.text, expected);
    }
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn mozilla_keeps_truncated_pivot_but_rejects_invalid_input() {
    let e = real();
    let mut opts = Options::new("es", "da");
    opts.mode = GenerationMode::Mozilla;
    let p = plan(&e, &opts);
    let cancel = Cancel::new();
    let row = with_token(1, 1, 1000, || e.translate(&p, "Hola.", &cancel)).unwrap();
    assert_eq!(row.first_stops, [StopReason::LengthLimit]);
    assert!(!row.second_stops.is_empty());
    assert_eq!(row.status, Status::Partial);
    let input: &[&[u8]] = &[b"Hola.", b"\xff", b"Hola."];
    let err = e.translate_batch(&p, input, &cancel).unwrap_err();
    assert_eq!((err.input, err.code), (Some(1), Code::InvalidUtf8));
    let rows = e.translate_batch_detailed(&p, input, &cancel).unwrap();
    assert!(rows[0].complete() && rows[2].complete());
    assert_eq!(rows[1].status, Status::Failed);
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn natural_empty_output_keeps_outer_margins_only() {
    let e = real();
    let c = Cancel::new();
    for (lang, hop) in [("en", 1), ("da", 2)] {
        let p = plan(&e, &Options::new("es", lang));
        let expected = e.translate(&p, "  Hola.\t", &c).unwrap().text.clone();
        for empty in [1, 2] {
            let out = with_token(hop, empty, 0, || {
                e.translate_detailed(&p, "  Hola. Hola.\t", &c)
            })
            .unwrap();
            assert_eq!(out.text, expected);
        }
    }
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn review_trim_is_one_shot() {
    let e = real();
    let p = plan(&e, &Options::new("es", "en"));
    let c = Cancel::new();
    e.preload(&p, &c).unwrap();
    assert!(e.trim_memory(0).released > 0);
    assert_eq!(e.preload(&p, &c).unwrap(), [Preload::Loaded]);
    assert_eq!(e.preload(&p, &c).unwrap(), [Preload::Resident]);
    assert_eq!(e.memory_stats().loads, 2);
    e.trim_memory(1);
    e.translate(&p, "Hola.", &c).unwrap();
    assert_eq!(e.memory_stats().resident, 1);
}

fn budget_fixture(limit: u64) -> TranslationEngine {
    let data = catalog("test-mobile", "");
    let mut config = EngineConfig::owned();
    let costs = Catalog::parse(&data)
        .unwrap()
        .models()
        .filter_map(|m| {
            let size = match m.package().split_once("--").unwrap().0 {
                "es-en" => 40,
                "en-da" => 80,
                "da-en" => 32,
                _ => return None,
            } << 20;
            Some((
                m.key.content,
                Cost {
                    resident: size,
                    loading: size,
                    session: 0,
                    mapped_allowance: 0,
                },
            ))
        })
        .collect();
    config.budget = Some(Budget {
        costs,
        limit: limit << 20,
    });
    let e = TranslationEngine::open(
        config,
        Inventory {
            catalog: &data,
            installed: installs(&data, &root()),
        },
    )
    .unwrap();
    for (s, t) in [("es", "en"), ("da", "en")] {
        e.preload(&plan(&e, &Options::new(s, t)), &Cancel::new())
            .unwrap();
    }
    e
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn review_busy_does_not_evict() {
    let e = budget_fixture(120);
    let c = Cancel::new();
    let hold = e
        .translate(&plan(&e, &Options::new("es", "es")), "held", &c)
        .unwrap();
    let p = plan(&e, &Options::new("es", "da"));
    let before = e.memory_stats();
    assert_eq!(e.preload(&p, &c).unwrap_err().code, Code::Busy);
    let after = e.memory_stats();
    assert_eq!(
        (after.resident, after.hits, after.loads, after.reserved),
        (before.resident, before.hits, before.loads, before.reserved)
    );
    drop(hold);
    assert_eq!(
        e.preload(&p, &c).unwrap(),
        [Preload::Resident, Preload::Loaded]
    );
}
#[test]
#[ignore = "requires locked Mac reference installs"]
fn review_invalid_input_never_touches_cache() {
    let e = budget_fixture(121);
    let p = plan(&e, &Options::new("es", "da"));
    let c = Cancel::new();
    let before = e.memory_stats();
    assert_eq!(
        e.translate(&p, b"\xff", &c).unwrap_err().code,
        Code::InvalidUtf8
    );
    let after = e.memory_stats();
    assert_eq!(
        (after.resident, after.hits, after.loads),
        (before.resident, before.hits, before.loads)
    );
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn every_role_is_authenticated_even_when_file_lengths_match() {
    // Change the expected digest, never the installed files or the lock.
    for role in ["model", "lexicalShortlist", "srcVocab", "trgVocab"] {
        let data = catalog(
            "test-mobile",
            &format!(
                "v=next(k for k in m if k.startswith('en-ja--llmaat_'))\nm[v]['files']['{role}']['sha256']='ab'*32"
            ),
        );
        let mut configs = vec![EngineConfig::owned()];
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        // SAFETY: the corpus remains read-only during the entire test.
        configs.push(unsafe { EngineConfig::mapped() });
        for config in configs {
            let e = TranslationEngine::open(
                config,
                Inventory {
                    catalog: &data,
                    installed: installs(&data, &root()),
                },
            )
            .unwrap();
            let p = plan(&e, &Options::new("en", "ja"));
            let failure = e.preload(&p, &Cancel::new()).unwrap_err();
            assert_eq!(
                (failure.code, failure.hop),
                (Code::IntegrityError, Some(1)),
                "{role}"
            );
            assert_eq!(failure.packages, [p.legs[0].model.key.content]);
            e.close_and_wait();
            let stats = e.memory_stats();
            assert_eq!((stats.loading, stats.resident, stats.in_flight), (0, 0, 0));
        }
    }
}

#[test]
#[ignore = "requires locked Mac reference installs"]
fn p0_idle_resident_pin_does_not_livelock_and_compose_sweeps_idle_cache() {
    let data = catalog("test-mobile", "");
    let local = installs(&data, &root());
    let mut costs = BTreeMap::new();
    for m in Catalog::parse(&data).unwrap().models() {
        let pair = m.package().split_once("--").unwrap().0.to_owned();
        let cost = match pair.as_str() {
            "zh-en" => Cost {
                resident: 52 << 20,
                loading: 104 << 20,
                session: 5 << 20,
                mapped_allowance: 0,
            },
            "en-da" => Cost {
                resident: 18 << 20,
                loading: 36 << 20,
                session: 5 << 20,
                mapped_allowance: 0,
            },
            "es-en" => Cost {
                resident: 40 << 20,
                loading: 40 << 20,
                session: 1 << 20,
                mapped_allowance: 0,
            },
            _ => continue,
        };
        costs.insert(m.key.content, cost);
    }
    let mut cfg = EngineConfig::owned();
    cfg.budget = Some(Budget {
        limit: 110 << 20,
        costs,
    });
    let e = TranslationEngine::open(
        cfg,
        Inventory {
            catalog: &data,
            installed: local,
        },
    )
    .unwrap();
    let c = Cancel::new();
    // P0-2: Preload en-da (18 MiB) idle, then run zh->da (needs 104 MiB for zh-en load).
    // Must evict idle en-da, load zh-en first, then en-da, instead of returning Busy forever.
    let direct_da = plan(&e, &Options::new("en", "da"));
    assert_eq!(
        e.translate(&direct_da, "Good morning.", &c).unwrap().text,
        "Godmorgen."
    );
    let pivot_da = plan(&e, &Options::new("zh", "da"));
    let out = e.translate(&pivot_da, "明天见。", &c).unwrap();
    assert!(out.complete() && !out.text.is_empty());

    // P0-4: Compose accounting must evict idle cache instead of discarding a finished result.
    // Resident: zh-en (52) + en-da (18) = 70 MiB. Limit = 110 MiB.
    // Load es-en (40 MiB, session 1 MiB) -> 70 + 40 = 110 MiB; then shrink limit to 41 MiB + 1 byte
    // is too tight if idle 70 MiB isn't swept, so test with limit = 110 MiB:
    // After es-en translates with zh-en+en-da idle (70 + 40 = 110 MiB), result bytes > 0
    // push total over 110 MiB and MUST sweep idle zh-en/en-da rather than failing Compose!
    e.set_memory_limit(110 << 20).unwrap();
    let direct_es = plan(&e, &Options::new("es", "en"));
    // Make es-en + zh-en + en-da tight right at 110 MiB before Compose adds retained bytes.
    let res = e.translate(&direct_es, "Hola, mundo.", &c).unwrap();
    assert_eq!(res.text, "Hi, world.");
    assert!(e.memory_stats().resident <= 2);
}
