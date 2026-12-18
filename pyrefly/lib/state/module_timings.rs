/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! The time that a run spends on each step of each module, for `--report-timings`.

use std::cell::Cell;
use std::cmp::Reverse;
use std::fs::File;
use std::io::BufWriter;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use dupe::Dupe;
use enum_iterator::all;
use pyrefly_build::handle::Handle;
use pyrefly_util::lock::Mutex;
use starlark_map::small_map::SmallMap;
use tracing::info;
use web_time::Instant;

use crate::state::steps::Step;

thread_local! {
    /// The time spent so far in scopes nested in the innermost open scope of this thread.
    static NESTED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// The time spent on each step of each module, excluding the time spent in nested scopes, which
/// is work on other modules or waiting for other threads. Lazy calculations of a module, which
/// other modules can force after the step that defines them, are timed as work of that step:
/// the calculations of its exports as Exports, and solving one of its keys as Solutions.
#[derive(Default)]
pub(crate) struct ModuleTimings(Mutex<SmallMap<(Handle, Step), Duration>>);

/// Time spent until this guard is dropped. It is excluded from the enclosing scope, and is
/// recorded for a step of a module if the scope has one.
pub(crate) struct TimingScope<'a> {
    timings: &'a ModuleTimings,
    step: Option<(Handle, Step)>,
    start: Instant,
    /// The `NESTED` time of the enclosing scope when this one opened.
    enclosing_nested: Duration,
}

impl ModuleTimings {
    /// A scope for `step` of `handle`.
    pub(crate) fn time(&self, handle: &Handle, step: Step) -> TimingScope<'_> {
        self.scope(Some((handle.dupe(), step)))
    }

    /// A scope whose time belongs to no step, but must not count towards the enclosing one.
    pub(crate) fn exclude(&self) -> TimingScope<'_> {
        self.scope(None)
    }

    fn scope(&self, step: Option<(Handle, Step)>) -> TimingScope<'_> {
        TimingScope {
            timings: self,
            step,
            enclosing_nested: NESTED.replace(Duration::ZERO),
            start: Instant::now(),
        }
    }

    /// Write the time of each step of each module, from slowest to fastest, as a CSV file, and
    /// log the total time of each step.
    pub(crate) fn report(&self, path: &Path) -> anyhow::Result<()> {
        let mut rows = self
            .0
            .lock()
            .iter()
            .map(|(k, v)| (k.dupe(), *v))
            .collect::<Vec<_>>();
        rows.sort_by_key(|(_, duration)| Reverse(*duration));
        let mut file = BufWriter::new(File::create(path)?);
        writeln!(file, "Module,Step,Seconds")?;
        for ((handle, step), duration) in &rows {
            writeln!(
                file,
                "{},{step},{}",
                handle.module(),
                duration.as_secs_f32()
            )?;
        }
        file.flush()?;
        for step in all::<Step>() {
            let total: Duration = rows
                .iter()
                .filter(|((_, s), _)| *s == step)
                .map(|(_, duration)| *duration)
                .sum();
            info!("Step {step} took {:.3} seconds", total.as_secs_f32());
        }
        Ok(())
    }
}

impl Drop for TimingScope<'_> {
    fn drop(&mut self) {
        let total = self.start.elapsed();
        let nested = NESTED.replace(self.enclosing_nested + total);
        if let Some(key) = self.step.take() {
            *self.timings.0.lock().entry(key).or_default() += total.saturating_sub(nested);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::thread::sleep;

    use pyrefly_python::module_name::ModuleName;
    use pyrefly_python::module_path::ModulePath;
    use pyrefly_python::sys_info::SysInfo;

    use super::*;

    #[test]
    fn test_nested_scope_is_excluded() {
        let handle = |name: &str| {
            Handle::new(
                ModuleName::from_str(name),
                ModulePath::memory(PathBuf::from(format!("{name}.py"))),
                SysInfo::default(),
            )
        };
        let (foo, bar) = (handle("foo"), handle("bar"));
        let timings = ModuleTimings::default();
        {
            let _foo = timings.time(&foo, Step::Solutions);
            {
                let _bar = timings.time(&bar, Step::Answers);
                sleep(Duration::from_millis(20));
            }
            let _waiting = timings.exclude();
            sleep(Duration::from_millis(20));
        }
        let timings = timings.0.lock();
        let bar_time = *timings.get(&(bar, Step::Answers)).unwrap();
        let foo_time = *timings.get(&(foo, Step::Solutions)).unwrap();
        assert!(bar_time >= Duration::from_millis(20), "{bar_time:?}");
        // `foo` does nothing itself: it only encloses the sleeps.
        assert!(foo_time < Duration::from_millis(20), "{foo_time:?}");
        assert_eq!(timings.len(), 2);
    }
}
