use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::mpsc::{self, Receiver},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::rx0::{decode_hex, encode_hex};

pub(crate) const UNMINEABLE: &str = "rx.unmineable.com:3333";
const WORKER: &str = "m1pro-metal";
const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_MESSAGE: u64 = 16 * 1024;
pub(crate) const NONCE_OFFSET: usize = 39;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Job {
    pub id: String,
    pub blob: Vec<u8>,
    pub seed: [u8; 32],
    pub target: u64,
    pub height: Option<u64>,
}

#[derive(Deserialize)]
struct WireJob {
    job_id: String,
    blob: String,
    seed_hash: String,
    target: String,
    algo: Option<String>,
    height: Option<u64>,
}

impl Job {
    fn parse(value: Value) -> Result<Self, Box<dyn Error>> {
        let wire: WireJob = serde_json::from_value(value)?;
        if wire.algo.as_deref().is_some_and(|algo| algo != "rx/0") {
            return Err("Pool requested an algorithm other than rx/0".into());
        }
        if wire.job_id.is_empty() {
            return Err("Pool returned an empty job ID".into());
        }
        let blob = decode_hex(&wire.blob)?;
        if !(NONCE_OFFSET + 4..=408).contains(&blob.len()) {
            return Err("Unexpected RandomX job blob length".into());
        }
        let seed = decode_hex(&wire.seed_hash)?
            .try_into()
            .map_err(|_| "RandomX jobs require a 32-byte seed")?;
        Ok(Self {
            id: wire.job_id,
            blob,
            seed,
            target: parse_target(&wire.target)?,
            height: wire.height,
        })
    }

    pub fn accepts(&self, hash: &[u8; 32]) -> bool {
        let tail = u64::from_le_bytes(hash[24..].try_into().unwrap());
        tail < self.target
    }

    pub fn difficulty(&self) -> u64 {
        u64::MAX / self.target
    }

    pub fn nonce_range(&self) -> (u64, u64) {
        let nonce = u32::from_le_bytes(
            self.blob[NONCE_OFFSET..NONCE_OFFSET + 4]
                .try_into()
                .unwrap(),
        );
        // XMRig treats a nonzero placeholder as an allocated 24-bit nonce lane.
        if nonce == 0 {
            (0, 1u64 << 32)
        } else {
            let first = u64::from(nonce & 0xff00_0000);
            (first, first + (1 << 24))
        }
    }
}

fn parse_target(hex: &str) -> Result<u64, Box<dyn Error>> {
    let raw = decode_hex(hex)?;
    let threshold = match raw.len() {
        4 => {
            let compact = u32::from_le_bytes(raw.try_into().unwrap());
            if compact == 0 {
                return Err("Pool returned a zero target".into());
            }
            u64::MAX / u64::from(u32::MAX / compact)
        }
        8 => u64::from_le_bytes(raw.try_into().unwrap()),
        _ => return Err("Pool target must contain four or eight bytes".into()),
    };
    if threshold == 0 {
        return Err("Pool returned a zero target".into());
    }
    Ok(threshold)
}

pub(crate) fn sol_login(address: &str) -> Result<String, Box<dyn Error>> {
    const BASE58: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    if !(32..=44).contains(&address.len()) {
        return Err("Expected a public Solana address in Base58".into());
    }
    let mut decoded = [0u8; 32];
    for character in address.bytes() {
        let mut carry = BASE58
            .iter()
            .position(|&digit| digit == character)
            .ok_or("Invalid Base58 in the Solana address")? as u16;
        for byte in decoded.iter_mut().rev() {
            carry += u16::from(*byte) * 58;
            *byte = carry as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return Err("Solana address exceeds 32 bytes".into());
        }
    }
    let leading_ones = address.bytes().take_while(|&byte| byte == b'1').count();
    if leading_ones != decoded.iter().take_while(|&&byte| byte == 0).count() {
        return Err("Solana address must decode to 32 bytes".into());
    }
    Ok(format!("SOL:{address}.{WORKER}"))
}

pub(crate) struct Client {
    socket: TcpStream,
    reader: Option<JoinHandle<()>>,
    incoming: Receiver<io::Result<Value>>,
    sequence: u64,
    session: String,
    advertises_algo: bool,
    pub job: Job,
    keepalive_at: Instant,
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        // Closing the receiver also releases a reader blocked on its bounded queue.
        let (_, replacement) = mpsc::channel();
        drop(std::mem::replace(&mut self.incoming, replacement));
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn receive_messages(
    mut socket: BufReader<TcpStream>,
) -> (Receiver<io::Result<Value>>, JoinHandle<()>) {
    let (sender, receiver) = mpsc::sync_channel(64);
    let reader = thread::spawn(move || {
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut socket)
                .take(MAX_MESSAGE + 1)
                .read_until(b'\n', &mut line);
            let message = match read {
                Ok(0) => break,
                Ok(_) if line.len() as u64 <= MAX_MESSAGE && line.ends_with(b"\n") => {
                    serde_json::from_slice(&line).map_err(io::Error::other)
                }
                Ok(_) => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid Stratum frame",
                )),
                Err(error) => Err(error),
            };
            let fatal = message.is_err();
            if sender.send(message).is_err() || fatal {
                break;
            }
        }
    });
    (receiver, reader)
}

fn recv(receiver: &Receiver<io::Result<Value>>, remaining: Duration) -> io::Result<Value> {
    receiver
        .recv_timeout(remaining)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "Pool response timed out")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Pool closed the connection")
            }
        })?
}

fn send(socket: &mut TcpStream, id: u64, method: &str, params: Value) -> io::Result<()> {
    let mut frame = serde_json::to_vec(&json!({
        "id": id, "jsonrpc": "2.0", "method": method, "params": params,
    }))
    .map_err(io::Error::other)?;
    frame.push(b'\n');
    socket.write_all(&frame)
}

fn response_error(value: &Value) -> Option<String> {
    let error = value.get("error").filter(|error| !error.is_null())?;
    Some(
        error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| error.to_string(), str::to_owned),
    )
}

impl Client {
    pub fn connect(endpoint: &str, login: &str) -> Result<Self, Box<dyn Error>> {
        let addresses = endpoint.to_socket_addrs()?;
        let mut last_error =
            io::Error::new(io::ErrorKind::NotFound, "Pool DNS returned no address");
        let mut connected = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, TIMEOUT) {
                Ok(socket) => {
                    connected = Some(socket);
                    break;
                }
                Err(error) => last_error = error,
            }
        }
        let mut socket = connected.ok_or(last_error)?;
        socket.set_nodelay(true)?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        send(
            &mut socket,
            1,
            "login",
            json!({
                "login": login, "pass": "x", "agent": "randomx-metal-probe/0.1.0", "algo": ["rx/0"]
            }),
        )?;

        // Read exactly one framed login response. Reuse the same buffered reader
        // for asynchronous messages, including any job coalesced with the response.
        let mut reader = BufReader::new(socket.try_clone()?);
        let mut frame = Vec::new();
        socket.set_read_timeout(Some(TIMEOUT))?;
        (&mut reader)
            .take(MAX_MESSAGE + 1)
            .read_until(b'\n', &mut frame)?;
        if frame.len() as u64 > MAX_MESSAGE || !frame.ends_with(b"\n") {
            return Err("Incomplete Stratum login response".into());
        }
        let reply: Value = serde_json::from_slice(&frame)?;
        if let Some(error) = response_error(&reply) {
            return Err(format!("Pool rejected login: {error}").into());
        }
        if reply.get("id").and_then(Value::as_u64) != Some(1) {
            return Err("Unexpected Stratum login response ID".into());
        }
        let result = &reply["result"];
        let session = result["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Pool did not return a session ID")?
            .to_owned();
        let job = Job::parse(result["job"].clone())?;
        let advertises_algo = result["extensions"].as_array().is_some_and(|extensions| {
            extensions
                .iter()
                .any(|extension| extension.as_str() == Some("algo"))
        });
        socket.set_read_timeout(None)?;
        let (incoming, reader) = receive_messages(reader);
        Ok(Self {
            socket,
            reader: Some(reader),
            incoming,
            sequence: 1,
            session,
            advertises_algo,
            job,
            keepalive_at: Instant::now() + Duration::from_secs(25),
        })
    }

    fn update(&mut self, message: &Value) -> Result<(), Box<dyn Error>> {
        if message["method"].as_str() == Some("job") {
            self.job = Job::parse(message["params"].clone())?;
        }
        Ok(())
    }

    pub fn refresh(&mut self) -> Result<(), Box<dyn Error>> {
        loop {
            match self.incoming.try_recv() {
                Ok(message) => self.update(&message?)?,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(
                        io::Error::new(io::ErrorKind::UnexpectedEof, "Pool disconnected").into(),
                    );
                }
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Box<dyn Error>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("Stratum request ID exhausted")?;
        let id = self.sequence;
        send(&mut self.socket, id, method, params)?;
        let until = Instant::now() + TIMEOUT;
        loop {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(
                    io::Error::new(io::ErrorKind::TimedOut, "Pool response timed out").into(),
                );
            }
            let answer = recv(&self.incoming, remaining)?;
            self.update(&answer)?;
            if answer["id"].as_u64() == Some(id) {
                return Ok(answer);
            }
        }
    }

    pub fn keepalive(&mut self) -> Result<(), Box<dyn Error>> {
        if Instant::now() >= self.keepalive_at {
            let answer = self.call("keepalived", json!({"id": self.session}))?;
            if let Some(error) = response_error(&answer) {
                return Err(format!("Pool rejected keepalive: {error}").into());
            }
            self.keepalive_at = Instant::now() + Duration::from_secs(25);
        }
        Ok(())
    }

    pub fn submit(
        &mut self,
        job: &Job,
        nonce: u32,
        hash: &[u8; 32],
    ) -> Result<Result<(), String>, Box<dyn Error>> {
        let mut params = json!({
            "id": self.session, "job_id": job.id, "nonce": encode_hex(&nonce.to_le_bytes()),
            "result": encode_hex(hash),
        });
        if self.advertises_algo {
            params["algo"] = json!("rx/0");
        }
        let reply = self.call("submit", params)?;
        if let Some(error) = response_error(&reply) {
            return Ok(Err(error));
        }
        if reply["result"]["status"].as_str() == Some("OK") {
            Ok(Ok(()))
        } else {
            Err("Pool did not acknowledge the share".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_target_matches_xmrig_and_checks_little_endian_tail() {
        let target = parse_target("c5a70000").unwrap();
        assert_eq!(u64::MAX / target, 100_001);
        let job = Job {
            id: "job".into(),
            blob: vec![],
            seed: [0; 32],
            target,
            height: None,
        };
        let mut hash = [0u8; 32];
        hash[24..].copy_from_slice(&(target - 1).to_le_bytes());
        assert!(job.accepts(&hash));
        hash[24..].copy_from_slice(&target.to_le_bytes());
        assert!(!job.accepts(&hash));
        assert!(parse_target("00000000").is_err());
        assert_eq!(parse_target("ffffffffffffffff").unwrap(), u64::MAX);
    }

    #[test]
    fn sol_address_must_be_canonical_and_32_bytes() {
        assert!(sol_login("So11111111111111111111111111111111111111112").is_ok());
        assert!(sol_login(&"1".repeat(33)).is_err());
        assert!(sol_login(&"z".repeat(44)).is_err());
        assert!(sol_login("0o11111111111111111111111111111111111111112").is_err());
    }
}
