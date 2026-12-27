use std::{sync::Arc, time::Duration};

use my_telemetry::TELEMETRY_INTERFACE;
use tokio_stream::StreamExt;
use tonic::Code;

use crate::{
    calls_grpc::WorkRequest,
    client,
    server::{self, App, FullGrpcService},
};

const STEP: Duration = Duration::from_millis(100);

fn request<T>(message: T, process_id: i64) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    request
        .metadata_mut()
        .insert("process-id", process_id.to_string().parse().unwrap());
    request
}

// The collector is shared by the whole process, and reading drains it: this is the only test which
// reads it. The others call with no process, so they write nothing.
#[tokio::test]
async fn an_event_says_how_the_handler_ended_not_the_call() {
    TELEMETRY_INTERFACE
        .writer_is_set
        .store(true, std::sync::atomic::Ordering::Relaxed);

    let app = Arc::new(App::default());
    let addr = server::start(FullGrpcService { app }).await;
    let mut client = client::of_tonic(&addr);

    let work = WorkRequest {
        work_millis: STEP.as_millis() as i32 * 2,
        ..Default::default()
    };
    let fails = WorkRequest {
        answer_code: Code::NotFound as i32,
        ..Default::default()
    };
    let panics = WorkRequest {
        panics: true,
        ..Default::default()
    };

    // The caller waits for the answer
    client.work(request(work, 1)).await.unwrap();
    client.work(request(fails, 2)).await.unwrap_err();
    client.work(request(panics, 3)).await.unwrap_err();
    client.work_stream(request(panics, 4)).await.unwrap_err();

    // The caller leaves: the handler goes on
    let requests = tokio_stream::iter([work]);
    let _ = tokio::time::timeout(STEP, client.work(request(work, 5))).await;
    let _ = tokio::time::timeout(STEP, client.collect(request(requests, 6))).await;

    // The caller leaves, and the handler goes with it
    let requests = tokio_stream::iter([work]).chain(tokio_stream::pending());
    let _ = tokio::time::timeout(STEP, client.collect(request(requests, 7))).await;
    let _ = tokio::time::timeout(STEP, client.work_stream(request(work, 8))).await;

    tokio::time::sleep(STEP * 2).await;

    let mut events: Vec<_> = TELEMETRY_INTERFACE
        .telemetry_collector
        .lock()
        .get_events()
        .unwrap()
        .into_iter()
        .map(|event| {
            let took = Duration::from_micros((event.finished - event.started) as u64);
            // `Err` - it was written as a fail
            let result = match event.fail {
                Some(fail) => Err(fail),
                None => Ok(event.success.unwrap()),
            };
            (event.process_id, event.data, result, took >= STEP * 2)
        })
        .collect();

    events.sort();

    let event = |process_id: i64, method: &str, result: Result<&str, &str>, is_whole: bool| {
        (
            process_id,
            format!("GRPC: {method}"),
            result.map(String::from).map_err(String::from),
            is_whole,
        )
    };

    assert_eq!(
        vec![
            event(1, "Work", Ok("done"), true),
            event(
                2,
                "Work",
                Err("NotFound: the handler is asked for it"),
                false
            ),
            event(3, "Work", Err("Panic"), false),
            event(4, "WorkStream", Err("Panic"), false),
            event(5, "Work", Ok("done"), true),
            event(6, "Collect", Ok("done"), true),
            event(7, "Collect", Err("Cancelled"), false),
            event(8, "WorkStream", Err("Cancelled"), false),
        ],
        events
    );
}
