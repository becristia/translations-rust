// SPDX-License-Identifier: Apache-2.0
// Standalone macOS host. All strings use byte lengths, including embedded NUL.
#include "translations.h"
#include <assert.h>
#include <mach/mach.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define TEXT(s) (TrBytes){(const uint8_t *)(s), sizeof(s)-1}
#define OK(call) assert((call) == TR_OK)

static TrBytes file(const char *path) {
    FILE *stream = fopen(path, "rb");
    assert(stream && !fseek(stream, 0, SEEK_END));
    long n = ftell(stream);
    assert(n > 0);
    rewind(stream);
    uint8_t *data = malloc((size_t)n);
    assert(data && fread(data, 1, (size_t)n, stream) == (size_t)n);
    fclose(stream);
    return (TrBytes){data, (size_t)n};
}

static TrSession *session(TrModel *m) {
    TrSession *s = NULL;
    OK(tr_session_create(m, &s));
    tr_model_free(m);
    return s;
}

static void expect(TrResult *r, size_t i, TrBytes wanted) {
    TrBytes value;
    OK(tr_result_get(r, i, &value));
    assert(value.len == wanted.len && (!value.len || !memcmp(value.data, wanted.data, value.len)));
}

static void hello(TrSession *s) {
    TrResult *r;
    OK(tr_translate(s, TEXT("Hola, mundo."), NULL, &r));
    expect(r, 0, TEXT("Hi, world."));
    tr_result_free(r);
}

static void *signal_cancel(void *arg) {
    usleep(3000);
    tr_cancel(arg);
    return NULL;
}

static void test(TrSession *s) {
    TrResult *r = NULL;
    TrBytes invalid = {NULL, 12};
    assert(tr_translate(s, invalid, NULL, &r) == TR_INVALID && !r);
    assert(tr_translate(NULL, TEXT(""), NULL, &r) == TR_INVALID && !r);
    assert(tr_translate(s, TEXT("\xff"), NULL, &r) == TR_INVALID && !r);
    OK(tr_translate(s, TEXT("__source__ hola __target__"), NULL, &r));
    expect(r, 0, TEXT("snattling it snattling"));
    tr_result_free(r);
    assert(tr_translate(s, TEXT("__source__ __source__"), NULL, &r) == TR_OUTPUT_LIMIT && !r);
    assert(tr_translate(s, TEXT("__source__ __target__ __target__"), NULL, &r) == TR_OUTPUT_LIMIT && !r);
    TrBytes rows[] = {TEXT("Hola, mundo."), TEXT(""), TEXT("Esta es una prueba de traducción.")};
    size_t failed;
    _Alignas(size_t) unsigned char storage[sizeof(size_t)+1];
    assert(tr_translate_batch(s, rows, 3, NULL, &r, (size_t *)(void *)(storage+1)) == TR_INVALID);
    OK(tr_translate_batch(s, rows, 3, NULL, &r, &failed));
    assert(failed == SIZE_MAX && tr_result_count(r) == 3);
    expect(r, 0, TEXT("Hi, world."));
    expect(r, 1, TEXT(""));
    expect(r, 2, TEXT("This is a translation test."));
    assert(tr_result_get(r, 3, &invalid) == TR_INVALID);
    tr_result_free(r);
    rows[1] = TEXT("\xff");
    assert(tr_translate_batch(s, rows, 3, NULL, &r, &failed) == TR_INVALID && failed == 1 && !r);
    OK(tr_translate_batch(s, NULL, 0, NULL, &r, NULL));
    assert(!tr_result_count(r));
    tr_result_free(r);
    TrCancel *flag;
    OK(tr_cancel_create(&flag));
    uint8_t long_input[6000];
    for (size_t i = 0; i < sizeof(long_input); i+=3) memcpy(long_input+i, "la ", 3);
    pthread_t t;
    assert(!pthread_create(&t, NULL, signal_cancel, flag));
    TrBytes request = {long_input, sizeof(long_input)};
    assert(tr_translate(s, request, flag, &r) == TR_CANCELLED && !r);
    assert(!pthread_join(t, NULL));
    hello(s);
    tr_cancel_free(flag);
    TrBytes weights = file("references/models/es-en/model.esen.intgemm.alphas.bin");
    TrBytes lex = file("references/models/es-en/lex.50.50.esen.s2t.bin");
    TrBytes vocab = file("references/models/es-en/vocab.esen.spm");
    TrModel *m;
    OK(tr_model_load_from_memory(weights, lex, vocab, TEXT(""), &m));
    free((void *)weights.data);
    free((void *)lex.data);
    free((void *)vocab.data);
    TrSession *other = session(m);
    hello(other);
    tr_session_free(other);
    puts("C ABI memory/path/batch/UTF-8/errors/cancellation/reuse OK");
}

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec * 1e-9;
}
static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}
static void soak(TrSession *s, int windows) {
    static double times[200000];
    for (int i=0; i<windows; ++i) {
        double start=now(), last=start;
        size_t n=0;
        while (last-start<30.) {
            hello(s);
            double end=now();
            assert(n < sizeof(times)/sizeof(times[0]));
            times[n++]=(end-last)*1000.;
            last=end;
        }
        qsort(times,n,sizeof(double),compare);
        task_vm_info_data_t vm;
        mach_msg_type_number_t count=TASK_VM_INFO_COUNT;
        assert(task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&vm, &count)==KERN_SUCCESS);
        printf("%d,%zu,%.2f,%.4f,%.4f,%.3f\n",i+1,n,4*n/(last-start),times[n/2],times[n*95/100],vm.phys_footprint/1048576.);
        fflush(stdout);
    }
}
int main(int argc, char **argv) {
    assert(tr_abi_version() == 1 && !strcmp(tr_error_message(TR_CANCELLED), "cancelled"));
    TrModel *m;
    OK(tr_model_load(TEXT("references/models/es-en"), &m));
    TrSession *s = session(m);
    hello(s);
    if (argc == 2) {
        puts("window,requests,tokens_s,p50_ms,p95_ms,footprint_mib");
        soak(s,atoi(argv[1]));
    } else test(s);
    tr_session_free(s);
    return 0;
}
