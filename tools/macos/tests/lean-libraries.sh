#!/bin/sh
# WINMAC_LEAN_SHADERS (tools/metal/bridge/ir-library.h): a converted library out of its cache file, copied and mapped. Both must give the same function,
# a broken file none, a deleted file must not hurt a library that is mapped, and 1,000 mapped ones must take far less memory. Needs no title.
set -e
HERE=$(cd "$(dirname "$0")/../../.." && pwd); TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/t.m" <<'M'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <mach/mach.h>
#include <stdatomic.h>
typedef unsigned long long u64;
static id<MTLDevice> device;
#include "ir-library.h"
static double foot(void) { task_vm_info_data_t i; mach_msg_type_number_t c = TASK_VM_INFO_COUNT; task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&i, &c); return i.phys_footprint / 1048576.0; }
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "failed: %s (line %d)\n", #x, __LINE__); return 1; } } while (0)
static void entry(NSString *to, NSData *lib, uint32_t magic) {
    NSData *e = [@"double_it" dataUsingEncoding:NSUTF8StringEncoding], *j = [@"{\"tg_size\":[1,1,1]}" dataUsingEncoding:NSUTF8StringEncoding];
    uint32_t h[4] = {magic, (uint32_t)e.length, (uint32_t)j.length, (uint32_t)lib.length};
    NSMutableData *d = [NSMutableData dataWithBytes:h length:16]; [d appendData:e]; [d appendData:j]; [d appendData:lib]; [d writeToFile:to atomically:NO];
}
static int run(id<MTLLibrary> l, NSString *name) {
    NSError *e = nil; id<MTLComputePipelineState> p = [device newComputePipelineStateWithFunction:[l newFunctionWithName:name] error:&e];
    if (!p) return -1;
    id<MTLBuffer> b = [device newBufferWithLength:4 options:0]; *(int *)b.contents = 21;
    id<MTLCommandBuffer> c = [[device newCommandQueue] commandBuffer]; id<MTLComputeCommandEncoder> x = [c computeCommandEncoder];
    [x setComputePipelineState:p]; [x setBuffer:b offset:0 atIndex:0]; [x dispatchThreads:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(1, 1, 1)]; [x endEncoding]; [c commit]; [c waitUntilCompleted];
    return *(int *)b.contents;
}
int main(int n, char **v) { @autoreleasepool {
    device = MTLCreateSystemDefaultDevice(); if (!device) { puts("lean-libraries: no Metal device, skipped"); return 0; }
    const uint32_t M = 0x564D4952u; NSString *dir = @(v[1]), *f = [dir stringByAppendingPathComponent:@"a.ir"], *e = nil, *j = nil;
    NSData *lib = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"t.metallib"]]; CHECK(lib.length);
    entry(f, lib, M);
    id<MTLLibrary> l = ir_load_file(f, M, &e, &j);
    CHECK(l && [e isEqual:@"double_it"] && [j hasPrefix:@"{\"tg_size"]); CHECK(run(l, e) == 42);
    unlink(f.fileSystemRepresentation); CHECK(run(l, e) == 42);   // the file is gone, the library is not
    CHECK(!ir_load_file(f, M, &e, &j));
    entry(f, lib, 1); CHECK(!ir_load_file(f, M, &e, &j));
    [[NSData data] writeToFile:f atomically:NO]; CHECK(!ir_load_file(f, M, &e, &j));
    entry(f, lib, M); truncate(f.fileSystemRepresentation, 40); CHECK(!ir_load_file(f, M, &e, &j));
    // A library of its own each time, by a function's name (Metal keeps one copy of equal ones), about as large as a game's.
    NSMutableArray *keep = [NSMutableArray new]; double before = 0;
    NSData *big = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"big.metallib"]]; CHECK(big.length > 40000);
    NSRange mark = [big rangeOfData:[@"UNIQUE00000000" dataUsingEncoding:NSUTF8StringEncoding] options:0 range:NSMakeRange(0, big.length)]; CHECK(mark.length);
    for (int i = 0; i < 1000; i++) @autoreleasepool {
        NSMutableData *one = [big mutableCopy]; char text[16]; snprintf(text, sizeof text, "%08d", i); [one replaceBytesInRange:NSMakeRange(mark.location + 6, 8) withBytes:text];
        entry([dir stringByAppendingPathComponent:[NSString stringWithFormat:@"%d.ir", i]], one, M);
    }
    before = foot();
    for (int i = 0; i < 1000; i++) @autoreleasepool { id<MTLLibrary> x = ir_load_file([dir stringByAppendingPathComponent:[NSString stringWithFormat:@"%d.ir", i]], M, &e, &j); if (x) [keep addObject:x]; }
    printf("%lu %.0f\n", (unsigned long)keep.count, foot() - before); return keep.count == 1000 ? 0 : 1;
} }
M
printf '#include <metal_stdlib>\nkernel void double_it(device int *b [[buffer(0)]]) { b[0] *= 2; }\n' > "$TMP/t.metal"
xcrun -sdk macosx metal -c "$TMP/t.metal" -o "$TMP/t.air" && xcrun -sdk macosx metallib "$TMP/t.air" -o "$TMP/t.metallib"
{ echo '#include <metal_stdlib>'; echo 'kernel void UNIQUE00000000(device int *b [[buffer(0)]]) { b[0] *= 2; }'
  i=0; while [ $i -lt 60 ]; do echo "kernel void k$i(device float *b [[buffer(0)]], uint t [[thread_position_in_grid]]) { for (uint n = 0; n < t; n++) b[n] = metal::sin(b[n] * $i.5f + n) + metal::fmod(b[t], $i.25f); }"; i=$((i + 1)); done; } > "$TMP/big.metal"
xcrun -sdk macosx metal -c "$TMP/big.metal" -o "$TMP/big.air" && xcrun -sdk macosx metallib "$TMP/big.air" -o "$TMP/big.metallib"
clang -fobjc-arc -Wall -Wno-unused -I "$HERE/tools/metal/bridge" -framework Metal -framework Foundation "$TMP/t.m" -o "$TMP/t"
copied=$(env -u WINMAC_LEAN_SHADERS "$TMP/t" "$TMP"); mapped=$(WINMAC_LEAN_SHADERS=1 "$TMP/t" "$TMP")
case $copied in *skipped*) echo "$copied"; exit 0 ;; esac
[ "${mapped#* }" -lt $(( ${copied#* } / 3 )) ] || { echo "mapped libraries take ${mapped#* } MiB, copied ones ${copied#* }" >&2; exit 1; }
echo "lean-libraries: ok (1,000 libraries: ${copied#* } MiB copied, ${mapped#* } MiB mapped)"
