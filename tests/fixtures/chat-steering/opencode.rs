use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(8);
const SESSION: &str = "ses_steer_fixture";

/// Minimal HTTP peer for the real OpenCode adapter, with explicit control over SSE delivery.
pub struct OpenCodeServer {
    pub url: String,
    pub submitted: Receiver<Value>,
    pub deliver: Sender<bool>,
    stop: Sender<()>,
    worker: JoinHandle<()>,
}

impl OpenCodeServer {
    pub fn start(root: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (submitted, received) = mpsc::channel();
        let (deliver, decision) = mpsc::channel();
        let (stop, shutdown) = mpsc::channel();
        let worker = thread::spawn(move || serve(listener, &root, submitted, decision, shutdown));
        Self {
            url,
            submitted: received,
            deliver,
            stop,
            worker,
        }
    }

    pub fn finish(self) {
        let _ = self.stop.send(());
        self.worker.join().unwrap();
    }
}

fn serve(
    listener: TcpListener,
    root: &Path,
    submitted: Sender<Value>,
    decision: Receiver<bool>,
    shutdown: Receiver<()>,
) {
    if root.join("expect-reuse").is_file() {
        for session in ["ses_steer_fixture1", "ses_steer_fixture2"] {
            let _stream = start_turn(&listener, root, session);
            assert!(decision.recv_timeout(WAIT).unwrap());
        }
        return;
    }

    let mut stream = start_turn(&listener, root, SESSION);
    if root.join("expect-cancel").is_file() {
        shutdown.recv_timeout(WAIT).unwrap();
        return;
    }

    let (mut http, request, body) = receive_request(&listener);
    assert_eq!(request, format!("POST /api/session/{SESSION}/prompt"));
    let prompt: Value = serde_json::from_slice(&body).unwrap();
    let message = prompt["id"].as_str().unwrap();
    response(
        &mut http,
        json!({"data":{"id":message,"sessionID":SESSION,"delivery":"steer"}}),
    );
    drop(http);
    event(
        &mut stream,
        json!({"type":"session.inbox.delivered","data":{"sessionID":SESSION,"inboxID":"msg_unrelated"}}),
    );
    submitted.send(prompt.clone()).unwrap();

    if decision.recv_timeout(WAIT).unwrap() {
        event(
            &mut stream,
            json!({"type":"session.inbox.delivered","data":{"sessionID":SESSION,"inboxID":message}}),
        );
        event(
            &mut stream,
            json!({"type":"session.text.delta","data":{"sessionID":SESSION,"delta":"cedar"}}),
        );
        shutdown.recv_timeout(WAIT).unwrap();
    } else {
        let (mut http, request, _) = receive_request(&listener);
        assert_eq!(
            request,
            format!("DELETE /api/session/{SESSION}/inbox/{message}")
        );
        write!(http, "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
    }
}

fn start_turn(listener: &TcpListener, root: &Path, session: &str) -> TcpStream {
    let (mut stream, request, _) = receive_request(listener);
    assert_eq!(request, "GET /api/event");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    event(&mut stream, json!({"type":"server.connected"}));

    let (mut http, request, body) = receive_request(listener);
    assert_eq!(request, "POST /api/session");
    let create: Value = serde_json::from_slice(&body).unwrap();
    let directory = create["location"]["directory"].as_str().unwrap();
    event(
        &mut stream,
        json!({"type":"session.created","data":{"sessionID":"ses_unrelated","location":{"directory":directory}}}),
    );
    event(
        &mut stream,
        json!({"type":"session.execution.started","data":{"sessionID":"ses_unrelated"}}),
    );
    response(
        &mut http,
        json!({"data":{"id":session,"location":{"directory":directory}}}),
    );
    drop(http);
    assert_eq!(wait_for_run_directory(root), directory);
    event(
        &mut stream,
        json!({"type":"session.execution.started","data":{"sessionID":session}}),
    );
    stream
}

fn response(http: &mut TcpStream, data: Value) {
    let body = data.to_string();
    write!(http, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

fn event(stream: &mut TcpStream, value: Value) {
    write!(stream, "data: {value}\n\n").unwrap();
}

fn wait_for_run_directory(root: &Path) -> String {
    let deadline = Instant::now() + WAIT;
    let path = root.join("run-dir");
    loop {
        match fs::read_to_string(&path) {
            Ok(value) => return value.trim_end().to_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                assert!(Instant::now() < deadline, "OpenCode run never started");
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("Couldn't read OpenCode run directory: {error}"),
        }
    }
}

fn receive_request(listener: &TcpListener) -> (TcpStream, String, Vec<u8>) {
    let deadline = Instant::now() + WAIT;
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "OpenCode request did not arrive");
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("Couldn't accept OpenCode request: {error}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket.set_write_timeout(Some(WAIT)).unwrap();
    let mut reader = BufReader::new(&mut socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let request = line.rsplit_once(' ').unwrap().0.to_owned();
    let mut bytes = 0;
    loop {
        line.clear();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "Truncated HTTP headers"
        );
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                bytes = value.trim().parse().unwrap();
            }
        }
    }
    let mut body = vec![0; bytes];
    reader.read_exact(&mut body).unwrap();
    (socket, request, body)
}
