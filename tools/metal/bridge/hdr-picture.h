// The title's HDR10 picture fitted to the screen it is on (WINMAC_HDR=1 and the options of hdr-options.h, all off unless
// set). One pass, the present's own: with nothing asked the pipelines and shaders of layer-hud.h are used, as before.
// Metal 4 presenter only (mtl4-fx.h). Included once, by mtl4-fx.h.
#pragma once
#include "hdr-options.h"

// The brightest the window's screen shows now over SDR white (`maximumExtendedDynamicRangeColorComponentValue`). It moves
// while the title runs: with the screen's brightness, the room's light, the battery, and from 1.0 upward in the first
// moments after an HDR layer appears. AppKit is asked on the main thread, at most four times a second and never waited for.
static float hdr_live_headroom(void)
{
    static _Atomic float said;
    static _Atomic int asking;
    static u64 asked, last;
    static float eased;
    u64 now = now_ns();
    if ((!asked || now - asked > 250000000ull) && !atomic_exchange(&asking, 1)) {
        asked = now;
        dispatch_async(dispatch_get_main_queue(), ^{
            NSView *view = (__bridge NSView *)metal_view;
            NSScreen *screen = [view isKindOfClass:[NSView class]] ? view.window.screen : nil;
            if (!screen) screen = NSScreen.mainScreen;
            if (screen) atomic_store(&said, (float)screen.maximumExtendedDynamicRangeColorComponentValue);
            atomic_store(&asking, 0);
        });
    }
    eased = hdr_ease(eased, atomic_load(&said), last ? (now - last) * 1e-9 : 0);
    last = now;
    return eased;
}

// After OUT_COLOUR_SOURCE with HDR_OUT 0, whose hdr_pow and hdr_pq it uses. `y`: BT.2020 light, 1.0 at 10000 nits. Every step
// takes one factor for the three channels, or keeps their hue in another way, so no colour turns into another.
static NSString *const HDR_PICTURE_MATHS = @
    "struct HdrPicture {\n"
    "    float cap;\n"
    "    float tone, peak;\n"
    "    float gain, black, saturation;\n"
    "    float split;\n"
    "    float hud;\n"
    "    float shadows;\n"
    "    float cap_pq;\n"
    "    float tone_whole, tone_top, tone_knee;\n"
    "    float black_pq;\n"
    "};\n"
    "#if defined(HDR_PICTURE_LUT) && HDR_PICTURE_LUT\n"
    // 513-knot u^(1/4) EOTF/OETF tables avoid 12..18 per-pixel pow() calls while preserving monotonicity and <0.2 LSB
    // accuracy across [0, 1]. Analytic fallbacks cover the first EOTF bin (0, 1/512) (for bilinear near-black + shadow
    // lift) and out-of-range intermediates > 1.0 (e.g. high gain before tone mapping).
    "static float hdr_uncode_exact(float e) {\n"
    "    float p = pow(max(e, 0.0f), 1.0f / 78.84375f);\n"
    "    float num = max(p - 0.8359375f, 0.0f);\n"
    "    return num > 0.0f ? pow(num / max(18.8515625f - 18.6875f * p, 1e-7f), 1.0f / 0.1593017578125f) : 0.0f;\n"
    "}\n"
    "static float3 hdr_light(float3 c) {\n"
    "    c = saturate(c);\n"
    "    float3 pos = c * 512.0f;\n"
    "    uint3 i0 = min(uint3(pos), uint3(511u));\n"
    "    float3 f = pos - float3(i0);\n"
    "    float3 v0 = float3(hdr_eotf_q4[i0.r], hdr_eotf_q4[i0.g], hdr_eotf_q4[i0.b]);\n"
    "    float3 v1 = float3(hdr_eotf_q4[i0.r + 1u], hdr_eotf_q4[i0.g + 1u], hdr_eotf_q4[i0.b + 1u]);\n"
    "    float3 u = fma(f, v1 - v0, v0);\n"
    "    float3 u2 = u * u;\n"
    "    float3 y = u2 * u2;\n"
    "    if (any(c > 0.0f && c < (1.0f / 512.0f))) {\n"
    "        if (c.r > 0.0f && c.r < (1.0f / 512.0f)) y.r = hdr_uncode_exact(c.r);\n"
    "        if (c.g > 0.0f && c.g < (1.0f / 512.0f)) y.g = hdr_uncode_exact(c.g);\n"
    "        if (c.b > 0.0f && c.b < (1.0f / 512.0f)) y.b = hdr_uncode_exact(c.b);\n"
    "    }\n"
    "    return y;\n"
    "}\n"
    "static float hdr_code(float y) {\n"
    "    if (y > 1.0f) {\n"
    "        float p = pow(y, 0.1593017578125f);\n"
    "        return pow((0.8359375f + 18.8515625f * p) / (1.0f + 18.6875f * p), 78.84375f);\n"
    "    }\n"
    "    float pos = sqrt(sqrt(max(y, 0.0f))) * 512.0f;\n"
    "    uint i0 = min(uint(pos), 511u);\n"
    "    return fma(pos - float(i0), hdr_oetf_q4[i0 + 1u] - hdr_oetf_q4[i0], hdr_oetf_q4[i0]);\n"
    "}\n"
    "static float hdr_uncode(float e) {\n"
    "    if (e > 1.0f || (e > 0.0f && e < (1.0f / 512.0f))) return hdr_uncode_exact(e);\n"
    "    float pos = max(e, 0.0f) * 512.0f;\n"
    "    uint i0 = min(uint(pos), 511u);\n"
    "    float u = fma(pos - float(i0), hdr_eotf_q4[i0 + 1u] - hdr_eotf_q4[i0], hdr_eotf_q4[i0]);\n"
    "    float u2 = u * u;\n"
    "    return u2 * u2;\n"
    "}\n"
    "static float3 hdr_pq_out(float3 y) {\n"
    "    float3 pos = sqrt(sqrt(saturate(y * LAYER_SCALE))) * 512.0f;\n"
    "    uint3 i0 = min(uint3(pos), uint3(511u));\n"
    "    float3 f = pos - float3(i0);\n"
    "    float3 v0 = float3(hdr_oetf_q4[i0.r], hdr_oetf_q4[i0.g], hdr_oetf_q4[i0.b]);\n"
    "    float3 v1 = float3(hdr_oetf_q4[i0.r + 1u], hdr_oetf_q4[i0.g + 1u], hdr_oetf_q4[i0.b + 1u]);\n"
    "    return fma(f, v1 - v0, v0);\n"
    "}\n"
    "#else\n"
    "static float3 hdr_light(float3 c) {\n"
    "    float3 p = pow(saturate(c), 1.0 / 78.84375);\n"
    "    return hdr_pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125);\n"
    "}\n"
    "static float hdr_code(float y) {\n"
    "    float p = pow(max(y, 1e-9), 0.1593017578125);\n"
    "    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);\n"
    "}\n"
    "static float hdr_uncode(float e) {\n"
    "    float p = pow(e, 1.0 / 78.84375);\n"
    "    return pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125);\n"
    "}\n"
    "static float3 hdr_pq_out(float3 y) { return hdr_pq(y); }\n"
    "#endif\n"
    // The roll-off of ITU-R BT.2390: as it is up to a knee, then a curve that brings `from` to `to`.
    "static float hdr_roll(float y, constant HdrPicture &h) {\n"
    "    if (h.tone <= h.peak) return y;\n"
    "    float whole = h.tone_whole > 0.0 ? h.tone_whole : hdr_code(h.tone);\n"
    "    float top = h.tone_whole > 0.0 ? h.tone_top : hdr_code(h.peak) / whole;\n"
    "    float knee = h.tone_whole > 0.0 ? h.tone_knee : 1.5 * top - 0.5;\n"
    "    float e = min(hdr_code(y) / whole, 1.0);\n"
    "    if (e <= knee) return y;\n"
    "    float t = (e - knee) / (1.0 - knee), t2 = t * t, t3 = t2 * t;\n"
    "    e = (2.0 * t3 - 3.0 * t2 + 1.0) * knee + (t3 - 2.0 * t2 + t) * (1.0 - knee) + (3.0 * t2 - 2.0 * t3) * top;\n"
    "    return min(hdr_uncode(e * whole), h.peak);\n"
    "}\n"
    "static float3 hdr_fit(float3 y, constant HdrPicture &h) {\n"
    "    y *= h.gain;\n"
    // More saturation stops where the weakest channel reaches 0: past that the colour would change, not deepen.
    "    if (h.saturation != 1.0) {\n"
    "        float grey = dot(y, float3(0.2627, 0.6780, 0.0593)), least = min(y.r, min(y.g, y.b));\n"
    "        float s = least < grey ? min(h.saturation, grey / (grey - least)) : h.saturation;\n"
    "        y = max(float3(grey) + (y - float3(grey)) * s, 0.0);\n"
    "    }\n"
    // The darkest parts, by their light over SDR white (203 nits here): one factor for the three, gone at about 10 %, so
    // lamps, signs and the sky stay as they are. By night much of the title's picture is under 1 % of white.
    "    if (h.shadows > 0.0) y *= 1.0 + h.shadows * exp(-50.0 * 10000.0 / 203.0 * dot(y, float3(0.2627, 0.6780, 0.0593)));\n"
    // Black goes to the darkest the screen shows and what is just over it stays apart (BT.2390's black level lift).
    "    if (h.black > 0.0) {\n"
    "        float m = max(y.r, max(y.g, y.b)), e = hdr_code(m), room = 1.0 - e, r2 = room * room;\n"
    "        float bpq = h.black_pq > 0.0 ? h.black_pq : hdr_code(h.black);\n"
    "        float lit = hdr_uncode(e + bpq * r2 * r2);\n"
    "        y = y * (max(lit - h.black, 0.0) / max(m, 1e-9)) + h.black;\n"
    "    }\n"
    "    float m = max(y.r, max(y.g, y.b)), to = m;\n"
    "    if (h.tone > 0.0) to = hdr_roll(to, h);\n"
    "    if (h.cap > 0.0) to = min(to, h.cap);\n"
    "    return to < m ? y * (to / m) : y;\n"
    "}\n";

static NSString *const HDR_PICTURE_SOURCE = @
    // The split view: the title's picture as it is on the left, a thin line, the picture as asked on the right.
    "static float4 hdr_shown(float3 c, float x, constant HdrPicture &h) {\n"
    "    if (h.split > 0.0) {\n"
    "        float from = (x - 0.5) / fwidth(x);\n"
    "        if (abs(from) < 1.0) return float4(hdr_pq_out(float3(0.02)), 1);\n"
    "        if (from < 0.0) return float4(out_colour(c), 1);\n"
    "    }\n"
    // Pixels untouched by hdr_fit (under cap and tone knee, and above the shadow-lift range when no global
    // gain/saturation/black lift is active) take out_colour()'s single 257-knot LUT directly.
    "    if (h.gain == 1.0 && h.saturation == 1.0 && h.black == 0.0) {\n"
    "        float hi = max(c.r, max(c.g, c.b));\n"
    "        float lo = min(c.r, min(c.g, c.b));\n"
    "        bool under_cap = h.cap <= 0.0 || (h.cap_pq > 0.0 && hi <= h.cap_pq - 1e-5);\n"
    "        bool under_tone = h.tone <= h.peak || h.tone <= 0.0 || (h.tone_whole > 0.0 && hi <= h.tone_knee * h.tone_whole - 1e-5);\n"
    "        bool above_shadows = h.shadows <= 0.0 || lo >= 0.48;\n"
    "        if (under_cap && under_tone && above_shadows) return float4(out_colour(c), 1);\n"
    "    }\n"
    "    return float4(hdr_pq_out(hdr_fit(hdr_light(c), h)), 1);\n"
    "}\n"
    "fragment float4 hdr_present_fragment(V v [[stage_in]], texture2d<float> plane [[texture(0)]],\n"
    "                                     constant HdrPicture &h [[buffer(3)]]) {\n"
    "    uint2 size = uint2(plane.get_width(), plane.get_height());\n"
    "    return hdr_shown(plane.read(min(uint2(v.uv * float2(size)), size - 1)).rgb, v.uv.x, h);\n"
    "}\n"
    "fragment float4 hdr_present_linear_fragment(V v [[stage_in]], texture2d<float> plane [[texture(0)]],\n"
    "                                            constant HdrPicture &h [[buffer(3)]]) {\n"
    "    constexpr sampler s(filter::linear, address::clamp_to_edge);\n"
    "    return hdr_shown(plane.sample(s, v.uv).rgb, v.uv.x, h);\n"
    "}\n"
    // A HUD plane of its own, which the title gives in SDR: as out_colour with HDR_OUT 1, with its white at `hud`.
    "fragment float4 hdr_overlay_fragment(V v [[stage_in]], texture2d<float> plane [[texture(0)]],\n"
    "                                     constant HdrPicture &h [[buffer(3)]]) {\n"
    "    uint2 size = uint2(plane.get_width(), plane.get_height());\n"
    "    float4 c = plane.read(min(uint2(v.uv * float2(size)), size - 1));\n"
    "    if (c.a <= 0.0f) discard_fragment();\n"
    "    float3 l = hdr_pow(saturate(c.rgb), 2.2);\n"
    "    float3 w = float3(dot(l, float3(0.6274039, 0.3292830, 0.0433131)),\n"
    "                      dot(l, float3(0.0690973, 0.9195404, 0.0113623)),\n"
    "                      dot(l, float3(0.0163914, 0.0880133, 0.8955953)));\n"
    "    return float4(hdr_pq_out(w * h.hud), c.a);\n"
    "}\n"
    ;

// 513-knot u^(1/4) PQ EOTF/OETF tables computed in double precision for hdr-picture.h's Metal shaders.
static NSString *hdr_picture_lut_source(void)
{
    static const double m1 = 0.1593017578125, m2 = 78.84375;
    static const double c1 = 0.8359375, c2 = 18.8515625, c3 = 18.6875;
    NSMutableString *s = [NSMutableString stringWithCapacity:16384];
    [s appendString:@"#define HDR_PICTURE_LUT 1\nconstant float hdr_eotf_q4[513] = {\n"];
    for (int i = 0; i <= 512; i++) {
        double c = (double)i / 512.0, out = 0.0;
        if (c > 0.0) {
            double p = pow(c, 1.0 / m2);
            double num = p - c1;
            if (num > 0.0) out = pow(pow(num / (c2 - c3 * p), 1.0 / m1), 0.25);
        }
        [s appendFormat:@"%.8ef%s", (float)out, i < 512 ? ((i % 8 == 7) ? ",\n" : ",") : "\n};\n"];
    }
    [s appendString:@"constant float hdr_oetf_q4[513] = {\n"];
    for (int i = 0; i <= 512; i++) {
        double u = (double)i / 512.0, u2 = u * u, y = u2 * u2, out = 0.0;
        if (y > 0.0) {
            double q = pow(y, m1);
            out = pow((c1 + c2 * q) / (1.0 + c3 * q), m2);
        }
        [s appendFormat:@"%.8ef%s", (float)out, i < 512 ? ((i % 8 == 7) ? ",\n" : ",") : "\n};\n"];
    }
    return s;
}

// The pipelines of HDR_PICTURE_SOURCE, made at their first use: nearest, linear.
// Then the HUD plane's, blended over the picture as layer-hud.h's overlay_pipeline.
static id<MTLRenderPipelineState> hdr_picture_pipelines[3];
static BOOL hdr_picture_ready(void)
{
    static int made; // 1 made, -1 failed
    if (made) return made > 0;
    NSError *e = nil;
    NSString *src = [[[PRESENT_SOURCE stringByAppendingString:hdr_picture_lut_source()]
                      stringByAppendingString:HDR_PICTURE_MATHS]
                     stringByAppendingString:HDR_PICTURE_SOURCE];
    id<MTLLibrary> library = hdr_library(src, 0, &e);
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"present_vertex"];
    d.colorAttachments[0].pixelFormat = hdr_present_format();
    static NSString *const names[] = { @"hdr_present_fragment", @"hdr_present_linear_fragment", @"hdr_overlay_fragment" };
    made = library ? 1 : -1;
    for (int i = 0; i < 3 && made > 0; i++) {
        if (i == 2) {
            d.colorAttachments[0].blendingEnabled = YES;
            d.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
            d.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
            d.colorAttachments[0].sourceAlphaBlendFactor = MTLBlendFactorZero;
            d.colorAttachments[0].destinationAlphaBlendFactor = MTLBlendFactorOne;
        }
        d.fragmentFunction = [library newFunctionWithName:names[i]];
        hdr_picture_pipelines[i] = d.fragmentFunction ? [device newRenderPipelineStateWithDescriptor:d error:&e] : nil;
        if (!hdr_picture_pipelines[i]) made = -1;
    }
    if (made < 0)
        fprintf(stderr, "winmac_metal: HDR picture: no pipelines, shown as the title made it: %s\n", e.localizedDescription.UTF8String ?: "?");
    return made > 0;
}

// The nits the title was told it may draw (hdr.rs): the screen's, or WINMAC_HDR_MAX_NITS.
static float hdr_title_peak(void)
{
    static float nits;
    if (nits > 0) return nits;
    const char *e = getenv("WINMAC_HDR_MAX_NITS");
    float asked = e ? strtof(e, NULL) : 0;
    return nits = asked > 0 && isfinite(asked) ? fminf(fmaxf(asked, 200.0f), 10000.0f) : (float)(hdr_headroom() * HDR_REFERENCE_WHITE);
}

// Before a present of the title's HDR10 plane (`pq`): puts the pipelines for what is asked in `nearest`, `linear` and
// `over` and returns YES, with the constants for fragment buffer 3 in `h`. NO: nothing asked, or an SDR picture; all as it was.
static BOOL hdr_picture_asked(int pq, struct hdr_picture *h, __strong id<MTLRenderPipelineState> *nearest,
                              __strong id<MTLRenderPipelineState> *linear, __strong id<MTLRenderPipelineState> *over)
{
    if (!pq || !hdr_on()) return NO;
    // Nothing is asked of the screen while nothing needs it.
    BOOL live = hdr_option(HDR_CAP) != 0 || hdr_option(HDR_TONE) != 0 || hdr_option(HDR_PEAK) > 0;
    float headroom = live ? hdr_live_headroom() : 0;
    BOOL picture = hdr_picture_now(h, headroom, HDR_REFERENCE_WHITE, hdr_title_peak());
    if ((!picture && h->hud <= 0) || !hdr_picture_ready()) return NO;
    if (picture) {
        *nearest = hdr_picture_pipelines[0];
        *linear = hdr_picture_pipelines[1];
    }
    if (h->hud > 0) *over = hdr_picture_pipelines[2];
    // For the log: what is asked, at the start and at each change of the headroom by a tenth, 40 lines at most.
    static struct hdr_picture said;
    static float said_headroom;
    static int lines;
    struct hdr_picture now = *h;
    now.cap = now.cap > 0;
    now.peak = 0;
    now.cap_pq = now.tone_whole = now.tone_top = now.tone_knee = 0;
    if (lines < 40 && (!lines || memcmp(&said, &now, sizeof(now)) || fabsf(headroom - said_headroom) > 0.1f * said_headroom)) {
        lines++;
        said = now;
        said_headroom = headroom;
        fprintf(stderr, "winmac_metal: HDR picture: screen headroom %.2fx now, cap %.0f nits, tone mapping %.0f to %.0f nits, "
                        "HUD %.0f nits, paper white %.0f nits, black %.3f nits, saturation %.0f %%, shadows +%.2f%s\n",
                headroom, h->cap * 10000, h->tone * 10000, h->peak * 10000, h->hud * 10000, hdr_shown_off() ? HDR_REFERENCE_WHITE : hdr_scene_white(),
                h->black * 10000, h->saturation * 100, h->shadows, hdr_shown_off() ? "; HDR turned off in the menu" : "");
    }
    return YES;
}
