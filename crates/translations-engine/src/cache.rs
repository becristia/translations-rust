use super::*;
use std::{
    collections::BTreeMap,
    sync::{
        Condvar, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use translations::{Model, Translator};

/// Select the storage backend explicitly. None means accounting only, without
/// device-specific admission limits or automatic eviction.
#[derive(Clone)]
pub struct EngineConfig {
    pub budget: Option<Budget>,
    pub idle_cache_bytes: Option<u64>,
    pub max_tasks: Option<usize>,
    mapped: bool,
    auto_estimate: bool,
}
impl EngineConfig {
    pub fn owned() -> Self {
        Self {
            budget: None,
            idle_cache_bytes: None,
            max_tasks: None,
            mapped: false,
            auto_estimate: false,
        }
    }
    /// Enable budget enforcement using structural estimates from catalog
    /// metadata for any model without a host-calibrated Cost override.
    pub fn with_auto_budget(mut self, limit: u64) -> Self {
        self.budget = Some(Budget {
            limit,
            costs: BTreeMap::new(),
        });
        self.auto_estimate = true;
        self
    }
    /// Fall back to built-in structural estimates when a Cost key is absent.
    pub fn allow_auto_estimate(&mut self, enable: bool) {
        self.auto_estimate = enable;
    }
    /// # Safety
    /// Every registered installation, including later updates, must remain
    /// immutable and accessible until all its readers and mappings retire.
    #[cfg(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            target_os = "ios",
            target_os = "android",
            target_env = "ohos"
        )
    ))]
    pub unsafe fn mapped() -> Self {
        Self {
            mapped: true,
            ..Self::owned()
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Release {
    NotResident,
    Released,
    Deferred,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Invalidate {
    Corrupt(ContentKey),
    Revoke(ModelKey),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preload {
    Resident,
    Loaded,
    Skipped,
}
#[derive(Default, Debug)]
pub struct MemoryStats {
    pub resident: usize,
    pub in_flight: usize,
    pub loading: usize,
    pub loads: u64,
    pub hits: u64,
    pub load_generation: u64,
    pub model_estimate: u64,
    pub mapped_bytes: u64,
    pub mapped_allowance: u64,
    pub idle_sessions: u64,
    pub request_bytes: u64,
    pub reserved: u64,
    pub result_bytes: u64,
    pub cold_peak: usize,
}
#[derive(Debug, Default)]
pub struct Trim {
    pub released: u64,
    pub deferred: u64,
}
#[derive(Clone, Debug)]
pub struct ModelState {
    pub model: Arc<Descriptor>,
    pub health: Health,
    pub generation: Option<u64>,
    pub resident: bool,
}
#[derive(Clone, Debug)]
pub struct LanguageState {
    pub direction: Direction,
    pub route: Route,
    pub installed: bool,
    pub resident: bool,
}

struct Signal {
    stop: AtomicBool,
    engine: Weak<Inner>,
}
/// A one-shot signal. Each invocation registers its own private stop flag.
#[derive(Default)]
pub struct Cancel {
    flag: AtomicBool,
    listeners: Mutex<Vec<Weak<Signal>>>,
}
impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        let signals =
            std::mem::take(&mut *self.listeners.lock().unwrap_or_else(|e| e.into_inner()));
        for signal in signals.into_iter().filter_map(|s| s.upgrade()) {
            signal.stop.store(true, Ordering::Release);
            if let Some(engine) = signal.engine.upgrade() {
                let _lock = engine.state.lock().unwrap_or_else(|e| e.into_inner());
                engine.wake.notify_all()
            }
        }
    }
    fn register(&self, engine: &Arc<Inner>) -> Arc<Signal> {
        let mut listeners = self.listeners.lock().unwrap_or_else(|e| e.into_inner());
        listeners.retain(|l| l.strong_count() > 0);
        let signal = Arc::new(Signal {
            stop: AtomicBool::new(self.is_cancelled()),
            engine: Arc::downgrade(engine),
        });
        listeners.push(Arc::downgrade(&signal));
        signal
    }
}
struct Slot {
    model: Option<Model>,
    sessions: Vec<(GenerationMode, Translator)>,
    install: Arc<Installation>,
    spec: Arc<Descriptor>,
    deferred: bool,
    mapped: bool,
    last: u64,
    sequence: u64,
    cost: Cost,
}
impl Slot {
    fn bytes(&self) -> u64 {
        let resident = if self.model.is_some() {
            self.cost.resident
        } else {
            0
        };
        resident.saturating_add(self.session_bytes())
    }
    fn session_bytes(&self) -> u64 {
        self.sessions
            .iter()
            .map(|(_, s)| s.workspace_bytes() as u64)
            .sum()
    }
}
struct Task {
    pins: Vec<(u64, ModelKey)>,
    signal: Arc<Signal>,
    issue: Option<Box<Error>>,
    trimmed: bool,
    preload: bool,
    bytes: u64,
    session: u64,
}
struct Loader {
    id: u64,
    generation: u64,
    stop: Arc<AtomicBool>,
}
struct State {
    snapshot: Snapshot,
    config: EngineConfig,
    closed: bool,
    serial: u64,
    instances: BTreeMap<ContentKey, u64>,
    corrupt_gen: BTreeMap<ContentKey, u64>,
    slots: BTreeMap<u64, Slot>,
    tasks: BTreeMap<u64, Task>,
    cold: Option<Loader>,
    loads: u64,
    hits: u64,
    generation: u64,
    results: u64,
    active_loads: usize,
    retiring: usize,
    cold_peak: usize,
}
// Register a release under the state lock; only signal completion after
// the last removed session and model have actually dropped outside it.
struct Retired {
    engine: TranslationEngine,
    slots: Vec<Slot>,
    models: Vec<Model>,
    sessions: Vec<(GenerationMode, Translator)>,
    tracked: bool,
}
impl Retired {
    fn new(engine: &TranslationEngine) -> Self {
        Self {
            engine: engine.clone(),
            slots: Vec::new(),
            models: Vec::new(),
            sessions: Vec::new(),
            tracked: false,
        }
    }
    fn track(&mut self, state: &mut State) {
        if !self.tracked
            && (!self.slots.is_empty() || !self.models.is_empty() || !self.sessions.is_empty())
        {
            state.retiring += 1;
            self.tracked = true;
        }
    }
}
impl Drop for Retired {
    fn drop(&mut self) {
        if self.tracked {
            self.sessions.clear();
            self.models.clear();
            self.slots.clear();
            let mut state = self.engine.lock();
            state.retiring -= 1;
            self.engine.0.wake.notify_all();
        }
    }
}
struct Inner {
    owner: Arc<()>,
    state: Mutex<State>,
    wake: Condvar,
}
#[derive(Clone)]
pub struct TranslationEngine(Arc<Inner>);

impl State {
    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
    fn open(&self) -> Result<()> {
        if self.closed {
            Err(error(Code::Closed, Stage::Acquire))
        } else {
            Ok(())
        }
    }
    fn pinned(&self, id: u64) -> bool {
        self.tasks
            .values()
            .any(|t| t.pins.iter().any(|p| p.0 == id))
    }
    fn needed(&self, id: u64) -> bool {
        self.tasks
            .values()
            .any(|t| !t.signal.stop.load(Ordering::Acquire) && t.pins.iter().any(|p| p.0 == id))
    }
    fn needed_foreground(&self, id: u64) -> bool {
        self.tasks.values().any(|t| {
            !t.preload && !t.signal.stop.load(Ordering::Acquire) && t.pins.iter().any(|p| p.0 == id)
        })
    }
    fn loading(&self, id: u64) -> bool {
        self.cold.as_ref().is_some_and(|c| c.id == id)
    }
    fn current(&self, id: u64) -> bool {
        let key = self.slots[&id].install.content;
        self.instances.get(&key) == Some(&id)
            && self.snapshot.health(&key) == Health::Verified
            && self
                .snapshot
                .catalog
                .models()
                .any(|m| m.key.content == key && m.approved)
    }
    fn mark_corrupt(&mut self, content: ContentKey, generation: u64) {
        self.corrupt_gen
            .entry(content)
            .and_modify(|g| *g = (*g).max(generation))
            .or_insert(generation);
    }
    fn publish(&mut self, mut next: Snapshot) -> Result<()> {
        if next.catalog.revision < self.snapshot.catalog.revision {
            return Err(error(Code::InvalidCatalog, Stage::Resolve));
        }
        let old_layout: BTreeMap<_, _> = self
            .snapshot
            .catalog
            .models()
            .map(|m| (m.key.content, m.architecture))
            .collect();
        if next.catalog.models().any(|m| {
            old_layout
                .get(&m.key.content)
                .is_some_and(|&a| a != m.architecture)
        }) {
            return Err(error(Code::InvalidCatalog, Stage::Resolve));
        }
        let mut instances = BTreeMap::new();
        let mut newly_corrupt = Vec::new();
        for (&content, install) in &mut next.installed {
            if install.health == Health::Verified
                && let Some(&bad_gen) = self.corrupt_gen.get(&content)
                && install.generation <= bad_gen
            {
                return Err(error(Code::InvalidCatalog, Stage::Resolve));
            }
            let old = self.snapshot.installed.get(&content);
            if let Some(old) = old {
                if install.health == Health::Verified {
                    if old.health == Health::Verified
                        && (install.generation < old.generation
                            || install.generation == old.generation
                                && install.directory != old.directory)
                    {
                        return Err(error(Code::InvalidCatalog, Stage::Resolve));
                    }
                    if old.health == Health::Corrupt && install.generation <= old.generation {
                        return Err(error(Code::InvalidCatalog, Stage::Resolve));
                    }
                }
                if install == old {
                    *install = old.clone();
                    instances.insert(content, self.instances[&content]);
                    continue;
                }
            }
            if install.health == Health::Corrupt {
                let high = old.map_or(install.generation, |o| o.generation.max(install.generation));
                newly_corrupt.push((content, high));
            }
            instances.insert(content, self.next());
        }
        for (key, m) in &next.catalog.models {
            let same = self.snapshot.catalog.models.get(key) == Some(m)
                && self.instances.get(&key.content) == instances.get(&key.content);
            let epoch = if same {
                self.snapshot.epoch[key]
            } else {
                self.next()
            };
            next.epoch.insert(key.clone(), epoch);
        }
        for (content, high) in newly_corrupt {
            self.mark_corrupt(content, high);
        }
        self.instances = instances;
        self.snapshot = next;
        Ok(())
    }
    fn abort(&mut self, which: impl Fn(u64, &ModelKey) -> bool, code: Code, stage: Stage) {
        for task in self.tasks.values_mut() {
            if task.issue.is_some() {
                continue;
            }
            if let Some((i, (_, key))) = task
                .pins
                .iter()
                .enumerate()
                .find(|(_, (id, k))| which(*id, k))
            {
                let mut e = error(code, stage).at(i, &key.direction, Some(key));
                if code == Code::IntegrityError {
                    e.packages.push(key.content)
                }
                task.issue = Some(e);
                task.signal.stop.store(true, Ordering::Release)
            }
        }
    }
    fn stop_preloads(&mut self, code: Code) {
        for t in self.tasks.values_mut().filter(|t| t.preload) {
            t.issue.get_or_insert_with(|| error(code, Stage::Acquire));
            t.signal.stop.store(true, Ordering::Release)
        }
    }
    fn idle(&self) -> u64 {
        self.slots.iter().fold(0u64, |n, (&id, s)| {
            let bytes = if self.pinned(id) {
                s.session_bytes()
            } else {
                s.bytes()
            };
            n.saturating_add(bytes)
        })
    }
    fn sweep(&mut self, trash: &mut Retired) {
        if let Some(c) = self.cold.as_ref()
            && !self.needed(c.id)
        {
            c.stop.store(true, Ordering::Release)
        }
        let mut candidates = Vec::new();
        for (&id, s) in &self.slots {
            if !self.pinned(id)
                && !self.loading(id)
                && (self.closed || s.model.is_none() || s.deferred || !self.current(id))
            {
                candidates.push(id)
            }
        }
        for id in candidates {
            trash.slots.push(self.slots.remove(&id).unwrap())
        }
        let target = self.config.idle_cache_bytes.unwrap_or(u64::MAX);
        if target == 0 {
            for slot in self.slots.values_mut() {
                trash.sessions.append(&mut slot.sessions)
            }
        }
        if self.idle() > target || self.over_budget() {
            let mut order: Vec<_> = self.slots.iter().map(|(&id, s)| (s.last, id)).collect();
            order.sort_unstable();
            for &(_, id) in &order {
                if self.idle() <= target && !self.over_budget() {
                    break;
                }
                trash
                    .sessions
                    .append(&mut self.slots.get_mut(&id).unwrap().sessions)
            }
            for (_, id) in order {
                if self.idle() <= target && !self.over_budget() {
                    break;
                }
                if !self.pinned(id) && !self.loading(id) {
                    trash.slots.push(self.slots.remove(&id).unwrap())
                }
            }
        }
        trash.track(self);
    }
    // Count each physical slot once. Pending loads are simulated in optimal
    // descending (loading - resident) order, with one loader active at a time.
    fn required(&self) -> u128 {
        self.required_with(None, &[], false, false)
    }

    // Minimum peak after sweeping all reclaimable idle sessions and unpinned models.
    fn required_reclaimed(&self) -> u128 {
        self.required_with(None, &[], true, false)
    }

    // With a candidate, compute the minimum possible peak after dropping all
    // reclaimable sessions and unpinned models. When evict_idle_pins is true,
    // unpinned resident pins of the candidate are also treated as cold so an
    // idle cached model cannot self-block a heavier leg. Nothing is mutated.
    fn required_with(
        &self,
        candidate: Option<&Task>,
        fresh: &[(u64, Slot)],
        reclaim_idle: bool,
        evict_idle_pins: bool,
    ) -> u128 {
        let mut n = self.results as u128;
        let mut cold = Vec::new();
        let mut after = BTreeMap::<usize, u128>::new();
        let mut pending_id = BTreeMap::new();
        for (id, s) in self
            .slots
            .iter()
            .map(|(&id, s)| (id, s))
            .chain(fresh.iter().map(|(id, s)| (*id, s)))
        {
            let pinned_existing = self.pinned(id) || self.loading(id);
            let pinned_candidate = candidate.is_some_and(|new| new.pins.iter().any(|p| p.0 == id));
            if candidate.is_some() || reclaim_idle {
                if !pinned_existing && !pinned_candidate {
                    continue;
                }
            } else {
                n += s.session_bytes() as u128;
            }
            let treat_cold =
                s.model.is_none() || (evict_idle_pins && !pinned_existing && pinned_candidate);
            if !treat_cold {
                n += s.cost.resident as u128 + s.cost.mapped_allowance as u128
            } else {
                cold.push((
                    std::cmp::Reverse(s.cost.loading.saturating_sub(s.cost.resident)),
                    s.sequence,
                    id,
                    s.cost,
                ));
            }
        }
        cold.sort_by_key(|c| (c.0, c.1));
        for (rank, &(_, _, id, _)) in cold.iter().enumerate() {
            pending_id.insert(id, rank);
        }
        for t in self.tasks.values().chain(candidate) {
            n += t.bytes as u128;
            // Once the last pin of a task is loaded, its session may overlap
            // any following loader, even when other requests are still cold.
            let last = t
                .pins
                .iter()
                .filter_map(|(id, _)| pending_id.get(id).copied())
                .max();
            if let Some(rank) = last {
                *after.entry(rank).or_default() += t.session as u128;
            } else {
                n += t.session as u128
            }
        }
        let mut max = n;
        for (rank, (_, _, _, c)) in cold.into_iter().enumerate() {
            n += c.mapped_allowance as u128;
            max = max.max(n + c.loading as u128);
            n += c.resident as u128 + after.get(&rank).copied().unwrap_or(0);
        }
        max.max(n)
    }
    fn over_budget(&self) -> bool {
        self.config
            .budget
            .as_ref()
            .is_some_and(|b| self.required() > b.limit as u128)
    }
    fn cost_for(&self, leg: &Descriptor) -> std::result::Result<Cost, Code> {
        let Some(budget) = &self.config.budget else {
            let size = leg.file_bytes();
            return Ok(Cost {
                resident: size,
                loading: size,
                session: 0,
                mapped_allowance: 0,
            });
        };
        budget
            .costs
            .get(&leg.key.content)
            .copied()
            .or_else(|| {
                self.config
                    .auto_estimate
                    .then(|| leg.estimated_cost(self.config.mapped))
            })
            .ok_or(Code::BudgetUnknown)
    }
}
impl TranslationEngine {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn wait<'a>(&self, s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.0.wake.wait(s).unwrap_or_else(|e| e.into_inner())
    }
    pub fn open(config: EngineConfig, inv: Inventory<'_>) -> Result<Self> {
        let mut snapshot = Snapshot::new(inv)?;
        let mut serial = 0;
        let instances = snapshot
            .installed
            .keys()
            .map(|&k| {
                serial += 1;
                (k, serial)
            })
            .collect();
        for k in snapshot.catalog.models.keys() {
            serial += 1;
            snapshot.epoch.insert(k.clone(), serial);
        }
        let corrupt_gen = snapshot
            .installed
            .iter()
            .filter(|(_, i)| i.health == Health::Corrupt)
            .map(|(&k, i)| (k, i.generation))
            .collect();
        Ok(Self(Arc::new(Inner {
            owner: Arc::new(()),
            wake: Condvar::new(),
            state: Mutex::new(State {
                config,
                snapshot,
                closed: false,
                serial,
                instances,
                corrupt_gen,
                slots: BTreeMap::new(),
                tasks: BTreeMap::new(),
                cold: None,
                loads: 0,
                hits: 0,
                generation: 0,
                results: 0,
                active_loads: 0,
                retiring: 0,
                cold_peak: 0,
            }),
        })))
    }
    pub fn resolve(&self, o: &Options) -> Result<Resolution> {
        let s = self.lock();
        s.open()?;
        s.snapshot.resolve(
            &self.0.owner,
            o,
            s.config.budget.as_ref(),
            s.config.auto_estimate,
            s.config.mapped,
        )
    }
    pub fn update_inventory(&self, catalog: &[u8], installed: Vec<Installation>) -> Result<()> {
        let snapshot = Snapshot::new(Inventory { catalog, installed })?;
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        s.publish(snapshot)?;
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        Ok(())
    }
    /// Atomically merge/update calibrated model costs and publish an inventory update.
    pub fn update_inventory_with_costs(
        &self,
        catalog: &[u8],
        installed: Vec<Installation>,
        costs: BTreeMap<ContentKey, Cost>,
    ) -> Result<()> {
        if costs
            .values()
            .any(|c| c.loading < c.resident || c.resident == 0)
        {
            return Err(error(Code::InvalidArgument, Stage::Acquire));
        }
        let snapshot = Snapshot::new(Inventory { catalog, installed })?;
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        if s.config.budget.is_none() {
            return Err(error(Code::BudgetUnknown, Stage::Acquire));
        }
        s.publish(snapshot)?;
        let mapped = s.config.mapped;
        for (&content, &cost) in &costs {
            if let Some(&id) = s.instances.get(&content)
                && let Some(slot) = s.slots.get_mut(&id)
                && slot.mapped == mapped
            {
                slot.cost = cost;
            }
        }
        if let Some(budget) = s.config.budget.as_mut() {
            budget.costs.extend(costs);
        }
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        Ok(())
    }
    /// Merge host-calibrated Cost overrides for newly added or recalibrated models.
    pub fn update_costs(&self, costs: BTreeMap<ContentKey, Cost>) -> Result<()> {
        if costs
            .values()
            .any(|c| c.loading < c.resident || c.resident == 0)
        {
            return Err(error(Code::InvalidArgument, Stage::Acquire));
        }
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        if s.config.budget.is_none() {
            return Err(error(Code::BudgetUnknown, Stage::Acquire));
        }
        let mapped = s.config.mapped;
        for (&content, &cost) in &costs {
            if let Some(&id) = s.instances.get(&content)
                && let Some(slot) = s.slots.get_mut(&id)
                && slot.mapped == mapped
            {
                slot.cost = cost;
            }
        }
        if let Some(budget) = s.config.budget.as_mut() {
            budget.costs.extend(costs);
        }
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        Ok(())
    }
    pub fn set_memory_limit(&self, limit: u64) -> Result<()> {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        s.config
            .budget
            .as_mut()
            .ok_or_else(|| error(Code::BudgetUnknown, Stage::Acquire))?
            .limit = limit;
        s.sweep(&mut trash);
        Ok(())
    }
    pub fn set_idle_cache_bytes(&self, bytes: Option<u64>) -> Result<()> {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        s.config.idle_cache_bytes = bytes;
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        Ok(())
    }
    pub fn set_max_tasks(&self, limit: Option<usize>) -> Result<()> {
        if limit == Some(0) {
            return Err(error(Code::InvalidArgument, Stage::Acquire));
        }
        let mut s = self.lock();
        s.open()?;
        s.config.max_tasks = limit;
        Ok(())
    }
    pub fn list_models(&self) -> Result<Vec<ModelState>> {
        let s = self.lock();
        s.open()?;
        Ok(Self::models(&s))
    }
    fn models(s: &State) -> Vec<ModelState> {
        s.snapshot
            .catalog
            .models
            .values()
            .filter(|m| m.approved)
            .map(|m| {
                let c = &m.key.content;
                ModelState {
                    model: m.clone(),
                    health: s.snapshot.health(c),
                    generation: s.snapshot.installed.get(c).map(|i| i.generation),
                    resident: s
                        .instances
                        .get(c)
                        .and_then(|id| s.slots.get(id))
                        .is_some_and(|v| v.model.is_some()),
                }
            })
            .collect()
    }
    pub fn list_languages(&self) -> Result<Vec<LanguageState>> {
        Ok(self.list_inventory()?.1)
    }
    /// Both lists from the same inventory revision.
    pub fn list_inventory(&self) -> Result<(Vec<ModelState>, Vec<LanguageState>)> {
        let s = self.lock();
        s.open()?;
        let models = Self::models(&s);
        let mut edges = BTreeMap::new();
        for m in &models {
            let e = edges
                .entry(m.model.key.direction.clone())
                .or_insert((false, false));
            e.0 |= m.health == Health::Verified;
            e.1 |= m.resident;
        }
        let mut output = BTreeMap::new();
        for ((a, b), &(installed, resident)) in &edges {
            let direction = (a.clone(), b.clone());
            output.insert(
                direction.clone(),
                LanguageState {
                    direction,
                    route: Route::Direct,
                    installed,
                    resident,
                },
            );
        }
        for ((a, b), &(ai, ar)) in &edges {
            if b.as_ref() != "en" {
                continue;
            }
            for ((c, d), &(bi, br)) in &edges {
                if c.as_ref() != "en" {
                    continue;
                }
                let direction = (a.clone(), d.clone());
                if matches!(s.snapshot.path(&direction, true), Ok((Route::Pivot, _))) {
                    output.insert(
                        direction.clone(),
                        LanguageState {
                            direction,
                            route: Route::Pivot,
                            installed: ai && bi,
                            resident: ar && br,
                        },
                    );
                }
            }
        }
        Ok((models, output.into_values().collect()))
    }
    pub fn memory_stats(&self) -> MemoryStats {
        let s = self.lock();
        let mut m = MemoryStats {
            in_flight: s.tasks.len() + s.retiring,
            loading: s.active_loads.max(usize::from(s.cold.is_some())),
            loads: s.loads,
            hits: s.hits,
            load_generation: s.generation,
            cold_peak: s.cold_peak,
            result_bytes: s.results,
            request_bytes: s.tasks.values().map(|t| t.bytes).sum(),
            reserved: s.required().min(u64::MAX as u128) as u64,
            ..Default::default()
        };
        for slot in s.slots.values().filter(|v| v.model.is_some()) {
            m.resident += 1;
            m.model_estimate = m.model_estimate.saturating_add(slot.cost.resident);
            m.idle_sessions += slot.session_bytes();
            if slot.mapped {
                m.mapped_bytes += slot.spec.files[0].bytes;
                m.mapped_allowance += slot.cost.mapped_allowance
            }
        }
        m
    }
    pub fn unload(&self, key: &ContentKey) -> Release {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        let Some(id) = s.instances.get(key).copied() else {
            return Release::NotResident;
        };
        let Some(slot) = s.slots.get_mut(&id) else {
            return Release::NotResident;
        };
        slot.deferred = true;
        s.sweep(&mut trash);
        if s.slots.contains_key(&id) {
            Release::Deferred
        } else {
            Release::Released
        }
    }
    pub fn trim_memory(&self, target: u64) -> Trim {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        if target == 0 {
            s.stop_preloads(Code::Cancelled)
        }
        // An active loader still holds a reservation. Queued legs have
        // neither a resident model nor an allocation to release yet.
        let total = |state: &State| {
            state.slots.iter().fold(0u64, |n, (&id, slot)| {
                let amount = if state.loading(id) {
                    slot.cost.resident
                } else {
                    slot.bytes()
                };
                n.saturating_add(amount)
            })
        };
        let before = total(&s);
        if target == 0 || before > target {
            for task in s.tasks.values_mut() {
                task.trimmed = true;
            }
            let mut order: Vec<_> = s
                .slots
                .iter()
                .map(|(&id, v)| (s.pinned(id) || s.loading(id), v.last, id))
                .collect();
            order.sort_unstable();
            let mut left = before;
            for &(_, _, id) in &order {
                if target != 0 && left <= target {
                    break;
                }
                let slot = s.slots.get_mut(&id).unwrap();
                left = left.saturating_sub(slot.session_bytes());
                trash.sessions.append(&mut slot.sessions);
            }
            for (_, _, id) in order {
                if target != 0 && left <= target {
                    break;
                }
                let loaded = s.loading(id);
                let slot = s.slots.get_mut(&id).unwrap();
                slot.deferred = true;
                if loaded || slot.model.is_some() {
                    left = left.saturating_sub(slot.cost.resident);
                }
            }
        }
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        let left = total(&s);
        Trim {
            released: before.saturating_sub(left),
            deferred: left.saturating_sub(target),
        }
    }
    pub fn invalidate(&self, what: Invalidate) -> Result<()> {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        let bad = || error(Code::InvalidArgument, Stage::Acquire);
        match what {
            Invalidate::Corrupt(c) => {
                let id = *s.instances.get(&c).ok_or_else(bad)?;
                let inst = Arc::make_mut(s.snapshot.installed.get_mut(&c).unwrap());
                inst.health = Health::Corrupt;
                let generation = inst.generation;
                s.mark_corrupt(c, generation);
                let bad_ids: Vec<u64> = s
                    .slots
                    .iter()
                    .filter(|(_, slot)| {
                        slot.install.content == c && slot.install.generation <= generation
                    })
                    .map(|(&slot_id, _)| slot_id)
                    .collect();
                for &slot_id in &bad_ids {
                    if let Some(slot) = s.slots.get_mut(&slot_id) {
                        slot.deferred = true;
                    }
                }
                s.abort(
                    |n, _| n == id || bad_ids.contains(&n),
                    Code::IntegrityError,
                    Stage::Acquire,
                )
            }
            Invalidate::Revoke(key) => {
                Arc::make_mut(s.snapshot.catalog.models.get_mut(&key).ok_or_else(bad)?).approved =
                    false;
                let epoch = s.next();
                s.snapshot.epoch.insert(key.clone(), epoch);
                s.abort(|_, k| k == &key, Code::ModelNotAllowed, Stage::Acquire)
            }
        }
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        Ok(())
    }
    pub fn close(&self) {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.closed = true;
        s.stop_preloads(Code::Closed);
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        drop(s);
        if trash.tracked {
            // The closing caller may be a UI thread. On spawn failure the
            // closure itself is dropped here and still settles its ticket.
            let _ = thread::Builder::new()
                .name("translation-release".into())
                .spawn(move || drop(trash));
        }
    }
    /// Close admission and wait for the last model reader and all pending
    /// unmaps. Call on a background thread, never inside a request callback.
    /// Result buffers can outlive this barrier and do not hold model files.
    pub fn close_and_wait(&self) {
        self.close();
        let mut s = self.lock();
        while !s.tasks.is_empty() || s.cold.is_some() || s.active_loads != 0 || s.retiring != 0 {
            s = self.wait(s);
        }
    }

    pub fn preload(&self, plan: &RoutePlan, cancel: &Cancel) -> Result<Vec<Preload>> {
        let (mut job, states) = self.admit(plan, cancel, 0, true)?;
        job.acquire()?;
        job.check()?;
        Ok(states)
    }
    pub(super) fn check_request(&self, plan: &RoutePlan, cancel: &Cancel) -> Result<()> {
        let s = self.lock();
        s.open()?;
        s.snapshot.check(&self.0.owner, plan)?;
        if cancel.is_cancelled() {
            return Err(error(Code::Cancelled, Stage::Acquire));
        }
        Ok(())
    }
    pub(super) fn check_empty(&self, plan: &RoutePlan, cancel: &Cancel) -> Result<()> {
        let s = self.lock();
        s.open()?;
        s.snapshot.check(&self.0.owner, plan)?;
        if cancel.is_cancelled() {
            return Err(error(Code::Cancelled, Stage::Acquire));
        }
        if !plan.legs.is_empty()
            && let Some(budget) = &s.config.budget
        {
            let keys: Vec<_> = plan.legs.iter().map(|l| &l.model.key).collect();
            let cost = peak(&keys, |k| {
                plan.legs
                    .iter()
                    .find(|l| &l.model.key == k)
                    .ok_or(Code::BudgetUnknown)
                    .and_then(|l| s.cost_for(&l.model))
            })
            .map_err(|c| error(c, Stage::Acquire))?;
            if cost > budget.limit {
                return Err(error(Code::ResourceLimit, Stage::Acquire));
            }
        }
        Ok(())
    }

    pub(super) fn admit(
        &self,
        plan: &RoutePlan,
        cancel: &Cancel,
        bytes: u64,
        preload: bool,
    ) -> Result<(Job, Vec<Preload>)> {
        let signal = cancel.register(&self.0);
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        s.open()?;
        s.snapshot.check(&self.0.owner, plan)?;
        if signal.stop.load(Ordering::Acquire) {
            return Err(error(Code::Cancelled, Stage::Acquire));
        }
        let keys: Vec<_> = plan.legs.iter().map(|l| &l.model.key).collect();
        if !keys.is_empty()
            && s.config
                .max_tasks
                .is_some_and(|n| s.tasks.values().filter(|t| !t.pins.is_empty()).count() >= n)
        {
            return Err(error(Code::Busy, Stage::Acquire));
        }
        let mut session = 0;
        let mut leg_costs = Vec::with_capacity(plan.legs.len());
        for leg in &plan.legs {
            leg_costs.push(
                s.cost_for(&leg.model)
                    .map_err(|c| error(c, Stage::Acquire))?,
            );
        }
        if !keys.is_empty()
            && let Some(budget) = &s.config.budget
        {
            let cost = peak(&keys, |k| {
                plan.legs
                    .iter()
                    .zip(&leg_costs)
                    .find(|(l, _)| &l.model.key == k)
                    .map(|(_, &c)| c)
                    .ok_or(Code::BudgetUnknown)
            })
            .map_err(|c| error(c, Stage::Acquire))?;
            if cost as u128 + bytes as u128 > budget.limit as u128 {
                return Err(error(Code::ResourceLimit, Stage::Acquire));
            }
            if !preload {
                session = leg_costs
                    .iter()
                    .map(|c| c.session)
                    .try_fold(0u64, u64::checked_add)
                    .ok_or_else(|| error(Code::ResourceLimit, Stage::Acquire))?
            }
        }
        let mut fresh = Vec::new();
        let mut pins = Vec::new();
        let mut skipped = Vec::with_capacity(plan.legs.len());
        let mut planned_idle = 0u64;
        let mut planned_slots = Vec::new();
        let id = s.serial + 1;
        for (leg, &cost) in plan.legs.iter().zip(&leg_costs) {
            let key = &leg.model.key;
            let n = s.instances[&key.content];
            let resident = s.slots.get(&n).is_some_and(|slot| slot.model.is_some());
            if preload
                && !resident
                && let Some(cap) = s.config.idle_cache_bytes
            {
                let added = if planned_slots.contains(&n) {
                    0
                } else {
                    cost.resident
                };
                if cap == 0 || planned_idle.saturating_add(added) > cap {
                    skipped.push(true);
                    continue;
                }
            }
            skipped.push(false);
            if !planned_slots.contains(&n) {
                planned_slots.push(n);
                planned_idle = planned_idle.saturating_add(cost.resident);
            }
            if !s.slots.contains_key(&n) && !pins.iter().any(|(slot, _)| *slot == n) {
                fresh.push((
                    n,
                    Slot {
                        install: s.snapshot.installed[&key.content].clone(),
                        cost,
                        spec: leg.model.clone(),
                        sequence: id + 1 + fresh.len() as u64,
                        model: None,
                        sessions: Vec::new(),
                        last: id,
                        deferred: false,
                        mapped: s.config.mapped,
                    },
                ));
            }
            pins.push((n, key.clone()));
        }
        let task = Task {
            pins,
            signal: signal.clone(),
            bytes,
            session,
            preload,
            issue: None,
            trimmed: false,
        };
        let mut evict_idle_pins = false;
        if !task.pins.is_empty()
            && let Some(b) = &s.config.budget
            && s.required_with(Some(&task), &fresh, false, false) > b.limit as u128
        {
            if s.required_with(Some(&task), &fresh, false, true) <= b.limit as u128 {
                evict_idle_pins = true;
            } else {
                return Err(error(Code::Busy, Stage::Acquire));
            }
        }
        // Commit only once admission is certain, under the same lock.
        s.serial = id + fresh.len() as u64;
        s.slots.extend(fresh);
        if evict_idle_pins {
            let pin_ids: Vec<u64> = task.pins.iter().map(|(n, _)| *n).collect();
            for n in pin_ids {
                if !s.pinned(n) && !s.loading(n) {
                    let slot = s.slots.get_mut(&n).unwrap();
                    if let Some(model) = slot.model.take() {
                        trash.models.push(model);
                    }
                    trash.sessions.append(&mut slot.sessions);
                }
            }
        }
        let mut states = Vec::with_capacity(plan.legs.len());
        let mut pin_iter = task.pins.iter();
        for was_skipped in skipped {
            if was_skipped {
                states.push(Preload::Skipped);
                continue;
            }
            let (n, _) = pin_iter.next().unwrap();
            let slot = s.slots.get_mut(n).unwrap();
            slot.deferred = false;
            slot.last = id;
            if slot.model.is_some() {
                s.hits += 1;
                states.push(Preload::Resident);
            } else {
                states.push(Preload::Loaded);
            }
        }
        let has_pins = !task.pins.is_empty();
        s.tasks.insert(id, task);
        if has_pins {
            s.sweep(&mut trash);
        } else {
            trash.track(&mut s);
        }
        drop(s);
        Ok((
            Job {
                engine: self.clone(),
                id,
                signal,
                mode: plan.options.mode,
                sessions: Vec::new(),
                reuse: false,
            },
            states,
        ))
    }
    fn start(
        &self,
        id: u64,
        generation: u64,
        install: Arc<Installation>,
        spec: Arc<Descriptor>,
        mapped: bool,
        stop: Arc<AtomicBool>,
    ) {
        let engine = self.clone();
        let spawned = thread::Builder::new()
            .name("translation-load".into())
            .spawn(move || {
                struct ActiveLoad(TranslationEngine);
                impl Drop for ActiveLoad {
                    fn drop(&mut self) {
                        let mut state = self.0.lock();
                        state.active_loads -= 1;
                        self.0.0.wake.notify_all();
                    }
                }
                {
                    let mut state = engine.lock();
                    state.active_loads += 1;
                    state.cold_peak = state.cold_peak.max(state.active_loads);
                }
                let _active = ActiveLoad(engine.clone());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    match loader::load(&spec, &install, mapped, &stop) {
                        Ok(model) => Ok(model),
                        Err(loader::LoadError::Code(code)) => Err(code),
                        Err(loader::LoadError::MapEstablish) => {
                            if !mapped {
                                return Err(Code::Io);
                            }
                            if !engine.fallback_to_owned(id, generation, &spec, &stop)? {
                                return Err(Code::Cancelled);
                            }
                            loader::load(&spec, &install, false, &stop).map_err(|e| match e {
                                loader::LoadError::Code(code) => code,
                                loader::LoadError::MapEstablish => Code::Io,
                            })
                        }
                    }
                }))
                .unwrap_or(Err(Code::Io));
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    engine.finish(id, generation, result);
                }));
                drop((install, spec, stop));
            });
        if spawned.is_err() {
            self.finish(id, generation, Err(Code::ResourceLimit))
        }
    }
    fn fallback_to_owned(
        &self,
        id: u64,
        generation: u64,
        spec: &Descriptor,
        stop: &AtomicBool,
    ) -> std::result::Result<bool, Code> {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        if !s
            .cold
            .as_ref()
            .is_some_and(|c| c.id == id && c.generation == generation)
            || stop.load(Ordering::Acquire)
            || !s.needed(id)
        {
            return Ok(false);
        }
        let has_budget = s.config.budget.is_some();
        if let Some(limit) = s.config.budget.as_ref().map(|b| b.limit as u128) {
            let est = spec.estimated_cost(false);
            let old_cost = s.slots[&id].cost;
            let owned = Cost {
                resident: old_cost.resident.max(est.resident),
                loading: old_cost.loading.max(est.loading),
                session: old_cost.session.max(est.session),
                mapped_allowance: 0,
            };
            {
                let slot = s.slots.get_mut(&id).unwrap();
                slot.cost = owned;
                slot.mapped = false;
            }
            if s.required() > limit {
                if s.required_reclaimed() <= limit {
                    s.sweep(&mut trash);
                } else {
                    let slot = s.slots.get_mut(&id).unwrap();
                    slot.cost = old_cost;
                    slot.mapped = true;
                    return Err(Code::ResourceLimit);
                }
            }
        } else if let Some(slot) = s.slots.get_mut(&id) {
            slot.mapped = false;
        }
        drop(s);
        drop(trash);
        if has_budget {
            let mut s = self.lock();
            while s.retiring != 0
                && s.cold
                    .as_ref()
                    .is_some_and(|c| c.id == id && c.generation == generation)
                && !stop.load(Ordering::Acquire)
                && s.needed(id)
            {
                s = self.wait(s);
            }
            let active = s
                .cold
                .as_ref()
                .is_some_and(|c| c.id == id && c.generation == generation)
                && !stop.load(Ordering::Acquire)
                && s.needed(id);
            return Ok(active);
        }
        Ok(true)
    }
    fn finish(&self, id: u64, generation: u64, result: std::result::Result<Model, Code>) {
        let mut trash = Retired::new(self);
        let mut s = self.lock();
        if !s
            .cold
            .as_ref()
            .is_some_and(|c| c.id == id && c.generation == generation)
        {
            return;
        }
        let cold = s.cold.take().unwrap();
        if !cold.stop.load(Ordering::Acquire) && s.needed(id) {
            if let Err(code) = result {
                let key = s.slots[&id].install.content;
                if code == Code::IntegrityError && s.instances.get(&key) == Some(&id) {
                    let inst = Arc::make_mut(s.snapshot.installed.get_mut(&key).unwrap());
                    inst.health = Health::Corrupt;
                    let bad_gen = inst.generation;
                    s.mark_corrupt(key, bad_gen);
                }
                s.abort(|n, _| n == id, code, Stage::Load);
                trash.slots.push(s.slots.remove(&id).unwrap())
            } else {
                s.slots.get_mut(&id).unwrap().model = result.as_ref().ok().cloned()
            }
        }
        s.sweep(&mut trash);
        self.0.wake.notify_all();
        drop(s);
        drop(result);
    }
}

pub(super) struct Job {
    engine: TranslationEngine,
    id: u64,
    signal: Arc<Signal>,
    mode: GenerationMode,
    pub sessions: Vec<Translator>,
    pub reuse: bool,
}
impl Job {
    pub fn flag(&self) -> &AtomicBool {
        &self.signal.stop
    }
    fn verify(&self, s: &State) -> Result<()> {
        if let Some(issue) = &s.tasks[&self.id].issue {
            return Err(issue.clone());
        }
        if self.flag().load(Ordering::Acquire) {
            return Err(error(Code::Cancelled, Stage::Acquire));
        }
        Ok(())
    }
    pub fn check(&self) -> Result<()> {
        self.verify(&self.engine.lock())
    }
    pub fn acquire(&mut self) -> Result<()> {
        let mut s = self.engine.lock();
        loop {
            self.verify(&s)?;
            let task = &s.tasks[&self.id];
            if !task.pins.is_empty() && s.retiring != 0 && s.config.budget.is_some() {
                s = self.engine.wait(s);
                continue;
            }
            if task.pins.iter().all(|(id, _)| s.slots[id].model.is_some()) {
                if task.preload {
                    return Ok(());
                }
                let pins = task.pins.clone();
                let mut sessions = Vec::new();
                for (id, _) in pins {
                    let slot = s.slots.get_mut(&id).unwrap();
                    let cached = slot
                        .sessions
                        .iter()
                        .position(|(m, _)| *m == self.mode)
                        .map(|p| slot.sessions.swap_remove(p).1);
                    sessions.push((slot.model.clone().unwrap(), cached));
                }
                drop(s);
                for (model, session) in sessions {
                    self.sessions.push(match session {
                        Some(v) => v,
                        None => model
                            .translator_with_mode(self.mode)
                            .map_err(|_| error(Code::ResourceLimit, Stage::Acquire))?,
                    })
                }
                return self.check();
            }
            if s.cold.is_none()
                && s.active_loads == 0
                && s.retiring == 0
                && let Some((&id, slot)) = s
                    .slots
                    .iter()
                    .filter(|(id, v)| v.model.is_none() && s.needed(**id))
                    .min_by_key(|(id, v)| {
                        let delta =
                            std::cmp::Reverse(v.cost.loading.saturating_sub(v.cost.resident));
                        let background = !s.needed_foreground(**id);
                        if s.config.budget.is_some() {
                            (false, delta, background, v.sequence)
                        } else {
                            (background, delta, false, v.sequence)
                        }
                    })
            {
                let install = slot.install.clone();
                let spec = slot.spec.clone();
                let mapped = slot.mapped;
                let stop = Arc::new(AtomicBool::new(false));
                s.generation += 1;
                let generation = s.generation;
                s.loads += 1;
                s.cold = Some(Loader {
                    id,
                    generation,
                    stop: stop.clone(),
                });
                drop(s);
                self.engine
                    .start(id, generation, install, spec, mapped, stop);
                s = self.engine.lock();
                continue;
            }
            s = self.engine.wait(s);
        }
    }
    pub fn account_rows(&self, per_row: &[u64]) -> Result<Vec<Charge>> {
        let total = per_row
            .iter()
            .try_fold(0u64, |acc, &b| acc.checked_add(b))
            .ok_or_else(|| error(Code::ResourceLimit, Stage::Compose))?;
        let mut trash = Retired::new(&self.engine);
        let mut s = self.engine.lock();
        self.verify(&s)?;
        let (old_bytes, old_session, identity) = {
            let task = s.tasks.get_mut(&self.id).unwrap();
            let old = (task.bytes, task.session, task.pins.is_empty());
            task.bytes = 0;
            task.session = 0;
            old
        };
        let Some(next) = s.results.checked_add(total) else {
            let task = s.tasks.get_mut(&self.id).unwrap();
            task.bytes = old_bytes;
            task.session = old_session;
            return Err(error(Code::ResourceLimit, Stage::Compose));
        };
        s.results = next;
        if !identity
            && let Some(b) = &s.config.budget
            && s.required() > b.limit as u128
        {
            if s.required_reclaimed() <= b.limit as u128 {
                s.sweep(&mut trash);
            } else {
                s.results -= total;
                let task = s.tasks.get_mut(&self.id).unwrap();
                task.bytes = old_bytes;
                task.session = old_session;
                return Err(error(Code::ResourceLimit, Stage::Compose));
            }
        }
        Ok(per_row
            .iter()
            .map(|&bytes| Charge {
                owner: Arc::downgrade(&self.engine.0),
                bytes,
            })
            .collect())
    }
    #[cfg(test)]
    pub fn account(&self, bytes: u64) -> Result<Arc<Charge>> {
        self.account_rows(&[bytes])
            .map(|mut charges| Arc::new(charges.pop().unwrap()))
    }
}
pub(super) struct Charge {
    owner: Weak<Inner>,
    bytes: u64,
}
impl Drop for Charge {
    fn drop(&mut self) {
        if let Some(e) = self.owner.upgrade() {
            e.state.lock().unwrap_or_else(|e| e.into_inner()).results -= self.bytes;
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        let mut trash = Retired::new(&self.engine);
        let mut s = self.engine.lock();
        let task = s.tasks.remove(&self.id).unwrap();
        let last = s.next();
        if self.reuse && !task.trimmed && !self.flag().load(Ordering::Acquire) && !s.closed {
            for ((id, _), session) in task.pins.into_iter().zip(self.sessions.drain(..)) {
                let slot = s.slots.get_mut(&id).unwrap();
                slot.last = last;
                if !slot.deferred
                    && (slot.cost.session == 0
                        || session.workspace_bytes() as u64 <= slot.cost.session)
                {
                    slot.sessions.push((self.mode, session))
                } else {
                    trash.sessions.push((self.mode, session))
                }
            }
        }
        for session in self.sessions.drain(..) {
            trash.sessions.push((self.mode, session));
        }
        s.sweep(&mut trash);
        self.engine.0.wake.notify_all();
    }
}
impl Job {
    pub fn parts(&mut self) -> (&mut [Translator], &AtomicBool) {
        (&mut self.sessions, &self.signal.stop)
    }
}

#[cfg(test)]
#[path = "../tests/state/mod.rs"]
mod tests;
