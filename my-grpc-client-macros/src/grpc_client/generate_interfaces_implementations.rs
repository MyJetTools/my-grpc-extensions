use std::str::FromStr;

use proc_macro2::Ident;
use proto_file_reader::{ParamType, ProtoServiceDescription};

pub fn generate_interfaces_implementations(
    struct_name: &Ident,
    proto_file: &ProtoServiceDescription,
    with_telemetry: bool,
) -> Vec<proc_macro2::TokenStream> {
    let mut result = Vec::new();

    for rpc in &proto_file.rpc {
        if let Some(input_param_type) = &rpc.get_input_param() {
            if let Some(output_param_type) = &rpc.get_output_param() {
                let input_param_type_token = get_name_fn_param_type_token(&input_param_type);

                let output_param_type_token = proc_macro2::TokenStream::from_str(
                    output_param_type.get_output_param_type().as_ref(),
                )
                .unwrap();

                let input_param_name_token =
                    proc_macro2::TokenStream::from_str(input_param_type.get_name()).unwrap();
                let output_param_name_token =
                    proc_macro2::TokenStream::from_str(output_param_type.get_name()).unwrap();

                let interface_name = get_interface_name(&input_param_type, &output_param_type);

                let fn_name =
                    proc_macro2::TokenStream::from_str(rpc.get_fn_name().as_snake_case().as_str())
                        .unwrap();

                let input_param_invoke =
                    proc_macro2::TokenStream::from_str(input_param_type.get_input_param_invoke())
                        .unwrap();

                let read_response = read_response(&fn_name, with_telemetry);

                let quote = quote::quote! {
                    #[async_trait::async_trait]
                    impl
                        #interface_name<
                            TGrpcService,
                            #input_param_name_token,
                            #output_param_name_token
                        > for #struct_name
                    {
                        async fn execute(
                            &self,
                            mut service: TGrpcService,
                            input_data: #input_param_type_token,
                        ) -> Result<#output_param_type_token, tonic::Status> {

                            let mut request = tonic::Request::new(#input_param_invoke);

                            let settings = self.settings.get_grpc_url(Self::get_service_name()).await;

                            if let Some(host_metadata) = settings.host_metadata {
                                use std::str::FromStr;
                                let meta_data = tonic::metadata::MetadataValue::from_str(host_metadata.as_str()).unwrap();
                                request.metadata_mut().insert("host", meta_data);
                            }

                            #read_response
                            Ok(result.into_inner())
                        }
                    }
                };

                result.push(quote);
            } else {
                let input_param_type_token = get_name_fn_param_type_token(&input_param_type);

                let output_param_type_token = quote::quote! {()};

                let input_param_name_token =
                    proc_macro2::TokenStream::from_str(input_param_type.get_name()).unwrap();

                let interface_name = get_interface_name_with_input_param_only(&input_param_type);

                let fn_name =
                    proc_macro2::TokenStream::from_str(rpc.get_fn_name().as_snake_case().as_str())
                        .unwrap();

                let input_param_invoke =
                    proc_macro2::TokenStream::from_str(input_param_type.get_input_param_invoke())
                        .unwrap();

                let read_response = read_response(&fn_name, with_telemetry);

                let quote = quote::quote! {
                    #[async_trait::async_trait]
                    impl
                        #interface_name<
                            TGrpcService,
                            #input_param_name_token,
                            #output_param_type_token,
                        > for #struct_name
                    {
                        async fn execute(
                            &self,
                            mut service: TGrpcService,
                            input_data: #input_param_type_token,
                        ) -> Result<#output_param_type_token, tonic::Status> {

                            let mut request = tonic::Request::new(#input_param_invoke);

                            let settings = self.settings.get_grpc_url(Self::get_service_name()).await;

                            if let Some(host_metadata) = settings.host_metadata {
                                use std::str::FromStr;
                                let meta_data = tonic::metadata::MetadataValue::from_str(host_metadata.as_str()).unwrap();
                                request.metadata_mut().insert("host", meta_data);
                            }

                            #read_response
                            Ok(result.into_inner())
                        }
                    }
                };

                result.push(quote);
            }
        } else {
            if let Some(output_param_type) = &rpc.get_output_param() {
                let input_param_type_token = quote::quote! {()};

                let output_param_type_token = proc_macro2::TokenStream::from_str(
                    output_param_type.get_output_param_type().as_ref(),
                )
                .unwrap();

                let output_param_name_token =
                    proc_macro2::TokenStream::from_str(output_param_type.get_name()).unwrap();

                let interface_name = get_interface_name_with_output_param_only(&output_param_type);

                let fn_name =
                    proc_macro2::TokenStream::from_str(rpc.get_fn_name().as_snake_case().as_str())
                        .unwrap();

                let read_response = read_response(&fn_name, with_telemetry);

                let quote = quote::quote! {
                    #[async_trait::async_trait]
                    impl
                        #interface_name<
                            TGrpcService,
                            #input_param_type_token,
                            #output_param_name_token,
                        > for #struct_name
                    {
                        async fn execute(
                            &self,
                            mut service: TGrpcService,
                            input_data: #input_param_type_token,
                        ) -> Result<#output_param_type_token, tonic::Status> {

                            let mut request = tonic::Request::new(());

                            let settings = self.settings.get_grpc_url(Self::get_service_name()).await;

                            if let Some(host_metadata) = settings.host_metadata{
                                use std::str::FromStr;
                                let meta_data = tonic::metadata::MetadataValue::from_str(host_metadata.as_str()).unwrap();
                                request.metadata_mut().insert("host", meta_data);
                            }

                            #read_response
                            Ok(result.into_inner())
                        }
                    }
                };

                result.push(quote);
            } else {
                panic!(
                    "RPC {} Not supported if input_param and output_param are both empty",
                    rpc.name
                )
            }
        }
    }

    result
}

// With telemetry the server answers - with the response, its headers if it is streamed, or the
// error status - the last numbers of the processes of the call, and the events the caller takes next
// go on from them.
fn read_response(
    fn_name: &proc_macro2::TokenStream,
    with_telemetry: bool,
) -> proc_macro2::TokenStream {
    if with_telemetry {
        quote::quote! {
            let result = service.#fn_name(request).await;
            my_grpc_extensions::go_on_from_process_no(&result);
            let result = result?;
        }
    } else {
        quote::quote! {
            let result = service.#fn_name(request).await?;
        }
    }
}

fn get_interface_name(
    input_param: &ParamType<'_>,
    output_param: &ParamType<'_>,
) -> proc_macro2::TokenStream {
    if input_param.is_stream() {
        if output_param.is_stream() {
            quote::quote!(
                my_grpc_extensions::RequestWithInputAsStreamWithResponseAsStreamGrpcExecutor
            )
        } else {
            quote::quote!(my_grpc_extensions::RequestWithInputAsStreamGrpcExecutor)
        }
    } else {
        if output_param.is_stream() {
            quote::quote!(my_grpc_extensions::RequestWithResponseAsStreamGrpcExecutor)
        } else {
            quote::quote!(my_grpc_extensions::RequestResponseGrpcExecutor)
        }
    }
}

fn get_interface_name_with_input_param_only(
    input_param: &ParamType<'_>,
) -> proc_macro2::TokenStream {
    if input_param.is_stream() {
        quote::quote!(my_grpc_extensions::RequestWithInputAsStreamGrpcExecutor)
    } else {
        quote::quote!(my_grpc_extensions::RequestResponseGrpcExecutor)
    }
}

fn get_interface_name_with_output_param_only(
    output_param: &ParamType<'_>,
) -> proc_macro2::TokenStream {
    if output_param.is_stream() {
        quote::quote!(my_grpc_extensions::RequestWithResponseAsStreamGrpcExecutor)
    } else {
        quote::quote!(my_grpc_extensions::RequestResponseGrpcExecutor)
    }
}

fn get_name_fn_param_type_token(src: &ParamType<'_>) -> proc_macro2::TokenStream {
    match src {
        ParamType::Single(name) => proc_macro2::TokenStream::from_str(name).unwrap(),
        ParamType::Stream(name) => {
            let name = proc_macro2::TokenStream::from_str(name).unwrap();
            quote::quote!(&my_grpc_extensions::StreamedRequest<#name>)
        }
    }
}
