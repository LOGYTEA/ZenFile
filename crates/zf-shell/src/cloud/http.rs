use crate::cloud::creds::CloudError;
use serde::de::DeserializeOwned;
use std::io::Read;
use std::time::Duration;

const API_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DOWNLOAD_GLOBAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub struct HttpClient {
    agent: ureq::Agent,
}

impl HttpClient {
    pub fn new() -> Result<Self, CloudError> {
        let tls_config = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_global(Some(API_TIMEOUT))
            .timeout_connect(Some(API_TIMEOUT))
            .timeout_send_request(Some(API_TIMEOUT))
            .timeout_recv_response(Some(API_TIMEOUT))
            .tls_config(tls_config)
            .build();
        Ok(Self {
            agent: ureq::Agent::new_with_config(config),
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn get_json_limited<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        max_bytes: usize,
    ) -> Result<T, CloudError> {
        validate_headers(headers)?;
        let mut request = self.agent.get(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.call().map_err(map_ureq_error)?;
        parse_json_response(response, max_bytes)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn post_form_limited<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        form: &[(&str, &str)],
        max_bytes: usize,
    ) -> Result<T, CloudError> {
        validate_headers(headers)?;
        let mut request = self.agent.post(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .send_form(form.iter().copied())
            .map_err(map_ureq_error)?;
        parse_json_response(response, max_bytes)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn open_stream(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<ureq::Body, CloudError> {
        let (status, _, body) = self.open_stream_with_status(url, headers)?;
        classify_status(status)?;
        Ok(body)
    }

    /// Open a streaming response with only its actual status and a sanitized
    /// Content-Range value. Arbitrary response headers are never exposed.
    /// Status classification remains the caller's responsibility so no
    /// credential-bearing response detail is exposed.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn open_stream_with_status(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, Option<String>, ureq::Body), CloudError> {
        self.open_stream_with_status_with_global_timeout(url, headers, DOWNLOAD_GLOBAL_TIMEOUT)
    }

    pub(crate) fn open_stream_with_status_with_global_timeout(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        global_timeout: Duration,
    ) -> Result<(u16, Option<String>, ureq::Body), CloudError> {
        validate_headers(headers)?;
        let mut request = self.agent.get(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request
            .config()
            .timeout_global(Some(global_timeout))
            .build()
            .call()
            .map_err(map_ureq_error)?;
        let status = response.status().as_u16();
        let content_range = response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
            })
            .map(str::to_owned);
        Ok((status, content_range, response.into_body()))
    }
}

fn validate_headers(headers: &[(&str, &str)]) -> Result<(), CloudError> {
    for (name, value) in headers {
        let forbidden = |byte| matches!(byte, b'\r' | b'\n' | b'\0');
        if name.is_empty()
            || name.bytes().any(forbidden)
            || value.bytes().any(forbidden)
            || ureq::http::HeaderName::try_from(*name).is_err()
            || ureq::http::HeaderValue::from_str(value).is_err()
        {
            return Err(CloudError::Protocol("无效 HTTP 请求头".into()));
        }
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
fn classify_status(status: u16) -> Result<(), CloudError> {
    match status {
        401 | 403 => Err(CloudError::AuthExpired),
        429 => Err(CloudError::RateLimited),
        400..=599 => Err(CloudError::Protocol(format!("服务返回 HTTP {status}"))),
        _ => Ok(()),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_json_response<T: DeserializeOwned>(
    response: ureq::http::Response<ureq::Body>,
    max_bytes: usize,
) -> Result<T, CloudError> {
    classify_status(response.status().as_u16())?;
    let read_limit = max_bytes
        .checked_add(1)
        .ok_or_else(|| CloudError::Protocol("响应大小上限无效".into()))?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(read_limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| map_ureq_error(error.into()))?;
    if bytes.len() > max_bytes {
        return Err(CloudError::Protocol("响应超过大小上限".into()));
    }
    serde_json::from_slice(&bytes).map_err(|_| CloudError::Protocol("无效 JSON 响应".into()))
}

fn map_ureq_error(error: ureq::Error) -> CloudError {
    let category = match &error {
        ureq::Error::BadUri(_) => return CloudError::Protocol("无效请求 URL".into()),
        ureq::Error::Http(_) => return CloudError::Protocol("无效 HTTP 请求".into()),
        ureq::Error::BodyExceedsLimit(_) => return CloudError::Protocol("响应超过大小上限".into()),
        ureq::Error::Json(_) => return CloudError::Protocol("无效 JSON 响应".into()),
        ureq::Error::Timeout(_) => "network timeout",
        ureq::Error::HostNotFound => "network host not found",
        ureq::Error::ConnectionFailed => "network connection failed",
        ureq::Error::Tls(_) | ureq::Error::NativeTls(_) | ureq::Error::TlsRequired => {
            "network TLS error"
        }
        ureq::Error::Protocol(_) | ureq::Error::BodyStalled => "network protocol error",
        ureq::Error::Io(error) => match error.kind() {
            std::io::ErrorKind::TimedOut => "network timeout",
            std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected
            | std::io::ErrorKind::AddrNotAvailable => "network connection failed",
            std::io::ErrorKind::UnexpectedEof => "network connection closed",
            _ => "network I/O error",
        },
        ureq::Error::LargeResponseHeader(_, _) => "network response headers too large",
        ureq::Error::RedirectFailed | ureq::Error::TooManyRedirects => "network redirect failed",
        ureq::Error::Decompress(_, _) => "network response decompression failed",
        _ => "network request failed",
    };
    CloudError::Network(category.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::Value;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
    use std::thread::{self, JoinHandle};

    const MAX_TEST_HEADER_BYTES: usize = 16 * 1024;
    const MAX_TEST_BODY_BYTES: usize = 16 * 1024;

    fn read_test_request(stream: &mut TcpStream) -> (Vec<String>, Vec<u8>) {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set test read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set test write timeout");

        let mut request = Vec::new();
        let header_end = loop {
            let mut chunk = [0_u8; 1024];
            let read = stream.read(&mut chunk).expect("read test request headers");
            assert!(read > 0, "test request ended before headers");
            request.extend_from_slice(&chunk[..read]);
            assert!(
                request.len() <= MAX_TEST_HEADER_BYTES,
                "test request headers exceeded bound"
            );
            if let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&request[..header_end]).into_owned();
        let mut captured: Vec<String> = header_text
            .split("\r\n")
            .map(|line| line.to_owned())
            .collect();
        let content_length = header_text
            .split("\r\n")
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| {
                value
                    .trim()
                    .parse::<usize>()
                    .expect("valid test Content-Length")
            })
            .unwrap_or(0);
        assert!(
            content_length <= MAX_TEST_BODY_BYTES,
            "test request body exceeded bound"
        );

        let mut request_body = request[header_end..].to_vec();
        if request_body.len() < content_length {
            let mut remaining = vec![0_u8; content_length - request_body.len()];
            stream
                .read_exact(&mut remaining)
                .expect("read remaining test request body");
            request_body.extend_from_slice(&remaining);
        }
        request_body.truncate(content_length);
        captured.push(format!("BODY:{}", String::from_utf8_lossy(&request_body)));
        (captured, request_body)
    }

    fn one_shot_server(status: &str, body: &[u8]) -> (String, JoinHandle<Vec<String>>) {
        one_shot_server_with_headers(status, body, &[])
    }

    fn one_shot_server_with_headers(
        status: &str,
        body: &[u8],
        extra_headers: &[(&str, &str)],
    ) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let address = listener.local_addr().expect("read local test address");
        let status = status.to_owned();
        let body = body.to_vec();
        let extra_headers = extra_headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect::<String>();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept one test request");
            let (captured, _) = read_test_request(&mut stream);
            let response_headers = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\n{extra_headers}Connection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(response_headers.as_bytes())
                .expect("write test response headers");
            stream.write_all(&body).expect("write test response body");
            stream.flush().expect("flush test response");
            captured
        });

        (format!("http://{address}"), handle)
    }

    struct StagedServer {
        url: String,
        headers_ready: Receiver<()>,
        release_body: Sender<()>,
        body_sent: Receiver<()>,
        handle: JoinHandle<Vec<String>>,
    }

    impl StagedServer {
        fn assert_body_not_sent(&self) {
            assert!(
                matches!(self.body_sent.try_recv(), Err(TryRecvError::Empty)),
                "response body was sent before the client released it"
            );
        }

        fn finish(self) -> Vec<String> {
            self.handle.join().expect("join staged test server")
        }
    }

    fn staged_server(body: &[u8]) -> StagedServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind staged test server");
        let address = listener.local_addr().expect("read staged test address");
        let body = body.to_vec();
        let (headers_ready_tx, headers_ready) = mpsc::channel();
        let (release_body, release_body_rx) = mpsc::channel();
        let (body_sent_tx, body_sent) = mpsc::channel();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept staged test request");
            let (mut captured, _) = read_test_request(&mut stream);
            let response_headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream
                .write_all(response_headers.as_bytes())
                .expect("write staged response headers");
            stream.flush().expect("flush staged response headers");
            headers_ready_tx
                .send(())
                .expect("announce staged response headers");

            let released = matches!(release_body_rx.recv_timeout(Duration::from_secs(5)), Ok(()));
            let _ = body_sent_tx.send(());
            stream.write_all(&body).expect("write staged response body");
            stream.flush().expect("flush staged response body");
            captured.push(format!("BODY_RELEASED:{released}"));
            captured
        });

        StagedServer {
            url: format!("http://{address}"),
            headers_ready,
            release_body,
            body_sent,
            handle,
        }
    }

    fn client_with_global_timeout(timeout: Duration) -> HttpClient {
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build();
        HttpClient {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    #[derive(Debug, Deserialize)]
    struct OkResponse {
        ok: bool,
    }

    #[test]
    fn http_client_posts_form_and_parses_bounded_json() {
        let (url, server) = one_shot_server("200 OK", br#"{"ok":true}"#);
        let client = HttpClient::new().unwrap();

        let response: OkResponse = client
            .post_form_limited(&url, &[("X-Test", "yes")], &[("account", "a b")], 64)
            .unwrap();

        assert!(response.ok);
        let request = server.join().unwrap();
        assert!(request
            .iter()
            .any(|line| line.eq_ignore_ascii_case("x-test: yes")));
        assert!(request.iter().any(|line| line
            .to_ascii_lowercase()
            .starts_with("content-type: application/x-www-form-urlencoded")));
        assert_eq!(request.last().map(String::as_str), Some("BODY:account=a+b"));
    }

    #[test]
    fn http_client_gets_bounded_json() {
        let (url, server) = one_shot_server("200 OK", br#"{"ok":true}"#);
        let client = HttpClient::new().unwrap();

        let response: OkResponse = client
            .get_json_limited(&url, &[("X-Test", "yes")], 64)
            .unwrap();

        assert!(response.ok);
        let request = server.join().unwrap();
        assert!(request[0].starts_with("GET / HTTP/1.1"));
        assert!(request
            .iter()
            .any(|line| line.eq_ignore_ascii_case("x-test: yes")));
    }

    #[test]
    fn http_client_classifies_status_and_rejects_header_injection() {
        let client = HttpClient::new().unwrap();
        let (url, server) = one_shot_server("429 Too Many Requests", b"rate-limit-body");
        let result: Result<Value, _> = client.get_json_limited(&url, &[], 64);
        assert!(matches!(result, Err(CloudError::RateLimited)));
        server.join().unwrap();

        for headers in [
            [("X-Bad", "a\r\nInjected: yes")],
            [("X-Bad", "a\nInjected: yes")],
            [("X-Bad", "a\0b")],
            [("X\rBad", "yes")],
            [("", "yes")],
        ] {
            let result: Result<Value, _> = client.get_json_limited(
                "http://127.0.0.1:1/not-listening?token=do-not-leak",
                &headers,
                64,
            );
            let error = result.expect_err("invalid headers must be rejected");
            assert!(matches!(error, CloudError::Protocol(_)));
            let rendered = error.to_string();
            assert!(!rendered.contains("Injected"));
            assert!(!rendered.contains("do-not-leak"));
            assert!(!rendered.contains("127.0.0.1"));
        }
    }

    #[test]
    fn http_client_rejects_oversized_json() {
        let (url, server) = one_shot_server("200 OK", br#"{"ok":true,"padding":"too much"}"#);
        let client = HttpClient::new().unwrap();

        let result: Result<Value, _> = client.get_json_limited(&url, &[], 8);
        let error = result.expect_err("oversized JSON must be rejected");

        match error {
            CloudError::Protocol(ref message) => assert_eq!(message, "响应超过大小上限"),
            other => panic!("expected Protocol, got {other:?}"),
        }
        assert!(!error.to_string().contains("padding"));
        server.join().unwrap();
    }

    #[test]
    fn http_client_streams_response_body() {
        let (url, server) = one_shot_server("200 OK", b"stream-data");
        let client = HttpClient::new().unwrap();

        let mut reader = client.open_stream(&url, &[]).unwrap().into_reader();
        let mut first = [0_u8; 6];
        reader.read_exact(&mut first).unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();

        assert_eq!(&first, b"stream");
        assert_eq!(rest, b"-data");
        server.join().unwrap();
    }

    #[test]
    fn http_client_open_stream_exposes_only_status_and_sanitized_content_range() {
        let (url, server) = one_shot_server_with_headers(
            "206 Partial Content",
            b"range-data",
            &[
                ("Content-Range", " bytes 1-9/10 "),
                ("X-Secret", "do-not-expose"),
            ],
        );
        let client = HttpClient::new().unwrap();

        let (status, content_range, body) = client
            .open_stream_with_status(&url, &[("Range", "bytes=1-")])
            .unwrap();
        let mut reader = body.into_reader();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();

        assert_eq!(status, 206);
        assert_eq!(content_range.as_deref(), Some("bytes 1-9/10"));
        assert_eq!(bytes, b"range-data");
        let request = server.join().unwrap();
        assert!(request
            .iter()
            .any(|line| line.eq_ignore_ascii_case("range: bytes=1-")));
    }

    #[test]
    fn http_client_open_stream_returns_before_staged_body_is_sent() {
        let server = staged_server(b"stream-data");
        let client = HttpClient::new().unwrap();

        let mut reader = client.open_stream(&server.url, &[]).unwrap().into_reader();
        server
            .headers_ready
            .recv_timeout(Duration::from_secs(5))
            .expect("receive staged response headers");
        server.assert_body_not_sent();

        server.release_body.send(()).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();

        assert_eq!(bytes, b"stream-data");
        let request = server.finish();
        assert_eq!(
            request.last().map(String::as_str),
            Some("BODY_RELEASED:true")
        );
    }

    #[test]
    fn http_client_open_stream_body_read_outlives_agent_global_timeout() {
        const SHORT_GLOBAL_TIMEOUT: Duration = Duration::from_millis(500);
        const GLOBAL_EXPIRY_WAIT: Duration = Duration::from_secs(2);

        let server = staged_server(b"stream-data");
        let client = client_with_global_timeout(SHORT_GLOBAL_TIMEOUT);

        let mut reader = client.open_stream(&server.url, &[]).unwrap().into_reader();
        server
            .headers_ready
            .recv_timeout(Duration::from_secs(5))
            .expect("receive staged response headers");
        server.assert_body_not_sent();

        let (read_started_tx, read_started_rx) = mpsc::channel();
        let (read_result_tx, read_result_rx) = mpsc::channel();
        let reader_thread = thread::spawn(move || {
            read_started_tx.send(()).expect("announce stream body read");
            let mut bytes = Vec::new();
            let result = reader.read_to_end(&mut bytes);
            read_result_tx
                .send((result, bytes))
                .expect("return stream body read result");
        });
        read_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("start stream body read");

        let early_result = match read_result_rx.recv_timeout(GLOBAL_EXPIRY_WAIT) {
            Ok(result) => Some(result),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => panic!("stream reader disconnected"),
        };
        server.assert_body_not_sent();
        server.release_body.send(()).unwrap();

        let (result, bytes) = match early_result {
            Some(result) => result,
            None => read_result_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("receive stream body after release"),
        };
        reader_thread.join().expect("join stream body reader");
        result.expect("stream body must not inherit the agent global timeout");

        assert_eq!(bytes, b"stream-data");
        let request = server.finish();
        assert_eq!(
            request.last().map(String::as_str),
            Some("BODY_RELEASED:true")
        );
    }

    #[test]
    fn http_client_keeps_thirty_second_phase_timeouts() {
        let client = HttpClient::new().unwrap();
        let timeouts = client.agent.config().timeouts();

        assert_eq!(timeouts.global, Some(Duration::from_secs(30)));
        assert_eq!(timeouts.connect, Some(Duration::from_secs(30)));
        assert_eq!(timeouts.send_request, Some(Duration::from_secs(30)));
        assert_eq!(timeouts.recv_response, Some(Duration::from_secs(30)));
    }

    #[test]
    fn http_client_classifies_auth_and_server_statuses() {
        let client = HttpClient::new().unwrap();
        for (status, expected_auth) in [
            ("401 Unauthorized", true),
            ("403 Forbidden", true),
            ("500 Internal Server Error", false),
        ] {
            let (url, server) = one_shot_server(status, b"status-body");
            let result: Result<Value, _> = client.get_json_limited(&url, &[], 64);
            if expected_auth {
                assert!(matches!(result, Err(CloudError::AuthExpired)));
            } else {
                match result {
                    Err(CloudError::Protocol(message)) => {
                        assert_eq!(message, "服务返回 HTTP 500")
                    }
                    other => panic!("expected Protocol, got {other:?}"),
                }
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn http_client_sanitizes_malformed_json() {
        let (url, server) = one_shot_server("200 OK", br#"{"credential":"do-not-leak""#);
        let client = HttpClient::new().unwrap();

        let result: Result<Value, _> = client.get_json_limited(&url, &[], 64);
        let error = result.expect_err("malformed JSON must be rejected");
        assert!(matches!(error, CloudError::Protocol(_)));
        let rendered = error.to_string();
        assert!(!rendered.contains("credential"));
        assert!(!rendered.contains("do-not-leak"));
        server.join().unwrap();
    }

    #[test]
    fn http_client_sanitizes_transport_errors() {
        let client = HttpClient::new().unwrap();

        let result: Result<Value, _> = client.get_json_limited(
            "http://127.0.0.1:1/not-listening?token=do-not-leak",
            &[],
            64,
        );
        match result {
            Err(CloudError::Network(category)) => {
                assert!(!category.contains("127.0.0.1"));
                assert!(!category.contains("token"));
                assert!(!category.contains("do-not-leak"));
            }
            other => panic!("expected Network, got {other:?}"),
        }
    }
}
