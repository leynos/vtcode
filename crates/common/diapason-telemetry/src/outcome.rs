//! Closed outcome vocabulary shared by the trace and metric owners.
use diapason_exec_events::ThreadCompletionSubtype;
use opentelemetry::trace::Status;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    #[default]
    Success,
    Failure,
    Cancelled,
    Abandoned,
}

impl Outcome {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Cancelled => "cancelled",
            Self::Abandoned => "abandoned",
        }
    }

    pub(crate) fn status(self) -> Status {
        match self {
            Self::Success => Status::Ok,
            Self::Failure => Status::error(""),
            Self::Cancelled | Self::Abandoned => Status::Unset,
        }
    }

    pub(crate) fn terminal(self, subtype: ThreadCompletionSubtype) -> Self {
        match subtype {
            ThreadCompletionSubtype::Success => self,
            ThreadCompletionSubtype::Cancelled if self != Self::Failure => Self::Cancelled,
            _ => Self::Failure,
        }
    }
}
