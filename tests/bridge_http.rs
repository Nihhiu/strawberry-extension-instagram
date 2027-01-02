// Teste de integração HTTP contra uma API GraphQL FALSA (mock local).
// O REST /api/v1/direct_v2 morreu no www (404 login) mesmo com sessão
// válida; o cliente web usa Relay GraphQL, que é o que a bridge fala:
// bootstrap com tokens LSD/DTSG, inbox, thread detail, send e mark-read.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Mock {
    port: u16,
    sent: Arc<Mutex<Vec<String>>>,
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String, String)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = p + 4;
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut fp = first.split_whitespace();
    let method = fp.next().unwrap_or("").to_string();
    let path = fp.next().unwrap_or("").to_string();
    let mut cookie = String::new();
    let mut len = 0usize;
    for line in lines {
        if let Some(i) = line.find(':') {
            let k = line[..i].trim().to_ascii_lowercase();
            let v = line[i + 1..].trim();
            if k == "cookie" {
                cookie = v.to_string();
            } else if k == "content-length" {
                len = v.parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < len {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body.truncate(len);
    Some((
        method,
        path,
        cookie,
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn start_mock() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let sent2 = Arc::clone(&sent);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            let sent = Arc::clone(&sent2);
            std::thread::spawn(move || {
                let Some((method, path, cookie, body)) = read_request(&mut stream) else {
                    return;
                };
                if !cookie.contains("sessionid=fake123") {
                    respond(&mut stream, 401, "{}");
                    return;
                }
                if path == "/" && method == "GET" {
                    // Bootstrap: tokens que o cliente web lê da página inicial.
                    respond(
                        &mut stream,
                        200,
                        r#"<html><head><script>{"DTSGInitialData",[],{"token":"dtsg123"} "LSD",[],{"token":"lsd123"}</script></head></html>"#,
                    );
                } else if path.starts_with("/api/graphql") && method == "POST" {
                    let thread_json = r#"{"id":"t1","thread_id":"3402820001","thread_fbid":"t1","thread_title":"","viewer_id":"7","viewer":{"interop_messaging_user_fbid":"111"},"users":[{"id":"7","username":"eu","full_name":"Eu","interop_messaging_user_fbid":"111"},{"id":"42","username":"ana.martins","full_name":"Ana Martins","interop_messaging_user_fbid":"222"}],"marked_as_unread":false,"last_activity_timestamp_ms":1790000001000,"slide_read_receipts":[{"participant_fbid":"111","watermark_timestamp_ms":1790000001000},{"participant_fbid":"222","watermark_timestamp_ms":0}],"slide_messages":{"edges":[{"node":{"id":"mid.$m1","sender_fbid":"222","content_type":"TEXT","text_body":"Olá do Instagram","timestamp_ms":1790000001000}}]}}"#;
                    let thread_val: serde_json::Value =
                        serde_json::from_str(thread_json).unwrap();
                    if body.contains("useFeatureLimitsOffMsysQuery") {
                        respond(&mut stream, 200, r#"{"data":{"xfb_feature_limits":{}}}"#);
                    } else if body.contains("PolarisDirectInboxQuery") {
                        let payload = serde_json::json!({
                            "data": { "get_slide_mailbox_for_iris_subscription": {
                                "threads_by_folder": { "edges": [
                                    { "node": { "as_ig_direct_thread": thread_val } }
                                ] }
                            } }
                        });
                        respond(&mut stream, 200, &payload.to_string());
                    } else if body.contains("IGDThreadDetailQuery") {
                        let payload = serde_json::json!({
                            "data": { "get_slide_thread_nullable": {
                                "as_ig_direct_thread": thread_val
                            } }
                        });
                        respond(&mut stream, 200, &payload.to_string());
                    } else if body.contains("IGDirectTextSendMutation") {
                        sent.lock().unwrap().push(body);
                        respond(&mut stream, 200, r#"{"data":{"x":{"id":"mid.$m9"}}}"#);
                    } else if body.contains("useIGDMarkThreadAsReadMutation") {
                        sent.lock().unwrap().push(body);
                        respond(
                            &mut stream,
                            200,
                            r#"{"data":{"xig_direct_item_seen_mutation_with_slide_messaging_response":{"watermark_timestamp_ms":1790000001000}}}"#,
                        );
                    } else {
                        respond(&mut stream, 404, "{}");
                    }
                } else {
                    respond(&mut stream, 404, "{}");
                }
            });
        }
    });
    Mock { port, sent }
}

fn http(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return (0, String::new());
    };
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap_or(0);
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn bridge_http_paridade_node() {
    let mock = start_mock();
    let port = free_port();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let session = std::env::temp_dir()
        .join(format!(
            "strawberry-ig-http-test-{}-{unique}",
            std::process::id()
        ))
        .join("session");
    let child = Command::new(env!("CARGO_BIN_EXE_server"))
        .env("PORT", port.to_string())
        .env(
            "INSTAGRAM_API_BASE",
            format!("http://127.0.0.1:{}", mock.port),
        )
        .env("INSTAGRAM_SESSION_DIR", &session)
        .env("INSTAGRAM_POLL_MS", "0")
        .env_remove("STRAWBERRY_TRANSPORT")
        .env_remove("STRAWBERRY_BRIDGE_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn server");
    let _guard = Guard(child);

    // health (isenta de token)
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (status, body) = http(port, "GET", "/health", None);
        if status == 200 && body.contains("\"ok\":true") {
            break;
        }
        assert!(Instant::now() < deadline, "health não respondeu");
        std::thread::sleep(Duration::from_millis(150));
    }

    let (status, body) = http(port, "GET", "/auth/status", None);
    assert_eq!(status, 200);
    assert!(
        body.contains("\"state\":\"logged_out\""),
        "antes do login: {body}"
    );

    let (status, body) = http(
        port,
        "POST",
        "/auth/cookie",
        Some(r#"{"value":"sessionid=fake123; csrftoken=abc"}"#),
    );
    assert_eq!(status, 200, "login: {body}");
    assert!(
        body.contains("\"state\":\"logged_in\""),
        "login por cookie: {body}"
    );
    assert!(
        session.join("cookie.txt").exists(),
        "cookie persistido só na sessão"
    );

    let (status, convs) = http(port, "GET", "/conversations", None);
    assert_eq!(status, 200);
    let convs_v: serde_json::Value = serde_json::from_str(&convs).unwrap();
    assert!(
        convs_v
            .as_array()
            .unwrap()
            .iter()
            .any(|c| { c["title"] == "Ana Martins" && c["platformId"] == "instagram" }),
        "conversa normalizada: {convs}"
    );

    let (status, msgs) = http(port, "GET", "/conversations/t1/messages", None);
    assert_eq!(status, 200);
    let msgs_v: serde_json::Value = serde_json::from_str(&msgs).unwrap();
    assert!(
        msgs_v
            .as_array()
            .unwrap()
            .iter()
            .any(|m| { m["text"] == "Olá do Instagram" && m["side"] == "in" }),
        "mensagem normalizada: {msgs}"
    );

    let (status, sent_msg) = http(
        port,
        "POST",
        "/messages/send",
        Some(r#"{"conversationId":"t1","text":"olá IG"}"#),
    );
    assert_eq!(status, 200, "send: {sent_msg}");
    let sent_v: serde_json::Value = serde_json::from_str(&sent_msg).unwrap();
    assert_eq!(sent_v["status"], "delivered");
    assert_ne!(
        sent_v["authorName"], "Marina Silva",
        "autor próprio nunca usa nome fictício"
    );
    let recorded = mock.sent.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .any(|b| b.contains("ol%C3%A1+IG") || b.contains("olá")),
        "mock recebeu o envio (form): {recorded:?}"
    );

    // read: mutation GraphQL com o thread_id interno MLS + último mid
    let (status, body) = http(
        port,
        "POST",
        "/messages/read",
        Some(r#"{"conversationId":"com.strawberry.instagram:t1"}"#),
    );
    assert_eq!(status, 200, "read: {body}");
    let recorded = mock.sent.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .any(|b| b.contains("3402820001") && b.contains("mid.%24m1")),
        "mock recebeu mark-read GraphQL (internal id + mid): {recorded:?}"
    );

    let (status, _) = http(
        port,
        "POST",
        "/messages/edit",
        Some(r#"{"conversationId":"t1","messageId":"x","text":"y"}"#),
    );
    assert_eq!(status, 501, "edit honesto 501");

    let (status, _) = http(port, "GET", "/media/abc", None);
    assert_eq!(status, 404, "media 404 honesto");

    let (status, _) = http(port, "GET", "/nao-existe", None);
    assert_eq!(status, 404);
}
