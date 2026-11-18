//! OpenAI Responses API provider implementation, payload conversion, and streaming.

mod parse;
mod request;
mod tool_call;

pub(crate) use parse::parse_responses_payload;
pub(crate) use request::build_standard_responses_payload;

#[cfg(test)]
mod tests;
