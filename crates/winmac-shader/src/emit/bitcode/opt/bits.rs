//! [`BITS`](super::BITS): integers whose bits nobody reads, and checks that always come out the same.
//!
//! - [`Module::drop_unread_bits`]: per value, which of its bits something with an effect can depend on. One of which
//!   none does is 0 instead. A ray query's result is written the way the console packs it, with the geometry's number
//!   above the low byte: where the title only looks at the low byte, the number was still read after every ray.
//! - [`Module::settle_ranges`]: per value and block, the smallest and largest it can be there, from constants, the
//!   thread numbers and the comparisons with constants that hold on every way to the block. A comparison both of whose
//!   sides leave one outcome is that outcome; a mask or minimum that changes nothing goes.
//!
//! Exact: every rule holds for all 2^32 values, wrapping included, and what is not known is every value.

use std::collections::HashMap;

use super::super::{Bin, Cast, Module, Op, Term, TypeDef, V, for_each_operand, pred, successors};
use super::{Tree, map_operands, mask, opposite};

/// The smallest and largest a 32-bit value can be, unsigned.
type Range = (u64, u64);
const TOP: u64 = u32::MAX as u64;
const ANY: Range = (0, TOP);
/// How far back a value is followed.
const DEEP: u32 = 24;

impl Module {
    fn bits_of(&self, v: V) -> Option<u32> {
        self.int_bits(self.type_of(v))
    }

    fn unsigned(&self, v: V) -> Option<u64> {
        let bits = self.bits_of(v)?;
        Some(self.int_value(v)? as u64 & mask(bits))
    }

    /// Reads `to[i]` wherever instruction `i` is read.
    fn read_instead(&mut self, to: &[Option<V>]) {
        let f = |v: V| super::resolve(to, v);
        for inst in &mut self.insts {
            map_operands(&mut inst.op, f);
        }
        for b in &mut self.blocks {
            if let Some(Term::CondBr(c, ..)) = &mut b.term {
                *c = f(*c);
            }
        }
    }

    /// Returns whether a value went.
    pub(super) fn drop_unread_bits(&mut self) -> bool {
        let reached = self.reached();
        let mut read = vec![0u64; self.insts.len()];
        // On the list since its bits grew; an instruction with an effect once more, for its operands.
        let mut work: Vec<u32> = Vec::new();
        let mut kept = vec![false; self.insts.len()];
        let add = |read: &mut Vec<u64>, work: &mut Vec<u32>, v: V, bits: u64| {
            if let V::Inst(i) = v
                && read[i as usize] | bits != read[i as usize]
            {
                read[i as usize] |= bits;
                work.push(i);
            }
        };
        for (blk, _) in self.blocks.iter().zip(&reached).filter(|x| *x.1) {
            for &i in blk.body.iter().filter(|&&i| self.rooted(i)) {
                kept[i as usize] = true;
                work.push(i);
            }
            if let Some(Term::CondBr(c, ..)) = blk.term {
                add(&mut read, &mut work, c, !0);
            }
        }
        while let Some(i) = work.pop() {
            let inst = &self.insts[i as usize];
            let bits = match self.types[inst.ty.0 as usize] {
                TypeDef::Int(n) if !kept[i as usize] => read[i as usize] & mask(n),
                _ => !0,
            };
            if bits == 0 {
                continue;
            }
            let width = self.bits_of(V::Inst(i)).unwrap_or(64);
            // Up to the highest bit read: what a carry comes from.
            let below = mask(64 - bits.leading_zeros());
            let shift = |v: V| self.unsigned(v).filter(|&s| s < u64::from(width)).map(|s| s as u32);
            match &inst.op {
                &Op::Bin(Bin::And, x, y) => {
                    add(&mut read, &mut work, x, bits & self.unsigned(y).unwrap_or(!0));
                    add(&mut read, &mut work, y, bits & self.unsigned(x).unwrap_or(!0));
                }
                &Op::Bin(Bin::Or, x, y) => {
                    add(&mut read, &mut work, x, bits & !self.unsigned(y).unwrap_or(0));
                    add(&mut read, &mut work, y, bits & !self.unsigned(x).unwrap_or(0));
                }
                &Op::Bin(Bin::Xor, x, y) => {
                    add(&mut read, &mut work, x, bits);
                    add(&mut read, &mut work, y, bits);
                }
                &Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, x, y) if self.bits_of(x).is_some() => {
                    add(&mut read, &mut work, x, below);
                    add(&mut read, &mut work, y, below);
                }
                &Op::Bin(kind @ (Bin::Shl | Bin::LShr | Bin::AShr), x, y) if shift(y).is_some() => {
                    let s = shift(y).expect("just asked");
                    let from = match kind {
                        Bin::Shl => bits >> s,
                        Bin::LShr => bits << s & mask(width),
                        // The bits shifted in are the sign.
                        _ => {
                            let sign = bits & !(mask(width) >> s) != 0;
                            (bits << s | u64::from(sign) << (width - 1)) & mask(width)
                        }
                    };
                    add(&mut read, &mut work, x, from);
                }
                &Op::Cast(kind @ (Cast::Trunc | Cast::ZExt | Cast::SExt), x) => {
                    let n = self.bits_of(x).unwrap_or(64);
                    let sign = kind == Cast::SExt && bits & !mask(n) != 0;
                    add(&mut read, &mut work, x, bits & mask(n) | u64::from(sign) << (n - 1));
                }
                &Op::Select(c, x, y) => {
                    add(&mut read, &mut work, c, !0);
                    add(&mut read, &mut work, x, bits);
                    add(&mut read, &mut work, y, bits);
                }
                Op::Phi(from) => from.iter().for_each(|x| add(&mut read, &mut work, x.0, bits)),
                op => for_each_operand(op, |v| add(&mut read, &mut work, v, !0)),
            }
        }
        // Something reads it, and none of its bits.
        let mut named = vec![false; self.insts.len()];
        for b in (0..self.blocks.len()).filter(|&b| reached[b]) {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                // What reads it is itself read or has an effect: the rest is dead code.
                if kept[i as usize] || read[i as usize] != 0 {
                    for_each_operand(&self.insts[i as usize].op, |v| {
                        if let V::Inst(j) = v {
                            named[j as usize] = true;
                        }
                    });
                }
            }
        }
        let mut to = vec![None; self.insts.len()];
        for i in 0..self.insts.len() {
            let ty = self.insts[i].ty;
            if let TypeDef::Int(n) = self.types[ty.0 as usize]
                && named[i]
                && read[i] & mask(n) == 0
            {
                to[i] = Some(self.int_const(ty, 0));
            }
        }
        if to.iter().all(Option::is_none) {
            return false;
        }
        self.read_instead(&to);
        true
    }

    /// Returns whether a value was settled.
    pub(super) fn settle_ranges(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let mut to: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut outcomes = Vec::new();
        {
            let mut r = Ranges::new(self, &tree);
            for &b in &tree.order {
                for &i in &self.blocks[b].body {
                    match self.insts[i as usize].op {
                        Op::Cmp(p, x, y) if p >= pred::EQ && self.bits_of(x) == Some(32) => {
                            if let Some(yes) = outcome(p, r.at(x, b, 0), r.at(y, b, 0)) {
                                outcomes.push((i, yes));
                            }
                        }
                        Op::Bin(Bin::And, x, y) if self.bits_of(x) == Some(32) => {
                            for (x, y) in [(x, y), (y, x)] {
                                // The mask has every bit up to the highest the value can have.
                                if let Some(m) = self.unsigned(y)
                                    && self.unsigned(x).is_none()
                                    && r.at(x, b, 0).1 <= mask(m.trailing_ones())
                                {
                                    to[i as usize] = Some(x);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        for (i, yes) in outcomes {
            to[i as usize] = Some(self.bool(yes));
        }
        if to.iter().all(Option::is_none) {
            return false;
        }
        self.read_instead(&to);
        true
    }
}

/// What the comparison gives for every pair of values in the ranges, if it is one thing.
fn outcome(p: u8, x: Range, y: Range) -> Option<bool> {
    let either = |yes: bool, no: bool| if yes { Some(true) } else { no.then_some(false) };
    let unsigned = |p: u8| match p {
        pred::EQ => either(x == y && x.0 == x.1, x.1 < y.0 || y.1 < x.0),
        pred::IULT => either(x.1 < y.0, x.0 >= y.1),
        pred::IULE => either(x.1 <= y.0, x.0 > y.1),
        _ => None,
    };
    // No sign bit on either side: the signed order is the unsigned one.
    let p = match p {
        pred::SGT | pred::SGE | pred::SLT | pred::SLE if x.1.max(y.1) > TOP >> 1 => return None,
        pred::SGT => pred::IUGT,
        pred::SGE => pred::IUGE,
        pred::SLT => pred::IULT,
        pred::SLE => pred::IULE,
        p => p,
    };
    match p {
        pred::NE | pred::IUGT | pred::IUGE => unsigned(opposite(p)).map(|yes| !yes),
        p => unsigned(p),
    }
}

fn both(x: Range, y: Range) -> Range {
    let r = (x.0.max(y.0), x.1.min(y.1));
    // Nothing gets there: any answer is right, the plain one is kept.
    if r.0 > r.1 { x } else { r }
}

struct Ranges<'a> {
    m: &'a Module,
    /// Per block: the one that dominates it.
    over: Vec<usize>,
    /// Per block with one way in: what the branch there says of values.
    says: Vec<Vec<(V, Range)>>,
    /// Per join: its block.
    home: HashMap<u32, usize>,
    known: HashMap<(V, usize), Range>,
    /// Look-ups left, so that a large program ends too.
    left: u32,
}

impl<'a> Ranges<'a> {
    fn new(m: &'a Module, tree: &Tree) -> Self {
        let mut over = vec![usize::MAX; m.blocks.len()];
        let mut says = vec![Vec::new(); m.blocks.len()];
        for &b in &tree.order {
            for &c in &tree.children[b] {
                over[c] = b;
            }
            if let [p] = tree.preds[b][..] {
                says[b] = edge(m, p, b);
            }
        }
        let home = m.blocks.iter().enumerate().flat_map(|(b, blk)| blk.phis.iter().map(move |&i| (i, b))).collect();
        Self { m, over, says, home, known: HashMap::new(), left: 1 << 21 }
    }

    fn at(&mut self, v: V, b: usize, depth: u32) -> Range {
        if self.m.bits_of(v) != Some(32) {
            return ANY;
        }
        if let Some(x) = self.m.unsigned(v) {
            return (x, x);
        }
        if !matches!(v, V::Inst(_)) || depth >= DEEP || self.left == 0 {
            return ANY;
        }
        if let Some(&r) = self.known.get(&(v, b)) {
            return r;
        }
        self.left -= 1;
        // A loop back to itself while this is worked out: every value.
        self.known.insert((v, b), ANY);
        let mut r = self.made(v, b, depth + 1);
        let mut c = b;
        while c != usize::MAX {
            for &(w, s) in &self.says[c] {
                if w == v {
                    r = both(r, s);
                }
            }
            c = self.over[c];
        }
        self.known.insert((v, b), r);
        r
    }

    /// From what `v` is made of, in block `b` (its operands dominate it, so they are the ones it was made from).
    fn made(&mut self, v: V, b: usize, depth: u32) -> Range {
        let m = self.m;
        let V::Inst(i) = v else { return ANY };
        let any = |r: Range| if r.1 > TOP { ANY } else { r };
        match &m.insts[i as usize].op {
            Op::Phi(from) => {
                let Some(&home) = self.home.get(&i) else { return ANY };
                let mut r: Option<Range> = None;
                for &(x, p) in from {
                    let mut y = self.at(x, p, depth);
                    for (w, s) in edge(m, p, home) {
                        if w == x {
                            y = both(y, s);
                        }
                    }
                    r = Some(r.map_or(y, |r| (r.0.min(y.0), r.1.max(y.1))));
                    if r == Some(ANY) {
                        break;
                    }
                }
                r.unwrap_or(ANY)
            }
            &Op::Select(_, x, y) => {
                let (x, y) = (self.at(x, b, depth), self.at(y, b, depth));
                (x.0.min(y.0), x.1.max(y.1))
            }
            &Op::Cast(Cast::ZExt, x) => (0, mask(m.bits_of(x).unwrap_or(32).min(32))),
            &Op::Bin(kind, x, y) => {
                let (x, y) = (self.at(x, b, depth), self.at(y, b, depth));
                let one = (y.0 == y.1).then_some(y.0);
                match kind {
                    Bin::Add => match (x.0 + y.0, x.1 + y.1) {
                        // Every sum wraps, or none does.
                        (lo, hi) if lo > TOP => (lo - TOP - 1, hi - TOP - 1),
                        r => any(r),
                    },
                    Bin::Sub if x.0 >= y.1 => (x.0 - y.1, x.1 - y.0),
                    Bin::Mul => any((x.0 * y.0, x.1 * y.1)),
                    Bin::And => (0, x.1.min(y.1)),
                    Bin::Or => (x.0.max(y.0), mask(64 - (x.1 | y.1).leading_zeros())),
                    Bin::Xor => (0, mask(64 - (x.1 | y.1).leading_zeros())),
                    Bin::Shl => match one {
                        Some(s) if s < 32 => any((x.0 << s, x.1 << s)),
                        _ => ANY,
                    },
                    Bin::LShr => match one {
                        Some(s) if s < 32 => (x.0 >> s, x.1 >> s),
                        _ => (0, x.1),
                    },
                    Bin::UDiv => match one {
                        Some(d) if d > 0 => (x.0 / d, x.1 / d),
                        _ => ANY,
                    },
                    Bin::URem => match one {
                        Some(d) if d > 0 => (0, x.1.min(d - 1)),
                        _ => ANY,
                    },
                    _ => ANY,
                }
            }
            Op::Call(f, args) => {
                let code = args.first().and_then(|&c| m.unsigned(c));
                match (m.funcs[*f as usize].name.as_str(), code, &args[..]) {
                    ("dx.op.threadIdInGroup.i32", Some(95), &[_, axis]) => {
                        let size = m.lds_shape.and_then(|(t, _)| Some(*t.get(m.unsigned(axis)? as usize)?));
                        size.filter(|&n| n > 0).map_or(ANY, |n| (0, u64::from(n) - 1))
                    }
                    ("dx.op.binary.i32", Some(40), &[_, x, y]) => {
                        let (x, y) = (self.at(x, b, depth), self.at(y, b, depth));
                        (x.0.min(y.0), x.1.min(y.1))
                    }
                    ("dx.op.binary.i32", Some(39), &[_, x, y]) => {
                        let (x, y) = (self.at(x, b, depth), self.at(y, b, depth));
                        (x.0.max(y.0), x.1.max(y.1))
                    }
                    // CountBits.
                    ("dx.op.unaryBits.i32", Some(31), _) => (0, 32),
                    _ => ANY,
                }
            }
            _ => ANY,
        }
    }
}

/// What holds of values where `p` goes on to `b`.
fn edge(m: &Module, p: usize, b: usize) -> Vec<(V, Range)> {
    let mut out = Vec::new();
    if let Some(Term::CondBr(c, yes, no)) = m.blocks[p].term
        && yes != no
        && successors(m.blocks[p].term).iter().any(|&s| s == b)
    {
        learn(m, c, yes == b, 0, &mut out);
    }
    out
}

fn learn(m: &Module, c: V, holds: bool, depth: u32, out: &mut Vec<(V, Range)>) {
    let V::Inst(i) = c else { return };
    match m.insts[i as usize].op {
        Op::Bin(Bin::And, x, y) if holds && depth < 16 => {
            learn(m, x, true, depth + 1, out);
            learn(m, y, true, depth + 1, out);
        }
        Op::Bin(Bin::Or, x, y) if !holds && depth < 16 => {
            learn(m, x, false, depth + 1, out);
            learn(m, y, false, depth + 1, out);
        }
        Op::Bin(Bin::Xor, x, y) if depth < 16 => {
            for (x, y) in [(x, y), (y, x)] {
                if let Some(flip) = m.unsigned(y) {
                    learn(m, x, holds != (flip == 1), depth + 1, out);
                }
            }
        }
        Op::Cmp(p, x, y) if p >= pred::EQ && m.bits_of(x) == Some(32) => {
            let p = if holds { p } else { opposite(p) };
            let (x, p, n) = match (m.unsigned(x), m.unsigned(y)) {
                (None, Some(n)) => (x, p, n),
                (Some(n), None) => {
                    let turned = match p {
                        pred::IULT => pred::IUGT,
                        pred::IUGT => pred::IULT,
                        pred::IULE => pred::IUGE,
                        pred::IUGE => pred::IULE,
                        pred::EQ | pred::NE => p,
                        _ => return,
                    };
                    (y, turned, n)
                }
                _ => return,
            };
            let half = TOP >> 1;
            let r = match p {
                pred::EQ => (n, n),
                pred::NE if n == 0 => (1, TOP),
                pred::NE if n == TOP => (0, TOP - 1),
                pred::IULT if n > 0 => (0, n - 1),
                pred::IULE => (0, n),
                pred::IUGT if n < TOP => (n + 1, TOP),
                pred::IUGE => (n, TOP),
                pred::SGE if n <= half => (n, half),
                pred::SGT if n < half => (n + 1, half),
                pred::SGT if n == TOP => (0, half),
                _ => return,
            };
            out.push((x, r));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Attr;
    use super::*;

    /// A value nothing is known of, and a call with an effect that reads one.
    fn module() -> (Module, usize, u32, V) {
        let mut m = Module::default();
        let b = m.new_block();
        let i32t = m.int(32);
        let ty = m.func_ty(i32t, vec![i32t]);
        let out = m.function("out", ty, None, false);
        let from = m.function("dx.op.input.i32", ty, Some(Attr::ReadNone), false);
        let zero = m.i32(0);
        let x = m.call(b, from, vec![zero]);
        let V::Func(out) = out else { unreachable!() };
        (m, b, out, x)
    }

    fn sent(m: &Module, out: u32) -> Vec<V> {
        let calls = m.blocks.iter().flat_map(|b| &b.body).filter_map(|&i| match &m.insts[i as usize].op {
            Op::Call(f, args) if *f == out => Some(args[0]),
            _ => None,
        });
        calls.collect()
    }

    /// `x << 8 | 1`, of which the low `keep` is read.
    #[test]
    fn a_value_above_the_bits_read_goes() {
        for (keep, gone) in [(0xFF, true), (0x1FF, false)] {
            let (mut m, b, out, x) = module();
            let (eight, one, keep) = (m.i32(8), m.i32(1), m.i32(keep));
            let high = m.bin(b, Bin::Shl, x, eight);
            let all = m.bin(b, Bin::Or, high, one);
            let low = m.bin(b, Bin::And, all, keep);
            m.call(b, V::Func(out), vec![low]);
            m.terminate(b, Term::Ret);
            assert_eq!(m.drop_unread_bits(), gone);
        }
    }

    /// A carry and a sign come from bits further down and at the top.
    #[test]
    fn carries_and_signs_count_as_read() {
        for kind in [Bin::Add, Bin::Sub, Bin::Mul, Bin::AShr] {
            let (mut m, b, out, x) = module();
            let (low, four, top) = (m.i32(if kind == Bin::AShr { 0x8000_0000 } else { 1 }), m.i32(4), m.i32(0x8000_0000));
            let x = m.bin(b, Bin::And, x, low);
            let y = m.bin(b, kind, x, four);
            let y = m.bin(b, Bin::And, y, top);
            m.call(b, V::Func(out), vec![y]);
            m.terminate(b, Term::Ret);
            assert!(!m.drop_unread_bits(), "{kind:?}");
        }
    }

    /// Behind `x < 10`: `x + 5 < 15` holds, `x + 5 < 14` is open, and so is all of it where the sum may wrap.
    #[test]
    fn a_check_behind_a_branch_is_settled() {
        for (add, limit, settled) in [(5, 15, true), (5, 14, false), (u32::MAX, 15, false)] {
            let (mut m, b, out, x) = module();
            let (yes, no) = (m.new_block(), m.new_block());
            let (ten, add, limit) = (m.i32(10), m.i32(add), m.i32(limit));
            let c = m.cmp(b, pred::IULT, x, ten);
            m.terminate(b, Term::CondBr(c, yes, no));
            let sum = m.bin(yes, Bin::Add, x, add);
            let inside = m.cmp(yes, pred::IULT, sum, limit);
            let (one, zero) = (m.i32(1), m.i32(0));
            let r = m.select(yes, inside, one, zero);
            m.call(yes, V::Func(out), vec![r]);
            m.terminate(yes, Term::Br(no));
            m.terminate(no, Term::Ret);
            assert_eq!(m.settle_ranges(), settled, "{add:?} {limit:?}");
            let V::Inst(r) = sent(&m, out)[0] else { unreachable!() };
            let Op::Select(c, ..) = m.insts[r as usize].op else { unreachable!() };
            assert_eq!(m.unsigned(c), settled.then_some(1));
        }
    }

    /// Every outcome given is the one of all pairs, for small ranges and at both ends.
    #[test]
    fn outcomes_hold_for_every_pair() {
        let near = [0, 1, 2, 3, TOP / 2, TOP / 2 + 1, TOP - 1, TOP];
        for p in pred::EQ..=pred::SLE {
            for (i, &a) in near.iter().enumerate() {
                for &b in &near[i..] {
                    for (j, &c) in near.iter().enumerate() {
                        for &d in &near[j..] {
                            let Some(want) = outcome(p, (a, b), (c, d)) else { continue };
                            for &x in near.iter().filter(|&&x| a <= x && x <= b) {
                                for &y in near.iter().filter(|&&y| c <= y && y <= d) {
                                    let (s, t) = (x as u32 as i32, y as u32 as i32);
                                    let got = match p {
                                        pred::EQ => x == y,
                                        pred::NE => x != y,
                                        pred::IUGT => x > y,
                                        pred::IUGE => x >= y,
                                        pred::IULT => x < y,
                                        pred::IULE => x <= y,
                                        pred::SGT => s > t,
                                        pred::SGE => s >= t,
                                        pred::SLT => s < t,
                                        _ => s <= t,
                                    };
                                    assert_eq!(got, want, "{p}: {x} {y} in {a}..{b} {c}..{d}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
