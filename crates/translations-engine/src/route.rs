use super::*;
use std::{collections::BTreeMap, ops::Deref};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Tier {
    Auto,
    Fast,
    Balanced,
    Quality,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Policy {
    Prefer,
    Strict,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Identity,
    Direct,
    Pivot,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Adjustment {
    TierAbsent,
    NotApproved,
    NotInstalled,
    CorruptModel,
    BudgetUnknown,
    Budget,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub source: String,
    pub target: String,
    pub tier: Tier,
    pub policy: Policy,
    pub allow_pivot: bool,
    pub mode: GenerationMode,
    pub format: Option<TextFormat>,
    pub locks: [Option<ModelKey>; 2],
}
impl Options {
    pub fn new(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            tier: Tier::Auto,
            policy: Policy::Prefer,
            allow_pivot: true,
            mode: GenerationMode::Guarded,
            format: None,
            locks: [None, None],
        }
    }
}
#[derive(Clone, Debug)]
pub struct Leg {
    pub model: Arc<Descriptor>,
    pub generation: u64,
    pub adjustments: Vec<Adjustment>,
    epoch: u64,
    policy: Vec<(ModelKey, Tier)>,
}
#[derive(Debug)]
pub struct PlanInfo {
    pub options: Options,
    pub direction: Direction,
    pub route: Route,
    pub format: TextFormat,
    pub legs: Vec<Leg>,
    pub repair: Vec<ContentKey>,
    pub revision: u64,
    owner: Arc<()>,
}
/// Immutable, engine-bound selection. No borrowed paths, sessions or weights.
#[derive(Clone, Debug)]
pub struct RoutePlan(Arc<PlanInfo>);
impl Deref for RoutePlan {
    type Target = PlanInfo;
    fn deref(&self) -> &PlanInfo {
        &self.0
    }
}
#[derive(Clone, Debug)]
pub enum Resolution {
    Ready(RoutePlan),
    NeedsInstall {
        missing: Vec<ContentKey>,
        repair: Vec<ContentKey>,
    },
}

/// Host-supplied estimates, in bytes. Loading includes the resident model.
/// A missing cost is unknown when a budget is enabled.
#[derive(Clone, Copy, Debug)]
pub struct Cost {
    pub resident: u64,
    pub loading: u64,
    pub session: u64,
    pub mapped_allowance: u64,
}
#[derive(Clone, Debug)]
pub struct Budget {
    pub limit: u64,
    pub costs: BTreeMap<ContentKey, Cost>,
}
pub(super) fn peak(
    keys: &[&ModelKey],
    cost_of: impl Fn(&ModelKey) -> std::result::Result<Cost, Code>,
) -> std::result::Result<u64, Code> {
    let mut session = 0u64;
    let mut unique = Vec::with_capacity(keys.len());
    for (i, k) in keys.iter().enumerate() {
        let c = cost_of(k)?;
        if c.loading < c.resident || c.resident == 0 {
            return Err(Code::BudgetUnknown);
        }
        // Each leg retains its own workspace until the entire job returns.
        session = session.checked_add(c.session).ok_or(Code::ResourceLimit)?;
        if !keys[..i].iter().any(|x| x.content == k.content) {
            unique.push(c);
        }
    }
    // Exchange argument: loading models in descending order of (loading - resident)
    // minimizes the serial cold-load peak regardless of leg direction.
    unique.sort_by_key(|c| std::cmp::Reverse(c.loading - c.resident));
    let (mut resident, mut peak) = (0u64, 0u64);
    for c in unique {
        resident = resident
            .checked_add(c.mapped_allowance)
            .ok_or(Code::ResourceLimit)?;
        peak = peak.max(resident.checked_add(c.loading).ok_or(Code::ResourceLimit)?);
        resident = resident
            .checked_add(c.resident)
            .ok_or(Code::ResourceLimit)?;
    }
    Ok(peak.max(resident.checked_add(session).ok_or(Code::ResourceLimit)?))
}
fn invalid() -> Box<Error> {
    error(Code::InvalidArgument, Stage::Resolve)
}
fn add<T: Eq>(list: &mut Vec<T>, v: T) {
    if !list.contains(&v) {
        list.push(v)
    }
}

struct Candidate<'a> {
    key: &'a ModelKey,
    health: Health,
    adjustments: Vec<Adjustment>,
}
impl Snapshot {
    pub(super) fn path(&self, dir: &Direction, allow: bool) -> Result<(Route, Vec<Direction>)> {
        let (s, t) = (dir.0.as_ref(), dir.1.as_ref());
        if s == t {
            return Ok((Route::Identity, vec![]));
        }
        if matches!((s, t), ("zh", "zh_hant") | ("zh_hant", "zh")) {
            return Err(error(Code::ScriptConversionUnsupported, Stage::Resolve).at(0, dir, None));
        }
        let exists = |d: &Direction| self.catalog.orders.contains_key(&(d.clone(), Tier::Auto));
        if exists(dir) {
            return Ok((Route::Direct, vec![dir.clone()]));
        }
        let unsupported =
            |i, d: &Direction| error(Code::UnsupportedDirection, Stage::Resolve).at(i, d, None);
        if !allow || s == "en" || t == "en" || matches!((s, t), ("no", "nb") | ("nb", "no")) {
            return Err(unsupported(0, dir));
        }
        let legs = vec![(dir.0.clone(), "en".into()), ("en".into(), dir.1.clone())];
        for (i, d) in legs.iter().enumerate() {
            if !exists(d) {
                return Err(unsupported(i, d));
            }
        }
        Ok((Route::Pivot, legs))
    }
    fn policy(&self, d: &Direction, tier: Tier) -> Vec<(ModelKey, Tier)> {
        self.catalog.orders[&(d.clone(), tier)]
            .iter()
            .map(|k| (k.clone(), self.catalog.models[k].tier))
            .collect()
    }
    fn candidates<'a>(
        &'a self,
        i: usize,
        dir: &Direction,
        o: &Options,
        repair: &mut Vec<ContentKey>,
    ) -> Result<Vec<Candidate<'a>>> {
        let list = &self.catalog.orders[&(dir.clone(), o.tier)];
        let lock = o.locks[i].as_ref();
        let fail = |code, k| error(code, Stage::Resolve).at(i, dir, k);
        if let Some(k) = lock {
            if &k.direction != dir {
                return Err(fail(Code::InvalidArgument, lock));
            }
            if !list.contains(k) {
                return Err(fail(Code::VersionUnavailable, lock));
            }
            if o.policy == Policy::Strict && self.catalog.models[k].tier != o.tier {
                return Err(fail(Code::InvalidArgument, lock));
            }
        }
        let mut causes = Vec::new();
        if o.tier != Tier::Auto && !list.iter().any(|k| self.catalog.models[k].tier == o.tier) {
            if o.policy == Policy::Strict {
                return Err(fail(Code::TierUnavailable, None));
            }
            causes.push(Adjustment::TierAbsent)
        }
        let mut approved = None;
        let mut denied = None;
        let mut out = Vec::new();
        for key in list {
            let m = &self.catalog.models[key];
            if lock.is_some_and(|l| l != key) || o.policy == Policy::Strict && m.tier != o.tier {
                continue;
            }
            if !m.approved {
                denied.get_or_insert(key);
                add(&mut causes, Adjustment::NotApproved);
                continue;
            }
            approved.get_or_insert(key);
            let health = self.health(&key.content);
            if health == Health::Corrupt {
                add(&mut causes, Adjustment::CorruptModel);
                add(repair, key.content);
                if lock.is_some() {
                    break;
                }
                continue;
            }
            out.push(Candidate {
                key,
                health,
                adjustments: causes.clone(),
            });
            if lock.is_some() {
                break;
            }
            if health == Health::Missing {
                add(&mut causes, Adjustment::NotInstalled)
            }
        }
        if approved.is_none() {
            return Err(fail(Code::ModelNotAllowed, lock.or(denied)));
        }
        if out.is_empty() {
            let mut e = fail(Code::IntegrityError, approved);
            e.packages = repair.clone();
            return Err(e);
        }
        Ok(out)
    }
    pub(super) fn resolve(
        &self,
        owner: &Arc<()>,
        o: &Options,
        budget: Option<&Budget>,
        auto_estimate: bool,
        mapped: bool,
    ) -> Result<Resolution> {
        if o.policy == Policy::Strict && o.tier == Tier::Auto {
            return Err(invalid());
        }
        let dir = (normalize(&o.source)?.into(), normalize(&o.target)?.into());
        let (route, dirs) = self.path(&dir, o.allow_pivot)?;
        if o.locks[dirs.len()..].iter().any(Option::is_some) {
            return Err(invalid());
        }
        let mut plan = PlanInfo {
            options: o.clone(),
            route,
            direction: dir,
            legs: Vec::new(),
            owner: owner.clone(),
            revision: self.catalog.revision,
            repair: Vec::new(),
            format: o.format.unwrap_or(match o.mode {
                GenerationMode::Guarded => TextFormat::Natural,
                GenerationMode::Mozilla => TextFormat::Faithful,
            }),
        };
        if route == Route::Identity {
            return Ok(Resolution::Ready(RoutePlan(Arc::new(plan))));
        }
        let mut lists = Vec::with_capacity(dirs.len());
        let mut damaged = None;
        for (i, dir) in dirs.iter().enumerate() {
            match self.candidates(i, dir, o, &mut plan.repair) {
                Ok(list) => lists.push(list),
                Err(e) if e.code == Code::IntegrityError => {
                    // Preserve the first failure's provenance, but inspect
                    // the remaining eligible legs for hard constraints and repair keys.
                    damaged.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(mut e) = damaged {
            e.packages = plan.repair;
            return Err(e);
        }
        let mut unknown = Vec::new();
        let mut reasons = [Vec::new(), Vec::new()];
        let mut best = None;
        // Prefer all-installed pairs, then one missing leg, then two. Preserve
        // the manifest's lexicographic ordering within each group.
        for a in 0..lists[0].len() {
            for b in 0..lists.get(1).map_or(1, Vec::len) {
                let ids = [a, b];
                let pair: Vec<_> = lists.iter().zip(ids).map(|(l, j)| &l[j]).collect();
                let missing = pair.iter().filter(|c| c.health == Health::Missing).count();
                let keys: Vec<_> = pair.iter().map(|c| c.key).collect();
                if let Some(budget) = budget {
                    let cost_of = |k: &ModelKey| {
                        budget
                            .costs
                            .get(&k.content)
                            .copied()
                            .or_else(|| {
                                auto_estimate.then(|| self.catalog.models[k].estimated_cost(mapped))
                            })
                            .ok_or(Code::BudgetUnknown)
                    };
                    let cost = peak(&keys, cost_of);
                    if !matches!(cost, Ok(n) if n <= budget.limit) {
                        for (i, k) in keys.iter().enumerate() {
                            if peak(&[k], cost_of) == Err(Code::BudgetUnknown) {
                                add(&mut unknown, k.content);
                                add(&mut reasons[i], Adjustment::BudgetUnknown)
                            } else if cost != Err(Code::BudgetUnknown) {
                                add(&mut reasons[i], Adjustment::Budget)
                            }
                        }
                        continue;
                    }
                }
                if missing > 0 {
                    if best.as_ref().is_none_or(|&(n, _)| n > missing) {
                        best = Some((missing, ids))
                    }
                    continue;
                }
                for (i, c) in pair.into_iter().enumerate() {
                    let mut adjustments = c.adjustments.clone();
                    if ids[i] != 0 {
                        for &reason in &reasons[i] {
                            add(&mut adjustments, reason)
                        }
                    }
                    plan.legs.push(Leg {
                        model: self.catalog.models[c.key].clone(),
                        generation: self.installed[&c.key.content].generation,
                        adjustments,
                        epoch: self.epoch[c.key],
                        policy: self.policy(&dirs[i], o.tier),
                    });
                }
                return Ok(Resolution::Ready(RoutePlan(Arc::new(plan))));
            }
        }
        if let Some((_, ids)) = best {
            let mut missing = Vec::new();
            for (list, j) in lists.iter().zip(ids) {
                if list[j].health == Health::Missing {
                    add(&mut missing, list[j].key.content)
                }
            }
            return Ok(Resolution::NeedsInstall {
                missing,
                repair: plan.repair,
            });
        }
        let mut e = error(
            if unknown.is_empty() {
                Code::ResourceLimit
            } else {
                Code::BudgetUnknown
            },
            Stage::Resolve,
        );
        if let Some((i, c)) = lists.iter().enumerate().find_map(|(i, l)| {
            l.iter()
                .find(|c| unknown.contains(&c.key.content))
                .map(|c| (i, c))
        }) {
            e = e.at(i, &c.key.direction, Some(c.key))
        }
        e.packages = if unknown.is_empty() {
            plan.repair
        } else {
            unknown
        };
        Err(e)
    }
    pub(super) fn check(&self, owner: &Arc<()>, plan: &RoutePlan) -> Result<()> {
        let stale = || error(Code::StalePlan, Stage::Acquire);
        if !Arc::ptr_eq(owner, &plan.owner)
            || self
                .path(&plan.direction, plan.options.allow_pivot)
                .map(|p| p.0)
                .ok()
                != Some(plan.route)
        {
            return Err(stale());
        }
        for (i, leg) in plan.legs.iter().enumerate() {
            let k = &leg.model.key;
            if self.epoch.get(k) != Some(&leg.epoch)
                || self.health(&k.content) != Health::Verified
                || self.installed[&k.content].generation != leg.generation
                || self.catalog.models.get(k) != Some(&leg.model)
                || leg.policy != self.policy(&k.direction, plan.options.tier)
            {
                return Err(stale().at(i, &k.direction, Some(k)));
            }
        }
        Ok(())
    }
}
