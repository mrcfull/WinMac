//! A cube lookup that is given its direction (`clean::CUBE_DIRECT`). In a file of its own so that `lower.rs` stays under
//! the asset policy's file size limit.

use super::*;

impl<'a> Lower<'a> {
    /// The `v_cubeid_f32` whose three operands are the direction the cube
    /// sample at `site` looks in, when its operands are exactly what the
    /// console works out of one direction d: `face` = `v_cubeid(d)`, `s` and
    /// `t` = `v_cubesc(d)` and `v_cubetc(d)` × 1/|`v_cubema(d)`| + 1.5. The
    /// host's cube sampling takes d itself, of any length, and does that
    /// work in hardware (`clean::CUBE_DIRECT`).
    ///
    /// Every step has to have run in each lane that samples: unguarded, or
    /// under the sample's own guard. (A d of all zeros has no face: which
    /// texel it gives differs, and is no better known with the detour.)
    pub(super) fn cube_source(&self, site: (usize, usize), at: [Option<Value>; 3]) -> Option<&'a Inst> {
        if self.s.clean & super::super::bitcode::opt::CUBE_DIRECT == 0 {
            return None;
        }
        let (s, t, face) = (at[0]?, at[1]?, at[2]?);
        let guard = self.x.st.guards[site.0][site.1];
        let step = |v: Value| -> Option<(&'a Inst, &'a crate::gfx10::Valu)> {
            let (b, i, inst) = self.def_site(v)?;
            let g = self.x.st.guards[b][i];
            let Fields::Valu(w) = &inst.fields else { return None };
            let plain = w.sdwa.is_none() && w.dpp.is_none() && !w.clamp && w.omod == 0 && w.opsel == 0;
            (plain && (g.is_none() || g == guard)).then_some((inst, w))
        };
        // An operand as what it holds: a constant or a value.
        let held = |inst: &Inst, w: &crate::gfx10::Valu, k: usize| -> Option<Result<u32, Value>> {
            let op = *w.src.get(k)?;
            if let Some(x) = scalar_constant(op) {
                return Some(Ok(x));
            }
            match op {
                Operand::Vector { reg, .. } => inst.read(Reg::V(reg)).map(Err),
                Operand::Scalar { code, .. } if code != NULL => inst.read(Reg::S(code)).map(Err),
                _ => None,
            }
        };
        let (id, idw) = step(face)?;
        let direction = |inst: &Inst, w: &crate::gfx10::Valu| -> Option<[(Result<u32, Value>, bool, bool); 3]> {
            let mut d = [(Ok(0), false, false); 3];
            for (k, d) in d.iter_mut().enumerate() {
                *d = (held(inst, w, k)?, w.abs >> k & 1 != 0, w.neg >> k & 1 != 0);
            }
            Some(d)
        };
        if id.name() != "v_cubeid_f32" {
            return None;
        }
        let d = direction(id, idw)?;
        let of = |v: Result<u32, Value>, name: &str| {
            v.err().and_then(step).is_some_and(|(i, w)| i.name() == name && direction(i, w) == Some(d))
        };
        // 1 / |v_cubema(d)|.
        let over = |v: Result<u32, Value>| {
            v.err().and_then(step).is_some_and(|(i, w)| {
                matches!(i.name(), "v_rcp_f32" | "v_rcp_iflag_f32")
                    && w.abs & 1 != 0
                    && w.neg & 1 == 0
                    && held(i, w, 0).is_some_and(|m| of(m, "v_cubema_f32"))
            })
        };
        let coordinate = |v: Value, name: &str| -> bool {
            let Some((i, w)) = step(v) else { return false };
            if w.abs != 0 || w.neg != 0 {
                return false;
            }
            // (a, b, addend) of a × b + addend.
            let (a, b, c) = match i.name() {
                "v_mad_f32" | "v_fma_f32" | "v_madak_f32" | "v_fmaak_f32" => (held(i, w, 0), held(i, w, 1), held(i, w, 2)),
                // The literal is the factor: a × literal + b is never this.
                "v_mac_f32" | "v_fmac_f32" => {
                    let Some(Operand::Vector { reg, .. }) = w.dst else { return false };
                    (held(i, w, 0), held(i, w, 1), i.read(Reg::V(reg)).map(Err))
                }
                _ => return false,
            };
            let (Some(a), Some(b), Some(c)) = (a, b, c) else { return false };
            let c = match c {
                Ok(k) => Some(k),
                Err(v) => self.konst(&HashMap::default(), v),
            };
            c == Some(1.5f32.to_bits()) && (of(a, name) && over(b) || of(b, name) && over(a))
        };
        (coordinate(s, "v_cubesc_f32") && coordinate(t, "v_cubetc_f32")).then_some(id)
    }
}
