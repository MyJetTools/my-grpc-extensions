use std::str::FromStr;

use proto_file_reader::ProtoServiceDescription;
use types_reader::TokensObject;

pub fn generate(input: proc_macro2::TokenStream) -> Result<proc_macro::TokenStream, syn::Error> {
    let as_str = input.to_string();
    let params_list = TokensObject::new(input.into());

    let params_list = match params_list {
        Ok(params_list) => params_list,
        Err(err) => {
            panic!("Can not parse params '{}'. Err: {:?}", as_str, err);
        }
    };

    // A misspelled optional parameter would otherwise be silently taken as "not set".
    params_list.check_for_unknown_params(&[
        "proto_file",
        "crate_ns",
        "grpc_struct_name",
        "with_telemetry",
        "with_error",
    ])?;

    let proto_file = params_list.get_named_param("proto_file")?;
    let proto_file = proto_file.unwrap_any_value_as_str()?;
    let proto_file = proto_file.as_str()?;

    let service_description = ProtoServiceDescription::read_proto_file(proto_file);

    let service_name =
        proc_macro2::TokenStream::from_str(service_description.get_service_name().as_str())
            .unwrap();

    let grpc_struct_name = params_list.try_get_named_param("grpc_struct_name");

    let grpc_struct_name = match grpc_struct_name {
        Some(grpc_struct_name) => {
            let grpc_struct_name = grpc_struct_name.unwrap_any_value_as_str()?;
            let grpc_struct_name = grpc_struct_name.as_str()?;
            proc_macro2::TokenStream::from_str(grpc_struct_name).unwrap()
        }
        None => quote::quote! {super::SdkGrpcService},
    };

    let crate_ns = params_list.get_named_param("crate_ns")?;
    let crate_ns = crate_ns.unwrap_any_value_as_str()?;
    let crate_ns = crate_ns.as_str()?;

    let with_telemetry = params_list.try_get_named_param("with_telemetry");

    let with_telemetry = match with_telemetry {
        Some(with_telemetry) => {
            let with_telemetry = with_telemetry.unwrap_as_value()?;
            let with_telemetry = with_telemetry.unwrap_value()?;
            let with_telemetry = with_telemetry.as_bool()?;
            with_telemetry.get_value()
        }
        None => false,
    };

    let with_error = params_list.try_get_named_param("with_error");

    let with_error = match with_error {
        Some(with_error) => {
            let with_error = with_error.unwrap_as_value()?;
            let with_error = with_error.unwrap_value()?;
            let with_error = with_error.as_bool()?;
            with_error.get_value()
        }
        None => false,
    };

    // Applies to unary responses only. A streamed response is already a Result - it is unwrapped by
    // get_result() and must stay untouched no matter what the flag says.
    //
    // With telemetry the response - or the error status, so a failed call too - answers the caller
    // with the last numbers of the processes of the request, which the caller goes on from.
    let unary_result_conversion = if with_error {
        if with_telemetry {
            // The error leaves the handler as a status, so the telemetry context has to learn about
            // it before that - otherwise the failed request is written as a success.
            quote::quote! {
                let result: Result<_, tonic::Status> = result.map_err(Into::into);
                if let Err(status) = &result {
                    my_telemetry_ctx.set_error(status);
                }
                let result: Result<tonic::Response<_>, tonic::Status> = result.map(Into::into);
                my_grpc_extensions::answer_process_no(my_telemetry, result)
            }
        } else {
            quote::quote! {result.map(Into::into).map_err(Into::into)}
        }
    } else if with_telemetry {
        quote::quote! {
            let response: tonic::Response<_> = result.into();
            my_grpc_extensions::answer_process_no(my_telemetry, Ok(response))
        }
    } else {
        quote::quote! {Ok(result.into())}
    };

    // The handler of a streamed response returns as soon as the stream is set up. The telemetry
    // context goes into the stream, so the event is written when the response ends. The numbers
    // are answered in the headers, which go before the stream: the ones the stream takes later
    // cannot go back to the caller.
    let stream_result_conversion = if with_telemetry {
        quote::quote! {
            let result = my_grpc_extensions::answer_process_no(my_telemetry, result.get_result());
            my_telemetry_ctx.track_stream(result)
        }
    } else {
        quote::quote! {result.get_result()}
    };

    // A handler may have any name, `app` too
    let app = proc_macro2::Ident::new("app", proc_macro2::Span::mixed_site());

    let mut functions = Vec::new();

    for rpc in service_description.rpc.iter() {
        let fn_name_str = rpc.get_fn_name();

        let fn_name =
            proc_macro2::TokenStream::from_str(fn_name_str.as_snake_case().as_str()).unwrap();

        let input_is_stream = match rpc.get_input_param() {
            Some(input_param) => input_param.is_stream(),
            None => false,
        };

        let output_is_stream = match rpc.get_output_param() {
            Some(output_param) => output_param.is_stream(),
            None => false,
        };

        let input_param = if let Some(input_param) = rpc.get_input_param() {
            match input_param {
                proto_file_reader::ParamType::Single(tp_name) => {
                    let tp_name = proto_file_reader::format_proto_param_name(tp_name);
                    let tp_name = proc_macro2::TokenStream::from_str(tp_name.as_str()).unwrap();
                    quote::quote! {tonic::Request<#tp_name>}
                }
                proto_file_reader::ParamType::Stream(tp_name) => {
                    let tp_name = proto_file_reader::format_proto_param_name(tp_name);
                    let tp_name = proc_macro2::TokenStream::from_str(tp_name.as_str()).unwrap();
                    quote::quote! {tonic::Request<tonic::Streaming<#tp_name>>}
                }
            }
        } else {
            quote::quote! {tonic::Request<()>}
        };

        let mut stream_description = quote::quote! {};

        let (out_type, result_conversion) = if let Some(out_param) = rpc.get_output_param() {
            match out_param {
                proto_file_reader::ParamType::Single(tp_name) => {
                    let tp_name = proto_file_reader::format_proto_param_name(tp_name);
                    let tp_name = proc_macro2::TokenStream::from_str(&tp_name).unwrap();
                    (
                        quote::quote! {tonic::Response<#tp_name>},
                        unary_result_conversion.clone(),
                    )
                }
                proto_file_reader::ParamType::Stream(tp_name) => {
                    let tp_name = proto_file_reader::format_proto_param_name(tp_name);
                    let tp_name = tp_name.as_str();

                    let fn_name_streamed = format!("{}Stream", fn_name_str.as_str());

                    stream_description = quote::quote! {
                         generate_server_stream!(stream_name: #fn_name_streamed, item_name: #tp_name);
                    };

                    let fn_name =
                        proc_macro2::TokenStream::from_str(fn_name_streamed.as_str()).unwrap();
                    (
                        quote::quote! {tonic::Response<Self::#fn_name>},
                        stream_result_conversion.clone(),
                    )
                }
            }
        } else {
            (
                quote::quote! {tonic::Response<()>},
                unary_result_conversion.clone(),
            )
        };

        // The telemetry context is made as the request comes, and goes into the handler: the event is
        // written when the handler ends, which can be later than the call does.
        let (create_telemetry_ctx, call_handler) = if with_telemetry {
            let get_telemetry = crate::consts::get_telemetry_line();
            (
                Some(crate::consts::create_telemetry_ctx_line(
                    fn_name_str.as_str(),
                )),
                quote::quote! {
                    #get_telemetry
                    let result = my_telemetry_ctx
                        .track_handler(#fn_name(&#app, request.into(), my_telemetry))
                        .await;
                    #result_conversion
                },
            )
        } else {
            (
                None,
                quote::quote! {
                    let result = #fn_name(&#app, request.into()).await;
                    #result_conversion
                },
            )
        };

        // A streamed response is of no use without the caller, so its handler is dropped with the
        // call. Any other handler is finished - once it has the whole request.
        let run_handler = if output_is_stream {
            quote::quote! {
                my_grpc_extensions::grpc_server_handler::catch_panic(
                    async move { #call_handler }
                )
            }
        } else if input_is_stream {
            quote::quote! {
                my_grpc_extensions::grpc_server_handler::run_to_completion_from_stream(
                    request,
                    move |request| async move { #call_handler }
                )
            }
        } else {
            quote::quote! {
                my_grpc_extensions::grpc_server_handler::run_to_completion(
                    async move { #call_handler }
                )
            }
        };

        functions.push(quote::quote! {
            #stream_description

            async fn #fn_name(&self, request:#input_param)->Result<#out_type, tonic::Status>{
                #create_telemetry_ctx
                let #app = self.app.clone();
                let request = request.into_inner();
                #run_handler.await
            }
        });
    }

    let service_name_snake_case = service_description.get_service_name().as_snake_case();

    let server_ns = proc_macro2::TokenStream::from_str(
        format!("{}::{}_server::*", crate_ns, service_name_snake_case).as_str(),
    )
    .unwrap();

    let crate_ns = proc_macro2::TokenStream::from_str(crate_ns).unwrap();

    let result = quote::quote! {

        use #server_ns;
        use #crate_ns::*;

        #[tonic::async_trait]
        impl #service_name for #grpc_struct_name{
            #(#functions)*

          async fn ping(&self, _: tonic::Request<()>) -> Result<tonic::Response<()>, tonic::Status> {
              Ok(tonic::Response::new(()))
          }
        }


    };

    Ok(result.into())
}
