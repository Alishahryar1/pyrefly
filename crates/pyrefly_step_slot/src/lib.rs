/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Lock-free storage for the data of one step of a Pyrefly module.
//!
//! A slot holds a strong reference to its value as a raw `Arc` pointer. Only the thread that holds
//! the module's computing flag publishes into a slot or removes its value, though any thread may
//! evict a value published as evictable. A slot only ever goes from empty to filled
//! ([`StepSlot::publish`]) or from filled to empty ([`StepSlot::remove`], [`StepSlot::evict`]).
//! Publishing frees nothing, so it needs no coordination with readers. Removing does: a reader may have loaded the
//! pointer and not yet taken its own reference. Removal therefore hands the slot's reference to
//! the module's [`Reclaim`], which drops it as soon as no reader can still hold the pointer: at
//! once, or when the last such reader leaves.
//!
//! Readers that can prove no removal can happen while they read (the module is checked in the
//! current epoch and the value was not published as evictable) read the pointer directly. Every
//! other reader announces itself to the [`Reclaim`] for the few instructions of its read.
//!
//! Built with `--cfg loom`, the crate uses loom's atomics, mutex and `Arc`, and its tests are loom
//! models, so loom checks the same code that the type checker runs.

use std::fmt;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::mem;
use std::ptr;
use std::sync::PoisonError;

use crate::sync::Arc;
use crate::sync::AtomicPtr;
use crate::sync::AtomicU64;
use crate::sync::Mutex;
use crate::sync::Ordering;
use crate::sync::take_exclusive;

#[cfg(not(loom))]
mod sync {
    use std::mem;
    use std::ptr;
    pub use std::sync::Arc;
    pub use std::sync::Mutex;
    pub use std::sync::atomic::AtomicPtr;
    pub use std::sync::atomic::AtomicU64;
    pub use std::sync::atomic::Ordering;

    /// Empty `ptr` through exclusive access, which needs no atomic operation.
    pub fn take_exclusive<T>(ptr: &mut AtomicPtr<T>) -> *mut T {
        mem::replace(ptr.get_mut(), ptr::null_mut())
    }
}

#[cfg(loom)]
mod sync {
    use std::mem;
    use std::ptr;

    pub use loom::sync::Arc;
    pub use loom::sync::Mutex;
    pub use loom::sync::atomic::AtomicPtr;
    pub use loom::sync::atomic::AtomicU64;
    pub use loom::sync::atomic::Ordering;

    /// Empty `ptr` through exclusive access, which needs no atomic operation.
    pub fn take_exclusive<T>(ptr: &mut AtomicPtr<T>) -> *mut T {
        ptr.with_mut(|ptr| mem::replace(ptr, ptr::null_mut()))
    }
}

#[cfg(all(test, loom))]
mod loom_tests;

/// Tag bit of a slot pointer: the value can be removed while the module is checked.
const EVICTABLE: usize = 1;

/// Flag bit of [`Reclaim::state`]: references are waiting in [`Reclaim::retired`].
const PENDING: u64 = 1 << 63;

/// The readers of a module's slots that may race a removal, and the references removed while
/// such readers may still use them.
///
/// The low bits of `state` count the readers inside [`Reclaim::read`]. A removed reference is
/// freed only once that count has been zero after the removal, because a reader that loaded the
/// removed pointer entered before the removal and stays counted until it has its own reference.
///
/// Every access to `state` is a read-modify-write, so the accesses are totally ordered and each
/// reads the latest value. A retired reference is freed only after a claim, and a reader's entry
/// either follows the claim, and acquires the removals of the references it frees, or precedes it,
/// and the claim fails while the reader is counted. Acquire and release orderings are therefore
/// enough; no access needs `SeqCst`.
#[derive(Default)]
pub struct Reclaim {
    state: AtomicU64,
    retired: Mutex<Vec<Retired>>,
}

impl Debug for Reclaim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reclaim").finish_non_exhaustive()
    }
}

impl Reclaim {
    /// Run `f` while counted as a reader, so that no reference removed meanwhile is freed.
    fn read<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Exit<'a>(&'a Reclaim);
        impl Drop for Exit<'_> {
            fn drop(&mut self) {
                // The last reader out frees what was removed while it read. Release: the reader's
                // accesses happen before the free of whoever claims after this exit.
                if self.0.state.fetch_sub(1, Ordering::Release) == PENDING | 1 {
                    self.0.free();
                }
            }
        }
        // Acquire: if a claim precedes this entry, the removals of the references it freed are
        // visible, so the read cannot load a freed pointer.
        self.state.fetch_add(1, Ordering::Acquire);
        let _exit = Exit(self);
        f()
    }

    /// Take over the reference that `raw` stands for, which was removed from a slot, and return a
    /// new reference to its value. Readers may still hold the pointer, so the removed reference is
    /// dropped once none can.
    ///
    /// # Safety
    /// `raw` is an owned reference to a live `Arc<T>`.
    unsafe fn retire<T: Send + Sync>(&self, raw: *const T) -> Arc<T> {
        // SAFETY: the reference that `raw` stands for keeps the count positive until it is dropped.
        let value = unsafe {
            Arc::increment_strong_count(raw);
            Arc::from_raw(raw)
        };
        // Nothing panics while the lock is held, so the lock is never poisoned.
        self.retired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            // SAFETY: by the caller.
            .push(unsafe { Retired::new(raw) });
        // Relaxed: readers learn of the removal through the claim, and a claim that sees `PENDING`
        // takes the lock after the push.
        if self.state.fetch_or(PENDING, Ordering::Relaxed) & !PENDING == 0 {
            self.free();
        }
        value
    }

    /// Drop the retired references if no reader is counted.
    ///
    /// The claim (clearing `PENDING` while the count is zero) and the take happen under the lock
    /// that [`Reclaim::retire`] pushes under, so every reference taken was removed before a moment
    /// with no reader: whoever loaded its pointer has its own reference by then.
    fn free(&self) {
        let freed = {
            let mut retired = self.retired.lock().unwrap_or_else(PoisonError::into_inner);
            // Acquire: the exits of all earlier readers happen before the free. Release: a reader
            // that enters after the claim still sees the removals of the references it takes.
            if self
                .state
                .compare_exchange(PENDING, 0, Ordering::AcqRel, Ordering::Relaxed)
                .is_err()
            {
                // A reader is counted, and it frees when it leaves.
                return;
            }
            mem::take(&mut *retired)
        };
        drop(freed);
    }
}

/// A strong reference removed from a slot, waiting until it can be dropped.
struct Retired {
    raw: *const (),
    drop: unsafe fn(*const ()),
}

// SAFETY: a `Retired` owns an `Arc<T>` with `T: Send + Sync`, which any thread may drop.
unsafe impl Send for Retired {}

impl Retired {
    /// Take over the reference that `raw`, from `Arc::into_raw`, stands for.
    ///
    /// # Safety
    /// `raw` is an owned reference to a live `Arc<T>`.
    unsafe fn new<T: Send + Sync>(raw: *const T) -> Self {
        /// # Safety
        /// As for [`Retired::new`].
        unsafe fn drop_arc<T>(raw: *const ()) {
            // SAFETY: by the caller.
            drop(unsafe { Arc::from_raw(raw.cast::<T>()) });
        }
        Self {
            raw: raw.cast(),
            drop: drop_arc::<T>,
        }
    }
}

impl Drop for Retired {
    fn drop(&mut self) {
        // SAFETY: `Retired::new` took over a live reference of the type `drop` drops.
        unsafe { (self.drop)(self.raw) }
    }
}

/// The data of one step of a module, in a slot that is filled at most once between removals.
#[derive(Debug)]
pub struct StepSlot<T> {
    /// `Arc::into_raw` of the value, tagged with [`EVICTABLE`], or null.
    ptr: AtomicPtr<T>,
    /// The slot owns a strong reference to `T`.
    _owns: PhantomData<Arc<T>>,
}

impl<T: Send + Sync + 'static> StepSlot<T> {
    /// A slot holding `value`, which, if `evictable`, may be removed while its module is
    /// checked, as for [`StepSlot::publish`].
    pub fn new(value: Option<Arc<T>>, evictable: bool) -> Self {
        Self {
            ptr: AtomicPtr::new(value.map_or(ptr::null_mut(), |value| tag(value, evictable))),
            _owns: PhantomData,
        }
    }

    /// Fill the empty slot. `evictable` says whether the value may be removed while its module is
    /// checked, so that readers know they must announce themselves.
    ///
    /// Only one thread at a time publishes into a slot: the holder of its module's computing flag.
    pub fn publish(&self, value: Arc<T>, evictable: bool) {
        assert!(
            self.ptr.load(Ordering::Relaxed).is_null(),
            "a step slot is filled only when empty"
        );
        // Release: a reader that loads the pointer sees the value's contents.
        self.ptr.store(tag(value, evictable), Ordering::Release);
    }

    /// Empty the slot of an evictable value, returning a reference to it, or `None` if the slot is
    /// empty or another eviction took its value. The slot's reference goes to `reclaim`.
    ///
    /// Any thread may evict, even alongside another eviction: readers of evictable values always
    /// announce themselves, and only the evictable value loaded here is removed.
    ///
    /// # Safety
    /// `reclaim` is the [`Reclaim`] that every read of the slot counts itself in, and no
    /// [`StepSlot::remove`] runs meanwhile.
    pub unsafe fn evict(&self, reclaim: &Reclaim) -> Option<Arc<T>> {
        let raw = self.ptr.load(Ordering::Relaxed);
        if raw.is_null() {
            return None;
        }
        assert!(
            raw.addr() & EVICTABLE != 0,
            "only a value published as evictable is evicted"
        );
        // Remove exactly the evictable value checked above; if it is gone, another eviction took
        // it. Acquire: the evicting thread may not have seen the value's publication,
        // and `Reclaim::retire` takes a reference to the value. Readers learn of the removal
        // through the claim in `Reclaim::free`.
        self.ptr
            .compare_exchange(raw, ptr::null_mut(), Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        // SAFETY: the exchange moved the slot's reference out of the slot.
        Some(unsafe { reclaim.retire(untag(raw)) })
    }

    /// Empty the slot, returning a reference to its value. The slot's reference goes to `reclaim`.
    ///
    /// # Safety
    /// `reclaim` is the [`Reclaim`] that every read of the slot counts itself in, and no
    /// [`StepSlot::with`] that claims `stable` can run meanwhile.
    pub unsafe fn remove(&self, reclaim: &Reclaim) -> Option<Arc<T>> {
        // Relaxed: readers learn of the removal through the claim in `Reclaim::free`, and the
        // remover holds the computing flag, which orders this after the value's publication.
        let raw = self.ptr.swap(ptr::null_mut(), Ordering::Relaxed);
        if raw.is_null() {
            return None;
        }
        // SAFETY: a non-null slot pointer is the untagged `Arc::into_raw` of the slot's reference,
        // which the swap moved out of the slot.
        Some(unsafe { reclaim.retire(untag(raw)) })
    }

    /// A reference to the value, as its writer.
    ///
    /// # Safety
    /// The caller is the only thread that publishes into or removes from the slot, and no thread
    /// evicts its value while this runs.
    pub unsafe fn get_exclusive(&self) -> Option<Arc<T>> {
        // Relaxed: the computing flag orders this after the value's publication.
        let raw = untag(self.ptr.load(Ordering::Relaxed));
        // SAFETY: a non-null pointer is the slot's reference, which by the caller is not dropped
        // meanwhile, so the count is positive and the new reference is the returned `Arc`'s.
        (!raw.is_null()).then(|| unsafe {
            Arc::increment_strong_count(raw);
            Arc::from_raw(raw)
        })
    }

    /// Read the value.
    ///
    /// # Safety
    /// `reclaim` is the [`Reclaim`] that every removal and eviction of the slot retires its value
    /// to. If `stable`, [`StepSlot::remove`] cannot run while `f` runs (an evictable value can
    /// still be evicted).
    pub unsafe fn with<R>(
        &self,
        stable: bool,
        reclaim: &Reclaim,
        f: impl FnOnce(Option<&T>) -> R,
    ) -> R {
        let read = |raw: *const T| {
            // SAFETY: `with_raw` keeps a non-null pointer alive while this runs.
            f((!raw.is_null()).then(|| unsafe { &*raw }))
        };
        // SAFETY: by the caller.
        unsafe { self.with_raw(stable, reclaim, read) }
    }

    /// A reference to the value.
    ///
    /// # Safety
    /// As for [`StepSlot::with`].
    pub unsafe fn get(&self, stable: bool, reclaim: &Reclaim) -> Option<Arc<T>> {
        let read = |raw: *const T| {
            (!raw.is_null()).then(|| {
                // SAFETY: `with_raw` keeps the slot's reference alive while this runs, so the
                // count is positive, and the new reference is owned by the returned `Arc`.
                unsafe {
                    Arc::increment_strong_count(raw);
                    Arc::from_raw(raw)
                }
            })
        };
        // SAFETY: by the caller.
        unsafe { self.with_raw(stable, reclaim, read) }
    }

    /// Run `f` on the untagged pointer, or null, keeping a value that the slot holds alive while
    /// `f` runs.
    ///
    /// # Safety
    /// As for [`StepSlot::with`].
    unsafe fn with_raw<R>(
        &self,
        stable: bool,
        reclaim: &Reclaim,
        f: impl FnOnce(*const T) -> R,
    ) -> R {
        // Acquire, here and below: pairs with the release in `StepSlot::publish`.
        let raw = self.ptr.load(Ordering::Acquire);
        if raw.is_null() || (stable && raw.addr() & EVICTABLE == 0) {
            // By the caller, only an eviction can remove a value meanwhile, and this value was
            // published as not evictable.
            return f(untag(raw));
        }
        // Counted by `reclaim`, so a reference removed after this load is not dropped before `f`
        // returns.
        reclaim.read(|| f(untag(self.ptr.load(Ordering::Acquire))))
    }

    /// Consume the slot, returning its value.
    pub fn into_inner(mut self) -> Option<Arc<T>> {
        self.take()
    }
}

impl<T> StepSlot<T> {
    /// Empty the slot through exclusive access, returning its value.
    fn take(&mut self) -> Option<Arc<T>> {
        let raw = take_exclusive(&mut self.ptr);
        // SAFETY: a non-null pointer is the untagged `Arc::into_raw` of the slot's reference, and
        // exclusive access leaves no reader.
        (!raw.is_null()).then(|| unsafe { Arc::from_raw(untag(raw)) })
    }
}

impl<T> Drop for StepSlot<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

fn tag<T>(value: Arc<T>, evictable: bool) -> *mut T {
    let raw = Arc::into_raw(value).cast_mut();
    if evictable {
        raw.map_addr(|addr| addr | EVICTABLE)
    } else {
        raw
    }
}

fn untag<T>(raw: *mut T) -> *const T {
    raw.map_addr(|addr| addr & !EVICTABLE).cast_const()
}

#[cfg(all(test, not(loom)))]
mod tests {
    use std::sync::Arc;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;
    use std::thread;

    use crate::Reclaim;
    use crate::StepSlot;

    /// Counts live values, so tests can see when a removed value is freed.
    struct Tracked(Arc<AtomicUsize>);

    impl Tracked {
        fn new(live: &Arc<AtomicUsize>) -> Arc<Self> {
            live.fetch_add(1, Ordering::SeqCst);
            Arc::new(Self(live.clone()))
        }
    }

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn removal_without_readers_frees_at_once() {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Reclaim::default();
        let slot = StepSlot::new(None, false);
        slot.publish(Tracked::new(&live), true);
        // SAFETY: every read of the slot uses this `Reclaim`, and nothing removes.
        drop(unsafe { slot.evict(&reclaim) });
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "nobody could hold the value"
        );
    }

    #[test]
    fn removal_during_a_read_frees_when_the_reader_leaves() {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Reclaim::default();
        let slot = StepSlot::new(None, false);
        slot.publish(Tracked::new(&live), true);
        // SAFETY: the slot is never removed, only evicted, and every read and eviction uses
        // `reclaim`.
        unsafe {
            slot.with(true, &reclaim, |value| {
                assert!(value.is_some());
                drop(slot.evict(&reclaim));
                assert_eq!(
                    live.load(Ordering::SeqCst),
                    1,
                    "the reader still borrows it"
                );
            })
        };
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "the last reader out frees it"
        );
    }

    #[test]
    #[should_panic(expected = "only a value published as evictable is evicted")]
    fn a_stable_value_cannot_be_evicted() {
        let live = Arc::new(AtomicUsize::new(0));
        let slot = StepSlot::new(Some(Tracked::new(&live)), false);
        // SAFETY: every read of the slot uses this `Reclaim`, and nothing removes.
        drop(unsafe { slot.evict(&Reclaim::default()) });
    }

    #[test]
    #[should_panic(expected = "a step slot is filled only when empty")]
    fn a_filled_slot_cannot_be_overwritten() {
        let live = Arc::new(AtomicUsize::new(0));
        let slot = StepSlot::new(Some(Tracked::new(&live)), false);
        slot.publish(Tracked::new(&live), false);
    }

    /// Readers race a writer that fills the slot and empties it: with `evict` set, by evicting
    /// evictable values while the readers claim `stable`; otherwise by removing values while they
    /// do not.
    fn race_reads_and_removals(evict: bool) {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let slot = Arc::new(StepSlot::new(None, false));
        let done = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(5));
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let (reclaim, slot, done, barrier) =
                    (reclaim.clone(), slot.clone(), done.clone(), barrier.clone());
                thread::spawn(move || {
                    barrier.wait();
                    while !done.load(Ordering::Relaxed) {
                        // SAFETY: with `evict`, the writer only evicts; otherwise the reads do
                        // not claim `stable`.
                        unsafe {
                            slot.with(evict, &reclaim, |value: Option<&Tracked>| {
                                if let Some(value) = value {
                                    // Touch the value: a freed one would be a use after free.
                                    assert!(value.0.load(Ordering::Relaxed) > 0);
                                }
                            })
                        };
                        // SAFETY: as above.
                        drop(unsafe { slot.get(evict, &reclaim) });
                    }
                })
            })
            .collect();
        barrier.wait();
        for _ in 0..100_000 {
            slot.publish(Tracked::new(&live), evict);
            if evict {
                // SAFETY: every read of the slot uses this `Reclaim`, and nothing removes.
                drop(unsafe { slot.evict(&reclaim) });
            } else {
                // SAFETY: the readers do not claim `stable`.
                drop(unsafe { slot.remove(&reclaim) });
            }
        }
        done.store(true, Ordering::Relaxed);
        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "every removed value is freed"
        );
    }

    #[test]
    fn concurrent_reads_and_removals_free_everything() {
        race_reads_and_removals(false);
    }

    #[test]
    fn concurrent_reads_and_evictions_free_everything() {
        race_reads_and_removals(true);
    }
}
