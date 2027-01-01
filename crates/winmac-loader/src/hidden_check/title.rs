//! The three functions against the title's own, run from the executable that `WINMAC_GAME_EXE` names: the same results,
//! and how long each takes. Nothing of the executable is written anywhere.
//!
//!   WINMAC_GAME_EXE=<executable> winmac_loader-<hash>.exe hidden_check::title --ignored --nocapture --test-threads 1

use std::time::{Duration, Instant};

use super::tests::{Graph, Rng, can_run, random_mesh};
use super::*;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

type Mesh = unsafe extern "win64" fn(*mut u8, *const [f32; 4], *const u8, i32, i32, u8);
type Large = unsafe extern "win64" fn(*const u16, i32, *const u8, *mut f32, *const [f32; 4]);

const TILES: usize = 12;
const DEPTHS: usize = 3072;

/// The title's image, each section in its place and nothing bound; `None` without `WINMAC_GAME_EXE`.
fn image() -> Option<usize> {
    let Some(path) = std::env::var_os("WINMAC_GAME_EXE") else {
        println!("SKIPPED: WINMAC_GAME_EXE names no executable of the title");
        return None;
    };
    let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let u16_at = |at: usize| usize::from(u16::from_le_bytes(file[at..at + 2].try_into().unwrap()));
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let pe = u32_at(0x3c);
    let (sections, table) = (u16_at(pe + 6), pe + 24 + u16_at(pe + 20));
    let size = u32_at(pe + 24 + 56);
    // SAFETY: fresh memory of the image's size, written inside it.
    let base = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) }.cast::<u8>();
    assert!(!base.is_null(), "no {size} bytes for the image");
    for section in (0..sections).map(|i| table + 40 * i) {
        let (len, to, from) = (u32_at(section + 16), u32_at(section + 12), u32_at(section + 20));
        assert!(to + len <= size);
        // SAFETY: as above.
        unsafe { base.add(to).copy_from_nonoverlapping(file[from..from + len].as_ptr(), len) };
    }
    for (at, entry) in [(MESH_AT, &MESH_ENTRY[..]), (TRIANGLE_AT, &TRIANGLE_ENTRY[..]), (LARGE_AT, &LARGE_ENTRY[..])] {
        // SAFETY: inside the image.
        assert_eq!(unsafe { std::slice::from_raw_parts(base.add(at), entry.len()) }, entry, "another build");
    }
    // The function for large triangles fills a table of its own when it first runs, behind the C++ runtime's guard, which
    // asks the thread's epoch and Windows. Here the two calls only set the guard, and that way is taken once by hand.
    const GUARD_AT: usize = 0x9e4_ff80;
    const TO_SETUP_AT: usize = LARGE_AT + 0x99;
    const TO_SETUP: [u8; 6] = [0x0f, 0x8f, 0x2e, 0x0f, 0x00, 0x00]; // jg
    // SAFETY: inside the image, whose code nothing runs yet; then the function with no triangles.
    unsafe {
        for (at, guard) in [(0x55d_b8cc, 0xffff_ffffu32), (0x55d_b934, 0x8000_0000)] {
            let [a, b, c, d] = guard.to_le_bytes();
            let set = [0xc7, 0x01, a, b, c, d, 0xc3]; // mov dword ptr [rcx], guard; ret
            base.add(at).copy_from_nonoverlapping(set.as_ptr(), set.len());
        }
        let jump = base.add(TO_SETUP_AT);
        assert_eq!(std::slice::from_raw_parts(jump, 6), TO_SETUP, "another build");
        jump.copy_from_nonoverlapping([0x90, 0xe9].as_ptr(), 2);
        std::mem::transmute::<usize, Large>(base as usize + LARGE_AT)(
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
            &[0.0; 4],
        );
        assert_eq!(base.add(GUARD_AT).cast::<u32>().read(), 0x8000_0000, "the table is there");
        jump.copy_from_nonoverlapping(TO_SETUP.as_ptr(), 2);
    }
    Some(base as usize)
}

struct Scene {
    graph: Graph,
    verts: Vec<[f32; 4]>,
    indices: Vec<u8>,
}

/// `boxes` boxes that stand about in front of the camera, each its own 8 corners and 12 triangles: what a title gives
/// such a search.
fn boxes(rng: &mut Rng, boxes: usize, flags: u32) -> Scene {
    let (graph, _, _) = random_mesh(rng, 3, flags, 1.0);
    let (mut verts, mut indices) = (Vec::new(), Vec::new());
    const SIDES: [u8; 36] = [
        0, 1, 3, 0, 3, 2, 4, 6, 7, 4, 7, 5, 0, 4, 5, 0, 5, 1, 2, 3, 7, 2, 7, 6, 0, 2, 6, 0, 6, 4, 1, 5, 7, 1, 7, 3,
    ];
    for _ in 0..boxes {
        let at = [rng.within(-2.5, 2.5), rng.within(-2.0, 2.0), rng.within(1.0, 9.0)];
        let half = [rng.within(0.05, 0.9), rng.within(0.05, 0.9), rng.within(0.05, 0.9)];
        let first = verts.len() as u8;
        for corner in 0..8 {
            let side = |axis: usize| if corner >> axis & 1 == 1 { half[axis] } else { -half[axis] };
            verts.push([at[0] + side(0), at[1] + side(1), at[2] + side(2), 1.0]);
        }
        indices.extend(SIDES.map(|i| first + i));
    }
    Scene { graph, verts, indices }
}

fn run(mesh: Mesh, scene: &Scene, graph: &mut Graph) {
    // SAFETY: the object has the title's layout, and the counts are the slices' own.
    unsafe {
        mesh(
            graph.at(),
            scene.verts.as_ptr(),
            scene.indices.as_ptr(),
            scene.indices.len() as i32,
            scene.verts.len() as i32,
            0,
        );
    }
}

/// What the title reads of the object: the triangles only up to their count.
fn read(graph: &Graph) -> (Vec<i32>, Vec<u32>, Vec<Vec<u16>>) {
    let (counts, mut triangles, lists) = graph.read();
    triangles.truncate(*counts.last().unwrap() as usize * 16);
    (counts, triangles, lists)
}

fn scenes(rng: &mut Rng, many: usize) -> Vec<Scene> {
    (0..many)
        .map(|round| match round % 4 {
            0 | 1 => boxes(rng, 1 + round / 4 % 6, round as u32 / 8 % 8),
            _ => {
                let corners = [8, 24, 60, 255][round / 4 % 4];
                let spread = [2.5, 0.6, 0.12][round / 16 % 3];
                let (graph, verts, indices) = random_mesh(rng, corners, round as u32 / 8 % 8, spread);
                Scene { graph, verts, indices }
            }
        })
        .collect()
}

#[test]
#[ignore = "needs WINMAC_GAME_EXE"]
fn the_same_as_the_titles_own_functions() {
    let Some(base) = image().filter(|_| can_run()) else { return };
    // SAFETY: the title's functions, compared by their first bytes, with the signatures ours have.
    let (theirs, their_large) =
        unsafe { (std::mem::transmute::<usize, Mesh>(base + MESH_AT), std::mem::transmute::<usize, Large>(base + LARGE_AT)) };
    let mut rng = Rng(0x71_71E5_0B0E_2026);
    let (mut triangles, mut covered, mut differ) = (0, 0, 0);
    for (round, scene) in scenes(&mut rng, 4000).iter().enumerate() {
        let (mut a, mut b) = (scene.graph.clone(), scene.graph.clone());
        // Three times into one object, so that it does not start empty.
        for _ in 0..3 {
            run(theirs, scene, &mut a);
            run(mesh_entry, scene, &mut b);
        }
        let (wanted, got) = (read(&a), read(&b));
        assert!(wanted == got, "round {round}");
        triangles += wanted.0.last().unwrap();
        let (counts, data, lists) = wanted;
        for (tile, list) in lists.iter().enumerate() {
            let origin = [(tile % 4 * 32) as f32, (tile / 4 * 24) as f32, 0.0, 0.0];
            let (mut a, mut b) = (vec![0.0f32; DEPTHS], vec![0.0f32; DEPTHS]);
            // SAFETY: the list, the triangles it names, and a tile's depth.
            unsafe {
                their_large(list.as_ptr(), counts[tile], data.as_ptr().cast(), a.as_mut_ptr(), &origin);
                large_entry(list.as_ptr(), counts[tile], data.as_ptr().cast(), b.as_mut_ptr(), &origin);
            }
            for (i, (x, y)) in a.iter().zip(&b).enumerate().filter(|(_, (x, y))| x.to_bits() != y.to_bits()) {
                differ += 1;
                if differ <= 12 {
                    println!("round {round}, tile {tile}, sample {i}: the title's {x:e} ({:#x}), ours {y:e} ({:#x})", x.to_bits(), y.to_bits());
                }
            }
            covered += a.iter().filter(|&&d| d > 0.0).count();
        }
    }
    println!("4000 meshes the same: {triangles} triangles in, {covered} samples covered, {differ} of them not the same");
    assert_eq!(differ, 0);
    assert!(triangles > 50_000 && covered > 1_000_000);
}

/// The median time of `one` and of `other`, each run for about `block` at a time, in turns.
fn in_turns(block: Duration, mut one: impl FnMut(), mut other: impl FnMut()) -> [f64; 2] {
    let time = |f: &mut dyn FnMut(), times: u32| {
        let at = Instant::now();
        (0..times).for_each(|_| f());
        at.elapsed().as_secs_f64() / f64::from(times)
    };
    time(&mut one, 200);
    time(&mut other, 200);
    let times = (block.as_secs_f64() / time(&mut one, 50)).max(1.0) as u32;
    let mut took = [Vec::new(), Vec::new()];
    for round in 0..120 {
        for turn in [round % 2, 1 - round % 2] {
            let t = if turn == 0 { time(&mut one, times) } else { time(&mut other, times) };
            took[turn].push(t);
        }
    }
    took.map(|mut t| {
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    })
}

#[test]
#[ignore = "a measurement; needs WINMAC_GAME_EXE"]
fn how_long_both_take() {
    let Some(base) = image().filter(|_| can_run()) else { return };
    // SAFETY: as above.
    let (theirs, their_large) =
        unsafe { (std::mem::transmute::<usize, Mesh>(base + MESH_AT), std::mem::transmute::<usize, Large>(base + LARGE_AT)) };
    let mut rng = Rng(0x71_3E00_0B0E_2026);
    for (what, scenes) in [
        ("one box a mesh (12 triangles)", (0..64).map(|_| boxes(&mut rng, 1, 7)).collect::<Vec<_>>()),
        ("six boxes a mesh (72 triangles)", (0..32).map(|_| boxes(&mut rng, 6, 7)).collect()),
        ("60 corners at random, 96 small triangles", (0..32)
            .map(|_| {
                let (graph, verts, indices) = random_mesh(&mut rng, 60, 7, 0.12);
                Scene { graph, verts, indices }
            })
            .collect()),
    ] {
        let mut graphs: Vec<Graph> = scenes.iter().map(|s| s.graph.clone()).collect();
        let empty: Vec<Vec<u32>> = scenes.iter().map(|s| s.graph.0[..GRAPH_TILE_LISTS_OFF / 4].to_vec()).collect();
        let graphs = std::cell::RefCell::new(&mut graphs);
        let all = |mesh: Mesh| {
            for ((scene, graph), empty) in scenes.iter().zip(graphs.borrow_mut().iter_mut()).zip(&empty) {
                graph.0[..empty.len()].copy_from_slice(empty);
                run(mesh, scene, graph);
            }
        };
        let [a, b] = in_turns(Duration::from_millis(4), || all(theirs), || all(mesh_entry));
        let n = scenes.len() as f64;
        println!("{what}: the title's {:.0} ns a mesh, ours {:.0} ns ({:+.1} %)", a / n * 1e9, b / n * 1e9, (b / a - 1.0) * 100.0);
    }
    // The large triangles of whole tiles.
    let mut graph = boxes(&mut rng, 1, 0).graph;
    for _ in 0..12 {
        let scene = boxes(&mut rng, 6, 0);
        run(mesh_entry, &scene, &mut graph);
    }
    let (counts, data, lists) = read(&graph);
    let depth = std::cell::RefCell::new(vec![0.0f32; DEPTHS]);
    let all = |large: Large| {
        for (tile, list) in lists.iter().enumerate() {
            let origin = [(tile % 4 * 32) as f32, (tile / 4 * 24) as f32, 0.0, 0.0];
            // SAFETY: as above.
            unsafe { large(list.as_ptr(), counts[tile], data.as_ptr().cast(), depth.borrow_mut().as_mut_ptr(), &origin) };
        }
    };
    let [a, b] = in_turns(Duration::from_millis(4), || all(their_large), || all(large_entry));
    let n = counts[..TILES].iter().sum::<i32>();
    println!("{n} large triangles in 12 tiles: the title's {:.1} us, ours {:.1} us ({:+.1} %)", a * 1e6, b * 1e6, (b / a - 1.0) * 100.0);
}
