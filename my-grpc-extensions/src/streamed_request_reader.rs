use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use tokio_stream::StreamExt;

/// Reads the stream of requests of a call. Read it in the handler itself, not in a task of its own:
/// only there a stream which the caller has cut half-way is not taken for a whole one.
pub struct StreamedRequestReader<TItem> {
    stream: tonic::Streaming<TItem>,
    timeout: Duration,
    // Raised when the stream has been read to its end
    pub(crate) is_read: Arc<AtomicBool>,
}

impl<TItem> StreamedRequestReader<TItem> {
    pub fn new(stream: tonic::Streaming<TItem>) -> Self {
        Self {
            stream,
            timeout: Duration::from_secs(20),
            is_read: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_timeout(mut self, value: Duration) -> Self {
        self.timeout = value;
        self
    }

    pub async fn get_next(&mut self) -> Option<tonic::Result<TItem>> {
        let future = self.stream.next();

        let result = tokio::time::timeout(self.timeout, future).await;

        if result.is_err() {
            return Some(Err(tonic::Status::unavailable(format!(
                "Timeout: {:?}",
                self.timeout
            ))));
        }

        let result = result.unwrap();

        if result.is_none() {
            self.wait_for_end_to_prove_real().await;
        }

        result
    }

    // A caller which gives the call up - by its timeout, for one - cuts the stream, and tonic shows
    // that as an ordinary end: half of a batch would pass for the whole one. The server drops such
    // a call together with its handler, but only when the handler waits for something. So it waits
    // here for once, and what is after this line runs only if the end is real.
    async fn wait_for_end_to_prove_real(&self) {
        tokio::task::yield_now().await;
        self.is_read.store(true, Ordering::Relaxed);
    }

    pub async fn into_vec<TResult: From<TItem>>(mut self) -> tonic::Result<Vec<TResult>> {
        let mut result = Vec::new();

        while let Some(item) = self.get_next().await {
            let item = item?;
            result.push(item.into());
        }

        Ok(result)
    }
}

// `generate_server!` hands over a reader, and a handler may take the stream of tonic as well
impl<TItem> From<StreamedRequestReader<TItem>> for tonic::Streaming<TItem> {
    fn from(src: StreamedRequestReader<TItem>) -> Self {
        src.stream
    }
}

impl<TItem> Into<StreamedRequestReader<TItem>> for tonic::Streaming<TItem> {
    fn into(self) -> StreamedRequestReader<TItem> {
        StreamedRequestReader::new(self)
    }
}
