//! `VTable` implementation for [`RopeString`].
//!
//! A rope is the result of `+` on two strings whose combined length is large
//! enough that copying both into a fresh buffer on every append would make a
//! loop that grows an accumulator quadratic. It keeps the two operands apart and
//! only builds the flat sequence string the first time something asks for the
//! characters, caching that result so repeated character reads stay O(1).
use std::cell::{Cell, UnsafeCell};
use std::ptr::NonNull;

use crate::iter::CodePointsIter;
use crate::vtable::JsStringVTable;
use crate::{JsStr, JsString, JsStringKind, alloc_overflow};

/// Two strings kept side by side until the characters are needed.
#[repr(C)]
pub(crate) struct RopeString {
    /// Embedded `VTable` - must be the first field for vtable dispatch.
    vtable: JsStringVTable,
    refcount: Cell<usize>,
    left: JsString,
    right: JsString,
    /// The flattened result, built on the first [`rope_as_str`] and reused
    /// afterwards so that reading the same rope twice does not copy it twice.
    flat: UnsafeCell<Option<JsString>>,
}

/// One step of a flattening traversal: a rope still to descend into, or a leaf
/// whose characters are already contiguous.
enum Item<'a> {
    Rope(&'a RopeString),
    Leaf(JsStr<'a>),
}

impl RopeString {
    /// Allocates a rope over `left` and `right`, taking ownership of both.
    #[must_use]
    pub(crate) fn new(left: JsString, right: JsString) -> NonNull<Self> {
        let Some(len) = left.len().checked_add(right.len()) else {
            alloc_overflow()
        };
        let rope = Box::new(RopeString {
            vtable: JsStringVTable {
                clone: rope_clone,
                drop: rope_drop,
                as_str: rope_as_str,
                code_points: rope_code_points,
                refcount: rope_refcount,
                len,
                kind: JsStringKind::Rope,
            },
            refcount: Cell::new(1),
            left,
            right,
            flat: UnsafeCell::new(None),
        });
        NonNull::from(Box::leak(rope))
    }

    /// The flattened string, when it has already been built.
    ///
    /// The returned reference is valid for as long as `self`: the cell is
    /// written once, on the first [`RopeString::flatten`], and only read after.
    fn cached(&self) -> Option<&JsString> {
        // SAFETY: `flat` is only ever written once, by `flatten`, which has an
        // exclusive view of the cell while the write happens; every read either
        // happens before that write or sees the value it left behind.
        unsafe { (*self.flat.get()).as_ref() }
    }

    /// The flattened string, building it if this is the first read.
    fn flatten(&self) -> &JsString {
        if let Some(flat) = self.cached() {
            return flat;
        }
        let mut pieces = Vec::new();
        self.collect(&mut pieces);
        let flat = JsString::concat_array(&pieces);
        // SAFETY: see `cached`; a second writer would store an equal string.
        unsafe { *self.flat.get() = Some(flat) };
        self.cached().expect("flatten just stored the result")
    }

    /// Appends the leaves of this rope, left to right, to `pieces`.
    ///
    /// The traversal is iterative so that the left-leaning spine a concatenation
    /// loop builds cannot overflow the stack, and it descends into child ropes
    /// rather than flattening them, which keeps a whole flatten a single copy.
    fn collect<'a>(&'a self, pieces: &mut Vec<JsStr<'a>>) {
        fn item<'a>(child: &'a JsString) -> Item<'a> {
            if let JsStringKind::Rope = child.kind() {
                // SAFETY: just checked the kind.
                let rope = unsafe { child.as_inner::<RopeString>() };
                return match rope.cached() {
                    Some(flat) => Item::Leaf(flat.as_str()),
                    None => Item::Rope(rope),
                };
            }
            Item::Leaf(child.as_str())
        }

        let mut pending = vec![Item::Rope(self)];
        while let Some(next) = pending.pop() {
            match next {
                Item::Leaf(piece) => pieces.push(piece),
                Item::Rope(rope) => {
                    // Pushed right first, so that the left operand is emitted
                    // before the right one.
                    pending.push(item(&rope.right));
                    pending.push(item(&rope.left));
                }
            }
        }
    }
}

#[inline]
fn rope_clone(vtable: NonNull<JsStringVTable>) -> JsString {
    // SAFETY: This is part of the correct vtable which is validated on construction.
    let this: &RopeString = unsafe { vtable.cast().as_ref() };
    this.refcount.set(this.refcount.get() + 1);
    // SAFETY: validated the string outside this function.
    unsafe { JsString::from_ptr(vtable) }
}

#[inline]
fn rope_drop(vtable: NonNull<JsStringVTable>) {
    // SAFETY: This is part of the correct vtable which is validated on construction.
    let this: &RopeString = unsafe { vtable.cast().as_ref() };
    let Some(remaining) = this.refcount.get().checked_sub(1) else {
        return;
    };
    this.refcount.set(remaining);
    if remaining != 0 {
        return;
    }

    // Take the children and the cached flattening out of this rope, then release
    // them iteratively: a concatenation loop builds a spine as deep as the
    // number of appends, which a recursive drop would not survive.
    let mut pending = Vec::new();
    // SAFETY: this is the last reference, so nothing else can observe the fields
    // we move out of. The allocation is released with `dealloc` rather than by
    // dropping the box, because its fields have already been moved into
    // `pending` and drop glue would release them a second time.
    unsafe {
        pending.push(std::ptr::read(&this.left));
        pending.push(std::ptr::read(&this.right));
        pending.extend(std::ptr::read(this.flat.get()));
        std::alloc::dealloc(
            vtable.as_ptr().cast(),
            std::alloc::Layout::new::<RopeString>(),
        );
    }
    while let Some(mut child) = pending.pop() {
        if let JsStringKind::Rope = child.kind() {
            let raw = child.into_raw();
            // SAFETY: just checked the kind, so `raw` points at a `RopeString`.
            let rope: &RopeString = unsafe { raw.cast().as_ref() };
            if rope.refcount.get() == 1 {
                // SAFETY: as above, this reference was the only owner.
                unsafe {
                    pending.push(std::ptr::read(&rope.left));
                    pending.push(std::ptr::read(&rope.right));
                    pending.extend(std::ptr::read(rope.flat.get()));
                    std::alloc::dealloc(
                        raw.as_ptr().cast(),
                        std::alloc::Layout::new::<RopeString>(),
                    );
                }
                continue;
            }
            // Not ours alone: put the reference back and release it normally.
            // SAFETY: `raw` came from `into_raw` on this same child above.
            child = unsafe { JsString::from_raw(raw) };
        }
        drop(child);
    }
}

#[inline]
fn rope_as_str(vtable: NonNull<JsStringVTable>) -> JsStr<'static> {
    // SAFETY: This is part of the correct vtable which is validated on construction.
    let this: &RopeString = unsafe { vtable.cast().as_ref() };
    // SAFETY: the flattening lives in `this`, which outlives the returned slice.
    unsafe { this.flatten().as_str().as_static() }
}

#[inline]
fn rope_code_points(vtable: NonNull<JsStringVTable>) -> CodePointsIter<'static> {
    CodePointsIter::new(rope_as_str(vtable))
}

#[inline]
fn rope_refcount(vtable: NonNull<JsStringVTable>) -> Option<usize> {
    // SAFETY: This is part of the correct vtable which is validated on construction.
    let this: &RopeString = unsafe { vtable.cast().as_ref() };
    Some(this.refcount.get())
}
