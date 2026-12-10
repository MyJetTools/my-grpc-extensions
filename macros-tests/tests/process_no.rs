//! The numbers of the events of a process go through a gRPC call both ways: the caller sends its
//! last numbers in `process-no` beside `process-id`, the server goes on from them before its
//! request event takes a number and answers - with the response, the error status or the headers of
//! a stream - its own last numbers, which the caller goes on from.
//!
//! The counters of my-telemetry are kept by the whole process, so a server and a client of one
//! test process share them: that a side goes on from what the other sends could not be told. So:
//! - the servers the macros generate are called by the plain tonic client, which sends the
//!   numbers of a caller the counters have never seen, and the numbers they answer are checked;
//! - the client the macro generates calls a bare h2 server - as the tests of the channel do - which
//!   answers numbers the counters have never seen, and what the client takes next is checked.
//!
//! Each test has processes of its own.

use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use my_telemetry::{MyTelemetryContext, PROCESS_NO_HEADER};

mod generated_grpc {
    tonic::include_proto!("generated_service");
}

mod plain_grpc {
    tonic::include_proto!("plain_service");
}

mod handwritten_grpc {
    tonic::include_proto!("handwritten_service");
}

mod client_grpc {
    tonic::include_proto!("client_service");
}

// The struct generate_server! implements the service traits for - `super::SdkGrpcService`
pub struct SdkGrpcService {
    pub app: (),
}

// Takes `events` numbers of the process of the context: the number the last one took
fn take_numbers(ctx: &MyTelemetryContext, events: i32) -> u64 {
    let MyTelemetryContext::Single(process_id) = ctx else {
        panic!("A context of one process is expected, not {:?}", ctx);
    };

    let mut last_no = 0;
    for _ in 0..events {
        last_no = ctx.take_event_numbers().get(*process_id);
    }

    last_no
}

mod generated_server {
    use my_grpc_extensions::server::*;
    use my_grpc_extensions::{GrpcError, StreamedRequestReader, StreamedResponseWriter};
    use my_telemetry::MyTelemetryContext;

    generate_server!(
        proto_file: "macros-tests/proto/GeneratedService.proto",
        crate_ns: "crate::generated_grpc",
        with_telemetry: true,
        with_error: true
    );

    async fn answer(
        _app: &(),
        request: NumbersRequest,
        ctx: &MyTelemetryContext,
    ) -> Result<NumbersResponse, GrpcError> {
        let last_no = super::take_numbers(ctx, request.events);
        Ok(NumbersResponse { last_no })
    }

    async fn fail(
        _app: &(),
        request: NumbersRequest,
        ctx: &MyTelemetryContext,
    ) -> Result<NumbersResponse, GrpcError> {
        super::take_numbers(ctx, request.events);
        Err(GrpcError::not_found("no numbers"))
    }

    async fn return_early(
        _app: &(),
        request: NumbersRequest,
        ctx: &MyTelemetryContext,
    ) -> Result<NumbersResponse, GrpcError> {
        let last_no = super::take_numbers(ctx, request.events);
        Ok(NumbersResponse { last_no })
    }

    async fn answer_stream(
        _app: &(),
        request: NumbersRequest,
        ctx: &MyTelemetryContext,
    ) -> StreamedResponseWriter<NumbersResponse> {
        let last_no = super::take_numbers(ctx, request.events);

        let result = StreamedResponseWriter::new(16);
        result
            .get_stream_producer()
            .send(NumbersResponse { last_no })
            .await
            .unwrap();
        result
    }

    async fn collect(
        _app: &(),
        request: StreamedRequestReader<NumbersRequest>,
        ctx: &MyTelemetryContext,
    ) -> Result<NumbersResponse, GrpcError> {
        let mut last_no = 0;
        for request in request.into_vec::<NumbersRequest>().await.unwrap() {
            last_no = super::take_numbers(ctx, request.events);
        }

        Ok(NumbersResponse { last_no })
    }
}

mod plain_server {
    use my_grpc_extensions::server::*;
    use my_telemetry::MyTelemetryContext;

    generate_server!(
        proto_file: "macros-tests/proto/PlainService.proto",
        crate_ns: "crate::plain_grpc",
        with_telemetry: true
    );

    async fn answer(
        _app: &(),
        request: NumbersRequest,
        ctx: &MyTelemetryContext,
    ) -> NumbersResponse {
        NumbersResponse {
            last_no: super::take_numbers(ctx, request.events),
        }
    }
}

pub struct HandwrittenGrpcService;

mod handwritten_server {
    use std::pin::Pin;

    use crate::handwritten_grpc::{handwritten_service_server::HandwrittenService, *};
    use my_grpc_extensions::server::with_telemetry;
    use my_grpc_extensions::{GrpcError, StreamedResponseWriter};

    fn not_found() -> Result<u64, GrpcError> {
        Err(GrpcError::not_found("no numbers"))
    }

    #[tonic::async_trait]
    impl HandwrittenService for super::HandwrittenGrpcService {
        #[with_telemetry]
        async fn answer(
            &self,
            request: tonic::Request<NumbersRequest>,
        ) -> Result<tonic::Response<NumbersResponse>, tonic::Status> {
            let request = request.into_inner();
            let last_no = super::take_numbers(my_telemetry, request.events);
            Ok(tonic::Response::new(NumbersResponse { last_no }))
        }

        // The error leaves the body by `?`
        #[with_telemetry]
        async fn fail(
            &self,
            request: tonic::Request<NumbersRequest>,
        ) -> Result<tonic::Response<NumbersResponse>, tonic::Status> {
            let request = request.into_inner();
            super::take_numbers(my_telemetry, request.events);
            let last_no = not_found()?;
            Ok(tonic::Response::new(NumbersResponse { last_no }))
        }

        // The response leaves the body by `return`
        #[with_telemetry]
        async fn return_early(
            &self,
            request: tonic::Request<NumbersRequest>,
        ) -> Result<tonic::Response<NumbersResponse>, tonic::Status> {
            let request = request.into_inner();
            let last_no = super::take_numbers(my_telemetry, request.events);

            if last_no > 0 {
                return Ok(tonic::Response::new(NumbersResponse { last_no }));
            }

            Err(tonic::Status::invalid_argument("no events"))
        }

        type AnswerStreamStream = Pin<
            Box<
                dyn futures_core::Stream<Item = Result<NumbersResponse, tonic::Status>>
                    + Send
                    + Sync
                    + 'static,
            >,
        >;

        #[with_telemetry]
        async fn answer_stream(
            &self,
            request: tonic::Request<NumbersRequest>,
        ) -> Result<tonic::Response<Self::AnswerStreamStream>, tonic::Status> {
            let request = request.into_inner();
            let last_no = super::take_numbers(my_telemetry, request.events);

            let result = StreamedResponseWriter::new(16);
            result
                .get_stream_producer()
                .send(NumbersResponse { last_no })
                .await
                .unwrap();

            my_telemetry_ctx.track_stream(result.get_result())
        }

        async fn ping(&self, _: tonic::Request<()>) -> Result<tonic::Response<()>, tonic::Status> {
            Ok(tonic::Response::new(()))
        }
    }
}

// The servers the macros generate, on a port of their own
async fn start_servers() -> String {
    use generated_grpc::generated_service_server::GeneratedServiceServer;
    use handwritten_grpc::handwritten_service_server::HandwrittenServiceServer;
    use plain_grpc::plain_service_server::PlainServiceServer;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());

    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(GeneratedServiceServer::new(SdkGrpcService { app: () }))
            .add_service(PlainServiceServer::new(SdkGrpcService { app: () }))
            .add_service(HandwrittenServiceServer::new(HandwrittenGrpcService))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
    );

    url
}

// A request of a caller whose process has numbered `last_no` events
fn request<T>(message: T, process_id: i64, last_no: u64) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    let metadata = request.metadata_mut();
    metadata.insert("process-id", process_id.to_string().parse().unwrap());
    metadata.insert(
        PROCESS_NO_HEADER,
        format!("{}:{}", process_id, last_no).parse().unwrap(),
    );
    request
}

fn answered(metadata: &tonic::metadata::MetadataMap) -> Option<String> {
    metadata
        .get(PROCESS_NO_HEADER)
        .map(|value| value.to_str().unwrap().to_string())
}

// The caller has numbered 40 events; the request event takes 41, the handler 42 and 43
#[tokio::test]
async fn the_servers_go_on_from_the_numbers_of_the_caller_and_answer_theirs() {
    use generated_grpc::{generated_service_client::GeneratedServiceClient, NumbersRequest};
    use handwritten_grpc::handwritten_service_client::HandwrittenServiceClient;
    use plain_grpc::plain_service_client::PlainServiceClient;

    const GENERATED: i64 = 1_700_000_001_000_001;
    const PLAIN: i64 = 1_700_000_001_000_002;
    const HANDWRITTEN: i64 = 1_700_000_001_000_003;
    const HANDWRITTEN_RETURN: i64 = 1_700_000_001_000_004;

    let url = start_servers().await;

    let mut client = GeneratedServiceClient::connect(url.clone()).await.unwrap();
    let response = client
        .answer(request(NumbersRequest { events: 2 }, GENERATED, 40))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:43", GENERATED)),
        answered(response.metadata())
    );
    assert_eq!(43, response.into_inner().last_no);

    let mut client = PlainServiceClient::connect(url.clone()).await.unwrap();
    let response = client
        .answer(request(plain_grpc::NumbersRequest { events: 2 }, PLAIN, 40))
        .await
        .unwrap();
    assert_eq!(Some(format!("{}:43", PLAIN)), answered(response.metadata()));
    assert_eq!(43, response.into_inner().last_no);

    let mut client = HandwrittenServiceClient::connect(url.clone())
        .await
        .unwrap();
    let response = client
        .answer(request(
            handwritten_grpc::NumbersRequest { events: 2 },
            HANDWRITTEN,
            40,
        ))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:43", HANDWRITTEN)),
        answered(response.metadata())
    );
    assert_eq!(43, response.into_inner().last_no);

    let response = client
        .return_early(request(
            handwritten_grpc::NumbersRequest { events: 2 },
            HANDWRITTEN_RETURN,
            40,
        ))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:43", HANDWRITTEN_RETURN)),
        answered(response.metadata())
    );
    assert_eq!(43, response.into_inner().last_no);
}

// The caller has numbered 10 events; the request event takes 11, the handler 12
#[tokio::test]
async fn an_error_status_answers_the_numbers_too() {
    use generated_grpc::{generated_service_client::GeneratedServiceClient, NumbersRequest};
    use handwritten_grpc::handwritten_service_client::HandwrittenServiceClient;

    const GENERATED: i64 = 1_700_000_002_000_001;
    const HANDWRITTEN: i64 = 1_700_000_002_000_002;

    let url = start_servers().await;

    let mut client = GeneratedServiceClient::connect(url.clone()).await.unwrap();
    let status = client
        .fail(request(NumbersRequest { events: 1 }, GENERATED, 10))
        .await
        .unwrap_err();
    assert_eq!(tonic::Code::NotFound, status.code());
    assert_eq!("no numbers", status.message());
    assert_eq!(
        Some(format!("{}:12", GENERATED)),
        answered(status.metadata())
    );

    let mut client = HandwrittenServiceClient::connect(url).await.unwrap();
    let status = client
        .fail(request(
            handwritten_grpc::NumbersRequest { events: 1 },
            HANDWRITTEN,
            10,
        ))
        .await
        .unwrap_err();
    assert_eq!(tonic::Code::NotFound, status.code());
    assert_eq!("no numbers", status.message());
    assert_eq!(
        Some(format!("{}:12", HANDWRITTEN)),
        answered(status.metadata())
    );
}

// The caller has numbered 5 events; the request event takes 6, the handler 7 - the headers go
// before the stream. A stream of requests answers as a unary call does.
#[tokio::test]
async fn streams_answer_the_numbers() {
    use generated_grpc::{generated_service_client::GeneratedServiceClient, NumbersRequest};
    use handwritten_grpc::handwritten_service_client::HandwrittenServiceClient;

    const GENERATED: i64 = 1_700_000_003_000_001;
    const HANDWRITTEN: i64 = 1_700_000_003_000_002;

    let url = start_servers().await;

    let mut client = GeneratedServiceClient::connect(url.clone()).await.unwrap();
    let response = client
        .answer_stream(request(NumbersRequest { events: 1 }, GENERATED, 5))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:7", GENERATED)),
        answered(response.metadata())
    );
    let mut stream = response.into_inner();
    assert_eq!(7, stream.message().await.unwrap().unwrap().last_no);
    assert!(stream.message().await.unwrap().is_none());

    // A stream of requests: the request event takes 6, the requests 7 and 8
    const COLLECTED: i64 = 1_700_000_003_000_003;
    let requests = tokio_stream::iter(vec![
        NumbersRequest { events: 1 },
        NumbersRequest { events: 1 },
    ]);
    let response = client
        .collect(request(requests, COLLECTED, 5))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:8", COLLECTED)),
        answered(response.metadata())
    );
    assert_eq!(8, response.into_inner().last_no);

    let mut client = HandwrittenServiceClient::connect(url).await.unwrap();
    let response = client
        .answer_stream(request(
            handwritten_grpc::NumbersRequest { events: 1 },
            HANDWRITTEN,
            5,
        ))
        .await
        .unwrap();
    assert_eq!(
        Some(format!("{}:7", HANDWRITTEN)),
        answered(response.metadata())
    );
    let mut stream = response.into_inner();
    assert_eq!(7, stream.message().await.unwrap().unwrap().last_no);
    assert!(stream.message().await.unwrap().is_none());
}

mod generated_client {
    use my_grpc_extensions::client::generate_grpc_client;

    #[generate_grpc_client(
        proto_file: "macros-tests/proto/ClientService.proto",
        crate_ns: "crate::client_grpc",
        retries: 0,
        request_timeout_sec: 5,
        ping_timeout_sec: 5,
        ping_interval_sec: 5,
    )]
    pub struct ClientServiceGrpcClient;

    pub struct Settings(pub String);

    #[async_trait::async_trait]
    impl my_grpc_extensions::GrpcClientSettings for Settings {
        async fn get_grpc_url(&self, _name: &'static str) -> my_grpc_extensions::GrpcUrl {
            self.0.clone().into()
        }
    }
}

// What a request came with: path, `process-id`, `process-no`
type Received = Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>;

// A bare h2 server, which answers every call with `<its process-id>:<number>`: 100 for `Answer`,
// 200 for the error status of `Fail`, 300 for the headers of `AnswerStream`. Messages are empty -
// every field at its default.
async fn start_bare_server() -> (String, Received) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    let received: Received = Arc::new(Mutex::new(Vec::new()));
    let received_by_server = received.clone();

    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_bare(stream, received_by_server.clone()));
        }
    });

    (format!("http://{}", addr), received)
}

async fn serve_bare(stream: tokio::net::TcpStream, received: Received) {
    use bytes::Bytes;
    use http_body_util::{combinators::BoxBody, BodyExt, StreamBody};
    use hyper::body::Frame;
    use hyper::service::service_fn;
    use hyper_util::rt::{TokioExecutor, TokioIo};

    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
        .serve_connection(
            TokioIo::new(stream),
            service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                let header = |name: &str| {
                    req.headers()
                        .get(name)
                        .map(|value| value.to_str().unwrap().to_string())
                };

                let path = req.uri().path().to_string();
                let process_id = header("process-id");
                received.lock().unwrap().push((
                    path.clone(),
                    process_id.clone(),
                    header(PROCESS_NO_HEADER),
                ));

                let process_no = |no: u64| {
                    let process_id = process_id.clone().unwrap_or_default();
                    format!("{}:{}", process_id, no)
                };

                let response =
                    hyper::Response::builder().header("content-type", "application/grpc");

                let ok_trailers = || {
                    let mut trailers = hyper::HeaderMap::new();
                    trailers.insert("grpc-status", "0".parse().unwrap());
                    trailers
                };

                // An empty message: not compressed, 0 bytes long
                let empty_message = || Bytes::from_static(&[0, 0, 0, 0, 0]);

                let response: hyper::Response<BoxBody<Bytes, Infallible>> =
                    if path.ends_with("/Fail") {
                        // Trailers-only: the status is in the headers
                        response
                            .header("grpc-status", "5")
                            .header("grpc-message", "nothing")
                            .header(PROCESS_NO_HEADER, process_no(200))
                            .body(http_body_util::Empty::new().boxed())
                            .unwrap()
                    } else {
                        let no = if path.ends_with("/AnswerStream") {
                            300
                        } else {
                            100
                        };

                        let frames: Vec<Result<Frame<Bytes>, Infallible>> = vec![
                            Ok(Frame::data(empty_message())),
                            Ok(Frame::trailers(ok_trailers())),
                        ];

                        response
                            .header(PROCESS_NO_HEADER, process_no(no))
                            .body(StreamBody::new(futures_util::stream::iter(frames)).boxed())
                            .unwrap()
                    };

                async { Ok::<_, Infallible>(response) }
            }),
        )
        .await;
}

#[tokio::test]
async fn the_generated_client_sends_its_numbers_and_goes_on_from_the_answers() {
    use client_grpc::{AnswerRequest, FailRequest, StreamRequest};
    use generated_client::{ClientServiceGrpcClient, Settings};

    const PROCESS: i64 = 1_700_000_004_000_001;

    let (url, received) = start_bare_server().await;
    let client = ClientServiceGrpcClient::new(Arc::new(Settings(url)));

    let ctx = MyTelemetryContext::Single(PROCESS);
    let take = || ctx.take_event_numbers().get(PROCESS);

    // The caller numbers two events of its own before the call
    take();
    take();

    client.answer(AnswerRequest {}, &ctx).await.unwrap();
    assert_eq!(101, take());

    let err = client.fail(FailRequest {}, &ctx).await.unwrap_err();
    match err {
        my_grpc_extensions::GrpcReadError::TonicStatus(status) => {
            assert_eq!(tonic::Code::NotFound, status.code());
        }
        other => panic!("A status is expected, not {:?}", other),
    }
    assert_eq!(201, take());

    let mut stream = client.answer_stream(StreamRequest {}, &ctx).await.unwrap();
    assert_eq!(301, take());
    assert!(stream.get_next_item().await.unwrap().is_ok());

    let calls: Vec<_> = received
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, _, _)| !path.ends_with("/Ping"))
        .cloned()
        .collect();

    let sent = |rpc: &str, last_no: u64| {
        (
            format!("/client_service.ClientService/{}", rpc),
            Some(PROCESS.to_string()),
            Some(format!("{}:{}", PROCESS, last_no)),
        )
    };

    // Each call sends the last numbers as of the call: the ones it went on from, and the one the
    // caller took after
    assert_eq!(
        vec![
            sent("Answer", 2),
            sent("Fail", 101),
            sent("AnswerStream", 201)
        ],
        calls
    );
}
