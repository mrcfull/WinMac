//! mac: `WINMAC_WIRE_OVERLAY=1` (set by the launcher; `0` turns it off): overhead wires drawn again at output resolution after the
//! temporal upscale.
//!
//! The title draws power lines and similar thin geometry with conservative rasterization, which lights
//! every pixel a triangle touches. Apple GPUs have none, so at render resolution a wire thinner than a
//! pixel loses most of its pixels, and the upscaler (MetalFX or FSR 4) is left with a thin, broken line.
//!
//! Such draws (opaque scene geometry with conservative rasterization: [`scene_wire`]) stay in the
//! G-buffer as they are, and are kept until their render pass ends ([`Capture`]): the title's vertex or mesh
//! program and its arguments, with the bridge's coverage fragment program in place of the title's. Right after
//! that pass, in the same list, they are drawn again ([`cover`]) into two targets of the upscaler's output
//! size: coverage (`R16Float`, added up over a grid of sub-pixel offsets) and the nearest wire's depth
//! (`R32Float`). Not later: a kept draw names title memory and descriptors, which the title may fill with
//! something else once its own pass is done (drawn after the upscale, wires near the player's house came out
//! as large dark shapes in wrong places).
//!
//! Their arguments carry the upscaler's jitter, which the title only tells with the upscale, later in the frame.
//! Taken out of the finished coverage, by a shift between pixels, it made every wire sharp in one frame and
//! smeared over two pixels in another, and the wires flickered in the jitter's rhythm. So the draws are moved
//! against the frame's jitter: the one its upscale was recorded with, or before that the one expected, as they repeat
//! ([`Upscales`]). The title records a frame on several threads, its upscale at times before its wires, so which upscale
//! comes next is only sure at submission: draws moved by another jitter are put right there ([`submitted`]).
//!
//! Right after the upscale, in submission order (`metal::queue`), a compute pass (`K_WIRE_RESOLVE`,
//! tools/metal/bridge/wire-overlay.h) takes out what jitter is left in the coverage, drops what is behind
//! the scene depth and darkens the upscaled colour toward the wire colour by the rest, in a tone-mapped
//! space, so a sub-pixel wire against bright sky stays a smooth, anti-aliased line once the title tone-maps.
//!
//! The output's size and depth direction are the last upscale's: the first frame has no overlay.
//!
//! Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
//!
//! Switches (read once):
//! - `WINMAC_WIRE_OVERLAY=1`: on (the launcher sets it; unset or `0`: off).
//! - `WINMAC_WIRE_OVERLAY_COLOR=r,g,b` (or one value): linear colour wires darken toward (0.05).
//! - `WINMAC_WIRE_OVERLAY_SAMPLES=1|4|9`: draws per wire at sub-pixel offsets (9, a 3x3 grid).
//! - `WINMAC_WIRE_OVERLAY_GAIN`: coverage multiplier (0.85).
//! - `WINMAC_WIRE_OVERLAY_BIAS`: relative depth tolerance (0.01).
//! - `WINMAC_WIRE_OVERLAY_FADE=<metres>`: fades wires out toward this distance (140; 0: none; reversed
//!   depth only).
//! - `WINMAC_WIRE_OVERLAY_DARK` (read by the bridge, `wire-overlay.h`): a wire is at most this part as bright as what is
//!   behind it (0.2; 0: the colour alone, which is no darker than a sky at dawn or by night).
//! - `WINMAC_WIRE_OVERLAY_OPACITY`: how strongly the title's own opacity of a wire counts (4: a wire it
//!   draws in a quarter of its pixels or more is drawn in full, one it fades out is not drawn; 0: not at all).
//! - `WINMAC_WIRE_OVERLAY_STEADY=0`: draws the wires with the jitter in them and shifts the coverage by all of it.
//! - `WINMAC_WIRE_OVERLAY_ONCE=1`: the title's own wires are left out of the G-buffer where the overlay draws them. Else
//!   they stay under it as broken lines the upscaler cannot hold, and the wires get dark beads that flicker as the camera
//!   moves, the more the smaller the render size. Fades at 250 metres instead of 140 then.
//! - `WINMAC_WIRE_OVERLAY_SPREAD=1`: the 9 draws of a wire at 9 different heights and sides of the pixel instead of a 3x3
//!   grid, whose 3 heights make a nearly level wire change its weight in steps of a third.
//! - `WINMAC_WIRE_OVERLAY_SMOOTH=1`: 32 draws of a wire spread over two pixels, most of them in the middle, so a wire thinner
//!   than a pixel glides from one row to the next instead of jumping. As dark in all as before.
//! - `WINMAC_WIRE_OVERLAY_KNEE` (read by the bridge): the curve a wire is blended in with HDR on (1; the launcher: 4).
//! - `WINMAC_WIRE_OVERLAY_JITTER=1|-1|0`: takes the upscaler's jitter out of the coverage (1), adds it
//!   (-1) or leaves it (0).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::stream::{Attachment, RenderStage, Stream};
use super::{Handle, Metal, Object, TextureArgs};
use crate::pipeline::metal::MetalPipeline;

struct Config {
    on: bool,
    color: [f32; 3],
    gain: f32,
    bias: f32,
    fade: f32,
    jitter: f32,
    opacity: f32,
    steady: bool,
    once: bool,
    samples: Vec<(f32, f32)>,
}

fn env_f32(name: &str) -> Option<f32> {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|f| f.is_finite())
}

fn config() -> &'static Config {
    static C: OnceLock<Config> = OnceLock::new();
    C.get_or_init(|| {
        let color = std::env::var("WINMAC_WIRE_OVERLAY_COLOR")
            .ok()
            .and_then(|v| {
                let parts: Vec<f32> = v.split(',').filter_map(|p| p.trim().parse::<f32>().ok()).collect();
                match parts.as_slice() {
                    [g] => Some([*g; 3]),
                    [r, g, b] => Some([*r, *g, *b]),
                    _ => None,
                }
            })
            .map_or([0.05; 3], |c| c.map(|x| x.max(0.0)));
        let n = std::env::var("WINMAC_WIRE_OVERLAY_SAMPLES").ok().and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(9);
        let once = crate::switch::on("WINMAC_WIRE_OVERLAY_ONCE");
        let c = Config {
            on: crate::switch::on("WINMAC_WIRE_OVERLAY"),
            color,
            gain: env_f32("WINMAC_WIRE_OVERLAY_GAIN").map_or(0.85, |g| g.max(0.0)),
            bias: env_f32("WINMAC_WIRE_OVERLAY_BIAS").map_or(0.01, |b| b.clamp(0.0, 1.0)),
            fade: env_f32("WINMAC_WIRE_OVERLAY_FADE").map_or(if once { 250.0 } else { 140.0 }, |f| f.max(0.0)),
            jitter: env_f32("WINMAC_WIRE_OVERLAY_JITTER").map_or(1.0, |j| j.clamp(-1.0, 1.0)),
            opacity: env_f32("WINMAC_WIRE_OVERLAY_OPACITY").map_or(4.0, |o| o.max(0.0)),
            steady: std::env::var("WINMAC_WIRE_OVERLAY_STEADY").map_or(true, |v| v.trim() != "0"),
            once,
            samples: if crate::switch::on("WINMAC_WIRE_OVERLAY_SMOOTH") && n > 4 { smooth_offsets() } else if crate::switch::on("WINMAC_WIRE_OVERLAY_SPREAD") && n > 4 { spread_offsets() } else { sample_offsets(n) },
        };
        if c.on {
            tracing::info!(
                color = ?c.color,
                samples = c.samples.len() as u64,
                gain = c.gain,
                bias = c.bias,
                fade = c.fade,
                jitter = c.jitter,
                opacity = c.opacity,
                steady = c.steady,
                once = c.once,
                "WINMAC_WIRE_OVERLAY: wires drawn again at output resolution after the upscale"
            );
        }
        c
    })
}

/// Sub-pixel offsets (output pixels) of the `n` draws per wire: 1, a 2x2 grid or a 3x3 grid, centred on
/// the pixel.
fn sample_offsets(n: u32) -> Vec<(f32, f32)> {
    let grid = match n {
        0 | 1 => 1,
        2..=4 => 2,
        _ => 3,
    };
    let step = 1.0 / grid as f32;
    let first = -0.5 + step / 2.0;
    (0..grid * grid).map(|i| (first + (i % grid) as f32 * step, first + (i / grid) as f32 * step)).collect()
}

/// `WINMAC_WIRE_OVERLAY_SPREAD`: 9 offsets of which no two share a row or a column of a 9x9 grid over the pixel.
fn spread_offsets() -> Vec<(f32, f32)> {
    [4u8, 8, 2, 6, 0, 5, 1, 7, 3].iter().enumerate().map(|(x, &y)| ((x as f32 - 4.0) / 9.0, (f32::from(y) - 4.0) / 9.0)).collect()
}

/// `WINMAC_WIRE_OVERLAY_SMOOTH`: 32 offsets whose density falls evenly from the pixel's centre to nothing one pixel away, so
/// what a wire loses in one row it gains in the next. No two share a height or a side, and they lie on no steep line together:
/// a wire along one would be dark in one place and gone in the next.
fn smooth_offsets() -> Vec<(f32, f32)> {
    let tent = |u: f32| if u < 0.5 { (2.0 * u).sqrt() - 1.0 } else { 1.0 - (2.0 * (1.0 - u)).sqrt() };
    (0..32u32).map(|i| (tent((i as f32 + 0.5) / 32.0), tent(((i * 13 % 32) as f32 + 0.5) / 32.0))).collect()
}

/// The frame of the last [`resolve`] that had something to draw over.
static RESOLVED: AtomicU64 = AtomicU64::new(u64::MAX);

/// `WINMAC_WIRE_OVERLAY_ONCE`: whether a kept wire draw with these viewports needs no place in the scene: the overlay ran in
/// one of the last frames and takes it (the main view's).
pub(crate) fn alone(viewports: &[[f32; 6]]) -> bool {
    config().once
        && crate::frame::current().wrapping_sub(RESOLVED.load(Ordering::Relaxed)) <= 4
        && lock(&LAST).is_some_and(|t| viewports.first().is_some_and(|v| scale(v, t.output).is_some()))
}

/// Whether `WINMAC_WIRE_OVERLAY` is on for this run.
pub(crate) fn on() -> bool {
    config().on
}

/// A wire draw kept from the open render pass.
pub(crate) struct Capture {
    pub(crate) pipeline: &'static MetalPipeline,
    pub(crate) viewports: Vec<[f32; 6]>,
    /// The title's non-fragment arguments and the draw.
    pub(crate) stream: Stream,
}

/// The most draws kept in one render pass.
pub(crate) const MOST: usize = 8192;

/// The last upscale's target ([`cover`] draws for its output size and depth direction).
static LAST: Mutex<Option<Target>> = Mutex::new(None);
/// This frame's coverage; `None` until its first wire pass is submitted (which clears the targets first) and
/// after the upscale or present that ends it.
static DRAWN: Mutex<Option<Cover>> = Mutex::new(None);

/// What a segment's wire passes drew into: targets of `size`, moved by `moved` output pixels against the jitter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cover {
    size: [u32; 2],
    moved: [f32; 2],
}

impl Cover {
    /// With a later wire pass of the same segment: the frame's first says where the wires are.
    pub(crate) fn joined(self, later: Cover) -> Cover {
        if self.size != later.size { later } else { self }
    }
}

/// The upscales' jitters in the order they were recorded, the last [`Jitters::KEPT`]. They repeat (this title's after 16
/// frames), so the next one is known before the title tells it.
struct Jitters(Vec<[f32; 2]>);

impl Jitters {
    const KEPT: usize = 160;

    fn push(&mut self, j: [f32; 2]) {
        if self.0.len() == Self::KEPT {
            self.0.remove(0);
        }
        self.0.push(j);
    }

    /// The jitter after the last one: the shortest period that held for its own length, and at least eight frames, goes on.
    fn next(&self) -> Option<[f32; 2]> {
        let (j, n) = (&self.0, self.0.len());
        let same = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        (1..=n / 2).find(|&p| n >= p + p.max(8) && (n - p.max(8)..n).all(|i| same(j[i], j[i - p]))).map(|p| j[n - p])
    }
}

/// The upscales recorded and how many of them went to the GPU. They go in the order they are recorded in, but the frame's
/// wires, recorded on another thread, may come before their upscale or after it.
struct Upscales {
    jitters: Jitters,
    /// The number of the last one recorded (the first is 1), and of the last one submitted.
    recorded: u64,
    submitted: u64,
}

impl Upscales {
    const fn new() -> Self {
        Self { jitters: Jitters(Vec::new()), recorded: 0, submitted: 0 }
    }

    fn record(&mut self, jitter: [f32; 2]) -> u64 {
        self.jitters.push(jitter);
        self.recorded += 1;
        self.recorded
    }

    fn submit(&mut self, number: u64) {
        self.submitted = self.submitted.max(number);
    }

    /// The jitter of the next upscale to be submitted: its own if it is recorded, else the one expected.
    fn coming(&self) -> Option<[f32; 2]> {
        let waiting = self.recorded - self.submitted;
        match usize::try_from(waiting).ok()? {
            0 => self.jitters.next(),
            n => self.jitters.0.len().checked_sub(n).map(|at| self.jitters.0[at]),
        }
    }
}

static UPSCALES: Mutex<Upscales> = Mutex::new(Upscales::new());
/// Upscales whose coverage was drawn against their own jitter, against another, and segments whose wire draws were put
/// right at submission.
static STEADY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// An upscale is recorded with this jitter; its number ([`Target::number`]).
pub(crate) fn upscaled(jitter: [f32; 2]) -> u64 {
    lock(&UPSCALES).record(jitter)
}

/// By how many output pixels the wires of the next upscale to be submitted are moved, `None` when it is not known.
fn coming(last: &Target) -> Option<[f32; 2]> {
    let cfg = config();
    let j = lock(&UPSCALES).coming().filter(|_| cfg.steady)?;
    Some(std::array::from_fn(|k| cfg.jitter * j[k] * last.output[k] as f32 / last.input[k].max(1) as f32))
}

/// Passes drawn, draws in them, and draws left out (no overlay pipeline, or not the main view's).
static PASSES: AtomicU64 = AtomicU64::new(0);
static DRAWS: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// At a present: coverage no upscale used this frame goes, so it is not in the next frame's.
pub(crate) fn presented() {
    *lock(&DRAWN) = None;
}

/// What the overlay draws over: the upscaler's output and the scene depth.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Target {
    pub(crate) dst: Handle,
    pub(crate) depth_resource_id: u64,
    pub(crate) input: [u32; 2],
    pub(crate) output: [u32; 2],
    /// The upscaler's jitter (input pixels).
    pub(crate) jitter: [f32; 2],
    /// Which upscale it is ([`upscaled`]).
    pub(crate) number: u64,
    pub(crate) reversed: bool,
    pub(crate) near: f32,
}

/// The coverage and wire depth targets for an output size.
fn targets(m: &Metal, size: [u32; 2]) -> Option<(Object, Object)> {
    static TEX: Mutex<Option<([u32; 2], Object, Object)>> = Mutex::new(None);
    let mut t = lock(&TEX);
    if let Some((s, c, z)) = *t
        && s == size
    {
        return Some((c, z));
    }
    let make = |format| {
        m.texture(TextureArgs {
            kind: 2, // MTLTextureType2D
            format,
            width: u64::from(size[0]),
            height: u64::from(size[1]),
            depth: 1,
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 4, // shader read, render target
            storage: 2,   // private
            ..Default::default()
        })
    };
    let (c, z) = (make(super::format::mtl::R16_FLOAT)?, make(super::format::mtl::R32_FLOAT)?);
    // Older ones may still be in use by a command buffer in flight: they stay (sizes rarely change).
    *t = Some((size, c, z));
    Some((c, z))
}

fn put_f32(b: &mut [u8], at: usize, v: f32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// How a wire draw's viewport (render size) maps to the output: the scale in x and y, `None` when it is not
/// the main view's (it starts at the corner and has the output's shape, give or take the 16 pixels the title rounds
/// its render size to: 720x464 for 1440x900 is 3 % off).
fn scale(v: &[f32; 6], output: [u32; 2]) -> Option<(f32, f32)> {
    let (w, h) = (v[2].abs(), v[3].abs());
    let (ow, oh) = (output[0] as f32, output[1] as f32);
    let corner = v[0] == 0.0 && (v[1] == 0.0 || v[3] < 0.0);
    (corner && w >= 1.0 && h >= 1.0 && (w * oh - h * ow).abs() <= 0.05 * w * oh).then(|| (ow / w, oh / h))
}

/// Draws the wires of the render pass that just ended into the coverage targets, on the same stream; what it drew
/// into, `None` when nothing is drawn.
pub(crate) fn cover(s: &mut Stream, caps: &[Capture]) -> Option<Cover> {
    let last = (*lock(&LAST))?;
    let m = super::metal()?;
    let items: Vec<(Handle, (f32, f32), &Capture)> = caps
        .iter()
        .filter_map(|c| Some((c.pipeline.wire_overlay()?, scale(c.viewports.first()?, last.output)?, c)))
        .collect();
    DROPPED.fetch_add((caps.len() - items.len()) as u64, Ordering::Relaxed);
    if items.is_empty() {
        return None;
    }
    let (cov, depth) = targets(m, last.output)?;
    let cfg = config();
    let [ow, oh] = last.output;
    let moved = coming(&last).unwrap_or_default();
    // struct WireArgs (wire-overlay.h): near, fade, weight, opacity, flags.
    let mut frag = [0u8; 32];
    put_f32(&mut frag, 0, last.near);
    put_f32(&mut frag, 4, if last.reversed && last.near > 0.0 { cfg.fade } else { 0.0 });
    put_f32(&mut frag, 8, 1.0 / cfg.samples.len() as f32);
    put_f32(&mut frag, 12, cfg.opacity);
    frag[16..20].copy_from_slice(&u32::from(last.reversed).to_le_bytes());
    let on = |t: Object| (Attachment { texture: t.handle, level: 0, slice: 0, load: 0, store: 0 }, [0.0; 4]);
    s.barrier();
    s.pass(&[on(cov), on(depth)], None, None, (ow, oh), 1, 1);
    let mut current = None;
    let mut vps: Vec<[f32; 6]> = Vec::new();
    for &(pipeline, (sx, sy), c) in &items {
        if current != Some(pipeline) {
            s.render_pipeline(pipeline, 0);
            s.args(RenderStage::Fragment, (0, 0), &frag);
            s.scissors(&[[0, 0, ow, oh]]);
            current = Some(pipeline);
        }
        let r = c.pipeline.raster;
        s.raster(r.cull, r.winding, r.fill, [0.0; 3], r.clip);
        for &(ox, oy) in &cfg.samples {
            vps.clear();
            vps.extend(c.viewports.iter().map(|v| [v[0] * sx + ox - moved[0], v[1] * sy + oy - moved[1], v[2] * sx, v[3] * sy, v[4], v[5]]));
            s.wire_viewports(&vps, moved);
            s.append(&c.stream);
        }
    }
    s.end_pass();
    PASSES.fetch_add(1, Ordering::Relaxed);
    DRAWS.fetch_add(items.len() as u64, Ordering::Relaxed);
    Some(Cover { size: last.output, moved })
}

/// A segment with wire passes goes to the GPU: what clears the targets before it, when it is the frame's first, and by
/// how much its wire draws are to be moved ([`Stream::move_wires`]).
pub(crate) fn submitted(cover: Cover) -> (Option<Stream>, [f32; 2]) {
    let mut drawn = lock(&DRAWN);
    if let Some(d) = *drawn
        && d.size == cover.size
    {
        return (None, d.moved);
    }
    let size = cover.size;
    let last = *lock(&LAST);
    let moved = last.filter(|l| l.output == size).and_then(|l| coming(&l)).unwrap_or(cover.moved);
    let Some((cov, depth)) = super::metal().and_then(|m| targets(m, size)) else { return (None, moved) };
    *drawn = Some(Cover { size, moved });
    let clear = |t: Object| (Attachment { texture: t.handle, level: 0, slice: 0, load: 1, store: 0 }, [0.0; 4]);
    let mut s = Stream::default();
    s.barrier();
    s.pass(&[clear(cov), clear(depth)], None, None, (size[0], size[1]), 1, 1);
    s.end_pass();
    s.barrier();
    (Some(s), moved)
}

/// A segment's wire draws were put right at submission.
pub(crate) fn put_right() {
    STEADY[2].fetch_add(1, Ordering::Relaxed);
}

/// Right after the upscale into `t`: what darkens its output by this frame's coverage, `None` without any.
pub(crate) fn resolve(t: &Target) -> Option<Stream> {
    static N: AtomicU64 = AtomicU64::new(0);
    *lock(&LAST) = Some(*t);
    lock(&UPSCALES).submit(t.number);
    if t.depth_resource_id != 0 && t.dst != 0 {
        RESOLVED.store(crate::frame::current(), Ordering::Relaxed);
    }
    let drawn = lock(&DRAWN).take()?;
    if drawn.size != t.output || t.input.contains(&0) || t.depth_resource_id == 0 || t.dst == 0 {
        return None;
    }
    let (cov, depth) = targets(super::metal()?, t.output)?;
    let cfg = config();
    let (sx, sy) = (t.output[0] as f32 / t.input[0] as f32, t.output[1] as f32 / t.input[1] as f32);
    // Where an output pixel is in the scene depth, which has the jitter, and in the coverage, which has what the draws
    // were not moved by.
    let look = [cfg.jitter * t.jitter[0] * sx, cfg.jitter * t.jitter[1] * sy];
    let left: [f32; 2] = std::array::from_fn(|k| look[k] - drawn.moved[k]);
    let steady = left.iter().all(|v| v.abs() < 1e-3);
    STEADY[usize::from(!steady)].fetch_add(1, Ordering::Relaxed);
    let mut s = Stream::default();
    s.barrier();
    s.wire_resolve(&super::stream::WireResolve {
        coverage: cov.handle,
        wire_depth: depth.handle,
        dst: t.dst,
        size: t.output,
        gain: cfg.gain,
        bias: if t.reversed { 1.0 + cfg.bias } else { cfg.bias * 0.02 },
        color: cfg.color,
        reversed: t.reversed,
        shift: if steady { [0.0; 2] } else { left },
        look,
        scale: [1.0 / sx, 1.0 / sy],
        depth_resource_id: t.depth_resource_id,
    });
    s.barrier();
    let n = N.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_multiple_of(600) {
        tracing::info!(
            upscales = n,
            passes = PASSES.load(Ordering::Relaxed),
            wires = DRAWS.load(Ordering::Relaxed),
            dropped = DROPPED.load(Ordering::Relaxed),
            steady = STEADY[0].load(Ordering::Relaxed),
            shifted = STEADY[1].load(Ordering::Relaxed),
            put_right = STEADY[2].load(Ordering::Relaxed),
            "WINMAC_WIRE_OVERLAY: wires drawn again"
        );
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_offsets_share_no_height_and_no_side() {
        let o = spread_offsets();
        assert_eq!(o.len(), 9);
        for axis in [|p: &(f32, f32)| p.0, |p: &(f32, f32)| p.1] {
            let mut v: Vec<i32> = o.iter().map(|p| (axis(p) * 9.0).round() as i32).collect();
            v.sort_unstable();
            assert_eq!(v, (-4..=4).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_smooth_wire_keeps_its_weight_and_glides_between_rows() {
        let o = smooth_offsets();
        assert_eq!(o.len(), 32);
        assert!(o.iter().all(|p| p.0.abs() < 1.0 && p.1.abs() < 1.0));
        // A level wire 0.4 pixels wide at height `at`: how dark each row gets, and where the wire seems to be.
        for k in 0..20 {
            let at = k as f32 / 20.0;
            let rows: Vec<f32> = (-3..=3).map(|y| o.iter().filter(|p| (at + p.1 - y as f32).abs() < 0.2).count() as f32 / 32.0).collect();
            let sum: f32 = rows.iter().sum();
            let seen = rows.iter().zip(-3..=3).map(|(r, y)| r * y as f32).sum::<f32>() / sum;
            assert!((sum - 0.4).abs() < 0.08, "at {at}: weight {sum}");
            assert!((seen - at).abs() < 0.15, "at {at}: seen at {seen}");
        }
    }

    #[test]
    fn a_sloping_wire_keeps_its_weight_wherever_it_lies() {
        let o = smooth_offsets();
        for slope in [-3.0f32, -2.0, -1.0, -0.5, 0.5, 1.0, 2.0, 3.0] {
            // 0.4 pixels high, over all rows of one column.
            for k in 0..20 {
                let at = k as f32 / 20.0;
                let sum = (-6..=6).flat_map(|y| o.iter().map(move |p| y as f32 + p.1 - slope * p.0)).filter(|h| (h - at).abs() < 0.2).count() as f32 / 32.0;
                assert!((sum - 0.4).abs() < 0.22, "slope {slope} at {at}: weight {sum}");
            }
        }
    }

    #[test]
    fn only_the_main_views_wires_are_scaled_to_the_output() {
        let vp = |x, y, w, h| [x, y, w, h, 0.0, 1.0];
        assert_eq!(scale(&vp(0.0, 0.0, 960.0, 540.0), [1920, 1080]), Some((2.0, 2.0)));
        assert_eq!(scale(&vp(0.0, 540.0, 960.0, -540.0), [1920, 1080]), Some((2.0, 2.0)));
        assert!(scale(&vp(0.0, 0.0, 1344.0, 840.0), [2304, 1440]).is_some());
        assert!(scale(&vp(0.0, 0.0, 720.0, 464.0), [1440, 900]).is_some(), "rounded to 16 pixels");
        assert!(scale(&vp(0.0, 0.0, 640.0, 368.0), [1280, 720]).is_some(), "rounded to 16 pixels");
        assert_eq!(scale(&vp(0.0, 0.0, 512.0, 512.0), [1920, 1080]), None, "a square view");
        assert_eq!(scale(&vp(960.0, 0.0, 960.0, 540.0), [1920, 1080]), None, "not at the corner");
    }

    #[test]
    fn the_next_jitter_is_known_once_the_sequence_has_repeated() {
        let halton = |mut i: u32, b: u32| {
            let (mut f, mut r) = (1.0f32, 0.0f32);
            while i > 0 {
                f /= b as f32;
                r += f * (i % b) as f32;
                i /= b;
            }
            r - 0.5
        };
        for period in [1u32, 8, 16, 32, 72] {
            let at = |k: u32| [halton(k % period + 1, 2), halton(k % period + 1, 3)];
            let mut seen = Jitters(Vec::new());
            let known = period + period.max(8);
            for k in 0..3 * period + 40 {
                match seen.next() {
                    Some(j) => assert_eq!(j, at(k), "period {period}, frame {k}"),
                    None => assert!(k < known, "period {period}, frame {k}: not known yet"),
                }
                seen.push(at(k));
            }
            // Another sequence (a new scene restarts it): not known until it has repeated, or known rightly again.
            seen.push([0.123, 0.321]);
            assert!(period == 1 || seen.next().is_none(), "period {period}");
        }
    }

    #[test]
    fn the_wires_go_by_their_own_upscale_whichever_is_recorded_first() {
        let at = |k: u64| [(k % 24) as f32 / 24.0 - 0.5, (k * 7 % 24) as f32 / 24.0 - 0.5];
        let mut u = Upscales::new();
        for k in 0..200u64 {
            // Every third frame records its upscale before its wires.
            let early = k % 3 == 0;
            let number = early.then(|| u.record(at(k)));
            if early || k >= 48 {
                assert_eq!(u.coming(), Some(at(k)), "frame {k}");
            }
            let number = number.unwrap_or_else(|| u.record(at(k)));
            assert_eq!(u.coming(), Some(at(k)), "frame {k}, recorded");
            // The next frame's is recorded too before this one goes.
            if k % 5 == 4 {
                let mut ahead = Upscales { jitters: Jitters(u.jitters.0.clone()), ..u };
                ahead.record(at(k + 1));
                assert_eq!(ahead.coming(), Some(at(k)), "frame {k}, with the next one recorded");
                ahead.submit(number);
                assert_eq!(ahead.coming(), Some(at(k + 1)), "frame {k}, gone");
            }
            u.submit(number);
        }
        // One that never went to the GPU is passed over once a later one goes.
        u.record([0.25, 0.25]);
        let later = u.record(at(200));
        u.submit(later);
        assert_eq!(u.recorded, u.submitted);
    }

    #[test]
    fn sample_grids_are_centred_in_the_pixel() {
        assert_eq!(sample_offsets(1), vec![(0.0, 0.0)]);
        assert_eq!(sample_offsets(4), vec![(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)]);
        let nine = sample_offsets(9);
        assert_eq!(nine.len(), 9);
        assert!(nine.iter().all(|&(x, y)| x.abs() < 0.5 && y.abs() < 0.5));
        assert!((nine.iter().map(|p| p.0).sum::<f32>()).abs() < 1e-5);
    }
}
