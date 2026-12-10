use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::{DdcBackend, DisplayId, DisplayInfo, Error, Worker, WorkerConfig};

/// Owns the backend and one lazily started [`Worker`] per display.
pub struct Manager {
    backend: Arc<dyn DdcBackend>,
    config: WorkerConfig,
    workers: Mutex<HashMap<DisplayId, Arc<Worker>>>,
}

impl Manager {
    pub fn new(backend: Arc<dyn DdcBackend>, config: WorkerConfig) -> Self {
        Manager {
            backend,
            config,
            workers: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_default_backend(config: WorkerConfig) -> Result<Self, Error> {
        Ok(Manager::new(crate::default_backend()?, config))
    }

    /// Lists the displays that answer over DDC and stops the workers of
    /// displays that are gone. Blocks on the bus: not for the UI thread.
    pub fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        let displays = self.backend.enumerate()?;
        let gone: Vec<Arc<Worker>> = {
            let mut workers = self.lock();
            let stale: Vec<DisplayId> = workers
                .keys()
                .filter(|id| !displays.iter().any(|d| d.answers_to(id)))
                .cloned()
                .collect();
            stale.iter().filter_map(|id| workers.remove(id)).collect()
        };
        // Dropping a worker joins its thread, so do it outside the lock.
        drop(gone);
        Ok(displays)
    }

    /// The worker for a display, started on first use. Does not touch the bus.
    pub fn worker(&self, id: &DisplayId) -> Result<Arc<Worker>, Error> {
        let mut workers = self.lock();
        if let Some(worker) = workers.get(id) {
            return Ok(worker.clone());
        }
        let worker = Worker::spawn(self.backend.clone(), id.clone(), self.config.clone()).map_err(|e| Error::Io {
            op: "spawn worker thread",
            code: e.raw_os_error().unwrap_or(-1) as i64,
        })?;
        let worker = Arc::new(worker);
        workers.insert(id.clone(), worker.clone());
        Ok(worker)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<DisplayId, Arc<Worker>>> {
        self.workers.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
