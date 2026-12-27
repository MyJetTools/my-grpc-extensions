use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use my_grpc_extensions::GrpcReadError;
use my_telemetry::MyTelemetryContext;
use tokio::net::{TcpListener, TcpStream};
use tonic::Code;

use crate::{
    calls_grpc::WorkRequest,
    client,
    server::{self, App, FullGrpcService},
};

const CTX: MyTelemetryContext = MyTelemetryContext::Empty;

async fn start_server() -> (String, Arc<App>) {
    let app = Arc::new(App::default());
    let addr = server::start(FullGrpcService { app: app.clone() }).await;
    (addr, app)
}

fn answer(code: Code) -> WorkRequest {
    WorkRequest {
        answer_code: code as i32,
        ..Default::default()
    }
}

fn code_of<T: std::fmt::Debug>(result: Result<T, GrpcReadError>) -> Code {
    match result.unwrap_err() {
        GrpcReadError::TonicStatus(status) => status.code(),
        other => panic!("A status is expected, not {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_of_the_server_is_not_repeated() {
    let (addr, app) = start_server().await;
    let by_default = client::by_default(&addr);
    let idempotent = client::idempotent(&addr);

    for (no, code) in [
        Code::InvalidArgument,
        Code::NotFound,
        Code::PermissionDenied,
        Code::Unknown,
        Code::Cancelled,
        Code::DeadlineExceeded,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(code, code_of(by_default.work(answer(code), &CTX).await));
        assert_eq!(code, code_of(idempotent.work(answer(code), &CTX).await));
        assert_eq!((no + 1) * 2, app.started(), "{code:?}");
    }
}

#[tokio::test]
async fn retries_is_the_number_of_attempts() {
    let (addr, app) = start_server().await;
    let client = client::by_default(&addr);

    let request = answer(Code::Unavailable);

    client.work(request, &CTX).await.unwrap_err();
    assert_eq!(3, app.started());

    client.work_once(request, &CTX).await.unwrap_err();
    assert_eq!(3 + 1, app.started());

    client.collect(vec![request], &CTX).await.unwrap_err();
    assert_eq!(3 + 1 + 3, app.started());
}

// How many times the server got the call
async fn attempts<T: std::fmt::Debug>(
    call: impl AsyncFnOnce(&str) -> Result<T, GrpcReadError>,
) -> usize {
    let (addr, app) = start_server().await;
    call(&addr).await.unwrap_err();
    app.started()
}

// What has become of such a call is not known, and it may have done its work
#[tokio::test]
async fn a_call_with_no_answer_is_repeated_only_if_it_is_idempotent() {
    let too_long = WorkRequest {
        work_millis: 1_500,
        ..Default::default()
    };
    let panics = WorkRequest {
        panics: true,
        ..Default::default()
    };

    for request in [too_long, panics] {
        // `Work` goes by the parameters of the client, the others override one of them
        let (by_default, idempotent) = tokio::join!(
            async {
                use client::by_default as client;

                tokio::join!(
                    attempts(async |addr| client(addr).work(request, &CTX).await),
                    attempts(async |addr| client(addr).work_once(request, &CTX).await),
                    attempts(async |addr| client(addr).work_idempotent(request, &CTX).await),
                )
            },
            async {
                use client::idempotent as client;

                tokio::join!(
                    attempts(async |addr| client(addr).work(request, &CTX).await),
                    attempts(async |addr| client(addr).work_once(request, &CTX).await),
                    attempts(async |addr| client(addr).work_idempotent(request, &CTX).await),
                )
            },
        );

        assert_eq!((1, 1, 3), by_default, "{request:?}");
        assert_eq!((3, 1, 2), idempotent, "{request:?}");
    }
}

// Stands between the client and the server. The first connection breaks when `breaks` is over, the
// next ones do not.
async fn start_proxy(addr: String, breaks: impl Future<Output = ()> + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let result = listener.local_addr().unwrap().to_string();

    tokio::spawn(async move {
        let mut breaks = Some(breaks);

        loop {
            let (mut caller, _) = listener.accept().await.unwrap();
            let mut server = TcpStream::connect(&addr).await.unwrap();
            let breaks = breaks.take();

            tokio::spawn(async move {
                let breaks = async {
                    match breaks {
                        Some(breaks) => breaks.await,
                        None => std::future::pending().await,
                    }
                };

                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut caller, &mut server) => {}
                    _ = breaks => {}
                }
            });
        }
    });

    result
}

#[tokio::test]
async fn a_call_whose_connection_breaks_is_repeated() {
    let work = WorkRequest {
        work_millis: 100,
        ..Default::default()
    };

    // It breaks while the server is working on the first attempt, and the second one is served
    let (addr, app) = start_server().await;
    let first_attempt = app.clone();
    let proxy = start_proxy(addr, async move {
        while first_attempt.started() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    let client = client::by_default(&proxy);
    client.work(work, &CTX).await.unwrap();
    assert_eq!(2, app.started());

    // With no second attempt the caller gets the error
    let (addr, app) = start_server().await;
    let proxy = start_proxy(addr, std::future::ready(())).await;

    let client = client::by_default(&proxy);
    client.work_once(work, &CTX).await.unwrap_err();
    assert_eq!(0, app.started());
}

// The connection is alive, so the server has the call, and has given it up. A panic looks like that
// when nothing catches it - in a service which is not generated.
#[tokio::test]
async fn a_call_the_server_has_reset_is_repeated_only_if_it_is_idempotent() {
    use hyper_util::rt::{TokioExecutor, TokioIo};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_of_server = calls.clone();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let calls = calls_of_server.clone();

            tokio::spawn(
                hyper::server::conn::http2::Builder::new(TokioExecutor::new()).serve_connection(
                    TokioIo::new(stream),
                    hyper::service::service_fn(
                        move |req: hyper::Request<hyper::body::Incoming>| {
                            if req.uri().path().ends_with("/Work") {
                                calls.fetch_add(1, Ordering::SeqCst);
                            }

                            async {
                                Err::<hyper::Response<http_body_util::Empty<bytes::Bytes>>, _>(
                                    std::io::Error::other("no answer"),
                                )
                            }
                        },
                    ),
                ),
            );
        }
    });

    let request = WorkRequest::default();

    let client = client::by_default(&addr);
    client.work(request, &CTX).await.unwrap_err();
    assert_eq!(1, calls.load(Ordering::SeqCst));

    let client = client::idempotent(&addr);
    client.work(request, &CTX).await.unwrap_err();
    assert_eq!(1 + 3, calls.load(Ordering::SeqCst));
}
