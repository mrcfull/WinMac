//! `clean::CUBE_DIRECT`: a cube sample whose face, s and t are worked out of one direction is given that direction, and
//! every other one keeps `Lower::cube_direction`. Synthetic GFX10 programs, lowered with and without the switch.

use super::shader::CleanScope;
use super::{clean, lower};
use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const CUBEID: u32 = 0x144;
const CUBESC: u32 = 0x145;
const CUBETC: u32 = 0x146;
const CUBEMA: u32 = 0x147;
const MAD: u32 = 0x141;
const RCP: u32 = 0x180 + 0x2A;
const LITERAL: u32 = 255;

const fn v(reg: u32) -> u32 {
    256 + reg
}

/// VOP3 `op vdst, a, b, c` with the first operand's absolute value and the operands' signs.
fn vop3(op: u32, dst: u32, [a, b, c]: [u32; 3], abs: u32, neg: u32) -> [u32; 2] {
    [0x35 << 26 | op << 16 | abs << 8 | dst, a | b << 9 | c << 18 | neg << 29]
}

const fn s_load(count_log2: u32, dst: u32, base: u32) -> [u32; 2] {
    [0x3D << 26 | count_log2 << 18 | dst << 6 | base >> 1, 125 << 25]
}

/// What differs from the console's own sequence.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Twist {
    None,
    /// t is another direction's.
    OtherT,
    /// The face is that of -d.
    OtherFace,
    /// The major axis with its sign.
    SignedAxis,
    /// 1.0 is added, not 1.5.
    Addend,
    /// s is negated.
    Negated,
}

/// s0..s5: two directions; s6: the table of a cube view and a texture UAV; s8: a sampler's.
fn program(twist: Twist) -> NativeProgram {
    let mut w = vec![0xBE80_0000 | 7 << 16 | 0x03 << 8 | 0x80, 0xBE80_0000 | 9 << 16 | 0x03 << 8 | 0x80];
    w.extend(s_load(3, 16, 6));
    let mut uav = s_load(3, 24, 6);
    uav[1] |= 32;
    w.extend(uav);
    w.extend(s_load(2, 32, 8));
    for k in 0..6 {
        w.push(0x7E00_0000 | k << 17 | 1 << 9 | k); // v_mov_b32 vk, sk
    }
    let d = [v(0), v(1), v(2)];
    let e = [v(3), v(4), v(5)];
    w.extend(vop3(CUBEID, 10, d, 0, if twist == Twist::OtherFace { 7 } else { 0 }));
    w.extend(vop3(CUBESC, 11, d, 0, 0));
    w.extend(vop3(CUBETC, 12, if twist == Twist::OtherT { e } else { d }, 0, 0));
    w.extend(vop3(CUBEMA, 13, d, 0, 0));
    w.extend(vop3(RCP, 14, [v(13), 0, 0], u32::from(twist != Twist::SignedAxis), 0));
    let add = if twist == Twist::Addend { 1.0f32 } else { 1.5 }.to_bits();
    w.extend(vop3(MAD, 8, [v(11), v(14), LITERAL], 0, u32::from(twist == Twist::Negated)));
    w.push(add);
    w.extend(vop3(MAD, 9, [v(14), v(12), LITERAL], 0, 0));
    w.push(add);
    // image_sample_lz v[0:3], v[8:10], s[16:23], s[32:35] dmask:15 dim:cube
    let mimg = |op: u32, dim: u32, unorm: u32, sampler: u32, resource: u32, addr: u32| {
        [0x3C << 26 | op << 18 | unorm << 12 | 15 << 8 | dim << 3, sampler >> 2 << 21 | resource >> 2 << 16 | addr]
    };
    w.extend(mimg(0x27, 3, 0, 32, 16, 8));
    w.push(0x7E00_0000 | 6 << 17 | 1 << 9 | 128);
    w.push(0x7E00_0000 | 7 << 17 | 1 << 9 | 128);
    w.extend(mimg(0x08, 1, 1, 0, 24, 6)); // image_store v[0:3], v[6:7], s[24:31]
    w.push(0xBF81_0000);
    let table = |user_data, slot| RootParam {
        root: RootType::Table,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot,
    };
    let used = |kind, table_offset_dwords, dwords, user_data, slot| UsedResource {
        kind,
        root: RootType::Table,
        table_offset_dwords,
        lower_bound: 0,
        stride: 0,
        dwords,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 6, base_register: 0, user_data: 0, slot: 0 },
            table(6, 1),
            table(8, 2),
        ],
        used: vec![
            used(ResourceType::Srv, 0, 8, 6, 1),
            used(ResourceType::Uav, 8, 8, 6, 1),
            used(ResourceType::Sampler, 0, 4, 8, 2),
        ],
        io: StageIo::Cs(ComputeIo { rsrc2: 10 << 1, threads: [1, 1, 1] }),
        code: w.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(twist: Twist) -> Vec<u8> {
    let native = &program(twist);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    lower::lower(&lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        atomic_locks: false,
        halves_local: Default::default(),
        mac: Default::default(),
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        view_marks: false,
    })
    .expect("lower")
    .dxil
}

#[test]
fn a_cube_sample_of_one_direction_is_given_it() {
    let all = [Twist::None, Twist::OtherT, Twist::OtherFace, Twist::SignedAxis, Twist::Addend, Twist::Negated];
    let off = all.map(lowered);
    let _on = CleanScope::new(clean::CUBE_DIRECT);
    for (twist, off) in all.into_iter().zip(off) {
        let on = lowered(twist);
        if twist == Twist::None {
            assert!(on.len() < off.len(), "the detour is gone: {} bytes, {} before", on.len(), off.len());
        } else {
            assert_eq!(on, off, "{twist:?} is left as it was");
        }
    }
}
