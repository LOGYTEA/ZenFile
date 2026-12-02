use crate::cloud::provider::{
    AuthInput, CloudError, DownloadTarget, Provider, RemoteDir, RemoteEntry, Session,
};
use crate::cloud::AuthMethod;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MOCK_PROVIDER_ID: &str = "mock";
const SESSION_FIXTURE: &str = "session=demo";
const MOCK_FILE_SIZE: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = IO_TIMEOUT;

pub struct MockProvider {
    base_url: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    accepted_rx: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl MockProvider {
    pub fn new() -> Result<Self, CloudError> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|_| CloudError::Network("could not start local debug mock".to_owned()))?;
        let address = listener.local_addr().map_err(|_| {
            CloudError::Network("could not read local debug mock address".to_owned())
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|_| CloudError::Network("could not configure local debug mock".to_owned()))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        #[cfg(test)]
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        #[cfg(not(test))]
        let accepted_tx = None;
        #[cfg(test)]
        let accepted_tx = Some(accepted_tx);
        let thread = thread::spawn(move || serve(listener, thread_stop, accepted_tx));
        Ok(Self {
            base_url: format!("http://{address}"),
            stop,
            thread: Some(thread),
            #[cfg(test)]
            accepted_rx: Mutex::new(accepted_rx),
        })
    }

    fn validate_session(&self, session: &Session) -> Result<(), CloudError> {
        if session.provider != MOCK_PROVIDER_ID || session.secret != SESSION_FIXTURE {
            return Err(CloudError::AuthExpired);
        }
        Ok(())
    }
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Provider for MockProvider {
    fn id(&self) -> &str {
        MOCK_PROVIDER_ID
    }

    fn login(&self, method: AuthMethod, input: &AuthInput) -> Result<Session, CloudError> {
        let account = match (method, input) {
            (AuthMethod::Password, AuthInput::Password { account, password })
                if account == "demo" && password == "demo" =>
            {
                account.clone()
            }
            (AuthMethod::Sms, AuthInput::Sms { account, code })
                if account == "demo" && code == "123456" =>
            {
                account.clone()
            }
            (AuthMethod::BrowserCookie, AuthInput::Cookie { cookie }) if cookie == SESSION_FIXTURE => {
                "demo".to_owned()
            }
            _ => return Err(CloudError::AuthExpired),
        };
        Ok(Session {
            provider: MOCK_PROVIDER_ID.to_owned(),
            account,
            secret: SESSION_FIXTURE.to_owned(),
            expires_at: None,
        })
    }

    fn list(&self, session: &Session, dir: &RemoteDir) -> Result<Vec<RemoteEntry>, CloudError> {
        self.validate_session(session)?;
        if dir.provider != MOCK_PROVIDER_ID {
            return Err(CloudError::Protocol(
                "credential provider mismatch".to_owned(),
            ));
        }
        match dir.path.as_str() {
            "" | "/" => Ok(vec![
                RemoteEntry {
                    id: "docs".to_owned(),
                    name: "文档".to_owned(),
                    path: "/docs".to_owned(),
                    is_dir: true,
                    size: 0,
                    modified: 0,
                },
                RemoteEntry {
                    id: "readme".to_owned(),
                    name: "readme.txt".to_owned(),
                    path: "/readme.txt".to_owned(),
                    is_dir: false,
                    size: MOCK_FILE_SIZE as u64,
                    modified: 0,
                },
            ]),
            "/docs" | "文档" | "/文档" => Ok(vec![RemoteEntry {
                id: "docs-readme".to_owned(),
                name: "说明.txt".to_owned(),
                path: "/docs/说明.txt".to_owned(),
                is_dir: false,
                size: MOCK_FILE_SIZE as u64,
                modified: 0,
            }]),
            _ => Err(CloudError::Protocol(
                "unsupported mock directory".to_owned(),
            )),
        }
    }

    fn download_target(
        &self,
        session: &Session,
        file: &RemoteEntry,
    ) -> Result<DownloadTarget, CloudError> {
        self.validate_session(session)?;
        // Task 7's stable remote identity is the provider-relative path, not
        // a listing-only numeric/opaque id or the local destination filename.
        // Accept both the original Entry id and the path-derived id while
        // still binding the remote path and size.
        let known = !file.is_dir
            && file.size == MOCK_FILE_SIZE as u64
            && matches!(file.path.as_str(), "/readme.txt" | "/docs/说明.txt");
        if !known {
            return Err(CloudError::Protocol("invalid mock file".to_owned()));
        }
        Ok(DownloadTarget {
            url: format!("{}/file", self.base_url),
            headers: Vec::new(),
            size: MOCK_FILE_SIZE as u64,
            etag: Some("\"zenfile-mock-v1\"".to_owned()),
            supports_range: true,
        })
    }
}

fn serve(listener: TcpListener, stop: Arc<AtomicBool>, accepted: Option<Sender<()>>) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(accepted) = &accepted {
                    let _ = accepted.send(());
                }
                let connection_done = accepted.clone();
                thread::spawn(move || {
                    handle_connection(stream);
                    if let Some(connection_done) = connection_done {
                        let _ = connection_done.send(());
                    }
                });
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::park_timeout(Duration::from_millis(10));
            }
            Err(_) => thread::park_timeout(Duration::from_millis(10)),
        }
    }
}

fn handle_connection(mut stream: TcpStream) {
    let started = Instant::now();
    if stream.set_nonblocking(false).is_err()
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }
    let Some(request) = read_request(&mut stream, started) else {
        return;
    };
    let mut lines = request.lines();
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    if method != "GET" {
        let _ = send_response(&mut stream, 405, &[], b"method not allowed", started);
        return;
    }
    let path = target.split('?').next().unwrap_or_default();
    match path {
        "/missing" => {
            let _ = send_response(&mut stream, 404, &[], b"not found", started);
        }
        "/file" => {
            let range = lines
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("range"))
                .map(|(_, value)| value.trim());
            let body = mock_body();
            match range {
                Some(value) => match parse_range(value, body.len()) {
                    Some((start, end)) => {
                        let content_range = format!("bytes {start}-{end}/{}", body.len());
                        let _ = send_response(
                            &mut stream,
                            206,
                            &[("Content-Range", content_range.as_str())],
                            &body[start..=end],
                            started,
                        );
                    }
                    None => {
                        let content_range = format!("bytes */{}", body.len());
                        let _ = send_response(
                            &mut stream,
                            416,
                            &[("Content-Range", content_range.as_str())],
                            b"",
                            started,
                        );
                    }
                },
                None => {
                    let _ = send_response(
                        &mut stream,
                        200,
                        &[("Accept-Ranges", "bytes")],
                        &body,
                        started,
                    );
                }
            }
        }
        _ => {
            let _ = send_response(&mut stream, 404, &[], b"not found", started);
        }
    }
}

fn read_request(stream: &mut TcpStream, started: Instant) -> Option<String> {
    let mut request = Vec::new();
    loop {
        let remaining = REQUEST_DEADLINE.checked_sub(started.elapsed())?;
        stream.set_read_timeout(Some(remaining)).ok()?;
        let mut chunk = [0_u8; 1024];
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        request.extend_from_slice(&chunk[..read]);
        if request.len() > MAX_HEADER_BYTES {
            return None;
        }
        if let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            return String::from_utf8(request[..header_end].to_vec()).ok();
        }
    }
}

fn parse_range(value: &str, size: usize) -> Option<(usize, usize)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    if start.is_empty()
        || end.is_empty()
        || !start.bytes().all(|byte| byte.is_ascii_digit())
        || !end.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let start = start.parse::<usize>().ok()?;
    let end = end.parse::<usize>().ok()?;
    if start > end || start >= size || end >= size {
        return None;
    }
    Some((start, end))
}

fn mock_body() -> Vec<u8> {
    let pattern = b"0123456789abcdef";
    (0..MOCK_FILE_SIZE)
        .map(|index| pattern[index % pattern.len()])
        .collect()
}

trait DeadlineWriter: Write {
    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()>;
}

impl DeadlineWriter for TcpStream {
    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }
}

fn write_all_with_deadline<W: DeadlineWriter>(
    stream: &mut W,
    mut bytes: &[u8],
    started: Instant,
) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let remaining = REQUEST_DEADLINE
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| std::io::Error::from(ErrorKind::TimedOut))?;
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(bytes) {
            Ok(0) => return Err(std::io::Error::from(ErrorKind::WriteZero)),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn send_response<W: DeadlineWriter>(
    stream: &mut W,
    status: u16,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    started: Instant,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        404 => "Not Found",
        405 => "Method Not Allowed",
        416 => "Range Not Satisfiable",
        _ => "Error",
    };
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        response.push_str(name);
        response.push_str(": ");
        response.push_str(value);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    write_all_with_deadline(stream, response.as_bytes(), started)?;
    write_all_with_deadline(stream, body, started)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::provider::{
        AuthInput, CloudError, DownloadTarget, Provider, RemoteDir, RemoteEntry, Session,
    };
    use crate::cloud::AuthMethod;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    const FILE_SIZE: usize = 1024 * 1024;

    fn expected_body() -> Vec<u8> {
        let pattern = b"0123456789abcdef";
        (0..FILE_SIZE)
            .map(|index| pattern[index % pattern.len()])
            .collect()
    }

    fn login(provider: &MockProvider) -> Session {
        provider
            .login(
                AuthMethod::Password,
                &AuthInput::Password {
                    account: "demo".to_owned(),
                    password: "demo".to_owned(),
                },
            )
            .unwrap()
    }

    fn root_file() -> RemoteEntry {
        RemoteEntry {
            id: "readme".to_owned(),
            name: "readme.txt".to_owned(),
            path: "/readme.txt".to_owned(),
            is_dir: false,
            size: FILE_SIZE as u64,
            modified: 0,
        }
    }

    fn download_target(provider: &MockProvider) -> DownloadTarget {
        let session = login(provider);
        provider.download_target(&session, &root_file()).unwrap()
    }

    struct HttpResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl HttpResponse {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    fn raw_get(url: &str, range: Option<&str>) -> HttpResponse {
        raw_get_with_timeout(url, range, Duration::from_secs(5))
    }

    fn raw_get_with_timeout(url: &str, range: Option<&str>, timeout: Duration) -> HttpResponse {
        let address = url.strip_prefix("http://").expect("loopback HTTP URL");
        let authority = address.split('/').next().expect("mock server authority");
        let mut stream = TcpStream::connect(authority).expect("connect to mock server");
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
        let request_target = url
            .splitn(4, '/')
            .nth(3)
            .map(|path| format!("/{path}"))
            .unwrap_or_else(|| "/".to_owned());
        let mut request =
            format!("GET {request_target} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
        if let Some(range) = range {
            request.push_str(&format!("Range: {range}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).unwrap();

        let mut received = Vec::new();
        let header_end = loop {
            let mut chunk = [0_u8; 4096];
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "mock response ended before headers");
            received.extend_from_slice(&chunk[..read]);
            assert!(received.len() <= 16 * 1024, "response headers too large");
            if let Some(position) = received.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&received[..header_end]).into_owned();
        let mut lines = header_text.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse::<u16>().ok())
            .expect("valid HTTP status");
        let headers: Vec<_> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
            .collect();
        let content_length = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| value.parse::<usize>().unwrap())
            .unwrap_or(0);
        assert!(content_length <= FILE_SIZE, "unexpected response body size");

        let mut body = received[header_end..].to_vec();
        if body.len() < content_length {
            let mut remaining = vec![0_u8; content_length - body.len()];
            stream.read_exact(&mut remaining).unwrap();
            body.extend_from_slice(&remaining);
        }
        body.truncate(content_length);
        HttpResponse {
            status,
            headers,
            body,
        }
    }

    fn assert_rejected(result: Result<Session, CloudError>) {
        match result {
            Err(CloudError::AuthExpired) => {}
            Err(CloudError::Protocol(message)) => {
                assert!(!message.contains("wrong-secret"));
                assert!(!message.contains("bad-code"));
            }
            Err(other) => panic!("unexpected auth error: {other:?}"),
            Ok(_) => panic!("invalid mock credentials were accepted"),
        }
    }

    #[derive(Default)]
    struct ChunkWriter {
        chunk_size: usize,
        pause: Duration,
        interrupt_next_write: bool,
        written: Vec<u8>,
        write_timeouts: Vec<Option<Duration>>,
    }

    impl Write for ChunkWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.interrupt_next_write {
                self.interrupt_next_write = false;
                return Err(std::io::Error::from(ErrorKind::Interrupted));
            }
            if !self.pause.is_zero() {
                thread::sleep(self.pause);
            }
            let count = bytes.len().min(self.chunk_size);
            self.written.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl DeadlineWriter for ChunkWriter {
        fn set_write_timeout(&mut self, timeout: Option<Duration>) -> std::io::Result<()> {
            self.write_timeouts.push(timeout);
            Ok(())
        }
    }

    #[test]
    fn mock_provider_send_response_expired_deadline_returns_timed_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let started = Instant::now() - REQUEST_DEADLINE - Duration::from_secs(1);

        let error = send_response(&mut stream, 200, &[], b"body", started).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn mock_provider_send_response_stops_before_body_when_header_consumes_deadline() {
        let mut writer = ChunkWriter {
            chunk_size: usize::MAX,
            pause: Duration::from_millis(100),
            ..ChunkWriter::default()
        };
        let started = Instant::now() - REQUEST_DEADLINE + Duration::from_millis(100);

        let error = send_response(&mut writer, 200, &[], b"body", started).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(
            writer.written,
            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n"
        );
        assert_eq!(writer.write_timeouts.len(), 1);
    }

    #[test]
    fn mock_provider_deadline_writer_handles_partial_writes() {
        let mut writer = ChunkWriter {
            chunk_size: 1,
            ..ChunkWriter::default()
        };

        write_all_with_deadline(&mut writer, b"header", Instant::now()).unwrap();

        assert_eq!(writer.written, b"header");
        assert_eq!(writer.write_timeouts.len(), b"header".len());
        assert!(writer
            .write_timeouts
            .iter()
            .all(|timeout| { timeout.expect("write timeout") > Duration::ZERO }));
        assert!(writer
            .write_timeouts
            .windows(2)
            .all(|timeouts| timeouts[0] >= timeouts[1]));
    }

    #[test]
    fn mock_provider_deadline_writer_retries_interrupted_then_partial_writes() {
        let mut writer = ChunkWriter {
            chunk_size: 2,
            interrupt_next_write: true,
            ..ChunkWriter::default()
        };

        write_all_with_deadline(&mut writer, b"header", Instant::now()).unwrap();

        assert_eq!(writer.written, b"header");
        assert_eq!(writer.write_timeouts.len(), 4);
        assert!(writer
            .write_timeouts
            .iter()
            .all(|timeout| { timeout.expect("write timeout") > Duration::ZERO }));
        assert!(writer
            .write_timeouts
            .windows(2)
            .all(|timeouts| timeouts[0] >= timeouts[1]));
    }

    #[test]
    fn mock_provider_deadline_writer_stops_after_partial_write_expires_deadline() {
        let mut writer = ChunkWriter {
            chunk_size: 1,
            pause: Duration::from_millis(100),
            ..ChunkWriter::default()
        };
        let started = Instant::now() - REQUEST_DEADLINE + Duration::from_millis(100);

        let error = write_all_with_deadline(&mut writer, b"body", started).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(writer.written, b"b");
    }

    #[test]
    fn mock_provider_deadline_writer_returns_write_zero() {
        let mut writer = ChunkWriter::default();

        let error = write_all_with_deadline(&mut writer, b"body", Instant::now()).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::WriteZero);
    }

    #[test]
    fn mock_provider_accepts_all_supported_auth_variants() {
        let provider = MockProvider::new().unwrap();
        let cases = [
            (
                AuthMethod::Password,
                AuthInput::Password {
                    account: "demo".to_owned(),
                    password: "demo".to_owned(),
                },
            ),
            (
                AuthMethod::Sms,
                AuthInput::Sms {
                    account: "demo".to_owned(),
                    code: "123456".to_owned(),
                },
            ),
            (
                AuthMethod::BrowserCookie,
                AuthInput::Cookie {
                    cookie: "session=demo".to_owned(),
                },
            ),
        ];

        for (method, input) in cases {
            let session = provider.login(method, &input).unwrap();
            assert_eq!(session.provider, "mock");
            assert_eq!(session.account, "demo");
            assert_eq!(session.secret, "session=demo");
            assert_eq!(session.expires_at, None);
        }
    }

    #[test]
    fn mock_provider_rejects_wrong_auth_without_echoing_secrets() {
        let provider = MockProvider::new().unwrap();
        let cases = [
            (
                AuthMethod::Password,
                AuthInput::Password {
                    account: "demo".to_owned(),
                    password: "wrong-secret".to_owned(),
                },
            ),
            (
                AuthMethod::Password,
                AuthInput::Password {
                    account: "other".to_owned(),
                    password: "demo".to_owned(),
                },
            ),
            (
                AuthMethod::Sms,
                AuthInput::Sms {
                    account: "demo".to_owned(),
                    code: "bad-code".to_owned(),
                },
            ),
            (
                AuthMethod::BrowserCookie,
                AuthInput::Cookie {
                    cookie: "session=wrong-secret".to_owned(),
                },
            ),
            (
                AuthMethod::Password,
                AuthInput::Cookie {
                    cookie: "session=demo".to_owned(),
                },
            ),
            (
                AuthMethod::Sms,
                AuthInput::Password {
                    account: "demo".to_owned(),
                    password: "demo".to_owned(),
                },
            ),
            (
                AuthMethod::BrowserCookie,
                AuthInput::Sms {
                    account: "demo".to_owned(),
                    code: "123456".to_owned(),
                },
            ),
        ];

        for (method, input) in cases {
            assert_rejected(provider.login(method, &input));
        }
    }

    #[test]
    fn mock_provider_lists_root_and_docs() {
        let provider = MockProvider::new().unwrap();
        let session = login(&provider);
        let root = provider
            .list(
                &session,
                &RemoteDir {
                    provider: "mock".to_owned(),
                    path: String::new(),
                },
            )
            .unwrap();
        assert_eq!(root.len(), 2);
        assert_eq!(root[0].id, "docs");
        assert_eq!(root[0].name, "文档");
        assert_eq!(root[0].path, "/docs");
        assert!(root[0].is_dir);
        assert_eq!(root[0].size, 0);
        assert_eq!(root[1], root_file());

        let docs = provider
            .list(
                &session,
                &RemoteDir {
                    provider: "mock".to_owned(),
                    path: "/docs".to_owned(),
                },
            )
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].name, "说明.txt");
        assert_eq!(docs[0].path, "/docs/说明.txt");
        assert!(!docs[0].is_dir);
        assert_eq!(docs[0].size, FILE_SIZE as u64);
    }

    #[test]
    fn mock_provider_rejects_cross_provider_or_expired_requests() {
        let provider = MockProvider::new().unwrap();
        let mut expired = login(&provider);
        expired.secret = "session=expired".to_owned();
        let wrong_dir = RemoteDir {
            provider: "other".to_owned(),
            path: String::new(),
        };

        assert!(matches!(
            provider.list(&expired, &wrong_dir),
            Err(CloudError::AuthExpired)
        ));
        assert!(matches!(
            provider.list(&login(&provider), &wrong_dir),
            Err(CloudError::Protocol(_))
        ));
        assert!(matches!(
            provider.download_target(&expired, &root_file()),
            Err(CloudError::AuthExpired)
        ));
    }

    #[test]
    fn mock_provider_http_serves_full_deterministic_file() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);
        assert!(target.headers.is_empty());
        assert_eq!(target.size, FILE_SIZE as u64);
        assert!(target.etag.is_some());
        assert!(!target.url.contains("session="));
        assert!(!target.url.contains('?'));

        let response = raw_get(&target.url, None);
        assert_eq!(response.status, 200);
        assert_eq!(response.header("Accept-Ranges"), Some("bytes"));
        assert_eq!(response.header("Content-Length"), Some("1048576"));
        assert_eq!(response.body, expected_body());
    }

    #[test]
    fn mock_provider_http_serves_requested_range_slice() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);

        let response = raw_get(&target.url, Some("bytes=257-1024"));
        assert_eq!(response.status, 206);
        assert_eq!(
            response.header("Content-Range"),
            Some("bytes 257-1024/1048576")
        );
        assert_eq!(response.header("Content-Length"), Some("768"));
        assert_eq!(response.body, expected_body()[257..=1024]);
    }

    #[test]
    fn mock_provider_http_returns_404_for_missing_file() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);
        let response = raw_get(&format!("{}/missing", target.url), None);

        assert_eq!(response.status, 404);
        assert_eq!(response.body, b"not found");
    }

    #[test]
    fn mock_provider_http_returns_sanitized_416_for_bad_ranges() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);
        for range in [
            "bytes=",
            "bytes=a-b",
            "bytes=10-2",
            "bytes=1048576-1048577",
            "bytes=0-1048576",
            "bytes=0-1,3-4",
            "items=0-1",
        ] {
            let response = raw_get(&target.url, Some(range));
            assert_eq!(response.status, 416, "range {range}");
            assert_eq!(response.header("Content-Range"), Some("bytes */1048576"));
            assert_eq!(response.header("Content-Length"), Some("0"));
            assert!(response.body.is_empty());
        }
    }

    #[test]
    fn mock_provider_partial_request_does_not_block_other_connections() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);
        let address = target.url.strip_prefix("http://").unwrap();
        let authority = address.split('/').next().unwrap();
        let mut stalled = TcpStream::connect(authority).unwrap();
        stalled
            .write_all(format!("GET /file HTTP/1.1\r\nHost: {authority}\r\n").as_bytes())
            .unwrap();
        provider
            .accepted_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .expect("mock accept thread did not accept stalled connection");
        assert!(
            matches!(
                provider
                    .accepted_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_millis(100)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "mock server closed the stalled connection before its request was complete"
        );

        let response = raw_get_with_timeout(&target.url, None, Duration::from_millis(500));
        assert_eq!(response.status, 200);
        assert_eq!(response.body, expected_body());
    }

    #[test]
    fn mock_provider_drop_does_not_wait_for_stalled_connection() {
        let provider = MockProvider::new().unwrap();
        let target = download_target(&provider);
        let address = target.url.strip_prefix("http://").unwrap();
        let authority = address.split('/').next().unwrap();
        let mut stalled = TcpStream::connect(authority).unwrap();
        stalled
            .write_all(format!("GET /file HTTP/1.1\r\nHost: {authority}\r\n").as_bytes())
            .unwrap();
        provider
            .accepted_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(1))
            .expect("mock accept thread did not accept stalled connection");

        let (dropped_tx, dropped_rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(provider);
            dropped_tx.send(()).unwrap();
        });
        assert!(matches!(
            dropped_rx.recv_timeout(Duration::from_millis(500)),
            Ok(())
        ));
        drop(stalled);
    }
}
