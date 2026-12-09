//! Local SOCKS5 front for the phone, used by the split-tunnel engine (sing-box).
//!
//! The phone's proxy can only be reached through `adb forward` (TCP). A SOCKS5 client such as
//! sing-box would send UDP to an address on the *phone*, which the PC can't reach. So sing-box talks
//! to this relay instead:
//!   * CONNECT       -> passed straight on to the phone's SOCKS5 proxy,
//!   * UDP ASSOCIATE -> every datagram is wrapped into a "udpgw" TCP frame for the phone's UDP gateway
//!                      (the same protocol tun2proxy speaks, see UdpGateway.kt) and replies are unwrapped.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FLAG_KEEPALIVE: u8 = 0x01;
const FLAG_DATA: u8 = 0x02;
/// one UDP flow per association: every destination shares one socket on the phone (full cone)
const CONN_ID: u16 = 1;

pub struct Relay {
    stop: Arc<AtomicBool>,
}

impl Relay {
    /// Listen on 127.0.0.1:`listen_port`; the phone's proxy is on `phone_port`, its UDP gateway on `gw_port`.
    pub fn start(listen_port: u16, phone_port: u16, gw_port: u16) -> io::Result<Relay> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, listen_port))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((c, _)) => {
                        let st2 = st.clone();
                        std::thread::spawn(move || {
                            let _ = handle(c, phone_port, gw_port, st2);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(30))
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(Relay { stop })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn local(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// Read the ADDR + PORT part of a SOCKS5 message (raw bytes, domain length byte included).
fn read_addr(s: &mut impl Read, atyp: u8) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let n = match atyp {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l)?;
            out.push(l[0]);
            l[0] as usize
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "bad address type")),
    };
    let mut rest = vec![0u8; n + 2];
    s.read_exact(&mut rest)?;
    out.extend_from_slice(&rest);
    Ok(out)
}

fn handle(mut c: TcpStream, phone: u16, gw: u16, stop: Arc<AtomicBool>) -> io::Result<()> {
    c.set_nonblocking(false)?;
    c.set_nodelay(true)?;
    c.set_read_timeout(Some(Duration::from_secs(10)))?;

    let mut h = [0u8; 2];
    c.read_exact(&mut h)?;
    if h[0] != 5 {
        return Ok(());
    }
    let mut methods = vec![0u8; h[1] as usize];
    c.read_exact(&mut methods)?;
    c.write_all(&[5, 0])?;

    let mut head = [0u8; 4];
    c.read_exact(&mut head)?;
    let addr = read_addr(&mut c, head[3])?;
    match head[1] {
        1 => tcp_connect(c, phone, head, &addr),
        3 => udp_associate(c, gw, stop),
        _ => c.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]),
    }
}

fn fail(c: &mut TcpStream) -> io::Result<()> {
    c.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0])
}

fn tcp_connect(mut c: TcpStream, phone: u16, head: [u8; 4], addr: &[u8]) -> io::Result<()> {
    let mut p = match TcpStream::connect_timeout(&local(phone), Duration::from_secs(3)) {
        Ok(p) => p,
        Err(_) => return fail(&mut c),
    };
    p.set_nodelay(true)?;
    p.set_read_timeout(Some(Duration::from_secs(20)))?;
    p.write_all(&[5, 1, 0])?;
    let mut g = [0u8; 2];
    p.read_exact(&mut g)?;
    if g != [5, 0] {
        return fail(&mut c);
    }
    p.write_all(&head)?;
    p.write_all(addr)?;
    let mut rh = [0u8; 4];
    p.read_exact(&mut rh)?;
    let ra = read_addr(&mut p, rh[3])?;
    c.write_all(&rh)?;
    c.write_all(&ra)?;
    if rh[1] != 0 {
        return Ok(());
    }
    c.set_read_timeout(None)?;
    p.set_read_timeout(None)?;
    pipe(c, p);
    Ok(())
}

/// Copy both directions until either side closes.
fn pipe(a: TcpStream, b: TcpStream) {
    let (Ok(mut a2), Ok(mut b2)) = (a.try_clone(), b.try_clone()) else { return };
    let (mut a1, mut b1) = (a, b);
    let t = std::thread::spawn(move || {
        let _ = io::copy(&mut b2, &mut a2);
        let _ = a2.shutdown(Shutdown::Both);
        let _ = b2.shutdown(Shutdown::Both);
    });
    let _ = io::copy(&mut a1, &mut b1);
    let _ = b1.shutdown(Shutdown::Both);
    let _ = a1.shutdown(Shutdown::Both);
    let _ = t.join();
}

fn udp_associate(mut c: TcpStream, gw: u16, stop: Arc<AtomicBool>) -> io::Result<()> {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    udp.set_read_timeout(Some(Duration::from_millis(400)))?;
    let port = udp.local_addr()?.port();
    let gwc = match TcpStream::connect_timeout(&local(gw), Duration::from_secs(3)) {
        Ok(g) => g,
        Err(_) => return fail(&mut c),
    };
    gwc.set_nodelay(true)?;
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, (port >> 8) as u8, port as u8])?;
    c.set_read_timeout(None)?;

    let alive = Arc::new(AtomicBool::new(true));
    let client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));

    // client -> phone
    let t_up = {
        let (udp, mut g, alive, client, stop) =
            (udp.try_clone()?, gwc.try_clone()?, alive.clone(), client.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 65_536];
            while alive.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
                let (n, from) = match udp.recv_from(&mut buf) {
                    Ok(x) => x,
                    Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                    Err(_) => break,
                };
                {
                    // the first sender owns this association; datagrams from any other local
                    // program are dropped (they must not steal the replies or inject traffic)
                    let mut c = client.lock().unwrap();
                    let first: Option<SocketAddr> = *c;
                    match first {
                        None => *c = Some(from),
                        Some(f) if f != from => continue,
                        _ => {}
                    }
                }
                if let Some(frame) = socks_to_frame(&buf[..n]) {
                    if g.write_all(&frame).is_err() {
                        break;
                    }
                }
            }
            alive.store(false, Ordering::SeqCst);
            let _ = g.shutdown(Shutdown::Both);
        })
    };

    // phone -> client
    let t_down = {
        let (udp, mut g, alive, client) = (udp.try_clone()?, gwc.try_clone()?, alive.clone(), client.clone());
        std::thread::spawn(move || {
            loop {
                let mut len = [0u8; 2];
                if g.read_exact(&mut len).is_err() {
                    break;
                }
                let n = u16::from_be_bytes(len) as usize;
                let mut p = vec![0u8; n];
                if g.read_exact(&mut p).is_err() {
                    break;
                }
                if let Some(dg) = frame_to_socks(&p) {
                    if let Some(to) = *client.lock().unwrap() {
                        let _ = udp.send_to(&dg, to);
                    }
                }
            }
            alive.store(false, Ordering::SeqCst);
        })
    };

    // the association lives as long as this TCP connection does
    let mut sink = [0u8; 64];
    loop {
        if stop.load(Ordering::SeqCst) || !alive.load(Ordering::SeqCst) {
            break;
        }
        c.set_read_timeout(Some(Duration::from_millis(500)))?;
        match c.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    alive.store(false, Ordering::SeqCst);
    let _ = gwc.shutdown(Shutdown::Both);
    let _ = t_up.join();
    let _ = t_down.join();
    Ok(())
}

/// SOCKS5 UDP datagram (RSV RSV FRAG ATYP ADDR PORT DATA) -> udpgw frame (LEN FLAGS CONNID ATYP ADDR PORT DATA).
fn socks_to_frame(d: &[u8]) -> Option<Vec<u8>> {
    if d.len() < 4 || d[2] != 0 {
        return None; // fragmented datagrams are not supported
    }
    let alen = match d[3] {
        1 => 4,
        4 => 16,
        3 => 1 + *d.get(4)? as usize,
        _ => return None,
    };
    let body_start = 3; // ATYP onwards
    let data_start = 4 + alen + 2;
    if d.len() < data_start {
        return None;
    }
    let payload = &d[body_start..];
    let len = 3 + payload.len();
    if len > u16::MAX as usize {
        return None;
    }
    let mut f = Vec::with_capacity(2 + len);
    f.extend_from_slice(&(len as u16).to_be_bytes());
    f.push(FLAG_DATA);
    f.extend_from_slice(&CONN_ID.to_be_bytes());
    f.extend_from_slice(payload);
    Some(f)
}

/// udpgw frame payload (FLAGS CONNID ATYP ADDR PORT DATA) -> SOCKS5 UDP datagram.
fn frame_to_socks(p: &[u8]) -> Option<Vec<u8>> {
    if p.len() < 4 || p[0] & FLAG_DATA == 0 || p[0] == FLAG_KEEPALIVE {
        return None;
    }
    let mut d = Vec::with_capacity(p.len() + 4);
    d.extend_from_slice(&[0, 0, 0]);
    d.extend_from_slice(&p[3..]);
    Some(d)
}
