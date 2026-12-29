//-----------------------------------------------------------------------------
// Module perfetto_writer::open
// Open a trace file in the Perfetto UI (https://ui.perfetto.dev) in the default browser (xcpclient --perfetto-open, xcp_open_trace)
//
// The Perfetto UI is a web page which processes the trace in the browser, nothing is uploaded. It loads a trace from a file the
// user selects, from a URL, or from another page which hands it over with postMessage. A URL on this computer (http://127.0.0.1)
// does not work in every browser: Safari blocks requests from the https page of the UI to a http address. So it is handed over:
//
//   xcpclient serves a small page and the trace file on 127.0.0.1, on a port chosen by the system, with a random token in the path.
//   The page shows the UI in a frame over the whole window, fetches the trace from xcpclient (same origin, no mixed content) and hands
//   it to the UI with postMessage, after the UI answered PING with PONG, see
//   https://perfetto.dev/docs/visualization/deep-linking-to-perfetto-ui
//
// The server stops when the trace has been sent once, or when the browser did not ask for it within the timeout.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// The Perfetto UI
pub const PERFETTO_UI: &str = "https://ui.perfetto.dev";

/// Time the browser has to ask for the trace after it was started
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum size of an HTTP request header
const REQUEST_MAX: usize = 8192;

/// Time a connection has to send its request
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Time a browser start command may take, a command which runs longer is the browser itself (xdg-open without a running browser)
const BROWSER_START_TIMEOUT: Duration = Duration::from_secs(3);

/// The page which hands the trace to the Perfetto UI, {{TITLE}} is the file name
const PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>{{TITLE}} - Perfetto</title>
<style>
html,body{margin:0;height:100%;font:14px -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
iframe{border:0;width:100%;height:100%;display:block}
#status{position:fixed;left:50%;bottom:24px;transform:translateX(-50%);padding:8px 14px;border-radius:6px;background:#263238;color:#fff;opacity:.9}
#status:empty{display:none}
</style></head>
<body><iframe id="ui" src="https://ui.perfetto.dev/" title="Perfetto UI"></iframe><div id="status">Loading {{TITLE}} from xcpclient ...</div>
<script>
const ORIGIN = 'https://ui.perfetto.dev';
const ui = document.getElementById('ui'), status = document.getElementById('status');
let answered = false;
fetch('trace').then(r => {
  if (!r.ok) throw new Error('HTTP ' + r.status);
  return r.arrayBuffer();
}).then(buffer => {
  status.textContent = 'Waiting for the Perfetto UI ...';
  const ping = setInterval(() => ui.contentWindow.postMessage('PING', ORIGIN), 50);
  setTimeout(() => { if (!answered) status.textContent = 'The Perfetto UI does not answer, is ' + ORIGIN + ' reachable?'; }, 30000);
  window.addEventListener('message', function onMessage(e) {
    if (e.origin !== ORIGIN || e.data !== 'PONG') return;
    answered = true;
    clearInterval(ping);
    window.removeEventListener('message', onMessage);
    ui.contentWindow.postMessage({ perfetto: { buffer: buffer, title: '{{TITLE}}', fileName: '{{TITLE}}' } }, ORIGIN);
    status.textContent = '';
  });
}).catch(e => { status.textContent = 'Could not load {{TITLE}} from xcpclient: ' + e.message + '. Open the file in ' + ORIGIN + ' with "Open trace file".'; });
</script></body></html>
"#;

//------------------------------------------------------------------------
// Trace server

/// A trace which is served to the Perfetto UI
pub struct TraceServer {
    /// The trace file
    pub file: PathBuf,
    /// Size of the trace file in bytes
    pub size: u64,
    /// The page which opens the trace in the Perfetto UI
    pub url: String,
    /// Why the browser could not be started, None: it was started with the url
    pub browser_error: Option<String>,
    task: tokio::task::JoinHandle<Result<u64, String>>,
}

impl TraceServer {
    /// Wait until the trace has been sent to the browser, returns its size
    /// An error if the browser did not ask for it within the timeout or the transfer failed
    pub async fn finished(self) -> Result<u64, String> {
        self.task.await.map_err(|e| format!("The trace server task failed: {}", e))?
    }
}

/// Serve a trace file for the Perfetto UI and open the page which loads it in the default browser
/// Returns when the browser was started, the trace is served in a task of the current tokio runtime until it was sent or the
/// timeout is over
pub async fn open_trace(file: &str, timeout: Duration) -> Result<TraceServer, String> {
    let path = PathBuf::from(file);
    let size = check_trace_file(&path)?;
    let title = page_title(&path);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Could not open a port on 127.0.0.1 to serve the trace: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let base = format!("/{}/", token());
    let url = format!("http://127.0.0.1:{}{}", port, base);
    let page = PAGE.replace("{{TITLE}}", &title);
    debug!("Serving trace {} at {}", path.display(), url);

    let task = tokio::spawn(serve(listener, base, path.clone(), page, timeout));
    let browser_error = start_browser(&url).await.err();
    Ok(TraceServer {
        file: path,
        size,
        url,
        browser_error,
        task,
    })
}

/// Check that a file is a trace file which can be opened, returns its size
/// A JSON trace must be complete: a recording which still runs has not written its end
pub fn check_trace_file(path: &Path) -> Result<u64, String> {
    let metadata = std::fs::metadata(path).map_err(|e| format!("Trace file '{}': {}", path.display(), e))?;
    if !metadata.is_file() {
        return Err(format!("'{}' is not a file", path.display()));
    }
    let size = metadata.len();
    if size == 0 {
        return Err(format!("The trace file '{}' is empty", path.display()));
    }
    let (head, tail) = file_ends(path, 64).map_err(|e| format!("Trace file '{}': {}", path.display(), e))?;
    let first = head.iter().find(|c| !c.is_ascii_whitespace());
    let last = tail.iter().rev().find(|c| !c.is_ascii_whitespace());
    // A JSON object trace ends with }, a JSON array trace may end without ], binary traces (protobuf) are not checked
    if first == Some(&b'{') && last != Some(&b'}') {
        return Err(format!(
            "The trace file '{}' is not complete, it does not end with the end of a JSON trace. Is its recording still running?",
            path.display()
        ));
    }
    Ok(size)
}

// The first and the last n bytes of a file
fn file_ends(path: &Path, n: u64) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut head = Vec::new();
    (&mut file).take(n).read_to_end(&mut head)?;
    file.seek(SeekFrom::Start(size.saturating_sub(n)))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    Ok((head, tail))
}

// The file name for the title of the page and of the trace in the Perfetto UI, without characters which need escaping in HTML or
// in a JavaScript string
fn page_title(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "trace".to_string());
    name.chars().map(|c| if c.is_alphanumeric() || " ._-+()".contains(c) { c } else { '_' }).collect()
}

// A random path component, so no other page in the browser and no other user of the computer finds the trace
fn token() -> String {
    use std::hash::{BuildHasher, RandomState};
    let a = RandomState::new().hash_one(std::time::SystemTime::now());
    let b = RandomState::new().hash_one(std::process::id());
    format!("{:016x}{:016x}", a, b)
}

//------------------------------------------------------------------------
// HTTP

// What happened on a connection
enum Served {
    Other,
    TraceStarted,
    TraceSent(u64),
    TraceFailed(String),
}

// Accept connections until the trace has been sent once, or the browser did not ask for it within the timeout
// Each connection is served by a task of its own: browsers open connections in advance which send no request
async fn serve(listener: TcpListener, base: String, path: PathBuf, page: String, timeout: Duration) -> Result<u64, String> {
    let (tx, mut rx) = mpsc::channel::<Served>(16);
    let deadline = tokio::time::Instant::now() + timeout;
    let mut sending = false;
    loop {
        tokio::select! {
            served = rx.recv() => match served {
                Some(Served::TraceStarted) => sending = true,
                Some(Served::TraceSent(bytes)) => return Ok(bytes),
                Some(Served::TraceFailed(e)) => return Err(e),
                Some(Served::Other) | None => {}
            },
            _ = tokio::time::sleep_until(deadline), if !sending => {
                return Err(format!("The browser did not load the trace within {} s", timeout.as_secs()));
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let (tx, base, path, page) = (tx.clone(), base.clone(), path.clone(), page.clone());
                    tokio::spawn(async move {
                        let served = handle_connection(stream, &base, &path, &page).await;
                        let _ = tx.send(served).await;
                    });
                }
                Err(e) => return Err(format!("The trace server failed: {}", e)),
            }
        }
    }
}

// Serve one request: the page, the trace or nothing (404)
async fn handle_connection(mut stream: TcpStream, base: &str, path: &Path, page: &str) -> Served {
    let request_path = match tokio::time::timeout(REQUEST_TIMEOUT, read_request_path(&mut stream)).await {
        Ok(Some(request_path)) => request_path,
        _ => return Served::Other,
    };
    debug!("Trace server: GET {}", request_path);
    if request_path == base {
        let _ = respond(&mut stream, "200 OK", "text/html; charset=utf-8", page.as_bytes()).await;
        Served::Other
    } else if request_path == format!("{}trace", base) {
        match send_file(&mut stream, path).await {
            Ok(bytes) => Served::TraceSent(bytes),
            Err(e) => Served::TraceFailed(format!("Sending the trace to the browser failed: {}", e)),
        }
    } else {
        let _ = respond(&mut stream, "404 Not Found", "text/plain", b"Not found").await;
        Served::Other
    }
}

// The path of a GET request, None for anything else
async fn read_request_path(stream: &mut TcpStream) -> Option<String> {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buffer).await.ok()?;
        if n == 0 || request.len() + n > REQUEST_MAX {
            return None;
        }
        request.extend_from_slice(&buffer[..n]);
    }
    let line = String::from_utf8_lossy(&request);
    let mut parts = line.lines().next()?.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some("GET"), Some(path)) => Some(path.to_string()),
        _ => None,
    }
}

async fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

// Send the trace file, returns the number of bytes sent
async fn send_file(stream: &mut TcpStream, path: &Path) -> std::io::Result<u64> {
    let mut file = tokio::fs::File::open(path).await?;
    let size = file.metadata().await?.len();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        size
    );
    stream.write_all(header.as_bytes()).await?;
    let bytes = tokio::io::copy(&mut file, stream).await?;
    stream.shutdown().await?;
    Ok(bytes)
}

//------------------------------------------------------------------------
// Browser

// Open a URL in the default browser
async fn start_browser(url: &str) -> Result<(), String> {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("cmd", vec!["/C", "start", "", url])
    } else {
        ("xdg-open", vec![url])
    };
    let mut child = tokio::process::Command::new(program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{} could not be started: {}", program, e))?;
    match tokio::time::timeout(BROWSER_START_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(format!("{} failed ({})", program, status)),
        Ok(Err(e)) => Err(format!("{} failed: {}", program, e)),
        // Still running: it is the browser
        Err(_) => Ok(()),
    }
}

//------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, content: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xcpclient-open-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn test_check_trace_file() {
        let complete = temp_file("complete.json", "{\"traceEvents\":[\n{\"ph\":\"X\"}\n]}\n");
        assert_eq!(check_trace_file(&complete), Ok(31));
        let incomplete = temp_file("incomplete.json", "{\"traceEvents\":[\n{\"ph\":\"X\"},\n");
        assert!(check_trace_file(&incomplete).unwrap_err().contains("not complete"));
        let array = temp_file("array.json", "[{\"ph\":\"X\"},\n");
        assert!(check_trace_file(&array).is_ok());
        let empty = temp_file("empty.json", "");
        assert!(check_trace_file(&empty).unwrap_err().contains("empty"));
        assert!(check_trace_file(Path::new("no_such_trace.json")).is_err());
    }

    #[test]
    fn test_page_title() {
        assert_eq!(page_title(Path::new("dir/run 1.json")), "run 1.json");
        assert_eq!(page_title(Path::new("a'b\"<c>.json")), "a_b__c_.json");
    }

    // The page and the trace are served under the token, the server ends after the trace was sent
    #[tokio::test]
    async fn test_serve() {
        let path = temp_file("served.json", "{\"traceEvents\":[]}");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(serve(listener, "/t0k3n/".to_string(), path, "PAGE".to_string(), Duration::from_secs(5)));

        async fn get(port: u16, path: &str) -> String {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream.write_all(format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", path).as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            response
        }
        // A connection without a request does not block the others
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        assert!(get(port, "/other/trace").await.starts_with("HTTP/1.1 404"));
        let page = get(port, "/t0k3n/").await;
        assert!(page.starts_with("HTTP/1.1 200") && page.ends_with("PAGE"), "{}", page);
        let trace = get(port, "/t0k3n/trace").await;
        assert!(trace.ends_with("{\"traceEvents\":[]}"), "{}", trace);
        assert_eq!(server.await.unwrap(), Ok(18));
    }

    #[tokio::test]
    async fn test_serve_timeout() {
        let path = temp_file("timeout.json", "{}");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let result = serve(listener, "/t/".to_string(), path, String::new(), Duration::from_millis(100)).await;
        assert!(result.unwrap_err().contains("did not load the trace"));
    }
}
