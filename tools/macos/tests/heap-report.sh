#!/bin/sh
# Run the bridge's memory report from two threads without a Metal device.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/winmac-heap-report.XXXXXX")"
trap 'rm -f "$tmp/check.m" "$tmp/check" "$tmp/report"; rmdir "$tmp"' EXIT

{
    cat <<'OBJC'
#import <Metal/Metal.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
typedef unsigned long long u64;
static id<MTLDevice> device;
static id<MTLResidencySet> residency;
static os_unfair_lock residency_lock = OS_UNFAIR_LOCK_INIT;
OBJC
    sed -n '/^static _Atomic long long mem_wrap,/,/^}/p; /^static _Atomic long long placed_heaps,/,/^}/p' "$root/tools/macos/metal-bridge.sh"
    cat <<'OBJC'
@interface TestHeap : NSObject
@property NSUInteger size, usedSize;
@end
@implementation TestHeap
@end

static void *report(void *unused)
{
    @autoreleasepool {
        for (int i = 0; i < 32; i++) say_memory("test");
    }
    return NULL;
}

int main(void)
{
    @autoreleasepool {
        TestHeap *tex = [TestHeap new], *buf = [TestHeap new];
        tex.size = 1UL << 30;
        tex.usedSize = tex.size / 4;
        buf.size = 2UL << 30;
        buf.usedSize = buf.size / 2;
        tex_heaps = [NSMutableArray arrayWithObject:(id)tex];
        buf_heaps = [NSMutableArray arrayWithObject:(id)buf];
        pthread_t worker;
        if (pthread_create(&worker, NULL, report, NULL)) return 1;
        report(NULL);
        if (pthread_join(worker, NULL)) return 1;
    }
}
OBJC
} > "$tmp/check.m"
clang -fobjc-arc -fsanitize=thread -framework Foundation "$tmp/check.m" -o "$tmp/check"
TSAN_OPTIONS=halt_on_error=1:abort_on_error=0 "$tmp/check" 2>"$tmp/report" || { cat "$tmp/report" >&2; exit 1; }
test "$(grep -Fc 'tex heaps 1 (1.00 GiB, 0.25 used), rt heaps 0 (0.00 GiB, 0.00 used), buf heaps 1 (2.00 GiB, 1.00 used)' "$tmp/report")" = 64
