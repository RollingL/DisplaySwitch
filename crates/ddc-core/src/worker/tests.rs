use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::mock::Mock;
use crate::Manager;

const MS: Duration = Duration::from_millis(1);
const IO: Error = Error::Io { op: "test", code: 1 };

fn config() -> WorkerConfig {
    WorkerConfig {
        timeout: 5000 * MS,
        capabilities_timeout: 5000 * MS,
        max_attempts: 3,
        retry_backoff: 2 * MS,
        min_interval: Duration::ZERO,
        settle_after_write: Duration::ZERO,
    }
}

fn worker(mock: &Arc<Mock>, config: WorkerConfig) -> Worker {
    Worker::spawn(mock.clone(), DisplayId("A".into()), config).unwrap()
}

fn set(code: u8, value: u16) -> Request {
    Request::SetVcp { code, value }
}

/// Starts a slow command and returns once the worker is busy with it, so
/// that whatever is submitted next waits in the queue together.
fn occupy(mock: &Mock, worker: &Worker) -> Ticket {
    mock.set_delay(150 * MS);
    let ticket = worker.submit(Request::GetVcp(0x10));
    thread::sleep(40 * MS);
    mock.set_delay(Duration::ZERO);
    ticket
}

#[test]
fn commands_never_overlap_and_keep_submission_order() {
    let mock = Mock::with_display("A");
    mock.set_delay(2 * MS);
    let worker = Arc::new(worker(&mock, config()));
    let threads: Vec<_> = (0..4u8)
        .map(|t| {
            let worker = worker.clone();
            thread::spawn(move || {
                let tickets: Vec<Ticket> = (0..10).map(|i| worker.submit(Request::GetVcp(t * 16 + i))).collect();
                tickets.into_iter().for_each(|ticket| assert!(ticket.wait().is_ok()));
            })
        })
        .collect();
    threads.into_iter().for_each(|t| t.join().unwrap());

    assert_eq!(mock.max_active.load(Ordering::SeqCst), 1);
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 40);
    assert!(calls.windows(2).all(|w| w[1].start >= w[0].end));
    for t in 0..4u8 {
        let codes: Vec<u8> = calls
            .iter()
            .filter_map(|c| match c.request {
                Request::GetVcp(code) if code / 16 == t => Some(code % 16),
                _ => None,
            })
            .collect();
        assert_eq!(codes, (0..10).collect::<Vec<u8>>());
    }
}

#[test]
fn leaves_a_gap_between_commands() {
    let mock = Mock::with_display("A");
    let worker = worker(
        &mock,
        WorkerConfig {
            min_interval: 30 * MS,
            ..config()
        },
    );
    let tickets: Vec<Ticket> = (0..3).map(|i| worker.submit(Request::GetVcp(i))).collect();
    tickets.into_iter().for_each(|t| assert!(t.wait().is_ok()));
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert!(calls.windows(2).all(|w| w[1].start - w[0].end >= 30 * MS));
}

#[test]
fn caller_times_out_without_waiting_for_a_slow_display() {
    let mock = Mock::with_display("A");
    mock.set_delay(400 * MS);
    let worker = worker(
        &mock,
        WorkerConfig {
            timeout: 60 * MS,
            ..config()
        },
    );
    let started = Instant::now();
    assert_eq!(worker.get_vcp(0x60), Err(Error::Timeout));
    assert!(started.elapsed() < 300 * MS);
}

#[test]
fn request_that_expires_in_the_queue_is_never_sent() {
    let mock = Mock::with_display("A");
    let worker = worker(
        &mock,
        WorkerConfig {
            timeout: 60 * MS,
            ..config()
        },
    );
    mock.set_delay(300 * MS);
    let slow = worker.submit(Request::GetVcp(0x10));
    thread::sleep(20 * MS);
    let (tx, rx) = mpsc::channel();
    worker.submit_with(set(0x60, 15), move |outcome| tx.send(outcome).unwrap());

    assert_eq!(slow.wait(), Err(Error::Timeout));
    assert_eq!(rx.recv_timeout(2000 * MS).unwrap(), Err(Error::Timeout));
    assert_eq!(mock.requests(), [Request::GetVcp(0x10)]);
}

#[test]
fn retries_transport_errors_on_a_fresh_channel() {
    let mock = Mock::with_display("A");
    mock.values.lock().unwrap().insert(0x60, 0x1111);
    mock.fail_next([IO, IO]);
    let worker = worker(&mock, config());
    assert_eq!(worker.get_vcp(0x60).unwrap().current, 0x1111);
    assert_eq!(mock.requests().len(), 3);
    assert_eq!(mock.opens.load(Ordering::SeqCst), 3);
}

#[test]
fn retries_bad_replies_on_the_same_channel() {
    let mock = Mock::with_display("A");
    mock.fail_next([Error::InvalidReply("checksum")]);
    let worker = worker(&mock, config());
    assert!(worker.get_vcp(0x60).is_ok());
    assert_eq!(mock.requests().len(), 2);
    assert_eq!(mock.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn gives_up_after_max_attempts() {
    let mock = Mock::with_display("A");
    mock.fail_next([IO, IO, IO, IO]);
    let worker = worker(&mock, config());
    assert_eq!(worker.set_vcp(0x60, 15), Err(IO));
    assert_eq!(mock.requests().len(), 3);
}

#[test]
fn does_not_retry_permanent_errors() {
    let mock = Mock::with_display("A");
    mock.fail_next([Error::UnsupportedVcp(0xF4)]);
    let worker = worker(&mock, config());
    assert_eq!(worker.get_vcp(0xF4), Err(Error::UnsupportedVcp(0xF4)));
    assert_eq!(mock.requests().len(), 1);

    let missing = Worker::spawn(mock.clone(), DisplayId("missing".into()), config()).unwrap();
    assert_eq!(
        missing.get_vcp(0x60),
        Err(Error::DisplayNotFound(DisplayId("missing".into())))
    );
    assert_eq!(mock.opens.load(Ordering::SeqCst), 1);
}

#[test]
fn stops_retrying_when_the_deadline_is_near() {
    let mock = Mock::with_display("A");
    mock.fail_next([IO, IO, IO]);
    let worker = worker(
        &mock,
        WorkerConfig {
            timeout: 100 * MS,
            retry_backoff: 500 * MS,
            ..config()
        },
    );
    let started = Instant::now();
    assert_eq!(worker.get_vcp(0x60), Err(IO));
    assert!(started.elapsed() < 90 * MS);
    assert_eq!(mock.requests().len(), 1);
}

#[test]
fn identical_waiting_writes_run_once() {
    let mock = Mock::with_display("A");
    let worker = worker(&mock, config());
    let busy = occupy(&mock, &worker);
    let tickets: Vec<Ticket> = (0..3).map(|_| worker.submit(set(0x60, 15))).collect();
    for ticket in tickets {
        assert_eq!(ticket.wait(), Ok(Reply::Done));
    }
    assert!(busy.wait().is_ok());
    assert_eq!(mock.requests(), [Request::GetVcp(0x10), set(0x60, 15)]);
}

#[test]
fn newer_write_replaces_a_waiting_write_to_the_same_code() {
    let mock = Mock::with_display("A");
    let worker = worker(&mock, config());
    let _busy = occupy(&mock, &worker);
    let old = worker.submit(set(0x60, 15));
    let new = worker.submit(set(0x60, 17));
    let other = worker.submit(set(0x62, 5));
    assert_eq!(old.wait(), Err(Error::Superseded));
    assert_eq!(new.wait(), Ok(Reply::Done));
    assert_eq!(other.wait(), Ok(Reply::Done));
    assert_eq!(mock.requests(), [Request::GetVcp(0x10), set(0x60, 17), set(0x62, 5)]);
    assert_eq!(mock.values.lock().unwrap()[&0x60], 17);
}

#[test]
fn reads_merge_only_when_no_write_separates_them() {
    let mock = Mock::with_display("A");
    mock.values.lock().unwrap().insert(0x60, 0x1111);
    let worker = worker(&mock, config());
    let _busy = occupy(&mock, &worker);
    let before_a = worker.submit(Request::GetVcp(0x60));
    let before_b = worker.submit(Request::GetVcp(0x60));
    let write = worker.submit(set(0x60, 17));
    let after = worker.submit(Request::GetVcp(0x60));

    let value = |ticket: Ticket| match ticket.wait() {
        Ok(Reply::Vcp(v)) => v.current,
        other => panic!("{other:?}"),
    };
    assert_eq!(value(before_a), 0x1111);
    assert_eq!(value(before_b), 0x1111);
    assert_eq!(write.wait(), Ok(Reply::Done));
    assert_eq!(value(after), 17);
    assert_eq!(
        mock.requests(),
        [
            Request::GetVcp(0x10),
            Request::GetVcp(0x60),
            set(0x60, 17),
            Request::GetVcp(0x60)
        ]
    );
}

#[test]
fn capabilities_are_read_once() {
    let mock = Mock::with_display("A");
    *mock.capabilities.lock().unwrap() = "(vcp(60(0F 11)))".into();
    let worker = worker(&mock, config());
    assert_eq!(&*worker.capabilities().unwrap(), "(vcp(60(0F 11)))");
    assert_eq!(&*worker.capabilities().unwrap(), "(vcp(60(0F 11)))");
    assert_eq!(mock.requests(), [Request::Capabilities]);
}

#[test]
fn drop_finishes_the_running_command_and_cancels_the_rest() {
    let mock = Mock::with_display("A");
    let worker = worker(&mock, config());
    let busy = occupy(&mock, &worker);
    let (tx, rx) = mpsc::channel();
    for code in [0x60, 0x62, 0x8D] {
        let tx = tx.clone();
        worker.submit_with(set(code, 1), move |outcome| tx.send(outcome).unwrap());
    }
    drop(worker);

    // Drop has joined the thread, so every outcome is already there.
    assert!(busy.wait().is_ok());
    let cancelled: Vec<Outcome> = rx.try_iter().collect();
    assert_eq!(cancelled, vec![Err(Error::WorkerStopped); 3]);
    assert_eq!(mock.requests(), [Request::GetVcp(0x10)]);
}

#[test]
fn displays_have_independent_workers() {
    let mock = Mock::with_display("A");
    mock.add_display("B");
    let manager = Manager::new(mock.clone(), config());
    let (a, b) = (DisplayId("A".into()), DisplayId("B".into()));
    let worker_a = manager.worker(&a).unwrap();
    let worker_b = manager.worker(&b).unwrap();
    assert!(Arc::ptr_eq(&worker_a, &manager.worker(&a).unwrap()));

    // One slow command on each display at the same time: they run in parallel.
    mock.set_delay(150 * MS);
    let started = Instant::now();
    let (ta, tb) = (
        worker_a.submit(Request::GetVcp(0x60)),
        worker_b.submit(Request::GetVcp(0x60)),
    );
    assert!(ta.wait().is_ok() && tb.wait().is_ok());
    assert!(started.elapsed() < 280 * MS);
    assert_eq!(mock.max_active.load(Ordering::SeqCst), 2);

    // A display that disappears loses its worker; the others keep theirs.
    mock.displays.lock().unwrap().retain(|d| d.id != b);
    assert_eq!(manager.enumerate().unwrap().len(), 1);
    assert!(Arc::ptr_eq(&worker_a, &manager.worker(&a).unwrap()));
    assert!(!Arc::ptr_eq(&worker_b, &manager.worker(&b).unwrap()));
}

#[test]
fn start_hook_fires_when_the_request_leaves_the_queue() {
    let mock = Mock::with_display("A");
    let worker = worker(&mock, config());
    let _busy = occupy(&mock, &worker);
    let (tx, rx) = mpsc::channel();
    let (started, done) = (tx.clone(), tx.clone());
    worker.submit_observed(
        set(0x60, 15),
        move || started.send("start").unwrap(),
        move |_| done.send("done").unwrap(),
    );
    // A superseded request never starts.
    let (superseding, replaced) = (tx.clone(), tx);
    worker.submit_observed(set(0x62, 1), move || replaced.send("never").unwrap(), |_| {});
    worker.submit_observed(set(0x62, 2), move || superseding.send("start").unwrap(), |_| {});
    assert!(worker.submit(Request::GetVcp(0x11)).wait().is_ok());
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["start", "done", "start"]);
}

#[test]
fn waits_for_the_display_to_settle_after_a_write() {
    let mock = Mock::with_display("A");
    let worker = worker(
        &mock,
        WorkerConfig {
            settle_after_write: 80 * MS,
            ..config()
        },
    );
    let tickets = [
        worker.submit(Request::GetVcp(0x10)),
        worker.submit(set(0x60, 15)),
        worker.submit(Request::GetVcp(0x60)),
        worker.submit(Request::GetVcp(0x10)),
    ];
    tickets.into_iter().for_each(|t| assert!(t.wait().is_ok()));
    let calls = mock.calls.lock().unwrap();
    // Nothing waits before the write; the command after it waits; the one after that does not.
    assert!(calls[1].start - calls[0].end < 40 * MS);
    assert!(calls[2].start - calls[1].end >= 80 * MS);
    assert!(calls[3].start - calls[2].end < 40 * MS);
}

#[test]
fn nothing_is_sent_once_the_deadline_has_passed_while_waiting() {
    // The wait for the display to settle outlasts the second request's deadline.
    let mock = Mock::with_display("A");
    let worker = worker(
        &mock,
        WorkerConfig {
            timeout: 80 * MS,
            settle_after_write: 250 * MS,
            ..config()
        },
    );
    assert_eq!(worker.set_vcp(0x60, 15), Ok(()));
    assert_eq!(worker.set_vcp(0x62, 1), Err(Error::Timeout));
    thread::sleep(400 * MS);
    assert_eq!(mock.requests(), [set(0x60, 15)]);
}

#[test]
fn nothing_is_sent_once_the_deadline_has_passed_while_opening() {
    let mock = Mock::with_display("A");
    *mock.open_delay.lock().unwrap() = 200 * MS;
    let worker = worker(
        &mock,
        WorkerConfig {
            timeout: 80 * MS,
            ..config()
        },
    );
    assert_eq!(worker.set_vcp(0x60, 15), Err(Error::Timeout));
    thread::sleep(350 * MS);
    assert!(mock.requests().is_empty());
    // The channel that was opened is kept: the next request does not pay again.
    *mock.open_delay.lock().unwrap() = Duration::ZERO;
    assert_eq!(worker.set_vcp(0x60, 15), Ok(()));
    assert_eq!(mock.opens.load(Ordering::SeqCst), 1);
}
