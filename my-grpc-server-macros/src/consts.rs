// Reads `request`, so it goes before `request.into_inner()`
pub fn create_telemetry_ctx_line(fn_name: &str) -> proc_macro2::TokenStream {
    quote::quote! {
        let my_telemetry_ctx = my_grpc_extensions::get_telemetry(
            &request.metadata(),
            request.remote_addr(),
            #fn_name
        );
    }
}

pub fn get_telemetry_line() -> proc_macro2::TokenStream {
    quote::quote! {
        let my_telemetry = my_telemetry_ctx.get_ctx();
    }
}

pub fn inject_telemetry_line(fn_name: &str) -> proc_macro2::TokenStream {
    let create_telemetry_ctx = create_telemetry_ctx_line(fn_name);
    let get_telemetry = get_telemetry_line();

    quote::quote! {
        #create_telemetry_ctx
        #get_telemetry
    }
}
