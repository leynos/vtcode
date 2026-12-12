//! One bounded HTTP/protobuf client per signal. The caller owns batching and
//! supplies the complete signal URL and the resolved OTLP header string.

use std::collections::hash_map::RandomState;
use std::error::Error;
use std::fmt;
use std::hash::BuildHasher;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Result, anyhow, bail, ensure};
use opentelemetry_proto::tonic::collector::{logs, metrics, trace};
use prost::{Message, bytes::Bytes};
use reqwest::header::{ACCEPT, CONTENT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use reqwest::{Client, Response, StatusCode};
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout_at};
use url::{Host, Url};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_BYTES: usize = 8192;
const MAX_ATTEMPTS: u32 = 3;
const PROTOBUF: &str = "application/x-protobuf";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// The expected response schema for a dedicated OTLP connection.
pub enum Signal {
    /// Interaction and operation spans.
    Traces,
    /// Aggregated measurements.
    Metrics,
    /// Projected lifecycle records.
    Logs,
}

impl Signal {
    fn rejected(self, body: &[u8]) -> Result<u64> {
        let count = match self {
            Self::Traces => trace::v1::ExportTraceServiceResponse::decode(body)
                .map(|reply| reply.partial_success.map_or(0, |partial| partial.rejected_spans)),
            Self::Metrics => metrics::v1::ExportMetricsServiceResponse::decode(body)
                .map(|reply| reply.partial_success.map_or(0, |partial| partial.rejected_data_points)),
            Self::Logs => logs::v1::ExportLogsServiceResponse::decode(body)
                .map(|reply| reply.partial_success.map_or(0, |partial| partial.rejected_log_records)),
        }
        .map_err(|_error| anyhow!("invalid OTLP protobuf response"))?;
        u64::try_from(count).map_err(|_error| anyhow!("invalid OTLP rejection count"))
    }
}

/// A bounded client pinned to one resolved destination.
pub struct Transport {
    signal: Signal,
    client: Client,
    endpoint: Url,
    headers: HeaderMap,
    timeout: Duration,
    in_flight: Semaphore,
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field("signal", &self.signal)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl Transport {
    /// Send a single synthetic record, without using runtime data.
    pub async fn probe(&self) -> Result<()> {
        ensure!(self.send(crate::probe::encode(self.signal)).await? == 0, "test record rejected");
        Ok(())
    }

    /// No discovery, proxy, native trust-store lookup or automatic retries.
    /// Enable reqwest's rustls-tls-webpki-roots feature alongside workspace features.
    pub fn new(signal: Signal, endpoint: &str, headers: Option<&str>, timeout: Duration) -> Result<Self> {
        ensure!(!timeout.is_zero() && timeout <= Duration::from_secs(1), "invalid OTLP timeout");
        let endpoint = parse_endpoint(endpoint)?;
        let headers = parse_headers(headers.unwrap_or_default())?;
        let mut builder = Client::builder()
            .use_rustls_tls()
            .tls_built_in_root_certs(false)
            .tls_built_in_webpki_certs(true)
            .no_proxy()
            .no_hickory_dns()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .http1_only()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .pool_max_idle_per_host(1)
            .timeout(timeout);
        // Never resolve the plaintext exception through DNS or a hosts file.
        if endpoint.domain() == Some("localhost") {
            builder = builder.resolve("localhost", SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
        }
        let client = builder.build().map_err(|_error| anyhow!("OTLP client initialization failed"))?;
        Ok(Self {
            signal,
            client,
            endpoint,
            headers,
            timeout,
            in_flight: Semaphore::new(1),
        })
    }

    /// Send one encoded batch. The queue bounds record count, and this boundary
    /// independently bounds wire bytes. Dropping the future cancels retries.
    pub async fn send(&self, request: Vec<u8>) -> Result<u64> {
        ensure!(!request.is_empty() && request.len() <= MAX_REQUEST, "invalid OTLP request size");
        let _permit = self
            .in_flight
            .try_acquire()
            .map_err(|_error| anyhow!("OTLP export already in progress"))?;
        let deadline = Instant::now() + self.timeout;
        let body = Bytes::from(request);
        timeout_at(deadline, self.export(body, deadline))
            .await
            .map_err(|_error| anyhow!("OTLP export deadline exceeded"))?
    }

    async fn export(&self, body: Bytes, deadline: Instant) -> Result<u64> {
        let mut attempt = 0;
        loop {
            ensure!(Instant::now() < deadline, "OTLP export deadline exceeded");
            let result = self
                .client
                .post(self.endpoint.clone())
                .headers(self.headers.clone())
                .body(body.clone())
                .send()
                .await;
            let hint = match result {
                Ok(response) if response.status() == StatusCode::OK => {
                    let bytes = read_reply(response).await?;
                    return self.signal.rejected(&bytes);
                }
                Ok(response) => retry_hint(&response)?,
                Err(error) if transient_io(&error) => Duration::ZERO,
                Err(_) => bail!("OTLP request failed"),
            };
            ensure!(attempt + 1 < MAX_ATTEMPTS, "OTLP retry limit reached");
            let base = 25_u64 << attempt;
            let jitter = RandomState::new().hash_one(attempt) % base;
            let delay = hint.max(Duration::from_millis(base + jitter));
            ensure!(delay < deadline.saturating_duration_since(Instant::now()), "OTLP retry exceeds deadline");
            sleep(delay).await;
            attempt += 1;
        }
    }
}

fn parse_endpoint(raw: &str) -> Result<Url> {
    // Reject ambiguous spellings before URL normalization removes evidence
    // of userinfo, whitespace or an absent authority.
    let invalid = || anyhow!("invalid OTLP endpoint");
    let (scheme, rest) = raw.split_once("://").ok_or_else(invalid)?;
    let authority = rest.split('/').next().ok_or_else(invalid)?;
    ensure!(
        raw.len() <= 8192
            && (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !authority.is_empty()
            && !authority.ends_with(':')
            && !authority.contains(['@', '%'])
            && !raw.contains(['?', '#', '\\'])
            && !raw.contains(|ch: char| ch.is_control() || ch.is_whitespace()),
        "invalid OTLP endpoint"
    );
    let url = Url::parse(raw).map_err(|_error| invalid())?;
    let loopback = match url.host().ok_or_else(invalid)? {
        Host::Ipv4(ip) => {
            ip.is_loopback() && authority.split(':').next().and_then(|s| s.parse::<Ipv4Addr>().ok()) == Some(ip)
        }
        Host::Ipv6(ip) => ip.is_loopback(),
        Host::Domain(name) => name == "localhost",
    };
    ensure!(
        url.port() != Some(0) && (url.scheme() == "https" || loopback),
        "OTLP requires HTTPS or loopback HTTP"
    );
    Ok(url)
}

fn parse_headers(raw: &str) -> Result<HeaderMap> {
    ensure!(raw.len() <= MAX_HEADER_BYTES && !raw.contains(char::is_control), "invalid OTLP headers");
    let mut headers = HeaderMap::new();
    if !raw.is_empty() {
        for item in raw.split(',') {
            ensure!(headers.len() < MAX_HEADERS, "too many OTLP headers");
            let (key, value) = item.split_once('=').ok_or_else(|| anyhow!("invalid OTLP header"))?;
            let name =
                HeaderName::from_bytes(key.trim().as_bytes()).map_err(|_error| anyhow!("invalid OTLP header name"))?;
            let key = name.as_str();
            ensure!(
                !headers.contains_key(&name)
                    && !key.starts_with("proxy-")
                    && !key.starts_with("content-")
                    && !matches!(
                        key,
                        "host"
                            | "connection"
                            | "keep-alive"
                            | "te"
                            | "trailer"
                            | "transfer-encoding"
                            | "upgrade"
                            | "expect"
                            | "accept"
                            | "accept-encoding"
                            | "traceparent"
                            | "tracestate"
                            | "baggage"
                    ),
                "duplicate or reserved OTLP header"
            );
            let mut value = decode_header(value.trim())?;
            value.set_sensitive(true);
            let _previous = headers.insert(name, value);
        }
    }
    let _previous = headers.insert(CONTENT_TYPE, HeaderValue::from_static(PROTOBUF));
    let _previous = headers.insert(ACCEPT, HeaderValue::from_static(PROTOBUF));
    Ok(headers)
}

// OTLP header values use percent escapes. A literal '+' is not a space.
fn decode_header(raw: &str) -> Result<HeaderValue> {
    let mut bytes = raw.bytes();
    let mut decoded = Vec::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let mut digit = || {
                bytes
                    .next()
                    .and_then(|b| char::from(b).to_digit(16))
                    .ok_or_else(|| anyhow!("invalid OTLP header escape"))
            };
            u8::try_from(digit()? * 16 + digit()?).map_err(|_error| anyhow!("invalid OTLP header escape"))?
        } else {
            byte
        };
        ensure!(!byte.is_ascii_control(), "invalid OTLP header value");
        decoded.push(byte);
    }
    HeaderValue::from_bytes(&decoded).map_err(|_error| anyhow!("invalid OTLP header value"))
}

fn transient_io(error: &reqwest::Error) -> bool {
    // A connect error alone may be a permanent TLS verification failure.
    let mut cause = error.source();
    while let Some(source) = cause {
        if let Some(io) = source.downcast_ref::<std::io::Error>() {
            return matches!(
                io.kind(),
                ErrorKind::ConnectionRefused
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
            );
        }
        cause = source.source();
    }
    false
}

fn retry_hint(response: &Response) -> Result<Duration> {
    ensure!(matches!(response.status().as_u16(), 429 | 502 | 503 | 504), "OTLP collector rejected request");
    let mut hints = response.headers().get_all(RETRY_AFTER).iter();
    let Some(value) = hints.next() else {
        return Ok(Duration::ZERO);
    };
    ensure!(hints.next().is_none(), "ambiguous OTLP retry delay");
    // A positive whole second cannot fit in the remaining budget. Never
    // guess an earlier retry for an unrecognized or date-based hint.
    value
        .to_str()
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_secs)
        .ok_or_else(|| anyhow!("unsupported OTLP retry delay"))
}

async fn read_reply(mut response: Response) -> Result<Vec<u8>> {
    let media_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next());
    ensure!(
        media_type.is_some_and(|value| value.trim().eq_ignore_ascii_case(PROTOBUF))
            && !response.headers().contains_key(CONTENT_ENCODING),
        "unexpected OTLP response encoding"
    );
    ensure!(response.content_length().is_none_or(|size| size <= MAX_RESPONSE as u64), "OTLP reply too large");
    let mut body = Vec::with_capacity(MAX_RESPONSE);
    while let Some(chunk) = response.chunk().await.map_err(|_error| anyhow!("incomplete OTLP reply"))? {
        ensure!(chunk.len() <= MAX_RESPONSE - body.len(), "OTLP reply too large");
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    const LIMIT: Duration = Duration::from_secs(1);
    // A single empty resource group has the same wire encoding in all three requests.
    const REQUEST: &[u8] = &[0x0a, 0];

    fn reply(status: u16, extra: &str, body: &[u8]) -> Vec<u8> {
        let head = format!(
            "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Type: {PROTOBUF}\r\nContent-Length: {}\r\n{extra}\r\n",
            body.len()
        );
        [head.as_bytes(), body].concat()
    }

    async fn check_request(socket: &mut TcpStream) {
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            assert!(request.len() < 4096);
            request.push(socket.read_u8().await.unwrap());
        }
        let head = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(head.starts_with("post /secret-path http/1.1\r\n"));
        assert!(head.contains("content-type: application/x-protobuf\r\n"));
        assert!(head.contains("authorization: bearer secret+token,tail\r\n"));
        let mut body = [0; REQUEST.len()];
        assert_eq!(socket.read_exact(&mut body).await.unwrap(), body.len());
        assert_eq!(body, REQUEST);
    }

    // Drive both sides in a single task. Any extra attempt fails immediately,
    // and no background server survives the assertion or deadline.
    async fn exchange(signal: Signal, replies: Vec<Vec<u8>>, budget: Duration) -> Result<u64> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let endpoint = format!("http://localhost:{}/secret-path", listener.local_addr().unwrap().port());
        let client =
            Transport::new(signal, &endpoint, Some("authorization=Bearer%20secret+token%2Ctail"), budget).unwrap();
        assert!(!format!("{client:?}").contains("secret"));
        let mut replies = replies.into_iter();
        let server = async {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let response = replies.next().expect("unexpected OTLP retry or redirect");
                check_request(&mut socket).await;
                if response.is_empty() {
                    std::future::pending::<()>().await;
                }
                socket.write_all(&response).await.unwrap();
            }
        };
        let result = tokio::select! {
            result = client.send(REQUEST.to_vec()) => result,
            () = server => panic!("server stopped"),
            () = sleep(Duration::from_secs(2)) => panic!("export outlived its deadline"),
        };
        assert_eq!(replies.len(), 0);
        if let Err(error) = &result {
            assert!(!format!("{error:?}").contains("secret"));
        }
        result
    }

    #[rstest]
    #[case(Signal::Traces, 2)]
    #[case(Signal::Metrics, 3)]
    #[case(Signal::Logs, 4)]
    #[case(Signal::Logs, 0)]
    #[case(Signal::Traces, -1)]
    #[tokio::test]
    async fn typed_partial_success_is_terminal(#[case] signal: Signal, #[case] count: i64) {
        let error_message = "secret collector message".to_owned();
        let body = match signal {
            Signal::Traces => trace::v1::ExportTraceServiceResponse {
                partial_success: Some(trace::v1::ExportTracePartialSuccess { rejected_spans: count, error_message }),
            }
            .encode_to_vec(),
            Signal::Metrics => metrics::v1::ExportMetricsServiceResponse {
                partial_success: Some(metrics::v1::ExportMetricsPartialSuccess {
                    rejected_data_points: count,
                    error_message,
                }),
            }
            .encode_to_vec(),
            Signal::Logs => logs::v1::ExportLogsServiceResponse {
                partial_success: Some(logs::v1::ExportLogsPartialSuccess {
                    rejected_log_records: count,
                    error_message,
                }),
            }
            .encode_to_vec(),
        };
        let result = exchange(signal, vec![reply(200, "", &body)], LIMIT).await;
        assert_eq!(result.ok(), u64::try_from(count).ok());
    }

    #[rstest]
    #[case(429)]
    #[case(502)]
    #[case(503)]
    #[case(504)]
    #[tokio::test]
    async fn transient_status_retries_within_budget(#[case] status: u16) {
        let transient = reply(status, "Retry-After: 0\r\n", b"secret");
        let success = trace::v1::ExportTraceServiceResponse::default().encode_to_vec();
        let replies = vec![transient.clone(), transient, reply(200, "", &success)];
        assert_eq!(exchange(Signal::Traces, replies, LIMIT).await.unwrap(), 0);
    }

    #[rstest]
    #[case(307, "Location: /secret-redirect\r\n")]
    #[case(400, "")]
    #[case(401, "")]
    #[case(403, "")]
    #[case(500, "")]
    #[case(503, "Retry-After: 1\r\n")]
    #[case(503, "Retry-After: 0\r\nRetry-After: 1\r\n")]
    #[case(200, "Content-Encoding: gzip\r\n")]
    #[tokio::test]
    async fn never_replays_permanent_or_deferred_requests(#[case] status: u16, #[case] extra: &str) {
        let response = reply(status, extra, b"secret");
        assert!(exchange(Signal::Logs, vec![response], LIMIT).await.is_err());
    }

    #[tokio::test]
    async fn stops_after_two_retries() {
        let replies = vec![reply(503, "", &[]); 3];
        let error = exchange(Signal::Metrics, replies, LIMIT).await.unwrap_err();
        assert!(error.to_string().contains("retry limit"));
    }

    #[tokio::test]
    async fn silent_collector_cannot_extend_the_deadline() {
        let result =
            timeout(Duration::from_millis(750), exchange(Signal::Traces, vec![Vec::new()], Duration::from_millis(150)))
                .await
                .unwrap();
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn invalid_and_oversized_replies_are_terminal() {
        let large = vec![0; MAX_RESPONSE + 1];
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: {PROTOBUF}\r\n\r\n{:x}\r\n",
            large.len()
        );
        let chunked = [chunked.as_bytes(), &large, b"\r\n0\r\n\r\n"].concat();
        for response in [reply(200, "", &[0xff]), reply(200, "", &large), chunked] {
            assert!(exchange(Signal::Metrics, vec![response], LIMIT).await.is_err());
        }
    }

    #[rstest]
    #[case("http://collector.example")]
    #[case("http://localhost.example")]
    #[case("http://127.1")]
    #[case("http://[::2]")]
    #[case("https://user:secret@example.com")]
    #[case("https://example.com/?secret")]
    #[case("https://example.com/#secret")]
    #[case("https:///secret")]
    #[case("https://example.com:0")]
    #[case("file:///secret")]
    fn rejects_invalid_endpoints(#[case] endpoint: &str) {
        let error = Transport::new(Signal::Logs, endpoint, None, LIMIT).unwrap_err();
        assert!(!format!("{error:?}").contains("secret"));
    }

    #[rstest]
    #[case("https://collector.example/v1/traces")]
    #[case("http://127.0.0.1:4318/v1/metrics")]
    #[case("http://[::1]:4318/v1/logs")]
    fn accepts_verified_tls_or_loopback(#[case] endpoint: &str) {
        assert!(parse_endpoint(endpoint).is_ok());
    }

    #[rstest]
    #[case("Host=secret")]
    #[case("Transfer-Encoding=chunked")]
    #[case("Proxy-Authorization=secret")]
    #[case("content-length=10")]
    #[case("x-key=secret%0d%0aInjected")]
    #[case("x-key=secret\n")]
    #[case("x-key=secret%")]
    #[case("x-key=secret,X-Key=other")]
    #[case("secret")]
    fn rejects_malformed_or_reserved_headers(#[case] raw: &str) {
        let error = parse_headers(raw).unwrap_err();
        assert!(!format!("{error:?}").contains("secret"));
    }

    #[test]
    fn header_debug_omits_credentials() {
        let headers = parse_headers("authorization=Bearer%20secret,x-api-key=secret").unwrap();
        assert!(headers["authorization"].is_sensitive());
        assert!(headers["x-api-key"].is_sensitive());
        assert!(!format!("{headers:?}").contains("secret"));
    }

    #[tokio::test]
    async fn enforces_local_limits_before_sending() {
        let endpoint = "http://127.0.0.1:4318/v1/logs";
        for budget in [Duration::ZERO, Duration::from_millis(1001)] {
            assert!(Transport::new(Signal::Logs, endpoint, None, budget).is_err());
        }
        assert!(parse_headers(&"x".repeat(MAX_HEADER_BYTES + 1)).is_err());
        let client = Transport::new(Signal::Logs, endpoint, None, LIMIT).unwrap();
        for batch in [Vec::new(), vec![0; MAX_REQUEST + 1]] {
            let error = client.send(batch).await.unwrap_err();
            assert!(error.to_string().contains("request size"));
        }
        let _permit = client.in_flight.acquire().await.unwrap();
        let error = client.send(REQUEST.to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("already in progress"));
    }
}
