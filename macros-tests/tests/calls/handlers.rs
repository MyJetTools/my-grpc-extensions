use std::{future::Future, sync::Arc, time::Duration};

use futures_util::{future::join_all, StreamExt};
use tonic::Code;

use crate::{
    calls_grpc::WorkRequest,
    client,
    server::{self, App, FullGrpcService, PlainGrpcService, WithErrorGrpcService},
};

const STEP: Duration = Duration::from_millis(100);

fn two_steps_of_work() -> WorkRequest {
    WorkRequest {
        work_millis: STEP.as_millis() as i32 * 2,
        ..Default::default()
    }
}

// A server for each set of the flags of the macro: its address, and what its handlers have done
async fn start_servers() -> [(String, Arc<App>); 3] {
    let full = Arc::new(App::default());
    let with_error = Arc::new(App::default());
    let plain = Arc::new(App::default());

    [
        (
            server::start(FullGrpcService { app: full.clone() }).await,
            full,
        ),
        (
            server::start(WithErrorGrpcService {
                app: with_error.clone(),
            })
            .await,
            with_error,
        ),
        (
            server::start(PlainGrpcService { app: plain.clone() }).await,
            plain,
        ),
    ]
}

async fn leave_after<T>(waits: Duration, call: impl Future<Output = tonic::Result<T>>) {
    if let Ok(answer) = tokio::time::timeout(waits, call).await {
        panic!("The answer came before the caller left: {:?}", answer.err());
    }
}

#[tokio::test]
async fn a_handler_is_finished_after_its_caller_has_left() {
    for (addr, app) in start_servers().await {
        let mut client = client::of_tonic(&addr);

        leave_after(STEP, client.work(two_steps_of_work())).await;
        assert_eq!((1, 0), (app.started(), app.finished()));

        // The connection goes with the caller
        drop(client);

        tokio::time::sleep(STEP * 2).await;
        assert_eq!((1, 1), (app.started(), app.finished()));
    }
}

#[tokio::test]
async fn a_handler_which_has_read_its_stream_is_finished_after_its_caller_has_left() {
    for (addr, app) in start_servers().await {
        let mut client = client::of_tonic(&addr);
        let requests = [WorkRequest::default(), two_steps_of_work()];

        leave_after(STEP, client.collect(tokio_stream::iter(requests))).await;
        assert_eq!((1, 0), (app.started(), app.finished()));

        tokio::time::sleep(STEP * 2).await;
        assert_eq!((1, 1), (app.started(), app.finished()));
    }
}

// The answer is the stream, and there is nobody to read it
#[tokio::test]
async fn a_handler_of_a_streamed_response_goes_with_its_caller() {
    for (addr, app) in start_servers().await {
        let mut client = client::of_tonic(&addr);

        leave_after(STEP, client.work_stream(two_steps_of_work())).await;

        tokio::time::sleep(STEP * 2).await;
        assert_eq!((1, 0), (app.started(), app.finished()));
    }
}

// Tonic shows the cut as an ordinary end of the stream, so a part of it could pass for all of it
async fn cut_streams() {
    // A server closes the connection if more calls than that are cut before it has seen them
    const CALLS_PER_CONNECTION: usize = 20;

    for (addr, app) in start_servers().await {
        let calls = (0..15).flat_map(|connection_no| {
            let client = client::of_tonic(&addr);

            (0..CALLS_PER_CONNECTION).map(move |call_no| {
                let mut client = client.clone();

                async move {
                    let part = vec![WorkRequest::default(); (connection_no + call_no) % 5];
                    let requests = tokio_stream::iter(part).chain(futures_util::stream::pending());

                    let waits = Duration::from_millis(call_no as u64);
                    leave_after(waits, client.collect(requests)).await;
                }
            })
        });

        join_all(calls).await;

        // And this one is not cut
        let requests = vec![WorkRequest::default(); 5];
        client::of_tonic(&addr)
            .collect(tokio_stream::iter(requests))
            .await
            .unwrap();

        assert_eq!(vec![5], app.collected());
    }
}

#[tokio::test]
async fn a_stream_the_caller_has_cut_is_not_taken_for_a_whole_one() {
    cut_streams().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_the_caller_has_cut_is_not_taken_for_a_whole_one_on_many_threads() {
    cut_streams().await;
}

#[tokio::test]
async fn a_panic_of_a_handler_is_answered() {
    let request = WorkRequest {
        panics: true,
        ..Default::default()
    };

    for (addr, _) in start_servers().await {
        let mut client = client::of_tonic(&addr);
        let requests = tokio_stream::iter([request]);

        let answers = [
            client.work(request).await.unwrap_err(),
            client.collect(requests).await.unwrap_err(),
            client.work_stream(request).await.unwrap_err(),
        ];

        for answer in answers {
            assert_eq!(Code::Internal, answer.code());
            assert_eq!("handler panicked", answer.message());
        }
    }
}
