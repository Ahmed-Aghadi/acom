//! A stopped core is immutable for the duration of a verified compaction.
//! Preserve its directory data so reads spanning all projects never queue
//! behind the copy. Acquire the directory guard before project state.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{RwLockReadGuard, TryLockError, TryLockResult};

type Counts = (Value, i64, bool);
type Config = (Option<String>, Option<String>);

fn try_now<T>(result: TryLockResult<T>) -> Option<T> {
    match result {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

pub(crate) struct Directory {
    pub(super) counts: Counts,
    pub(super) revision: String,
    config: Config,
}

impl App {
    pub(crate) fn directory(&self) -> RwLockReadGuard<'_, Option<Directory>> {
        self.maintenance.read().unwrap_or_else(|e| e.into_inner())
    }

    // Hold across operations that also own the workspace lifecycle lock.
    // Waiting for a locked core there would stall every project directory.
    pub(crate) fn available(&self) -> R<RwLockReadGuard<'_, Option<Directory>>> {
        let guard = self.directory();
        if guard.is_some() {
            return Err(conflict(
                "this project is being compacted. Check Overview for its status.",
            ));
        }
        Ok(guard)
    }

    pub(crate) fn summary_fields(&self) -> R<(Config, Counts)> {
        match self.directory().as_ref() {
            Some(snapshot) => Ok((snapshot.config.clone(), snapshot.counts.clone())),
            None => {
                let st = self.lock();
                Ok((
                    Self::workspace_config(&st)?,
                    self.dashboard_counts_locked(&st, false)?,
                ))
            }
        }
    }

    pub(crate) fn compact_exclusive<T>(
        &self,
        cancel: Option<&AtomicBool>,
        run: impl FnOnce(&mut St) -> R<T>,
    ) -> R<T> {
        struct Clear<'a>(&'a App);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                *self
                    .0
                    .maintenance
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        }
        // Claim both locks together. Never block the directory while waiting for
        // a project operation, or stall the rest of a queue behind a busy core.
        let started = Instant::now();
        let (mut directory, mut st) = loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(conflict("compaction cancelled before publication"));
            }
            if let Some(directory) = try_now(self.maintenance.try_write())
                && let Some(st) = try_now(self.st.try_lock())
            {
                break (directory, st);
            }
            if started.elapsed() >= Duration::from_secs(1) {
                return Err(conflict(
                    "project is busy. Review again when it is available.",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if directory.is_some() {
            return Err(conflict("the project is already being compacted"));
        }
        *directory = Some(Directory {
            counts: self.dashboard_counts_locked(&st, true)?,
            revision: self.project_revision_locked(&st)?,
            config: Self::workspace_config(&st)?,
        });
        drop(directory);
        let _clear = Clear(self);
        run(&mut st)
    }
}
