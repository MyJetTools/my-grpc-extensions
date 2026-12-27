use crate::{
    GrpcChannel, GrpcReadError, RequestWithInputAsStreamGrpcExecutor, StreamedRequest,
    StreamedResponse,
};

use super::{retry_policy::RetryPolicy, RequestWithInputAsStreamWithResponseAsStreamGrpcExecutor};

pub struct RequestBuilderWithInputStreamWithRetries<
    TService: Send + Sync + 'static,
    TRequest: Clone + Send + Sync + 'static,
> {
    input_contract: StreamedRequest<TRequest>,
    channel: GrpcChannel<TService>,
    retry_policy: RetryPolicy,
}

impl<TService: Send + Sync + 'static, TRequest: Clone + Send + Sync + 'static>
    RequestBuilderWithInputStreamWithRetries<TService, TRequest>
{
    pub fn new(
        input_contract: StreamedRequest<TRequest>,
        channel: GrpcChannel<TService>,
        max_attempts_amount: usize,
    ) -> Self {
        Self {
            input_contract,
            channel,
            retry_policy: RetryPolicy::new(max_attempts_amount),
        }
    }

    /// The call may run twice with no harm, so it is repeated on a timeout and on `Internal` too -
    /// though the server may have run it already.
    pub fn idempotent(mut self) -> Self {
        self.retry_policy = self.retry_policy.idempotent();
        self
    }

    pub async fn get_response<
        TResponse,
        TExecutor: RequestWithInputAsStreamGrpcExecutor<TService, TRequest, TResponse> + Send + Sync + 'static,
    >(
        mut self,
        grpc_executor: &TExecutor,
    ) -> Result<TResponse, GrpcReadError>
    where
        TResponse: Send + Sync + 'static,
    {
        let mut attempt_no = 0;
        loop {
            let result = self
                .channel
                .execute_input_as_stream(&self.input_contract, grpc_executor)
                .await;

            match result {
                Ok(response) => return Ok(response),
                Err(err) => {
                    // The failed attempt could have consumed the items of a live input stream.
                    // Retrying it would silently send an incomplete stream, so the error is returned as is.
                    if !self.input_contract.can_be_retried().await {
                        return Err(err);
                    }

                    attempt_no += 1;
                    if !self.retry_policy.has_to_repeat(attempt_no, &err) {
                        return Err(err);
                    }
                }
            }
        }
    }

    pub async fn get_streamed_response<
        TResponse,
        TExecutor: RequestWithInputAsStreamWithResponseAsStreamGrpcExecutor<TService, TRequest, TResponse>
            + Send
            + Sync
            + 'static,
    >(
        mut self,
        grpc_executor: &TExecutor,
    ) -> Result<StreamedResponse<TResponse>, GrpcReadError>
    where
        TResponse: Send + Sync + 'static,
    {
        let mut attempt_no = 0;
        loop {
            let result = self
                .channel
                .execute_input_as_stream_response_as_stream(&self.input_contract, grpc_executor)
                .await;

            match result {
                Ok(stream_to_read) => {
                    return Ok(StreamedResponse::new(
                        stream_to_read,
                        self.channel.request_timeout,
                    ));
                }
                Err(err) => {
                    // The failed attempt could have consumed the items of a live input stream.
                    // Retrying it would silently send an incomplete stream, so the error is returned as is.
                    if !self.input_contract.can_be_retried().await {
                        return Err(err);
                    }

                    attempt_no += 1;
                    if !self.retry_policy.has_to_repeat(attempt_no, &err) {
                        return Err(err);
                    }
                }
            }
        }
    }
}
