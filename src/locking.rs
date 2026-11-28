//! Lock helpers that preserve `parking_lot`'s no-poisoning behaviour.
//!
//! `std::sync` mutexes poison on panic while `parking_lot` mutexes never do.
//! Recovering the inner guard here keeps the old semantics and, unlike an
//! `.unwrap()` at every lock site, generates a single panic-free code path.

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

pub trait UnpoisonedMutex {
    type Guard<'a>
    where
        Self: 'a;

    fn unpoisoned_lock(&self) -> Self::Guard<'_>;
}

impl<T> UnpoisonedMutex for Mutex<T> {
    type Guard<'a>
        = MutexGuard<'a, T>
    where
        T: 'a;

    fn unpoisoned_lock(&self) -> Self::Guard<'_> {
        match self.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

pub trait UnpoisonedRwLock {
    type ReadGuard<'a>
    where
        Self: 'a;
    type WriteGuard<'a>
    where
        Self: 'a;

    fn unpoisoned_read(&self) -> Self::ReadGuard<'_>;
    fn unpoisoned_write(&self) -> Self::WriteGuard<'_>;
}

impl<T> UnpoisonedRwLock for RwLock<T> {
    type ReadGuard<'a>
        = RwLockReadGuard<'a, T>
    where
        T: 'a;
    type WriteGuard<'a>
        = RwLockWriteGuard<'a, T>
    where
        T: 'a;

    fn unpoisoned_read(&self) -> Self::ReadGuard<'_> {
        match self.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn unpoisoned_write(&self) -> Self::WriteGuard<'_> {
        match self.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}
