/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! Loom models of the slot and reclamation protocol, run on the crate's own code.

use loom::cell::UnsafeCell;
use loom::sync::atomic::AtomicUsize;
use loom::sync::atomic::Ordering;
use loom::thread;

use crate::Reclaim;
use crate::StepSlot;
use crate::sync::Arc;

/// A value whose payload loom tracks: dropping it writes the payload, so a read that is not
/// ordered before the drop is reported as a data race (a use after free), and `live` counts the
/// values not yet dropped (a leak or a double free).
struct Tracked {
    payload: UnsafeCell<u32>,
    live: Arc<AtomicUsize>,
}

// SAFETY: loom checks that the payload's accesses from different threads are ordered.
unsafe impl Sync for Tracked {}
// SAFETY: as above.
unsafe impl Send for Tracked {}

impl Tracked {
    fn new(live: &Arc<AtomicUsize>) -> Arc<Self> {
        live.fetch_add(1, Ordering::SeqCst);
        Arc::new(Self {
            payload: UnsafeCell::new(1),
            live: live.clone(),
        })
    }

    /// Overwrite the payload, which the value's other users must then be ordered after.
    fn write(&self, payload: u32) {
        // SAFETY: loom checks that this write is ordered with every read.
        self.payload.with_mut(|p| unsafe { *p = payload });
    }

    fn read(&self) -> u32 {
        // SAFETY: loom checks that this read is ordered with the write in `drop`.
        self.payload.with(|p| unsafe { *p })
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        // SAFETY: loom checks that this write is ordered with every read.
        self.payload.with_mut(|p| unsafe { *p = 0 });
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Check `f` in every interleaving with at most 3 preemptions, which takes under a second.
/// `LOOM_MAX_PREEMPTIONS` sets another bound; its maximum, 255, exceeds any preemption count these
/// models reach, so it searches every interleaving.
fn model(f: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound.get_or_insert(3);
    builder.check(f);
}

/// A reader of an evictable value (announced, through `with` and `get`) vs. its eviction.
fn evict_vs_readers(readers: usize, use_get: bool) {
    model(move || {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let slot = Arc::new(StepSlot::new(Some(Tracked::new(&live)), true));
        let handles: Vec<_> = (0..readers)
            .map(|_| {
                let (reclaim, slot) = (reclaim.clone(), slot.clone());
                thread::spawn(move || {
                    if use_get {
                        // SAFETY: the value is only evicted.
                        let value = unsafe { slot.get(true, &reclaim) };
                        if let Some(value) = value {
                            assert_eq!(value.read(), 1);
                        }
                    } else {
                        // SAFETY: as above.
                        unsafe {
                            slot.with(true, &reclaim, |value| {
                                if let Some(value) = value {
                                    assert_eq!(value.read(), 1);
                                }
                            })
                        };
                    }
                })
            })
            .collect();
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { slot.evict(&reclaim) });
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "the evicted value is freed once"
        );
    });
}

#[test]
fn evict_without_readers() {
    evict_vs_readers(0, false);
}

#[test]
fn evict_vs_one_reader() {
    evict_vs_readers(1, false);
}

#[test]
fn evict_vs_one_reader_taking_a_reference() {
    evict_vs_readers(1, true);
}

#[test]
fn evict_vs_two_readers() {
    evict_vs_readers(2, false);
}

/// Two values retired one after the other into the same `Reclaim` while a reader reads the
/// second: a claim by the first retirement must not free the second.
#[test]
fn two_evictions_vs_reader_of_the_second() {
    model(|| {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let a = StepSlot::new(Some(Tracked::new(&live)), true);
        let b = Arc::new(StepSlot::new(Some(Tracked::new(&live)), true));
        let reader = {
            let (reclaim, b) = (reclaim.clone(), b.clone());
            thread::spawn(move || {
                // SAFETY: the value is only evicted.
                unsafe {
                    b.with(true, &reclaim, |value| {
                        if let Some(value) = value {
                            assert_eq!(value.read(), 1);
                        }
                    })
                };
            })
        };
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { a.evict(&reclaim) });
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { b.evict(&reclaim) });
        reader.join().unwrap();
        assert_eq!(live.load(Ordering::SeqCst), 0, "both values are freed");
    });
}

/// A reader of the first value whose exit claims the retired values, while the second value
/// is retired and another reader holds it: the claim must not take the second value.
#[test]
fn claim_vs_retirement_vs_reader() {
    model(|| {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let a = Arc::new(StepSlot::new(Some(Tracked::new(&live)), true));
        let b = Arc::new(StepSlot::new(Some(Tracked::new(&live)), true));
        let readers: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|slot| {
                let reclaim = reclaim.clone();
                thread::spawn(move || {
                    // SAFETY: the values are only evicted.
                    unsafe {
                        slot.with(true, &reclaim, |value| {
                            if let Some(value) = value {
                                assert_eq!(value.read(), 1);
                            }
                        })
                    };
                })
            })
            .collect();
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { a.evict(&reclaim) });
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { b.evict(&reclaim) });
        for reader in readers {
            reader.join().unwrap();
        }
        assert_eq!(live.load(Ordering::SeqCst), 0, "both values are freed");
    });
}

/// A reset (`remove`) and a re-publication vs. a reader that does not claim `stable`.
#[test]
fn reset_and_publish_vs_unannounced_check_reader() {
    model(|| {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let slot = Arc::new(StepSlot::new(Some(Tracked::new(&live)), false));
        let reader = {
            let (reclaim, slot) = (reclaim.clone(), slot.clone());
            thread::spawn(move || {
                // SAFETY: not `stable`.
                unsafe {
                    slot.with(false, &reclaim, |value| {
                        if let Some(value) = value {
                            assert_eq!(value.read(), 1);
                        }
                    })
                };
            })
        };
        // SAFETY: the reader does not claim `stable`.
        drop(unsafe { slot.remove(&reclaim) });
        slot.publish(Tracked::new(&live), false);
        reader.join().unwrap();
        drop(Arc::try_unwrap(slot).ok().unwrap());
        assert_eq!(live.load(Ordering::SeqCst), 0, "both values are freed");
    });
}

/// Two evictions of one value vs. a reader of it: exactly one eviction takes the value, which is
/// freed once.
#[test]
fn two_concurrent_evictions_vs_reader() {
    model(|| {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let slot = Arc::new(StepSlot::new(Some(Tracked::new(&live)), true));
        let evictor = {
            let (reclaim, slot) = (reclaim.clone(), slot.clone());
            thread::spawn(move || {
                // SAFETY: as below.
                unsafe { slot.evict(&reclaim) }.is_some()
            })
        };
        let reader = {
            let (reclaim, slot) = (reclaim.clone(), slot.clone());
            thread::spawn(move || {
                // SAFETY: the value is only evicted.
                unsafe {
                    slot.with(true, &reclaim, |value| {
                        if let Some(value) = value {
                            assert_eq!(value.read(), 1);
                        }
                    })
                };
            })
        };
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        let evicted_here = unsafe { slot.evict(&reclaim) }.is_some();
        let evicted_there = evictor.join().unwrap();
        reader.join().unwrap();
        assert_ne!(
            evicted_here, evicted_there,
            "exactly one eviction takes the value"
        );
        assert_eq!(
            live.load(Ordering::SeqCst),
            0,
            "the evicted value is freed once"
        );
    });
}

/// A value evicted by a thread that synchronizes with its publication only through the slot. The
/// evicting thread reads the value, as it may drop it.
#[test]
fn eviction_vs_publication_on_another_thread() {
    model(|| {
        let live = Arc::new(AtomicUsize::new(0));
        let reclaim = Arc::new(Reclaim::default());
        let slot = Arc::new(StepSlot::new(None, true));
        let publisher = {
            let (live, slot) = (live.clone(), slot.clone());
            thread::spawn(move || {
                let value = Tracked::new(&live);
                value.write(2);
                slot.publish(value, true);
            })
        };
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        if let Some(value) = unsafe { slot.evict(&reclaim) } {
            assert_eq!(value.read(), 2);
        }
        publisher.join().unwrap();
        // SAFETY: every read of the slot uses `reclaim`, and nothing removes.
        drop(unsafe { slot.evict(&reclaim) });
        assert_eq!(live.load(Ordering::SeqCst), 0, "the value is freed");
    });
}
