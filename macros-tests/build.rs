fn main() {
    tonic_prost_build::configure()
        .compile_protos(
            &[
                "proto/GeneratedService.proto",
                "proto/PlainService.proto",
                "proto/HandwrittenService.proto",
                "proto/ClientService.proto",
                "proto/CallsService.proto",
            ],
            &["proto"],
        )
        .unwrap();
}
