/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

//! The requests a connection has received and not yet answered.
//!
//! Every request gets exactly one response. Its handler answers through a
//! [`Responder`]; a client cancellation answers it from the reader thread as
//! soon as the cancellation arrives; and a request whose `Responder` is
//! dropped unanswered gets an internal error, so the client is never left
//! waiting. Whichever answer comes first wins, and later ones are discarded.
//!
//! Each unanswered request also holds the cancellation handle of the work being done
//! for it, so that a client cancellation stops that work when it answers the request,
//! even while the work runs, and a commit can stop all of it.
//!
//! Part of this design exists only for clients that reuse request IDs. The LSP and
//! JSON-RPC specifications allow a client to reuse an ID once its request has been
//! answered, and a cancellation answers a request while its handler may still be
//! running. No client we know of reuses IDs, but if one did, an answer matched to a
//! request by ID alone could reach the later request. So each registration gets its
//! own number, and an answer is sent only while that number is still registered.

use std::collections::HashMap;
use std::sync::Arc;

use crossbeam_channel::Sender;
use lsp_server::ErrorCode;
use lsp_server::RequestId;
use pyrefly_util::lock::Mutex;
use pyrefly_util::task_heap::CancellationHandle;
use serde::Serialize;
use tracing::info;

use crate::lsp::non_wasm::protocol::Message;
use crate::lsp::non_wasm::protocol::Response;

/// The unanswered requests of one connection.
pub(crate) struct PendingRequests {
    /// Where this connection's responses are written.
    sender: Sender<Message>,
    inner: Mutex<PendingRequestsInner>,
}

struct PendingRequestsInner {
    /// Distinguishes requests that reuse an ID. The specifications let a client reuse
    /// an ID once the first request is answered, including by a cancellation, while
    /// the first request's handler is still running. No client we know of does this;
    /// see the module documentation.
    next_registration: u64,
    /// The unanswered requests.
    requests: HashMap<RequestId, PendingRequest>,
}

struct PendingRequest {
    registration: u64,
    /// Stops the work being done for the request, if any.
    cancellation: Option<CancellationHandle>,
}

impl PendingRequests {
    pub(crate) fn new(sender: Sender<Message>) -> Arc<Self> {
        Arc::new(Self {
            sender,
            inner: Mutex::new(PendingRequestsInner {
                next_registration: 0,
                requests: HashMap::new(),
            }),
        })
    }

    /// Record a request that has just been received. If a request with the same ID
    /// is still unanswered, answer the new one with an error and return `None`:
    /// responses are matched to requests by ID, so the client could not tell the two
    /// answers apart. No client we know of sends such a request.
    pub(crate) fn register(self: &Arc<Self>, id: RequestId) -> Option<Responder> {
        let mut inner = self.inner.lock();
        if inner.requests.contains_key(&id) {
            drop(inner);
            self.send(Response::new_err(
                id,
                ErrorCode::InvalidRequest as i32,
                "Another request with this ID has not been answered yet".to_owned(),
            ));
            return None;
        }
        let registration = inner.next_registration;
        inner.next_registration += 1;
        inner.requests.insert(
            id.clone(),
            PendingRequest {
                registration,
                cancellation: None,
            },
        );
        Some(Responder {
            pending: self.clone(),
            id,
            registration,
        })
    }

    /// Stop the work for an unanswered request and answer it as cancelled by the client.
    /// The work is stopped first, so a client that has the answer knows the work was told
    /// to stop. Return whether the request was unanswered.
    pub(crate) fn cancel(&self, id: &RequestId) -> bool {
        let Some(request) = self.inner.lock().requests.remove(id) else {
            return false;
        };
        if let Some(cancellation) = request.cancellation {
            cancellation.cancel();
        }
        self.send(Response::new_err(
            id.clone(),
            ErrorCode::RequestCanceled as i32,
            format!("Request {id} is canceled by the client"),
        ));
        true
    }

    /// Remove the request if `registration` still names it. A `true` result gives
    /// the caller the one right to answer it. Comparing the registration, not just the
    /// ID, keeps a handler from answering a later request that reuses its ID.
    fn take(&self, id: &RequestId, registration: u64) -> bool {
        let mut inner = self.inner.lock();
        if !inner
            .requests
            .get(id)
            .is_some_and(|request| request.registration == registration)
        {
            return false;
        }
        inner.requests.remove(id);
        true
    }

    /// Stop the work for every unanswered request without answering it. Each handler
    /// answers once its work stops, and work that has not started yet does not start.
    pub(crate) fn cancel_work(&self) {
        for request in self.inner.lock().requests.values() {
            if let Some(cancellation) = &request.cancellation {
                cancellation.cancel();
            }
        }
    }

    fn send(&self, response: Response) {
        if self.sender.send(Message::Response(response)).is_err() {
            info!("Connection closed.");
        }
    }
}

/// The right to answer one request. It has one owner: a handler that hands the request
/// to other work moves the responder to it rather than sharing it.
pub(crate) struct Responder {
    pending: Arc<PendingRequests>,
    id: RequestId,
    /// Which registration of `id` this responder answers, in case a client reuses it.
    registration: u64,
}

impl Responder {
    pub(crate) fn id(&self) -> &RequestId {
        &self.id
    }

    /// Whether the request is still unanswered, so that work on it is still useful.
    pub(crate) fn is_pending(&self) -> bool {
        self.pending
            .inner
            .lock()
            .requests
            .get(&self.id)
            .is_some_and(|request| request.registration == self.registration)
    }

    /// Let a client cancellation or a commit stop the request's work through
    /// `cancellation`, in place of the handle attached before. If the request has been
    /// answered, or the handle attached before was cancelled, cancel `cancellation`
    /// instead: the work it stops must not run.
    pub(crate) fn attach_cancellation(&self, cancellation: CancellationHandle) {
        let mut inner = self.pending.inner.lock();
        match inner.requests.get_mut(&self.id) {
            Some(request)
                if request.registration == self.registration
                    && !request
                        .cancellation
                        .as_ref()
                        .is_some_and(|attached| attached.is_cancelled()) =>
            {
                request.cancellation = Some(cancellation);
            }
            _ => cancellation.cancel(),
        }
    }

    /// Stop letting a client cancellation or a commit stop the request's work.
    pub(crate) fn detach_cancellation(&self) {
        let mut inner = self.pending.inner.lock();
        if let Some(request) = inner.requests.get_mut(&self.id)
            && request.registration == self.registration
        {
            request.cancellation = None;
        }
    }

    /// Answer the request with `result` if it is still unanswered.
    pub(crate) fn ok(&self, result: impl Serialize) {
        self.send(Response::new_ok(self.id.clone(), result));
    }

    /// Send `response` if the request is still unanswered.
    pub(crate) fn send(&self, response: Response) {
        debug_assert_eq!(
            response.id, self.id,
            "a responder answers only its own request"
        );
        if self.pending.take(&self.id, self.registration) {
            self.pending.send(response);
        }
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        if self.pending.take(&self.id, self.registration) {
            self.pending.send(Response::new_err(
                self.id.clone(),
                ErrorCode::InternalError as i32,
                format!("Request {} was not answered", self.id),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use crossbeam_channel::Receiver;
    use dupe::Dupe;

    use super::*;

    fn pending() -> (Arc<PendingRequests>, Receiver<Message>) {
        let (sender, receiver) = crossbeam_channel::unbounded();
        (PendingRequests::new(sender), receiver)
    }

    fn responses(receiver: &Receiver<Message>) -> Vec<(RequestId, Option<i32>)> {
        receiver
            .try_iter()
            .map(|message| match message {
                Message::Response(response) => {
                    (response.id, response.error.map(|error| error.code))
                }
                _ => panic!("only responses are sent"),
            })
            .collect()
    }

    #[test]
    fn test_only_the_first_answer_is_sent() {
        let (pending, receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        responder.send(Response::new_ok(RequestId::from(1), ()));
        responder.send(Response::new_ok(RequestId::from(1), ()));
        drop(responder);
        assert_eq!(responses(&receiver), vec![(RequestId::from(1), None)]);
    }

    #[test]
    fn test_cancellation_answers_and_suppresses_the_handler() {
        let (pending, receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        assert!(pending.cancel(&RequestId::from(1)));
        assert!(!responder.is_pending());
        responder.send(Response::new_ok(RequestId::from(1), ()));
        assert!(
            !pending.cancel(&RequestId::from(1)),
            "an answered request cannot be cancelled"
        );
        assert_eq!(
            responses(&receiver),
            vec![(RequestId::from(1), Some(ErrorCode::RequestCanceled as i32))]
        );
    }

    #[test]
    fn test_reused_id_is_not_answered_by_the_old_handler() {
        let (pending, receiver) = pending();
        let old = pending.register(RequestId::from(1)).unwrap();
        pending.cancel(&RequestId::from(1));
        let new = pending.register(RequestId::from(1)).unwrap();
        old.send(Response::new_ok(RequestId::from(1), "old"));
        drop(old);
        assert!(
            new.is_pending(),
            "the old handler must not answer the new request"
        );
        new.send(Response::new_ok(RequestId::from(1), "new"));
        assert_eq!(
            responses(&receiver),
            vec![
                (RequestId::from(1), Some(ErrorCode::RequestCanceled as i32)),
                (RequestId::from(1), None),
            ]
        );
    }

    #[test]
    fn test_answered_id_can_be_reused_while_its_handler_runs() {
        let (pending, receiver) = pending();
        let old = pending.register(RequestId::from(1)).unwrap();
        old.send(Response::new_ok(RequestId::from(1), "old"));
        let new = pending.register(RequestId::from(1));
        assert!(
            new.is_some(),
            "an answered request does not block its ID, even before its handler finishes"
        );
        drop((old, new));
        assert_eq!(
            responses(&receiver),
            vec![
                (RequestId::from(1), None),
                (RequestId::from(1), Some(ErrorCode::InternalError as i32)),
            ]
        );
    }

    #[test]
    fn test_cancellation_stops_the_attached_work() {
        let (pending, receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        let replaced = CancellationHandle::default();
        responder.attach_cancellation(replaced.dupe());
        let running = CancellationHandle::default();
        responder.attach_cancellation(running.dupe());
        pending.cancel(&RequestId::from(1));
        assert!(running.is_cancelled());
        assert!(
            !replaced.is_cancelled(),
            "only the handle attached last stops the work"
        );
        assert_eq!(
            responses(&receiver),
            vec![(RequestId::from(1), Some(ErrorCode::RequestCanceled as i32))]
        );
    }

    #[test]
    fn test_work_attached_after_cancellation_does_not_run() {
        let (pending, _receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        pending.cancel(&RequestId::from(1));
        let late = CancellationHandle::default();
        responder.attach_cancellation(late.dupe());
        assert!(late.is_cancelled());
    }

    #[test]
    fn test_cancel_work_stops_queued_work_without_answering() {
        let (pending, receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        let queued = CancellationHandle::default();
        responder.attach_cancellation(queued.dupe());
        pending.cancel_work();
        assert!(queued.is_cancelled());
        assert!(responder.is_pending(), "stopping work does not answer");
        let started = CancellationHandle::default();
        responder.attach_cancellation(started.dupe());
        assert!(
            started.is_cancelled(),
            "work queued before the stop must not start"
        );
        drop(responder);
        assert_eq!(
            responses(&receiver),
            vec![(RequestId::from(1), Some(ErrorCode::InternalError as i32))]
        );
    }

    #[test]
    fn test_detached_work_is_not_stopped() {
        let (pending, _receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        let work = CancellationHandle::default();
        responder.attach_cancellation(work.dupe());
        responder.detach_cancellation();
        pending.cancel_work();
        pending.cancel(&RequestId::from(1));
        assert!(!work.is_cancelled());
    }

    #[test]
    fn test_cancellation_does_not_stop_work_for_reused_id() {
        let (pending, _receiver) = pending();
        let old = pending.register(RequestId::from(1)).unwrap();
        pending.cancel(&RequestId::from(1));
        let new = pending.register(RequestId::from(1)).unwrap();
        let new_work = CancellationHandle::default();
        new.attach_cancellation(new_work.dupe());
        let old_work = CancellationHandle::default();
        old.attach_cancellation(old_work.dupe());
        assert!(old_work.is_cancelled(), "the old request was cancelled");
        assert!(
            !new_work.is_cancelled(),
            "the old request must not replace or stop the new request's work"
        );
        pending.cancel(&RequestId::from(1));
        assert!(new_work.is_cancelled());
    }

    #[test]
    fn test_duplicate_pending_id_is_rejected() {
        let (pending, receiver) = pending();
        let first = pending.register(RequestId::from(1)).unwrap();
        assert!(pending.register(RequestId::from(1)).is_none());
        assert!(first.is_pending());
        assert_eq!(
            responses(&receiver),
            vec![(RequestId::from(1), Some(ErrorCode::InvalidRequest as i32))]
        );
    }

    #[test]
    fn test_dropping_the_responder_answers_with_an_error() {
        let (pending, receiver) = pending();
        let responder = pending.register(RequestId::from(1)).unwrap();
        drop(responder);
        assert_eq!(
            responses(&receiver),
            vec![(RequestId::from(1), Some(ErrorCode::InternalError as i32))]
        );
    }
}
