#ifndef TRANSLATIONS_H
#define TRANSLATIONS_H

#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct TrModel TrModel;
typedef struct TrSession TrSession;
typedef struct TrCancel TrCancel;
typedef struct TrResult TrResult;
typedef struct { const uint8_t *data; size_t len; } TrBytes;
enum {
    TR_OK=0, TR_INVALID=1, TR_IO=2, TR_MISSING=3, TR_AMBIGUOUS=4,
    TR_CORRUPT=5, TR_UNSUPPORTED=6, TR_RESOURCE_LIMIT=7, TR_OUTPUT_LIMIT=8,
    TR_CANCELLED=9, TR_BUSY=10, TR_PANIC=11
};

/* All borrowed buffers must remain valid for the call. NULL data is only
 * allowed for length zero. Output addresses must be aligned, writable,
 * and must not overlap any input, handle or other output.
 * Free each owned handle once. Do not free handles while a call uses them.
 * Sessions retain models independently. Use one session per concurrent worker. */
uint32_t tr_abi_version(void);
const char *tr_error_message(int32_t status);
int32_t tr_model_load(TrBytes path, TrModel **out);
/* Pass an empty target for a shared vocabulary. Model bytes are copied. */
int32_t tr_model_load_from_memory(TrBytes weights, TrBytes shortlist, TrBytes source, TrBytes target, TrModel **out);
void tr_model_free(TrModel *model);
int32_t tr_session_create(const TrModel *model, TrSession **out);
void tr_session_free(TrSession *session);
/* Use a fresh cancellation flag for each request. NULL disables cancellation.
 * Signal on another thread. Free only after the request and signal have returned. */
int32_t tr_cancel_create(TrCancel **out);
void tr_cancel(const TrCancel *cancel);
void tr_cancel_free(TrCancel *cancel);
int32_t tr_translate(TrSession *session, TrBytes input, const TrCancel *cancel, TrResult **out);
int32_t tr_translate_batch(TrSession *session, const TrBytes *inputs, size_t count, const TrCancel *cancel, TrResult **out, size_t *failed_index);
/* Views are borrowed until tr_result_free. Index errors return TR_INVALID.
 * Strings are standard UTF-8, can include NUL, and are not NUL-terminated.
 * failed_index may be NULL, or receives SIZE_MAX for errors outside a row. */
size_t tr_result_count(const TrResult *result);
int32_t tr_result_get(const TrResult *result, size_t index, TrBytes *out);
void tr_result_free(TrResult *result);

#ifdef __cplusplus
}
#endif
#endif
