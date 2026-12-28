//! A tiny HTTP server for the tests that need a stand-in 1CE on this computer.
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) access: String,
    pub(crate) range: String,
    pub(crate) body: Vec<u8>,
}
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) head: String,
    pub(crate) body: Vec<u8>,
}

fn request(stream: &mut TcpStream) -> Option<Request> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let field = |name: &str| {
        let mut found = head.lines().filter_map(|line| line.split_once(':'));
        let found = found.find(|(field, _)| field.eq_ignore_ascii_case(name));
        found.map_or(String::new(), |(_, value)| value.trim().to_owned())
    };
    let mut body = vec![0; field("content-length").parse().unwrap_or(0)];
    stream.read_exact(&mut body).ok()?;
    let mut line = head.split(' ');
    Some(Request {
        method: line.next()?.to_owned(),
        path: line.next()?.to_owned(),
        access: field("authorization"),
        range: field("range"),
        body,
    })
}

/// Answers one request at a time and gives its own address. `None`: the answer never arrives.
pub(crate) fn serve(
    mut answer: impl FnMut(&Request, &str) -> Option<Answer> + Send + 'static,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let own = origin.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let Some(request) = request(&mut stream) else {
                continue;
            };
            let Some(Answer { status, head, body }) = answer(&request, &own) else {
                continue;
            };
            let size = body.len();
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\n{head}content-length: {size}\r\nconnection: close\r\n\r\n"
            );
            let _ = stream.write_all(&body);
        }
    });
    origin
}
