//! Running per-chunk work on a few threads at once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::run::Cancel;
use crate::{Result, VideoError};

enum Msg<T> {
    Units(u64),
    Done(Result<T>),
}

/// A task: given its index, a cancel token to pass to ffmpeg, and a callback
/// for how many units of work it has done so far.
pub(crate) type Task<'a, T> = dyn Fn(usize, &Cancel, &dyn Fn(u64)) -> Result<T> + Sync + 'a;

/// Run `task` for each index in `todo`, `workers` at a time. `on_done` gets each
/// result as it finishes and `on_progress` the units done across all tasks,
/// both on the calling thread (so they can save state and talk to the user).
/// The first error, from a task or from `on_done`, stops the rest.
pub(crate) fn run<T: Send>(
    todo: &[usize],
    workers: usize,
    cancel: &Cancel,
    task: &Task<'_, T>,
    on_done: &mut dyn FnMut(usize, T) -> Result<()>,
    on_progress: &mut dyn FnMut(u64),
) -> Result<()> {
    if todo.is_empty() {
        return Ok(());
    }
    let stop = cancel.child();
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<(usize, Msg<T>)>();
    std::thread::scope(|scope| {
        for _ in 0..workers.clamp(1, todo.len()) {
            let (tx, stop, next) = (tx.clone(), &stop, &next);
            scope.spawn(move || {
                while let Some(&i) = todo.get(next.fetch_add(1, Ordering::SeqCst)) {
                    if stop.is_cancelled() {
                        break;
                    }
                    let report = |units: u64| {
                        let _ = tx.send((i, Msg::Units(units)));
                    };
                    let result = task(i, stop, &report);
                    if result.is_err() {
                        // Don't wait for the main thread to notice.
                        stop.cancel();
                    }
                    let _ = tx.send((i, Msg::Done(result)));
                }
            });
        }
        drop(tx);
        let mut units: HashMap<usize, u64> = HashMap::new();
        let mut error = None;
        for (i, msg) in rx {
            match msg {
                Msg::Units(u) => {
                    let e = units.entry(i).or_default();
                    *e = (*e).max(u);
                    on_progress(units.values().sum());
                }
                Msg::Done(Ok(t)) if error.is_none() => {
                    if let Err(e) = on_done(i, t) {
                        error = Some(e);
                        stop.cancel();
                    }
                }
                Msg::Done(Ok(_)) => {}
                Msg::Done(Err(e)) => {
                    if error.is_none() && !matches!(e, VideoError::Cancelled) {
                        error = Some(e);
                    }
                    stop.cancel();
                }
            }
        }
        cancel.check()?;
        match error {
            Some(e) => Err(e),
            None if stop.is_cancelled() => Err(VideoError::Cancelled),
            None => Ok(()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn runs_every_task_and_reports_on_this_thread() {
        let todo: Vec<usize> = (0..10).collect();
        let mut done = Vec::new();
        let mut last = 0;
        run(
            &todo,
            3,
            &Cancel::new(),
            &|i, _, report| {
                report(1);
                Ok(i * 2)
            },
            &mut |i, v| {
                done.push((i, v));
                Ok(())
            },
            &mut |u| last = u,
        )
        .unwrap();
        done.sort();
        assert_eq!(done, (0..10).map(|i| (i, i * 2)).collect::<Vec<_>>());
        assert_eq!(last, 10);
    }

    #[test]
    fn the_first_error_stops_the_rest() {
        let todo: Vec<usize> = (0..50).collect();
        let started = Mutex::new(0);
        let err = run(
            &todo,
            1,
            &Cancel::new(),
            &|i, _, _| {
                *started.lock().unwrap() += 1;
                if i == 2 {
                    Err(VideoError::Verification("bad chunk".into()))
                } else {
                    Ok(())
                }
            },
            &mut |_, _| Ok(()),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, VideoError::Verification(_)));
        assert!(*started.lock().unwrap() < 50);
    }

    #[test]
    fn cancelling_from_outside_reports_cancelled() {
        let cancel = Cancel::new();
        cancel.cancel();
        let err = run(
            &[0, 1],
            2,
            &cancel,
            &|_, c, _| c.check(),
            &mut |_, _| Ok(()),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, VideoError::Cancelled));
    }
}
