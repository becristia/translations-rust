#include <jni.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include "translations_engine.h"

// All pointers originate in the Rust constructors. Translations.kt serializes
// close/cancel against use and never exposes handles in its public interface.
#define API(name) Java_org_translationsrust_Native_##name
#define PTR(type, handle) ((type *)(uintptr_t)(handle))
#define HANDLE(ptr) ((jlong)(uintptr_t)(ptr))

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm;
    (void)reserved;
    return tr_abi_version() == 1 ? JNI_VERSION_1_6 : JNI_ERR;
}

static void fail(JNIEnv *env, int32_t status, size_t index) {
    if ((*env)->ExceptionCheck(env)) return;
    jclass type = (*env)->FindClass(env, "org/translationsrust/TranslationException");
    if (!type) return;
    jmethodID ctor = (*env)->GetMethodID(env, type, "<init>", "(II)V");
    if (!ctor) {
        (*env)->DeleteLocalRef(env, type);
        return;
    }
    jint row = index <= INT_MAX ? (jint)index : -1;
    jthrowable error = (*env)->NewObject(env, type, ctor, (jint)status, row);
    if (error) {
        (*env)->Throw(env, error);
        (*env)->DeleteLocalRef(env, error);
    }
    (*env)->DeleteLocalRef(env, type);
}

static jbyteArray copy_raw(JNIEnv *env, const uint8_t *data, size_t len) {
    if (len > INT_MAX) return NULL;
    jbyteArray bytes = (*env)->NewByteArray(env, (jsize)len);
    if (bytes && len)
        (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)len, (const jbyte *)data);
    return (*env)->ExceptionCheck(env) ? NULL : bytes;
}

static jobjectArray copy_keys(JNIEnv *env, const uint8_t *keys, size_t count) {
    jclass byte_arr = (*env)->FindClass(env, "[B");
    if (!byte_arr) return NULL;
    jobjectArray out = (*env)->NewObjectArray(env, (jsize)count, byte_arr, NULL);
    (*env)->DeleteLocalRef(env, byte_arr);
    if (!out) return NULL;
    for (size_t i = 0; i < count; ++i) {
        jbyteArray item = copy_raw(env, keys + i * 32, 32);
        if (!item) {
            (*env)->DeleteLocalRef(env, out);
            return NULL;
        }
        (*env)->SetObjectArrayElement(env, out, (jsize)i, item);
        (*env)->DeleteLocalRef(env, item);
        if ((*env)->ExceptionCheck(env)) {
            (*env)->DeleteLocalRef(env, out);
            return NULL;
        }
    }
    return out;
}

static int has_content(const uint8_t content[32]) {
    for (size_t i = 0; i < 32; ++i) {
        if (content[i]) return 1;
    }
    return 0;
}

static jobject make_engine_error(JNIEnv *env, int32_t code, const TrFault *fault,
                                 const uint8_t *missing, size_t missing_count,
                                 const uint8_t *repair, size_t repair_count) {
    if ((*env)->ExceptionCheck(env)) return NULL;
    jclass type = (*env)->FindClass(env, "org/translationsrust/EngineError");
    if (!type) return NULL;
    jmethodID ctor = (*env)->GetMethodID(env, type, "<init>", "(IIIIIII[B[[B[[B)V");
    if (!ctor) {
        (*env)->DeleteLocalRef(env, type);
        return NULL;
    }
    jint stage = (fault && fault->code != TR_OK) ? (jint)fault->stage : -1;
    jint hop = fault ? (jint)fault->hop : 0;
    jint stop = fault ? (jint)fault->stop : 0;
    jint input = (fault && fault->input <= INT_MAX) ? (jint)fault->input : -1;
    jint segment = (fault && fault->segment <= INT_MAX) ? (jint)fault->segment : -1;
    jint width = (fault && fault->width <= INT_MAX) ? (jint)fault->width : 0;
    jbyteArray content = NULL;
    if (fault && has_content(fault->content)) {
        content = copy_raw(env, fault->content, 32);
        if (!content) {
            (*env)->DeleteLocalRef(env, type);
            return NULL;
        }
    }
    jobjectArray miss_arr = missing_count ? copy_keys(env, missing, missing_count) : NULL;
    if (missing_count && !miss_arr) {
        if (content) (*env)->DeleteLocalRef(env, content);
        (*env)->DeleteLocalRef(env, type);
        return NULL;
    }
    jobjectArray rep_arr = repair_count ? copy_keys(env, repair, repair_count) : NULL;
    if (repair_count && !rep_arr) {
        if (miss_arr) (*env)->DeleteLocalRef(env, miss_arr);
        if (content) (*env)->DeleteLocalRef(env, content);
        (*env)->DeleteLocalRef(env, type);
        return NULL;
    }
    jobject err = (*env)->NewObject(env, type, ctor, (jint)code, stage, hop, stop,
                                    input, segment, width, content, miss_arr, rep_arr);
    if (rep_arr) (*env)->DeleteLocalRef(env, rep_arr);
    if (miss_arr) (*env)->DeleteLocalRef(env, miss_arr);
    if (content) (*env)->DeleteLocalRef(env, content);
    (*env)->DeleteLocalRef(env, type);
    return err;
}

static void fail_engine(JNIEnv *env, int32_t code, const TrFault *fault,
                        const uint8_t *missing, size_t missing_count,
                        const uint8_t *repair, size_t repair_count) {
    if ((*env)->ExceptionCheck(env)) return;
    jobject err = make_engine_error(env, code, fault, missing, missing_count, repair, repair_count);
    if (err) {
        (*env)->Throw(env, (jthrowable)err);
        (*env)->DeleteLocalRef(env, err);
    }
}

// GetByteArrayElements may return a copy. Release it after the synchronous
// call, even on failure. No critical JNI region spans a Rust call.
static int borrow(JNIEnv *env, jbyteArray input, size_t max, TrBytes *out) {
    if (!input) return TR_INVALID;
    size_t len = (size_t)(*env)->GetArrayLength(env, input);
    if (len > max) return TR_RESOURCE_LIMIT;
    if (!len) return TR_OK;
    jbyte *data = (*env)->GetByteArrayElements(env, input, NULL);
    if (!data) return TR_RESOURCE_LIMIT;
    *out = (TrBytes){(const uint8_t *)data, len};
    return TR_OK;
}

static void release(JNIEnv *env, jbyteArray input, TrBytes view) {
    if (view.data)
        (*env)->ReleaseByteArrayElements(env, input, (jbyte *)view.data, JNI_ABORT);
}

JNIEXPORT jstring JNICALL API(errorMessage)(JNIEnv *env, jobject self, jint status) {
    (void)self;
    return (*env)->NewStringUTF(env, tr_error_message((int32_t)status));
}

JNIEXPORT jlong JNICALL API(load)(JNIEnv *env, jobject self, jbyteArray path) {
    (void)self;
    TrModel *model = NULL;
    TrBytes view = {0};
    int status = borrow(env, path, 1 << 20, &view);
    if (!status) status = tr_model_load(view, &model);
    release(env, path, view);
    if (status) fail(env, status, SIZE_MAX);
    return HANDLE(model);
}

JNIEXPORT jlong JNICALL API(loadBytes)(JNIEnv *env, jobject self, jbyteArray weights,
                                        jbyteArray shortlist, jbyteArray source, jbyteArray target) {
    (void)self;
    jbyteArray inputs[] = {weights, shortlist, source, target};
    const size_t limits[] = {96 << 20, 32 << 20, 8 << 20, 8 << 20};
    TrBytes views[4] = {0};
    TrModel *model = NULL;
    int status = TR_OK;
    for (int i = 0; i < 4 && !status; ++i)
        status = borrow(env, inputs[i], limits[i], &views[i]);
    if (!status)
        status = tr_model_load_from_memory(views[0], views[1], views[2], views[3], &model);
    for (int i = 0; i < 4; ++i) release(env, inputs[i], views[i]);
    if (status) fail(env, status, SIZE_MAX);
    return HANDLE(model);
}

JNIEXPORT jlong JNICALL API(createSession)(JNIEnv *env, jobject self, jlong model) {
    (void)self;
    TrSession *session = NULL;
    int status = tr_session_create(PTR(TrModel, model), &session);
    if (status) fail(env, status, SIZE_MAX);
    return HANDLE(session);
}

JNIEXPORT jlong JNICALL API(createCancel)(JNIEnv *env, jobject self) {
    (void)self;
    TrCancel *token = NULL;
    int status = tr_cancel_create(&token);
    if (status) fail(env, status, SIZE_MAX);
    return HANDLE(token);
}

JNIEXPORT void JNICALL API(cancel)(JNIEnv *env, jobject self, jlong token) {
    (void)env; (void)self;
    tr_cancel(PTR(TrCancel, token));
}

JNIEXPORT void JNICALL API(freeCancel)(JNIEnv *env, jobject self, jlong token) {
    (void)env; (void)self;
    tr_cancel_free(PTR(TrCancel, token));
}

JNIEXPORT void JNICALL API(freeSession)(JNIEnv *env, jobject self, jlong session) {
    (void)env; (void)self;
    tr_session_free(PTR(TrSession, session));
}

JNIEXPORT void JNICALL API(freeModel)(JNIEnv *env, jobject self, jlong model) {
    (void)env; (void)self;
    tr_model_free(PTR(TrModel, model));
}

static jbyteArray copy_bytes(JNIEnv *env, TrBytes view, size_t index) {
    if (view.len > INT_MAX) {
        fail(env, TR_RESOURCE_LIMIT, index);
        return NULL;
    }
    return copy_raw(env, view.data, view.len);
}

static jbyteArray copy_result(JNIEnv *env, TrResult *result, size_t index) {
    TrBytes view = {0};
    int status = tr_result_get(result, index, &view);
    if (status) {
        fail(env, status, index);
        return NULL;
    }
    return copy_bytes(env, view, index);
}

JNIEXPORT jbyteArray JNICALL API(translate)(JNIEnv *env, jobject self, jlong session,
                                             jlong token, jbyteArray text) {
    (void)self;
    TrResult *result = NULL;
    TrBytes view = {0};
    int status = borrow(env, text, 1 << 20, &view);
    if (!status) status = tr_translate(PTR(TrSession, session), view, PTR(TrCancel, token), &result);
    release(env, text, view);
    if (status) fail(env, status, SIZE_MAX);
    jbyteArray output = status ? NULL : copy_result(env, result, 0);
    tr_result_free(result);
    return output;
}

static jobjectArray copy_batch(JNIEnv *env, TrResult *result, jsize count) {
    if (tr_result_count(result) != (size_t)count) {
        fail(env, TR_INVALID, SIZE_MAX);
        return NULL;
    }
    jclass bytes = (*env)->FindClass(env, "[B");
    if (!bytes) return NULL;
    jobjectArray array = (*env)->NewObjectArray(env, count, bytes, NULL);
    (*env)->DeleteLocalRef(env, bytes);
    if (!array) return NULL;
    for (jsize i = 0; i < count; ++i) {
        jbyteArray value = copy_result(env, result, (size_t)i);
        if (!value) {
            (*env)->DeleteLocalRef(env, array);
            return NULL;
        }
        (*env)->SetObjectArrayElement(env, array, i, value);
        (*env)->DeleteLocalRef(env, value);
        if ((*env)->ExceptionCheck(env)) {
            (*env)->DeleteLocalRef(env, array);
            return NULL;
        }
    }
    return array;
}

JNIEXPORT jobjectArray JNICALL API(batch)(JNIEnv *env, jobject self, jlong session,
                                           jlong token, jobjectArray texts) {
    (void)self;
    jsize count = texts ? (*env)->GetArrayLength(env, texts) : -1;
    if (count < 0 || count > 4096) {
        fail(env, count < 0 ? TR_INVALID : TR_RESOURCE_LIMIT, SIZE_MAX);
        return NULL;
    }
    TrBytes *rows = count ? calloc((size_t)count, sizeof(*rows)) : NULL;
    if (count && !rows) {
        fail(env, TR_RESOURCE_LIMIT, SIZE_MAX);
        return NULL;
    }
    // Copy at most 1 MiB total, releasing each local reference immediately.
    size_t remaining = 1 << 20, failed = SIZE_MAX;
    int status = TR_OK;
    for (jsize i = 0; i < count; ++i) {
        jbyteArray row = (*env)->GetObjectArrayElement(env, texts, i);
        if (!row) {
            status = TR_INVALID;
        } else {
            size_t n = (size_t)(*env)->GetArrayLength(env, row);
            if (n > remaining) {
                status = TR_RESOURCE_LIMIT;
            } else if (n) {
                uint8_t *data = malloc(n);
                if (!data) {
                    status = TR_RESOURCE_LIMIT;
                } else {
                    rows[i] = (TrBytes){data, n};
                    (*env)->GetByteArrayRegion(env, row, 0, (jsize)n, (jbyte *)data);
                    if ((*env)->ExceptionCheck(env)) status = TR_INVALID;
                    remaining -= n;
                }
            }
            (*env)->DeleteLocalRef(env, row);
        }
        if (status) {
            failed = (size_t)i;
            break;
        }
    }
    TrResult *result = NULL;
    if (!status)
        status = tr_translate_batch(PTR(TrSession, session), rows, (size_t)count,
                                    PTR(TrCancel, token), &result, &failed);
    for (jsize i = 0; i < count; ++i) free((void *)rows[i].data);
    free(rows);
    if (status) fail(env, status, failed);
    jobjectArray output = status ? NULL : copy_batch(env, result, count);
    tr_result_free(result);
    return output;
}

/* ==================== TranslationEngine JNI ==================== */

static int copy_byte_array_owned(JNIEnv *env, jbyteArray arr, size_t max, TrBytes *out) {
    if (!arr) return TR_INVALID;
    size_t len = (size_t)(*env)->GetArrayLength(env, arr);
    if (len > max) return TR_RESOURCE_LIMIT;
    if (!len) {
        *out = (TrBytes){NULL, 0};
        return TR_OK;
    }
    uint8_t *buf = malloc(len);
    if (!buf) return TR_RESOURCE_LIMIT;
    (*env)->GetByteArrayRegion(env, arr, 0, (jsize)len, (jbyte *)buf);
    if ((*env)->ExceptionCheck(env)) {
        free(buf);
        return TR_INVALID;
    }
    *out = (TrBytes){buf, len};
    return TR_OK;
}

static int parse_installs(JNIEnv *env, jobjectArray contents, jobjectArray dirs,
                          jlongArray gens, jintArray healths,
                          TrInstall **out_items, size_t *out_count) {
    *out_items = NULL;
    *out_count = 0;
    if (!contents || !dirs || !gens || !healths) return TR_INVALID;
    jsize n = (*env)->GetArrayLength(env, contents);
    if (n < 0 || n > 16384 || (*env)->GetArrayLength(env, dirs) != n
        || (*env)->GetArrayLength(env, gens) != n || (*env)->GetArrayLength(env, healths) != n) {
        return TR_INVALID;
    }
    if (!n) return TR_OK;
    TrInstall *items = calloc((size_t)n, sizeof(*items));
    jlong *gen_vals = malloc((size_t)n * sizeof(*gen_vals));
    jint *health_vals = malloc((size_t)n * sizeof(*health_vals));
    if (!items || !gen_vals || !health_vals) {
        free(items);
        free(gen_vals);
        free(health_vals);
        return TR_RESOURCE_LIMIT;
    }
    (*env)->GetLongArrayRegion(env, gens, 0, n, gen_vals);
    (*env)->GetIntArrayRegion(env, healths, 0, n, health_vals);
    int status = (*env)->ExceptionCheck(env) ? TR_INVALID : TR_OK;
    for (jsize i = 0; i < n && !status; ++i) {
        jbyteArray c = (*env)->GetObjectArrayElement(env, contents, i);
        jbyteArray d = (*env)->GetObjectArrayElement(env, dirs, i);
        status = copy_byte_array_owned(env, c, 32, &items[i].content);
        if (!status && items[i].content.len != 32) status = TR_INVALID;
        if (!status) status = copy_byte_array_owned(env, d, 4096, &items[i].directory);
        if (c) (*env)->DeleteLocalRef(env, c);
        if (d) (*env)->DeleteLocalRef(env, d);
        if (gen_vals[i] < 0 || health_vals[i] < 0) status = TR_INVALID;
        items[i].generation = (uint64_t)gen_vals[i];
        items[i].health = (uint32_t)health_vals[i];
    }
    free(gen_vals);
    free(health_vals);
    if (status) {
        for (jsize i = 0; i < n; ++i) {
            free((void *)items[i].content.data);
            free((void *)items[i].directory.data);
        }
        free(items);
        return status;
    }
    *out_items = items;
    *out_count = (size_t)n;
    return TR_OK;
}

static void free_installs(TrInstall *items, size_t count) {
    for (size_t i = 0; i < count; ++i) {
        free((void *)items[i].content.data);
        free((void *)items[i].directory.data);
    }
    free(items);
}

static int parse_estimates(JNIEnv *env, jobjectArray contents, jlongArray nums,
                           TrEstimate **out_items, size_t *out_count) {
    *out_items = NULL;
    *out_count = 0;
    if (!contents || !nums) return TR_INVALID;
    jsize n = (*env)->GetArrayLength(env, contents);
    if (n < 0 || n > 16384 || (*env)->GetArrayLength(env, nums) != n * 4) return TR_INVALID;
    if (!n) return TR_OK;
    TrEstimate *items = calloc((size_t)n, sizeof(*items));
    jlong *raw_nums = malloc((size_t)n * 4 * sizeof(*raw_nums));
    if (!items || !raw_nums) {
        free(items);
        free(raw_nums);
        return TR_RESOURCE_LIMIT;
    }
    (*env)->GetLongArrayRegion(env, nums, 0, n * 4, raw_nums);
    int status = (*env)->ExceptionCheck(env) ? TR_INVALID : TR_OK;
    for (jsize i = 0; i < n && !status; ++i) {
        jbyteArray c = (*env)->GetObjectArrayElement(env, contents, i);
        status = copy_byte_array_owned(env, c, 32, &items[i].content);
        if (c) (*env)->DeleteLocalRef(env, c);
        if (!status && items[i].content.len != 32) status = TR_INVALID;
        for (int k = 0; k < 4; ++k) {
            if (raw_nums[i * 4 + k] < 0) status = TR_INVALID;
        }
        items[i].resident = (uint64_t)raw_nums[i * 4 + 0];
        items[i].loading = (uint64_t)raw_nums[i * 4 + 1];
        items[i].session = (uint64_t)raw_nums[i * 4 + 2];
        items[i].mapped_allowance = (uint64_t)raw_nums[i * 4 + 3];
    }
    free(raw_nums);
    if (status) {
        for (jsize i = 0; i < n; ++i) free((void *)items[i].content.data);
        free(items);
        return status;
    }
    *out_items = items;
    *out_count = (size_t)n;
    return TR_OK;
}

static void free_estimates(TrEstimate *items, size_t count) {
    for (size_t i = 0; i < count; ++i) free((void *)items[i].content.data);
    free(items);
}

JNIEXPORT jlong JNICALL API(engineCreate)(JNIEnv *env, jobject self,
                                           jint storage, jint budgetMode, jlong limit,
                                           jobjectArray estContents, jlongArray estNums,
                                           jbyteArray catalog,
                                           jobjectArray instContents, jobjectArray instDirs,
                                           jlongArray instGens, jintArray instHealths) {
    (void)self;
    if (storage < 0 || budgetMode < 0 || limit < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return 0;
    }
    TrBytes cat = {0};
    TrInstall *installs = NULL;
    size_t install_count = 0;
    TrEstimate *estimates = NULL;
    size_t est_count = 0;
    int status = borrow(env, catalog, 16 << 20, &cat);
    if (!status) status = parse_installs(env, instContents, instDirs, instGens, instHealths,
                                         &installs, &install_count);
    if (!status && budgetMode != 0)
        status = parse_estimates(env, estContents, estNums, &estimates, &est_count);
    TrEngine *engine = NULL;
    if (!status) {
        TrEngineConfig cfg = {0};
        cfg.storage = (uint32_t)storage;
        cfg.budget_enabled = (uint32_t)budgetMode;
        cfg.limit = (uint64_t)limit;
        cfg.estimates = estimates;
        cfg.count = est_count;
        status = tr_engine_create(cfg, cat, installs, install_count, &engine);
    }
    free_estimates(estimates, est_count);
    free_installs(installs, install_count);
    release(env, catalog, cat);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
    return HANDLE(engine);
}

JNIEXPORT void JNICALL API(engineUpdateInventory)(JNIEnv *env, jobject self, jlong engine,
                                                   jbyteArray catalog,
                                                   jobjectArray instContents, jobjectArray instDirs,
                                                   jlongArray instGens, jintArray instHealths) {
    (void)self;
    TrBytes cat = {0};
    TrInstall *installs = NULL;
    size_t install_count = 0;
    int status = borrow(env, catalog, 16 << 20, &cat);
    if (!status) status = parse_installs(env, instContents, instDirs, instGens, instHealths,
                                         &installs, &install_count);
    if (!status) status = tr_engine_update_inventory(PTR(TrEngine, engine), cat,
                                                     installs, install_count);
    free_installs(installs, install_count);
    release(env, catalog, cat);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

JNIEXPORT void JNICALL API(engineUpdateCosts)(JNIEnv *env, jobject self, jlong engine,
                                               jobjectArray estContents, jlongArray estNums) {
    (void)self;
    TrEstimate *estimates = NULL;
    size_t est_count = 0;
    int status = parse_estimates(env, estContents, estNums, &estimates, &est_count);
    if (!status) status = tr_engine_update_costs(PTR(TrEngine, engine), estimates, est_count);
    free_estimates(estimates, est_count);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

JNIEXPORT void JNICALL API(engineSetMemoryLimit)(JNIEnv *env, jobject self, jlong engine, jlong limit) {
    (void)self;
    if (limit < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return;
    }
    int status = tr_engine_set_memory_limit(PTR(TrEngine, engine), (uint64_t)limit);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

JNIEXPORT void JNICALL API(engineSetIdleCache)(JNIEnv *env, jobject self, jlong engine,
                                                jboolean enabled, jlong bytes) {
    (void)self;
    if (bytes < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return;
    }
    int status = tr_engine_set_idle_cache(PTR(TrEngine, engine), enabled ? 1u : 0u, (uint64_t)bytes);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

JNIEXPORT void JNICALL API(engineSetMaxTasks)(JNIEnv *env, jobject self, jlong engine,
                                               jboolean enabled, jint limit) {
    (void)self;
    if (limit < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return;
    }
    int status = tr_engine_set_max_tasks(PTR(TrEngine, engine), enabled ? 1u : 0u, (size_t)limit);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

static int parse_lock(JNIEnv *env, jobjectArray lock, TrModelKey *out) {
    *out = (TrModelKey){0};
    if (!lock) return TR_OK;
    if ((*env)->GetArrayLength(env, lock) != 4) return TR_INVALID;
    TrBytes *fields[4] = {&out->source, &out->target, &out->version, &out->content};
    const size_t caps[4] = {255, 255, 255, 32};
    int status = TR_OK;
    for (int i = 0; i < 4 && !status; ++i) {
        jbyteArray item = (*env)->GetObjectArrayElement(env, lock, i);
        status = copy_byte_array_owned(env, item, caps[i], fields[i]);
        if (item) (*env)->DeleteLocalRef(env, item);
        if (!status && i == 3 && fields[i]->len != 32) status = TR_INVALID;
    }
    if (status) {
        for (int i = 0; i < 4; ++i) free((void *)fields[i]->data);
        *out = (TrModelKey){0};
    }
    return status;
}

static void free_lock(TrModelKey *key) {
    free((void *)key->source.data);
    free((void *)key->target.data);
    free((void *)key->version.data);
    free((void *)key->content.data);
}

JNIEXPORT jlong JNICALL API(engineResolve)(JNIEnv *env, jobject self, jlong engine,
                                            jbyteArray source, jbyteArray target,
                                            jint tier, jint policy, jboolean allowPivot,
                                            jint mode, jint format,
                                            jobjectArray lock1, jobjectArray lock2) {
    (void)self;
    if (tier < 0 || policy < 0 || mode < 0 || format < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return 0;
    }
    TrBytes src = {0}, tgt = {0};
    TrModelKey k1 = {0}, k2 = {0};
    int status = borrow(env, source, 255, &src);
    if (!status) status = borrow(env, target, 255, &tgt);
    if (!status) status = parse_lock(env, lock1, &k1);
    if (!status) status = parse_lock(env, lock2, &k2);
    TrPlan *plan = NULL;
    TrFault fault = {0};
    if (!status) {
        TrOptions opt = {0};
        opt.source = src;
        opt.target = tgt;
        opt.tier = (uint32_t)tier;
        opt.strict = (uint32_t)policy;
        opt.disable_pivot = allowPivot ? 0u : 1u;
        opt.mode = (uint32_t)mode;
        opt.format = (uint32_t)format;
        opt.first = k1;
        opt.second = k2;
        status = tr_engine_resolve_v2(PTR(TrEngine, engine), &opt, &plan, &fault);
    }
    free_lock(&k2);
    free_lock(&k1);
    release(env, target, tgt);
    release(env, source, src);
    if (status == TR_OK) return HANDLE(plan);
    if (plan) {
        TrPlanView view = {0};
        if (tr_plan_view(plan, &view) == TR_OK) {
            fail_engine(env, status, &fault, view.missing, view.missing_count,
                        view.repair, view.repair_count);
        } else {
            fail_engine(env, status, &fault, NULL, 0, NULL, 0);
        }
        tr_plan_free(plan);
    } else {
        fail_engine(env, status, &fault, NULL, 0, NULL, 0);
    }
    return 0;
}

static jobjectArray pack_leg_bytes(JNIEnv *env, const TrLeg *legs, size_t count) {
    jclass byte_arr = (*env)->FindClass(env, "[B");
    if (!byte_arr) return NULL;
    jobjectArray out = (*env)->NewObjectArray(env, (jsize)(count * 4), byte_arr, NULL);
    (*env)->DeleteLocalRef(env, byte_arr);
    if (!out) return NULL;
    for (size_t i = 0; i < count; ++i) {
        TrBytes fields[4] = {legs[i].key.source, legs[i].key.target,
                             legs[i].key.version, legs[i].key.content};
        for (int f = 0; f < 4; ++f) {
            jbyteArray b = copy_raw(env, fields[f].data, fields[f].len);
            if (!b) {
                (*env)->DeleteLocalRef(env, out);
                return NULL;
            }
            (*env)->SetObjectArrayElement(env, out, (jsize)(i * 4 + (size_t)f), b);
            (*env)->DeleteLocalRef(env, b);
            if ((*env)->ExceptionCheck(env)) {
                (*env)->DeleteLocalRef(env, out);
                return NULL;
            }
        }
    }
    return out;
}

// Returns [IntArray(route, mode, format, legCount), IntArray(4*legCount), LongArray(legCount),
//          Array<ByteArray>(4*legCount), Array<ByteArray>(repair)].
JNIEXPORT jobjectArray JNICALL API(planView)(JNIEnv *env, jobject self, jlong plan) {
    (void)self;
    TrPlanView view = {0};
    int status = tr_plan_view(PTR(TrPlan, plan), &view);
    if (status) {
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    size_t legs_n = view.route <= 2 ? (size_t)view.route : 0;
    TrLeg legs[2] = {view.first, view.second};
    jclass obj_cls = (*env)->FindClass(env, "java/lang/Object");
    if (!obj_cls) return NULL;
    jobjectArray out = (*env)->NewObjectArray(env, 5, obj_cls, NULL);
    (*env)->DeleteLocalRef(env, obj_cls);
    if (!out) return NULL;

    jint meta[4] = {(jint)view.route, (jint)view.mode, (jint)view.format, (jint)legs_n};
    jintArray meta_arr = (*env)->NewIntArray(env, 4);
    jintArray leg_ints = (*env)->NewIntArray(env, (jsize)(legs_n * 4));
    jlongArray leg_gens = (*env)->NewLongArray(env, (jsize)legs_n);
    if (!meta_arr || !leg_ints || !leg_gens) {
        if (meta_arr) (*env)->DeleteLocalRef(env, meta_arr);
        if (leg_ints) (*env)->DeleteLocalRef(env, leg_ints);
        if (leg_gens) (*env)->DeleteLocalRef(env, leg_gens);
        (*env)->DeleteLocalRef(env, out);
        return NULL;
    }
    (*env)->SetIntArrayRegion(env, meta_arr, 0, 4, meta);
    for (size_t i = 0; i < legs_n; ++i) {
        jint row[4] = {(jint)legs[i].tier, (jint)legs[i].architecture,
                       (jint)legs[i].channel, (jint)legs[i].adjustments};
        (*env)->SetIntArrayRegion(env, leg_ints, (jsize)(i * 4), 4, row);
        jlong gen = (jlong)legs[i].generation;
        (*env)->SetLongArrayRegion(env, leg_gens, (jsize)i, 1, &gen);
    }
    jobjectArray leg_bytes = pack_leg_bytes(env, legs, legs_n);
    jobjectArray repairs = copy_keys(env, view.repair, view.repair_count);
    if (leg_bytes && repairs) {
        (*env)->SetObjectArrayElement(env, out, 0, meta_arr);
        (*env)->SetObjectArrayElement(env, out, 1, leg_ints);
        (*env)->SetObjectArrayElement(env, out, 2, leg_gens);
        (*env)->SetObjectArrayElement(env, out, 3, leg_bytes);
        (*env)->SetObjectArrayElement(env, out, 4, repairs);
    }
    (*env)->DeleteLocalRef(env, meta_arr);
    (*env)->DeleteLocalRef(env, leg_ints);
    (*env)->DeleteLocalRef(env, leg_gens);
    if (leg_bytes) (*env)->DeleteLocalRef(env, leg_bytes);
    if (repairs) (*env)->DeleteLocalRef(env, repairs);
    if (!leg_bytes || !repairs || (*env)->ExceptionCheck(env)) {
        (*env)->DeleteLocalRef(env, out);
        return NULL;
    }
    return out;
}

JNIEXPORT void JNICALL API(planFree)(JNIEnv *env, jobject self, jlong plan) {
    (void)env; (void)self;
    tr_plan_free(PTR(TrPlan, plan));
}

JNIEXPORT jintArray JNICALL API(enginePreload)(JNIEnv *env, jobject self, jlong engine,
                                                jlong plan, jlong cancel) {
    (void)self;
    uint32_t states[2] = {0, 0};
    TrFault fault = {0};
    int status = tr_engine_preload(PTR(TrEngine, engine), PTR(TrPlan, plan),
                                   PTR(TrCancel, cancel), states, &fault);
    if (status) {
        fail_engine(env, status, &fault, NULL, 0, NULL, 0);
        return NULL;
    }
    jintArray out = (*env)->NewIntArray(env, 2);
    if (!out) return NULL;
    jint vals[2] = {(jint)states[0], (jint)states[1]};
    (*env)->SetIntArrayRegion(env, out, 0, 2, vals);
    return out;
}

// Returns [IntArray(2*n: status, rewrapped), Array<ByteArray>(3*n: text, firstStops, secondStops),
//          Array<IntArray>(n: skipped), Array<EngineError?>(n)].
JNIEXPORT jobjectArray JNICALL API(engineTranslateBatch)(JNIEnv *env, jobject self, jlong engine,
                                                          jlong plan, jlong cancel,
                                                          jobjectArray texts, jintArray declaredLens,
                                                          jboolean detailed) {
    (void)self;
    jsize count = texts ? (*env)->GetArrayLength(env, texts) : -1;
    if (count < 0 || !declaredLens || (*env)->GetArrayLength(env, declaredLens) != count) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    if (count > 4096) {
        TrFault fault = {0};
        fault.code = TR_RESOURCE_LIMIT;
        fault.stage = TR_TOKENIZE;
        fault.input = SIZE_MAX;
        fault.segment = SIZE_MAX;
        fail_engine(env, TR_RESOURCE_LIMIT, &fault, NULL, 0, NULL, 0);
        return NULL;
    }
    TrBytes *inputs = count ? calloc((size_t)count, sizeof(*inputs)) : NULL;
    jint *lens = count ? malloc((size_t)count * sizeof(*lens)) : NULL;
    if (count && (!inputs || !lens)) {
        free(inputs);
        free(lens);
        fail_engine(env, TR_RESOURCE_LIMIT, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    if (count) (*env)->GetIntArrayRegion(env, declaredLens, 0, count, lens);
    int status = (*env)->ExceptionCheck(env) ? TR_INVALID : TR_OK;
    for (jsize i = 0; i < count && !status; ++i) {
        if (lens[i] < 0) {
            status = TR_INVALID;
            break;
        }
        if ((size_t)lens[i] > (1u << 20)) {
            inputs[i] = (TrBytes){NULL, (size_t)lens[i]};
            continue;
        }
        jbyteArray item = (*env)->GetObjectArrayElement(env, texts, i);
        status = copy_byte_array_owned(env, item, 1u << 20, &inputs[i]);
        if (item) (*env)->DeleteLocalRef(env, item);
    }
    free(lens);
    TrResult *result = NULL;
    TrFault fault = {0};
    if (!status) {
        status = detailed
            ? tr_engine_translate_batch_detailed(PTR(TrEngine, engine), PTR(TrPlan, plan),
                                                 inputs, (size_t)count, PTR(TrCancel, cancel),
                                                 &result, &fault)
            : tr_engine_translate_batch(PTR(TrEngine, engine), PTR(TrPlan, plan),
                                        inputs, (size_t)count, PTR(TrCancel, cancel),
                                        &result, &fault);
    }
    for (jsize i = 0; i < count; ++i) free((void *)inputs[i].data);
    free(inputs);
    if (status) {
        fail_engine(env, status, &fault, NULL, 0, NULL, 0);
        return NULL;
    }
    TrRows rows = {0};
    status = tr_result_rows(result, &rows);
    if (status || rows.count != (size_t)count) {
        tr_result_free(result);
        fail_engine(env, status ? status : TR_PANIC, NULL, NULL, 0, NULL, 0);
        return NULL;
    }

    jclass obj_cls = (*env)->FindClass(env, "java/lang/Object");
    jclass byte_cls = (*env)->FindClass(env, "[B");
    jclass int_arr_cls = (*env)->FindClass(env, "[I");
    jclass err_cls = (*env)->FindClass(env, "org/translationsrust/EngineError");
    jobjectArray out = (obj_cls && byte_cls && int_arr_cls && err_cls)
        ? (*env)->NewObjectArray(env, 4, obj_cls, NULL) : NULL;
    jintArray meta = out ? (*env)->NewIntArray(env, count * 2) : NULL;
    jobjectArray blobs = out ? (*env)->NewObjectArray(env, count * 3, byte_cls, NULL) : NULL;
    jobjectArray skips = out ? (*env)->NewObjectArray(env, count, int_arr_cls, NULL) : NULL;
    jobjectArray errs = out ? (*env)->NewObjectArray(env, count, err_cls, NULL) : NULL;
    if (obj_cls) (*env)->DeleteLocalRef(env, obj_cls);
    if (byte_cls) (*env)->DeleteLocalRef(env, byte_cls);
    if (int_arr_cls) (*env)->DeleteLocalRef(env, int_arr_cls);
    if (err_cls) (*env)->DeleteLocalRef(env, err_cls);

    int ok = out && meta && blobs && skips && errs;
    for (jsize i = 0; i < count && ok; ++i) {
        const TrRow *r = &rows.rows[i];
        jint pair[2] = {(jint)r->status, (jint)(r->rewrapped > INT_MAX ? INT_MAX : r->rewrapped)};
        (*env)->SetIntArrayRegion(env, meta, i * 2, 2, pair);

        jbyteArray text = copy_raw(env, r->text.data, r->text.len);
        jbyteArray s1 = copy_raw(env, r->first_stops.data, r->first_stops.len);
        jbyteArray s2 = copy_raw(env, r->second_stops.data, r->second_stops.len);
        jintArray sk = (*env)->NewIntArray(env, (jsize)r->skipped_count);
        if (sk && r->skipped_count) {
            jint *tmp = malloc(r->skipped_count * sizeof(*tmp));
            if (!tmp) {
                ok = 0;
            } else {
                for (size_t k = 0; k < r->skipped_count; ++k)
                    tmp[k] = r->skipped[k] > INT_MAX ? INT_MAX : (jint)r->skipped[k];
                (*env)->SetIntArrayRegion(env, sk, 0, (jsize)r->skipped_count, tmp);
                free(tmp);
            }
        }
        jobject err = NULL;
        if (ok && r->fault.code != TR_OK) {
            err = make_engine_error(env, r->fault.code, &r->fault, NULL, 0, NULL, 0);
            if (!err) ok = 0;
        }
        if (ok && text && s1 && s2 && sk) {
            (*env)->SetObjectArrayElement(env, blobs, i * 3 + 0, text);
            (*env)->SetObjectArrayElement(env, blobs, i * 3 + 1, s1);
            (*env)->SetObjectArrayElement(env, blobs, i * 3 + 2, s2);
            (*env)->SetObjectArrayElement(env, skips, i, sk);
            if (err) (*env)->SetObjectArrayElement(env, errs, i, err);
        } else {
            ok = 0;
        }
        if (err) (*env)->DeleteLocalRef(env, err);
        if (sk) (*env)->DeleteLocalRef(env, sk);
        if (s2) (*env)->DeleteLocalRef(env, s2);
        if (s1) (*env)->DeleteLocalRef(env, s1);
        if (text) (*env)->DeleteLocalRef(env, text);
        if ((*env)->ExceptionCheck(env)) ok = 0;
    }
    tr_result_free(result);
    if (ok) {
        (*env)->SetObjectArrayElement(env, out, 0, meta);
        (*env)->SetObjectArrayElement(env, out, 1, blobs);
        (*env)->SetObjectArrayElement(env, out, 2, skips);
        (*env)->SetObjectArrayElement(env, out, 3, errs);
    }
    if (meta) (*env)->DeleteLocalRef(env, meta);
    if (blobs) (*env)->DeleteLocalRef(env, blobs);
    if (skips) (*env)->DeleteLocalRef(env, skips);
    if (errs) (*env)->DeleteLocalRef(env, errs);
    if (!ok || (*env)->ExceptionCheck(env)) {
        if (out) (*env)->DeleteLocalRef(env, out);
        return NULL;
    }
    return out;
}

JNIEXPORT jint JNICALL API(engineUnload)(JNIEnv *env, jobject self, jlong engine, jbyteArray content) {
    (void)self;
    TrBytes key = {0};
    uint32_t state = 0;
    int status = borrow(env, content, 32, &key);
    if (!status) status = tr_engine_unload(PTR(TrEngine, engine), key, &state);
    release(env, content, key);
    if (status) {
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return 0;
    }
    return (jint)state;
}

JNIEXPORT jlongArray JNICALL API(engineTrimMemory)(JNIEnv *env, jobject self, jlong engine, jlong target) {
    (void)self;
    if (target < 0) {
        fail_engine(env, TR_INVALID, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    uint64_t released = 0, deferred = 0;
    int status = tr_engine_trim_memory(PTR(TrEngine, engine), (uint64_t)target, &released, &deferred);
    if (status) {
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    jlongArray out = (*env)->NewLongArray(env, 2);
    if (!out) return NULL;
    jlong vals[2] = {(jlong)released, (jlong)deferred};
    (*env)->SetLongArrayRegion(env, out, 0, 2, vals);
    return out;
}

JNIEXPORT void JNICALL API(engineInvalidate)(JNIEnv *env, jobject self, jlong engine,
                                              jobjectArray keyOrNull, jbyteArray content) {
    (void)self;
    TrModelKey key = {0};
    int status = TR_OK;
    if (keyOrNull) {
        status = parse_lock(env, keyOrNull, &key);
    } else {
        status = copy_byte_array_owned(env, content, 32, &key.content);
        if (!status && key.content.len != 32) status = TR_INVALID;
    }
    if (!status) status = tr_engine_invalidate(PTR(TrEngine, engine), key);
    free_lock(&key);
    if (status) fail_engine(env, status, NULL, NULL, 0, NULL, 0);
}

JNIEXPORT jlongArray JNICALL API(engineMemoryStats)(JNIEnv *env, jobject self, jlong engine) {
    (void)self;
    TrMemoryStats s = {0};
    int status = tr_engine_memory_stats(PTR(TrEngine, engine), &s);
    if (status) {
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    jlongArray out = (*env)->NewLongArray(env, 13);
    if (!out) return NULL;
    jlong vals[13] = {
        (jlong)s.resident, (jlong)s.in_flight, (jlong)s.loading, (jlong)s.loads,
        (jlong)s.hits, (jlong)s.generation, (jlong)s.model_estimate, (jlong)s.mapped_bytes,
        (jlong)s.mapped_allowance, (jlong)s.idle_sessions, (jlong)s.requests,
        (jlong)s.reserved, (jlong)s.results
    };
    (*env)->SetLongArrayRegion(env, out, 0, 13, vals);
    return out;
}

// Returns [IntArray(6*m), LongArray(m), Array<ByteArray>(4*m),
//          IntArray(3*l), Array<ByteArray>(2*l)].
JNIEXPORT jobjectArray JNICALL API(engineList)(JNIEnv *env, jobject self, jlong engine) {
    (void)self;
    TrCatalogList *list = NULL;
    int status = tr_engine_list(PTR(TrEngine, engine), &list);
    if (status) {
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return NULL;
    }
    TrCatalogView v = {0};
    status = tr_catalog_view(list, &v);
    if (status) {
        tr_catalog_list_free(list);
        fail_engine(env, status, NULL, NULL, 0, NULL, 0);
        return NULL;
    }

    size_t mc = v.model_count, lc = v.language_count;
    jclass obj_cls = (*env)->FindClass(env, "java/lang/Object");
    jclass byte_cls = (*env)->FindClass(env, "[B");
    jobjectArray out = (obj_cls && byte_cls) ? (*env)->NewObjectArray(env, 5, obj_cls, NULL) : NULL;
    jintArray m_ints = out ? (*env)->NewIntArray(env, (jsize)(mc * 6)) : NULL;
    jlongArray m_gens = out ? (*env)->NewLongArray(env, (jsize)mc) : NULL;
    jobjectArray m_bytes = out ? (*env)->NewObjectArray(env, (jsize)(mc * 4), byte_cls, NULL) : NULL;
    jintArray l_ints = out ? (*env)->NewIntArray(env, (jsize)(lc * 3)) : NULL;
    jobjectArray l_bytes = out ? (*env)->NewObjectArray(env, (jsize)(lc * 2), byte_cls, NULL) : NULL;
    if (obj_cls) (*env)->DeleteLocalRef(env, obj_cls);
    if (byte_cls) (*env)->DeleteLocalRef(env, byte_cls);

    int ok = out && m_ints && m_gens && m_bytes && l_ints && l_bytes;
    for (size_t i = 0; i < mc && ok; ++i) {
        const TrModelView *m = &v.models[i];
        jint row[6] = {
            (jint)m->model.tier, (jint)m->model.architecture, (jint)m->model.channel,
            (jint)m->model.adjustments, (jint)m->health, (jint)m->resident
        };
        (*env)->SetIntArrayRegion(env, m_ints, (jsize)(i * 6), 6, row);
        jlong gen = (jlong)m->model.generation;
        (*env)->SetLongArrayRegion(env, m_gens, (jsize)i, 1, &gen);
        TrBytes fields[4] = {m->model.key.source, m->model.key.target,
                             m->model.key.version, m->model.key.content};
        for (int f = 0; f < 4 && ok; ++f) {
            jbyteArray b = copy_raw(env, fields[f].data, fields[f].len);
            if (!b) {
                ok = 0;
            } else {
                (*env)->SetObjectArrayElement(env, m_bytes, (jsize)(i * 4 + (size_t)f), b);
                (*env)->DeleteLocalRef(env, b);
            }
        }
        if ((*env)->ExceptionCheck(env)) ok = 0;
    }
    for (size_t i = 0; i < lc && ok; ++i) {
        const TrLanguageView *l = &v.languages[i];
        jint row[3] = {(jint)l->route, (jint)l->installed, (jint)l->resident};
        (*env)->SetIntArrayRegion(env, l_ints, (jsize)(i * 3), 3, row);
        jbyteArray src = copy_raw(env, l->source.data, l->source.len);
        jbyteArray tgt = src ? copy_raw(env, l->target.data, l->target.len) : NULL;
        if (src && tgt) {
            (*env)->SetObjectArrayElement(env, l_bytes, (jsize)(i * 2 + 0), src);
            (*env)->SetObjectArrayElement(env, l_bytes, (jsize)(i * 2 + 1), tgt);
        } else {
            ok = 0;
        }
        if (tgt) (*env)->DeleteLocalRef(env, tgt);
        if (src) (*env)->DeleteLocalRef(env, src);
        if ((*env)->ExceptionCheck(env)) ok = 0;
    }
    tr_catalog_list_free(list);
    if (ok) {
        (*env)->SetObjectArrayElement(env, out, 0, m_ints);
        (*env)->SetObjectArrayElement(env, out, 1, m_gens);
        (*env)->SetObjectArrayElement(env, out, 2, m_bytes);
        (*env)->SetObjectArrayElement(env, out, 3, l_ints);
        (*env)->SetObjectArrayElement(env, out, 4, l_bytes);
    }
    if (m_ints) (*env)->DeleteLocalRef(env, m_ints);
    if (m_gens) (*env)->DeleteLocalRef(env, m_gens);
    if (m_bytes) (*env)->DeleteLocalRef(env, m_bytes);
    if (l_ints) (*env)->DeleteLocalRef(env, l_ints);
    if (l_bytes) (*env)->DeleteLocalRef(env, l_bytes);
    if (!ok || (*env)->ExceptionCheck(env)) {
        if (out) (*env)->DeleteLocalRef(env, out);
        return NULL;
    }
    return out;
}

JNIEXPORT void JNICALL API(engineClose)(JNIEnv *env, jobject self, jlong engine) {
    (void)env; (void)self;
    tr_engine_close(PTR(TrEngine, engine));
}

JNIEXPORT void JNICALL API(engineCloseAndWait)(JNIEnv *env, jobject self, jlong engine) {
    (void)env; (void)self;
    tr_engine_close_and_wait(PTR(TrEngine, engine));
}

JNIEXPORT void JNICALL API(engineFree)(JNIEnv *env, jobject self, jlong engine) {
    (void)env; (void)self;
    tr_engine_free(PTR(TrEngine, engine));
}
