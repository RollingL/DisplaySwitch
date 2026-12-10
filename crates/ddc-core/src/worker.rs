//! One thread per display that owns the display's DDC channel.
//!
//! Requests arrive over a blocking channel, so an idle worker never wakes up.
//! They run strictly one at a time, in order, with a minimum gap between DDC
//! commands, a deadline, and a bounded number of retries. Requests that are
//! still waiting to run are coalesced:
//!
//! * identical requests share one execution and one result;
//! * a write to a VCP code replaces an older waiting write to the same code,
//!   which completes with [`Error::Superseded`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{DdcBackend, DdcChannel, DisplayId, Error, VcpValue};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    GetVcp(u8),
    SetVcp {
        code: u8,
        value: u16,
    },
    /// Read once per worker, then answered from memory.
    Capabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Vcp(VcpValue),
    Done,
    Capabilities(Arc<str>),
}

pub type Outcome = Result<Reply, Error>;

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Deadline for a VCP read or write, measured from submission.
    pub timeout: Duration,
    /// Deadline for reading the capabilities string, which takes many round trips.
    pub capabilities_timeout: Duration,
    /// Total tries per request, the first one included.
    pub max_attempts: u32,
    /// Pause before the second try; later tries wait a multiple of it.
    pub retry_backoff: Duration,
    /// Minimum time between the end of one DDC command and the start of the next.
    pub min_interval: Duration,
    /// Minimum time between the end of a write and the start of the next
    /// command. A display that is changing input does not answer for a while.
    pub settle_after_write: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        WorkerConfig {
            timeout: Duration::from_secs(2),
            capabilities_timeout: Duration::from_secs(10),
            // A display shared by two computers sometimes answers one with
            // garbage while it is talking to the other; a few tries ride that out.
            max_attempts: 5,
            retry_backoff: Duration::from_millis(50),
            min_interval: Duration::from_millis(50),
            settle_after_write: Duration::from_millis(500),
        }
    }
}

type Callback = Box<dyn FnOnce(Outcome) + Send>;
type StartHook = Box<dyn FnOnce() + Send>;

struct Job {
    request: Request,
    deadline: Instant,
    on_start: Vec<StartHook>,
    waiters: Vec<Callback>,
}

impl Job {
    fn finish(self, outcome: Outcome) {
        for waiter in self.waiters {
            waiter(outcome.clone());
        }
    }
}

/// Handle to a display's worker thread. Dropping it stops the thread: the
/// command in progress (if any) finishes, everything still queued completes
/// with [`Error::WorkerStopped`], and the thread is joined.
pub struct Worker {
    tx: Option<Sender<Job>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    config: WorkerConfig,
}

impl Worker {
    pub fn spawn(backend: Arc<dyn DdcBackend>, id: DisplayId, config: WorkerConfig) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let name = format!("ddc-{id}");
        let (thread_config, thread_stop) = (config.clone(), stop.clone());
        // The channel is opened by, and never leaves, the worker thread.
        let thread = thread::Builder::new().name(name).spawn(move || {
            let state = State {
                backend,
                id,
                config: thread_config,
                stop: thread_stop,
                channel: None,
                capabilities: None,
                last_command: None,
                last_write: None,
            };
            state.run(rx)
        })?;
        Ok(Worker {
            tx: Some(tx),
            stop,
            thread: Some(thread),
            config,
        })
    }

    /// Queues a request and returns immediately. `on_done` runs on the worker
    /// thread, exactly once; it must be quick and must not block.
    pub fn submit_with(&self, request: Request, on_done: impl FnOnce(Outcome) + Send + 'static) {
        self.send(request, Vec::new(), Box::new(on_done));
    }

    /// Like [`Worker::submit_with`], and also calls `on_start` on the worker
    /// thread at the moment the request leaves the queue to be executed. It
    /// is not called for a request that never runs (superseded or cancelled).
    pub fn submit_observed(
        &self,
        request: Request,
        on_start: impl FnOnce() + Send + 'static,
        on_done: impl FnOnce(Outcome) + Send + 'static,
    ) {
        self.send(request, vec![Box::new(on_start)], Box::new(on_done));
    }

    fn send(&self, request: Request, on_start: Vec<StartHook>, on_done: Callback) {
        let job = Job {
            request,
            deadline: self.deadline_for(request),
            on_start,
            waiters: vec![on_done],
        };
        let sent = match &self.tx {
            Some(tx) => tx.send(job).map_err(|e| e.0),
            None => Err(job),
        };
        if let Err(job) = sent {
            job.finish(Err(Error::WorkerStopped));
        }
    }

    /// Queues a request and returns a ticket to wait on.
    pub fn submit(&self, request: Request) -> Ticket {
        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = self.deadline_for(request);
        self.submit_with(request, move |outcome| {
            let _ = tx.send(outcome);
        });
        Ticket { rx, deadline }
    }

    /// Blocking convenience wrappers. Not for the UI thread.
    pub fn get_vcp(&self, code: u8) -> Result<VcpValue, Error> {
        match self.submit(Request::GetVcp(code)).wait()? {
            Reply::Vcp(value) => Ok(value),
            _ => Err(Error::InvalidReply("unexpected reply kind")),
        }
    }

    pub fn set_vcp(&self, code: u8, value: u16) -> Result<(), Error> {
        self.submit(Request::SetVcp { code, value }).wait().map(|_| ())
    }

    pub fn capabilities(&self) -> Result<Arc<str>, Error> {
        match self.submit(Request::Capabilities).wait()? {
            Reply::Capabilities(text) => Ok(text),
            _ => Err(Error::InvalidReply("unexpected reply kind")),
        }
    }

    fn deadline_for(&self, request: Request) -> Instant {
        let timeout = match request {
            Request::Capabilities => self.config.capabilities_timeout,
            _ => self.config.timeout,
        };
        Instant::now() + timeout
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Closing the channel is what wakes an idle worker.
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            // A callback that drops the last handle runs on the worker itself.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// The pending result of a submitted request.
pub struct Ticket {
    rx: Receiver<Outcome>,
    deadline: Instant,
}

impl Ticket {
    /// Blocks until the request completes or its deadline passes. A request
    /// that times out while its command is already on the wire is not undone.
    pub fn wait(self) -> Outcome {
        match self
            .rx
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
        {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => Err(Error::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(Error::WorkerStopped),
        }
    }
}

struct State {
    backend: Arc<dyn DdcBackend>,
    id: DisplayId,
    config: WorkerConfig,
    stop: Arc<AtomicBool>,
    channel: Option<Box<dyn DdcChannel>>,
    capabilities: Option<Arc<str>>,
    last_command: Option<Instant>,
    last_write: Option<Instant>,
}

impl State {
    fn run(mut self, rx: Receiver<Job>) {
        let mut queue: VecDeque<Job> = VecDeque::new();
        loop {
            if queue.is_empty() {
                match rx.recv() {
                    Ok(job) => enqueue(&mut queue, job),
                    Err(_) => break,
                }
            }
            // Take everything that arrived meanwhile, so it can be coalesced.
            for job in rx.try_iter() {
                enqueue(&mut queue, job);
            }
            if self.stop.load(Ordering::Acquire) {
                break;
            }
            if let Some(mut job) = queue.pop_front() {
                job.on_start.drain(..).for_each(|hook| hook());
                let outcome = self.execute(job.request, job.deadline);
                job.finish(outcome);
            }
        }
        for job in queue.into_iter().chain(rx.try_iter()) {
            job.finish(Err(Error::WorkerStopped));
        }
    }

    fn execute(&mut self, request: Request, deadline: Instant) -> Outcome {
        if let (Request::Capabilities, Some(text)) = (request, &self.capabilities) {
            return Ok(Reply::Capabilities(text.clone()));
        }
        let mut attempt = 0;
        loop {
            attempt += 1;
            if self.stop.load(Ordering::Acquire) {
                return Err(Error::WorkerStopped);
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            let error = match self.attempt(request, deadline) {
                Ok(reply) => return Ok(reply),
                Err(error) => error,
            };
            if matches!(error, Error::Io { .. }) {
                // The handle may be stale (display replugged): reopen next time.
                self.channel = None;
            }
            let backoff = self.config.retry_backoff * attempt;
            if !error.is_retryable() || attempt >= self.config.max_attempts || Instant::now() + backoff >= deadline {
                return Err(error);
            }
            thread::sleep(backoff);
        }
    }

    /// One try at a request. Nothing is sent to the display after `deadline`:
    /// the caller has been told the request timed out by then, and a display
    /// that switches input afterwards would contradict that.
    fn attempt(&mut self, request: Request, deadline: Instant) -> Outcome {
        let wait =
            |since: Option<Instant>, gap: Duration| since.map_or(Duration::ZERO, |t| gap.saturating_sub(t.elapsed()));
        let pause = wait(self.last_command, self.config.min_interval)
            .max(wait(self.last_write, self.config.settle_after_write));
        if Instant::now() + pause >= deadline {
            return Err(Error::Timeout);
        }
        if !pause.is_zero() {
            thread::sleep(pause);
        }
        if self.channel.is_none() {
            self.channel = Some(self.backend.open(&self.id)?);
            // Opening can be slow; the channel is kept either way.
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
        }
        let Some(channel) = &mut self.channel else {
            return Err(Error::WorkerStopped);
        };
        let result = match request {
            Request::GetVcp(code) => channel.get_vcp(code).map(Reply::Vcp),
            Request::SetVcp { code, value } => channel.set_vcp(code, value).map(|()| Reply::Done),
            Request::Capabilities => channel.capabilities().map(|text| Reply::Capabilities(Arc::from(text))),
        };
        self.last_command = Some(Instant::now());
        if matches!(request, Request::SetVcp { .. }) {
            self.last_write = self.last_command;
        }
        if let Ok(Reply::Capabilities(text)) = &result {
            self.capabilities = Some(text.clone());
        }
        result
    }
}

/// Adds a job to the queue of jobs that have not started, coalescing it with
/// what is already there.
fn enqueue(queue: &mut VecDeque<Job>, job: Job) {
    match job.request {
        Request::SetVcp { code, .. } => {
            let same_code = |j: &Job| matches!(j.request, Request::SetVcp { code: c, .. } if c == code);
            if let Some(pos) = queue.iter().position(same_code) {
                if queue[pos].request == job.request {
                    return merge(&mut queue[pos], job);
                }
                if let Some(old) = queue.remove(pos) {
                    old.finish(Err(Error::Superseded));
                }
            }
        }
        Request::GetVcp(_) | Request::Capabilities => {
            // A read may share an earlier identical read only if no write is
            // queued between them; otherwise it would report a stale value.
            let last_write = queue.iter().rposition(|j| matches!(j.request, Request::SetVcp { .. }));
            let first = last_write.map_or(0, |w| w + 1);
            if let Some(existing) = queue.iter_mut().skip(first).find(|j| j.request == job.request) {
                return merge(existing, job);
            }
        }
    }
    queue.push_back(job);
}

fn merge(existing: &mut Job, job: Job) {
    existing.deadline = existing.deadline.max(job.deadline);
    existing.on_start.extend(job.on_start);
    existing.waiters.extend(job.waiters);
}

#[cfg(test)]
mod tests;
