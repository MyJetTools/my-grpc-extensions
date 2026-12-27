# my-grpc-extensions

Utilities and proc-macros that simplify building gRPC clients and servers on top of `tonic`. It provides connection pooling, retry-aware request builders, streaming helpers, optional telemetry propagation, and SSH tunneling.

## Crates in this workspace
- `my-grpc-extensions` – core helpers (channels, request builders with retries/background ping, streaming utilities, telemetry hooks, SSH support).
- `my-grpc-client-macros` – `#[generate_grpc_client]` macro that builds strongly typed clients from your `.proto` with configurable retries/timeouts and optional per-method overrides.
- `my-grpc-server-macros` – server-side macros that inject telemetry context and helpers to send collections/streams.
- `macros-tests` – not published: tests of the code the server and client macros generate, built against protos of their own (`protoc` needed, as for any tonic build).

## Install
Add from Git with the features you need:

```toml
[dependencies]
my-grpc-extensions = { tag = "x.x.x", git = "https://github.com/MyJetTools/my-grpc-extensions.git", features = [
    "grpc-client",     # enable client macro re-exports
    "grpc-server",     # enable server macro re-exports
    "with-telemetry",  # pass telemetry context through metadata/remote addr
] }
```

Feature flags:
- `grpc-client` – re-export `my-grpc-client-macros` as `my_grpc_extensions::client`.
- `grpc-server` – re-export `my-grpc-server-macros` as `my_grpc_extensions::server`.
- `with-telemetry` – enables telemetry extraction/injection (requires `my-telemetry`).
- `with-ssh` – connect through SSH port-forwarding using `my-ssh`.
- `with-ring-tls` – link `my-tls`, rustls on the **ring** crypto provider. TLS itself is not implemented yet: a client refuses an `https://` endpoint, with this feature and without it.
- `with-rust-tls` – the same, on the pure-Rust `rustls-graviola` provider (no C toolchain; x86_64/aarch64 only).
- `adjust-server-stream` – customize gRPC server stream channel size/send timeout.

## Server quickstart

`generate_server!` (feature `grpc-server`) implements the tonic service trait for a struct of yours and
forwards every RPC to a plain async fn you write. The code it expands to names `tonic` and - for an
RPC which returns a stream - `futures_core` by crate path, so both have to be dependencies of your
crate next to `my-grpc-extensions`:

```toml
tonic = "*"
futures-core = "*"
```

The service in the `.proto` has to declare a `Ping` RPC, named exactly so:

```proto
import "google/protobuf/empty.proto";

service MyService {
    rpc ClosePosition(ClosePositionGrpcRequest) returns (ClosePositionGrpcResponse);
    rpc GetInstruments(google.protobuf.Empty) returns (stream InstrumentGrpcModel);
    rpc PostBidAsk(stream BidAskGrpcModel) returns (google.protobuf.Empty);
    rpc Ping(google.protobuf.Empty) returns (google.protobuf.Empty);
}
```

`generate_server!` implements `Ping` itself - it answers with an empty message and asks for no
handler. Without the RPC in the proto the macro does not compile: `E0407`, method `ping` is not a
member of the service trait.

### 1. Module setup

`src/grpc_server/mod.rs`:
```rust
use std::sync::Arc;
use crate::app::AppContext;

mod my_service_grpc_server;

// The struct the service trait is implemented for. `generate_server!` looks for it at
// `super::SdkGrpcService` unless `grpc_struct_name` says otherwise, and hands its `app` field
// to every handler.
pub struct SdkGrpcService {
    pub app: Arc<AppContext>,
}

impl SdkGrpcService {
    pub fn new(app: Arc<AppContext>) -> Self {
        Self { app }
    }
}
```

### 2. Server implementation file

`src/grpc_server/my_service_grpc_server.rs`:
```rust
use std::sync::Arc;
use crate::app::AppContext;

// generate_server! and generate_server_stream!, which it expands to for a streamed response
use my_grpc_extensions::server::*;
use my_grpc_extensions::{StreamedRequestReader, StreamedResponseWriter};

// Macro reads the proto file and generates the server boilerplate.
// You implement one plain async fn per RPC method.
generate_server!(proto_file: "./proto/MyService.proto", crate_ns: "crate::my_service_grpc");

// Proto method name (PascalCase) → Rust function name (snake_case)
// rpc ClosePosition(...) → async fn close_position(...)
// rpc GetInstruments(...) → async fn get_instruments(...)
// rpc PostBidAsk(...) → async fn post_bid_ask(...)

// Non-streaming: return the response type directly
async fn close_position(
    app: &Arc<AppContext>,
    request: ClosePositionGrpcRequest,  // request fields unwrapped — no tonic::Request<T>
) -> ClosePositionGrpcResponse {
    // await directly, no tokio::spawn: it is finished even if the caller leaves
    crate::flows::close_position(app, request).await
}

// Streaming output (server → client): return StreamedResponseWriter<T>
async fn get_instruments(
    app: &Arc<AppContext>,
    _request: (),  // google.protobuf.Empty → ()
) -> StreamedResponseWriter<InstrumentGrpcModel> {
    let result = StreamedResponseWriter::new(1024);
    let producer = result.get_stream_producer();
    tokio::spawn(crate::flows::get_instruments(app.clone(), producer));
    result
}

// Streaming input (client → server): receive StreamedRequestReader<T>
async fn post_bid_ask(
    app: &Arc<AppContext>,
    request: StreamedRequestReader<BidAskGrpcModel>,
) {
    let items = request.into_vec().await.unwrap();
    crate::flows::handle_bid_ask(app, items).await;
}
```

### 3. Include proto module and register in `main.rs`

```rust
mod my_service_grpc {
    tonic::include_proto!("my_service");  // package name from proto file
}

use grpc_server::SdkGrpcService;
use my_service_grpc::my_service_server::*;

// In main(): SdkGrpcService now implements the tonic service trait,
// so it goes into a tonic server like any other tonic service
tonic::transport::Server::builder()
    .add_service(MyServiceServer::new(SdkGrpcService::new(app.clone())))
    .serve(addr) // addr: std::net::SocketAddr
    .await
    .unwrap();
```

### Key rules
- Function names are **snake_case** of the proto RPC name
- First param is always `app: &Arc<AppContext>`
- Request type is the proto message directly (no `tonic::Request<T>` wrapper)
- `google.protobuf.Empty` input → `_request: ()`
- Return type is the proto message directly (no `tonic::Response<T>` wrapper)

### `generate_server!` parameters

| Parameter | Required | Default | Meaning |
|---|---|---|---|
| `proto_file` | yes | – | Path to the `.proto` file, relative to the crate root |
| `crate_ns` | yes | – | Module where the tonic-generated code lives |
| `grpc_struct_name` | no | `super::SdkGrpcService` | Struct the service trait is implemented for |
| `with_telemetry` | no | `false` | Extract the telemetry context from the request metadata and pass it to every handler as the last argument (`ctx: &MyTelemetryContext`). Needs the `with-telemetry` feature |
| `with_error` | no | `false` | Unary handlers return `Result<TResponse, GrpcError>` instead of a bare `TResponse` |

A parameter the macro does not know is a compile error pointing at it, so a misspelled
`with_errors: true` is not silently taken as "not set".

### Returning an error from a handler: `with_error: true`

By default a unary handler can only return the response message, so the only way out of a failure is
a panic. With `with_error: true` every **unary** handler returns `Result<TResponse, GrpcError>`, and
the generated code turns the error into a `tonic::Status` the caller receives as a gRPC code:

```rust
use my_grpc_extensions::GrpcError; // the server prelude does not bring the bare name into scope

generate_server!(
    proto_file: "./proto/MyService.proto",
    crate_ns: "crate::my_service_grpc",
    with_telemetry: true,
    with_error: true
);

async fn get_user(
    app: &Arc<AppContext>,
    request: GetUserRequest,
    ctx: &MyTelemetryContext, // last argument, present because of with_telemetry
) -> Result<GetUserResponse, GrpcError> {
    // GrpcReadError of a client call converts automatically, so a proxy handler is a one-liner
    let user = app.mt4_bridge.get_user(request.into(), ctx).await?;
    Ok(user.into())
}
```

`GrpcError` wraps `tonic::Status`, so nothing is lost on the way up:

- `GrpcError::unavailable(msg)`, `not_found(msg)`, `internal(msg)`, `invalid_argument(msg)` –
  build an error by code; `GrpcError::new(status)` wraps a status you already have.
- `From<tonic::Status>` and `From<GrpcError> for tonic::Status` – conversion both ways.
- `From<GrpcReadError>` – what a generated **client** call returns:
  `TonicStatus(s)` is passed through **as is** (the upstream code and message survive),
  `Timeout` → `deadline_exceeded`, `TransportError` → `unavailable`, `Other(s)` → `internal`.
  The cause of a `TransportError` names the address and the OS error, so it is written to the log
  and the caller gets the bare `Upstream service is unavailable`.

Notes:

- The flag lives on the macro call, not on a method, so the signatures of **all** unary handlers of
  the service change at once.
- A handler with no response (`returns (google.protobuf.Empty)`) changes too - it returns
  `Result<(), GrpcError>`. That includes a streaming-*input* method with an `Empty` response, such as
  `post_bid_ask` above.
- **Streamed output responses are not affected** by the flag - a handler returning
  `StreamedResponseWriter<T>` keeps returning it directly, because it carries its own `tonic::Status`
  channel already.
- Without the flag a unary handler keeps returning the bare response, so existing services keep
  compiling untouched.
- `with_error` composes with `with_telemetry`: the telemetry context stays the last argument of the
  handler, before the return type changes, and a returned error is written to telemetry as a fail.

### When the caller leaves, and when a handler panics

A caller leaves before the answer when its timeout is over, when it restarts, or when the connection
breaks. The server drops such a call. What becomes of its handler depends on the RPC:

| RPC | Handler |
|---|---|
| Message in, message out | Is finished: of two writes it makes both, not only the first |
| Stream in, message out | Is finished, if it has read the stream to its end. If not, it is dropped: the rest of the request is not coming |
| Stream out | Is dropped: there is nobody to read the response. A producer it has spawned goes on until its next `send`, which returns `StreamedSendError::Closed` |

So the caller's timeout does not stop a handler. Give whatever it awaits - a call, a query, a lock -
a timeout of its own, or the handlers of callers which have long left pile up. A generated client has
one: `request_timeout_sec`.

A handler which panics answers `Internal`, `handler panicked`. What the panic says stays in the log
of the server.

A handwritten handler is dropped with its call. To have it finished, and its panic answered, wrap what
it does: `my_grpc_extensions::grpc_server_handler::run_to_completion(async move { .. }).await`. A panic
comes out of it as an error, so under [`#[with_telemetry]`](#telemetry-in-a-handwritten-handler-with_telemetry)
mark it with `set_error`, as any other.

### What is written to telemetry: `with_telemetry: true`

The context is read from the `process-id` metadata of the request - one id, or several separated by
commas. A segment which is not a number is skipped, and a header with no id in it gives an empty
context, which writes nothing. Every other request writes an event named `GRPC: {RpcName}` for each
id of the context - `process-id: 7,8` writes two, one per id - tagged with the ip of the caller when
it is known:

| How the request ended | Event |
|---|---|
| Handler returned a response | success, `done` |
| Handler returned an error (`with_error: true`) | fail, `{Code}: {message}` - e.g. `NotFound: user not found` |
| Handler panicked | fail, `Panic` |
| Handler was dropped, as the caller had left (see above) | fail, `Cancelled` |
| Streamed response ended | success, `done` |
| Streamed response yielded an error - `send_error`, or an aborted producer | fail, `{Code}: {message}` |

The event says how the handler ended, not what the caller saw: a handler which was finished after its
caller had left is a success, `done`, with all the time it took.

The event of a streamed response is written when the stream ends, not when the handler returns, so
its duration covers the whole response. A client which stops reading half-way ends the stream as
well, and that is written as a success.

### Event numbers across services: `process-no`

The clocks of services differ, so a trace is ordered by a number each event of a process takes
(my-telemetry, `PROCESS_NO_HEADER`). The numbers go through a call both ways in the `process-no`
metadata, `<process id>:<last number>` pairs joined by `,`, sent beside `process-id`:

- The server goes on from the numbers the request comes with **before** the request event takes its
  number, and the request event takes it as the request comes - so it numbers before the events of
  its handler, though it is written after them.
- The server answers with the last numbers of the processes of the request as the handler returns:
  in the metadata of the response, or of the error status - a failed call returns them too. A
  streamed response answers them in its headers, which go before the stream: what the events of the
  stream take later cannot go back to the caller.
- Nothing is answered for a request without a `process-id`, and a pair of `process-no` which does
  not read is skipped.

The helper the generated code uses is public, for a handler which is neither generated nor
`#[with_telemetry]`: `my_grpc_extensions::answer_process_no(ctx, result)` puts the numbers into a
`Result<tonic::Response<T>, tonic::Status>`.

### Telemetry in a handwritten handler: `#[with_telemetry]`

A handler you write yourself - a method of the tonic service trait rather than one `generate_server!`
generates - gets the same context with the `#[with_telemetry]` attribute
(`my_grpc_extensions::server::with_telemetry`; features `grpc-server` and `with-telemetry`). It puts
two lines in front of `let request = request.into_inner();` in the body (`let _request = …` and
`let mut request = …` work too):

```rust
let my_telemetry_ctx = my_grpc_extensions::get_telemetry(
    &request.metadata(),
    request.remote_addr(),
    "get_user", // the name of the handler function
);
let my_telemetry = my_telemetry_ctx.get_ctx();
```

From there on `my_telemetry: &MyTelemetryContext` is the context to pass to the calls the handler
makes, and `my_telemetry_ctx` writes the event `GRPC: {handler_fn_name}` when it is dropped. A body
without such a line does not compile: the attribute stops with
`Could not find 'let request = request.into_inner()' in fn body`.

The attribute also wraps the body - `let result: TReturn = async { body }.await;` - so that whatever
it returns answers the caller with the event numbers (`process-no`, see above), the error status
too. A `return` or a `?` in the body leaves the wrapped body, not the handler, so they are answered
as well. It wraps the method of a `#[tonic::async_trait]` impl and a plain
`async fn name(..) -> TReturn`; any other function only gets the context, and does not answer the
numbers.

Unlike `generate_server!`, the attribute does not know what an error or a stream of the handler
means, so two things are left to the handler:

- **An error is written as a success** (`done`) unless the handler marks it:
  `my_telemetry_ctx.set_error(&status)` before it returns `Err(status)`.
- **The event of a streamed response is written when the handler returns**, not when the stream
  ends, unless the response is handed to `my_telemetry_ctx.track_stream(result)`. That also writes an
  `Err`, or a stream which yields an error, as a fail. It takes the context by value, so make it the
  last expression of the handler.

A panic in the handler is written as a fail, `Panic`, without anything from the handler.

```rust
use my_grpc_extensions::server::with_telemetry;
use my_grpc_extensions::StreamedResponseWriter;

#[tonic::async_trait]
impl users_server::Users for GrpcService {
    #[with_telemetry]
    async fn get_user(
        &self,
        request: tonic::Request<GetUserRequest>,
    ) -> Result<tonic::Response<UserGrpcModel>, tonic::Status> {
        let request = request.into_inner();

        match self.app.users.get(&request.id, my_telemetry).await {
            Some(user) => Ok(tonic::Response::new(user.into())),
            None => {
                let status = tonic::Status::not_found("user not found");
                my_telemetry_ctx.set_error(&status);
                Err(status)
            }
        }
    }

    type GetUsersStream = Pin<
        Box<dyn Stream<Item = Result<UserGrpcModel, tonic::Status>> + Send + Sync + 'static>,
    >;

    #[with_telemetry]
    async fn get_users(
        &self,
        request: tonic::Request<GetUsersRequest>,
    ) -> Result<tonic::Response<Self::GetUsersStream>, tonic::Status> {
        let _request = request.into_inner();

        let result = StreamedResponseWriter::new(1024);
        tokio::spawn(crate::flows::get_users(self.app.clone(), result.get_stream_producer()));

        my_telemetry_ctx.track_stream(result.get_result())
    }
}
```

### Types imported from another proto package

The macro emits `use <crate_ns>::*;` and refers to message types by their **bare** name: the package
qualifier of `returns (mt4_bridge.Mt4UserRecord)` is dropped and `Mt4UserRecord` is expected to live
in `crate_ns`. That is what you want while every type comes from your own package - prost puts the
whole package into the single module `crate_ns` points at.

For a type coming from an **imported** proto with a different package, prost generates it into a
different module, so the bare name does not resolve and you get a pile of `E0425`. Bring such types
in with an explicit `use` - it takes precedence over the glob emitted by the macro:

```rust
use crate::mt4_bridge_grpc::Mt4UserRecord; // overrides the `use crate::router_grpc::*` glob

generate_server!(proto_file: "./proto/Router.proto", crate_ns: "crate::router_grpc");
```

---

## When to use `tokio::spawn` in gRPC handlers

**Rule: only use `tokio::spawn` for streaming output responses.**

| Case | `tokio::spawn`? |
|------|----------------|
| Streaming output (server → client) | **Yes** — must return stream handle immediately |
| Streaming input (client → server) | No — collect with `request.into_vec().await` |
| Non-streaming response | No — await directly, the handler is finished even if the caller leaves |

### Streaming output — use `tokio::spawn`

```rust
async fn get_instruments(
    app: &Arc<AppContext>,
    _request: (),
) -> StreamedResponseWriter<InstrumentGrpcModel> {
    let result = StreamedResponseWriter::new(1024);
    let producer = result.get_stream_producer();
    tokio::spawn(crate::flows::get_instruments(app.clone(), producer));
    result
}
```

The spawned function receives a `StreamedResponseProducer<T>`:

```rust
pub async fn get_instruments(
    app: Arc<AppContext>,
    producer: StreamedResponseProducer<InstrumentGrpcModel>,
) {
    let cache = app.trading_data_holder.lock().await;
    for instrument in cache.instruments.get_all() {
        producer.send(instrument.into()).await.unwrap();
    }
}
```

The client tells a whole response from a cut one by how the stream ends:

- clean end — every producer was dropped without a panic, and none of its sends timed out;
- `Status::internal("stream producer stopped before finishing")` after the items already sent — a
  producer panicked (the `unwrap()` above included), or one of its sends returned
  `StreamedSendError::Timeout`.

A timed-out send is final: the value is missing from the response, so stop producing. If the
consumer is expected to be slow, raise the timeout (`new_with_timeout` / `set_timeout`) instead of
retrying. Anything else that stops a producer — returning early on an error of its own, being
cancelled by `select!` or `tokio::time::timeout` — looks like a normal finish, so report it with
`producer.send_error(status)`. `StreamedSendError::Closed` means the client is gone: nothing more
can be delivered.

### Streaming input — no `tokio::spawn`

```rust
async fn post_bid_ask(
    app: &Arc<AppContext>,
    request: StreamedRequestReader<BidAskGrpcModel>,
) {
    let items = request.into_vec().await.unwrap();
    crate::flows::handle_bid_ask(app, items).await;
}
```

A caller which leaves half-way cuts its stream, and tonic shows the cut as an ordinary end. Read in
the handler itself, such a stream is not taken for a whole one: the handler does not get past its
end, it is dropped there. In a task of its own it would get a part of a batch as if it were all of
it.

### Non-streaming — no `tokio::spawn`

```rust
async fn close_position(
    app: &Arc<AppContext>,
    request: ClosePositionGrpcRequest,
) -> ClosePositionGrpcResponse {
    let result = crate::flows::close_position(app, request.account_id.into()).await;
    match result {
        Ok(_) => ClosePositionGrpcResponse { result: MarginEngineGrpcResult::Ok.into() },
        Err(err) => ClosePositionGrpcResponse { result: err.into() },
    }
}
```

---

## Client macro quickstart

The client macros come with the `grpc-client` feature and are imported through
`my_grpc_extensions::client` - `my-grpc-client-macros` itself is not a dependency of your crate. The
code they expand to names `tonic` and `async_trait` by crate path, so both have to be dependencies
of your crate next to `my-grpc-extensions`:

```toml
tonic = "*"
async-trait = "*"
```

```rust
use my_grpc_extensions::client::generate_grpc_client;

#[generate_grpc_client(
    proto_file: "./proto/KeyValueFlows.proto",
    crate_ns: "crate::keyvalue_grpc",
    retries: 3,
    request_timeout_sec: 5,
    ping_timeout_sec: 5,
    ping_interval_sec: 5,
    overrides: [{ fn_name: "Get", retries: 2, idempotent: true }],
)]
pub struct KeyValueGrpcClient;
```

Parameters:
- `proto_file` – path to your proto file; `crate_ns` – module where tonic-generated code lives.
- `retries` – how many times a call is made at most, the first one included: `0` and `1` are both a
  single attempt. See [Which failed call is repeated](#which-failed-call-is-repeated).
- `idempotent` – optional, `false` by default. `true` - the methods may run twice with no harm.
- `request_timeout_sec` – per-request timeout, of each attempt.
- `ping_timeout_sec` / `ping_interval_sec` – background ping used to detect drops and reconnect.
- `overrides` – `retries`, `idempotent` or both for a method of its own; what is not given there is
  the client's.
- `service_name` – optional; the name `get_grpc_url` is asked with. The struct name by default.

A parameter the macro does not know is a compile error pointing at it.

The service in the `.proto` has to declare
`rpc Ping(google.protobuf.Empty) returns (google.protobuf.Empty);`, named exactly so - it is what the
background ping calls. No client method is generated for it. Without the RPC in the proto the macro
does not compile: `E0599`, no method named `ping`.

### Which failed call is repeated

| How the call failed | Is repeated |
|---|---|
| The connection could not be opened, or it broke; the server answered `Unavailable` | yes |
| No answer in `request_timeout_sec`; the handler panicked, or answered `Internal` | only with `idempotent: true` |
| The server answered any other error | no: the same request gets the same answer |

A call without an answer may have done its work, or be doing it still, so one more would do it twice.
Mark as `idempotent` what only reads, and what the server knows a repeat of by an id in the request -
even while it is still working on the first attempt.

A connection can break after the request has reached the server, too. A method which must not run
twice, and has no such id, needs `retries: 1`.

### Service url

Implement `GrpcClientSettings` to provide service URLs:

```rust
#[async_trait::async_trait]
impl my_grpc_extensions::GrpcClientSettings for SettingsReader {
    async fn get_grpc_url(&self, name: &'static str) -> my_grpc_extensions::GrpcUrl {
        if name == KeyValueGrpcClient::get_service_name() {
            let read = self.settings.read().await;
            return read.key_value_grpc_url.clone().into(); // String -> GrpcUrl
        }
        panic!("Unknown grpc service name: {}", name)
    }
}
```

### Connect url formats

| Form | What it does |
|---|---|
| `http://host:port` | Ordinary endpoint; the host is resolved through DNS. |
| `http://server-name@ip[:port]` | **Pinned ip** — the socket goes to `ip`, but the request names `server-name`. |
| `/path/to.sock`, `~/path/to.sock` | UNIX socket (unix only). |
| `ssh://user@ssh-host:22->http://host:port` | Through an SSH tunnel; needs `with-ssh`. |

An `https://` endpoint is refused with an error: TLS is not implemented yet, and the calls would go in
plain text.

#### Pinned ip (`server-name@ip`)

Same spelling as in FlUrl. The ip is used **only** to open the socket — no DNS
lookup happens for `server-name`, which stays the host of the url and therefore
lands in h2's `:authority`:

```rust
// the socket goes to 10.0.0.7:8080, `:authority` says my-service.example.com
return "http://my-service.example.com@10.0.0.7:8080".to_string().into();
```

This is what lets a reverse proxy sitting on that ip route the call: my-reverse-proxy
picks its endpoint by `:authority` (falling back to the `Host` header for HTTP/1.1
origin-form requests), so the server name has to travel with a request that was
addressed to the proxy's ip.

The port after the ip belongs to the url — `http://name@10.0.0.7:8443` connects to
`10.0.0.7:8443` and names `name:8443`; with no port the scheme's default is used
(80). IPv6 goes in brackets: `http://name@[2001:db8::1]:8080`. Malformed
forms (no ip after `@`, a port before it, a host name instead of an ip) are
rejected when the channel is created rather than silently resolved.

Behind an SSH tunnel the pinned ip is what the tunnel forwards to, so
`ssh://user@ssh-host:22->http://name@10.0.0.7:8080` makes the **ssh server** connect
to `10.0.0.7:8080` instead of resolving `name` on its side. The request still names
`name:8080` in `:authority`, exactly as it does without the tunnel.

---

## gRPC client pool (many instances of the same service)

Use a **client pool** when you need multiple live instances of the *same* gRPC service, each addressed by a runtime key (`&str`) — for example sharded backends, per-tenant / per-node endpoints, or a dynamically discovered set of hosts. Clients are created **lazily** on first request and can be **garbage-collected** once a key is no longer relevant.

Generate the pool with the `generate_grpc_client_pool` macro. It accepts the same parameters as `generate_grpc_client` and, alongside the per-instance `KeyValueGrpcClient`, emits a `KeyValueGrpcClientPool` (`{StructName}Pool`):

```rust
use my_grpc_extensions::client::generate_grpc_client_pool;

#[generate_grpc_client_pool(
    proto_file: "./proto/KeyValueFlows.proto",
    crate_ns: "crate::keyvalue_grpc",
    retries: 3,
    request_timeout_sec: 5,
    ping_timeout_sec: 5,
    ping_interval_sec: 5,
)]
pub struct KeyValueGrpcClient;
```

Because each pooled instance may point to a different endpoint, URLs are resolved through `GrpcClientPoolSettings` — the same idea as `GrpcClientSettings`, but it additionally receives the pool `id`:

```rust
#[async_trait::async_trait]
impl my_grpc_extensions::GrpcClientPoolSettings for SettingsReader {
    async fn get_grpc_url(
        &self,
        name: &'static str,
        id: &str,
    ) -> my_grpc_extensions::GrpcUrl {
        if name == KeyValueGrpcClient::get_service_name() {
            let read = self.settings.read().await;
            // pick the endpoint for this specific pool id (shard / tenant / node)
            return read.resolve_shard_url(id).into(); // String -> GrpcUrl
        }
        panic!("Unknown grpc service name: {}", name)
    }
}
```

Put the pool into your `AppContext` and pull clients by id — a missing id is created on demand:

```rust
pub struct AppContext {
    pub key_value_pool: KeyValueGrpcClientPool,
    // ...
}

// build once, from your settings reader
// (settings: Arc<dyn GrpcClientPoolSettings + Send + Sync + 'static>):
let key_value_pool = KeyValueGrpcClientPool::new(settings.clone());

// pull (or lazily create) the client for a given id:
let client = app.key_value_pool.get_grpc_client("shard-1").await; // Arc<KeyValueGrpcClient>
let item = client
    .get((), &my_telemetry::MyTelemetryContext::Empty)
    .await?;
```

### Garbage collecting stale clients

Pass the set of ids that are still relevant; every client whose id is **not** in the list is removed from the pool. Removal drops the pool's own `Arc`, so once the last handed-out `Arc` is released the client is dropped and its background ping loop and channel are torn down:

```rust
// keep only the currently active shards; the rest are collected
app.key_value_pool.gc(&["shard-1", "shard-2"]).await;

// ids currently held by the pool
let alive: Vec<String> = app.key_value_pool.get_ids().await;
```

`get_grpc_client` returns `Arc<KeyValueGrpcClient>`, so calls that already hold the `Arc` keep working even if the id is collected concurrently — the underlying connection is released only once the last reference is dropped. Because a collected id is removed from the pool immediately, requesting it again creates a **new** client with a new connection.

`{StructName}Pool` is an alias for `my_grpc_extensions::GrpcClientsPool<{StructName}>`, so you can also name it that way in signatures. The clients are kept in an `AHashMap` behind a `tokio::sync::Mutex`.

---

## Connecting to gRPC over SSH

Enable `with-ssh` (unix only):

```toml
my-grpc-extensions = { tag = "x.x.x", git = "https://github.com/MyJetTools/my-grpc-extensions.git", features = [
    "grpc-client",
    "with-ssh",
] }
```

The tunnel is described by the url itself: return `ssh://user@ssh-host:22->http://host:port` from
`get_grpc_url` (see [Connect url formats](#connect-url-formats)). Nothing else has to be set on the
client - the ssh session is taken from the pool `my-ssh` keeps for the whole process
(`my_ssh::SSH_SESSIONS_POOL`) and is authenticated through the **ssh agent**.

### Authenticating with a private key

To use a private key instead of the ssh agent, give the client a resolver. It is asked with the ssh
part of the url, written as `user@host:port`:

```rust
use std::sync::Arc;
use my_grpc_extensions::my_ssh::ssh_settings::{SshPrivateKey, SshSecurityCredentialsResolver};

pub struct SshKeys {
    pub private_key: String, // the key itself, not a path to it
}

#[async_trait::async_trait]
impl SshSecurityCredentialsResolver for SshKeys {
    async fn resolve_ssh_private_key(&self, ssh_line: &str) -> Option<SshPrivateKey> {
        if ssh_line == "user@ssh-host:22" {
            return Some(SshPrivateKey {
                content: self.private_key.clone(),
                pass_phrase: None,
            });
        }
        None // no key for this host - the ssh agent is used
    }

    // Required by the trait, never called by the gRPC client: a tunnel is authenticated
    // with a private key or through the ssh agent, not with a password.
    async fn resolve_ssh_password(&self, _ssh_line: &str) -> Option<String> {
        None
    }
}

let grpc_client = KeyValueGrpcClient::new(settings);
grpc_client.set_ssh_private_key_resolver(Arc::new(ssh_keys)).await; // ssh_keys: SshKeys
```

Set the resolver before the first request: the tunnel is started once per url for the whole process
and keeps the session it was started with. A client pool has no setter of its own - the resolver is
set on each client `get_grpc_client` returns.

Every generated client also implements `my_grpc_extensions::GrpcClientSsh`, whose
`set_ssh_security_credentials_resolver` does the same - use it where the code setting the resolver is
generic over the client type.

Under the hood the client listens on a local UNIX socket -
`$HOME/grpc-{user}-{ssh_host}_{ssh_port}--{host}_{port}.sock`, `/tmp` instead of `$HOME` when it is not
set - which `my-ssh` forwards to `host:port` on the far side of the tunnel, and connects to that
socket. The requests name `host:port` in h2's `:authority` - the same as a direct connection to
that url would, not the local socket.

---

## Telemetry context in generated client methods

The `with-telemetry` feature changes what the client macros generate: with it all generated client methods require a `&MyTelemetryContext` as second argument, without it the argument is not generated at all:

```rust
// Generated signature (with-telemetry enabled):
pub async fn get_items(
    &self,
    input_data: (),
    ctx: &my_telemetry::MyTelemetryContext,
) -> Result<ItemGrpcModel, GrpcReadError>

// Generated signature (with-telemetry disabled):
pub async fn get_items(
    &self,
    input_data: (),
) -> Result<ItemGrpcModel, GrpcReadError>
```

Cargo unifies features across the whole build, so the argument appears as soon as any crate of your dependency graph enables `with-telemetry` on `my-grpc-extensions`, not only your own `Cargo.toml`.

Each call sends the context in `process-id` and the last event numbers of its processes in
`process-no`, read as the request goes - each retry again - and the client goes on from the numbers
the server answers with: in the response, the headers of a streamed response, or the error status.
So the events the caller takes after the call number after the ones of the server (see
[Event numbers across services](#event-numbers-across-services-process-no)). A client of your own
sends them through `GrpcClientInterceptor` and goes on from the answer with
`my_grpc_extensions::go_on_from_process_no(&result)` before it takes the message out of the
response.

The generated code names `my_telemetry` by crate path and `my-grpc-extensions` does not re-export it, so `my-telemetry` has to be a dependency of your crate. Take the tag `my-grpc-extensions` itself depends on, so that both resolve to the same crate and `MyTelemetryContext` stays one type:

```toml
my-telemetry = { tag = "x.x.x", git = "https://github.com/MyJetTools/my-telemetry.git" }
```

When no telemetry context is available (e.g. in admin server functions), use `Empty`:

```rust
ctx.my_service
    .get_items((), &my_telemetry::MyTelemetryContext::Empty)
    .await
    .map_err(|e| ServerFnError::new(format!("get_items failed: {:?}", e)))?
```

**Note on `map_err`**: Always include context describing what operation failed. Use `{:?}` (Debug) for `GrpcReadError` since it does not implement `Display`.

## Streaming response

For RPCs that return `stream T`, the generated method returns `StreamedResponse<T>`:

```rust
// Collect all items from stream into Vec
let items = ctx.my_service
    .get_items((), &my_telemetry::MyTelemetryContext::Empty)
    .await
    .map_err(|e| ServerFnError::new(format!("get_items gRPC call failed: {:?}", e)))?
    .into_vec::<MyGrpcModel>()
    .await
    .map_err(|e| ServerFnError::new(format!("get_items stream read failed: {:?}", e)))?;
```

`into_vec::<TResult>()` requires `From<TItem>` for `TResult`. Use the same type (`TResult = TItem`) for identity conversion.
