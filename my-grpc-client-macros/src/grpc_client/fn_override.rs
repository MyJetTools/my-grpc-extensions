use std::collections::HashMap;

use types_reader::TokensObject;

// What is `None` is taken from the parameters of the client
pub struct FnOverride<'s> {
    pub retries: Option<usize>,
    pub idempotent: Option<bool>,
    pub token_stream: &'s TokensObject,
}

impl<'s> FnOverride<'s> {
    pub fn new(params: &'s TokensObject) -> Result<HashMap<String, Self>, syn::Error> {
        let overrides = params.try_get_named_param("overrides");

        if overrides.is_none() {
            return Ok(HashMap::new());
        }

        let overrides = overrides.unwrap().unwrap_as_vec()?;

        let mut result = HashMap::new();

        for item in overrides.iter() {
            item.check_for_unknown_params(&["fn_name", "retries", "idempotent"])?;

            let name: String = item.get_named_param("fn_name")?.try_into()?;

            let retries = match item.try_get_named_param("retries") {
                Some(retries) => Some(retries.try_into()?),
                None => None,
            };

            let idempotent = match item.try_get_named_param("idempotent") {
                Some(idempotent) => Some(idempotent.try_into()?),
                None => None,
            };

            if retries.is_none() && idempotent.is_none() {
                return Err(item.throw_error_at_param_token(
                    "An override has to set `retries` or `idempotent`",
                ));
            }

            result.insert(
                name,
                FnOverride {
                    retries,
                    idempotent,
                    token_stream: item,
                },
            );
        }

        if result.len() == 0 {
            return Err(params.throw_error_at_param_token("Overrides list can not be empty. Just remove field if you do not want to override any function"));
        }

        Ok(result)
    }
}
