use my_telemetry::{MyTelemetryContext, PROCESS_NO_HEADER};
use tonic::service::Interceptor;

pub struct GrpcClientInterceptor {
    ctx: MyTelemetryContext,
}

impl GrpcClientInterceptor {
    pub fn new(ctx: MyTelemetryContext) -> Self {
        Self { ctx }
    }

    pub fn to_string(&self) -> Option<String> {
        match &self.ctx {
            MyTelemetryContext::Single(process_id) => Some(process_id.to_string()),
            MyTelemetryContext::Multiple(ids) => {
                let mut result = String::new();
                let mut index = 0;
                for id in ids {
                    if index > 0 {
                        result.push(',')
                    }

                    result.push_str(&id.to_string());

                    index += 1;
                }

                Some(result)
            }
            MyTelemetryContext::Empty => None,
        }
    }
}

impl Interceptor for GrpcClientInterceptor {
    fn call(
        &mut self,
        mut request: tonic::Request<()>,
    ) -> Result<tonic::Request<()>, tonic::Status> {
        if let Some(process_id) = self.to_string() {
            if let Ok(process_id) = process_id.parse() {
                request.metadata_mut().insert("process-id", process_id);
            }
        }

        // Read as the request goes, not as the interceptor is made: the events the caller has
        // numbered since - and each retry - are in it
        if let Some(process_no) = self.ctx.get_process_no_header() {
            if let Ok(process_no) = process_no.parse() {
                request.metadata_mut().insert(PROCESS_NO_HEADER, process_no);
            }
        }

        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The counters are kept by the whole process: each test has processes of its own
    const PROCESS: i64 = 1_700_000_000_200_001;
    const NOTHING_TAKEN: i64 = 1_700_000_000_200_002;

    fn call(interceptor: &mut GrpcClientInterceptor) -> (Option<String>, Option<String>) {
        let request = interceptor.call(tonic::Request::new(())).unwrap();

        let get = |key: &str| {
            request
                .metadata()
                .get(key)
                .map(|value| value.to_str().unwrap().to_string())
        };

        (get("process-id"), get(PROCESS_NO_HEADER))
    }

    #[test]
    fn the_last_numbers_go_beside_the_process_id_as_of_the_call() {
        let ctx = MyTelemetryContext::Single(PROCESS);
        let mut interceptor = GrpcClientInterceptor::new(ctx.clone());

        ctx.take_event_numbers();
        ctx.take_event_numbers();

        assert_eq!(
            (Some(PROCESS.to_string()), Some(format!("{}:2", PROCESS))),
            call(&mut interceptor)
        );

        // A retry goes through the interceptor again
        ctx.take_event_numbers();

        assert_eq!(
            (Some(PROCESS.to_string()), Some(format!("{}:3", PROCESS))),
            call(&mut interceptor)
        );
    }

    #[test]
    fn no_numbers_are_sent_without_one_taken() {
        let mut interceptor = GrpcClientInterceptor::new(MyTelemetryContext::Single(NOTHING_TAKEN));
        assert_eq!(
            (Some(NOTHING_TAKEN.to_string()), None),
            call(&mut interceptor)
        );

        let mut interceptor = GrpcClientInterceptor::new(MyTelemetryContext::Empty);
        assert_eq!((None, None), call(&mut interceptor));
    }
}
