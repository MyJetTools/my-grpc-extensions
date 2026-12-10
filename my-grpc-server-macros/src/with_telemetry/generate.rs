use proc_macro2::{Delimiter, Group, Ident, Span, TokenStream, TokenTree};
use quote::ToTokens;
use types_reader::token_stream_utils::*;

pub fn generate(
    _attr: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> Result<proc_macro::TokenStream, syn::Error> {
    Ok(transform(input.into()).into())
}

// The signature of the function, up to its body
#[derive(Default)]
struct Signature {
    is_async: bool,
    fn_is_engaged: bool,
    fn_name: Option<String>,
    // `-` of `->` was the last token
    arrow_is_engaged: bool,
    // Some - the tokens after `->` are being collected
    return_type: Option<Vec<TokenTree>>,
    return_type_is_done: bool,
}

fn transform(input: TokenStream) -> TokenStream {
    let mut result: Vec<TokenTree> = Vec::new();

    let mut signature = Signature::default();
    let mut injection_is_done = false;

    for token in input {
        if injection_is_done {
            result.push(token);
            continue;
        }

        match &token {
            TokenTree::Ident(ident) => {
                let ident_string = ident.to_string();
                if signature.fn_is_engaged {
                    signature.fn_name = Some(ident_string);
                    signature.fn_is_engaged = false;
                } else if signature.fn_name.is_none() {
                    match ident_string.as_str() {
                        "fn" => signature.fn_is_engaged = true,
                        "async" => signature.is_async = true,
                        _ => {}
                    }
                } else if ident_string == "where" {
                    signature.return_type_is_done = true;
                }
            }
            TokenTree::Group(group) => {
                if let Some(fn_name) = &signature.fn_name {
                    if let Delimiter::Brace = group.delimiter() {
                        let return_type = if signature.is_async {
                            signature.return_type.take()
                        } else {
                            None
                        };

                        let body = inject_body(fn_name, group.stream(), return_type);
                        result.push(TokenTree::Group(Group::new(Delimiter::Brace, body)));
                        injection_is_done = true;
                        continue;
                    }
                }
            }
            TokenTree::Punct(punct) => {
                if signature.fn_name.is_some() && signature.return_type.is_none() {
                    if signature.arrow_is_engaged && punct.as_char() == '>' {
                        signature.return_type = Some(Vec::new());
                        signature.arrow_is_engaged = false;
                        result.push(token);
                        continue;
                    }

                    signature.arrow_is_engaged = punct.as_char() == '-';
                }
            }
            TokenTree::Literal(_) => {}
        }

        if !signature.return_type_is_done {
            if let Some(return_type) = &mut signature.return_type {
                return_type.push(token.clone());
            }
        }

        result.push(token);
    }

    quote::quote! { #(#result)* }
}

// The body is wrapped, so that what it returns - by its end, by `return` or by `?` - answers the
// caller with the numbers of the processes of the request (`answer_process_no`). Two shapes are
// known:
// - the method of a `#[tonic::async_trait]` impl - which is what the attribute sees, since the
//   attribute of the impl is expanded first: the body of the method is in
//   `let __ret: TReturn = { body };` inside `Box::pin(async move { .. })`;
// - a plain `async fn name(..) -> TReturn { body }`.
// Any other function only gets the context, and does not answer the numbers.
fn inject_body(
    fn_name: &str,
    fn_body: TokenStream,
    return_type: Option<Vec<TokenTree>>,
) -> TokenStream {
    let answer = Ident::new("__my_telemetry_process_no", Span::mixed_site());

    if let Some(return_type) = return_type {
        let return_type = TokenStream::from_iter(return_type);
        return wrap_body(fn_name, fn_body, return_type, &answer);
    }

    let mut wrapped = false;

    let result = replace_async_trait_body(fn_body.clone(), &mut |return_type, body| {
        wrapped = true;
        wrap_body(fn_name, body, return_type, &answer)
    });

    if wrapped {
        return result;
    }

    insert_injection(fn_name, fn_body, None)
}

// { body } -> {
//     let mut answer = None;
//     let result: TReturn = async { body - the context of the request goes into `answer` }.await;
//     match &answer { .. answer_process_no .. }
// }
fn wrap_body(
    fn_name: &str,
    body: TokenStream,
    return_type: TokenStream,
    answer: &Ident,
) -> TokenStream {
    let body = insert_injection(fn_name, body, Some(answer));

    let result = Ident::new("__my_telemetry_result", Span::mixed_site());
    let ctx = Ident::new("__my_telemetry_ctx", Span::mixed_site());

    quote::quote! {
        let mut #answer = None;
        let #result: #return_type = async { #body }.await;
        match &#answer {
            Some(#ctx) => my_grpc_extensions::answer_process_no(#ctx, #result),
            None => #result,
        }
    }
}

fn insert_injection(fn_name: &str, body: TokenStream, answer: Option<&Ident>) -> TokenStream {
    let mut to_inject = crate::consts::inject_telemetry_line(fn_name);

    if let Some(answer) = answer {
        to_inject.extend(quote::quote! {
            #answer = Some(my_telemetry.clone());
        });
    }

    let tokens_to_insert: Vec<TokenTree> = to_inject.into_token_stream().into_iter().collect();

    for sequence in [
        &["let", "request", "=", "request", ".", "into_inner"][..],
        &["let", "_request", "=", "request", ".", "into_inner"],
        &["let", "mut", "request", "=", "request", ".", "into_inner"],
    ] {
        if let Some(result) =
            insert_token_before_sequence(body.clone(), sequence, tokens_to_insert.clone())
        {
            return result;
        }
    }

    panic!("Could not find 'let request = request.into_inner()' in fn body");
}

// Finds `let __ret : TReturn = { body } ;` - at any depth, the first one - and puts in place of
// `{ body }` the block `wrap(TReturn, body)` gives.
fn replace_async_trait_body(
    tokens: TokenStream,
    wrap: &mut dyn FnMut(TokenStream, TokenStream) -> TokenStream,
) -> TokenStream {
    let mut done = false;
    TokenStream::from_iter(replace_async_trait_body_in(tokens, wrap, &mut done))
}

fn replace_async_trait_body_in(
    tokens: TokenStream,
    wrap: &mut dyn FnMut(TokenStream, TokenStream) -> TokenStream,
    done: &mut bool,
) -> Vec<TokenTree> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut result = Vec::with_capacity(tokens.len());

    let mut index = 0;

    while index < tokens.len() {
        if !*done {
            if let Some((return_type, body_index)) = read_let_ret(&tokens, index) {
                let TokenTree::Group(body) = &tokens[body_index] else {
                    unreachable!()
                };

                result.extend(tokens[index..body_index].iter().cloned());

                let wrapped = wrap(TokenStream::from_iter(return_type), body.stream());
                result.push(TokenTree::Group(Group::new(Delimiter::Brace, wrapped)));

                *done = true;
                index = body_index + 1;
                continue;
            }
        }

        match &tokens[index] {
            TokenTree::Group(group) if !*done => {
                let stream =
                    TokenStream::from_iter(replace_async_trait_body_in(group.stream(), wrap, done));
                let mut new_group = Group::new(group.delimiter(), stream);
                new_group.set_span(group.span());
                result.push(TokenTree::Group(new_group));
            }
            token => result.push(token.clone()),
        }

        index += 1;
    }

    result
}

// `let __ret : TReturn = {` at `index`: the tokens of TReturn and the index of the body group. The
// body is the brace group after `=` which `;` follows: a `=` inside TReturn
// (`Box<dyn Iterator<Item = T>>`) is not followed by a group.
fn read_let_ret(tokens: &[TokenTree], index: usize) -> Option<(Vec<TokenTree>, usize)> {
    if !is_ident(tokens.get(index)?, "let")
        || !is_ident(tokens.get(index + 1)?, "__ret")
        || !is_punct(tokens.get(index + 2)?, ':')
    {
        return None;
    }

    let mut position = index + 3;

    while position + 2 < tokens.len() {
        if is_punct(&tokens[position], '=') {
            if let TokenTree::Group(group) = &tokens[position + 1] {
                if group.delimiter() == Delimiter::Brace && is_punct(&tokens[position + 2], ';') {
                    let return_type = tokens[index + 3..position].to_vec();
                    return Some((return_type, position + 1));
                }
            }
        }

        position += 1;
    }

    None
}

fn is_ident(token: &TokenTree, name: &str) -> bool {
    match token {
        TokenTree::Ident(ident) => ident == name,
        _ => false,
    }
}

fn is_punct(token: &TokenTree, ch: char) -> bool {
    match token {
        TokenTree::Punct(punct) => punct.as_char() == ch,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    fn transform(src: &str) -> String {
        super::transform(proc_macro2::TokenStream::from_str(src).unwrap()).to_string()
    }

    fn normalize(src: &str) -> String {
        proc_macro2::TokenStream::from_str(src).unwrap().to_string()
    }

    const INJECTION: &str = r#"
        let my_telemetry_ctx = my_grpc_extensions::get_telemetry(
            &request.metadata(),
            request.remote_addr(),
            "get_user"
        );
        let my_telemetry = my_telemetry_ctx.get_ctx();
    "#;

    const ANSWER: &str = "__my_telemetry_process_no = Some(my_telemetry.clone());";

    fn wrapped(return_type: &str, body: &str) -> String {
        format!(
            r#"
            let mut __my_telemetry_process_no = None;
            let __my_telemetry_result: {return_type} = async {{ {body} }}.await;
            match &__my_telemetry_process_no {{
                Some(__my_telemetry_ctx) => my_grpc_extensions::answer_process_no(__my_telemetry_ctx, __my_telemetry_result),
                None => __my_telemetry_result,
            }}
            "#
        )
    }

    // What `#[tonic::async_trait]` hands the attribute
    #[test]
    fn the_body_of_an_async_trait_method_is_wrapped() {
        let src = r#"
            fn get_user<'life0, 'async_trait>(&'life0 self, request: tonic::Request<GetUserRequest>)
                -> ::core::pin::Pin<Box<dyn ::core::future::Future<Output = Result<tonic::Response<User>, tonic::Status>> + ::core::marker::Send + 'async_trait>>
                where 'life0: 'async_trait, Self: 'async_trait
            {
                Box::pin(async move {
                    if let ::core::option::Option::Some(__ret) = ::core::option::Option::None::<Result<tonic::Response<User>, tonic::Status>> {
                        #[allow(unreachable_code)]
                        return __ret;
                    }
                    let __self = self;
                    let request = request;
                    let __ret: Result<tonic::Response<User>, tonic::Status> = {
                        let request = request.into_inner();
                        let user = __self.get(request.id, my_telemetry).await?;
                        Ok(tonic::Response::new(user))
                    };
                    #[allow(unreachable_code)]
                    __ret
                })
            }
        "#;

        let body = format!(
            r#"{INJECTION} {ANSWER}
            let request = request.into_inner();
            let user = __self.get(request.id, my_telemetry).await?;
            Ok(tonic::Response::new(user))"#
        );

        let expected = format!(
            r#"
            fn get_user<'life0, 'async_trait>(&'life0 self, request: tonic::Request<GetUserRequest>)
                -> ::core::pin::Pin<Box<dyn ::core::future::Future<Output = Result<tonic::Response<User>, tonic::Status>> + ::core::marker::Send + 'async_trait>>
                where 'life0: 'async_trait, Self: 'async_trait
            {{
                Box::pin(async move {{
                    if let ::core::option::Option::Some(__ret) = ::core::option::Option::None::<Result<tonic::Response<User>, tonic::Status>> {{
                        #[allow(unreachable_code)]
                        return __ret;
                    }}
                    let __self = self;
                    let request = request;
                    let __ret: Result<tonic::Response<User>, tonic::Status> = {{ {} }};
                    #[allow(unreachable_code)]
                    __ret
                }})
            }}
            "#,
            wrapped("Result<tonic::Response<User>, tonic::Status>", &body)
        );

        assert_eq!(normalize(&expected), transform(src));
    }

    #[test]
    fn a_return_type_with_an_equals_sign_is_read_whole() {
        let src = r#"
            fn get_user(&self, request: tonic::Request<GetUserRequest>) -> Pin<Box<dyn Future<Output = R>>> {
                Box::pin(async move {
                    let __ret: Result<tonic::Response<Box<dyn Iterator<Item = u8>>>, tonic::Status> = {
                        let request = request.into_inner();
                        todo!()
                    };
                    __ret
                })
            }
        "#;

        let result = transform(src);

        assert!(result.contains(&normalize(
            "let __my_telemetry_result: Result<tonic::Response<Box<dyn Iterator<Item = u8>>>, tonic::Status> = async"
        )), "{result}");
    }

    #[test]
    fn the_body_of_a_plain_async_fn_is_wrapped() {
        let src = r#"
            pub async fn get_user(&self, request: tonic::Request<GetUserRequest>) -> Result<tonic::Response<User>, tonic::Status>
            where Self: Sized
            {
                let request = request.into_inner();
                Ok(tonic::Response::new(User::default()))
            }
        "#;

        let body = format!(
            r#"{INJECTION} {ANSWER}
            let request = request.into_inner();
            Ok(tonic::Response::new(User::default()))"#
        );

        let expected = format!(
            r#"
            pub async fn get_user(&self, request: tonic::Request<GetUserRequest>) -> Result<tonic::Response<User>, tonic::Status>
            where Self: Sized
            {{ {} }}
            "#,
            wrapped("Result<tonic::Response<User>, tonic::Status>", &body)
        );

        assert_eq!(normalize(&expected), transform(src));
    }

    // Neither shape: the context only, as before
    #[test]
    fn any_other_fn_only_gets_the_context() {
        let src = r#"
            fn get_user(&self, request: tonic::Request<GetUserRequest>) -> impl Future<Output = ()> {
                let request = request.into_inner();
                async {}
            }
        "#;

        let expected = format!(
            r#"
            fn get_user(&self, request: tonic::Request<GetUserRequest>) -> impl Future<Output = ()> {{
                {INJECTION}
                let request = request.into_inner();
                async {{}}
            }}
            "#
        );

        assert_eq!(normalize(&expected), transform(src));
    }

    #[test]
    #[should_panic(expected = "Could not find 'let request = request.into_inner()' in fn body")]
    fn a_body_without_into_inner_is_refused() {
        transform(
            r#"
            async fn get_user(&self, request: tonic::Request<GetUserRequest>) -> Result<tonic::Response<User>, tonic::Status> {
                todo!()
            }
            "#,
        );
    }
}
