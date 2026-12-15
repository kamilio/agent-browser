//! Document-owned asynchronous HTTP completions. Workers hold weak tickets, so
//! closing a document or aborting a request cannot leave a process-global body.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

const MAX_REQUESTS: usize = 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

enum Response {
    Pending,
    Upload {
        writer: Option<tokio::io::DuplexStream>,
        _cancel_on_drop: tokio::sync::oneshot::Sender<()>,
    },
    Ready(Vec<String>),
    StorageLimit,
}

struct State {
    closed: bool,
    responses: HashMap<u64, Response>,
    bytes: usize,
    max_requests: usize,
    max_bytes: usize,
}

pub(crate) struct AsyncFetchResponses(Arc<Mutex<State>>);

pub(crate) struct FetchTicket {
    pub(crate) id: u64,
    owner: Weak<Mutex<State>>,
}

fn response_bytes(response: &Vec<String>) -> usize {
    response.capacity() * std::mem::size_of::<String>()
        + response.iter().map(String::capacity).sum::<usize>()
}

impl Default for AsyncFetchResponses {
    fn default() -> Self {
        Self::with_limits(MAX_REQUESTS, MAX_RESPONSE_BYTES)
    }
}

impl AsyncFetchResponses {
    fn with_limits(max_requests: usize, max_bytes: usize) -> Self {
        Self(Arc::new(Mutex::new(State {
            closed: false,
            responses: HashMap::new(),
            bytes: 0,
            max_requests,
            max_bytes,
        })))
    }

    pub(crate) fn reserve(&self) -> Option<FetchTicket> {
        self.reserve_with(Response::Pending)
    }

    pub(crate) fn start_upload<F, Fut>(&self, send: F) -> std::io::Result<u64>
    where
        F: FnOnce(tokio::io::DuplexStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Vec<String>> + Send + 'static,
    {
        static RUNTIME: std::sync::OnceLock<std::io::Result<tokio::runtime::Runtime>> =
            std::sync::OnceLock::new();
        let runtime = RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
            })
            .as_ref()
            .map_err(std::io::Error::other)?;
        let (writer, reader) = tokio::io::duplex(16 * 1024);
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let ticket = self
            .reserve_with(Response::Upload {
                writer: Some(writer),
                _cancel_on_drop: cancel,
            })
            .ok_or_else(|| std::io::Error::other("Asynchronous fetch request limit exceeded"))?;
        let id = ticket.id;
        runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = cancelled => {},
                response = send(reader) => ticket.complete(response)
            }
        });
        Ok(id)
    }

    // Page JS retries on its event loop when the bounded pipe is full.
    pub(crate) fn write_upload(&self, id: u64, bytes: Option<&[u8]>) -> std::io::Result<usize> {
        use std::{
            pin::Pin,
            task::{Context, Poll, Waker},
        };
        use tokio::io::AsyncWrite;
        let mut state = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("Upload closed"))?;
        // A response can finish between the page's poll and its next write.
        if matches!(
            state.responses.get(&id),
            Some(Response::Ready(_) | Response::StorageLimit)
        ) {
            return Ok(0);
        }
        let Some(Response::Upload { writer, .. }) = state.responses.get_mut(&id) else {
            return Err(std::io::Error::other("Upload closed"));
        };
        let Some(bytes) = bytes else {
            *writer = None;
            return Ok(0);
        };
        let writer = writer
            .as_mut()
            .ok_or_else(|| std::io::Error::other("Upload ended"))?;
        match Pin::new(writer).poll_write(&mut Context::from_waker(Waker::noop()), bytes) {
            Poll::Ready(Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(0),
            Poll::Ready(n) => n,
            Poll::Pending => Ok(0),
        }
    }

    fn reserve_with(&self, response: Response) -> Option<FetchTicket> {
        let mut state = self.0.lock().ok()?;
        if state.closed || state.responses.len() >= state.max_requests {
            return None;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        state.responses.insert(id, response);
        Some(FetchTicket {
            id,
            owner: Arc::downgrade(&self.0),
        })
    }

    pub(crate) fn ready(&self, id: u64) -> bool {
        self.0.lock().is_ok_and(|state| {
            matches!(
                state.responses.get(&id),
                Some(Response::Ready(_) | Response::StorageLimit)
            )
        })
    }

    pub(crate) fn take(&self, id: u64) -> Option<Vec<String>> {
        let mut state = self.0.lock().ok()?;
        if matches!(
            state.responses.get(&id),
            Some(Response::Pending | Response::Upload { .. })
        ) {
            return None;
        }
        match state.responses.remove(&id)? {
            Response::Ready(response) => {
                state.bytes -= response_bytes(&response);
                Some(response)
            }
            Response::StorageLimit => Some(vec![
                "__ERR__".to_owned(),
                "Asynchronous fetch response storage limit exceeded".to_owned(),
            ]),
            Response::Pending | Response::Upload { .. } => unreachable!(),
        }
    }

    pub(crate) fn cancel(&self, id: u64) {
        if let Ok(mut state) = self.0.lock() {
            if let Some(Response::Ready(response)) = state.responses.remove(&id) {
                state.bytes -= response_bytes(&response);
            }
        }
    }

    pub(crate) fn close(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.closed = true;
            state.responses.clear();
            state.bytes = 0;
        }
    }
}

impl FetchTicket {
    pub(crate) fn complete(self, response: Vec<String>) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Ok(mut state) = owner.lock() else {
            return;
        };
        // Aborted requests and closed documents no longer have a pending slot.
        if !matches!(
            state.responses.get(&self.id),
            Some(Response::Pending | Response::Upload { .. })
        ) {
            return;
        }
        let bytes = response_bytes(&response);
        if bytes > state.max_bytes.saturating_sub(state.bytes) {
            state.responses.insert(self.id, Response::StorageLimit);
        } else {
            state.bytes += bytes;
            state.responses.insert(self.id, Response::Ready(response));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_document_drops_pending_upload() {
        let responses = AsyncFetchResponses::default();
        let (started, running) = std::sync::mpsc::channel();
        let (guard, closed) = std::sync::mpsc::channel::<()>();
        let id = responses
            .start_upload(move |_body| async move {
                let _guard = guard;
                started.send(()).unwrap();
                std::future::pending().await
            })
            .unwrap();
        let limit = std::time::Duration::from_secs(5);
        running.recv_timeout(limit).unwrap();
        responses.close();
        assert_eq!(
            closed.recv_timeout(limit),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(responses.write_upload(id, Some(b"closed")).is_err());
    }

    #[test]
    fn abort_and_close_discard_completed_and_late_responses() {
        let responses = AsyncFetchResponses::default();
        let completed = responses.reserve().unwrap();
        let completed_id = completed.id;
        completed.complete(vec!["body".repeat(1024)]);
        assert!(responses.0.lock().unwrap().bytes > 0);
        responses.cancel(completed_id);
        assert_eq!(responses.0.lock().unwrap().bytes, 0);
        let aborted = responses.reserve().unwrap();
        let aborted_id = aborted.id;
        responses.cancel(aborted_id);
        aborted.complete(vec!["late abort".repeat(1024)]);
        assert!(responses.take(aborted_id).is_none());
        let late = responses.reserve().unwrap();
        let late_id = late.id;
        responses
            .reserve()
            .unwrap()
            .complete(vec!["queued".repeat(1024)]);
        responses.close();
        std::thread::spawn(move || late.complete(vec!["late close".repeat(1024)]))
            .join()
            .unwrap();
        assert!(responses.take(late_id).is_none());
        assert!(responses.reserve().is_none());
        let state = responses.0.lock().unwrap();
        assert!(state.responses.is_empty());
        assert_eq!(state.bytes, 0);
    }

    #[test]
    fn workers_do_not_keep_dropped_documents_alive_or_cross_document_boundaries() {
        let first = AsyncFetchResponses::default();
        let second = AsyncFetchResponses::default();
        let ticket = first.reserve().unwrap();
        let id = ticket.id;
        assert!(first.take(id).is_none()); // Polling must retain the pending slot.
        ticket.complete(vec!["first document".to_owned()]);
        assert!(second.take(id).is_none());
        assert_eq!(first.take(id).unwrap(), ["first document"]);
        assert_eq!(first.0.lock().unwrap().bytes, 0);
        let late = first.reserve().unwrap();
        let owner = late.owner.clone();
        drop(first);
        assert!(owner.upgrade().is_none());
        late.complete(vec!["discard".repeat(1024)]);
    }

    #[test]
    fn bounds_pending_requests_and_retained_responses_without_stranding_promises() {
        let responses = AsyncFetchResponses::with_limits(2, 1024);
        let first = responses.reserve().unwrap();
        let first_id = first.id;
        let second = responses.reserve().unwrap();
        let second_id = second.id;
        assert!(responses.reserve().is_none());
        first.complete(vec!["x".repeat(600)]);
        second.complete(vec!["y".repeat(600)]);
        assert!(responses.ready(first_id));
        assert!(responses.ready(second_id));
        assert_eq!(responses.take(second_id).unwrap()[0], "__ERR__");
        assert_eq!(responses.take(first_id).unwrap()[0].len(), 600);
        assert_eq!(responses.0.lock().unwrap().bytes, 0);
        let oversized = responses.reserve().unwrap();
        let id = oversized.id;
        oversized.complete(vec!["z".repeat(1025)]);
        assert_eq!(responses.take(id).unwrap()[0], "__ERR__");
        assert_eq!(responses.0.lock().unwrap().bytes, 0);
        assert!(responses.reserve().is_some());
    }

    #[test]
    fn live_fetch_abort_and_document_close_release_pending_slots() {
        use crate::{Limits, PageRuntime};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::time::Duration;

        for abort in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let (requested_tx, requested_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let server = std::thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "Fetch never connected"
                            );
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                assert!(stream.read(&mut request).unwrap() > 0);
                requested_tx.send(()).unwrap();
                // Cleanup must happen while the network response is still pending.
                release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate",
                    )
                    .unwrap();
            });
            let mut page = PageRuntime::from_html(
                Limits {
                    memory_bytes: 32 * 1024 * 1024,
                    stack_bytes: 512 * 1024,
                    source_bytes: 1024 * 1024,
                },
                "<title>Fetch lifetime</title>",
                &url,
                None,
            )
            .unwrap();
            page.set_live_socket_enabled(true).unwrap();
            let owner = page.dom.as_ref().unwrap().borrow().async_fetch.0.clone();
            page.evaluate(
                "globalThis.fetchError=''; globalThis.controller=new AbortController(); fetch('/late', {signal:controller.signal}).catch(e=>fetchError=e.name);",
                "pending-fetch.js", Duration::from_secs(2),
            ).unwrap();
            requested_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(owner.lock().unwrap().responses.len(), 1);
            if abort {
                page.evaluate(
                    "controller.abort()",
                    "abort-fetch.js",
                    Duration::from_secs(2),
                )
                .unwrap();
                page.advance_timers(Duration::from_millis(20), Duration::from_secs(2))
                    .unwrap();
                assert_eq!(
                    page.evaluate_to_string(
                        "fetchError",
                        "fetch-result.js",
                        Duration::from_secs(2)
                    )
                    .unwrap(),
                    "AbortError"
                );
            } else {
                page.close_document();
                assert!(owner.lock().unwrap().closed);
            }
            assert!(owner.lock().unwrap().responses.is_empty());
            assert_eq!(owner.lock().unwrap().bytes, 0);
            release_tx.send(()).unwrap();
            server.join().unwrap();
            page.close();
        }
    }
}
