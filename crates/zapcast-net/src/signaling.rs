//! Line-delimited JSON over TCP with optional per-message HMAC (§4.3, §12.13).
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::Duration;
use zapcast_core::pairing;
use zapcast_core::proto::{Envelope, Message};

#[derive(Debug)]
pub enum SignalError {
    Io(std::io::Error),
    Closed,
    BadMessage(String),
    BadMac,
}

impl std::fmt::Display for SignalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignalError::Io(e) => write!(f, "network error: {e}"),
            SignalError::Closed => write!(f, "connection closed"),
            SignalError::BadMessage(m) => write!(f, "bad message: {m}"),
            SignalError::BadMac => write!(f, "message authentication failed"),
        }
    }
}
impl std::error::Error for SignalError {}
impl From<std::io::Error> for SignalError {
    fn from(e: std::io::Error) -> Self {
        SignalError::Io(e)
    }
}

/// One signaling connection. Writes go through `send`, reads through `recv`.
pub struct Conn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    auth: Option<([u8; 32], String)>,
    pub peer: SocketAddr,
}

impl Conn {
    pub fn new(stream: TcpStream) -> std::io::Result<Self> {
        stream.set_nodelay(true)?;
        let peer = stream.peer_addr()?;
        Ok(Conn { reader: BufReader::new(stream.try_clone()?), writer: stream, auth: None, peer })
    }

    pub fn connect(addr: SocketAddr, timeout: Duration) -> std::io::Result<Self> {
        Conn::new(TcpStream::connect_timeout(&addr, timeout)?)
    }

    /// From now on every message is signed and every received message must verify.
    pub fn set_auth(&mut self, key: [u8; 32], conn_nonce: String) {
        self.auth = Some((key, conn_nonce));
    }

    pub fn is_authenticated(&self) -> bool {
        self.auth.is_some()
    }

    /// Sets the timeout on the handle `recv` reads from. On Windows a cloned
    /// socket handle does not reliably share SO_RCVTIMEO, so set it on both.
    pub fn set_read_timeout(&self, t: Option<Duration>) -> std::io::Result<()> {
        self.reader.get_ref().set_read_timeout(t)?;
        self.writer.set_read_timeout(t)
    }

    /// A second handle for writing from another thread.
    pub fn writer(&self) -> std::io::Result<ConnWriter> {
        Ok(ConnWriter { stream: self.writer.try_clone()?, auth: self.auth.clone() })
    }

    pub fn send(&mut self, msg: Message) -> Result<(), SignalError> {
        write_msg(&mut self.writer, &self.auth, msg)
    }

    /// Blocks until a message arrives. A read timeout surfaces as `Io(WouldBlock/TimedOut)`.
    pub fn recv(&mut self) -> Result<Message, SignalError> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line)?;
        if n == 0 {
            return Err(SignalError::Closed);
        }
        if line.len() > 64 * 1024 {
            return Err(SignalError::BadMessage("too long".into()));
        }
        let env = Envelope::from_line(&line).map_err(|e| SignalError::BadMessage(e.to_string()))?;
        if let Some((key, nonce)) = &self.auth {
            let ok = env.mac.as_deref().is_some_and(|m| pairing::verify_message(key, nonce, &Envelope::mac_input(&env.msg), m));
            if !ok {
                return Err(SignalError::BadMac);
            }
        }
        Ok(env.msg)
    }

    pub fn shutdown(&self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.writer.local_addr()
    }
}

fn write_msg(w: &mut TcpStream, auth: &Option<([u8; 32], String)>, msg: Message) -> Result<(), SignalError> {
    let mac = auth.as_ref().map(|(k, n)| pairing::message_mac(k, n, &Envelope::mac_input(&msg)));
    w.write_all(Envelope { msg, mac }.to_line().as_bytes())?;
    Ok(())
}

pub struct ConnWriter {
    stream: TcpStream,
    auth: Option<([u8; 32], String)>,
}

impl ConnWriter {
    pub fn send(&mut self, msg: Message) -> Result<(), SignalError> {
        write_msg(&mut self.stream, &self.auth, msg)
    }
    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Bind the signaling listener; tries `preferred` first, then any free port.
pub fn listen(ip: std::net::IpAddr, preferred: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((ip, preferred)).or_else(|_| TcpListener::bind((ip, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn pair() -> (Conn, Conn) {
        let l = listen(Ipv4Addr::LOCALHOST.into(), 0).unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || Conn::new(l.accept().unwrap().0).unwrap());
        let c = Conn::connect(addr, Duration::from_secs(2)).unwrap();
        (c, t.join().unwrap())
    }

    #[test]
    fn plain_and_signed_messages() {
        let (mut a, mut b) = pair();
        a.send(Message::Ping { t1: 5 }).unwrap();
        assert_eq!(b.recv().unwrap(), Message::Ping { t1: 5 });
        let key = [3u8; 32];
        a.set_auth(key, "n1".into());
        b.set_auth(key, "n1".into());
        a.send(Message::Stop).unwrap();
        assert_eq!(b.recv().unwrap(), Message::Stop);
        // a peer with the wrong key is rejected
        a.set_auth([4u8; 32], "n1".into());
        a.send(Message::Stop).unwrap();
        assert!(matches!(b.recv(), Err(SignalError::BadMac)));
        drop(a);
        assert!(matches!(b.recv(), Err(SignalError::Closed) | Err(SignalError::Io(_))));
    }
}
