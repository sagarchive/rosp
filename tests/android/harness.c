/* Loads the ARM64 library that ships in the APK and drives it with a minimal
   JNI environment. Run under qemu-aarch64 by test.sh. */
#include <dlfcn.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { int len; int width; unsigned char data[]; } Array;

static Array *new_array(int len, int width) {
    Array *a = calloc(1, sizeof *a + (size_t)len * width);
    a->len = len; a->width = width;
    return a;
}
static int length(void *env, Array *a) { return a->len; }
static Array *new_bytes(void *env, int n) { return new_array(n, 1); }
static void get(void *env, Array *a, int at, int n, void *out) { memcpy(out, a->data + at * a->width, n * a->width); }
static void set(void *env, Array *a, int at, int n, void *in) { memcpy(a->data + at * a->width, in, n * a->width); }

static Array *load(const char *dir, const char *name) {
    char path[512];
    snprintf(path, sizeof path, "%s/%s.apk", dir, name);
    FILE *f = fopen(path, "rb");
    if (!f) { perror(path); exit(1); }
    fseek(f, 0, SEEK_END);
    Array *a = new_array(ftell(f), 1);
    rewind(f);
    if (fread(a->data, 1, a->len, f) != (size_t)a->len) exit(1);
    return a;
}

#define CHECK(x) do { if (!(x)) { printf("FAILED: %s\n", #x); exit(1); } printf("ok: %s\n", #x); } while (0)
#define FN(ret, name, ...) ret (*name)(void *, void *, ##__VA_ARGS__) = dlsym(so, "Java_org_rosp_app_Native_" #name)

static char **args;

static void *run(void *unused) {
    static void *table[233];
    table[171] = length; table[176] = new_bytes; table[200] = get; table[208] = set; table[211] = set;
    void *functions = table, *env = &functions;
    void *so = dlopen(args[1], RTLD_NOW);
    if (!so) { puts(dlerror()); exit(1); }
    FN(void, start, int, int, float); FN(void, bundle, Array *, Array *);
    FN(uint8_t, tap, int, int); FN(uint8_t, frame, int64_t, Array *);
    FN(uint8_t, close); FN(Array *, log);
    Array *label = new_array(5, 1), *pixels = new_array(1080 * 2340, 4);
    memcpy(label->data, "hello", 5);
    start(env, 0, 1080, 2340, 2.625f);
    bundle(env, 0, label, load(args[2], "hello"));
    CHECK(frame(env, 0, 0, pixels));
    CHECK(!frame(env, 0, 0, pixels));
    CHECK(!tap(env, 0, 135, 300));
    CHECK(frame(env, 0, 0, pixels));
    Array *text = log(env, 0);
    CHECK(memmem(text->data, text->len, "I/Hello: onCreate org.rosp.hello", 32));
    int accent = 0;
    for (int i = 0; i < pixels->len; i++) accent += ((uint32_t *)pixels->data)[i] == 0xFF1B7F5C;
    CHECK(accent > 1000);
    CHECK(close(env, 0));
    CHECK(tap(env, 0, 405, 300));
    return 0;
}

int main(int argc, char **argv) {
    args = argv;
    pthread_attr_t attr;
    pthread_t thread;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, 64 << 20);
    pthread_create(&thread, &attr, run, 0);
    pthread_join(thread, 0);
    puts("the ARM64 library works");
}
