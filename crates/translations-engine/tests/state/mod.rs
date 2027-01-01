// Drive the cold-loader completion boundary manually. No timers, sleeping,
// fake weights or requests to the filesystem are needed.
use super::*;
use std::{path::Path, process::Command};

fn fixture() -> (TranslationEngine, Vec<u8>, Vec<Installation>, RoutePlan) {
    let out=Command::new("python3").current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/engine"))
        .args(["-B","-c","import catalog,json,sys; sys.stdout.buffer.write(catalog.compile_catalog(json.loads(catalog.LOCK.read_bytes())['models'],'test-mobile'))"]).output().unwrap();
    assert!(out.status.success());
    let data = out.stdout;
    let mut disk = BTreeMap::new();
    for m in Catalog::parse(&data).unwrap().models() {
        disk.insert(
            m.key.content,
            Installation::verified(m.key.content, 1, Path::new("/unused").join(m.package())),
        );
    }
    let disk: Vec<_> = disk.into_values().collect();
    let e = TranslationEngine::open(
        EngineConfig::owned(),
        Inventory {
            catalog: &data,
            installed: disk.clone(),
        },
    )
    .unwrap();
    let plan = ready(&e, "zh", "ja");
    (e, data, disk, plan)
}
fn ready(e: &TranslationEngine, s: &str, t: &str) -> RoutePlan {
    let Resolution::Ready(p) = e.resolve(&Options::new(s, t)).unwrap() else {
        panic!()
    };
    p
}
fn begin(e: &TranslationEngine, p: &RoutePlan, token: &Cancel) -> Job {
    e.admit(p, token, 16, false).unwrap().0
}
fn pause(e: &TranslationEngine, job: &Job) -> (u64, u64, Arc<AtomicBool>) {
    let mut state = e.lock();
    assert!(state.cold.is_none());
    let id = state.tasks[&job.id].pins[0].0;
    state.generation += 1;
    let generation = state.generation;
    let stop = Arc::new(AtomicBool::new(false));
    state.cold = Some(Loader {
        id,
        generation,
        stop: stop.clone(),
    });
    (id, generation, stop)
}
#[test]
fn cancel_leader_retry_and_stale_completion() {
    let (e, _, _, p) = fixture();
    let (a, b) = (Cancel::new(), Cancel::new());
    let mut leader = begin(&e, &p, &a);
    let (id, g, stop) = pause(&e, &leader);
    let mut followers: Vec<_> = (0..15).map(|_| begin(&e, &p, &b)).collect();
    assert_eq!(e.memory_stats().in_flight, 16);
    let content = p.legs[0].model.key.content;
    assert_eq!(e.unload(&content), Release::Deferred);
    let later = begin(&e, &p, &b);
    assert!(!e.lock().slots[&id].deferred);
    a.cancel();
    assert_eq!(leader.acquire().unwrap_err().code, Code::Cancelled);
    drop(leader);
    assert!(!stop.load(Ordering::Acquire));
    e.finish(id, g, Err(Code::Io));
    for t in &mut followers {
        assert_eq!(t.acquire().unwrap_err().code, Code::Io)
    }
    assert_eq!(later.check().unwrap_err().code, Code::Io);
    drop(later);
    drop(followers);
    assert_eq!(e.memory_stats().reserved, 0);
    let retry = begin(&e, &p, &b);
    let (id2, g2, _) = pause(&e, &retry);
    assert_eq!(id, id2);
    assert!(g2 > g);
    e.finish(id, g, Err(Code::IntegrityError));
    retry.check().unwrap();
    e.finish(id2, g2, Err(Code::ResourceLimit));
    assert_eq!(retry.check().unwrap_err().code, Code::ResourceLimit);
    drop(retry);
    assert_eq!(e.memory_stats().reserved, 0);
}
#[test]
fn all_cancel_retains_only_loader_and_close_is_nonblocking() {
    let (e, _, _, p) = fixture();
    let c = Cancel::new();
    let mut job = begin(&e, &p, &c);
    let (id, g, stop) = pause(&e, &job);
    let handle = thread::spawn(move || job.acquire().unwrap_err().code);
    c.cancel();
    assert_eq!(handle.join().unwrap(), Code::Cancelled);
    assert!(stop.load(Ordering::Acquire));
    let held = e.memory_stats();
    assert!(held.reserved > 0);
    assert_eq!(held.in_flight, 0);
    let switched = ready(&e, "es", "en");
    let other = begin(&e, &switched, &Cancel::new());
    let warm = e.admit(&p, &Cancel::new(), 0, true).unwrap().0;
    e.close();
    e.close();
    assert_eq!(warm.check().unwrap_err().code, Code::Closed);
    other.check().unwrap();
    assert_eq!(
        e.resolve(&Options::new("zh", "en")).unwrap_err().code,
        Code::Closed
    );
    e.finish(id, g, Err(Code::Cancelled));
    drop(warm);
    drop(other);
    assert_eq!(e.memory_stats().reserved, 0)
}
#[test]
fn update_and_force_invalidation_are_distinct() {
    let (e, data, mut disk, p) = fixture();
    let c = Cancel::new();
    let job = begin(&e, &p, &c);
    let (id, g, _) = pause(&e, &job);
    let first = p.legs[0].model.key.content;
    let old_second = p.legs[1].model.key.content;
    for i in &mut disk {
        if [first, old_second].contains(&i.content) {
            i.generation += 1
        }
    }
    e.update_inventory(&data, disk).unwrap();
    job.check().unwrap();
    let new = ready(&e, "zh", "ja");
    let other = begin(&e, &new, &c);
    {
        let s = e.lock();
        for ((old, _), (fresh, _)) in s.tasks[&job.id].pins.iter().zip(&s.tasks[&other.id].pins) {
            assert_ne!(old, fresh);
            assert_eq!(s.slots[old].install.generation, 1);
            assert_eq!(s.slots[fresh].install.generation, 2)
        }
    }
    e.finish(id, g, Err(Code::IntegrityError));
    assert_eq!(job.check().unwrap_err().code, Code::IntegrityError);
    other.check().unwrap();
    assert_eq!(ready(&e, "zh", "ja").legs[0].generation, 2);
    e.invalidate(Invalidate::Revoke(new.legs[1].model.key.clone()))
        .unwrap();
    let err = other.check().unwrap_err();
    assert_eq!((err.code, err.hop), (Code::ModelNotAllowed, Some(2)));
    drop(other);
    drop(job);
    assert_eq!(e.memory_stats().reserved, 0);
}
#[test]
fn trim_does_not_cancel_translation_and_busy_never_reselects() {
    let (e, _, _, p) = fixture();
    let c = Cancel::new();
    let job = begin(&e, &p, &c);
    let (id, g, stop) = pause(&e, &job);
    let warm = e.admit(&p, &Cancel::new(), 0, true).unwrap().0;
    assert!(e.trim_memory(0).deferred > 0);
    assert_eq!(warm.check().unwrap_err().code, Code::Cancelled);
    drop(warm);
    job.check().unwrap();
    e.lock().config.max_tasks = Some(1);
    let other = ready(&e, "ja", "zh");
    assert!(matches!(e.admit(&other,&c,0,false),Err(e) if e.code==Code::Busy));
    let identity = ready(&e, "zh", "zh");
    assert_eq!(e.translate(&identity, "x", &c).unwrap().text, "x");
    e.invalidate(Invalidate::Corrupt(p.legs[1].model.key.content))
        .unwrap();
    assert_eq!(job.check().unwrap_err().code, Code::IntegrityError);
    assert!(stop.load(Ordering::Acquire));
    e.finish(id, g, Err(Code::Cancelled));
    drop(job);
    assert_eq!(e.memory_stats().reserved, 0)
}
#[test]
fn overlapping_sessions_reverse_order_and_result_lifetimes() {
    let (e, _, _, p) = fixture();
    let token = Cancel::new();
    let direct = ready(&e, "zh", "en");
    let reverse = ready(&e, "ja", "zh");
    let mut costs = BTreeMap::new();
    for leg in p.legs.iter().chain(reverse.legs.iter()) {
        costs.insert(
            leg.model.key.content,
            Cost {
                resident: 40,
                loading: 100,
                session: 5,
                mapped_allowance: 0,
            },
        );
    }
    e.lock().config.budget = Some(Budget { limit: 140, costs });
    let first = e.admit(&direct, &token, 0, false).unwrap().0;
    // A's session overlaps B's loading peak, requiring 40 + 5 + 100.
    assert!(matches!(e.admit(&p,&token,0,false),Err(e) if e.code==Code::Busy));
    drop(first);
    let job = e.admit(&p, &token, 0, false).unwrap().0;
    assert_eq!(e.memory_stats().reserved, 140);
    assert!(matches!(e.admit(&reverse,&token,0,false),Err(e) if e.code==Code::Busy));
    drop(job);
    let r = ready(&e, "zh", "zh");
    let text = e.translate(&r, "hello", &token).unwrap();
    assert!(matches!(e.admit(&p,&token,0,false),Err(e) if e.code==Code::Busy));
    drop(text);
    let job = e.admit(&reverse, &token, 0, false).unwrap().0;
    assert!(matches!(job.account(u64::MAX),Err(e) if e.code==Code::ResourceLimit));
    drop(job);
    assert_eq!(e.memory_stats().reserved, 0)
}

#[test]
fn review_trim_does_not_charge_queued_models_as_resident() {
    let (e, _, _, p) = fixture();
    let token = Cancel::new();
    let job = begin(&e, &p, &token);
    let (id, g, _) = pause(&e, &job);
    let trim = e.trim_memory(0);
    assert_eq!(trim.released, 0);
    assert_eq!(trim.deferred, p.legs[0].model.file_bytes());
    assert_eq!(e.lock().config.idle_cache_bytes, None);
    e.finish(id, g, Err(Code::Cancelled));
}

#[test]
fn review_worker_is_visible_until_actual_exit() {
    let (e, _, _, p) = fixture();
    let job = begin(&e, &p, &Cancel::new());
    let (id, g, _) = pause(&e, &job);
    e.lock().active_loads = 1;
    drop(job);
    e.close();
    e.finish(id, g, Err(Code::Cancelled));
    // Freeze the point after finish has removed cold but before worker teardown.
    assert_eq!(e.memory_stats().loading, 1);
    e.lock().active_loads = 0;
    assert_eq!(e.memory_stats().loading, 0);
}

#[test]
fn review_busy_preserves_soft_release_and_recency() {
    let (e, _, _, p) = fixture();
    let mut costs = BTreeMap::new();
    for leg in &p.legs {
        costs.insert(
            leg.model.key.content,
            Cost {
                resident: 40,
                loading: 100,
                session: 5,
                mapped_allowance: 0,
            },
        );
    }
    e.lock().config.budget = Some(Budget { limit: 140, costs });
    let direct = ready(&e, "zh", "en");
    let hold = e.admit(&direct, &Cancel::new(), 0, false).unwrap().0;
    let key = direct.legs[0].model.key.content;
    assert_eq!(e.unload(&key), Release::Deferred);
    let id = e.lock().instances[&key];
    let old = e.lock().slots[&id].last;
    assert!(matches!(e.admit(&p,&Cancel::new(),0,false),Err(e) if e.code==Code::Busy));
    let state = e.lock();
    let actual = (state.slots[&id].last, state.slots[&id].deferred);
    drop(state);
    assert_eq!(actual, (old, true));
    drop(hold);
}

#[test]
fn close_barrier_includes_lock_free_retirement() {
    let (e, _, _, p) = fixture();
    let job = begin(&e, &p, &Cancel::new());
    let mut removed = Retired::new(&e);
    {
        let mut s = e.lock();
        let id = s.tasks[&job.id].pins[0].0;
        removed.slots.push(s.slots.remove(&id).unwrap());
        removed.track(&mut s);
    }
    drop(job);
    e.close();
    assert_eq!(e.memory_stats().in_flight, 1);
    let this = e.clone();
    let waiter = thread::spawn(move || this.close_and_wait());
    drop(removed);
    waiter.join().unwrap();
    assert_eq!(e.memory_stats().in_flight, 0);
    e.close_and_wait();
}
