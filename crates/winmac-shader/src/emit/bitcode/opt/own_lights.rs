//! Mac ([`super::OWN_LIGHTS`]): a loop over the bits of a wave's masks together becomes one over each lane's own.
//!
//! The title's lighting ORs the light masks of a wave's lanes and walks the bits of the result, the lowest first. A
//! lane whose own mask lacks the bit keeps its values that time round. On the console that lets a scalar register hold
//! the light. A GPU without scalar registers gains nothing by it, and every lane goes round for every light any lane has.
//!
//! Here each lane walks its own mask. It meets its lights in the same order, so each lane computes what it did, if:
//! - a time round for a bit that is not the lane's own changes nothing the lane reads later, and has no effect
//!   (worked out with the membership test known to fail: every value carried round comes back as it was);
//! - the loop has no effect at all and asks the other lanes nothing but which bit is next;
//! - only the last bit ends the loop, and a lane with no bit at all gets the values it went in with;
//! - what it asks of the first lane besides is the same in every lane that asks (it depends on the light alone).
//!
//! A descriptor picked by the light is marked as one that differs between lanes. What does not fit is left alone.
//!
//! Most of these loops do not test the lane's own bit: every lane adds every light of the wave. Which lights share a
//! wave is chance, so the title counts on a light that is missing from a lane's mask giving it nothing (its volume
//! does not reach the lane's cell). [`super::OWN_LIGHTS_ALL`] counts on that too and changes those loops as well; the
//! results are then the same only as far as the title's masks are right.

use std::collections::{HashMap, HashSet};

use super::super::{Bin, Cast, Op, Term, V, for_each_operand, pred, successors};
use super::{Effect, Module, Tree, map_operands};

/// Rounds a mask of 32 bits can take at most.
const ROUNDS: i64 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum User {
    Inst(u32),
    Branch(usize),
}

struct View<'a> {
    m: &'a Module,
    tree: Tree,
    effects: Vec<Effect>,
    at: Vec<usize>,
    users: Vec<Vec<User>>,
}

/// What is taken as known in one time round the loop.
struct Known<'a> {
    v: &'a View<'a>,
    body: &'a HashSet<usize>,
    head: usize,
    bits: &'a HashMap<u32, bool>,
    edges: HashSet<(usize, usize)>,
}

struct Edit {
    reduction: u32,
    own: V,
    first: u32,
    phi: u32,
    tests: Vec<(u32, bool)>,
    /// Reads of the first lane that are the lane's own value too.
    same: Vec<(u32, V)>,
    /// Descriptors the light picks.
    picked: Vec<u32>,
    /// Where lanes without a bit part from the rest, and where they meet again.
    #[cfg(test)]
    ends: (usize, usize),
}

const NOWHERE: usize = usize::MAX;

impl<'a> View<'a> {
    fn new(m: &'a Module) -> Self {
        let tree = m.dominator_tree();
        let mut at = vec![NOWHERE; m.insts.len()];
        let mut users = vec![Vec::new(); m.insts.len()];
        for &b in &tree.order {
            let block = &m.blocks[b];
            for &i in block.phis.iter().chain(&block.body) {
                at[i as usize] = b;
                for_each_operand(&m.insts[i as usize].op, |v| {
                    if let V::Inst(j) = v {
                        users[j as usize].push(User::Inst(i));
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = block.term {
                users[c as usize].push(User::Branch(b));
            }
        }
        for u in &mut users {
            u.sort_by_key(|u| match *u {
                User::Inst(i) => (0, i as usize),
                User::Branch(b) => (1, b),
            });
            u.dedup();
        }
        let effects = m.effects();
        Self { m, tree, effects, at, users }
    }

    fn op(&self, v: V) -> Option<&Op> {
        match v {
            V::Inst(i) => Some(&self.m.insts[i as usize].op),
            _ => None,
        }
    }

    fn call(&self, i: u32) -> Option<(&str, &[V])> {
        match &self.m.insts[i as usize].op {
            Op::Call(f, args) => {
                let name = self.m.funcs[*f as usize].name.as_str();
                Some((name.strip_prefix("dx.op.").unwrap_or(name), args))
            }
            _ => None,
        }
    }

    fn k(&self, v: V) -> Option<i64> {
        self.m.int_value(v)
    }

    fn zero(&self, v: V) -> bool {
        self.k(v) == Some(0)
    }

    /// Nothing in the block but steps without an effect that ask no other lane.
    fn quiet(&self, b: usize) -> bool {
        self.m.blocks[b].body.iter().all(|&i| matches!(self.m.class(&self.effects, i), Effect::Pure | Effect::Reads))
    }

    /// The edges from `from` on over blocks with one way in and one way out that do nothing.
    fn chain(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let mut edges = vec![(from, to)];
        let (mut b, mut n) = (to, 0);
        while self.tree.preds[b].len() == 1 && self.m.blocks[b].phis.is_empty() && self.quiet(b) && n < 16 {
            let Some(Term::Br(next)) = self.m.blocks[b].term else { break };
            edges.push((b, next));
            b = next;
            n += 1;
        }
        edges
    }

    /// Whether `i` is read only to decide branches.
    fn steers(&self, i: u32, depth: u32) -> bool {
        depth < 8
            && self.users[i as usize].iter().all(|u| match *u {
                User::Branch(_) => true,
                User::Inst(j) => {
                    matches!(self.m.insts[j as usize].op, Op::Bin(Bin::And | Bin::Or | Bin::Xor, ..))
                        && self.m.int_bits(self.m.insts[j as usize].ty) == Some(1)
                        && self.steers(j, depth + 1)
                }
            })
    }

    fn incoming(&self, phi: u32, from: usize) -> Option<V> {
        let Op::Phi(inc) = &self.m.insts[phi as usize].op else { return None };
        let mut of = inc.iter().filter(|x| x.1 == from).map(|x| x.0);
        let v = of.next()?;
        of.all(|w| w == v).then_some(v)
    }

    fn find(&self, r: u32, all: bool) -> Option<Edit> {
        let (name, args) = self.call(r)?;
        // WaveActiveBit, the OR.
        if !name.starts_with("waveActiveBit") || args.len() != 3 || self.k(args[2]) != Some(1) {
            return None;
        }
        let own = args[1];
        let mut phi = None;
        let mut test = None;
        for u in &self.users[r as usize] {
            let User::Inst(i) = *u else { return None };
            match self.m.insts[i as usize].op {
                Op::Phi(_) if phi.is_none() => phi = Some(i),
                Op::Cmp(p @ (pred::EQ | pred::NE), a, b) if test.is_none() && (self.zero(a) || self.zero(b)) => {
                    test = Some((i, p == pred::EQ));
                }
                _ => return None,
            }
        }
        let (phi, (test, empty_if)) = (phi?, test?);
        let head = self.at[phi as usize];

        // The loop.
        let latches = self.latches(head);
        let outside: Vec<usize> = self.tree.preds[head].iter().copied().filter(|p| !latches.contains(p)).collect();
        let &[before] = outside.as_slice() else { return None };
        if latches.is_empty() || self.incoming(phi, before)? != V::Inst(r) {
            return None;
        }
        let mut body = HashSet::from([head]);
        let mut work = latches.clone();
        while let Some(b) = work.pop() {
            if body.insert(b) {
                work.extend(&self.tree.preds[b]);
            }
        }
        if body.contains(&before) {
            return None;
        }

        // Which bit is next.
        let &[User::Inst(first)] = self.users[phi as usize].as_slice() else { return None };
        let (name, _) = self.call(first)?;
        if !name.starts_with("waveReadLaneFirst") || self.at[first as usize] != head {
            return None;
        }
        let bc = V::Inst(first);
        let low = self.users[first as usize].iter().find_map(|u| match *u {
            User::Inst(i) if self.call(i).is_some_and(|(n, a)| n.starts_with("unaryBits") && self.k(a[0]) == Some(32)) => Some(i),
            _ => None,
        })?;
        let is_index = |mut v: V| {
            for _ in 0..4 {
                if v == V::Inst(low) {
                    return true;
                }
                match self.op(v) {
                    Some(&Op::Bin(Bin::And, a, b)) if self.k(b) == Some(31) => v = a,
                    Some(&Op::Bin(Bin::And, a, b)) if self.k(a) == Some(31) => v = b,
                    _ => return false,
                }
            }
            false
        };
        let is_bit = |v: V| matches!(self.op(v), Some(&Op::Bin(Bin::Shl, a, b)) if self.k(a) == Some(1) && is_index(b));
        let is_rest = |v: V| match self.op(v) {
            Some(&Op::Bin(Bin::Xor, a, b)) => (a == bc && is_bit(b)) || (b == bc && is_bit(a)),
            Some(&Op::Bin(Bin::And, a, b)) => {
                let without = |v: V| matches!(self.op(v), Some(&Op::Bin(Bin::Xor, x, y))
                    if (is_bit(x) && self.k(y) == Some(-1)) || (is_bit(y) && self.k(x) == Some(-1)));
                (a == bc && without(b)) || (b == bc && without(a))
            }
            _ => false,
        };
        // Per comparison: whether it holds when the bit is the last.
        let mut last: HashMap<u32, bool> = HashMap::new();
        let mut rests = Vec::new();
        for u in &self.users[first as usize] {
            let User::Inst(i) = *u else { return None };
            if i == low {
                continue;
            }
            match self.m.insts[i as usize].op {
                Op::Cmp(p @ (pred::EQ | pred::NE), a, b) if (a == bc && is_bit(b)) || (b == bc && is_bit(a)) => {
                    last.insert(i, p == pred::EQ);
                }
                _ if is_rest(V::Inst(i)) => rests.push(i),
                _ => return None,
            }
        }
        for &i in &rests {
            for u in &self.users[i as usize] {
                let User::Inst(j) = *u else { return None };
                match self.m.insts[j as usize].op {
                    Op::Phi(_) if j == phi => {}
                    Op::Cmp(p @ (pred::EQ | pred::NE), a, b) if self.zero(a) || self.zero(b) => {
                        last.insert(j, p == pred::EQ);
                    }
                    _ => return None,
                }
            }
        }
        if last.is_empty() {
            return None;
        }
        for &l in &latches {
            let V::Inst(i) = self.incoming(phi, l)? else { return None };
            if !rests.contains(&i) {
                return None;
            }
        }

        // The lane's own bit.
        let mut tests: Vec<(u32, bool)> = Vec::new();
        for &b in &body {
            for &i in &self.m.blocks[b].body {
                let Op::Cmp(p @ (pred::EQ | pred::NE), a, b) = self.m.insts[i as usize].op else { continue };
                let mask = if self.zero(b) { a } else if self.zero(a) { b } else { continue };
                if let Some(&Op::Bin(Bin::And, x, y)) = self.op(mask)
                    && ((x == own && is_bit(y)) || (y == own && is_bit(x)))
                {
                    tests.push((i, p == pred::NE));
                }
            }
        }
        if tests.is_empty() && !all || self.k(own).is_some() {
            return None;
        }

        // Counters that would stop a loop that never ends.
        let mut cap: HashMap<u32, bool> = HashMap::new();
        let mut counters = HashSet::from([phi]);
        'phis: for &c in &self.m.blocks[head].phis {
            if c == phi || self.incoming(c, before).and_then(|v| self.k(v)) != Some(0) {
                continue;
            }
            let mut step = None;
            for &l in &latches {
                let v = self.incoming(c, l)?;
                match self.op(v) {
                    Some(&Op::Bin(Bin::Add, a, b)) if a == V::Inst(c) && self.k(b) == Some(1) && step.is_none_or(|s| s == v) => step = Some(v),
                    _ => continue 'phis,
                }
            }
            let Some(V::Inst(step)) = step else { continue };
            let mut caps = Vec::new();
            for u in self.users[c as usize].iter().chain(&self.users[step as usize]) {
                let User::Inst(i) = *u else { continue 'phis };
                if i == step || i == c {
                    continue;
                }
                match self.m.insts[i as usize].op {
                    Op::Cmp(p @ (pred::IUGE | pred::IULT | pred::EQ | pred::NE), a, b)
                        if (a == V::Inst(c) || a == V::Inst(step)) && self.k(b).is_some_and(|k| k > ROUNDS + 1) =>
                    {
                        caps.push((i, matches!(p, pred::IULT | pred::NE)));
                    }
                    _ => continue 'phis,
                }
            }
            counters.insert(c);
            cap.extend(caps);
        }
        if !last.keys().chain(cap.keys()).all(|&i| self.steers(i, 0)) {
            return None;
        }

        // The loop has no effect and asks no other lane for what the lane does not have itself.
        let (mut same, mut picked) = (Vec::new(), Vec::new());
        for &b in &body {
            for &i in &self.m.blocks[b].body {
                match self.m.class(&self.effects, i) {
                    Effect::Writes => return None,
                    Effect::Lanes if i != first => match self.call(i) {
                        Some((name, args)) if name.starts_with("waveReadLaneFirst") && self.uniform(args[1], first, &body, 0) => {
                            same.push((i, args[1]));
                        }
                        _ => return None,
                    },
                    _ => {}
                }
                if let Some((name, args)) = self.call(i)
                    && name.starts_with("createHandle")
                {
                    let fixed = |v: V| match v {
                        V::Inst(j) => !body.contains(&self.at[j as usize]),
                        _ => true,
                    };
                    let any = args.last().is_some_and(|&v| self.k(v).is_some_and(|k| k != 0));
                    if !any && !args.iter().all(|&v| fixed(v)) {
                        if !name.starts_with("createHandleFromHeap") && !name.starts_with("createHandleFromBinding") {
                            return None;
                        }
                        picked.push(i);
                    }
                }
            }
        }

        // A time round, the bit being the last or not, the lane's own or not.
        let mut leave: HashSet<(usize, usize)> = HashSet::new();
        for is_last in [false, true] {
            for skipped in [false, true] {
                if skipped && tests.is_empty() {
                    continue;
                }
                let mut bits: HashMap<u32, bool> = cap.clone();
                bits.extend(last.iter().map(|(&i, &holds)| (i, holds == is_last)));
                if skipped {
                    bits.extend(tests.iter().map(|&(i, holds)| (i, !holds)));
                }
                let known = Known::new(self, &body, head, &bits);
                let back = known.edges.iter().filter(|e| e.1 == head).count();
                let out: Vec<_> = known.edges.iter().copied().filter(|e| !body.contains(&e.1)).collect();
                if is_last {
                    if back != 0 || out.is_empty() {
                        return None;
                    }
                    leave.extend(out);
                } else if back == 0 || !out.is_empty() {
                    return None;
                }
                if !skipped || is_last {
                    continue;
                }
                for &q in &self.m.blocks[head].phis {
                    if counters.contains(&q) {
                        continue;
                    }
                    for &(l, _) in known.edges.iter().filter(|e| e.1 == head) {
                        if known.reduce(self.incoming(q, l)?, 0) != V::Inst(q) {
                            return None;
                        }
                    }
                }
            }
        }
        // What the last bit decides, it decides behind everything the loop computes.
        for &b in &body {
            let Some(Term::CondBr(V::Inst(c), x, y)) = self.m.blocks[b].term else { continue };
            if !self.asks(c, &last, &cap, 0) {
                continue;
            }
            for to in [x, y] {
                let mut t = to;
                while t != head && body.contains(&t) {
                    let block = &self.m.blocks[t];
                    let ours = |i: u32| self.steers(i, 0) || block.body.iter().chain(&self.m.blocks[head].phis).any(|&j| {
                        counters.contains(&j) && self.incoming(j, t) == Some(V::Inst(i))
                    });
                    if self.tree.preds[t].len() != 1 || !block.phis.is_empty() || !block.body.iter().all(|&i| ours(i) || cap.contains_key(&i)) {
                        return None;
                    }
                    match block.term {
                        Some(Term::Br(n)) => t = n,
                        // (The counter's own test: seen by itself.)
                        Some(Term::CondBr(V::Inst(c), ..)) if self.asks(c, &last, &cap, 0) => break,
                        _ => return None,
                    }
                }
            }
        }

        // A lane without a bit goes past the loop.
        let &[User::Branch(gate)] = self.users[test as usize].as_slice() else { return None };
        let Some(Term::CondBr(_, x, y)) = self.m.blocks[gate].term else { return None };
        let (none, some) = if empty_if { (x, y) } else { (y, x) };
        if none == some || self.chain(gate, some).iter().all(|&e| e != (before, head)) && (gate, some) != (before, head) {
            return None;
        }
        let past = self.chain(gate, none);
        let mut ways = leave.iter().map(|&(a, b)| self.chain(a, b)).collect::<Vec<_>>();
        let joins = |e: &(usize, usize)| ways.iter().all(|w| w.iter().any(|x| x.1 == e.1));
        let &(from, join) = past.iter().find(|e| joins(e))?;
        for w in &mut ways {
            let n = w.iter().position(|x| x.1 == join)?;
            w.truncate(n + 1);
        }
        let ends: Vec<usize> = ways.iter().filter_map(|w| w.last().map(|e| e.0)).collect();
        let mut may_leave = HashSet::new();
        for &p in &self.m.blocks[join].phis {
            let without = self.incoming(p, from)?;
            for &e in &ends {
                let with = self.incoming(p, e)?;
                let inside = matches!(with, V::Inst(i) if body.contains(&self.at[i as usize]));
                if !inside {
                    // (The same value from outside the loop, or what only the way through the loop makes.)
                    if with != without {
                        return None;
                    }
                    continue;
                }
                // The value a carried one goes round with, from the seed a lane without a bit keeps.
                let q = self.m.blocks[head].phis.iter().copied().find(|&q| {
                    !counters.contains(&q)
                        && self.incoming(q, before) == Some(without)
                        && latches.iter().all(|&l| self.incoming(q, l) == Some(with))
                })?;
                let _ = q;
                if let V::Inst(i) = with {
                    may_leave.insert((i, p));
                }
            }
        }
        for &b in &body {
            let block = &self.m.blocks[b];
            for &i in block.phis.iter().chain(&block.body) {
                for u in &self.users[i as usize] {
                    let outside = match *u {
                        User::Inst(j) => !body.contains(&self.at[j as usize]) && !may_leave.contains(&(i, j)),
                        User::Branch(b) => !body.contains(&b),
                    };
                    if outside {
                        return None;
                    }
                }
            }
        }
        Some(Edit { reduction: r, own, first, phi, tests, same, picked,
            #[cfg(test)]
            ends: (gate, join),
        })
    }

    /// Whether every lane that runs the loop's body for one light has the same `v`: it is made of the light's number,
    /// constants, the title's constants and buffers read at such places, and the counters of the loops around.
    fn uniform(&self, v: V, first: u32, body: &HashSet<usize>, depth: u32) -> bool {
        let V::Inst(i) = v else { return true };
        if i == first {
            return true;
        }
        if depth > 24 {
            return false;
        }
        let all = |of: &[V]| of.iter().all(|&v| self.uniform(v, first, body, depth + 1));
        match &self.m.insts[i as usize].op {
            Op::Bin(_, a, b) | Op::Cmp(_, a, b) => all(&[*a, *b]),
            Op::Cast(_, a) | Op::Extract(a, _) => all(&[*a]),
            Op::Select(a, b, c) => all(&[*a, *b, *c]),
            Op::Call(..) => {
                let Some((name, args)) = self.call(i) else { return false };
                if name.starts_with("waveReadLaneFirst") {
                    // Before the loop: of more lanes than run it. In it: replaced as well, if this holds.
                    return !body.contains(&self.at[i as usize]) || self.uniform(args[1], first, body, depth + 1);
                }
                const OF_OPERANDS: [&str; 10] = [
                    "cbufferLoadLegacy", "createHandleFromBinding", "createHandleFromHeap", "annotateHandle", "rawBufferLoad",
                    "bufferLoad", "unary", "binary", "tertiary", "legacyF16ToF32",
                ];
                OF_OPERANDS.iter().any(|n| name.starts_with(n)) && all(args)
            }
            // A counter of a loop around this one: the lanes that OR their masks are in the same round.
            Op::Phi(inc) => {
                !body.contains(&self.at[i as usize])
                    && inc.iter().all(|&(v, _)| {
                        self.k(v).is_some()
                            || matches!(self.op(v), Some(&Op::Bin(Bin::Add, a, b)) if a == V::Inst(i) && self.k(b).is_some())
                    })
                    && inc.iter().filter(|x| self.k(x.0).is_some()).count() == 1
            }
            _ => false,
        }
    }

    /// Whether the condition `c` reads one of `last` or `cap`.
    fn asks(&self, c: u32, last: &HashMap<u32, bool>, cap: &HashMap<u32, bool>, depth: u32) -> bool {
        if last.contains_key(&c) || cap.contains_key(&c) {
            return true;
        }
        let Op::Bin(_, a, b) = self.m.insts[c as usize].op else { return false };
        depth < 8 && [a, b].into_iter().any(|v| matches!(v, V::Inst(i) if self.asks(i, last, cap, depth + 1)))
    }

    /// The blocks that branch back to `head`.
    fn latches(&self, head: usize) -> Vec<usize> {
        // (Everything `head` dominates.)
        let mut below = HashSet::new();
        let mut work = vec![head];
        while let Some(b) = work.pop() {
            if below.insert(b) {
                work.extend(&self.tree.children[b]);
            }
        }
        self.tree.preds[head].iter().copied().filter(|p| below.contains(p)).collect()
    }
}

impl<'a> Known<'a> {
    fn new(v: &'a View<'a>, body: &'a HashSet<usize>, head: usize, bits: &'a HashMap<u32, bool>) -> Self {
        let every = body.iter().flat_map(|&b| successors(v.m.blocks[b].term).iter().map(|&s| (b, s)).collect::<Vec<_>>()).collect();
        let mut known = Self { v, body, head, bits, edges: every };
        loop {
            let mut edges = HashSet::new();
            let mut seen = HashSet::from([head]);
            let mut work = vec![head];
            while let Some(b) = work.pop() {
                let term = known.v.m.blocks[b].term;
                let go: Vec<usize> = match term {
                    Some(Term::CondBr(c, x, y)) => match known.bit(c, 0) {
                        Some(true) => vec![x],
                        Some(false) => vec![y],
                        None => vec![x, y],
                    },
                    t => successors(t).to_vec(),
                };
                for s in go {
                    edges.insert((b, s));
                    if s != head && known.body.contains(&s) && seen.insert(s) {
                        work.push(s);
                    }
                }
            }
            if edges == known.edges {
                return known;
            }
            known.edges = edges;
        }
    }

    fn bit(&self, v: V, depth: u32) -> Option<bool> {
        if let Some(k) = self.v.k(v) {
            return Some(k != 0);
        }
        let V::Inst(i) = v else { return None };
        if let Some(&b) = self.bits.get(&i) {
            return Some(b);
        }
        if depth > 24 || !self.body.contains(&self.v.at[i as usize]) || self.v.m.int_bits(self.v.m.insts[i as usize].ty) != Some(1) {
            return None;
        }
        let d = depth + 1;
        match &self.v.m.insts[i as usize].op {
            Op::Bin(Bin::And, a, b) => match (self.bit(*a, d), self.bit(*b, d)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Op::Bin(Bin::Or, a, b) => match (self.bit(*a, d), self.bit(*b, d)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            Op::Bin(Bin::Xor, a, b) => Some(self.bit(*a, d)? ^ self.bit(*b, d)?),
            Op::Select(c, a, b) => match self.bit(*c, d) {
                Some(true) => self.bit(*a, d),
                Some(false) => self.bit(*b, d),
                None => self.bit(*a, d).filter(|&x| self.bit(*b, d) == Some(x)),
            },
            Op::Phi(inc) if self.v.at[i as usize] != self.head => {
                let mut of = inc.iter().filter(|x| self.edges.contains(&(x.1, self.v.at[i as usize]))).map(|x| self.bit(x.0, d));
                let first = of.next()??;
                of.all(|b| b == Some(first)).then_some(first)
            }
            _ => None,
        }
    }

    /// The value `v` has in this time round, as another one where it is only passed on.
    fn reduce(&self, v: V, depth: u32) -> V {
        let V::Inst(i) = v else { return v };
        let at = self.v.at[i as usize];
        if depth > 40 || at == NOWHERE || !self.body.contains(&at) {
            return v;
        }
        let d = depth + 1;
        match &self.v.m.insts[i as usize].op {
            Op::Select(c, a, b) => match self.bit(*c, 0) {
                Some(true) => self.reduce(*a, d),
                Some(false) => self.reduce(*b, d),
                None => {
                    let (x, y) = (self.reduce(*a, d), self.reduce(*b, d));
                    if x == y { x } else { v }
                }
            },
            Op::Phi(inc) if at != self.head => {
                let mut of = inc.iter().filter(|x| self.edges.contains(&(x.1, at))).map(|x| self.reduce(x.0, d)).filter(|&x| x != v);
                match of.next() {
                    Some(first) if of.all(|x| x == first) && self.stays(first, at) => first,
                    _ => v,
                }
            }
            Op::Cast(Cast::Bitcast, a) => match self.v.op(self.reduce(*a, d)) {
                Some(&Op::Cast(Cast::Bitcast, x)) if self.v.m.type_of(x) == self.v.m.type_of(v) => self.reduce(x, d),
                _ => v,
            },
            _ => v,
        }
    }

    /// A value of an inner loop may be another one each time round that loop: only what the outer loop's head carries,
    /// or what is made outside the loop, is the same everywhere in one time round.
    fn stays(&self, v: V, _at: usize) -> bool {
        match v {
            V::Inst(i) => {
                let b = self.v.at[i as usize];
                b == self.head || !self.body.contains(&b)
            }
            _ => true,
        }
    }
}

impl Module {
    /// [`super::OWN_LIGHTS`]. Returns the loops changed.
    pub(super) fn own_lights(&mut self, all: bool) -> usize {
        let mut done = 0;
        let reductions: Vec<u32> = {
            let v = View::new(self);
            let of = |b: &usize| self.blocks[*b].body.iter().copied().filter(|&i| v.call(i).is_some_and(|(n, _)| n.starts_with("waveActiveBit"))).collect::<Vec<_>>();
            v.tree.order.iter().flat_map(of).collect()
        };
        for r in reductions {
            let Some(edit) = View::new(self).find(r, all) else { continue };
            #[cfg(test)]
            let before = tests::armed().then(|| tests::before(self, &edit));
            let (yes, no) = (self.bool(true), self.bool(false));
            let mut put: HashMap<V, V> = HashMap::from([(V::Inst(edit.reduction), edit.own), (V::Inst(edit.first), V::Inst(edit.phi))]);
            put.extend(edit.same.iter().map(|&(i, v)| (V::Inst(i), v)));
            put.extend(edit.tests.iter().map(|&(i, holds)| (V::Inst(i), if holds { yes } else { no })));
            // (Each to the end: one may be read by the next.)
            let end = |mut v: V| {
                while let Some(&w) = put.get(&v) {
                    v = w;
                }
                v
            };
            let put: HashMap<V, V> = put.keys().map(|&v| (v, end(v))).collect();
            for &i in &edit.picked {
                if let Op::Call(_, args) = &mut self.insts[i as usize].op
                    && let Some(any) = args.last_mut()
                {
                    *any = yes;
                }
            }
            let swap = |v: V| put.get(&v).copied().unwrap_or(v);
            for inst in &mut self.insts {
                map_operands(&mut inst.op, swap);
            }
            for block in &mut self.blocks {
                if let Some(Term::CondBr(c, ..)) = &mut block.term {
                    *c = swap(*c);
                }
            }
            #[cfg(test)]
            if let Some(before) = before {
                tests::compare(self, &before, !edit.tests.is_empty());
            }
            done += 1;
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::super::check::SMALL;
    use super::super::group::{Did, Group, Part, differs};
    use super::*;
    use std::cell::RefCell;

    /// What [`compare`] found on this thread: loops with the lane's own test and without, those that differ, runs cut
    /// short, runs that could not be made, and the first difference.
    #[derive(Debug, Clone, Default)]
    pub(crate) struct Found {
        tested: [u32; 2],
        differ: [u32; 2],
        cut: u32,
        fault: u32,
        runs: u32,
        why: Option<String>,
        first: Option<String>,
    }

    thread_local! {
        static FOUND: RefCell<Option<Found>> = const { RefCell::new(None) };
    }

    pub(super) fn armed() -> bool {
        FOUND.with(|f| f.borrow().is_some())
    }

    const SEEDS: [u64; 12] =
        [3 | SMALL, 5 | SMALL, 7, 11 | SMALL, 13 | SMALL, 17, 19 | SMALL, 23 | SMALL, 29 | SMALL, 31 | SMALL, 37, 41];

    fn runs(m: &Module, part: &Part) -> Vec<Did> {
        SEEDS.map(|seed| Group::part(m, seed, part)).into()
    }

    /// The loop alone, run by a wave of 32 lanes with other values in each. (The mark on a descriptor is an operand of
    /// a call, which the runs would see as another descriptor: every one gets it first.)
    pub(super) fn before(m: &mut Module, edit: &Edit) -> (Part, Vec<Did>) {
        let yes = m.bool(true);
        for k in 0..m.insts.len() {
            if let Op::Call(f, args) = &mut m.insts[k].op
                && m.funcs[*f as usize].name.starts_with("dx.op.createHandleFrom")
                && let Some(any) = args.last_mut()
            {
                *any = yes;
            }
        }
        let v = View::new(m);
        let none = HashSet::new();
        let handle = |i: u32| v.call(i).is_some_and(|(n, _)| n.starts_with("createHandle") || n.starts_with("annotateHandle"));
        let same = (0..m.insts.len() as u32).filter(|&i| handle(i) || v.uniform(V::Inst(i), u32::MAX, &none, 0)).collect();
        let kept = m.blocks[edit.ends.1].phis.iter().map(|&p| V::Inst(p)).collect();
        let part = Part { start: edit.ends.0, stop: edit.ends.1, same, kept };
        let runs = runs(m, &part);
        (part, runs)
    }

    /// Compares the runs without the change and with it.
    pub(super) fn compare(m: &Module, (part, before): &(Part, Vec<Did>), exact: bool) {
        let after = runs(m, part);
        FOUND.with(|f| {
            let mut f = f.borrow_mut();
            let Some(f) = f.as_mut() else { return };
            let kind = usize::from(!exact);
            f.tested[kind] += 1;
            let mut wrong = None;
            for (a, b) in before.iter().zip(&after) {
                f.cut += u32::from(a.cut || b.cut);
                f.fault += u32::from(a.fault.is_some());
                f.runs += 1;
                f.why = f.why.take().or(a.fault.clone());
                wrong = wrong.or(differs(a, b));
            }
            if let Some(w) = wrong {
                f.differ[kind] += 1;
                if exact {
                    f.first.get_or_insert(w);
                }
            }
        });
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Shape {
        Tested,
        Untested,
        /// A time round for another lane's bit adds to the sum.
        AddsAnyway,
        Stores,
        /// Ends after eight rounds.
        Short,
        /// The sum is read after the loop past the join.
        ReadsTheBit,
        /// Asks the first lane for something of its own.
        AsksForItsOwn,
        /// Asks the first lane for something of the light.
        AsksForTheLight,
    }

    fn lights(shape: Shape) -> Module {
        use super::super::super::Attr;
        let mut m = Module::default();
        let [gate, front, head, exit] = [(); 4].map(|()| m.new_block());
        let i32t = m.int(32);
        let void = m.void();
        let unary = m.func_ty(i32t, vec![i32t, i32t]);
        let ternary = m.func_ty(i32t, vec![i32t; 3]);
        let id = m.function("dx.op.threadIdInGroup.i32", unary, Some(Attr::ReadNone), false);
        let or = m.function("dx.op.waveActiveBit.i32", ternary, Some(Attr::NoUnwind), false);
        let one = m.function("dx.op.waveReadLaneFirst.i32", unary, Some(Attr::ReadOnly), false);
        let bits = m.function("dx.op.unaryBits.i32", unary, Some(Attr::ReadNone), false);
        let read = m.function("dx.op.rawBufferLoad.i32", unary, Some(Attr::ReadOnly), false);
        let put = m.func_ty(void, vec![i32t, i32t]);
        let put = m.function("dx.op.store.i32", put, Some(Attr::NoUnwind), false);
        let k = [0u32, 1, 93, 120, 118, 32, 7, 2654435761, 13].map(|x| m.i32(x));
        let [zero, k1, k93, k120, k118, k32, k7, big, k13] = k;
        let lane = m.call(gate, id, vec![k93, zero]);
        let mixed = m.bin(gate, Bin::Mul, lane, big);
        let own = m.bin(gate, Bin::LShr, mixed, k13);
        let r = m.call(gate, or, vec![k120, own, k1]);
        let none = m.cmp(gate, pred::EQ, r, zero);
        m.terminate(gate, Term::CondBr(none, exit, front));
        m.terminate(front, Term::Br(head));
        let (count, rest, sum) = (m.phi(head, i32t), m.phi(head, i32t), m.phi(head, i32t));
        let bc = m.call(head, one, vec![k118, rest]);
        let low = m.call(head, bits, vec![k32, bc]);
        let bit = m.bin(head, Bin::Shl, k1, low);
        let member = m.bin(head, Bin::And, if shape == Shape::Untested { k7 } else { own }, bit);
        let mine = m.cmp(head, pred::NE, member, zero);
        let mut light = m.call(head, read, vec![k7, low]);
        match shape {
            Shape::Stores => {
                m.call(head, put, vec![k7, low]);
            }
            Shape::AsksForItsOwn => light = m.call(head, one, vec![k118, sum]),
            Shape::AsksForTheLight => light = m.call(head, one, vec![k118, light]),
            _ => {}
        }
        let shade = m.bin(head, Bin::Mul, light, lane);
        let folded = m.bin(head, Bin::Mul, sum, k7);
        let more = m.bin(head, Bin::Add, folded, shade);
        let next = match shape {
            Shape::Untested => more,
            Shape::AddsAnyway => {
                let anyway = m.bin(head, Bin::Add, sum, k1);
                m.select(head, mine, more, anyway)
            }
            _ => m.select(head, mine, more, sum),
        };
        let left = m.bin(head, Bin::Xor, bc, bit);
        let last = m.cmp(head, pred::EQ, bc, bit);
        let step = m.bin(head, Bin::Add, count, k1);
        let most = m.i32(if shape == Shape::Short { 8 } else { 16384 });
        let cap = m.cmp(head, pred::IUGE, step, most);
        let done = m.bin(head, Bin::Or, last, cap);
        m.terminate(head, Term::CondBr(done, exit, head));
        m.set_phi(count, vec![(zero, front), (step, head)]);
        m.set_phi(rest, vec![(r, front), (left, head)]);
        m.set_phi(sum, vec![(lane, front), (next, head)]);
        let out = m.phi(exit, i32t);
        m.set_phi(out, vec![(lane, gate), (if shape == Shape::ReadsTheBit { low } else { next }, head)]);
        m.call(exit, put, vec![k7, out]);
        m.terminate(exit, Term::Ret);
        m
    }

    #[test]
    fn each_lane_walks_its_own_bits_where_that_is_the_same() {
        for (shape, exact, all) in [
            (Shape::Tested, 1, 1),
            (Shape::AsksForTheLight, 1, 1),
            (Shape::Untested, 0, 1),
            (Shape::AddsAnyway, 0, 0),
            (Shape::Stores, 0, 0),
            (Shape::Short, 0, 0),
            (Shape::ReadsTheBit, 0, 0),
            (Shape::AsksForItsOwn, 0, 0),
        ] {
            let mut m = lights(shape);
            let before = [1u64, 7, 9].map(|s| Group::run(&m, s, [32, 1, 1], false));
            assert!(before.iter().all(|d| d.fault.is_none() && !d.cut), "{shape:?}: {before:?}");
            assert_eq!(m.own_lights(false), exact, "{shape:?}");
            let after = [1u64, 7, 9].map(|s| Group::run(&m, s, [32, 1, 1], false));
            for (a, b) in before.iter().zip(&after) {
                assert_eq!(differs(a, b), None, "{shape:?}");
            }
            assert_eq!(lights(shape).own_lights(true), all, "{shape:?}");
        }
    }

    /// Every loop the pass changes in the containers of `CAPTURE_SCAN_DIR` (`*.bin`), run with and without the change.
    #[test]
    #[ignore = "needs CAPTURE_SCAN_DIR"]
    fn own_lights_scan() {
        let Ok(dir) = std::env::var("CAPTURE_SCAN_DIR") else { return };
        let files: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "bin")).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                std::thread::Builder::new()
                    .stack_size(256 << 20)
                    .spawn_scoped(s, || {
                        while let Some(path) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                            FOUND.with(|f| *f.borrow_mut() = Some(Found::default()));
                            let options = crate::emit::Options {
                                shader_clean: 991 | super::super::OWN_LIGHTS | super::super::OWN_LIGHTS_ALL,
                                host_wave32: true,
                                ..Default::default()
                            };
                            let ok = crate::emit::translate_with(&std::fs::read(path).unwrap(), options).is_ok();
                            let found = FOUND.with(|f| f.borrow_mut().take()).unwrap();
                            println!("{} {ok} {found:?}", path.file_stem().unwrap().to_string_lossy());
                        }
                    })
                    .unwrap();
            }
        });
    }
}
