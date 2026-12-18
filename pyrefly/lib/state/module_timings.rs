/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! The time that a run spends on each step of each module, for `--report-timings`, and what each
//! thread does over time, including the phases of the run around the steps, for
//! `--report-timeline`.

use std::cell::Cell;
use std::cmp::Reverse;
use std::fs::File;
use std::io::BufWriter;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use dupe::Dupe;
use enum_iterator::all;
use pyrefly_build::handle::Handle;
use pyrefly_util::lock::Mutex;
use serde::Serialize;
use starlark_map::small_map::SmallMap;
use tracing::info;
use web_time::Instant;

use crate::state::steps::Step;

static NEXT_THREAD: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// The time spent so far in scopes nested in the innermost open scope of this thread.
    static NESTED: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    /// The number of this thread in the timeline.
    static THREAD: usize = NEXT_THREAD.fetch_add(1, Ordering::Relaxed);
}

/// What a thread does in a scope.
#[derive(Debug, Clone)]
enum Activity {
    /// Computing a step of a module.
    Compute(Handle, Step),
    /// Waiting for another thread that computes a module, which this thread needs at a step.
    Wait(Handle, Step),
    /// A phase of the run, such as listing the files to check, which encloses the steps that it
    /// runs.
    Phase(&'static str),
}

/// The time spent on each step of each module, excluding the time spent in nested scopes, which
/// is work on other modules or waiting for other threads. Lazy calculations of a module, which
/// other modules can force after the step that defines them, are timed as work of that step:
/// the calculations of its exports as Exports, and solving one of its keys as Solutions.
pub(crate) struct ModuleTimings {
    totals: Mutex<SmallMap<(Handle, Step), Duration>>,
    /// Every scope with an activity, when the timeline is recorded.
    timeline: Option<Timeline>,
}

struct Timeline {
    start: Instant,
    spans: Mutex<Vec<Span>>,
}

struct Span {
    activity: Activity,
    thread: usize,
    start: Instant,
    end: Instant,
}

/// Time spent until this guard is dropped. It is excluded from the enclosing scope, and is
/// recorded for a step of a module if the scope has one.
pub(crate) struct TimingScope<'a> {
    timings: &'a ModuleTimings,
    activity: Option<Activity>,
    start: Instant,
    /// The `NESTED` time of the enclosing scope when this one opened.
    enclosing_nested: Duration,
}

/// An event of the Chrome trace event format.
#[derive(Serialize)]
struct TraceEvent {
    name: String,
    cat: &'static str,
    ph: &'static str,
    /// Microseconds since the start of the timeline.
    ts: f64,
    /// Microseconds.
    dur: f64,
    pid: u32,
    tid: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<TraceArgs>,
}

#[derive(Serialize)]
struct TraceArgs {
    module: String,
    path: String,
}

#[derive(Serialize)]
struct Trace {
    #[serde(rename = "traceEvents")]
    trace_events: Vec<TraceEvent>,
}

impl ModuleTimings {
    pub(crate) fn new(timeline: bool) -> Self {
        Self {
            totals: Default::default(),
            timeline: timeline.then(|| Timeline {
                start: Instant::now(),
                spans: Default::default(),
            }),
        }
    }

    /// A scope for computing `step` of `handle`.
    pub(crate) fn time(&self, handle: &Handle, step: Step) -> TimingScope<'_> {
        self.scope(Some(Activity::Compute(handle.dupe(), step)))
    }

    /// A scope for waiting for another thread that computes `handle`, which this thread needs at
    /// `step`.
    pub(crate) fn wait(&self, handle: &Handle, step: Step) -> TimingScope<'_> {
        self.scope(Some(Activity::Wait(handle.dupe(), step)))
    }

    /// A scope for a phase of the run, which only the timeline records.
    pub(crate) fn phase(&self, name: &'static str) -> TimingScope<'_> {
        self.scope(Some(Activity::Phase(name)))
    }

    /// A scope whose time belongs to no step, but must not count towards the enclosing one.
    pub(crate) fn exclude(&self) -> TimingScope<'_> {
        self.scope(None)
    }

    fn scope(&self, activity: Option<Activity>) -> TimingScope<'_> {
        TimingScope {
            timings: self,
            activity,
            enclosing_nested: NESTED.replace(Duration::ZERO),
            start: Instant::now(),
        }
    }

    /// Write the time of each step of each module, from slowest to fastest, as a CSV file, and
    /// log the total time of each step.
    pub(crate) fn report(&self, path: &Path) -> anyhow::Result<()> {
        let mut rows = self
            .totals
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

    /// Write what each thread did over time in the Chrome trace event format, one track per
    /// thread. A scope nested in another is drawn below it.
    pub(crate) fn report_timeline(&self, path: &Path) -> anyhow::Result<()> {
        let timeline = self
            .timeline
            .as_ref()
            .expect("the timeline must be recorded to be reported");
        let micros = |duration: Duration| duration.as_secs_f64() * 1e6;
        let trace_events = timeline
            .spans
            .lock()
            .iter()
            .map(|span| {
                let args = |handle: &Handle| {
                    Some(TraceArgs {
                        module: handle.module().to_string(),
                        path: handle.path().to_string(),
                    })
                };
                let (name, cat, args) = match &span.activity {
                    Activity::Compute(handle, step) => (
                        format!("{} {step}", handle.module()),
                        step.label(),
                        args(handle),
                    ),
                    Activity::Wait(handle, step) => (
                        format!("wait for {} {step}", handle.module()),
                        "Wait",
                        args(handle),
                    ),
                    Activity::Phase(name) => ((*name).to_owned(), "Phase", None),
                };
                TraceEvent {
                    name,
                    cat,
                    ph: "X",
                    ts: micros(span.start - timeline.start),
                    dur: micros(span.end - span.start),
                    pid: 0,
                    tid: span.thread,
                    args,
                }
            })
            .collect();
        let mut file = BufWriter::new(File::create(path)?);
        serde_json::to_writer(&mut file, &Trace { trace_events })?;
        file.flush()?;
        Ok(())
    }
}

impl Drop for TimingScope<'_> {
    fn drop(&mut self) {
        let end = Instant::now();
        let total = end - self.start;
        let nested = NESTED.replace(self.enclosing_nested + total);
        let Some(activity) = self.activity.take() else {
            return;
        };
        if let Activity::Compute(handle, step) = &activity {
            *self
                .timings
                .totals
                .lock()
                .entry((handle.dupe(), *step))
                .or_default() += total.saturating_sub(nested);
        }
        if let Some(timeline) = &self.timings.timeline {
            timeline.spans.lock().push(Span {
                activity,
                thread: THREAD.with(|thread| *thread),
                start: self.start,
                end,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::thread::sleep;

    use pyrefly_python::module_name::ModuleName;
    use pyrefly_python::module_path::ModulePath;
    use pyrefly_python::sys_info::SysInfo;
    use tempfile::TempDir;

    use super::*;

    fn handle(name: &str) -> Handle {
        Handle::new(
            ModuleName::from_str(name),
            ModulePath::memory(PathBuf::from(format!("{name}.py"))),
            SysInfo::default(),
        )
    }

    #[test]
    fn test_nested_scope_is_excluded() {
        let (foo, bar) = (handle("foo"), handle("bar"));
        let timings = ModuleTimings::new(false);
        {
            let _foo = timings.time(&foo, Step::Solutions);
            {
                let _bar = timings.time(&bar, Step::Answers);
                sleep(Duration::from_millis(20));
            }
            let _waiting = timings.wait(&bar, Step::Exports);
            sleep(Duration::from_millis(20));
        }
        let totals = timings.totals.lock();
        let bar_time = *totals.get(&(bar, Step::Answers)).unwrap();
        let foo_time = *totals.get(&(foo, Step::Solutions)).unwrap();
        assert!(bar_time >= Duration::from_millis(20), "{bar_time:?}");
        // `foo` does nothing itself: it only encloses the sleeps.
        assert!(foo_time < Duration::from_millis(20), "{foo_time:?}");
        // Waiting is not a step's time.
        assert_eq!(totals.len(), 2);
    }

    #[test]
    fn test_timeline_nests_spans_on_their_thread() {
        let (foo, bar) = (handle("foo"), handle("bar"));
        let timings = ModuleTimings::new(true);
        {
            let _phase = timings.phase("Check");
            let _foo = timings.time(&foo, Step::Solutions);
            let _excluded = timings.exclude();
            let _waiting = timings.wait(&bar, Step::Exports);
        }
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("timeline.json");
        timings.report_timeline(&path).unwrap();
        let trace: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let events = trace["traceEvents"].as_array().unwrap();
        let event = |name: &str| {
            events
                .iter()
                .find(|event| event["name"] == name)
                .unwrap_or_else(|| panic!("no event {name} in {events:?}"))
        };
        let (phase, step, wait) = (
            event("Check"),
            event("foo Solutions"),
            event("wait for bar Exports"),
        );
        // The scope that excludes its time from `foo` has no activity, so it has no event.
        assert_eq!(events.len(), 3);
        assert_eq!(phase["cat"], "Phase");
        assert_eq!(step["cat"], "Solutions");
        assert_eq!(wait["cat"], "Wait");
        assert_eq!(step["args"]["module"], "foo");
        assert!(phase.get("args").is_none());
        let time = |event: &serde_json::Value, field: &str| event[field].as_f64().unwrap();
        for (outer, inner) in [(phase, step), (step, wait)] {
            assert_eq!(outer["tid"], inner["tid"]);
            assert!(time(outer, "ts") <= time(inner, "ts"));
            assert!(
                time(inner, "ts") + time(inner, "dur") <= time(outer, "ts") + time(outer, "dur")
            );
        }
        // A phase is not a step's time.
        assert_eq!(timings.totals.lock().len(), 1);
    }
}
