mod common;
use common::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use translations_engine::*;

fn disk(data: &[u8]) -> Vec<Installation> {
    installs(data, Path::new("/no-such-weight-directory"))
}
fn model(data: &[u8], pair: &str, tier: Tier) -> ModelKey {
    Catalog::parse(data)
        .unwrap()
        .models()
        .find(|m| m.package().starts_with(&format!("{pair}--")) && m.tier == tier)
        .unwrap()
        .key
        .clone()
}
fn code(e: &TranslationEngine, o: &Options) -> Code {
    e.resolve(o).unwrap_err().code
}
fn empty(e: &TranslationEngine, p: &RoutePlan) -> Result<Vec<TranslationResult>> {
    e.translate_batch::<&str>(p, &[], &Cancel::new())
}
#[test]
fn matrix_and_approval_profiles() {
    for (profile, versions, direct, pivot) in [
        ("test-all", 151, 118, 3418),
        ("test-mobile", 117, 113, 3132),
        ("mac", 117, 113, 3132),
    ] {
        let data = catalog(profile, "");
        let e = engine(&data, disk(&data));
        let c = Catalog::parse(&data).unwrap();
        let languages: BTreeSet<_> = c.models().map(|m| m.key.direction.0.clone()).collect();
        let edges: BTreeSet<_> = c
            .models()
            .filter(|m| m.approved)
            .map(|m| m.key.direction.clone())
            .collect();
        assert_eq!(e.list_models().unwrap().len(), versions);
        assert_eq!(languages.len(), 61);
        let mut totals = [0; 4];
        for a in &languages {
            for b in &languages {
                let o = Options::new(a.as_ref(), b.as_ref());
                let expected = if a == b {
                    Some(Route::Identity)
                } else if matches!(
                    (a.as_ref(), b.as_ref()),
                    ("zh", "zh_hant") | ("zh_hant", "zh") | ("nb", "no") | ("no", "nb")
                ) {
                    None
                } else if edges.contains(&(a.clone(), b.clone())) {
                    Some(Route::Direct)
                } else if edges.contains(&(a.clone(), "en".into()))
                    && edges.contains(&("en".into(), b.clone()))
                {
                    Some(Route::Pivot)
                } else {
                    None
                };
                match e.resolve(&o) {
                    Ok(Resolution::Ready(p)) => {
                        assert_eq!(Some(p.route), expected, "{a}-{b}");
                        assert!(p.legs.iter().all(|l| l.model.approved));
                        totals[p.route as usize] += 1
                    }
                    Err(err) => {
                        assert!(expected.is_none(), "{a}-{b} {err}");
                        assert!(matches!(
                            err.code,
                            Code::ModelNotAllowed
                                | Code::UnsupportedDirection
                                | Code::ScriptConversionUnsupported
                        ));
                        totals[3] += 1
                    }
                    _ => panic!("all marked verified"),
                }
            }
        }
        assert_eq!(totals, [61, direct, pivot, 3721 - 61 - direct - pivot]);
        assert_eq!(e.list_languages().unwrap().len(), direct + pivot);
        assert_eq!(e.memory_stats().loads, 0);
    }
}
#[test]
fn tags_and_identity() {
    for (tag, lang) in [
        ("ZH_hant_CN", "zh_hant"),
        ("zh-Hans-HK", "zh"),
        ("zh-HK", "zh_hant"),
        ("zh_MO", "zh_hant"),
        ("zh-tw", "zh_hant"),
        ("zh-SG", "zh"),
        ("zh-Hans-CN", "zh"),
        ("zh-CN", "zh"),
        ("zh-Hant-TW", "zh_hant"),
        ("zh_Hant", "zh_hant"),
        ("EN_latn_US", "en"),
        ("en-AU", "en"),
        ("ru-Cyrl-RU", "ru"),
        ("ja-Jpan-JP", "ja"),
        ("ko-Kore-KR", "ko"),
        ("ar-SA", "ar"),
        ("es-MX", "es"),
        ("fr-FR", "fr"),
        ("de-DE", "de"),
        ("pt-BR", "pt"),
        ("nb-NO", "nb"),
        ("nn-NO", "nn"),
        ("no-NO", "no"),
        ("sr-Cyrl", "sr"),
    ] {
        assert_eq!(normalize(tag).unwrap(), lang)
    }
    for tag in [
        "fr-Cyrl",
        "ja-Latn-JP",
        "en-ZZ",
        "en-US-u-ca",
        "xx",
        "de-DE-1996",
        "zh-CN-Hant",
        "sr-Latn",
        "zh-Latn",
        "zh-Hant-XX",
    ] {
        assert_eq!(normalize(tag).unwrap_err().code, Code::UnsupportedLanguage)
    }
    for tag in ["", "en--US", "en-", "中文", "en\0"] {
        assert_eq!(normalize(tag).unwrap_err().code, Code::InvalidArgument)
    }
    let e = engine(&catalog("test-all", ""), vec![]);
    for (a, b) in [("no", "nb"), ("nb", "no"), ("en", "nn"), ("hr", "nn")] {
        assert_eq!(code(&e, &Options::new(a, b)), Code::UnsupportedDirection)
    }
    assert_eq!(
        code(&e, &Options::new("zh-CN", "zh-TW")),
        Code::ScriptConversionUnsupported
    );
    let p = plan(&e, &Options::new("zh-CN", "zh-Hans"));
    let c = Cancel::new();
    let text = " \tA\0你\n ";
    assert_eq!(e.translate(&p, text, &c).unwrap().text, text);
    let large = vec![0; 1 << 20];
    let rows = e
        .translate_batch_detailed(&p, &[&b"\xff"[..], &large], &c)
        .unwrap();
    assert_eq!(rows[0].error.as_ref().unwrap().code, Code::InvalidUtf8);
    assert_eq!(rows[1].text.len(), large.len());
    assert!(e.memory_stats().result_bytes > 0);
    drop(rows);
    assert_eq!(e.memory_stats().result_bytes, 0);
    assert_eq!(
        e.translate_batch(&p, &[large.as_slice(), b"x"], &c)
            .unwrap_err()
            .code,
        Code::ResourceLimit
    );
    assert_eq!(
        e.translate_batch(&p, &vec![""; 4097], &c).unwrap_err().code,
        Code::ResourceLimit
    );
    assert!(empty(&e, &p).unwrap().is_empty());
    c.cancel();
    assert_eq!(e.translate(&p, text, &c).unwrap_err().code, Code::Cancelled);
    e.close();
    e.close();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::Closed);
}
#[test]
fn policy_and_repairs() {
    let data = catalog("test-mobile", "");
    let mut d = disk(&data);
    let e = engine(&data, d.clone());
    let mut o = Options::new("zh-Hans", "da");
    o.tier = Tier::Balanced;
    let p = plan(&e, &o);
    assert_eq!(p.legs[0].model.tier, Tier::Balanced);
    assert_eq!(p.legs[1].model.tier, Tier::Fast);
    assert!(p.legs[1].adjustments.contains(&Adjustment::TierAbsent));
    o.policy = Policy::Strict;
    let err = e.resolve(&o).unwrap_err();
    assert_eq!((err.code, err.hop), (Code::TierUnavailable, Some(2)));
    o.tier = Tier::Auto;
    assert_eq!(code(&e, &o), Code::InvalidArgument);
    o.tier = Tier::Fast;
    o.target = "en".into();
    assert_eq!(code(&e, &o), Code::ModelNotAllowed);
    o.policy = Policy::Prefer;
    assert!(
        plan(&e, &o).legs[0]
            .adjustments
            .contains(&Adjustment::NotApproved)
    );
    o.locks[0] = Some(model(&data, "hu-en", Tier::Fast));
    assert_eq!(code(&e, &o), Code::InvalidArgument);
    let mut key = p.legs[0].model.key.clone();
    key.version = "unknown".into();
    o.locks[0] = Some(key);
    assert_eq!(code(&e, &o), Code::VersionUnavailable);
    o.locks[0] = Some(p.legs[0].model.key.clone());
    o.policy = Policy::Strict;
    assert_eq!(code(&e, &o), Code::InvalidArgument);
    let mut o = Options::new("zh", "nn");
    assert_eq!(e.resolve(&o).unwrap_err().hop, Some(2));
    o.target = "ja".into();
    o.allow_pivot = false;
    assert_eq!(code(&e, &o), Code::UnsupportedDirection);
    o.allow_pivot = true;
    let second = plan(&e, &o).legs[1].model.key.content;
    d.retain(|i| i.content != second);
    e.update_inventory(&data, d.clone()).unwrap();
    assert!(
        matches!(e.resolve(&o).unwrap(),Resolution::NeedsInstall{missing,..} if missing==[second])
    );
    let hu = model(&data, "hu-en", Tier::Balanced);
    let mut o = Options::new("hu", "en");
    o.tier = Tier::Balanced;
    for (health, reason) in [
        (Health::Missing, Adjustment::NotInstalled),
        (Health::Corrupt, Adjustment::CorruptModel),
    ] {
        d.iter_mut()
            .find(|i| i.content == hu.content)
            .unwrap()
            .health = health;
        e.update_inventory(&data, d.clone()).unwrap();
        let p = plan(&e, &o);
        assert_eq!(p.route, Route::Direct);
        assert_eq!(p.legs[0].model.tier, Tier::Fast);
        assert!(p.legs[0].adjustments.contains(&reason));
        o.policy = Policy::Strict;
        if health == Health::Corrupt {
            assert_eq!(p.repair, [hu.content]);
            assert_eq!(code(&e, &o), Code::IntegrityError);
            o.locks[0] = Some(hu.clone());
            assert_eq!(code(&e, &o), Code::IntegrityError)
        } else {
            assert!(
                matches!(e.resolve(&o).unwrap(),Resolution::NeedsInstall{missing,..} if missing==[hu.content])
            )
        }
        o.policy = Policy::Prefer;
    }
    assert_eq!(e.memory_stats().loads, 0)
}
#[test]
fn physical_aliases_and_hard_revocation() {
    let data = catalog("mac", "");
    let no = model(&data, "no-en", Tier::Fast);
    let nb = model(&data, "nb-en", Tier::Fast);
    assert_eq!(no.content, nb.content);
    assert_ne!(no.content, model(&data, "nn-en", Tier::Fast).content);
    let e = engine(&data, vec![Installation::verified(no.content, 1, "/no")]);
    let a = plan(&e, &Options::new("no", "en"));
    let b = plan(&e, &Options::new("nb-NO", "en"));
    assert_eq!(b.legs[0].model.key, nb);
    e.invalidate(Invalidate::Revoke(nb)).unwrap();
    empty(&e, &a).unwrap();
    assert_eq!(empty(&e, &b).unwrap_err().code, Code::StalePlan);
    assert_eq!(code(&e, &Options::new("nb", "en")), Code::ModelNotAllowed);
    e.invalidate(Invalidate::Corrupt(no.content)).unwrap();
    assert_eq!(code(&e, &Options::new("no", "en")), Code::IntegrityError);
}
#[test]
fn atomic_update_scoped_dependencies() {
    let data = catalog("test-all", "");
    let mut d = disk(&data);
    let better = model(&data, "zh-en", Tier::Balanced);
    let i = d.iter().position(|i| i.content == better.content).unwrap();
    let removed = d.remove(i);
    let e = engine(&data, d.clone());
    let o = Options::new("zh", "ja");
    let p = plan(&e, &o);
    let other = engine(&data, d.clone());
    assert_eq!(empty(&other, &p).unwrap_err().code, Code::StalePlan);
    let mut dup = d.clone();
    dup.push(d[0].clone());
    assert!(e.update_inventory(&data, dup).is_err());
    empty(&e, &p).unwrap();
    let mut corrupt = data.clone();
    corrupt[100] ^= 1;
    assert!(e.update_inventory(&corrupt, vec![]).is_err());
    empty(&e, &p).unwrap();
    d.push(removed);
    let next = catalog("test-all", "revision=2");
    e.update_inventory(&next, d.clone()).unwrap();
    assert!(e.update_inventory(&data, d.clone()).is_err());
    empty(&e, &p).unwrap();
    let new = plan(&e, &o);
    assert_eq!(new.legs[0].model.key, better);
    let id = new.legs[1].model.key.content;
    d.iter_mut().find(|i| i.content == id).unwrap().generation += 1;
    e.update_inventory(&next, d.clone()).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan);
    let p = plan(&e, &o);
    let edge = catalog(
        "test-all",
        r#"
revision=3
v=copy.deepcopy(next(a for a in m.values() if a["pair"]=="zh-en"))
v["targetLanguage"]="ja"
m["zh-ja--"+v["version"]]=v
policy["deny"]=["zh-ja--"+v["version"]]
"#,
    );
    e.update_inventory(&edge, d).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan);
    assert_eq!(code(&e, &o), Code::ModelNotAllowed);
    assert_eq!(e.memory_stats().loads, 0)
}
#[test]
fn injected_costs_and_pinned_combinations() {
    let data = catalog("test-all", "");
    let o = Options::new("zh", "ja");
    let cost = Cost {
        loading: 100,
        resident: 40,
        session: 5,
        mapped_allowance: 0,
    };
    let mut costs: BTreeMap<_, _> = disk(&data).iter().map(|i| (i.content, cost)).collect();
    let open = |limit, costs| {
        let mut cfg = EngineConfig::owned();
        cfg.budget = Some(Budget { limit, costs });
        TranslationEngine::open(
            cfg,
            Inventory {
                catalog: &data,
                installed: disk(&data),
            },
        )
        .unwrap()
    };
    assert_eq!(code(&open(140, BTreeMap::new()), &o), Code::BudgetUnknown);
    assert_eq!(code(&open(139, costs.clone()), &o), Code::ResourceLimit);
    let e = open(140, costs.clone());
    let p = plan(&e, &o);
    e.set_memory_limit(139).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::ResourceLimit);
    for leg in &p.legs {
        costs.get_mut(&leg.model.key.content).unwrap().resident = 80;
        costs.get_mut(&leg.model.key.content).unwrap().loading = 120;
    }
    let e = open(140, costs.clone());
    let alt = plan(&e, &o);
    assert_ne!(p.legs[0].model.key, alt.legs[0].model.key);
    assert!(alt.legs[0].adjustments.contains(&Adjustment::Budget));
    let mut locked = o.clone();
    locked.locks[0] = Some(p.legs[0].model.key.clone());
    assert_eq!(code(&e, &locked), Code::ResourceLimit);
    costs.remove(&p.legs[0].model.key.content);
    let e = open(140, costs);
    assert!(
        plan(&e, &o).legs[0]
            .adjustments
            .contains(&Adjustment::BudgetUnknown)
    );
    assert_eq!(code(&e, &locked), Code::BudgetUnknown);
    assert_eq!(e.memory_stats().loads, 0);
}

// Re-sign malformed records to exercise structural validation independently
// of the outer checksum. Generation uses Python's independent SHA-256.
#[path = "../src/hash.rs"]
mod hash;
fn records(data: &[u8]) -> Vec<Vec<u8>> {
    let mut rest = &data[56..];
    let mut records = Vec::new();
    while !rest.is_empty() {
        let n = u32::from_le_bytes(rest[2..6].try_into().unwrap()) as usize + 6;
        records.push(rest[..n].to_vec());
        rest = &rest[n..]
    }
    records
}
fn pack(data: &[u8], rs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = data[..56].to_vec();
    out[12..16].copy_from_slice(&(rs.len() as u32).to_le_bytes());
    for record in rs {
        out.extend_from_slice(record)
    }
    let n = out.len() as u32;
    out[8..12].copy_from_slice(&n.to_le_bytes());
    let mut sha = hash::Hash::new();
    sha.update(&out[..24]);
    sha.update(&out[56..]);
    out[24..56].copy_from_slice(&sha.finish());
    out
}
#[test]
fn hostile_manifest_and_order() {
    let data = catalog("test-all", "");
    let mut rs = records(&data);
    assert_eq!(pack(&data, &rs), data);
    for cut in [0, 4, 12, 15, 23, 55, 56, data.len() - 1] {
        assert!(Catalog::parse(&data[..cut]).is_err())
    }
    for i in [0, 4, 6, 8, 12, 13, 23, 24, 56, 250] {
        let mut v = data.clone();
        v[i] = 255;
        assert!(Catalog::parse(&v).is_err())
    }
    let mut tail = data.clone();
    tail.push(0);
    assert!(Catalog::parse(&tail).is_err());
    for (i, j, value) in [
        (0, 11, 255),
        (0, 11, 0),
        (0, 2, 255),
        (0, 30, 17),
        (0, 80, 10),
        (151, 0, 19),
        (151, 16, 255),
    ] {
        let mut bad = rs.clone();
        bad[i][j] = value;
        assert!(Catalog::parse(&pack(&data, &bad)).is_err(), "{i} {j}")
    }
    for i in [0, 151] {
        let mut dup = rs.clone();
        dup.push(rs[i].clone());
        assert!(Catalog::parse(&pack(&data, &dup)).is_err());
        dup.pop();
        dup.remove(i);
        assert!(Catalog::parse(&pack(&data, &dup)).is_err())
    }
    let mut required = rs.clone();
    required.push(vec![10, 0, 1, 0, 0, 0, 0]);
    assert!(Catalog::parse(&pack(&data, &required)).is_err());
    let mut duplicate = rs.clone();
    let r = duplicate
        .iter_mut()
        .skip(151)
        .find(|r| r.len() >= 23)
        .unwrap();
    let n = r.len();
    r.copy_within(n - 4.., n - 8);
    assert!(Catalog::parse(&pack(&data, &duplicate)).is_err());
    rs.reverse();
    rs.push(vec![10, 128, 1, 0, 0, 0, 0]);
    let shuffled = pack(&data, &rs);
    let mut d = disk(&data);
    let a = engine(&data, d.clone());
    d.reverse();
    let b = engine(&shuffled, d);
    for m in Catalog::parse(&data).unwrap().models() {
        let (s, t) = &m.key.direction;
        for tier in [Tier::Auto, Tier::Fast, Tier::Balanced, Tier::Quality] {
            let mut o = Options::new(s.as_ref(), t.as_ref());
            o.tier = tier;
            assert_eq!(plan(&a, &o).legs[0].model, plan(&b, &o).legs[0].model)
        }
    }
}
#[test]
fn approved_policy_changes_and_reinstalls() {
    let data = catalog("test-all", "");
    let mut d = disk(&data);
    let e = engine(&data, d.clone());
    let o = Options::new("zh", "ja");
    let p = plan(&e, &o);
    let key = &p.legs[0].model;
    let revoked = catalog("test-all", &format!("policy['deny']=['{}']", key.package()));
    e.update_inventory(&revoked, d.clone()).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan);
    e.update_inventory(&data, d.clone()).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan);
    let p = plan(&e, &o);
    let order = catalog(
        "test-all",
        "policy['order']={'zh-en/auto': sorted(k for k in m if k.startswith('zh-en--'))}",
    );
    e.update_inventory(&order, d.clone()).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan);
    let p = plan(&e, &o);
    let k = p.legs[0].model.key.content;
    d.iter_mut().find(|i| i.content == k).unwrap().directory = "/new".into();
    assert!(e.update_inventory(&order, d.clone()).is_err());
    empty(&e, &p).unwrap();
    d.iter_mut().find(|i| i.content == k).unwrap().generation += 1;
    e.update_inventory(&order, d).unwrap();
    assert_eq!(empty(&e, &p).unwrap_err().code, Code::StalePlan)
}

#[test]
fn explicit_order_controls_versions_even_when_keys_sort_differently() {
    let data = catalog(
        "mac",
        r#"
a=next(k for k in m if k.startswith("es-en--") and m[k]["releaseStatus"]=="Release")
b="es-en--z-test"
m[b]=dict(m[a],version="z-test")
pair=[k for k in m if k.startswith("es-en--")]
policy["order"]={}
for t,order in zip(("auto","fast","balanced","quality"),(catalog.ORDER[2],*catalog.ORDER)):
    policy["order"]["es-en/"+t]=[k for tier in order for k in reversed(pair) if catalog.ARCH.index(m[k]["architecture"])==tier]
"#,
    );
    let e = engine(&data, disk(&data));
    let mut o = Options::new("es", "en");
    o.tier = Tier::Balanced;
    let requested = plan(&e, &o);
    assert_eq!(&*requested.legs[0].model.key.version, "z-test");
    let original = Catalog::parse(&data)
        .unwrap()
        .models()
        .find(|m| m.package() == "es-en--retrain_hr_HbNjJ60BTwmVTbhfFxuduA")
        .unwrap()
        .key
        .clone();
    assert_eq!(original.content, requested.legs[0].model.key.content);
    o.locks[0] = Some(original.clone());
    assert_eq!(plan(&e, &o).legs[0].model.key, original);
    o.locks[0].as_mut().unwrap().content[31] ^= 1;
    assert_eq!(code(&e, &o), Code::VersionUnavailable);
    assert_eq!(e.memory_stats().loads, 0);
}

#[test]
fn same_content_cannot_change_architecture_or_layout() {
    let data = catalog("mac", "");
    let e = engine(&data, disk(&data));
    let p = plan(&e, &Options::new("es", "en"));
    // catalog.py itself rejects conflicting architecture for identical content IDs.
    let reject = std::process::Command::new("python3")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/engine"))
        .args([
            "-B",
            "-c",
            r#"import catalog,json
m=json.loads(catalog.LOCK.read_bytes())['models']
for k,v in m.items():
    if v['pair']=='no-en': v['architecture']='base'
catalog.compile_catalog(m,'mac')"#,
        ])
        .output()
        .unwrap();
    assert!(!reject.status.success());
    // Rust Catalog::parse also independently rejects tampered binary records with
    // conflicting architectures for the same ContentKey (no-en vs nb-en share content).
    let no_content = model(&data, "no-en", Tier::Fast).content;
    let mut rs = records(&data);
    let rec = rs
        .iter_mut()
        .find(|r| r.windows(32).any(|w| w == no_content))
        .unwrap();
    let content_pos = rec.windows(32).position(|w| w == no_content).unwrap();
    rec[content_pos + 32] = 2; // Architecture::Base while sibling nb-en stays Tiny
    assert_eq!(
        Catalog::parse(&pack(&data, &rs)).unwrap_err().code,
        Code::InvalidCatalog
    );
    let mut rs = records(&data);
    let first = &mut rs[0];
    let key = Catalog::parse(&data)
        .unwrap()
        .models()
        .next()
        .unwrap()
        .key
        .content;
    let content = first.windows(32).position(|w| w == key).unwrap();
    first[content + 32 + 4 + 1 + 1 + 8] ^= 1;
    assert!(e.update_inventory(&pack(&data, &rs), vec![]).is_err());
    empty(&e, &p).unwrap();
}

#[test]
fn review_retired_installations_are_not_dangling_catalog_references() {
    let original = catalog("test-mobile", "");
    let disk = disk(&original);
    let e = engine(&original, disk.clone());
    let old = plan(&e, &Options::new("es", "en"));
    let current = plan(&e, &Options::new("da", "en"));
    let updated = catalog(
        "test-mobile",
        "revision=2\nm={k:v for k,v in m.items() if not k.startswith('es-en--')}",
    );
    e.update_inventory(&updated, disk.clone()).unwrap();
    assert_eq!(empty(&e, &old).unwrap_err().code, Code::StalePlan);
    empty(&e, &current).unwrap();
    assert!(
        e.list_models()
            .unwrap()
            .iter()
            .all(|v| v.model.key.content != old.legs[0].model.key.content)
    );
    let mut dup = disk;
    dup.push(dup[0].clone());
    assert_eq!(
        e.update_inventory(&updated, dup).unwrap_err().code,
        Code::InvalidCatalog
    );
    empty(&e, &current).unwrap();
}

#[test]
fn review_reports_all_damaged_legs_without_loading() {
    let data = catalog("test-mobile", "");
    let mut local = disk(&data);
    let e = engine(&data, local.clone());
    let options = Options::new("zh", "ja");
    let p = plan(&e, &options);
    let expected: Vec<_> = p.legs.iter().map(|v| v.model.key.content).collect();
    for install in &mut local {
        if expected.contains(&install.content) {
            install.health = Health::Corrupt;
        }
    }
    e.update_inventory(&data, local).unwrap();
    let err = e.resolve(&options).unwrap_err();
    assert_eq!(err.code, Code::IntegrityError);
    assert_eq!(err.hop, Some(1));
    assert_eq!(err.packages, expected);
    assert_eq!(e.memory_stats().loads, 0);
}

#[test]
fn simultaneous_pivot_workspaces_are_both_reserved() {
    let data = catalog("test-mobile", "");
    let disk = disk(&data);
    let costs = disk
        .iter()
        .map(|i| {
            (
                i.content,
                Cost {
                    resident: 40,
                    loading: 40,
                    session: 5,
                    mapped_allowance: 0,
                },
            )
        })
        .collect();
    let mut cfg = EngineConfig::owned();
    cfg.budget = Some(Budget { limit: 89, costs });
    let e = TranslationEngine::open(
        cfg,
        Inventory {
            catalog: &data,
            installed: disk,
        },
    )
    .unwrap();
    let opts = Options::new("zh", "ja");
    assert_eq!(code(&e, &opts), Code::ResourceLimit);
    e.set_memory_limit(90).unwrap();
    let _ = plan(&e, &opts);
    assert_eq!(e.memory_stats().loads, 0);
}

#[test]
fn asymmetric_pivot_peak_is_direction_symmetric_and_auto_budget_survives_hot_update() {
    let data = catalog("test-mobile", "");
    let local = disk(&data);
    let mut costs = BTreeMap::new();
    for m in Catalog::parse(&data).unwrap().models() {
        let pair = m.package().split_once("--").unwrap().0.to_owned();
        let cost = match pair.as_str() {
            "zh-en" | "en-zh" => Cost {
                resident: 52,
                loading: 104,
                session: 5,
                mapped_allowance: 0,
            },
            "en-da" | "da-en" => Cost {
                resident: 18,
                loading: 36,
                session: 5,
                mapped_allowance: 0,
            },
            _ => continue,
        };
        costs.insert(m.key.content, cost);
    }
    let mut cfg = EngineConfig::owned();
    cfg.budget = Some(Budget { limit: 110, costs });
    let e = TranslationEngine::open(
        cfg,
        Inventory {
            catalog: &data,
            installed: local.clone(),
        },
    )
    .unwrap();
    // Both directions need max(104, 52 + 36, 52 + 18 + 10) = 104 <= 110.
    let _ = plan(&e, &Options::new("zh", "da"));
    let _ = plan(&e, &Options::new("da", "zh"));

    // Auto-estimated budget handles hot-updated models with no static Cost map,
    // and explicit-budget hosts can register new Cost entries via update_costs.
    let auto_cfg = EngineConfig::owned().with_auto_budget(512 << 20);
    let auto = TranslationEngine::open(
        auto_cfg,
        Inventory {
            catalog: &data,
            installed: local.clone(),
        },
    )
    .unwrap();
    let _ = plan(&auto, &Options::new("zh", "ja"));
    let next = catalog("test-mobile", "revision=2");
    auto.update_inventory(&next, local.clone()).unwrap();
    let _ = plan(&auto, &Options::new("zh", "ja"));

    // Explicit host budget can update costs dynamically for previously unknown models.
    let es = model(&data, "es-en", Tier::Balanced).content;
    assert_eq!(code(&e, &Options::new("es", "en")), Code::BudgetUnknown);
    let mut added = BTreeMap::new();
    added.insert(
        es,
        Cost {
            resident: 40,
            loading: 80,
            session: 5,
            mapped_allowance: 0,
        },
    );
    e.update_costs(added).unwrap();
    let _ = plan(&e, &Options::new("es", "en"));
}

#[test]
fn p1_publish_corrupt_quarantine_and_hop2_hard_constraint_priority() {
    let data = catalog("test-mobile", "");
    let mut local = disk(&data);
    let e = engine(&data, local.clone());
    let zh_en = model(&data, "zh-en", Tier::Balanced).content;
    // Host reports Corrupt with empty directory / generation 0 -> must succeed (not InvalidCatalog).
    let idx = local.iter().position(|i| i.content == zh_en).unwrap();
    local[idx] = Installation {
        content: zh_en,
        generation: 0,
        directory: "".into(),
        health: Health::Corrupt,
    };
    e.update_inventory(&data, local.clone()).unwrap();
    // Hop 1 is Corrupt (IntegrityError), but Hop 2 violates Strict tier (en-da has no Balanced).
    // Hard constraint (TierUnavailable on hop 2) MUST take precedence over Hop 1 IntegrityError.
    let mut opts = Options::new("zh", "da");
    opts.tier = Tier::Balanced;
    opts.policy = Policy::Strict;
    let err = e.resolve(&opts).unwrap_err();
    assert_eq!((err.code, err.hop), (Code::TierUnavailable, Some(2)));

    // Omitting the corrupt key then re-passing the same old generation (1) must NOT bypass quarantine.
    let omitted: Vec<_> = local
        .iter()
        .filter(|i| i.content != zh_en)
        .cloned()
        .collect();
    e.update_inventory(&data, omitted.clone()).unwrap();
    let mut resurrected = omitted.clone();
    resurrected.push(Installation::verified(zh_en, 1, "/old-corrupt-dir"));
    assert_eq!(
        e.update_inventory(&data, resurrected).unwrap_err().code,
        Code::InvalidCatalog
    );
    // Incrementing to generation 2 recovers cleanly.
    let mut recovered = omitted;
    recovered.push(Installation::verified(zh_en, 2, "/fresh-dir"));
    e.update_inventory(&data, recovered).unwrap();
    let _ = plan(&e, &Options::new("zh", "en"));
}

#[test]
fn p1_p2_language_aliases_preload_skip_and_per_row_result_charge() {
    for (tag, want) in [
        ("iw", "he"),
        ("iw-IL", "he"),
        ("in", "id"),
        ("in-ID", "id"),
        ("fil", "tl"),
        ("fil-PH", "tl"),
        ("es-419", "es"),
        ("zh-Hans-US", "zh"),
        ("zh-Hant-GB", "zh_hant"),
        ("zh-Hans-MY", "zh"),
    ] {
        assert_eq!(normalize(tag).unwrap(), want, "{tag}");
    }
    assert_eq!(
        normalize("zh-Hant-XX").unwrap_err().code,
        Code::UnsupportedLanguage
    );

    let data = catalog("test-mobile", "");
    let e = engine(&data, disk(&data));
    assert_eq!(
        e.set_max_tasks(Some(0)).unwrap_err().code,
        Code::InvalidArgument
    );
    e.set_max_tasks(Some(2)).unwrap();
    e.set_max_tasks(None).unwrap();

    // With idle_cache_bytes == Some(0), cold preload returns Skipped and performs 0 loads.
    e.set_idle_cache_bytes(Some(0)).unwrap();
    let pivot_plan = plan(&e, &Options::new("zh", "ja"));
    assert_eq!(
        e.preload(&pivot_plan, &Cancel::new()).unwrap(),
        [Preload::Skipped, Preload::Skipped]
    );
    assert_eq!(e.memory_stats().loads, 0);
    e.set_idle_cache_bytes(None).unwrap();

    // Per-row result_bytes accounting: dropping 2 of 3 rows immediately releases their bytes.
    let id_plan = plan(&e, &Options::new("zh", "zh"));
    let big = "x".repeat(65_536);
    let mut rows = e
        .translate_batch(
            &id_plan,
            &[big.as_str(), big.as_str(), big.as_str()],
            &Cancel::new(),
        )
        .unwrap();
    let all_three = e.memory_stats().result_bytes;
    assert!(all_three >= 3 * 65_536);
    rows.pop();
    rows.pop();
    let one_left = e.memory_stats().result_bytes;
    assert!(one_left > 0 && one_left < all_three / 2);
    drop(rows);
    assert_eq!(e.memory_stats().result_bytes, 0);

    // catalog.py rejects non-monotonic explicit tier ordering at compile time.
    let bad_order = std::process::Command::new("python3")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/engine"))
        .args([
            "-B",
            "-c",
            r#"import catalog,json
m=json.loads(catalog.LOCK.read_bytes())['models']
pair=[k for k in m if k.startswith('hu-en--')]
# Reverse fast order so balanced comes before fast -> must fail
fast_bad=sorted(pair, key=lambda k: catalog.ARCH.index(m[k]['architecture']), reverse=True)
catalog.compile_catalog(m,'test-mobile',policy={'order':{'hu-en/fast':fast_bad}})"#,
        ])
        .output()
        .unwrap();
    assert!(!bad_order.status.success());
}
