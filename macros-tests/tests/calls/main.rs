//! How a call ends when something goes wrong: the client and the servers the macros generate, over
//! real connections.
//! - `retries` - which failed call the client makes once more;
//! - `handlers` - what becomes of a handler whose caller has left, or which panicked;
//! - `telemetry` - what is written about it.

mod client;
mod handlers;
mod retries;
mod server;
mod telemetry;

mod calls_grpc {
    tonic::include_proto!("calls_service");
}
