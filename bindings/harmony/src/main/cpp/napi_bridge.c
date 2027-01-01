// SPDX-License-Identifier: Apache-2.0
// OpenHarmony / HarmonyOS N-API bridge for translations-engine.
//
// Threading & QoS contract:
// - Never runs model loading, inference, or close_and_wait on the ArkUI / JS thread.
// - Each EngineHandle owns bounded native worker pools (4 MiB stack per thread to
//   keep well clear of OpenHarmony musl's 128 KiB default thread stack).
// - Inference worker threads keep kernel default scheduling (QOS_DEFAULT) unless
//   the host explicitly opts into a specific OH_QoS_SetThreadQoS level. Real-device
//   testing on LEM-AL00 (12-core Kirin, OpenHarmony 7.0) showed QOS_USER_INTERACTIVE
//   migrates compute bursts onto 418 MHz idle mid-cores and degrades P95 latency.
// - Control and close_and_wait threads run at QOS_UTILITY.
#define _POSIX_C_SOURCE 200809L

#include <napi/native_api.h>
#include <qos/qos.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "translations_engine.h"

#define WORKER_STACK_BYTES (4u * 1024u * 1024u)
#define MAX_BATCH_ITEMS 4096u
#define MAX_ITEM_BYTES (1u << 20)
#define MAX_INSTALLS 16384u
#define MAX_CATALOG_BYTES (16u << 20)

/* ==================== Owned C Data Helpers ==================== */

typedef struct {
    uint8_t *data;
    size_t len;
} OwnedBytes;

typedef struct {
    OwnedBytes content;
    OwnedBytes directory;
    uint64_t generation;
    uint32_t health;
} OwnedInstall;

typedef struct {
    OwnedBytes content;
    uint64_t resident;
    uint64_t loading;
    uint64_t session;
    uint64_t mapped_allowance;
} OwnedEstimate;

typedef struct {
    bool present;
    OwnedBytes source;
    OwnedBytes target;
    OwnedBytes version;
    OwnedBytes content;
} OwnedModelKey;

typedef struct {
    uint8_t *missing;
    size_t missing_count;
    uint8_t *repair;
    size_t repair_count;
} OwnedPackages;

static void owned_bytes_free(OwnedBytes *b) {
    free(b->data);
    b->data = NULL;
    b->len = 0;
}

static bool owned_bytes_copy(const uint8_t *src, size_t len, OwnedBytes *out) {
    out->data = NULL;
    out->len = 0;
    if (len == 0) return true;
    uint8_t *buf = malloc(len);
    if (!buf) return false;
    memcpy(buf, src, len);
    out->data = buf;
    out->len = len;
    return true;
}

static void owned_installs_free(OwnedInstall *items, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        owned_bytes_free(&items[i].content);
        owned_bytes_free(&items[i].directory);
    }
    free(items);
}

static void owned_estimates_free(OwnedEstimate *items, size_t n) {
    for (size_t i = 0; i < n; ++i) owned_bytes_free(&items[i].content);
    free(items);
}

static void owned_key_free(OwnedModelKey *k) {
    owned_bytes_free(&k->source);
    owned_bytes_free(&k->target);
    owned_bytes_free(&k->version);
    owned_bytes_free(&k->content);
    k->present = false;
}

static void owned_packages_free(OwnedPackages *p) {
    free(p->missing);
    free(p->repair);
    p->missing = NULL;
    p->repair = NULL;
    p->missing_count = 0;
    p->repair_count = 0;
}

static TrBytes as_tr(const OwnedBytes *b) {
    return (TrBytes){b->data, b->len};
}

/* ==================== Ref-Counted Native Handles ==================== */

typedef struct Job Job;
typedef struct WorkerPool WorkerPool;
typedef struct EngineHandle EngineHandle;

static void engine_retain(EngineHandle *e);
static void engine_release(EngineHandle *e);

typedef struct {
    atomic_int refs;
    atomic_bool cancelled;
    TrCancel *raw;
    pthread_mutex_t lock;
    EngineHandle *queued_engine;
    WorkerPool *queued_pool;
    Job *queued_job;
} CancelHandle;

static CancelHandle *cancel_create_handle(void) {
    TrCancel *raw = NULL;
    if (tr_cancel_create(&raw) != TR_OK || !raw) return NULL;
    CancelHandle *h = calloc(1, sizeof(*h));
    if (!h) {
        tr_cancel_free(raw);
        return NULL;
    }
    if (pthread_mutex_init(&h->lock, NULL) != 0) {
        tr_cancel_free(raw);
        free(h);
        return NULL;
    }
    atomic_init(&h->refs, 1);
    atomic_init(&h->cancelled, false);
    h->raw = raw;
    return h;
}

static void cancel_retain(CancelHandle *h) {
    if (h) atomic_fetch_add_explicit(&h->refs, 1, memory_order_relaxed);
}

static void cancel_release(CancelHandle *h) {
    if (h && atomic_fetch_sub_explicit(&h->refs, 1, memory_order_acq_rel) == 1) {
        tr_cancel_free(h->raw);
        pthread_mutex_destroy(&h->lock);
        free(h);
    }
}

static void cancel_signal_handle(CancelHandle *h);

typedef struct {
    atomic_int refs;
    TrPlan *raw;
} PlanHandle;

static PlanHandle *plan_wrap(TrPlan *raw) {
    PlanHandle *h = calloc(1, sizeof(*h));
    if (!h) {
        tr_plan_free(raw);
        return NULL;
    }
    atomic_init(&h->refs, 1);
    h->raw = raw;
    return h;
}

static void plan_retain(PlanHandle *h) {
    if (h) atomic_fetch_add_explicit(&h->refs, 1, memory_order_relaxed);
}

static void plan_release(PlanHandle *h) {
    if (h && atomic_fetch_sub_explicit(&h->refs, 1, memory_order_acq_rel) == 1) {
        tr_plan_free(h->raw);
        free(h);
    }
}

/* ==================== Bounded QoS Worker Pool ==================== */

struct WorkerPool {
    pthread_mutex_t lock;
    pthread_cond_t wake;
    pthread_t *threads;
    size_t thread_count;
    size_t capacity;
    size_t active_and_queued;
    bool shutdown;
    QoS_Level qos;
    Job *head;
    Job *tail;
};

struct EngineHandle {
    atomic_int refs;
    TrEngine *raw;
    WorkerPool inference;
    WorkerPool control;
    bool pools_started;
};

typedef enum {
    JOB_OPEN = 1,
    JOB_UPDATE_INVENTORY,
    JOB_UPDATE_COSTS,
    JOB_SET_MEMORY_LIMIT,
    JOB_SET_IDLE_CACHE,
    JOB_SET_MAX_TASKS,
    JOB_RESOLVE,
    JOB_PRELOAD,
    JOB_TRANSLATE_BATCH,
    JOB_LIST,
    JOB_UNLOAD,
    JOB_TRIM_MEMORY,
    JOB_INVALIDATE_CORRUPT,
    JOB_INVALIDATE_REVOKE,
    JOB_MEMORY_STATS,
    JOB_CLOSE_AND_WAIT,
} JobKind;

struct Job {
    JobKind kind;
    Job *next;
    napi_deferred deferred;
    napi_threadsafe_function tsfn;

    EngineHandle *engine;
    PlanHandle *plan;
    CancelHandle *cancel;

    // Inputs (owned until JS delivery frees them)
    uint32_t storage;
    uint32_t budget_mode;
    uint64_t u64_arg;
    uint32_t u32_arg;
    size_t size_arg;
    size_t capacity;
    size_t parallelism;
    QoS_Level qos;
    bool bool_arg;

    OwnedBytes bytes_a;
    OwnedBytes bytes_b;
    OwnedInstall *installs;
    size_t install_count;
    OwnedEstimate *estimates;
    size_t estimate_count;
    OwnedModelKey key_a;
    OwnedModelKey key_b;
    uint32_t tier, policy, mode, format;
    bool allow_pivot;

    OwnedBytes *texts;
    size_t *declared_lens;
    size_t text_count;
    bool detailed;

    // Outputs
    int32_t status;
    TrFault fault;
    OwnedPackages packages;
    EngineHandle *out_engine;
    PlanHandle *out_plan;
    TrResult *out_result;
    TrCatalogList *out_catalog;
    uint32_t preload_states[2];
    size_t preload_legs;
    uint32_t out_u32;
    uint64_t out_u64_a;
    uint64_t out_u64_b;
    TrMemoryStats out_stats;
};

static void engine_retain(EngineHandle *e) {
    if (e) atomic_fetch_add_explicit(&e->refs, 1, memory_order_relaxed);
}

static void pool_shutdown(WorkerPool *pool) {
    pthread_mutex_lock(&pool->lock);
    pool->shutdown = true;
    pthread_cond_broadcast(&pool->wake);
    pthread_mutex_unlock(&pool->lock);
    for (size_t i = 0; i < pool->thread_count; ++i) {
        pthread_join(pool->threads[i], NULL);
    }
    free(pool->threads);
    pool->threads = NULL;
    pool->thread_count = 0;
    pthread_cond_destroy(&pool->wake);
    pthread_mutex_destroy(&pool->lock);
}

static void *engine_destroy_thread(void *arg) {
    EngineHandle *e = (EngineHandle *)arg;
    (void)OH_QoS_SetThreadQoS(QOS_UTILITY);
    if (e->pools_started) {
        pool_shutdown(&e->inference);
        pool_shutdown(&e->control);
    }
    if (e->raw) tr_engine_free(e->raw);
    free(e);
    return NULL;
}

static void engine_release(EngineHandle *e) {
    if (!e) return;
    if (atomic_fetch_sub_explicit(&e->refs, 1, memory_order_acq_rel) == 1) {
        // Never join worker pools or drop model memory on the ArkUI JS thread.
        pthread_t tid;
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setstacksize(&attr, WORKER_STACK_BYTES);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        if (pthread_create(&tid, &attr, engine_destroy_thread, e) != 0) {
            // Fallback: clean up inline if thread creation fails.
            engine_destroy_thread(e);
        }
        pthread_attr_destroy(&attr);
    }
}

static void job_free(Job *j) {
    if (!j) return;
    if (j->out_result) tr_result_free(j->out_result);
    if (j->out_catalog) tr_catalog_list_free(j->out_catalog);
    if (j->out_plan) plan_release(j->out_plan);
    if (j->out_engine) engine_release(j->out_engine);
    if (j->plan) plan_release(j->plan);
    if (j->cancel) cancel_release(j->cancel);
    if (j->engine) engine_release(j->engine);
    owned_bytes_free(&j->bytes_a);
    owned_bytes_free(&j->bytes_b);
    owned_installs_free(j->installs, j->install_count);
    owned_estimates_free(j->estimates, j->estimate_count);
    owned_key_free(&j->key_a);
    owned_key_free(&j->key_b);
    owned_packages_free(&j->packages);
    if (j->texts) {
        for (size_t i = 0; i < j->text_count; ++i) owned_bytes_free(&j->texts[i]);
        free(j->texts);
    }
    free(j->declared_lens);
    free(j);
}

static void execute_job(Job *j);

static void *worker_main(void *arg) {
    WorkerPool *pool = (WorkerPool *)arg;
    // Only override OpenHarmony Thread QoS when explicitly requested (non-DEFAULT).
    // Ignore errors on older API < 12 / non-QoS kernels so we degrade gracefully.
    if (pool->qos != QOS_DEFAULT) {
        (void)OH_QoS_SetThreadQoS(pool->qos);
    }
    for (;;) {
        pthread_mutex_lock(&pool->lock);
        while (!pool->head && !pool->shutdown) {
            pthread_cond_wait(&pool->wake, &pool->lock);
        }
        if (!pool->head && pool->shutdown) {
            pthread_mutex_unlock(&pool->lock);
            break;
        }
        Job *job = pool->head;
        pool->head = job->next;
        if (!pool->head) pool->tail = NULL;
        job->next = NULL;
        if (job->cancel) {
            pthread_mutex_lock(&job->cancel->lock);
            if (job->cancel->queued_job == job) {
                job->cancel->queued_engine = NULL;
                job->cancel->queued_pool = NULL;
                job->cancel->queued_job = NULL;
            }
            pthread_mutex_unlock(&job->cancel->lock);
        }
        pthread_mutex_unlock(&pool->lock);

        if (job->cancel && atomic_load_explicit(&job->cancel->cancelled, memory_order_acquire)) {
            job->status = TR_CANCELLED;
        } else {
            execute_job(job);
        }

        pthread_mutex_lock(&pool->lock);
        pool->active_and_queued -= 1;
        pthread_mutex_unlock(&pool->lock);

        napi_call_threadsafe_function(job->tsfn, job, napi_tsfn_blocking);
    }
    if (pool->qos != QOS_DEFAULT) {
        (void)OH_QoS_ResetThreadQoS();
    }
    return NULL;
}

static bool pool_init(WorkerPool *pool, size_t capacity, size_t threads, QoS_Level qos) {
    memset(pool, 0, sizeof(*pool));
    if (pthread_mutex_init(&pool->lock, NULL) != 0) return false;
    if (pthread_cond_init(&pool->wake, NULL) != 0) {
        pthread_mutex_destroy(&pool->lock);
        return false;
    }
    pool->capacity = capacity;
    pool->qos = qos;
    pool->threads = calloc(threads, sizeof(pthread_t));
    if (!pool->threads) {
        pthread_cond_destroy(&pool->wake);
        pthread_mutex_destroy(&pool->lock);
        return false;
    }
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, WORKER_STACK_BYTES);
    for (size_t i = 0; i < threads; ++i) {
        if (pthread_create(&pool->threads[i], &attr, worker_main, pool) != 0) {
            pthread_attr_destroy(&attr);
            pool_shutdown(pool);
            return false;
        }
        pool->thread_count += 1;
    }
    pthread_attr_destroy(&attr);
    return true;
}

typedef enum {
    SUBMIT_OK = 0,
    SUBMIT_BUSY = 1,
    SUBMIT_CANCELLED = 2,
} SubmitStatus;

static SubmitStatus pool_submit(WorkerPool *pool, Job *job) {
    pthread_mutex_lock(&pool->lock);
    if (pool->shutdown || pool->active_and_queued >= pool->capacity) {
        pthread_mutex_unlock(&pool->lock);
        return SUBMIT_BUSY;
    }
    if (job->cancel) {
        pthread_mutex_lock(&job->cancel->lock);
        if (atomic_load_explicit(&job->cancel->cancelled, memory_order_acquire)) {
            pthread_mutex_unlock(&job->cancel->lock);
            pthread_mutex_unlock(&pool->lock);
            return SUBMIT_CANCELLED;
        }
        job->cancel->queued_engine = job->engine;
        job->cancel->queued_pool = pool;
        job->cancel->queued_job = job;
        pthread_mutex_unlock(&job->cancel->lock);
    }
    pool->active_and_queued += 1;
    job->next = NULL;
    if (pool->tail) {
        pool->tail->next = job;
    } else {
        pool->head = job;
    }
    pool->tail = job;
    pthread_cond_signal(&pool->wake);
    pthread_mutex_unlock(&pool->lock);
    return SUBMIT_OK;
}

static void cancel_signal_handle(CancelHandle *h) {
    if (!h) return;
    atomic_store_explicit(&h->cancelled, true, memory_order_release);
    tr_cancel(h->raw);

    // Maintain strict lock order (pool->lock -> cancel->lock) to prevent deadlock.
    EngineHandle *eh = NULL;
    WorkerPool *pool = NULL;
    Job *target = NULL;
    pthread_mutex_lock(&h->lock);
    if (h->queued_engine && h->queued_pool && h->queued_job) {
        eh = h->queued_engine;
        pool = h->queued_pool;
        target = h->queued_job;
        engine_retain(eh);
    }
    pthread_mutex_unlock(&h->lock);

    if (!eh) return;

    Job *removed = NULL;
    pthread_mutex_lock(&pool->lock);
    Job **cursor = &pool->head;
    Job *prev = NULL;
    while (*cursor) {
        if (*cursor == target) {
            removed = *cursor;
            *cursor = removed->next;
            if (pool->tail == removed) pool->tail = prev;
            removed->next = NULL;
            pool->active_and_queued -= 1;
            pthread_mutex_lock(&h->lock);
            if (h->queued_job == removed) {
                h->queued_engine = NULL;
                h->queued_pool = NULL;
                h->queued_job = NULL;
            }
            pthread_mutex_unlock(&h->lock);
            break;
        }
        prev = *cursor;
        cursor = &(*cursor)->next;
    }
    pthread_mutex_unlock(&pool->lock);

    if (removed) {
        removed->status = TR_CANCELLED;
        napi_call_threadsafe_function(removed->tsfn, removed, napi_tsfn_blocking);
    }
    engine_release(eh);
}

static void *detached_job_thread(void *arg) {
    Job *job = (Job *)arg;
    (void)OH_QoS_SetThreadQoS(QOS_UTILITY);
    execute_job(job);
    napi_call_threadsafe_function(job->tsfn, job, napi_tsfn_blocking);
    (void)OH_QoS_ResetThreadQoS();
    return NULL;
}

/* ==================== Native Job Execution (Off JS Thread) ==================== */

static TrInstall *build_tr_installs(const OwnedInstall *src, size_t n) {
    if (!n) return NULL;
    TrInstall *out = calloc(n, sizeof(*out));
    if (!out) return NULL;
    for (size_t i = 0; i < n; ++i) {
        out[i].content = as_tr(&src[i].content);
        out[i].directory = as_tr(&src[i].directory);
        out[i].generation = src[i].generation;
        out[i].health = src[i].health;
    }
    return out;
}

static TrEstimate *build_tr_estimates(const OwnedEstimate *src, size_t n) {
    if (!n) return NULL;
    TrEstimate *out = calloc(n, sizeof(*out));
    if (!out) return NULL;
    for (size_t i = 0; i < n; ++i) {
        out[i].content = as_tr(&src[i].content);
        out[i].resident = src[i].resident;
        out[i].loading = src[i].loading;
        out[i].session = src[i].session;
        out[i].mapped_allowance = src[i].mapped_allowance;
    }
    return out;
}

static TrModelKey build_tr_key(const OwnedModelKey *k) {
    TrModelKey out = {0};
    if (!k || !k->present) return out;
    out.source = as_tr(&k->source);
    out.target = as_tr(&k->target);
    out.version = as_tr(&k->version);
    out.content = as_tr(&k->content);
    return out;
}

static void copy_packages_from_plan(TrPlan *plan, OwnedPackages *dst) {
    TrPlanView view = {0};
    if (tr_plan_view(plan, &view) != TR_OK) return;
    if (view.missing && view.missing_count) {
        uint8_t *m = malloc(view.missing_count * 32);
        if (m) {
            memcpy(m, view.missing, view.missing_count * 32);
            dst->missing = m;
            dst->missing_count = view.missing_count;
        }
    }
    if (view.repair && view.repair_count) {
        uint8_t *r = malloc(view.repair_count * 32);
        if (r) {
            memcpy(r, view.repair, view.repair_count * 32);
            dst->repair = r;
            dst->repair_count = view.repair_count;
        }
    }
}

static void execute_job(Job *j) {
    switch (j->kind) {
        case JOB_OPEN: {
            TrInstall *inst = build_tr_installs(j->installs, j->install_count);
            TrEstimate *est = build_tr_estimates(j->estimates, j->estimate_count);
            if ((j->install_count && !inst) || (j->estimate_count && !est)) {
                free(inst);
                free(est);
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            TrEngineConfig cfg = {0};
            cfg.storage = j->storage;
            cfg.budget_enabled = j->budget_mode;
            cfg.limit = j->u64_arg;
            cfg.estimates = est;
            cfg.count = j->estimate_count;
            TrEngine *raw = NULL;
            j->status = tr_engine_create(cfg, as_tr(&j->bytes_a), inst, j->install_count, &raw);
            free(inst);
            free(est);
            if (j->status != TR_OK || !raw) return;

            EngineHandle *eh = calloc(1, sizeof(*eh));
            if (!eh) {
                tr_engine_free(raw);
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            atomic_init(&eh->refs, 1);
            eh->raw = raw;
            if (!pool_init(&eh->inference, j->capacity, j->parallelism, j->qos)) {
                tr_engine_free(raw);
                free(eh);
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            if (!pool_init(&eh->control, j->capacity, 1, QOS_UTILITY)) {
                pool_shutdown(&eh->inference);
                tr_engine_free(raw);
                free(eh);
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            eh->pools_started = true;
            j->out_engine = eh;
            return;
        }
        case JOB_UPDATE_INVENTORY: {
            TrInstall *inst = build_tr_installs(j->installs, j->install_count);
            if (j->install_count && !inst) {
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            j->status = tr_engine_update_inventory(
                j->engine->raw, as_tr(&j->bytes_a), inst, j->install_count);
            free(inst);
            return;
        }
        case JOB_UPDATE_COSTS: {
            TrEstimate *est = build_tr_estimates(j->estimates, j->estimate_count);
            if (j->estimate_count && !est) {
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            j->status = tr_engine_update_costs(j->engine->raw, est, j->estimate_count);
            free(est);
            return;
        }
        case JOB_SET_MEMORY_LIMIT:
            j->status = tr_engine_set_memory_limit(j->engine->raw, j->u64_arg);
            return;
        case JOB_SET_IDLE_CACHE:
            j->status = tr_engine_set_idle_cache(j->engine->raw, j->bool_arg ? 1u : 0u, j->u64_arg);
            return;
        case JOB_SET_MAX_TASKS:
            j->status = tr_engine_set_max_tasks(j->engine->raw, j->bool_arg ? 1u : 0u, j->size_arg);
            return;
        case JOB_RESOLVE: {
            TrOptions opt = {0};
            opt.source = as_tr(&j->bytes_a);
            opt.target = as_tr(&j->bytes_b);
            opt.tier = j->tier;
            opt.strict = j->policy;
            opt.disable_pivot = j->allow_pivot ? 0u : 1u;
            opt.mode = j->mode;
            opt.format = j->format;
            opt.first = build_tr_key(&j->key_a);
            opt.second = build_tr_key(&j->key_b);
            TrPlan *plan = NULL;
            j->status = tr_engine_resolve_v2(j->engine->raw, &opt, &plan, &j->fault);
            if (j->status == TR_OK && plan) {
                j->out_plan = plan_wrap(plan);
                if (!j->out_plan) j->status = TR_RESOURCE_LIMIT;
            } else if (plan) {
                copy_packages_from_plan(plan, &j->packages);
                tr_plan_free(plan);
            }
            return;
        }
        case JOB_PRELOAD: {
            TrPlanView pv = {0};
            if (tr_plan_view(j->plan->raw, &pv) == TR_OK) {
                j->preload_legs = pv.route <= 2 ? (size_t)pv.route : 0;
            }
            j->status = tr_engine_preload(
                j->engine->raw, j->plan->raw, j->cancel ? j->cancel->raw : NULL,
                j->preload_states, &j->fault);
            return;
        }
        case JOB_TRANSLATE_BATCH: {
            TrBytes *views = j->text_count ? calloc(j->text_count, sizeof(*views)) : NULL;
            if (j->text_count && !views) {
                j->status = TR_RESOURCE_LIMIT;
                return;
            }
            for (size_t i = 0; i < j->text_count; ++i) {
                if (j->declared_lens[i] > MAX_ITEM_BYTES) {
                    views[i] = (TrBytes){NULL, j->declared_lens[i]};
                } else {
                    views[i] = as_tr(&j->texts[i]);
                }
            }
            TrResult *res = NULL;
            const TrCancel *c = j->cancel ? j->cancel->raw : NULL;
            j->status = j->detailed
                ? tr_engine_translate_batch_detailed(
                    j->engine->raw, j->plan->raw, views, j->text_count, c, &res, &j->fault)
                : tr_engine_translate_batch(
                    j->engine->raw, j->plan->raw, views, j->text_count, c, &res, &j->fault);
            free(views);
            j->out_result = res;
            return;
        }
        case JOB_LIST:
            j->status = tr_engine_list(j->engine->raw, &j->out_catalog);
            return;
        case JOB_UNLOAD:
            j->status = tr_engine_unload(j->engine->raw, as_tr(&j->bytes_a), &j->out_u32);
            return;
        case JOB_TRIM_MEMORY:
            j->status = tr_engine_trim_memory(
                j->engine->raw, j->u64_arg, &j->out_u64_a, &j->out_u64_b);
            return;
        case JOB_INVALIDATE_CORRUPT: {
            TrModelKey key = {0};
            key.content = as_tr(&j->bytes_a);
            j->status = tr_engine_invalidate(j->engine->raw, key);
            return;
        }
        case JOB_INVALIDATE_REVOKE:
            j->status = tr_engine_invalidate(j->engine->raw, build_tr_key(&j->key_a));
            return;
        case JOB_MEMORY_STATS:
            j->status = tr_engine_memory_stats(j->engine->raw, &j->out_stats);
            return;
        case JOB_CLOSE_AND_WAIT:
            j->status = tr_engine_close_and_wait(j->engine->raw);
            return;
    }
}

/* ==================== JS Serialization Helpers ==================== */

static napi_value make_u8array(napi_env env, const uint8_t *data, size_t len) {
    void *dst = NULL;
    napi_value ab = NULL, ta = NULL;
    if (napi_create_arraybuffer(env, len, &dst, &ab) != napi_ok) return NULL;
    if (len && data && dst) memcpy(dst, data, len);
    if (napi_create_typedarray(env, napi_uint8_array, len, ab, 0, &ta) != napi_ok) return NULL;
    return ta;
}

static napi_value make_string_bytes(napi_env env, TrBytes b) {
    napi_value s = NULL;
    napi_create_string_utf8(env, b.len ? (const char *)b.data : "", b.len, &s);
    return s;
}

static void set_u32(napi_env env, napi_value obj, const char *k, uint32_t v) {
    napi_value val;
    if (napi_create_uint32(env, v, &val) == napi_ok) napi_set_named_property(env, obj, k, val);
}

static void set_i32(napi_env env, napi_value obj, const char *k, int32_t v) {
    napi_value val;
    if (napi_create_int32(env, v, &val) == napi_ok) napi_set_named_property(env, obj, k, val);
}

static void set_f64(napi_env env, napi_value obj, const char *k, double v) {
    napi_value val;
    if (napi_create_double(env, v, &val) == napi_ok) napi_set_named_property(env, obj, k, val);
}

static void set_bool(napi_env env, napi_value obj, const char *k, bool v) {
    napi_value val;
    if (napi_get_boolean(env, v, &val) == napi_ok) napi_set_named_property(env, obj, k, val);
}

static napi_value make_key_array(napi_env env, const uint8_t *keys, size_t count) {
    napi_value arr = NULL;
    napi_create_array_with_length(env, count, &arr);
    for (size_t i = 0; i < count; ++i) {
        napi_value item = make_u8array(env, keys + i * 32, 32);
        napi_set_element(env, arr, (uint32_t)i, item);
    }
    return arr;
}

static napi_value make_model_key_js(napi_env env, TrModelKey k) {
    napi_value obj;
    napi_create_object(env, &obj);
    napi_set_named_property(env, obj, "source", make_string_bytes(env, k.source));
    napi_set_named_property(env, obj, "target", make_string_bytes(env, k.target));
    napi_set_named_property(env, obj, "version", make_string_bytes(env, k.version));
    napi_set_named_property(env, obj, "content", make_u8array(env, k.content.data, k.content.len));
    return obj;
}

static napi_value make_leg_js(napi_env env, TrLeg leg) {
    napi_value obj;
    napi_create_object(env, &obj);
    napi_set_named_property(env, obj, "key", make_model_key_js(env, leg.key));
    set_u32(env, obj, "tier", leg.tier);
    set_u32(env, obj, "architecture", leg.architecture);
    set_u32(env, obj, "channel", leg.channel);
    set_u32(env, obj, "adjustments", leg.adjustments);
    set_f64(env, obj, "generation", (double)leg.generation);
    return obj;
}

static bool has_nonzero_32(const uint8_t b[32]) {
    for (size_t i = 0; i < 32; ++i) {
        if (b[i]) return true;
    }
    return false;
}

static napi_value make_fault_js(napi_env env, int32_t code, const TrFault *f,
                                const OwnedPackages *pkgs) {
    napi_value obj;
    napi_create_object(env, &obj);
    set_i32(env, obj, "code", code);
    set_i32(env, obj, "stage", (f && f->code != TR_OK) ? (int32_t)f->stage : -1);
    set_u32(env, obj, "hop", f ? f->hop : 0u);
    set_u32(env, obj, "stop", f ? f->stop : 0u);
    set_i32(env, obj, "input", (f && f->input != SIZE_MAX) ? (int32_t)f->input : -1);
    set_i32(env, obj, "segment", (f && f->segment != SIZE_MAX) ? (int32_t)f->segment : -1);
    set_u32(env, obj, "width", f ? (uint32_t)f->width : 0u);
    if (f && has_nonzero_32(f->content)) {
        napi_set_named_property(env, obj, "content", make_u8array(env, f->content, 32));
    }
    if (pkgs && pkgs->missing_count) {
        napi_set_named_property(
            env, obj, "missing", make_key_array(env, pkgs->missing, pkgs->missing_count));
    }
    if (pkgs && pkgs->repair_count) {
        napi_set_named_property(
            env, obj, "repair", make_key_array(env, pkgs->repair, pkgs->repair_count));
    }
    return obj;
}

static napi_value make_rows_js(napi_env env, TrResult *res) {
    TrRows rows = {0};
    if (tr_result_rows(res, &rows) != TR_OK) return NULL;
    napi_value arr;
    napi_create_array_with_length(env, rows.count, &arr);
    for (size_t i = 0; i < rows.count; ++i) {
        const TrRow *r = &rows.rows[i];
        napi_value item;
        napi_create_object(env, &item);
        set_u32(env, item, "status", r->status);
        napi_set_named_property(env, item, "text", make_string_bytes(env, r->text));
        if (r->fault.code != TR_OK) {
            napi_set_named_property(
                env, item, "fault", make_fault_js(env, r->fault.code, &r->fault, NULL));
        }
        napi_set_named_property(
            env, item, "firstStops", make_u8array(env, r->first_stops.data, r->first_stops.len));
        napi_set_named_property(
            env, item, "secondStops", make_u8array(env, r->second_stops.data, r->second_stops.len));
        napi_value sk;
        napi_create_array_with_length(env, r->skipped_count, &sk);
        for (size_t k = 0; k < r->skipped_count; ++k) {
            napi_value idx;
            napi_create_uint32(env, (uint32_t)r->skipped[k], &idx);
            napi_set_element(env, sk, (uint32_t)k, idx);
        }
        napi_set_named_property(env, item, "skipped", sk);
        set_u32(env, item, "rewrapped", (uint32_t)r->rewrapped);
        napi_set_element(env, arr, (uint32_t)i, item);
    }
    return arr;
}

static napi_value make_inventory_js(napi_env env, TrCatalogList *list) {
    TrCatalogView v = {0};
    if (tr_catalog_view(list, &v) != TR_OK) return NULL;
    napi_value root, models, langs;
    napi_create_object(env, &root);
    napi_create_array_with_length(env, v.model_count, &models);
    for (size_t i = 0; i < v.model_count; ++i) {
        napi_value item;
        napi_create_object(env, &item);
        napi_set_named_property(env, item, "model", make_leg_js(env, v.models[i].model));
        set_u32(env, item, "health", v.models[i].health);
        set_bool(env, item, "resident", v.models[i].resident != 0);
        napi_set_element(env, models, (uint32_t)i, item);
    }
    napi_create_array_with_length(env, v.language_count, &langs);
    for (size_t i = 0; i < v.language_count; ++i) {
        napi_value item;
        napi_create_object(env, &item);
        napi_set_named_property(env, item, "source", make_string_bytes(env, v.languages[i].source));
        napi_set_named_property(env, item, "target", make_string_bytes(env, v.languages[i].target));
        set_u32(env, item, "route", v.languages[i].route);
        set_bool(env, item, "installed", v.languages[i].installed != 0);
        set_bool(env, item, "resident", v.languages[i].resident != 0);
        napi_set_element(env, langs, (uint32_t)i, item);
    }
    napi_set_named_property(env, root, "models", models);
    napi_set_named_property(env, root, "languages", langs);
    return root;
}

static void deliver_on_js(napi_env env, napi_value js_cb, void *ctx, void *data) {
    (void)js_cb;
    (void)ctx;
    Job *j = (Job *)data;
    if (!env) {
        napi_release_threadsafe_function(j->tsfn, napi_tsfn_release);
        job_free(j);
        return;
    }
    if (j->status != TR_OK) {
        napi_value err = make_fault_js(env, j->status, &j->fault, &j->packages);
        napi_reject_deferred(env, j->deferred, err);
        napi_release_threadsafe_function(j->tsfn, napi_tsfn_release);
        job_free(j);
        return;
    }

    napi_value result = NULL;
    switch (j->kind) {
        case JOB_OPEN: {
            EngineHandle *eh = j->out_engine;
            j->out_engine = NULL; // Transfer ownership to JS bigint handle
            napi_create_bigint_uint64(env, (uint64_t)(uintptr_t)eh, &result);
            break;
        }
        case JOB_RESOLVE: {
            PlanHandle *ph = j->out_plan;
            j->out_plan = NULL; // Transfer ownership to JS bigint handle
            napi_create_bigint_uint64(env, (uint64_t)(uintptr_t)ph, &result);
            break;
        }
        case JOB_PRELOAD: {
            napi_create_array_with_length(env, j->preload_legs, &result);
            for (size_t i = 0; i < j->preload_legs; ++i) {
                napi_value st;
                napi_create_uint32(env, j->preload_states[i], &st);
                napi_set_element(env, result, (uint32_t)i, st);
            }
            break;
        }
        case JOB_TRANSLATE_BATCH:
            result = make_rows_js(env, j->out_result);
            break;
        case JOB_LIST:
            result = make_inventory_js(env, j->out_catalog);
            break;
        case JOB_UNLOAD:
            napi_create_uint32(env, j->out_u32, &result);
            break;
        case JOB_TRIM_MEMORY:
            napi_create_object(env, &result);
            set_f64(env, result, "released", (double)j->out_u64_a);
            set_f64(env, result, "deferred", (double)j->out_u64_b);
            break;
        case JOB_MEMORY_STATS:
            napi_create_object(env, &result);
            set_f64(env, result, "resident", (double)j->out_stats.resident);
            set_f64(env, result, "inFlight", (double)j->out_stats.in_flight);
            set_f64(env, result, "loading", (double)j->out_stats.loading);
            set_f64(env, result, "loads", (double)j->out_stats.loads);
            set_f64(env, result, "hits", (double)j->out_stats.hits);
            set_f64(env, result, "generation", (double)j->out_stats.generation);
            set_f64(env, result, "modelEstimate", (double)j->out_stats.model_estimate);
            set_f64(env, result, "mappedBytes", (double)j->out_stats.mapped_bytes);
            set_f64(env, result, "mappedAllowance", (double)j->out_stats.mapped_allowance);
            set_f64(env, result, "idleSessions", (double)j->out_stats.idle_sessions);
            set_f64(env, result, "requests", (double)j->out_stats.requests);
            set_f64(env, result, "reserved", (double)j->out_stats.reserved);
            set_f64(env, result, "results", (double)j->out_stats.results);
            break;
        default:
            napi_get_undefined(env, &result);
            break;
    }

    if (result) {
        napi_resolve_deferred(env, j->deferred, result);
    } else {
        napi_reject_deferred(env, j->deferred, make_fault_js(env, TR_PANIC, NULL, NULL));
    }
    napi_release_threadsafe_function(j->tsfn, napi_tsfn_release);
    job_free(j);
}

/* ==================== JS Argument Parsing Helpers ==================== */

static bool read_optional_bigint_ptr(napi_env env, napi_value val, void **out) {
    *out = NULL;
    napi_valuetype ty;
    if (napi_typeof(env, val, &ty) != napi_ok) return false;
    if (ty == napi_undefined || ty == napi_null) return true;
    if (ty != napi_bigint) return false;
    uint64_t raw = 0;
    bool lossless = false;
    if (napi_get_value_bigint_uint64(env, val, &raw, &lossless) != napi_ok || !lossless) {
        return false;
    }
    *out = (void *)(uintptr_t)raw;
    return true;
}

static bool read_bigint_ptr(napi_env env, napi_value val, void **out) {
    if (!read_optional_bigint_ptr(env, val, out)) return false;
    return *out != NULL;
}

static bool read_u8array_owned(napi_env env, napi_value val, size_t max_len, OwnedBytes *out) {
    napi_typedarray_type ty;
    size_t len = 0, offset = 0;
    void *data = NULL;
    napi_value ab = NULL;
    if (napi_get_typedarray_info(env, val, &ty, &len, &data, &ab, &offset) != napi_ok ||
        ty != napi_uint8_array || len > max_len) {
        return false;
    }
    return owned_bytes_copy((const uint8_t *)data, len, out);
}

static bool read_string_owned(napi_env env, napi_value val, size_t max_len, OwnedBytes *out) {
    size_t len = 0;
    if (napi_get_value_string_utf8(env, val, NULL, 0, &len) != napi_ok || len > max_len) {
        return false;
    }
    if (len == 0) {
        out->data = NULL;
        out->len = 0;
        return true;
    }
    uint8_t *buf = malloc(len + 1);
    if (!buf) return false;
    size_t copied = 0;
    if (napi_get_value_string_utf8(env, val, (char *)buf, len + 1, &copied) != napi_ok) {
        free(buf);
        return false;
    }
    out->data = buf;
    out->len = copied;
    return true;
}

static bool read_u64_num(napi_env env, napi_value val, uint64_t *out) {
    double d = 0;
    if (napi_get_value_double(env, val, &d) != napi_ok || d < 0) return false;
    *out = (uint64_t)d;
    return true;
}

static bool read_installs(napi_env env, napi_value arr, OwnedInstall **out, size_t *out_n) {
    *out = NULL;
    *out_n = 0;
    bool is_arr = false;
    uint32_t n = 0;
    if (napi_is_array(env, arr, &is_arr) != napi_ok || !is_arr ||
        napi_get_array_length(env, arr, &n) != napi_ok || n > MAX_INSTALLS) {
        return false;
    }
    if (!n) return true;
    OwnedInstall *items = calloc(n, sizeof(*items));
    if (!items) return false;
    for (uint32_t i = 0; i < n; ++i) {
        napi_value el, c, d, g, h;
        uint32_t health = 0;
        uint64_t gen = 0;
        if (napi_get_element(env, arr, i, &el) != napi_ok ||
            napi_get_named_property(env, el, "content", &c) != napi_ok ||
            napi_get_named_property(env, el, "directory", &d) != napi_ok ||
            napi_get_named_property(env, el, "generation", &g) != napi_ok ||
            napi_get_named_property(env, el, "health", &h) != napi_ok ||
            !read_u8array_owned(env, c, 32, &items[i].content) || items[i].content.len != 32 ||
            !read_string_owned(env, d, 4096, &items[i].directory) ||
            !read_u64_num(env, g, &gen) ||
            napi_get_value_uint32(env, h, &health) != napi_ok) {
            owned_installs_free(items, n);
            return false;
        }
        items[i].generation = gen;
        items[i].health = health;
    }
    *out = items;
    *out_n = n;
    return true;
}

static bool read_estimates(napi_env env, napi_value arr, OwnedEstimate **out, size_t *out_n) {
    *out = NULL;
    *out_n = 0;
    bool is_arr = false;
    uint32_t n = 0;
    if (napi_is_array(env, arr, &is_arr) != napi_ok || !is_arr ||
        napi_get_array_length(env, arr, &n) != napi_ok || n > MAX_INSTALLS) {
        return false;
    }
    if (!n) return true;
    OwnedEstimate *items = calloc(n, sizeof(*items));
    if (!items) return false;
    for (uint32_t i = 0; i < n; ++i) {
        napi_value el, c, r, l, s, m;
        if (napi_get_element(env, arr, i, &el) != napi_ok ||
            napi_get_named_property(env, el, "content", &c) != napi_ok ||
            napi_get_named_property(env, el, "resident", &r) != napi_ok ||
            napi_get_named_property(env, el, "loading", &l) != napi_ok ||
            napi_get_named_property(env, el, "session", &s) != napi_ok ||
            napi_get_named_property(env, el, "mappedAllowance", &m) != napi_ok ||
            !read_u8array_owned(env, c, 32, &items[i].content) || items[i].content.len != 32 ||
            !read_u64_num(env, r, &items[i].resident) ||
            !read_u64_num(env, l, &items[i].loading) ||
            !read_u64_num(env, s, &items[i].session) ||
            !read_u64_num(env, m, &items[i].mapped_allowance)) {
            owned_estimates_free(items, n);
            return false;
        }
    }
    *out = items;
    *out_n = n;
    return true;
}

static bool read_model_key_opt(napi_env env, napi_value val, OwnedModelKey *out) {
    memset(out, 0, sizeof(*out));
    napi_valuetype ty;
    if (napi_typeof(env, val, &ty) != napi_ok) return false;
    if (ty == napi_undefined || ty == napi_null) return true;
    if (ty != napi_object) return false;
    napi_value s, t, v, c;
    if (napi_get_named_property(env, val, "source", &s) != napi_ok ||
        napi_get_named_property(env, val, "target", &t) != napi_ok ||
        napi_get_named_property(env, val, "version", &v) != napi_ok ||
        napi_get_named_property(env, val, "content", &c) != napi_ok ||
        !read_string_owned(env, s, 255, &out->source) ||
        !read_string_owned(env, t, 255, &out->target) ||
        !read_string_owned(env, v, 255, &out->version) ||
        !read_u8array_owned(env, c, 32, &out->content) || out->content.len != 32) {
        owned_key_free(out);
        return false;
    }
    out->present = true;
    return true;
}

static napi_value reject_immediately(napi_env env, int32_t code, int32_t stage) {
    napi_deferred d;
    napi_value promise;
    if (napi_create_promise(env, &d, &promise) != napi_ok) return NULL;
    TrFault f = {0};
    f.code = code;
    f.stage = stage >= 0 ? (uint32_t)stage : 0u;
    f.input = SIZE_MAX;
    f.segment = SIZE_MAX;
    napi_reject_deferred(env, d, make_fault_js(env, code, stage >= 0 ? &f : NULL, NULL));
    return promise;
}

static napi_value submit_job(napi_env env, Job *job, WorkerPool *pool, bool detached) {
    napi_value promise, name;
    if (napi_create_promise(env, &job->deferred, &promise) != napi_ok) {
        job_free(job);
        return NULL;
    }
    napi_create_string_utf8(env, "translations_ohos_cb", NAPI_AUTO_LENGTH, &name);
    if (napi_create_threadsafe_function(
            env, NULL, NULL, name, 0, 1, NULL, NULL, NULL, deliver_on_js, &job->tsfn) != napi_ok) {
        napi_reject_deferred(env, job->deferred, make_fault_js(env, TR_RESOURCE_LIMIT, NULL, NULL));
        job_free(job);
        return promise;
    }
    if (detached) {
        pthread_t tid;
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setstacksize(&attr, WORKER_STACK_BYTES);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        int rc = pthread_create(&tid, &attr, detached_job_thread, job);
        pthread_attr_destroy(&attr);
        if (rc != 0) {
            napi_release_threadsafe_function(job->tsfn, napi_tsfn_release);
            napi_reject_deferred(
                env, job->deferred, make_fault_js(env, TR_RESOURCE_LIMIT, NULL, NULL));
            job_free(job);
        }
        return promise;
    }
    SubmitStatus st = pool_submit(pool, job);
    if (st != SUBMIT_OK) {
        napi_release_threadsafe_function(job->tsfn, napi_tsfn_release);
        int32_t code = st == SUBMIT_CANCELLED ? TR_CANCELLED : TR_BUSY;
        napi_reject_deferred(env, job->deferred, make_fault_js(env, code, NULL, NULL));
        job_free(job);
    }
    return promise;
}

/* ==================== Exported N-API Entry Points ==================== */

static napi_value api_abi_version(napi_env env, napi_callback_info info) {
    (void)info;
    napi_value out;
    napi_create_uint32(env, tr_abi_version(), &out);
    return out;
}

static napi_value api_error_message(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    int32_t code = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1) {
        napi_get_value_int32(env, argv[0], &code);
    }
    napi_value out;
    napi_create_string_utf8(env, tr_error_message(code), NAPI_AUTO_LENGTH, &out);
    return out;
}

static napi_value api_cancel_create(napi_env env, napi_callback_info info) {
    (void)info;
    CancelHandle *h = cancel_create_handle();
    if (!h) {
        napi_throw_error(env, "TR_RESOURCE_LIMIT", tr_error_message(TR_RESOURCE_LIMIT));
        return NULL;
    }
    napi_value out;
    napi_create_bigint_uint64(env, (uint64_t)(uintptr_t)h, &out);
    return out;
}

static napi_value api_cancel_signal(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1 &&
        read_bigint_ptr(env, argv[0], &ptr)) {
        cancel_signal_handle((CancelHandle *)ptr);
    }
    napi_value u;
    napi_get_undefined(env, &u);
    return u;
}

static napi_value api_cancel_release(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1 &&
        read_bigint_ptr(env, argv[0], &ptr)) {
        cancel_release((CancelHandle *)ptr);
    }
    napi_value u;
    napi_get_undefined(env, &u);
    return u;
}

static napi_value api_engine_open(napi_env env, napi_callback_info info) {
    size_t argc = 9;
    napi_value argv[9];
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 9) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_OPEN;

    uint32_t cap = 0, par = 0, qos = 0;
    if (napi_get_value_uint32(env, argv[0], &job->storage) != napi_ok ||
        napi_get_value_uint32(env, argv[1], &job->budget_mode) != napi_ok ||
        !read_u64_num(env, argv[2], &job->u64_arg) ||
        !read_estimates(env, argv[3], &job->estimates, &job->estimate_count) ||
        !read_u8array_owned(env, argv[4], MAX_CATALOG_BYTES, &job->bytes_a) ||
        !read_installs(env, argv[5], &job->installs, &job->install_count) ||
        napi_get_value_uint32(env, argv[6], &cap) != napi_ok ||
        napi_get_value_uint32(env, argv[7], &par) != napi_ok ||
        napi_get_value_uint32(env, argv[8], &qos) != napi_ok ||
        cap == 0 || par == 0 || par > cap || qos > (uint32_t)QOS_USER_INTERACTIVE) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    job->capacity = cap;
    job->parallelism = par;
    job->qos = (QoS_Level)qos;
    return submit_job(env, job, NULL, true);
}

static napi_value api_engine_update_inventory(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value argv[3];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 3 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_UPDATE_INVENTORY;
    job->engine = eh;
    engine_retain(eh);
    if (!read_u8array_owned(env, argv[1], MAX_CATALOG_BYTES, &job->bytes_a) ||
        !read_installs(env, argv[2], &job->installs, &job->install_count)) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_update_costs(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_UPDATE_COSTS;
    job->engine = eh;
    engine_retain(eh);
    if (!read_estimates(env, argv[1], &job->estimates, &job->estimate_count)) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_set_memory_limit(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    uint64_t limit = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr) || !read_u64_num(env, argv[1], &limit)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_SET_MEMORY_LIMIT;
    job->engine = eh;
    engine_retain(eh);
    job->u64_arg = limit;
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_set_idle_cache(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value argv[3];
    void *ptr = NULL;
    bool enabled = false;
    uint64_t bytes = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 3 ||
        !read_bigint_ptr(env, argv[0], &ptr) ||
        napi_get_value_bool(env, argv[1], &enabled) != napi_ok ||
        !read_u64_num(env, argv[2], &bytes)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_SET_IDLE_CACHE;
    job->engine = eh;
    engine_retain(eh);
    job->bool_arg = enabled;
    job->u64_arg = bytes;
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_set_max_tasks(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value argv[3];
    void *ptr = NULL;
    bool enabled = false;
    uint32_t limit = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 3 ||
        !read_bigint_ptr(env, argv[0], &ptr) ||
        napi_get_value_bool(env, argv[1], &enabled) != napi_ok ||
        napi_get_value_uint32(env, argv[2], &limit) != napi_ok) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_SET_MAX_TASKS;
    job->engine = eh;
    engine_retain(eh);
    job->bool_arg = enabled;
    job->size_arg = limit;
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_resolve(napi_env env, napi_callback_info info) {
    size_t argc = 10;
    napi_value argv[10];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc < 8 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_RESOLVE;
    job->engine = eh;
    engine_retain(eh);
    if (!read_string_owned(env, argv[1], 255, &job->bytes_a) ||
        !read_string_owned(env, argv[2], 255, &job->bytes_b) ||
        napi_get_value_uint32(env, argv[3], &job->tier) != napi_ok ||
        napi_get_value_uint32(env, argv[4], &job->policy) != napi_ok ||
        napi_get_value_bool(env, argv[5], &job->allow_pivot) != napi_ok ||
        napi_get_value_uint32(env, argv[6], &job->mode) != napi_ok ||
        napi_get_value_uint32(env, argv[7], &job->format) != napi_ok ||
        (argc > 8 && !read_model_key_opt(env, argv[8], &job->key_a)) ||
        (argc > 9 && !read_model_key_opt(env, argv[9], &job->key_b))) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_plan_view(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 1 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        napi_throw_error(env, "TR_INVALID", tr_error_message(TR_INVALID));
        return NULL;
    }
    PlanHandle *ph = (PlanHandle *)ptr;
    TrPlanView v = {0};
    int32_t st = tr_plan_view(ph->raw, &v);
    if (st != TR_OK) {
        napi_throw_error(env, "TR_PLAN_VIEW", tr_error_message(st));
        return NULL;
    }
    size_t leg_count = v.route <= 2 ? (size_t)v.route : 0;
    TrLeg legs[2] = {v.first, v.second};
    napi_value obj, legs_arr;
    napi_create_object(env, &obj);
    set_u32(env, obj, "route", v.route);
    set_u32(env, obj, "mode", v.mode);
    set_u32(env, obj, "format", v.format);
    napi_create_array_with_length(env, leg_count, &legs_arr);
    for (size_t i = 0; i < leg_count; ++i) {
        napi_set_element(env, legs_arr, (uint32_t)i, make_leg_js(env, legs[i]));
    }
    napi_set_named_property(env, obj, "legs", legs_arr);
    napi_set_named_property(env, obj, "repair", make_key_array(env, v.repair, v.repair_count));
    return obj;
}

static napi_value api_plan_release(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1 &&
        read_bigint_ptr(env, argv[0], &ptr)) {
        plan_release((PlanHandle *)ptr);
    }
    napi_value u;
    napi_get_undefined(env, &u);
    return u;
}

static napi_value api_engine_preload(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value argv[3];
    void *ep = NULL, *pp = NULL, *cp = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 3 ||
        !read_bigint_ptr(env, argv[0], &ep) || !read_bigint_ptr(env, argv[1], &pp)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    if (!read_optional_bigint_ptr(env, argv[2], &cp)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ep;
    PlanHandle *ph = (PlanHandle *)pp;
    CancelHandle *ch = (CancelHandle *)cp;
    TrPlanView pv = {0};
    bool is_identity = (tr_plan_view(ph->raw, &pv) == TR_OK && pv.route == TR_IDENTITY);

    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_PRELOAD;
    job->engine = eh;
    job->plan = ph;
    job->cancel = ch;
    engine_retain(eh);
    plan_retain(ph);
    cancel_retain(ch);
    return submit_job(env, job, is_identity ? &eh->control : &eh->inference, false);
}

static napi_value api_engine_translate_batch(napi_env env, napi_callback_info info) {
    size_t argc = 5;
    napi_value argv[5];
    void *ep = NULL, *pp = NULL, *cp = NULL;
    bool detailed = false;
    bool is_arr = false;
    uint32_t count = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 5 ||
        !read_bigint_ptr(env, argv[0], &ep) || !read_bigint_ptr(env, argv[1], &pp) ||
        napi_is_array(env, argv[3], &is_arr) != napi_ok || !is_arr ||
        napi_get_array_length(env, argv[3], &count) != napi_ok ||
        napi_get_value_bool(env, argv[4], &detailed) != napi_ok) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    if (!read_optional_bigint_ptr(env, argv[2], &cp)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    if (count > MAX_BATCH_ITEMS) {
        return reject_immediately(env, TR_RESOURCE_LIMIT, TR_TOKENIZE);
    }

    EngineHandle *eh = (EngineHandle *)ep;
    PlanHandle *ph = (PlanHandle *)pp;
    CancelHandle *ch = (CancelHandle *)cp;
    TrPlanView pv = {0};
    bool is_identity = (tr_plan_view(ph->raw, &pv) == TR_OK && pv.route == TR_IDENTITY);

    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_TRANSLATE_BATCH;
    job->engine = eh;
    job->plan = ph;
    job->cancel = ch;
    job->detailed = detailed;
    job->text_count = count;
    engine_retain(eh);
    plan_retain(ph);
    cancel_retain(ch);

    if (count) {
        job->texts = calloc(count, sizeof(*job->texts));
        job->declared_lens = calloc(count, sizeof(*job->declared_lens));
        if (!job->texts || !job->declared_lens) {
            job_free(job);
            return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
        }
        for (uint32_t i = 0; i < count; ++i) {
            napi_value el;
            size_t len = 0;
            if (napi_get_element(env, argv[3], i, &el) != napi_ok ||
                napi_get_value_string_utf8(env, el, NULL, 0, &len) != napi_ok) {
                job_free(job);
                return reject_immediately(env, TR_INVALID, -1);
            }
            job->declared_lens[i] = len;
            // Items > 1 MiB are never copied; Rust rejects by declared length alone.
            if (len > 0 && len <= MAX_ITEM_BYTES) {
                if (!read_string_owned(env, el, MAX_ITEM_BYTES, &job->texts[i])) {
                    job_free(job);
                    return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
                }
            }
        }
    }
    return submit_job(env, job, is_identity ? &eh->control : &eh->inference, false);
}

static napi_value api_engine_list(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 1 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_LIST;
    job->engine = eh;
    engine_retain(eh);
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_unload(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_UNLOAD;
    job->engine = eh;
    engine_retain(eh);
    if (!read_u8array_owned(env, argv[1], 32, &job->bytes_a) || job->bytes_a.len != 32) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_trim_memory(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    uint64_t target = 0;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr) || !read_u64_num(env, argv[1], &target)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_TRIM_MEMORY;
    job->engine = eh;
    engine_retain(eh);
    job->u64_arg = target;
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_invalidate_corrupt(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_INVALIDATE_CORRUPT;
    job->engine = eh;
    engine_retain(eh);
    if (!read_u8array_owned(env, argv[1], 32, &job->bytes_a) || job->bytes_a.len != 32) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_invalidate_revoke(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value argv[2];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 2 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_INVALIDATE_REVOKE;
    job->engine = eh;
    engine_retain(eh);
    if (!read_model_key_opt(env, argv[1], &job->key_a) || !job->key_a.present) {
        job_free(job);
        return reject_immediately(env, TR_INVALID, -1);
    }
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_memory_stats(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 1 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_MEMORY_STATS;
    job->engine = eh;
    engine_retain(eh);
    return submit_job(env, job, &eh->control, false);
}

static napi_value api_engine_close(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1 &&
        read_bigint_ptr(env, argv[0], &ptr)) {
        EngineHandle *eh = (EngineHandle *)ptr;
        tr_engine_close(eh->raw);
    }
    napi_value u;
    napi_get_undefined(env, &u);
    return u;
}

static napi_value api_engine_close_and_wait(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) != napi_ok || argc != 1 ||
        !read_bigint_ptr(env, argv[0], &ptr)) {
        return reject_immediately(env, TR_INVALID, -1);
    }
    EngineHandle *eh = (EngineHandle *)ptr;
    tr_engine_close(eh->raw);
    Job *job = calloc(1, sizeof(*job));
    if (!job) return reject_immediately(env, TR_RESOURCE_LIMIT, -1);
    job->kind = JOB_CLOSE_AND_WAIT;
    job->engine = eh;
    engine_retain(eh);
    // Dedicated detached closer thread never competes with bounded control queue.
    return submit_job(env, job, NULL, true);
}

static napi_value api_engine_release(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value argv[1];
    void *ptr = NULL;
    if (napi_get_cb_info(env, info, &argc, argv, NULL, NULL) == napi_ok && argc == 1 &&
        read_bigint_ptr(env, argv[0], &ptr)) {
        EngineHandle *eh = (EngineHandle *)ptr;
        tr_engine_close(eh->raw);
        engine_release(eh);
    }
    napi_value u;
    napi_get_undefined(env, &u);
    return u;
}

#define EXPORT_FN(name, fn) \
    { name, NULL, fn, NULL, NULL, NULL, napi_default, NULL }

static napi_value module_init(napi_env env, napi_value exports) {
    if (tr_abi_version() != 1) {
        napi_throw_error(env, "TR_ABI_MISMATCH", "translations_ffi ABI version != 1");
        return NULL;
    }
    napi_property_descriptor props[] = {
        EXPORT_FN("abiVersion", api_abi_version),
        EXPORT_FN("errorMessage", api_error_message),
        EXPORT_FN("cancelCreate", api_cancel_create),
        EXPORT_FN("cancelSignal", api_cancel_signal),
        EXPORT_FN("cancelRelease", api_cancel_release),
        EXPORT_FN("engineOpen", api_engine_open),
        EXPORT_FN("engineUpdateInventory", api_engine_update_inventory),
        EXPORT_FN("engineUpdateCosts", api_engine_update_costs),
        EXPORT_FN("engineSetMemoryLimit", api_engine_set_memory_limit),
        EXPORT_FN("engineSetIdleCache", api_engine_set_idle_cache),
        EXPORT_FN("engineSetMaxTasks", api_engine_set_max_tasks),
        EXPORT_FN("engineResolve", api_engine_resolve),
        EXPORT_FN("planView", api_plan_view),
        EXPORT_FN("planRelease", api_plan_release),
        EXPORT_FN("enginePreload", api_engine_preload),
        EXPORT_FN("engineTranslateBatch", api_engine_translate_batch),
        EXPORT_FN("engineList", api_engine_list),
        EXPORT_FN("engineUnload", api_engine_unload),
        EXPORT_FN("engineTrimMemory", api_engine_trim_memory),
        EXPORT_FN("engineInvalidateCorrupt", api_engine_invalidate_corrupt),
        EXPORT_FN("engineInvalidateRevoke", api_engine_invalidate_revoke),
        EXPORT_FN("engineMemoryStats", api_engine_memory_stats),
        EXPORT_FN("engineClose", api_engine_close),
        EXPORT_FN("engineCloseAndWait", api_engine_close_and_wait),
        EXPORT_FN("engineRelease", api_engine_release),
    };
    napi_define_properties(env, exports, sizeof(props) / sizeof(props[0]), props);
    return exports;
}

static napi_module ohos_module = {
    .nm_version = 1,
    .nm_flags = 0,
    .nm_filename = NULL,
    .nm_register_func = module_init,
    .nm_modname = "translations_ohos",
    .nm_priv = NULL,
    .reserved = {0},
};

__attribute__((constructor)) static void register_translations_ohos(void) {
    napi_module_register(&ohos_module);
}
