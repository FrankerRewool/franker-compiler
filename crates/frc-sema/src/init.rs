//! Initializers (C11 6.7.9), including brace elision and designators.

use crate::hir::{ExprKind, FieldInit, Initializer};
use crate::types::{QualType, TypeKind};
use crate::{SResult, Sema};
use frc_ast::{self as ast, DesignatedInit, Designator};
use frc_diagnostics::Span;

/// Cursor over the items of one brace-enclosed initializer list.
struct Cursor<'a> {
    items: &'a [DesignatedInit],
    pos: usize,
}

impl Sema<'_> {
    /// Analyze an initializer for an object of type `ty`. Returns the HIR
    /// initializer and the (possibly completed) object type. `is_static`
    /// requires constant expressions.
    pub(crate) fn initializer(&mut self, ty: QualType, init: &ast::Initializer, is_static: bool) -> SResult<(Initializer, QualType)> {
        match init {
            ast::Initializer::Expr(e) => {
                // String literal initializing a char array.
                if let (TypeKind::Array(elem, len), ast::ExprKind::StrLit(bytes)) = (self.types.kind(ty.ty).clone(), &e.kind) {
                    if self.types.int_kind(elem.ty).is_some_and(|k| k.size() == 1) {
                        return self.string_init(ty, elem, len, bytes, e.span);
                    }
                }
                if self.types.is_array(ty.ty) {
                    return self.error(e.span, "array initializer must be an initializer list or string literal");
                }
                let v = self.scalar_init(ty, e, is_static)?;
                Ok((v, ty))
            }
            ast::Initializer::List(list) => {
                let mut cur = Cursor { items: &list.items, pos: 0 };
                let (init, ty) = self.init_object(ty, &mut cur, true, is_static, list.span)?;
                if cur.pos < cur.items.len() {
                    self.warn(cur.items[cur.pos].init.span(), "excess elements in initializer");
                }
                Ok((init, ty))
            }
        }
    }

    /// Initialize an object of type `ty` from a brace list (compound literals).
    pub(crate) fn initializer_list_for(&mut self, ty: QualType, list: &ast::InitList, is_static: bool) -> SResult<(Initializer, QualType)> {
        let mut cur = Cursor { items: &list.items, pos: 0 };
        let (init, ty) = self.init_object(ty, &mut cur, true, is_static, list.span)?;
        if cur.pos < cur.items.len() {
            self.warn(cur.items[cur.pos].init.span(), "excess elements in initializer");
        }
        Ok((init, ty))
    }

    fn string_init(&mut self, ty: QualType, elem: QualType, len: Option<u64>, bytes: &[u8], span: Span) -> SResult<(Initializer, QualType)> {
        let n = bytes.len() as u64;
        let len = match len {
            Some(l) => {
                if n > l {
                    return self.error(span, format!("initializer-string for char array is too long ({n} chars, array holds {l})"));
                }
                if n == l {
                    self.warn(span, "initializer-string for char array is too long; terminating NUL dropped");
                }
                l
            }
            None => n + 1,
        };
        let mut v = bytes.to_vec();
        v.resize(len as usize, 0);
        let t = self.types.array_of(elem, Some(len));
        Ok((Initializer::Bytes(v), QualType { ty: t, quals: ty.quals }))
    }

    fn scalar_init(&mut self, ty: QualType, e: &ast::Expr, is_static: bool) -> SResult<Initializer> {
        let v = self.expr_rvalue(e)?;
        if self.types.is_record(ty.ty) {
            if self.types.main_variant(v.type_id()) != self.types.main_variant(ty.ty) {
                return self.error(e.span, format!("initializing '{}' with an expression of incompatible type '{}'", self.type_name(ty), self.type_name(v.ty)));
            }
            if is_static {
                return self.error(e.span, "initializer element is not a compile-time constant");
            }
            return Ok(Initializer::Scalar(v));
        }
        let v = self.convert_assign(v, ty, "initializing")?;
        if is_static {
            match crate::const_eval::eval(&v, &self.types) {
                // G13: gcc folds a constant complex product or quotient with
                // MPC (correctly rounded, no __mulXc3 / __divXc3 at run
                // time); frcc does not reproduce that rounding.
                None if crate::const_eval::complex_fold(&v, &self.types) => {
                    return self.unsupported(e.span, "constant folding of a complex multiplication or division in a static initializer (gcc folds it with correct rounding)");
                }
                None => return self.error(e.span, "initializer element is not a compile-time constant"),
                // G10: each thread has its own instance of a thread-local
                // object, so its address is not a link-time constant (gcc:
                // "initializer element is not constant").
                Some(crate::const_eval::ConstValue::Addr { base: crate::const_eval::AddrBase::Global(g), .. }) if self.module.globals[g.0 as usize].thread_local => {
                    let name = self.module.globals[g.0 as usize].name.clone();
                    return self.error(e.span, format!("initializer element is not a compile-time constant (the address of thread-local '{name}' differs between threads)"));
                }
                Some(_) => {}
            }
        }
        Ok(Initializer::Scalar(v))
    }

    /// Initialize an object of type `ty` from the cursor. `braced` is true
    /// when this object's initializer is its own brace list (so the cursor
    /// is fully owned by it); otherwise brace elision is in effect and we
    /// consume only as many items as the object has subobjects.
    fn init_object(&mut self, ty: QualType, cur: &mut Cursor<'_>, braced: bool, is_static: bool, span: Span) -> SResult<(Initializer, QualType)> {
        match self.types.kind(ty.ty).clone() {
            TypeKind::Array(elem, len) => {
                let elem_size = self.types.size_of(elem.ty).expect("complete element");
                let mut fields: Vec<FieldInit> = Vec::new();
                let mut index: u64 = 0;
                let mut max_index: u64 = 0;
                // String literal in braces: `char s[] = {"abc"}`.
                if braced && cur.items.len() == 1 && cur.items[0].designators.is_empty() {
                    if let ast::Initializer::Expr(e) = &cur.items[0].init {
                        if let ast::ExprKind::StrLit(bytes) = &e.kind {
                            if self.types.int_kind(elem.ty).is_some_and(|k| k.size() == 1) {
                                cur.pos += 1;
                                return self.string_init(ty, elem, len, bytes, e.span);
                            }
                        }
                    }
                }
                while cur.pos < cur.items.len() {
                    let item = &cur.items[cur.pos];
                    if let Some(first) = item.designators.first() {
                        if !braced {
                            // Designator belongs to an enclosing object.
                            break;
                        }
                        let Some((lo, hi)) = self.index_designator(first, len)? else {
                            return self.error(item.init.span(), "field designator cannot initialize an array");
                        };
                        let (sub, sub_ty) = self.init_designated(elem, item, 1, cur, is_static)?;
                        for (k, init) in self.replicate_range(sub, hi - lo + 1).into_iter().enumerate() {
                            fields.push(FieldInit { offset: (lo + k as u64) * elem_size, ty: sub_ty, init, bit: None });
                        }
                        index = hi + 1;
                        max_index = max_index.max(index);
                        continue;
                    }
                    if let Some(l) = len {
                        if index >= l {
                            if braced {
                                self.warn(item.init.span(), "excess elements in array initializer");
                                cur.pos = cur.items.len();
                            }
                            break;
                        }
                    }
                    let (sub, sub_ty) = self.init_subobject(elem, cur, is_static)?;
                    fields.push(FieldInit { offset: index * elem_size, ty: sub_ty, init: sub, bit: None });
                    index += 1;
                    max_index = max_index.max(index);
                }
                let len = match len {
                    Some(l) => l,
                    None => {
                        if max_index == 0 {
                            return self.error(span, "cannot determine array length from an empty initializer");
                        }
                        max_index
                    }
                };
                let t = self.types.array_of(elem, Some(len));
                Ok((Initializer::Fields(fields), QualType { ty: t, quals: ty.quals }))
            }
            TypeKind::Record(r) => {
                let Some(rfields) = self.types.record(r).fields.clone() else {
                    return self.error(span, format!("initializing incomplete type '{}'", self.type_name(ty)));
                };
                let is_union = self.types.record(r).is_union;
                let mut fields: Vec<FieldInit> = Vec::new();
                let mut fi: usize = 0;
                while cur.pos < cur.items.len() {
                    let item = &cur.items[cur.pos];
                    if let Some(first) = item.designators.first() {
                        if !braced {
                            break;
                        }
                        let Designator::Member(m) = first else {
                            return self.error(item.init.span(), "array designator cannot initialize a struct or union");
                        };
                        let Some(pos) = self.types.field_path_start(r, m.name) else {
                            return self.error(m.span, format!("field designator '{}' does not refer to any field in type '{}'", self.name(m.name), self.type_name(ty)));
                        };
                        fi = pos;
                        let f = rfields[fi].clone();
                        self.check_not_flexible(r, fi, m.span)?;
                        // A designator naming a member of an anonymous member
                        // descends into it with the same designator.
                        let depth = usize::from(f.name.is_some());
                        let (sub, sub_ty) = self.init_designated(f.ty, item, depth, cur, is_static)?;
                        fields.push(FieldInit { offset: f.offset, ty: sub_ty, init: sub, bit: f.bit });
                        fi += 1;
                        if is_union {
                            break;
                        }
                        continue;
                    }
                    if fi >= rfields.len() || (is_union && fi > 0) {
                        if braced {
                            self.warn(item.init.span(), "excess elements in struct initializer");
                            cur.pos = cur.items.len();
                        }
                        break;
                    }
                    let f = rfields[fi].clone();
                    self.check_not_flexible(r, fi, item.init.span())?;
                    let (sub, sub_ty) = self.init_subobject(f.ty, cur, is_static)?;
                    fields.push(FieldInit { offset: f.offset, ty: sub_ty, init: sub, bit: f.bit });
                    fi += 1;
                    if is_union {
                        break;
                    }
                }
                Ok((Initializer::Fields(fields), ty))
            }
            _ => {
                // Scalar: take one item; braces around a scalar are allowed.
                if cur.pos >= cur.items.len() {
                    if braced {
                        return Ok((Initializer::Zero, ty));
                    }
                    return self.error(span, "missing initializer");
                }
                let item = &cur.items[cur.pos];
                if !item.designators.is_empty() {
                    return self.error(item.init.span(), "designator in initializer for scalar type");
                }
                cur.pos += 1;
                match &item.init {
                    ast::Initializer::Expr(e) => Ok((self.scalar_init(ty, e, is_static)?, ty)),
                    ast::Initializer::List(l) => {
                        if l.items.len() != 1 {
                            if l.items.is_empty() {
                                return Ok((Initializer::Zero, ty));
                            }
                            self.warn(l.span, "too many braces around scalar initializer");
                        }
                        let mut inner = Cursor { items: &l.items, pos: 0 };
                        let r = self.init_object(ty, &mut inner, true, is_static, l.span)?;
                        if inner.pos < inner.items.len() {
                            self.warn(l.span, "excess elements in scalar initializer");
                        }
                        Ok(r)
                    }
                }
            }
        }
    }

    /// Initialize a subobject of type `ty` from the next item(s): either a
    /// nested brace list or, with brace elision, items consumed in place.
    fn init_subobject(&mut self, ty: QualType, cur: &mut Cursor<'_>, is_static: bool) -> SResult<(Initializer, QualType)> {
        let item = &cur.items[cur.pos];
        match &item.init {
            ast::Initializer::List(l) => {
                cur.pos += 1;
                let mut inner = Cursor { items: &l.items, pos: 0 };
                let r = self.init_object(ty, &mut inner, true, is_static, l.span)?;
                if inner.pos < inner.items.len() {
                    self.warn(inner.items[inner.pos].init.span(), "excess elements in initializer");
                }
                Ok(r)
            }
            ast::Initializer::Expr(e) => {
                let aggregate = self.types.is_array(ty.ty) || self.types.is_record(ty.ty);
                if aggregate {
                    // A string literal may initialize a char array directly.
                    if let (TypeKind::Array(elem, len), ast::ExprKind::StrLit(bytes)) = (self.types.kind(ty.ty).clone(), &e.kind) {
                        if self.types.int_kind(elem.ty).is_some_and(|k| k.size() == 1) {
                            cur.pos += 1;
                            return self.string_init(ty, elem, len, bytes, e.span);
                        }
                    }
                    // A struct rvalue of the same type initializes the whole object.
                    if self.types.is_record(ty.ty) {
                        let before = self.stats.expressions_typed;
                        if let Ok(v) = self.peek_expr_type(e) {
                            // (or a variant of it, §35)
                            if self.types.main_variant(v) == self.types.main_variant(ty.ty) {
                                cur.pos += 1;
                                return Ok((self.scalar_init(ty, e, is_static)?, ty));
                            }
                        }
                        self.stats.expressions_typed = before;
                    }
                    // Brace elision: consume items for this aggregate.
                    self.init_object(ty, cur, false, is_static, e.span)
                } else {
                    cur.pos += 1;
                    Ok((self.scalar_init(ty, e, is_static)?, ty))
                }
            }
        }
    }

    /// Initialize via a designator chain `item.designators[depth..]`.
    fn init_designated(&mut self, ty: QualType, item: &DesignatedInit, depth: usize, cur: &mut Cursor<'_>, is_static: bool) -> SResult<(Initializer, QualType)> {
        if depth >= item.designators.len() {
            // Designator exhausted: initialize `ty` from item.init.
            cur.pos += 1;
            return match &item.init {
                ast::Initializer::List(l) => {
                    let mut inner = Cursor { items: &l.items, pos: 0 };
                    let r = self.init_object(ty, &mut inner, true, is_static, l.span)?;
                    if inner.pos < inner.items.len() {
                        self.warn(inner.items[inner.pos].init.span(), "excess elements in initializer");
                    }
                    Ok(r)
                }
                ast::Initializer::Expr(e) => {
                    if let (TypeKind::Array(elem, len), ast::ExprKind::StrLit(bytes)) = (self.types.kind(ty.ty).clone(), &e.kind) {
                        if self.types.int_kind(elem.ty).is_some_and(|k| k.size() == 1) {
                            return self.string_init(ty, elem, len, bytes, e.span);
                        }
                    }
                    if self.types.is_array(ty.ty) {
                        return self.error(e.span, "array initializer must be an initializer list or string literal");
                    }
                    Ok((self.scalar_init(ty, e, is_static)?, ty))
                }
            };
        }
        match (&item.designators[depth], self.types.kind(ty.ty).clone()) {
            (d @ (Designator::Index(_) | Designator::IndexRange(..)), TypeKind::Array(elem, len)) => {
                let (lo, hi) = self.index_designator(d, len)?.expect("an index designator");
                let elem_size = self.types.size_of(elem.ty).expect("complete");
                let (sub, sub_ty) = self.init_designated(elem, item, depth + 1, cur, is_static)?;
                let l = len.unwrap_or(hi + 1);
                let t = self.types.array_of(elem, Some(l));
                let fields = self
                    .replicate_range(sub, hi - lo + 1)
                    .into_iter()
                    .enumerate()
                    .map(|(k, init)| FieldInit { offset: (lo + k as u64) * elem_size, ty: sub_ty, init, bit: None })
                    .collect();
                Ok((Initializer::Fields(fields), QualType { ty: t, quals: ty.quals }))
            }
            (Designator::Member(m), TypeKind::Record(r)) => {
                let Some(rfields) = self.types.record(r).fields.clone() else {
                    return self.error(m.span, format!("initializing incomplete type '{}'", self.type_name(ty)));
                };
                let Some(pos) = self.types.field_path_start(r, m.name) else {
                    return self.error(m.span, format!("field designator '{}' does not refer to any field in type '{}'", self.name(m.name), self.type_name(ty)));
                };
                let f = rfields[pos].clone();
                self.check_not_flexible(r, pos, m.span)?;
                let next = if f.name.is_some() { depth + 1 } else { depth };
                let (sub, sub_ty) = self.init_designated(f.ty, item, next, cur, is_static)?;
                Ok((Initializer::Fields(vec![FieldInit { offset: f.offset, ty: sub_ty, init: sub, bit: f.bit }]), ty))
            }
            (Designator::Index(ie) | Designator::IndexRange(ie, _), _) => self.error(ie.span, format!("array designator cannot initialize non-array type '{}'", self.type_name(ty))),
            (Designator::Member(m), _) => self.error(m.span, format!("field designator cannot initialize non-struct type '{}'", self.type_name(ty))),
        }
    }

    /// The element range an array designator `[i]` or GNU `[i ... j]`
    /// names (inclusive), checked against the bounds; `None` for a member
    /// designator.
    fn index_designator(&mut self, d: &Designator, len: Option<u64>) -> SResult<Option<(u64, u64)>> {
        let (first, last) = match d {
            Designator::Index(e) => (e, None),
            Designator::IndexRange(a, b) => (a, Some(b)),
            Designator::Member(_) => return Ok(None),
        };
        let value = |s: &mut Self, e: &ast::Expr| -> SResult<u64> {
            let ix = s.expr_rvalue(e)?;
            let v = s.int_const(&ix, e.span)?;
            if v < 0 {
                return s.error(e.span, "array designator value is negative");
            }
            if let Some(l) = len {
                if v as u64 >= l {
                    return s.error(e.span, format!("array designator index ({v}) exceeds array bounds ({l})"));
                }
            }
            Ok(v as u64)
        };
        let lo = value(self, first)?;
        let hi = match last {
            Some(e) => value(self, e)?,
            None => lo,
        };
        if hi < lo {
            return self.error(first.span.to(last.map_or(first.span, |e| e.span)), "empty index range in initializer");
        }
        Ok(Some((lo, hi)))
    }

    /// The initializers of the `count` elements a GNU range designator
    /// `[first ... last] = init` names: `init` for each. A value that is
    /// not a constant is evaluated once, as gcc does: the first element
    /// stores it in a temporary (`tmp = value`) and the others read that
    /// (the elements are initialized in order).
    fn replicate_range(&mut self, init: Initializer, count: u64) -> Vec<Initializer> {
        if count == 1 {
            return vec![init];
        }
        let mut firsts = None;
        let mut rest = None;
        self.split_once_evaluated(&init, &mut firsts, &mut rest);
        let (first, rest) = (firsts.unwrap_or_else(|| init.clone()), rest.unwrap_or(init));
        let mut out = vec![first];
        out.extend((1..count).map(|_| rest.clone()));
        out
    }

    /// `first`: `init` with every non-constant value stored in a fresh
    /// temporary; `rest`: the same with those values read from it. Both are
    /// left `None` when `init` has no such value.
    fn split_once_evaluated(&mut self, init: &Initializer, first: &mut Option<Initializer>, rest: &mut Option<Initializer>) {
        use crate::hir::{Expr, ExprKind as K};
        fn walk(s: &mut Sema<'_>, init: &Initializer, changed: &mut bool) -> (Initializer, Initializer) {
            match init {
                Initializer::Scalar(e) if s.in_function() && crate::const_eval::eval(e, &s.types).is_none() => {
                    *changed = true;
                    let name = s.interner.intern("<range value>");
                    let ty = e.ty.unqualified();
                    let tmp = s.new_local(name, ty, e.span);
                    let place = Expr { kind: K::Local(tmp), ty, span: e.span };
                    let store = Expr { kind: K::Assign { place: Box::new(place.clone()), value: Box::new(e.clone()) }, ty, span: e.span };
                    let read = Expr { kind: K::Load(Box::new(place)), ty, span: e.span };
                    (Initializer::Scalar(store), Initializer::Scalar(read))
                }
                Initializer::Fields(fs) => {
                    let (mut a, mut b) = (Vec::with_capacity(fs.len()), Vec::with_capacity(fs.len()));
                    for f in fs {
                        let (x, y) = walk(s, &f.init, changed);
                        a.push(FieldInit { init: x, ..f.clone() });
                        b.push(FieldInit { init: y, ..f.clone() });
                    }
                    (Initializer::Fields(a), Initializer::Fields(b))
                }
                other => (other.clone(), other.clone()),
            }
        }
        let mut changed = false;
        let (a, b) = walk(self, init, &mut changed);
        if changed {
            *first = Some(a);
            *rest = Some(b);
        }
    }

    fn check_not_flexible(&mut self, r: crate::types::RecordId, index: usize, span: frc_diagnostics::Span) -> SResult<()> {
        let rec = self.types.record(r);
        if rec.has_flexible && rec.fields.as_ref().is_some_and(|f| index + 1 == f.len()) {
            return self.error(span, "initialization of a flexible array member is not supported");
        }
        Ok(())
    }

    /// Type of an expression without committing diagnostics (used to decide
    /// between whole-struct initialization and brace elision).
    fn peek_expr_type(&mut self, e: &ast::Expr) -> SResult<crate::types::TypeId> {
        // Only simple forms can denote a struct rvalue: identifiers,
        // member accesses, derefs, calls. Analyze and discard.
        let saved = self.diags.len();
        let r = self.expr(e).map(|x| {
            let x = self.rvalue(x);
            let _ = matches!(x.kind, ExprKind::Load(_));
            x.type_id()
        });
        if self.diags.len() != saved {
            // Diagnostics were emitted: discard them, the caller re-runs for real.
            self.diags.truncate(saved);
            return Err(crate::SemaError);
        }
        r
    }
}
