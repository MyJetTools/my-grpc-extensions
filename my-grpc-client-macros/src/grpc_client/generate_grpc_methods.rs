use std::{collections::HashMap, str::FromStr};

use proto_file_reader::{ParamType, ProtoServiceDescription};

use super::fn_override::FnOverride;

pub fn generate_grpc_methods(
    proto_file: &ProtoServiceDescription,
    retries_amount: usize,
    idempotent: bool,
    overrides: &HashMap<String, FnOverride>,
    width_telemetry: bool,
) -> Vec<proc_macro2::TokenStream> {
    let mut result = Vec::new();

    for rpc in &proto_file.rpc {
        let fn_name =
            proc_macro2::TokenStream::from_str(rpc.get_fn_name().as_snake_case().as_str()).unwrap();

        let input_param = rpc.get_input_param();

        let output_param = rpc.get_output_param();

        let input_data_type = get_func_in_data_type(input_param.as_ref());

        let output_data_type = get_func_out_data_type(output_param.as_ref());

        let request_fn_name = get_request_fn_name(input_param.as_ref());
        let response_fn_name = get_response_fn_name(output_param.as_ref());

        let fn_override = overrides.get(&rpc.name);

        let retries_amount = fn_override
            .and_then(|fn_override| fn_override.retries)
            .unwrap_or(retries_amount);

        let idempotent = fn_override
            .and_then(|fn_override| fn_override.idempotent)
            .unwrap_or(idempotent);

        let with_retries = if retries_amount > 0 {
            let amount = proc_macro2::Literal::usize_unsuffixed(retries_amount);

            if idempotent {
                quote::quote!(.with_retries(#amount).idempotent())
            } else {
                quote::quote!(.with_retries(#amount))
            }
        } else {
            quote::quote!()
        };

        let ctx_param = if width_telemetry {
            quote::quote!(ctx: &my_telemetry::MyTelemetryContext,)
        } else {
            quote::quote!()
        };

        let get_channel = if width_telemetry {
            quote::quote!(self.channel.get_channel(ctx))
        } else {
            quote::quote!(self.channel.get_channel())
        };

        //let log_fn_name = format!("{}::{}", struct_name, fn_name.to_string());

        let item = quote::quote! {
            pub async fn #fn_name(
                &self,
                input_data: #input_data_type,
                #ctx_param
            ) -> Result<#output_data_type, my_grpc_extensions::GrpcReadError> {
                let channel = #get_channel;

                let result = channel
                    .#request_fn_name(input_data)
                    #with_retries
                    .#response_fn_name;

                Ok(result)

            }
        };

        result.push(item);
    }

    result
}

fn get_request_fn_name(input_param: Option<&ParamType<'_>>) -> proc_macro2::TokenStream {
    match input_param {
        Some(input_param) => {
            if input_param.is_stream() {
                quote::quote! {start_request_with_input_prams_as_stream}
            } else {
                quote::quote! {start_request}
            }
        }
        None => {
            quote::quote! {start_request}
        }
    }
}

fn get_response_fn_name(input_param: Option<&ParamType<'_>>) -> proc_macro2::TokenStream {
    match input_param {
        Some(input_param) => {
            if input_param.is_stream() {
                quote::quote! {get_streamed_response(self).await?}
            } else {
                quote::quote! {get_response(self).await?}
            }
        }
        None => {
            quote::quote! {get_response(self).await?}
        }
    }
}

fn get_func_in_data_type(data_type: Option<&ParamType<'_>>) -> proc_macro2::TokenStream {
    match data_type {
        Some(input_param) => match input_param {
            ParamType::Single(name) => proc_macro2::TokenStream::from_str(name).unwrap(),
            ParamType::Stream(name) => {
                let param = proc_macro2::TokenStream::from_str(name).unwrap();
                quote::quote!(impl Into<my_grpc_extensions::StreamedRequest<#param>>)
            }
        },
        None => {
            quote::quote! {()}
        }
    }
}

fn get_func_out_data_type(data_type: Option<&ParamType<'_>>) -> proc_macro2::TokenStream {
    match data_type {
        Some(input_param) => match input_param {
            ParamType::Single(name) => proc_macro2::TokenStream::from_str(name).unwrap(),
            ParamType::Stream(name) => {
                let param = proc_macro2::TokenStream::from_str(name).unwrap();
                quote::quote!(my_grpc_extensions::StreamedResponse<#param>)
            }
        },
        None => {
            quote::quote! {()}
        }
    }
}
