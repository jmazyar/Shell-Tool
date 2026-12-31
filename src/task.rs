//! Work in the background that has a result.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct Shared<T> {
    cancel: AtomicBool,
    result: Mutex<Option<io::Result<T>>>,
}

/// Dropping it stops the work.
pub struct Task<T> {
    shared: Arc<Shared<T>>,
}

impl<T: Send + 'static> Task<T> {
    /// `work` is given a function that returns false when it should stop.
    pub fn start(
        work: impl FnOnce(&dyn Fn() -> bool) -> io::Result<T> + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            cancel: AtomicBool::new(false),
            result: Mutex::new(None),
        });
        let to = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("task".into())
            .spawn(move || {
                let result = work(&|| !to.cancel.load(Ordering::Relaxed));
                *to.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            })?;
        Ok(Self { shared })
    }

    /// The result, once.
    pub fn take(&self) -> Option<io::Result<T>> {
        let mut result = self.shared.result.lock().unwrap_or_else(|e| e.into_inner());
        result.take()
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}
