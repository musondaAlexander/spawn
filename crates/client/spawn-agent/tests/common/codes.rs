//! A code directory on this computer in place of the public one, so tests
//! of connecting by code run without internet. Also used by the
//! orchestrator's dashboard test.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use spawn_core::codes::CodeDirectory;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Stores what is `PUT` under a path and returns it to `GET`, like the
/// public one.
pub async fn code_directory() -> CodeDirectory {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/pkarr", listener.local_addr().unwrap());
    let records: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let records = Arc::clone(&records);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let (head, length) = loop {
                    if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).into_owned();
                        let length = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
                        request.drain(..end + 4);
                        break (head, length);
                    }
                };
                while request.len() < length {
                    if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let mut words = head.split(' ');
                let (method, path) = (words.next().unwrap(), words.next().unwrap().to_owned());
                let (status, body) = if method == "PUT" {
                    records.lock().unwrap().insert(path, request);
                    ("204 No Content", Vec::new())
                } else {
                    match records.lock().unwrap().get(&path) {
                        Some(record) => ("200 OK", record.clone()),
                        None => ("404 Not Found", Vec::new()),
                    }
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    CodeDirectory::Custom(url)
}
