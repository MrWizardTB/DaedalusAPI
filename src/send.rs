//! Sending: the system `curl`, started through the platform's
//! `tool_command`, reads its configuration from stdin (so tokens and
//! passwords never appear on a command line), writes the body to stdout
//! and the headers to a temporary file. Runs on its own thread.

use std::io::{Read, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;

use daedalus_core::lsp::tool_command;

use crate::model::{Prepared, Response, curl_config, parse_response};

/// Seconds before curl gives up.
pub const TIMEOUT_S: u32 = 60;
/// Bodies above this are cut (the UI would not cope with more).
pub const MAX_BODY: usize = 32 * 1024 * 1024;

/// The arguments: everything else comes from the config on stdin.
pub fn curl_args() -> [&'static str; 5] {
    ["--silent", "--show-error", "--compressed", "--config", "-"]
}

/// `curl: (6) Could not resolve host: x` → `Could not resolve host: x`.
pub fn curl_error(stderr: &str) -> String {
    let line = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let msg = match line.split_once(") ") {
        Some((head, rest)) if head.starts_with("curl: (") => rest,
        _ => line.trim_start_matches("curl: "),
    };
    if msg.is_empty() {
        "curl failed".into()
    } else {
        msg.trim().to_owned()
    }
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Send `p` on a new thread; the result arrives on `tx` tagged with `id`.
pub fn spawn(
    id: u64,
    p: Prepared,
    tx: Sender<(u64, Result<Response, String>)>,
    ctx: egui::Context,
) {
    let spawned = std::thread::Builder::new()
        .name("daedalus-api-send".into())
        .spawn({
            let tx = tx.clone();
            let ctx = ctx.clone();
            move || {
                let r = send(&p);
                let _ = tx.send((id, r));
                ctx.request_repaint();
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send((id, Err(format!("could not start a thread: {e}"))));
        ctx.request_repaint();
    }
}

/// Run curl for `p` and wait for it.
pub fn send(p: &Prepared) -> Result<Response, String> {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let header_file =
        std::env::temp_dir().join(format!("daedalus-api-{}-{n}.headers", std::process::id()));
    let config = curl_config(p, &header_file.to_string_lossy(), TIMEOUT_S);
    let out = run_curl(&config);
    let headers = std::fs::read(&header_file).unwrap_or_default();
    let _ = std::fs::remove_file(&header_file);
    let (stdout, stderr, ok) = out?;
    if !ok && !stdout.contains("\n__daedalus_api__ ") {
        return Err(curl_error(&stderr));
    }
    let mut r = parse_response(&stdout, &String::from_utf8_lossy(&headers))?;
    if r.status == 0 {
        return Err(curl_error(&stderr));
    }
    if r.body.len() > MAX_BODY {
        let mut cut = MAX_BODY;
        while !r.body.is_char_boundary(cut) {
            cut -= 1;
        }
        r.body.truncate(cut);
        r.body.push_str("\n… (cut at 32 MB)");
    }
    Ok(r)
}

fn run_curl(config: &str) -> Result<(String, String, bool), String> {
    let mut child = tool_command("curl")
        .args(curl_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "curl was not found on PATH: install curl to send requests".to_owned()
            } else {
                format!("could not start curl: {e}")
            }
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(config.as_bytes())
            .map_err(|e| format!("could not write to curl: {e}"))?;
    }
    // Read stderr on the side so a chatty curl never blocks on a full pipe.
    let mut err_pipe = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = p.read_to_end(&mut s);
        }
        s
    });
    let mut stdout = Vec::new();
    if let Some(mut p) = child.stdout.take() {
        let _ = p.read_to_end(&mut stdout);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let stderr = err_thread.join().unwrap_or_default();
    Ok((
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
        status.success(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_arguments() {
        assert_eq!(
            curl_error("curl: (6) Could not resolve host: nowhere.invalid\n"),
            "Could not resolve host: nowhere.invalid"
        );
        assert_eq!(curl_error(""), "curl failed");
        assert_eq!(curl_error("something odd"), "something odd");
        // The config goes on stdin: no URL or header on the command line.
        assert_eq!(curl_args().last(), Some(&"-"));
    }

    /// Talks to a one-shot server on localhost when curl is installed.
    #[test]
    fn sends_through_curl_to_a_local_server() {
        if daedalus_core::lsp::which("curl").is_none() {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut got = Vec::new();
            while !String::from_utf8_lossy(&got).contains("\r\n\r\n") {
                let n = s.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            let body = "{\"ok\":true}";
            let reply = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-Test: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });
        let req = crate::model::Request {
            url: format!("http://127.0.0.1:{port}/things"),
            headers: vec![crate::model::KeyValue::new("X-Hello", "{{who}}")],
            auth: crate::model::Auth::Bearer {
                token: "t0k".into(),
            },
            ..Default::default()
        };
        let p = req.prepare(&[("who".into(), "world".into())]).unwrap();
        let r = send(&p).unwrap();
        let seen = server.join().unwrap();
        assert!(seen.starts_with("GET /things HTTP/1.1"), "{seen}");
        assert!(seen.contains("X-Hello: world"));
        assert!(seen.contains("Authorization: Bearer t0k"));
        assert_eq!(r.status, 201);
        assert_eq!(r.reason, "Created");
        assert_eq!(r.body, "{\"ok\":true}");
        assert!(r.is_json());
        assert!(r.headers.iter().any(|(k, v)| k == "X-Test" && v == "yes"));
        assert_eq!(r.size, 11);
    }
}
