// Test-only entry point to check byte round trips independently of model normalization.
#include "../bridge.c"

JNIEXPORT jbyteArray JNICALL Java_Probe_roundTrip(JNIEnv *env, jobject self, jbyteArray bytes) {
    (void)self;
    TrBytes view = {0};
    int status = borrow(env, bytes, 1 << 20, &view);
    if (status) {
        fail(env, status, SIZE_MAX);
        return NULL;
    }
    jbyteArray out = copy_bytes(env, view, SIZE_MAX);
    release(env, bytes, view);
    return out;
}
