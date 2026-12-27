//! How `generate_server!` runs the handlers. Public for a handler written by hand.

use std::{
    future::Future,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{ready, Context, Poll},
};

use futures_util::FutureExt;

use crate::StreamedRequestReader;

/// Runs a handler to its end, even if the caller leaves before it - by a timeout of its own, for
/// one. The server drops the call then, and a bare handler with it, at whatever `.await` it is: of
/// two writes only the first is made. What is left of this one is finished by a task of its own.
///
/// A panic is answered as [`catch_panic`] does.
pub async fn run_to_completion<TResult: Send + 'static>(
    handler: impl Future<Output = Result<TResult, tonic::Status>> + Send + 'static,
) -> Result<TResult, tonic::Status> {
    RunningHandler {
        handler: Some(Box::pin(catch_panic(handler))),
        request_is_read: None,
    }
    .await
}

/// [`run_to_completion`] of a handler which takes a stream of requests. It has the whole request
/// only when it has read the stream to its end: if the caller leaves before, the rest is not
/// coming, so the handler is dropped with the call.
pub async fn run_to_completion_from_stream<TItem, TResult, THandler>(
    stream: tonic::Streaming<TItem>,
    handler: impl FnOnce(StreamedRequestReader<TItem>) -> THandler,
) -> Result<TResult, tonic::Status>
where
    TResult: Send + 'static,
    THandler: Future<Output = Result<TResult, tonic::Status>> + Send + 'static,
{
    let request = StreamedRequestReader::new(stream);
    let request_is_read = request.is_read.clone();

    RunningHandler {
        handler: Some(Box::pin(catch_panic(handler(request)))),
        request_is_read: Some(request_is_read),
    }
    .await
}

/// Answers `Internal` for a handler which panicked. What it panicked with stays in the log, where
/// the panic hook has written it. With no answer the server resets the call, and the caller can not
/// tell that from a call which was cancelled.
pub async fn catch_panic<TResult>(
    handler: impl Future<Output = Result<TResult, tonic::Status>>,
) -> Result<TResult, tonic::Status> {
    // Unwind safe: nobody polls the handler after its panic.
    match AssertUnwindSafe(handler).catch_unwind().await {
        Ok(result) => result,
        Err(_) => Err(tonic::Status::internal("handler panicked")),
    }
}

type BoxedHandler<TResult> =
    Pin<Box<dyn Future<Output = Result<TResult, tonic::Status>> + Send + 'static>>;

// Runs as a part of the call, and moves to a task of its own if the call is dropped.
struct RunningHandler<TResult: Send + 'static> {
    // None - it has finished
    handler: Option<BoxedHandler<TResult>>,
    // None - the request is a message, which comes whole before the handler is called
    request_is_read: Option<Arc<AtomicBool>>,
}

impl<TResult: Send + 'static> Future for RunningHandler<TResult> {
    type Output = Result<TResult, tonic::Status>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let handler = self
            .handler
            .as_mut()
            .expect("Handler is polled after it has finished");

        let result = ready!(handler.as_mut().poll(cx));
        self.handler = None;

        Poll::Ready(result)
    }
}

impl<TResult: Send + 'static> Drop for RunningHandler<TResult> {
    fn drop(&mut self) {
        let Some(handler) = self.handler.take() else {
            return;
        };

        if let Some(request_is_read) = &self.request_is_read {
            if !request_is_read.load(Ordering::Relaxed) {
                return;
            }
        }

        // Without a runtime there is nothing to finish it with.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(handler);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const HALF: Duration = Duration::from_millis(50);

    // Raises the flag when it gets to its end
    async fn two_steps(is_finished: Arc<AtomicBool>) -> Result<(), tonic::Status> {
        tokio::time::sleep(HALF * 2).await;
        is_finished.store(true, Ordering::Relaxed);
        Ok(())
    }

    #[tokio::test]
    async fn a_dropped_call_leaves_its_handler_running() {
        let is_finished = Arc::new(AtomicBool::new(false));

        let call = run_to_completion(two_steps(is_finished.clone()));
        assert!(tokio::time::timeout(HALF, call).await.is_err());
        assert!(!is_finished.load(Ordering::Relaxed));

        tokio::time::sleep(HALF * 3).await;
        assert!(is_finished.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn a_handler_goes_with_its_call_until_the_request_is_read() {
        for request_is_read in [false, true] {
            let is_finished = Arc::new(AtomicBool::new(false));

            let call = RunningHandler {
                handler: Some(Box::pin(two_steps(is_finished.clone()))),
                request_is_read: Some(Arc::new(AtomicBool::new(request_is_read))),
            };
            assert!(tokio::time::timeout(HALF, call).await.is_err());

            tokio::time::sleep(HALF * 3).await;
            assert_eq!(request_is_read, is_finished.load(Ordering::Relaxed));
        }
    }

    #[tokio::test]
    async fn a_panic_is_answered_without_what_it_says() {
        let result: Result<(), _> = run_to_completion(async {
            tokio::task::yield_now().await;
            panic!("password is 12345");
        })
        .await;

        let status = result.unwrap_err();
        assert_eq!(status.code(), tonic::Code::Internal);
        assert_eq!(status.message(), "handler panicked");
    }

    #[test]
    fn a_call_can_be_dropped_out_of_a_runtime() {
        let mut call = Box::pin(run_to_completion(std::future::pending::<
            Result<(), tonic::Status>,
        >()));

        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(call.as_mut().poll(&mut cx).is_pending());
        drop(call);
    }
}
