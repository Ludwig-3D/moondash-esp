//! Finds Moonraker servers on the local network. Moonraker only announces itself
//! when its optional zeroconf component is enabled, so this asks every address.

use crate::{locale::tr_with, settings::Endpoint};
use serde::Deserialize;
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SEARCH_TIMEOUT: Duration = Duration::from_millis(400);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_ANSWER: usize = 16 * 1024;
// Every worker needs a socket and a stack in the device's internal RAM.
const WORKERS: usize = if cfg!(target_os = "espidf") { 5 } else { 32 };
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    8 * 1024
} else {
    256 * 1024
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub host: String,
    /// The name of the printer's computer, if Moonraker tells.
    pub name: Option<String>,
    /// False when Moonraker doesn't trust this device.
    pub allowed: bool,
}

/// Checks whether Moonraker answers at an address the user entered.
pub fn check(host: &str) -> Result<Found, String> {
    let endpoint = Endpoint::parse(host)?;
    let addresses = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|_| tr_with("e_find", &endpoint.host))?;
    let mut reached = false;
    for address in addresses {
        if let Some(answer) = get(&endpoint, address, "server/info", CONNECT_TIMEOUT) {
            reached = true;
            if let Some(found) = identify(&endpoint, address, host, &answer) {
                return Ok(found);
            }
        }
    }
    Err(if reached {
        tr_with("e_not_moonraker", host)
    } else {
        tr_with(
            "e_no_answer",
            format_args!("{}:{}", endpoint.host, endpoint.port),
        )
    })
}

/// Asks all addresses that share the first three numbers with `own`. Calls `found`
/// for each server and `progress` with the share that is done, on this thread.
pub fn search(
    own: Ipv4Addr,
    mut found: impl FnMut(Found),
    mut progress: impl FnMut(f32),
    mut cancelled: impl FnMut() -> bool,
) {
    let [a, b, c, own_number] = own.octets();
    let next = AtomicU32::new(1);
    let done = AtomicU32::new(0);
    let stop = AtomicBool::new(false);
    let results = Mutex::new(Vec::new());
    let work = || {
        while !stop.load(Ordering::Relaxed) {
            let number = next.fetch_add(1, Ordering::Relaxed);
            if number > 254 {
                return;
            }
            if number != u32::from(own_number) || cfg!(not(target_os = "espidf")) {
                let host = Ipv4Addr::new(a, b, c, number as u8).to_string();
                if let Some(server) = probe(&host) {
                    results.lock().unwrap().push(server);
                }
            }
            done.fetch_add(1, Ordering::Relaxed);
        }
    };
    thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS)
            .map_while(|_| {
                thread::Builder::new()
                    .name("search".into())
                    .stack_size(STACK_SIZE)
                    .spawn_scoped(scope, work)
                    .inspect_err(|error| log::warn!("search: {error}"))
                    .ok()
            })
            .collect();
        loop {
            let finished = workers.iter().all(|worker| worker.is_finished());
            results.lock().unwrap().drain(..).for_each(&mut found);
            progress(done.load(Ordering::Relaxed) as f32 / 254.0);
            if finished {
                break;
            }
            if cancelled() {
                stop.store(true, Ordering::Relaxed);
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
}

fn probe(host: &str) -> Option<Found> {
    let endpoint = Endpoint::parse(host).ok()?;
    let address = SocketAddr::new(host.parse::<IpAddr>().ok()?, endpoint.port);
    let answer = get(&endpoint, address, "server/info", SEARCH_TIMEOUT)?;
    identify(&endpoint, address, host, &answer)
}

pub(crate) struct Answer {
    pub status: u16,
    pub body: String,
}

fn identify(
    endpoint: &Endpoint,
    address: SocketAddr,
    host: &str,
    answer: &Answer,
) -> Option<Found> {
    let allowed = match answer.status {
        200 if answer.body.contains("\"moonraker_version\"") => true,
        401 if answer.body.contains("Unauthorized") => false,
        _ => return None,
    };
    let name = allowed
        .then(|| get(endpoint, address, "printer/info", CONNECT_TIMEOUT))
        .flatten()
        .and_then(|answer| serde_json::from_str::<PrinterInfo>(&answer.body).ok())
        .map(|info| info.result.hostname)
        .filter(|name| !name.is_empty());
    Some(Found {
        host: host.to_owned(),
        name,
        allowed,
    })
}

#[derive(Deserialize)]
struct PrinterInfo {
    result: PrinterInfoResult,
}

#[derive(Deserialize)]
struct PrinterInfoResult {
    hostname: String,
}

/// HTTP/1.0, so the answer isn't chunked and ends with the connection.
pub(crate) fn get(
    endpoint: &Endpoint,
    address: SocketAddr,
    path: &str,
    timeout: Duration,
) -> Option<Answer> {
    let mut stream = TcpStream::connect_timeout(&address, timeout).ok()?;
    stream.set_read_timeout(Some(ANSWER_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(ANSWER_TIMEOUT)).ok()?;
    let request = format!(
        "GET {}/{path} HTTP/1.0\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        endpoint.base_path(),
        endpoint.host,
        endpoint.port
    );
    stream.write_all(request.as_bytes()).ok()?;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let mut answer = Vec::new();
    let mut part = [0; 512];
    while answer.len() < MAX_ANSWER && Instant::now() < deadline {
        match stream.read(&mut part) {
            Ok(0) | Err(_) => break,
            Ok(length) => answer.extend_from_slice(&part[..length]),
        }
    }
    let answer = String::from_utf8_lossy(&answer);
    let (head, body) = answer.split_once("\r\n\r\n")?;
    Some(Answer {
        status: head
            .strip_prefix("HTTP/1.")?
            .split(' ')
            .nth(1)?
            .parse()
            .ok()?,
        body: body.to_owned(),
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Answers HTTP requests like Moonraker until the process ends.
    pub fn serve(listener: TcpListener, status: &'static str, info: &'static str) {
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 1024];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]);
                let body = if request.starts_with("GET /printer/info ") {
                    r#"{"result":{"hostname":"voron","state":"ready"}}"#
                } else {
                    info
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nServer: test\r\n\r\n{body}");
            }
        });
    }

    fn server(status: &'static str, info: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        serve(listener, status, info);
        host
    }

    #[test]
    fn checks_an_address() {
        let host = server("200 OK", r#"{"result":{"moonraker_version":"v0.9"}}"#);
        let found = check(&host).unwrap();
        assert_eq!(
            (found.name.as_deref(), found.allowed),
            (Some("voron"), true)
        );

        let host = server(
            "401 Unauthorized",
            r#"{"error":{"message":"Unauthorized"}}"#,
        );
        assert!(!check(&host).unwrap().allowed);

        let host = server("200 OK", "<html>");
        assert!(check(&host).unwrap_err().contains("isn't Moonraker"));
        assert!(check("127.0.0.1:9").unwrap_err().contains("No answer"));
    }

    #[test]
    fn searches_the_network() {
        // Other tests don't use Moonraker's port, but a real server might.
        let Ok(listener) = TcpListener::bind("127.0.0.77:7125") else {
            return;
        };
        serve(
            listener,
            "200 OK",
            r#"{"result":{"moonraker_version":"v0.9"}}"#,
        );
        let mut found = Vec::new();
        let mut last = 0.0;
        search(
            Ipv4Addr::LOCALHOST,
            |server| found.push(server),
            |part| last = part,
            || false,
        );
        assert!(found.iter().any(|server| server.host == "127.0.0.77"));
        assert_eq!(last, 1.0);

        let started = Instant::now();
        search(Ipv4Addr::new(192, 0, 2, 1), |_| {}, |_| {}, || true);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
