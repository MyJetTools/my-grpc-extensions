use std::error::Error;

use crate::GrpcReadError;

/// Decides which failed call is made once more.
#[derive(Clone, Copy)]
pub(crate) struct RetryPolicy {
    // The first attempt counts too: 0 and 1 are both a single one
    max_attempts_amount: usize,
    idempotent: bool,
}

impl RetryPolicy {
    pub fn new(max_attempts_amount: usize) -> Self {
        Self {
            max_attempts_amount,
            idempotent: false,
        }
    }

    /// The call may run twice, so it is repeated even if the server may have run it already.
    pub fn idempotent(self) -> Self {
        Self {
            idempotent: true,
            ..self
        }
    }

    pub fn has_to_repeat(&self, attempts_made: usize, err: &GrpcReadError) -> bool {
        if attempts_made >= self.max_attempts_amount {
            return false;
        }

        match CallFailure::new(err) {
            CallFailure::Connection => true,
            CallFailure::NoAnswer => self.idempotent,
            CallFailure::Answer => false,
        }
    }
}

#[derive(Debug, PartialEq)]
enum CallFailure {
    /// The connection could not be opened, or it broke - or the server says it can not serve now.
    Connection,
    /// The server got the call, and what has become of it is not known: no answer came in time, or
    /// the handler broke half-way.
    NoAnswer,
    /// The server has answered. The same request gets the same answer.
    Answer,
}

impl CallFailure {
    fn new(err: &GrpcReadError) -> Self {
        let status = match err {
            // Nothing has been sent: the connect failed, or the url or the ssh tunnel did.
            GrpcReadError::TransportError(_) | GrpcReadError::Other(_) => return Self::Connection,
            GrpcReadError::Timeout => return Self::NoAnswer,
            GrpcReadError::TonicStatus(status) => status,
        };

        if status.code() == tonic::Code::Unavailable {
            return Self::Connection;
        }

        // The code does not tell a broken connection from an answer: tonic makes `Unknown`,
        // `Cancelled` or `Internal` of it. The source does: a status which tonic has made of an
        // error keeps that error, a status which the server has sent has none.
        match status.source() {
            Some(source) if is_reset_stream(source) => Self::NoAnswer,
            Some(_) => Self::Connection,
            // This is how `generate_server!` answers for a handler which panicked.
            None if status.code() == tonic::Code::Internal => Self::NoAnswer,
            None => Self::Answer,
        }
    }
}

// The server has dropped this very call, while the connection is alive - which is how a panic of a
// handler looks when nothing catches it.
fn is_reset_stream(err: &(dyn Error + 'static)) -> bool {
    let mut err = Some(err);

    while let Some(this) = err {
        if let Some(err) = this.downcast_ref::<h2::Error>() {
            return err.is_reset();
        }

        err = this.source();
    }

    false
}

#[cfg(test)]
mod tests {
    use tonic::{Code, Status};

    use super::*;

    fn failure_of(status: Status) -> CallFailure {
        CallFailure::new(&GrpcReadError::TonicStatus(status))
    }

    #[test]
    fn an_answer_of_the_server_is_not_repeated() {
        for code in [
            Code::InvalidArgument,
            Code::NotFound,
            Code::PermissionDenied,
            Code::FailedPrecondition,
            Code::AlreadyExists,
            Code::ResourceExhausted,
            Code::DeadlineExceeded,
            Code::Cancelled,
            Code::Unknown,
        ] {
            let err = GrpcReadError::TonicStatus(Status::new(code, "answer"));

            assert_eq!(CallFailure::new(&err), CallFailure::Answer, "{code:?}");
            assert!(!RetryPolicy::new(3).idempotent().has_to_repeat(1, &err));
        }
    }

    // The very codes the server can answer with as well
    #[test]
    fn a_status_made_of_a_broken_connection_is_not_an_answer() {
        let broken = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        let status = Status::from_error(Box::new(broken));

        assert_eq!(status.code(), Code::Unknown);
        assert_eq!(failure_of(status), CallFailure::Connection);
        assert_eq!(
            failure_of(Status::unavailable("starting up")),
            CallFailure::Connection
        );
    }

    #[test]
    fn a_call_which_may_have_run_is_repeated_only_if_it_is_idempotent() {
        for err in [
            GrpcReadError::Timeout,
            GrpcReadError::TonicStatus(Status::internal("handler panicked")),
        ] {
            assert!(!RetryPolicy::new(3).has_to_repeat(1, &err), "{err:?}");
            assert!(
                RetryPolicy::new(3).idempotent().has_to_repeat(1, &err),
                "{err:?}"
            );
        }
    }

    #[test]
    fn the_first_attempt_counts() {
        let err = GrpcReadError::TonicStatus(Status::unavailable("starting up"));

        let attempts = |max_attempts_amount| {
            let policy = RetryPolicy::new(max_attempts_amount);
            (1..)
                .find(|made| !policy.has_to_repeat(*made, &err))
                .unwrap()
        };

        assert_eq!([0, 1, 2, 3].map(attempts), [1, 1, 2, 3]);
    }
}
