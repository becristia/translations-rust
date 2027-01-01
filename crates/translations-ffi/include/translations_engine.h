#ifndef TRANSLATIONS_ENGINE_H
#define TRANSLATIONS_ENGINE_H
#include "translations.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Additive engine ABI. All buffers are borrowed during a call. Every content
 * identifier is exactly 32 opaque bytes, including embedded zeros. The host
 * authenticates the catalog, verifies the files, installs to an immutable
 * absolute directory and keeps every in-use installation accessible. */
typedef struct TrEngine TrEngine;
typedef struct TrPlan TrPlan;
typedef struct TrCatalogList TrCatalogList;
enum {
    TR_INVALID_CATALOG=12, TR_UNSUPPORTED_LANGUAGE=13, TR_UNSUPPORTED_DIRECTION=14,
    TR_SCRIPT_CONVERSION=15, TR_MODEL_NOT_ALLOWED=16, TR_VERSION_UNAVAILABLE=17,
    TR_TIER_UNAVAILABLE=18, TR_INTEGRITY=19, TR_BUDGET_UNKNOWN=20, TR_CLOSED=21,
    TR_STALE_PLAN=22, TR_INVALID_UTF8=23, TR_EMPTY_PIVOT=24, TR_INCOMPLETE_PIVOT=25,
    TR_NEEDS_INSTALL=26
};
enum { TR_OWNED=1, TR_MAPPED=2 };
enum { TR_BUDGET_OFF=0, TR_BUDGET_EXPLICIT=1, TR_BUDGET_AUTO=2 };
enum { TR_ABSENT=0, TR_VERIFIED=1, TR_DAMAGED=2 };
enum { TR_ARCH_TINY=0, TR_ARCH_BASE_MEMORY=1, TR_ARCH_BASE=2 };
enum { TR_UNMARKED=0, TR_RELEASE=1, TR_RELEASE_ANDROID=2, TR_RELEASE_DESKTOP=3, TR_NIGHTLY=4 };
enum { TR_AUTO=0, TR_FAST=1, TR_BALANCED=2, TR_QUALITY=3 };
enum { TR_PREFER=0, TR_STRICT=1 };
enum { TR_GUARDED=0, TR_MOZILLA=1 };
enum { TR_FORMAT_DEFAULT=0, TR_NATURAL=1, TR_FAITHFUL=2 };
enum { TR_IDENTITY=0, TR_DIRECT=1, TR_PIVOT=2 };
enum { TR_COMPLETE=0, TR_PARTIAL=1, TR_FAILED=2 };
enum { TR_NO_STOP=0, TR_EOS=1, TR_LENGTH_LIMIT=2, TR_REPETITION=3 };
enum { TR_RESOLVE=0, TR_ACQUIRE=1, TR_LOAD=2, TR_TOKENIZE=3, TR_DECODE=4, TR_COMPOSE=5 };
enum { TR_NOT_RESIDENT=0, TR_RELEASED=1, TR_DEFERRED=2 };
enum { TR_RESIDENT=0, TR_LOADED=1, TR_SKIPPED=2 };
enum { TR_TIER_ABSENT=1, TR_NOT_APPROVED=2, TR_NOT_INSTALLED=4, TR_CORRUPT_MODEL=8,
       TR_NO_ESTIMATE=16, TR_OVER_BUDGET=32 };
typedef struct { TrBytes content, directory; uint64_t generation; uint32_t health; } TrInstall;
typedef struct { TrBytes content; uint64_t resident, loading, session, mapped_allowance; } TrEstimate;
/* Select storage explicitly. Mapped is supported on AArch64 Apple/Android/OHOS.
 * Never truncate, replace or revoke access to a mapped file while in use.
 * budget_enabled: 0 disables budget, 1 requires explicit estimates, 2 falls back
 * to structural catalog estimates for uncalibrated models. */
typedef struct {
    uint32_t storage, budget_enabled;
    uint64_t limit;
    const TrEstimate *estimates;
    size_t count;
} TrEngineConfig;
typedef struct { TrBytes source, target, version, content; } TrModelKey;
/* Zero-init, set source and target. Blank locks are unconstrained. */
typedef struct {
    TrBytes source, target;
    uint32_t tier, strict, disable_pivot, mode, format;
    TrModelKey first, second;
} TrOptions;
/* Errors are copied out. A missing index is SIZE_MAX. Hop numbers start at 1.
 * Content identifies a failed model or the first requested repair, if any. */
typedef struct {
    int32_t code;
    uint32_t stage, hop, stop;
    size_t input, segment, width;
    uint8_t content[32];
} TrFault;
typedef struct {
    TrModelKey key;
    uint32_t tier, architecture, channel, adjustments;
    uint64_t generation;
} TrLeg;
typedef struct {
    uint32_t route, mode, format;
    TrLeg first, second;
    const uint8_t *missing, *repair;
    size_t missing_count, repair_count;
} TrPlanView;
/* Each string and all byte arrays in these views are borrowed from their owner.
 * Stop arrays hold one byte per segment (TR_EOS, TR_LENGTH_LIMIT, TR_REPETITION). */
typedef struct {
    uint32_t status;
    TrFault fault;
    TrBytes text, first_stops, second_stops;
    const size_t *skipped;
    size_t skipped_count, rewrapped;
} TrRow;
typedef struct { const TrRow *rows; size_t count; } TrRows;
typedef struct {
    uint64_t resident, in_flight, loading, loads, hits, generation, model_estimate,
        mapped_bytes, mapped_allowance, idle_sessions, requests, reserved, results;
} TrMemoryStats;
typedef struct { TrLeg model; uint32_t health, resident; } TrModelView;
typedef struct { TrBytes source, target; uint32_t route, installed, resident; } TrLanguageView;
typedef struct {
    const TrModelView *models;
    size_t model_count;
    const TrLanguageView *languages;
    size_t language_count;
} TrCatalogView;

int32_t tr_engine_create(TrEngineConfig, TrBytes, const TrInstall *, size_t, TrEngine **);
int32_t tr_engine_update_inventory(const TrEngine *, TrBytes, const TrInstall *, size_t);
/* TR_OK yields a ready plan. TR_NEEDS_INSTALL yields a package list in the same
 * handle. Free either with tr_plan_free. All other failures leave out NULL.
 * A nullable TrFault pointer receives details on engine errors. */
int32_t tr_engine_resolve(const TrEngine *, const TrOptions *, TrPlan **out, TrFault *);
/* v2 also returns an owned, non-executable repair list on TR_INTEGRITY.
 * Inspect it with tr_plan_view and release it with tr_plan_free. */
int32_t tr_engine_resolve_v2(const TrEngine *, const TrOptions *, TrPlan **out, TrFault *);
int32_t tr_plan_view(const TrPlan *, TrPlanView *);
void tr_plan_free(TrPlan *);
int32_t tr_engine_list(const TrEngine *, TrCatalogList **);
int32_t tr_catalog_view(const TrCatalogList *, TrCatalogView *);
void tr_catalog_list_free(TrCatalogList *);
/* Text is also readable via tr_result_get. Free with tr_result_free.
 * Results stay valid after freeing engine and plan. An item longer than
 * 1 MiB is rejected by length alone. Its data pointer is not accessed.
 * For all other items the borrowing contract in translations.h applies. */
int32_t tr_engine_translate(const TrEngine *, const TrPlan *, TrBytes, const TrCancel *, TrResult **, TrFault *);
int32_t tr_engine_translate_batch(const TrEngine *, const TrPlan *, const TrBytes *, size_t, const TrCancel *, TrResult **, TrFault *);
int32_t tr_engine_translate_batch_detailed(const TrEngine *, const TrPlan *, const TrBytes *, size_t, const TrCancel *, TrResult **, TrFault *);
int32_t tr_result_rows(const TrResult *, TrRows *);
/* Supply a two-element array for preload states. Unused legs are skipped. */
int32_t tr_engine_preload(const TrEngine *, const TrPlan *, const TrCancel *, uint32_t states[2], TrFault *);
int32_t tr_engine_unload(const TrEngine *, TrBytes content, uint32_t *state);
/* One-shot eviction. The configured cache policy is unchanged. */
int32_t tr_engine_trim_memory(const TrEngine *, uint64_t target, uint64_t *released, uint64_t *deferred);
/* Only content set means corrupt. A full logical key revokes that binding. */
int32_t tr_engine_invalidate(const TrEngine *, TrModelKey);
int32_t tr_engine_memory_stats(const TrEngine *, TrMemoryStats *);
int32_t tr_engine_close(const TrEngine *);
/* Background thread only. Closes admission and waits for all readers,
 * including cancelled loads and outstanding unmaps. Never call from a job. */
int32_t tr_engine_close_and_wait(const TrEngine *);
int32_t tr_engine_set_memory_limit(const TrEngine *, uint64_t limit);
int32_t tr_engine_update_costs(const TrEngine *, const TrEstimate *, size_t);
int32_t tr_engine_set_idle_cache(const TrEngine *, uint32_t enabled, uint64_t bytes);
int32_t tr_engine_set_max_tasks(const TrEngine *, uint32_t enabled, size_t limit);
/* Stop submitting work, close, then free after all outstanding calls return. */
void tr_engine_free(TrEngine *);
#ifdef __cplusplus
}
#endif
#endif
