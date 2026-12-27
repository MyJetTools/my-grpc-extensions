use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use my_grpc_extensions::GrpcError;

use crate::calls_grpc::{
    calls_service_server::{CallsService, CallsServiceServer},
    WorkRequest,
};

// What the handlers have done
#[derive(Default)]
pub struct App {
    started: AtomicUsize,
    finished: AtomicUsize,
    // How many items had each stream which `Collect` took for a whole one
    collected: Mutex<Vec<usize>>,
}

impl App {
    pub fn started(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    pub fn finished(&self) -> usize {
        self.finished.load(Ordering::SeqCst)
    }

    pub fn collected(&self) -> Vec<usize> {
        self.collected.lock().unwrap().clone()
    }

    async fn work(&self, request: &WorkRequest) -> Result<(), GrpcError> {
        self.started.fetch_add(1, Ordering::SeqCst);

        tokio::time::sleep(Duration::from_millis(request.work_millis as u64)).await;

        if request.panics {
            panic!("the handler is asked to panic");
        }

        self.finished.fetch_add(1, Ordering::SeqCst);

        match request.answer_code {
            0 => Ok(()),
            code => Err(tonic::Status::new(code.into(), "the handler is asked for it").into()),
        }
    }

    async fn collect(&self, requests: Vec<WorkRequest>) -> Result<(), GrpcError> {
        self.collected.lock().unwrap().push(requests.len());
        self.work(requests.last().unwrap()).await
    }
}

// A server for each set of the flags: they give the handlers different signatures

pub struct FullGrpcService {
    pub app: Arc<App>,
}

mod full {
    use std::sync::Arc;

    use my_grpc_extensions::{server::*, GrpcError, StreamedRequestReader, StreamedResponseWriter};
    use my_telemetry::MyTelemetryContext;

    use super::App;

    generate_server!(
        proto_file: "macros-tests/proto/CallsService.proto",
        crate_ns: "crate::calls_grpc",
        grpc_struct_name: "super::FullGrpcService",
        with_telemetry: true,
        with_error: true
    );

    async fn work(
        app: &Arc<App>,
        request: WorkRequest,
        _ctx: &MyTelemetryContext,
    ) -> Result<WorkResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkResponse {})
    }

    async fn work_once(
        app: &Arc<App>,
        request: WorkRequest,
        _ctx: &MyTelemetryContext,
    ) -> Result<WorkOnceResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkOnceResponse {})
    }

    async fn work_idempotent(
        app: &Arc<App>,
        request: WorkRequest,
        _ctx: &MyTelemetryContext,
    ) -> Result<WorkIdempotentResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkIdempotentResponse {})
    }

    async fn work_stream(
        app: &Arc<App>,
        request: WorkRequest,
        _ctx: &MyTelemetryContext,
    ) -> StreamedResponseWriter<WorkStreamResponse> {
        app.work(&request).await.unwrap();
        super::one_item(WorkStreamResponse {}).await
    }

    async fn collect(
        app: &Arc<App>,
        request: StreamedRequestReader<WorkRequest>,
        _ctx: &MyTelemetryContext,
    ) -> Result<CollectResponse, GrpcError> {
        app.collect(request.into_vec().await?).await?;
        Ok(CollectResponse {})
    }
}

pub struct WithErrorGrpcService {
    pub app: Arc<App>,
}

mod with_error {
    use std::sync::Arc;

    use my_grpc_extensions::{server::*, GrpcError, StreamedRequestReader, StreamedResponseWriter};

    use super::App;

    generate_server!(
        proto_file: "macros-tests/proto/CallsService.proto",
        crate_ns: "crate::calls_grpc",
        grpc_struct_name: "super::WithErrorGrpcService",
        with_error: true
    );

    async fn work(app: &Arc<App>, request: WorkRequest) -> Result<WorkResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkResponse {})
    }

    async fn work_once(
        app: &Arc<App>,
        request: WorkRequest,
    ) -> Result<WorkOnceResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkOnceResponse {})
    }

    async fn work_idempotent(
        app: &Arc<App>,
        request: WorkRequest,
    ) -> Result<WorkIdempotentResponse, GrpcError> {
        app.work(&request).await?;
        Ok(WorkIdempotentResponse {})
    }

    async fn work_stream(
        app: &Arc<App>,
        request: WorkRequest,
    ) -> StreamedResponseWriter<WorkStreamResponse> {
        app.work(&request).await.unwrap();
        super::one_item(WorkStreamResponse {}).await
    }

    async fn collect(
        app: &Arc<App>,
        request: StreamedRequestReader<WorkRequest>,
    ) -> Result<CollectResponse, GrpcError> {
        app.collect(request.into_vec().await?).await?;
        Ok(CollectResponse {})
    }
}

pub struct PlainGrpcService {
    pub app: Arc<App>,
}

mod plain {
    use std::sync::Arc;

    use my_grpc_extensions::{server::*, StreamedRequestReader, StreamedResponseWriter};

    use super::App;

    generate_server!(
        proto_file: "macros-tests/proto/CallsService.proto",
        crate_ns: "crate::calls_grpc",
        grpc_struct_name: "super::PlainGrpcService"
    );

    async fn work(app: &Arc<App>, request: WorkRequest) -> WorkResponse {
        app.work(&request).await.unwrap();
        WorkResponse {}
    }

    async fn work_once(app: &Arc<App>, request: WorkRequest) -> WorkOnceResponse {
        app.work(&request).await.unwrap();
        WorkOnceResponse {}
    }

    async fn work_idempotent(app: &Arc<App>, request: WorkRequest) -> WorkIdempotentResponse {
        app.work(&request).await.unwrap();
        WorkIdempotentResponse {}
    }

    async fn work_stream(
        app: &Arc<App>,
        request: WorkRequest,
    ) -> StreamedResponseWriter<WorkStreamResponse> {
        app.work(&request).await.unwrap();
        super::one_item(WorkStreamResponse {}).await
    }

    async fn collect(
        app: &Arc<App>,
        request: StreamedRequestReader<WorkRequest>,
    ) -> CollectResponse {
        app.collect(request.into_vec().await.unwrap())
            .await
            .unwrap();
        CollectResponse {}
    }
}

async fn one_item<TItem: Send + Sync + 'static>(
    item: TItem,
) -> my_grpc_extensions::StreamedResponseWriter<TItem> {
    let result = my_grpc_extensions::StreamedResponseWriter::new(1);
    result.get_stream_producer().send(item).await.unwrap();
    result
}

// On a port of its own. Returns the address
pub async fn start(service: impl CallsService) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();

    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(CallsServiceServer::new(service))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
    );

    addr
}
