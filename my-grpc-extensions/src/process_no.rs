//! The numbers of the events of a process, carried through a gRPC call both ways.
//!
//! The clocks of services differ, so a trace is ordered by the number each event of a process
//! takes - see [`my_telemetry::PROCESS_NO_HEADER`]. The caller sends the last numbers of its
//! processes beside `process-id`, the server goes on from them before its request event takes a
//! number, and answers with its own last numbers, which the caller goes on from in turn.

use my_telemetry::{MyTelemetryContext, PROCESS_NO_HEADER};
use tonic::metadata::{MetadataMap, MetadataValue};

/// Answers a request with the last numbers of its processes: puts them into the
/// [`PROCESS_NO_HEADER`] metadata of the response - or of the error status, so that a failed call
/// returns them too. Nothing is put for a context which names no process or has taken no number.
///
/// The numbers are the ones taken by the time the handler returns: a streamed response takes this
/// from the handler, and what the events of its stream take later can no longer be answered - the
/// headers are gone by then.
pub fn answer_process_no<T>(
    ctx: &MyTelemetryContext,
    result: Result<tonic::Response<T>, tonic::Status>,
) -> Result<tonic::Response<T>, tonic::Status> {
    let Some(value) = ctx.get_process_no_header() else {
        return result;
    };

    let Ok(value) = MetadataValue::try_from(value) else {
        return result;
    };

    match result {
        Ok(mut response) => {
            response.metadata_mut().insert(PROCESS_NO_HEADER, value);
            Ok(response)
        }
        Err(mut status) => {
            status.metadata_mut().insert(PROCESS_NO_HEADER, value);
            Err(status)
        }
    }
}

/// Goes on from the numbers a call is answered with - the [`PROCESS_NO_HEADER`] metadata of the
/// response or of the error status - so the events the caller takes next number after the ones of
/// the server. For a streamed response these are the numbers of its headers.
pub fn go_on_from_process_no<T>(result: &Result<tonic::Response<T>, tonic::Status>) {
    let metadata = match result {
        Ok(response) => response.metadata(),
        Err(status) => status.metadata(),
    };

    go_on_from_metadata(metadata);
}

/// A value which is not text is skipped. Every value is gone on from - counters only move forward,
/// so it is the same as going on from the highest.
pub(crate) fn go_on_from_metadata(metadata: &MetadataMap) {
    for value in metadata.get_all(PROCESS_NO_HEADER) {
        if let Ok(value) = value.to_str() {
            MyTelemetryContext::go_on_from_process_no_header(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The counters are kept by the whole process: each test has processes of its own
    const ANSWERED: i64 = 1_700_000_000_100_001;
    const FAILED: i64 = 1_700_000_000_100_002;
    const NOTHING_TAKEN: i64 = 1_700_000_000_100_003;
    const GONE_ON: i64 = 1_700_000_000_100_004;
    const GONE_ON_FAILED: i64 = 1_700_000_000_100_005;
    const MULTIPLE_A: i64 = 1_700_000_000_100_006;
    const MULTIPLE_B: i64 = 1_700_000_000_100_007;

    fn header<T>(result: &Result<tonic::Response<T>, tonic::Status>) -> Option<String> {
        let metadata = match result {
            Ok(response) => response.metadata(),
            Err(status) => status.metadata(),
        };

        metadata
            .get(PROCESS_NO_HEADER)
            .map(|value| value.to_str().unwrap().to_string())
    }

    fn take(process_id: i64) -> u64 {
        MyTelemetryContext::Single(process_id)
            .take_event_numbers()
            .get(process_id)
    }

    #[test]
    fn a_response_is_answered_with_the_last_numbers() {
        let ctx = MyTelemetryContext::Single(ANSWERED);
        ctx.take_event_numbers();
        ctx.take_event_numbers();

        let result = answer_process_no(&ctx, Ok(tonic::Response::new(())));

        assert_eq!(Some(format!("{}:2", ANSWERED)), header(&result));
    }

    #[test]
    fn an_error_status_is_answered_with_the_last_numbers() {
        let ctx = MyTelemetryContext::Single(FAILED);
        ctx.take_event_numbers();

        let result: Result<tonic::Response<()>, _> =
            answer_process_no(&ctx, Err(tonic::Status::not_found("no user")));

        let status = result.as_ref().unwrap_err();
        assert_eq!(tonic::Code::NotFound, status.code());
        assert_eq!("no user", status.message());
        assert_eq!(Some(format!("{}:1", FAILED)), header(&result));
    }

    #[test]
    fn a_multiple_context_answers_each_process() {
        let ctx = MyTelemetryContext::Multiple(vec![MULTIPLE_A, MULTIPLE_B]);
        take(MULTIPLE_A);
        ctx.take_event_numbers();

        let result = answer_process_no(&ctx, Ok(tonic::Response::new(())));

        assert_eq!(
            Some(format!("{}:2,{}:1", MULTIPLE_A, MULTIPLE_B)),
            header(&result)
        );
    }

    #[test]
    fn nothing_is_answered_without_a_number() {
        let empty = answer_process_no(&MyTelemetryContext::Empty, Ok(tonic::Response::new(())));
        assert_eq!(None, header(&empty));

        let ctx = MyTelemetryContext::Single(NOTHING_TAKEN);
        let nothing_taken = answer_process_no(&ctx, Ok(tonic::Response::new(())));
        assert_eq!(None, header(&nothing_taken));
    }

    #[test]
    fn the_caller_goes_on_from_the_numbers_of_a_response() {
        let mut response = tonic::Response::new(());
        response.metadata_mut().insert(
            PROCESS_NO_HEADER,
            format!("{}:10", GONE_ON).parse().unwrap(),
        );

        go_on_from_process_no(&Ok(response));

        assert_eq!(11, take(GONE_ON));
    }

    #[test]
    fn the_caller_goes_on_from_the_numbers_of_an_error_status() {
        let mut status = tonic::Status::unavailable("down");
        status.metadata_mut().insert(
            PROCESS_NO_HEADER,
            format!("{}:20", GONE_ON_FAILED).parse().unwrap(),
        );

        go_on_from_process_no::<()>(&Err(status));

        assert_eq!(21, take(GONE_ON_FAILED));
    }
}
