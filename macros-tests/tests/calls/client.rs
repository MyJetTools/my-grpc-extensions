use std::sync::Arc;

use tonic::transport::Channel;

use crate::calls_grpc::calls_service_client::CallsServiceClient;

// Two clients of one service: each generates types of the same names, so each has a module

pub mod by_default {
    use my_grpc_extensions::client::generate_grpc_client;

    #[generate_grpc_client(
        proto_file: "macros-tests/proto/CallsService.proto",
        crate_ns: "crate::calls_grpc",
        retries: 3,
        request_timeout_sec: 1,
        ping_timeout_sec: 5,
        ping_interval_sec: 60,
        overrides: [
            { fn_name: "WorkOnce", retries: 1 },
            { fn_name: "WorkIdempotent", idempotent: true },
        ]
    )]
    pub struct CallsGrpcClient;
}

pub mod idempotent {
    use my_grpc_extensions::client::generate_grpc_client;

    #[generate_grpc_client(
        proto_file: "macros-tests/proto/CallsService.proto",
        crate_ns: "crate::calls_grpc",
        retries: 3,
        idempotent: true,
        request_timeout_sec: 1,
        ping_timeout_sec: 5,
        ping_interval_sec: 60,
        overrides: [
            { fn_name: "WorkOnce", idempotent: false },
            { fn_name: "WorkIdempotent", retries: 2 },
        ]
    )]
    pub struct CallsGrpcClient;
}

struct Settings(String);

#[async_trait::async_trait]
impl my_grpc_extensions::GrpcClientSettings for Settings {
    async fn get_grpc_url(&self, _name: &'static str) -> my_grpc_extensions::GrpcUrl {
        self.0.clone().into()
    }
}

fn settings(addr: &str) -> Arc<Settings> {
    Arc::new(Settings(format!("http://{addr}")))
}

pub fn by_default(addr: &str) -> by_default::CallsGrpcClient {
    by_default::CallsGrpcClient::new(settings(addr))
}

pub fn idempotent(addr: &str) -> idempotent::CallsGrpcClient {
    idempotent::CallsGrpcClient::new(settings(addr))
}

// The client of tonic: it makes a call once, and a call which is dropped here is dropped on the
// server
pub fn of_tonic(addr: &str) -> CallsServiceClient<Channel> {
    let endpoint = Channel::from_shared(format!("http://{addr}")).unwrap();
    CallsServiceClient::new(endpoint.connect_lazy())
}
