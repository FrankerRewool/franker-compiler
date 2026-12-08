//! Interprocedural passes: inlining, interprocedural constant propagation
//! and removal of unused functions.
//!
//! These are module passes: they read and change several functions and
//! run on one thread between groups of function passes.

use crate::passes::replace_uses;
use crate::{GrowthLimits, ModuleChange, ModulePass, OptLevel};
use frc_ir::cfg::reverse_postorder;
use frc_ir::{ArgExt, Block, FuncRef, Function, GlobalInit, Inst, InstKind, Linkage, Module, RelocTarget, SigRef, StackSlot, Terminator, Type, Value, ValueDef};
use std::collections::HashMap;

/// Inlining does not grow a caller beyond this many instructions…
pub(crate) const MAX_CALLER_INSTS: usize = 3_000;
/// …nor beyond twice its size plus this many instructions. Later passes
/// and the backends are superlinear in the size of a function (measured:
/// inlining 300 small functions into their caller made Cranelift take 3 s
/// instead of 60 ms for the unit), so a caller absorbs a bounded amount of
/// code even when every callee is small or called only once.
pub(crate) const CALLER_GROWTH_SLACK: usize = 300;

/// Direct calls to each function, and whether its address is taken (by a
/// `func_addr` or a pointer in a global's initializer).
struct References {
    calls: Vec<usize>,
    address_taken: Vec<bool>,
}

fn references(m: &Module) -> References {
    let n = m.functions.len();
    let mut r = References { calls: vec![0; n], address_taken: vec![false; n] };
    for f in &m.functions {
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                match &f.inst(i).kind {
                    InstKind::Call { callee, .. } => r.calls[callee.index()] += 1,
                    InstKind::FuncAddr(g) => r.address_taken[g.index()] = true,
                    _ => {}
                }
            }
        }
    }
    for g in &m.globals {
        if let Some(GlobalInit::Bytes { relocs, .. }) = &g.init {
            for rel in relocs {
                if let RelocTarget::Func(fr) = rel.target {
                    r.address_taken[fr.index()] = true;
                }
            }
        }
    }
    // Reached from outside the unit's code: by another name (an alias),
    // by the runtime (constructors, destructors), or unknown (`used`).
    for a in &m.aliases {
        if let RelocTarget::Func(fr) = a.target {
            r.address_taken[fr.index()] = true;
        }
    }
    for (_, f) in m.ctors.iter().chain(&m.dtors) {
        r.address_taken[f.index()] = true;
    }
    for (i, f) in m.functions.iter().enumerate() {
        if f.sym.used {
            r.address_taken[i] = true;
        }
    }
    r
}

/// Strongly connected components of the direct-call graph, callees before
/// callers (Tarjan's order). Returns the component of every function and
/// the functions in that order.
fn call_graph_order(m: &Module) -> (Vec<usize>, Vec<usize>) {
    let n = m.functions.len();
    let succ: Vec<Vec<usize>> = m
        .functions
        .iter()
        .map(|f| {
            let mut v: Vec<usize> = f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).filter_map(|&i| if let InstKind::Call { callee, .. } = f.inst(i).kind { Some(callee.index()) } else { None }).collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    let mut index = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut comp = vec![usize::MAX; n];
    let mut order = Vec::with_capacity(n);
    let mut next = 0;
    let mut ncomp = 0;
    for root in 0..n {
        if index[root] != usize::MAX {
            continue;
        }
        // Iterative DFS: (node, next successor position).
        let mut dfs = vec![(root, 0usize)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (v, ref mut pos)) = dfs.last_mut() {
            if let Some(&w) = succ[v].get(*pos) {
                *pos += 1;
                if index[w] == usize::MAX {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    dfs.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                dfs.pop();
                if let Some(&(parent, _)) = dfs.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == index[v] {
                    loop {
                        let w = stack.pop().expect("tarjan stack");
                        on_stack[w] = false;
                        comp[w] = ncomp;
                        order.push(w);
                        if w == v {
                            break;
                        }
                    }
                    ncomp += 1;
                }
            }
        }
    }
    (comp, order)
}

/// Does `f` call itself directly?
fn self_recursive(f: &Function, me: usize) -> bool {
    f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| matches!(f.inst(i).kind, InstKind::Call { callee, .. } if callee.index() == me))
}

/// Does `f` observe or grow its own stack frame (`__builtin_frame_address`,
/// `__builtin_return_address`, `alloca`)? Such a function is never inlined:
/// the frame it observes would be its caller's, and an `alloca`d block would
/// live as long as the caller's frame instead of ending with the call.
fn frame_dependent(f: &Function) -> bool {
    f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| matches!(f.inst(i).kind, InstKind::FrameAddr | InstKind::ReturnAddr | InstKind::Alloca { .. }))
}

#[derive(Debug, Default)]
pub struct Inline;

impl ModulePass for Inline {
    fn name(&self) -> &'static str {
        "inline"
    }

    fn run(&self, m: &mut Module, level: OptLevel) -> ModuleChange {
        let limits = GrowthLimits::for_level(level);
        let mut change = ModuleChange::default();
        if limits.inline_insts == 0 {
            return change;
        }
        let refs = references(m);
        let (comp, order) = call_graph_order(m);
        let recursive: Vec<bool> = m.functions.iter().enumerate().map(|(i, f)| self_recursive(f, i)).collect();
        let mut calls_left = refs.calls.clone();
        // Bottom-up: a callee is inlined into after its own callees were
        // inlined into it, so callers see the final callee bodies.
        for &caller in &order {
            if m.functions[caller].is_declaration() {
                continue;
            }
            let sites: Vec<Inst> = {
                let f = &m.functions[caller];
                f.layout.iter().flat_map(|&b| f.block(b).insts.iter().copied()).filter(|&i| matches!(f.inst(i).kind, InstKind::Call { .. })).collect()
            };
            let original = m.functions[caller].inst_count();
            let budget = MAX_CALLER_INSTS.max(original).min(2 * original + CALLER_GROWTH_SLACK);
            for call in sites {
                let InstKind::Call { callee, ref args } = m.functions[caller].inst(call).kind else { continue };
                let g = callee.index();
                let callee_fn = &m.functions[g];
                // A weak definition may be replaced by another object's at
                // link time: its body is not the one that runs (§22).
                if g == caller || comp[g] == comp[caller] || recursive[g] || callee_fn.is_declaration() || callee_fn.sig.variadic || callee_fn.sym.weak || callee_fn.sym.inline == frc_ir::InlineHint::Never || frame_dependent(callee_fn) {
                    continue;
                }
                let caller_fn = &m.functions[caller];
                let types_match = args.len() == callee_fn.sig.params.len() && args.iter().zip(&callee_fn.sig.params).all(|(a, t)| caller_fn.value_type(*a) == *t) && caller_fn.inst(call).result.map(|r| caller_fn.value_type(r)) == callee_fn.sig.ret;
                if !types_match {
                    continue;
                }
                let size = callee_fn.inst_count();
                let only_use = callee_fn.linkage == Linkage::Local && calls_left[g] == 1 && !refs.address_taken[g];
                let always = callee_fn.sym.inline == frc_ir::InlineHint::Always;
                let worth = always || size <= limits.inline_insts || (only_use && level != OptLevel::O1 && size <= 20 * limits.inline_insts.max(10));
                if !worth || (!always && caller_fn.inst_count() + size > budget) {
                    continue;
                }
                let body = callee_fn.clone();
                let f = &mut m.functions[caller];
                let Some(b) = f.layout.iter().copied().find(|&b| f.block(b).insts.contains(&call)) else { continue };
                inline_call(f, b, call, &body);
                calls_left[g] -= 1;
                if !change.functions.contains(&f.name) {
                    change.functions.push(f.name.clone());
                }
                change.changed = true;
            }
        }
        change
    }
}

/// Replace the call `call` in block `b` of `f` by the body of `g`.
fn inline_call(f: &mut Function, b: Block, call: Inst, g: &Function) {
    let InstKind::Call { args, .. } = f.inst(call).kind.clone() else { unreachable!("inlining a call") };
    let result = f.inst(call).result;
    // Split the block at the call: the rest continues in `cont`, which
    // receives the returned value(s) as parameters.
    let insts = std::mem::take(&mut f.block_mut(b).insts);
    let pos = insts.iter().position(|&i| i == call).expect("call in its block");
    let term = f.block_mut(b).term.take();
    let cont = f.create_detached_block();
    f.block_mut(b).insts = insts[..pos].to_vec();
    f.block_mut(cont).insts = insts[pos + 1..].to_vec();
    f.block_mut(cont).term = term;
    let mut replace: HashMap<Value, Value> = HashMap::new();
    if let Some(r) = result {
        let p = f.append_block_param(cont, f.value_type(r));
        if let Some(t2) = g.sig.ret2 {
            let p2 = f.append_block_param(cont, t2);
            // The `result2` instructions of this call read the second
            // returned value.
            for bb in f.layout.clone().into_iter().chain([cont]) {
                let list = std::mem::take(&mut f.block_mut(bb).insts);
                let kept = list
                    .into_iter()
                    .filter(|&i| match (&f.inst(i).kind, f.inst(i).result) {
                        (InstKind::Result2(first), Some(x)) if *first == r => {
                            replace.insert(x, p2);
                            false
                        }
                        _ => true,
                    })
                    .collect();
                f.block_mut(bb).insts = kept;
            }
        }
        replace.insert(r, p);
    }
    // Stack slots and call signatures of the callee.
    let slots: Vec<StackSlot> = g
        .stack_slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let ns = f.create_stack_slot(s.size, s.align);
            if let Some(name) = g.slot_name(StackSlot(i as u32)) {
                f.set_slot_name(ns, name.to_string());
            }
            ns
        })
        .collect();
    let sigs: Vec<SigRef> = g.signatures.iter().map(|s| f.import_signature(s.clone())).collect();
    // Blocks (reachable ones; definitions come before uses in this order).
    let order = reverse_postorder(g);
    let mut bmap: HashMap<Block, Block> = HashMap::new();
    let mut vmap: HashMap<Value, Value> = HashMap::new();
    for &gb in &order {
        let nb = f.create_detached_block();
        for &p in &g.block(gb).params {
            let np = f.append_block_param(nb, g.value_type(p));
            vmap.insert(p, np);
        }
        bmap.insert(gb, nb);
    }
    let map = |vmap: &HashMap<Value, Value>, v: Value| *vmap.get(&v).expect("callee values are defined before use");
    for &gb in &order {
        for &i in &g.block(gb).insts {
            let d = g.inst(i);
            let mut kind = d.kind.clone();
            for op in kind.operands_mut() {
                *op = map(&vmap, *op);
            }
            match &mut kind {
                InstKind::StackAddr(s) => *s = slots[s.index()],
                InstKind::CallIndirect { sig, .. } => *sig = sigs[sig.index()],
                _ => {}
            }
            let (ni, r) = f.append_inst(bmap[&gb], kind, d.result.map(|r| g.value_type(r)));
            if g.typed_accesses.contains(&i) {
                f.typed_accesses.insert(ni);
            }
            // An inline `asm` keeps its source location: the assembler's
            // errors are reported there (G11).
            if let (InstKind::Asm(_), Some(loc)) = (&d.kind, g.inst_locs.get(&i)) {
                f.inst_locs.insert(ni, *loc);
            }
            if let (Some(old), Some(new)) = (d.result, r) {
                vmap.insert(old, new);
            }
        }
    }
    for &gb in &order {
        let m = |v: &Value| map(&vmap, *v);
        let t = match g.terminator(gb).expect("callee blocks have terminators") {
            Terminator::Ret(v) => Terminator::Br { target: cont, args: v.iter().map(m).collect() },
            Terminator::Ret2(a, b2) => Terminator::Br { target: cont, args: vec![m(a), m(b2)] },
            Terminator::Br { target, args } => Terminator::Br { target: bmap[target], args: args.iter().map(m).collect() },
            Terminator::CondBr { cond, then, then_args, els, els_args } => Terminator::CondBr { cond: m(cond), then: bmap[then], then_args: then_args.iter().map(m).collect(), els: bmap[els], els_args: els_args.iter().map(m).collect() },
            Terminator::Switch { value, default, cases } => Terminator::Switch { value: m(value), default: bmap[default], cases: cases.iter().map(|(c, s)| (*c, bmap[s])).collect() },
            Terminator::Unreachable => Terminator::Unreachable,
            Terminator::Trap => Terminator::Trap,
        };
        f.set_terminator(bmap[&gb], t);
    }
    // Enter the body. An aggregate passed by value is a copy the callee
    // owns: make it.
    let mut entry_args = Vec::with_capacity(args.len());
    for (i, &a) in args.iter().enumerate() {
        if let ArgExt::ByVal { size: n, .. } = g.sig.ext_of(i) {
            let slot = f.create_stack_slot(u64::from(n), 16);
            let (_, addr) = f.append_inst(b, InstKind::StackAddr(slot), Some(Type::Ptr));
            let addr = addr.expect("stack_addr result");
            f.append_inst(b, InstKind::Memcpy { dst: addr, src: a, size: u64::from(n) }, None);
            entry_args.push(addr);
        } else {
            entry_args.push(a);
        }
    }
    f.set_terminator(b, Terminator::Br { target: bmap[&order[0]], args: entry_args });
    let at = f.layout.iter().position(|&x| x == b).expect("block in layout") + 1;
    let mut new_blocks: Vec<Block> = order.iter().map(|gb| bmap[gb]).collect();
    new_blocks.push(cont);
    f.layout.splice(at..at, new_blocks);
    f.inst_locs.remove(&call);
    replace_uses(f, &replace);
}

/// The constant an instruction-defined value has, as (type, bits).
fn constant_of(f: &Function, v: Value) -> Option<(Type, InstKind)> {
    let ValueDef::Inst(i) = f.value_def(v) else { return None };
    match f.inst(i).kind {
        InstKind::Iconst(c) => Some((f.value_type(v), InstKind::Iconst(c))),
        InstKind::Fconst(c) => Some((f.value_type(v), InstKind::Fconst(c))),
        InstKind::F80const(c) => Some((Type::F80, InstKind::F80const(c))),
        _ => None,
    }
}

fn same_constant(a: &(Type, InstKind), b: &(Type, InstKind)) -> bool {
    a.0 == b.0
        && match (&a.1, &b.1) {
            (InstKind::Iconst(x), InstKind::Iconst(y)) => x == y,
            (InstKind::Fconst(x), InstKind::Fconst(y)) => x.to_bits() == y.to_bits(),
            (InstKind::F80const(x), InstKind::F80const(y)) => x == y,
            _ => false,
        }
}

/// Interprocedural constant propagation: a parameter of a `static`
/// function whose address is never taken becomes a constant when every
/// call passes the same constant; the result of every call to a `static`
/// function that always returns the same constant becomes that constant
/// (the call stays: it may have side effects).
#[derive(Debug, Default)]
pub struct Ipcp;

impl ModulePass for Ipcp {
    fn name(&self) -> &'static str {
        "ipcp"
    }

    fn run(&self, m: &mut Module, _level: OptLevel) -> ModuleChange {
        let refs = references(m);
        let mut change = ModuleChange::default();
        let touch = |change: &mut ModuleChange, name: &str| {
            change.changed = true;
            if !change.functions.iter().any(|n| n == name) {
                change.functions.push(name.to_string());
            }
        };
        // Call sites of every function: (caller, call instruction).
        let mut sites: Vec<Vec<(usize, Inst)>> = vec![Vec::new(); m.functions.len()];
        for (fi, f) in m.functions.iter().enumerate() {
            for &b in &f.layout {
                for &i in &f.block(b).insts {
                    if let InstKind::Call { callee, .. } = f.inst(i).kind {
                        sites[callee.index()].push((fi, i));
                    }
                }
            }
        }
        for g in 0..m.functions.len() {
            let gf = &m.functions[g];
            if gf.is_declaration() || gf.linkage != Linkage::Local || refs.address_taken[g] || sites[g].is_empty() || gf.sig.variadic {
                continue;
            }
            // Constant arguments.
            let nparams = gf.sig.params.len();
            let mut consts: Vec<Option<(Type, InstKind)>> = Vec::with_capacity(nparams);
            for k in 0..nparams {
                if matches!(gf.sig.ext_of(k), ArgExt::ByVal { .. }) {
                    consts.push(None);
                    continue;
                }
                let mut c: Option<(Type, InstKind)> = None;
                let mut ok = true;
                for &(fi, call) in &sites[g] {
                    let InstKind::Call { ref args, .. } = m.functions[fi].inst(call).kind else { unreachable!("call sites are calls") };
                    match args.get(k).and_then(|&a| constant_of(&m.functions[fi], a)) {
                        Some(x) if x.0 == gf.sig.params[k] => match &c {
                            None => c = Some(x),
                            Some(y) if same_constant(y, &x) => {}
                            Some(_) => ok = false,
                        },
                        _ => ok = false,
                    }
                }
                consts.push(if ok { c } else { None });
            }
            let gf = &mut m.functions[g];
            let entry = gf.entry().expect("defined");
            let params = gf.block(entry).params.clone();
            let mut replace = HashMap::new();
            for (k, c) in consts.into_iter().enumerate() {
                let Some((ty, kind)) = c else { continue };
                let (_, v) = gf.insert_inst(entry, 0, kind, Some(ty));
                replace.insert(params[k], v.expect("constant result"));
            }
            if !replace.is_empty() {
                replace_uses(gf, &replace);
                let name = gf.name.clone();
                touch(&mut change, &name);
            }
            // Constant result.
            let Some(ret_ty) = gf.sig.ret else { continue };
            if gf.sig.ret2.is_some() {
                continue;
            }
            let mut c: Option<(Type, InstKind)> = None;
            let mut ok = true;
            for &b in &gf.layout {
                match gf.terminator(b) {
                    Some(Terminator::Ret(Some(v))) => match constant_of(gf, *v) {
                        Some(x) => match &c {
                            None => c = Some(x),
                            Some(y) if same_constant(y, &x) => {}
                            Some(_) => ok = false,
                        },
                        None => ok = false,
                    },
                    Some(Terminator::Ret(None) | Terminator::Ret2(..)) => ok = false,
                    _ => {}
                }
            }
            let Some((ty, kind)) = c.filter(|_| ok) else { continue };
            if ty != ret_ty {
                continue;
            }
            for &(fi, call) in &sites[g] {
                let f = &mut m.functions[fi];
                let Some(r) = f.inst(call).result else { continue };
                let Some(b) = f.layout.iter().copied().find(|&b| f.block(b).insts.contains(&call)) else { continue };
                let pos = f.block(b).insts.iter().position(|&i| i == call).expect("call in block") + 1;
                let (_, v) = f.insert_inst(b, pos, kind.clone(), Some(ty));
                let mut map = HashMap::new();
                map.insert(r, v.expect("constant result"));
                replace_uses(f, &map);
                // The call's own result is still defined (and now unused).
                let name = f.name.clone();
                touch(&mut change, &name);
            }
        }
        change
    }
}

/// Removal of functions nothing refers to: `static` functions whose last
/// call was inlined, and declarations of functions that are never called.
/// Exported functions and everything a global points to stay.
#[derive(Debug, Default)]
pub struct GlobalDce;

impl ModulePass for GlobalDce {
    fn name(&self) -> &'static str {
        "globaldce"
    }

    fn run(&self, m: &mut Module, _level: OptLevel) -> ModuleChange {
        let n = m.functions.len();
        let mut live = vec![false; n];
        let mut work: Vec<usize> = Vec::new();
        for (i, f) in m.functions.iter().enumerate() {
            // `used`, constructors and destructors stay (§22).
            if f.linkage == Linkage::Export || f.sym.used {
                work.push(i);
            }
        }
        for (_, f) in m.ctors.iter().chain(&m.dtors) {
            work.push(f.index());
        }
        for a in &m.aliases {
            if let RelocTarget::Func(f) = a.target {
                work.push(f.index());
            }
        }
        for g in &m.globals {
            if let Some(GlobalInit::Bytes { relocs, .. }) = &g.init {
                for r in relocs {
                    if let RelocTarget::Func(fr) = r.target {
                        work.push(fr.index());
                    }
                }
            }
        }
        while let Some(i) = work.pop() {
            if live[i] {
                continue;
            }
            live[i] = true;
            let f = &m.functions[i];
            for &b in &f.layout {
                for &inst in &f.block(b).insts {
                    match f.inst(inst).kind {
                        InstKind::Call { callee, .. } | InstKind::FuncAddr(callee) => work.push(callee.index()),
                        _ => {}
                    }
                }
            }
        }
        if live.iter().all(|&l| l) {
            return ModuleChange::default();
        }
        let mut remap: Vec<Option<FuncRef>> = vec![None; n];
        let mut kept = Vec::with_capacity(n);
        for (i, f) in std::mem::take(&mut m.functions).into_iter().enumerate() {
            if live[i] {
                remap[i] = Some(FuncRef(kept.len() as u32));
                kept.push(f);
            }
        }
        m.functions = kept;
        let fix = |r: &mut FuncRef| *r = remap[r.index()].expect("live functions refer to live functions");
        for f in &mut m.functions {
            for d in &mut f.insts {
                match &mut d.kind {
                    InstKind::Call { callee, .. } | InstKind::FuncAddr(callee) => {
                        // Instructions outside the layout may refer to removed
                        // functions; they are dead, point them anywhere valid.
                        match remap[callee.index()] {
                            Some(r) => *callee = r,
                            None => *callee = FuncRef(0),
                        }
                    }
                    _ => {}
                }
            }
        }
        for g in &mut m.globals {
            if let Some(GlobalInit::Bytes { relocs, .. }) = &mut g.init {
                for r in relocs {
                    if let RelocTarget::Func(fr) = &mut r.target {
                        fix(fr);
                    }
                }
            }
        }
        for a in &mut m.aliases {
            if let RelocTarget::Func(fr) = &mut a.target {
                fix(fr);
            }
        }
        for (_, f) in m.ctors.iter_mut().chain(m.dtors.iter_mut()) {
            fix(f);
        }
        // Only removals: no remaining function's body changed.
        ModuleChange { changed: true, functions: Vec::new() }
    }
}
