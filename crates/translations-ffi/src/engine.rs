//! Additive ABI. Host pointers are borrowed under the same contract as the
//! legacy API. Only owned Rust allocations back the exported read-only views.
use super::{
    Call, INVALID, Status, TrBytes, TrCancel, TrResult, borrow, boundary, create, free, text,
};
use std::collections::BTreeMap;
use tr::{Cancel, Code, ContentKey, ModelKey, Options, Resolution, RoutePlan, TranslationEngine};
use translations_engine as tr;

const NEEDS_INSTALL: Status = 26;

fn code(c: Code) -> Status {
    match c {
        Code::InvalidArgument => 1,
        Code::Io => 2,
        Code::UnsupportedModel => 6,
        Code::ResourceLimit => 7,
        Code::OutputLimit => 8,
        Code::Cancelled => 9,
        Code::Busy => 10,
        Code::InvalidCatalog => 12,
        Code::UnsupportedLanguage => 13,
        Code::UnsupportedDirection => 14,
        Code::ScriptConversionUnsupported => 15,
        Code::ModelNotAllowed => 16,
        Code::VersionUnavailable => 17,
        Code::TierUnavailable => 18,
        Code::IntegrityError => 19,
        Code::BudgetUnknown => 20,
        Code::Closed => 21,
        Code::StalePlan => 22,
        Code::InvalidUtf8 => 23,
        Code::EmptyPivot => 24,
        Code::IncompletePivot => 25,
    }
}
fn stop(s: tr::StopReason) -> u8 {
    match s {
        tr::StopReason::Eos => 1,
        tr::StopReason::LengthLimit => 2,
        tr::StopReason::Repetition => 3,
    }
}
fn view(bytes: &[u8]) -> TrBytes {
    TrBytes {
        data: bytes.as_ptr(),
        len: bytes.len(),
    }
}
unsafe fn content(b: TrBytes) -> Call<ContentKey> {
    if b.len != 32 {
        return Err(INVALID);
    }
    Ok(unsafe { borrow(b.data, b.len, 32) }?.try_into().unwrap())
}
unsafe fn read<'a, T>(v: *const T) -> Call<&'a T> {
    if v.is_null() || !v.is_aligned() {
        return Err(INVALID);
    }
    Ok(unsafe { &*v })
}
unsafe fn write<T>(p: *mut T, v: T) -> Call<()> {
    if p.is_null() || !p.is_aligned() {
        return Err(INVALID);
    }
    unsafe { p.write(v) };
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrFault {
    code: Status,
    stage: u32,
    hop: u32,
    stop: u32,
    input: usize,
    segment: usize,
    width: usize,
    content: ContentKey,
}
impl TrFault {
    fn from(err: Option<&tr::Error>) -> Self {
        let mut f = Self {
            code: 0,
            stage: 0,
            hop: 0,
            stop: 0,
            input: usize::MAX,
            segment: usize::MAX,
            width: 0,
            content: [0; 32],
        };
        if let Some(e) = err {
            f.code = code(e.code);
            f.stage = e.stage as u32;
            f.hop = e.hop.unwrap_or(0).into();
            f.stop = e.stop.map_or(0, stop).into();
            f.input = e.input.unwrap_or(usize::MAX);
            f.segment = e.segment.unwrap_or(usize::MAX);
            f.width = e.width.unwrap_or(0);
            f.content = e
                .model
                .as_ref()
                .map(|m| m.content)
                .or_else(|| e.packages.first().copied())
                .unwrap_or([0; 32])
        }
        f
    }
}
unsafe fn faults(p: *mut TrFault) -> Call<impl FnOnce(Box<tr::Error>) -> Status> {
    if !p.is_null() {
        unsafe { write(p, TrFault::from(None)) }?
    }
    Ok(move |e: Box<tr::Error>| {
        if !p.is_null() {
            unsafe { p.write(TrFault::from(Some(&e))) }
        }
        code(e.code)
    })
}
#[repr(C)]
struct TrEstimate {
    content: TrBytes,
    resident: u64,
    loading: u64,
    session: u64,
    mapped_allowance: u64,
}
#[repr(C)]
struct TrEngineConfig {
    storage: u32,
    budget_enabled: u32,
    limit: u64,
    estimates: *const TrEstimate,
    count: usize,
}
#[repr(C)]
struct TrInstall {
    content: TrBytes,
    directory: TrBytes,
    generation: u64,
    health: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct TrModelKey {
    source: TrBytes,
    target: TrBytes,
    version: TrBytes,
    content: TrBytes,
}
impl TrModelKey {
    fn from(k: &ModelKey) -> Self {
        Self {
            source: view(k.direction.0.as_bytes()),
            target: view(k.direction.1.as_bytes()),
            version: view(k.version.as_bytes()),
            content: view(&k.content),
        }
    }
    unsafe fn parse(self) -> Call<Option<ModelKey>> {
        if self.source.len == 0
            && self.target.len == 0
            && self.version.len == 0
            && self.content.len == 0
        {
            return Ok(None);
        }
        if [self.source, self.target, self.version]
            .iter()
            .any(|s| s.len == 0 || s.len > 255)
        {
            return Err(INVALID);
        }
        unsafe {
            Ok(Some(ModelKey {
                direction: (text(self.source)?.into(), text(self.target)?.into()),
                version: text(self.version)?.into(),
                content: content(self.content)?,
            }))
        }
    }
}
#[repr(C)]
struct TrOptions {
    source: TrBytes,
    target: TrBytes,
    tier: u32,
    strict: u32,
    disable_pivot: u32,
    mode: u32,
    format: u32,
    first: TrModelKey,
    second: TrModelKey,
}
impl TrOptions {
    unsafe fn parse(&self) -> Call<Options> {
        use tr::{GenerationMode::*, Policy::*, TextFormat::*, Tier::*};
        if self.source.len > 255 || self.target.len > 255 || self.disable_pivot > 1 {
            return Err(INVALID);
        }
        unsafe {
            Ok(Options {
                source: text(self.source)?.into(),
                target: text(self.target)?.into(),
                tier: *[Auto, Fast, Balanced, Quality]
                    .get(self.tier as usize)
                    .ok_or(INVALID)?,
                policy: *[Prefer, Strict].get(self.strict as usize).ok_or(INVALID)?,
                allow_pivot: self.disable_pivot == 0,
                mode: *[Guarded, Mozilla].get(self.mode as usize).ok_or(INVALID)?,
                format: *[None, Some(Natural), Some(Faithful)]
                    .get(self.format as usize)
                    .ok_or(INVALID)?,
                locks: [self.first.parse()?, self.second.parse()?],
            })
        }
    }
}
unsafe fn inventory<'a>(
    bytes: TrBytes,
    local: *const TrInstall,
    n: usize,
) -> Call<tr::Inventory<'a>> {
    unsafe {
        let catalog = borrow(bytes.data, bytes.len, tr::MAX_CATALOG)?;
        let mut installed = vec![];
        for i in borrow(local, n, 16384)? {
            use tr::Health::*;
            if i.directory.len > 4096 {
                return Err(INVALID);
            }
            installed.push(tr::Installation {
                content: content(i.content)?,
                generation: i.generation,
                directory: text(i.directory)?.into(),
                health: *[Missing, Verified, Corrupt]
                    .get(i.health as usize)
                    .ok_or(INVALID)?,
            })
        }
        Ok(tr::Inventory { catalog, installed })
    }
}
unsafe fn parse_estimates(
    estimates: *const TrEstimate,
    count: usize,
) -> Call<BTreeMap<ContentKey, tr::Cost>> {
    let mut costs = BTreeMap::new();
    for c in unsafe { borrow(estimates, count, 16384)? } {
        if costs
            .insert(
                unsafe { content(c.content)? },
                tr::Cost {
                    resident: c.resident,
                    loading: c.loading,
                    session: c.session,
                    mapped_allowance: c.mapped_allowance,
                },
            )
            .is_some()
        {
            return Err(INVALID);
        }
    }
    Ok(costs)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_create(
    config: TrEngineConfig,
    bytes: TrBytes,
    local: *const TrInstall,
    n: usize,
    out: *mut *mut TranslationEngine,
) -> Status {
    unsafe {
        create(out, || {
            let mut config_rust = match config.storage {
                1 => tr::EngineConfig::owned(),
                #[cfg(all(
                    target_arch = "aarch64",
                    any(
                        target_os = "macos",
                        target_os = "ios",
                        target_os = "android",
                        target_env = "ohos"
                    )
                ))]
                // SAFETY: the C caller explicitly opts into the immutability contract.
                2 => tr::EngineConfig::mapped(),
                _ => return Err(INVALID),
            };
            if config.budget_enabled == 1 || config.budget_enabled == 2 {
                let costs = parse_estimates(config.estimates, config.count)?;
                config_rust.budget = Some(tr::Budget {
                    costs,
                    limit: config.limit,
                });
                config_rust.allow_auto_estimate(config.budget_enabled == 2);
            } else if config.budget_enabled != 0 || config.count != 0 || config.limit != 0 {
                return Err(INVALID);
            }
            TranslationEngine::open(config_rust, inventory(bytes, local, n)?)
                .map_err(|e| code(e.code))
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_update_inventory(
    p: *const TranslationEngine,
    bytes: TrBytes,
    local: *const TrInstall,
    n: usize,
) -> Status {
    boundary(|| unsafe {
        let inv = inventory(bytes, local, n)?;
        read(p)?
            .update_inventory(inv.catalog, inv.installed)
            .map_err(|e| code(e.code))
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TrLeg {
    key: TrModelKey,
    tier: u32,
    architecture: u32,
    channel: u32,
    adjustments: u32,
    generation: u64,
}
impl TrLeg {
    fn from(m: &tr::Descriptor, generation: u64, adjustments: &[tr::Adjustment]) -> Self {
        Self {
            key: TrModelKey::from(&m.key),
            tier: m.tier as u32,
            architecture: m.architecture as u32,
            channel: m.channel as u32,
            adjustments: adjustments
                .iter()
                .fold(0, |bits, &a| bits | (1 << a as u32)),
            generation,
        }
    }
}
#[repr(C)]
struct TrPlanView {
    route: u32,
    mode: u32,
    format: u32,
    first: TrLeg,
    second: TrLeg,
    missing: *const u8,
    repair: *const u8,
    missing_count: usize,
    repair_count: usize,
}
enum TrPlan {
    Resolution(Resolution),
    Repair(Vec<ContentKey>),
}
unsafe fn ready<'a>(p: *const TrPlan, err: *mut TrFault) -> Call<&'a RoutePlan> {
    match unsafe { read(p) }? {
        TrPlan::Resolution(Resolution::Ready(plan)) => Ok(plan),
        TrPlan::Resolution(Resolution::NeedsInstall { .. }) => {
            if !err.is_null() {
                let mut f = TrFault::from(None);
                f.code = NEEDS_INSTALL;
                f.stage = tr::Stage::Acquire as u32;
                unsafe { err.write(f) };
            }
            Err(NEEDS_INSTALL)
        }
        TrPlan::Repair(repair) => {
            let status = code(Code::IntegrityError);
            if !err.is_null() {
                let mut f = TrFault::from(None);
                f.code = status;
                f.stage = tr::Stage::Acquire as u32;
                f.content = repair.first().copied().unwrap_or([0; 32]);
                unsafe { err.write(f) };
            }
            Err(status)
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_resolve(
    p: *const TranslationEngine,
    o: *const TrOptions,
    out: *mut *mut TrPlan,
    err: *mut TrFault,
) -> Status {
    unsafe { resolve(p, o, out, err, false) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_resolve_v2(
    p: *const TranslationEngine,
    o: *const TrOptions,
    out: *mut *mut TrPlan,
    err: *mut TrFault,
) -> Status {
    unsafe { resolve(p, o, out, err, true) }
}

unsafe fn resolve(
    p: *const TranslationEngine,
    o: *const TrOptions,
    out: *mut *mut TrPlan,
    err: *mut TrFault,
    with_repairs: bool,
) -> Status {
    let mut status = 0;
    let result = unsafe {
        create(out, || {
            let fail = faults(err)?;
            match read(p)?.resolve(&read(o)?.parse()?) {
                Ok(r) => {
                    if matches!(r, Resolution::NeedsInstall { .. }) {
                        status = NEEDS_INSTALL;
                    }
                    Ok(TrPlan::Resolution(r))
                }
                Err(mut e) if with_repairs && e.code == Code::IntegrityError => {
                    let repair = std::mem::take(&mut e.packages);
                    status = fail(e);
                    Ok(TrPlan::Repair(repair))
                }
                Err(e) => Err(fail(e)),
            }
        })
    };
    if result == 0 { status } else { result }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_plan_view(p: *const TrPlan, out: *mut TrPlanView) -> Status {
    boundary(|| unsafe {
        // Plain integers and nullable view pointers have a valid zero value.
        let mut v: TrPlanView = std::mem::zeroed();
        let repairs = match read(p)? {
            TrPlan::Repair(repair) => repair,
            TrPlan::Resolution(Resolution::NeedsInstall { missing, repair }) => {
                v.missing = missing.as_ptr().cast();
                v.missing_count = missing.len();
                repair
            }
            TrPlan::Resolution(Resolution::Ready(plan)) => {
                v.route = plan.route as u32;
                v.mode = plan.options.mode as u32;
                v.format = match plan.format {
                    tr::TextFormat::Natural => 1,
                    tr::TextFormat::Faithful => 2,
                };
                for (leg, dst) in plan.legs.iter().zip([&mut v.first, &mut v.second]) {
                    *dst = TrLeg::from(&leg.model, leg.generation, &leg.adjustments)
                }
                &plan.repair
            }
        };
        v.repair = repairs.as_ptr().cast();
        v.repair_count = repairs.len();
        write(out, v)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_plan_free(p: *mut TrPlan) {
    unsafe { free(p) }
}

#[repr(C)]
struct TrModelView {
    model: TrLeg,
    health: u32,
    resident: u32,
}
#[repr(C)]
struct TrLanguageView {
    source: TrBytes,
    target: TrBytes,
    route: u32,
    installed: u32,
    resident: u32,
}
#[repr(C)]
struct TrCatalogView {
    models: *const TrModelView,
    model_count: usize,
    languages: *const TrLanguageView,
    language_count: usize,
}
struct TrCatalogList {
    _storage: (Vec<tr::ModelState>, Vec<tr::LanguageState>),
    models: Vec<TrModelView>,
    languages: Vec<TrLanguageView>,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_list(
    p: *const TranslationEngine,
    out: *mut *mut TrCatalogList,
) -> Status {
    unsafe {
        create(out, || {
            let storage = read(p)?.list_inventory().map_err(|e| code(e.code))?;
            let models = storage
                .0
                .iter()
                .map(|m| TrModelView {
                    model: TrLeg::from(&m.model, m.generation.unwrap_or(0), &[]),
                    health: m.health as u32,
                    resident: m.resident.into(),
                })
                .collect();
            let languages = storage
                .1
                .iter()
                .map(|l| TrLanguageView {
                    source: view(l.direction.0.as_bytes()),
                    target: view(l.direction.1.as_bytes()),
                    route: l.route as u32,
                    installed: l.installed.into(),
                    resident: l.resident.into(),
                })
                .collect();
            Ok(TrCatalogList {
                _storage: storage,
                models,
                languages,
            })
        })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_catalog_view(p: *const TrCatalogList, out: *mut TrCatalogView) -> Status {
    boundary(|| unsafe {
        let v = read(p)?;
        write(
            out,
            TrCatalogView {
                models: v.models.as_ptr(),
                model_count: v.models.len(),
                languages: v.languages.as_ptr(),
                language_count: v.languages.len(),
            },
        )
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_catalog_list_free(p: *mut TrCatalogList) {
    unsafe { free(p) }
}
#[repr(C)]
struct TrRow {
    status: u32,
    fault: TrFault,
    text: TrBytes,
    first_stops: TrBytes,
    second_stops: TrBytes,
    skipped: *const usize,
    skipped_count: usize,
    rewrapped: usize,
}
#[repr(C)]
struct TrRows {
    rows: *const TrRow,
    count: usize,
}
pub(super) struct Details {
    _rows: Vec<tr::TranslationResult>,
    _stops: Vec<(Vec<u8>, Vec<u8>)>,
    views: Vec<TrRow>,
}
fn result(mut rows: Vec<tr::TranslationResult>) -> TrResult {
    let mut texts = Vec::with_capacity(rows.len());
    let mut stops = Vec::with_capacity(rows.len());
    for row in &mut rows {
        let a: Vec<_> = row.first_stops.iter().copied().map(stop).collect();
        let b: Vec<_> = row.second_stops.iter().copied().map(stop).collect();
        texts.push(std::mem::take(&mut row.detail.text));
        stops.push((a, b));
    }
    // All owners are in their final storage before publishing any views.
    let mut views = Vec::with_capacity(rows.len());
    for ((row, text), (a, b)) in rows.iter().zip(&texts).zip(&stops) {
        views.push(TrRow {
            status: row.status as u32,
            fault: TrFault::from(row.error.as_deref()),
            text: view(text.as_bytes()),
            first_stops: view(a),
            second_stops: view(b),
            skipped: row.skipped_empty.as_ptr(),
            skipped_count: row.skipped_empty.len(),
            rewrapped: row
                .segments
                .iter()
                .filter(|s| s.rewrapped && s.child == 0)
                .count(),
        });
    }
    TrResult(
        texts,
        Some(Details {
            _rows: rows,
            _stops: stops,
            views,
        }),
    )
}
struct TranslationCall {
    engine: *const TranslationEngine,
    plan: *const TrPlan,
    inputs: *const TrBytes,
    count: usize,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
    err: *mut TrFault,
}
impl TranslationCall {
    unsafe fn run(self, detailed: bool) -> Status {
        unsafe {
            create(self.out, || {
                let fail = faults(self.err)?;
                let e = read(self.engine)?;
                let p = ready(self.plan, self.err)?;
                let fallback = Cancel::new();
                let flag = if self.cancel.is_null() {
                    &fallback
                } else {
                    &read(self.cancel)?.1
                };
                if self.count > 0 && (self.inputs.is_null() || !self.inputs.is_aligned()) {
                    return Err(INVALID);
                }
                if self.count > 4096 {
                    if !self.err.is_null() {
                        let mut f = TrFault::from(None);
                        f.code = code(Code::ResourceLimit);
                        f.stage = tr::Stage::Tokenize as u32;
                        self.err.write(f);
                    }
                    return Err(code(Code::ResourceLimit));
                }
                let inputs = borrow(self.inputs, self.count, 4096)?;
                let mut texts = Vec::with_capacity(inputs.len());
                for item in inputs {
                    // A rejected length never forms a Rust reference, even
                    // when it cannot be represented by a Rust slice.
                    texts.push(if item.len > 1 << 20 {
                        None
                    } else {
                        Some(borrow(item.data, item.len, 1 << 20)?)
                    });
                }
                let rows = e.translate_declared(p, &texts, flag, detailed);
                rows.map(result).map_err(fail)
            })
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_translate(
    engine: *const TranslationEngine,
    plan: *const TrPlan,
    input: TrBytes,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
    err: *mut TrFault,
) -> Status {
    unsafe { tr_engine_translate_batch(engine, plan, &input, 1, cancel, out, err) }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_translate_batch(
    engine: *const TranslationEngine,
    plan: *const TrPlan,
    inputs: *const TrBytes,
    count: usize,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
    err: *mut TrFault,
) -> Status {
    unsafe {
        TranslationCall {
            engine,
            plan,
            inputs,
            count,
            cancel,
            out,
            err,
        }
        .run(false)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_translate_batch_detailed(
    engine: *const TranslationEngine,
    plan: *const TrPlan,
    inputs: *const TrBytes,
    count: usize,
    cancel: *const TrCancel,
    out: *mut *mut TrResult,
    err: *mut TrFault,
) -> Status {
    unsafe {
        TranslationCall {
            engine,
            plan,
            inputs,
            count,
            cancel,
            out,
            err,
        }
        .run(true)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_result_rows(p: *const TrResult, out: *mut TrRows) -> Status {
    boundary(|| unsafe {
        let v = &read(p)?.1.as_ref().ok_or(INVALID)?.views;
        write(
            out,
            TrRows {
                rows: v.as_ptr(),
                count: v.len(),
            },
        )
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_preload(
    p: *const TranslationEngine,
    plan: *const TrPlan,
    cancel: *const TrCancel,
    states: *mut [u32; 2],
    err: *mut TrFault,
) -> Status {
    boundary(|| unsafe {
        let fail = faults(err)?;
        let mut status = [tr::Preload::Skipped as u32; 2];
        write(states, status)?;
        let fallback = Cancel::new();
        let flag = if cancel.is_null() {
            &fallback
        } else {
            &read(cancel)?.1
        };
        let v = read(p)?.preload(ready(plan, err)?, flag).map_err(fail)?;
        for (value, slot) in v.into_iter().zip(&mut status) {
            *slot = value as u32
        }
        write(states, status)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_unload(
    p: *const TranslationEngine,
    key: TrBytes,
    state: *mut u32,
) -> Status {
    boundary(|| unsafe {
        write(state, 0)?;
        write(state, read(p)?.unload(&content(key)?) as u32)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_trim_memory(
    p: *const TranslationEngine,
    target: u64,
    released: *mut u64,
    deferred: *mut u64,
) -> Status {
    boundary(|| unsafe {
        write(released, 0)?;
        write(deferred, 0)?;
        let t = read(p)?.trim_memory(target);
        write(released, t.released)?;
        write(deferred, t.deferred)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_invalidate(p: *const TranslationEngine, key: TrModelKey) -> Status {
    boundary(|| unsafe {
        let what = if key.source.len == 0 && key.target.len == 0 && key.version.len == 0 {
            tr::Invalidate::Corrupt(content(key.content)?)
        } else {
            tr::Invalidate::Revoke(key.parse()?.ok_or(INVALID)?)
        };
        read(p)?.invalidate(what).map_err(|e| code(e.code))
    })
}
#[repr(C)]
struct TrMemoryStats {
    resident: u64,
    in_flight: u64,
    loading: u64,
    loads: u64,
    hits: u64,
    generation: u64,
    model_estimate: u64,
    mapped_bytes: u64,
    mapped_allowance: u64,
    idle_sessions: u64,
    requests: u64,
    reserved: u64,
    results: u64,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_memory_stats(
    p: *const TranslationEngine,
    out: *mut TrMemoryStats,
) -> Status {
    boundary(|| unsafe {
        let s = read(p)?.memory_stats();
        write(
            out,
            TrMemoryStats {
                resident: s.resident as u64,
                in_flight: s.in_flight as u64,
                loading: s.loading as u64,
                loads: s.loads,
                hits: s.hits,
                generation: s.load_generation,
                model_estimate: s.model_estimate,
                mapped_bytes: s.mapped_bytes,
                mapped_allowance: s.mapped_allowance,
                idle_sessions: s.idle_sessions,
                requests: s.request_bytes,
                reserved: s.reserved,
                results: s.result_bytes,
            },
        )
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_close(p: *const TranslationEngine) -> Status {
    boundary(|| unsafe {
        read(p)?.close();
        Ok(())
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_close_and_wait(p: *const TranslationEngine) -> Status {
    boundary(|| unsafe {
        read(p)?.close_and_wait();
        Ok(())
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_set_memory_limit(p: *const TranslationEngine, limit: u64) -> Status {
    boundary(|| unsafe { read(p)?.set_memory_limit(limit).map_err(|e| code(e.code)) })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_update_costs(
    p: *const TranslationEngine,
    estimates: *const TrEstimate,
    count: usize,
) -> Status {
    boundary(|| unsafe {
        let costs = parse_estimates(estimates, count)?;
        read(p)?.update_costs(costs).map_err(|e| code(e.code))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_set_idle_cache(
    p: *const TranslationEngine,
    enabled: u32,
    bytes: u64,
) -> Status {
    boundary(|| unsafe {
        let value = match enabled {
            0 if bytes == 0 => None,
            1 => Some(bytes),
            _ => return Err(INVALID),
        };
        read(p)?
            .set_idle_cache_bytes(value)
            .map_err(|e| code(e.code))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_set_max_tasks(
    p: *const TranslationEngine,
    enabled: u32,
    limit: usize,
) -> Status {
    boundary(|| unsafe {
        let value = match enabled {
            0 if limit == 0 => None,
            1 => Some(limit),
            _ => return Err(INVALID),
        };
        read(p)?.set_max_tasks(value).map_err(|e| code(e.code))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tr_engine_free(p: *mut TranslationEngine) {
    unsafe { free(p) }
}
