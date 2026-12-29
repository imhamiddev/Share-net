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

use crate::pool::{Pool,Backend};

const FLAG_DATA: u8 = 0x02;
/// one UDP flow per association: every destination shares one socket on the phone (full cone)
const CONN_ID: u16 = 1;

const MAX_CLIENTS: usize = 256;
type Clients = Arc<Mutex<std::collections::HashMap<SocketAddr, TcpStream>>>;

pub struct Relay {
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
    clients: Clients,
    pool: Arc<Pool>,
    lanes: Mutex<Vec<Relay>>,
    listener: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Relay {
    #[cfg(test)]
    pub fn address(&self)->SocketAddr {self.addr}
    /// Block in accept instead of sleeping between connections. A local wake-up releases it on stop.
    pub fn start(listen_port: u16, pool: Arc<Pool>) -> io::Result<Relay> {
        Self::listen(listen_port,pool,None)
    }

    /// A dedicated loopback port for each download path. Enforce the same quotas and
    /// availability as the main tunnel, including on already-open HTTP connections.
    pub fn add_lane(&self, b: &Arc<Backend>) -> io::Result<()> {
        let mut lanes = self.lanes.lock().unwrap();
        if self.stop.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let lane = Self::listen(0, self.pool.clone(), Some(b.serial.clone()))?;
        b.meter.lane.store(lane.addr.port(), Ordering::SeqCst);
        lanes.push(lane);
        Ok(())
    }

    fn listen(listen_port: u16, pool: Arc<Pool>, only: Option<String>) -> io::Result<Relay> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, listen_port))?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let clients = Clients::default();
        let (st, sockets, phones) = (stop.clone(), clients.clone(), pool.clone());
        let thread = std::thread::Builder::new().spawn(move || {
            while !st.load(Ordering::SeqCst) {
                let Ok((c, peer)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                if st.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(control) = c.try_clone() else { continue };
                {
                    let mut active = sockets.lock().unwrap();
                    if active.len() >= MAX_CLIENTS {
                        continue;
                    }
                    active.insert(peer, control);
                }
                let (st, pool, active) = (st.clone(), phones.clone(), sockets.clone());
                let target = only.clone();
                let worker = std::thread::Builder::new().spawn(move || {
                    let _ = handle(c, pool, st, target.as_deref());
                    active.lock().unwrap().remove(&peer);
                });
                if worker.is_err() {
                    sockets.lock().unwrap().remove(&peer);
                }
            }
        })?;
        Ok(Relay { stop, addr, clients, pool, lanes: Default::default(), listener: Mutex::new(Some(thread)) })
    }

    pub fn stop(&self) {
        if self.stop.swap(true, Ordering::SeqCst) { return; }
        self.lanes.lock().unwrap().clear();
        let wake = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        if wake.is_ok() {
            if let Some(thread) = self.listener.lock().unwrap().take() { let _ = thread.join(); }
        }
        for client in self.clients.lock().unwrap().values() {
            let _ = client.shutdown(Shutdown::Both);
        }
        for flow in self.pool.open_flows() { flow.kill(); }
    }
}

impl Drop for Relay {
    fn drop(&mut self) { self.stop(); }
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
            if l[0] == 0 { return Err(io::ErrorKind::InvalidData.into()); }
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

fn handle(mut c: TcpStream, pool: Arc<Pool>, stop: Arc<AtomicBool>, only: Option<&str>) -> io::Result<()> {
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
    if !methods.contains(&0) {
        return c.write_all(&[5, 0xff]);
    }
    c.write_all(&[5, 0])?;

    let mut head = [0u8; 4];
    c.read_exact(&mut head)?;
    if head[0] != 5 || head[2] != 0 {
        return fail(&mut c);
    }
    let addr = read_addr(&mut c, head[3])?;
    match head[1] {
        1 => tcp_connect(c, &pool, head, &addr, only),
        3 if only.is_none() => udp_associate(c, &pool, stop),
        _ => c.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]),
    }
}

/// Connect to one phone's SOCKS5 proxy and finish the greeting.
fn open_socks(port: u16,timeout:Duration) -> io::Result<TcpStream> {
    let mut p = TcpStream::connect_timeout(&local(port), Duration::from_secs(3))?;
    p.set_nodelay(true)?;
    p.set_read_timeout(Some(timeout))?;
    p.write_all(&[5, 1, 0])?;
    let mut g = [0u8; 2];
    p.read_exact(&mut g)?;
    if g != [5, 0] {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad greeting"));
    }
    Ok(p)
}

fn fail(c: &mut TcpStream) -> io::Result<()> {
    c.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0])
}

/// "1.2.3.4" / "example.com" and the port, out of the raw ADDR + PORT bytes of a SOCKS5 request.
fn dest_of(atyp: u8, addr: &[u8]) -> Option<(String, u16)> {
    let n = addr.len();
    if n < 2 {
        return None;
    }
    let port = u16::from_be_bytes([addr[n - 2], addr[n - 1]]);
    let host = match atyp {
        1 if n == 6 => format!("{}.{}.{}.{}", addr[0], addr[1], addr[2], addr[3]),
        3 if n > 3 => String::from_utf8_lossy(&addr[1..n - 2]).to_string(),
        _ => return None,
    };
    Some((host, port))
}

fn dial(b: &Backend, head: [u8; 4], addr: &[u8], timeout: Duration) -> io::Result<TcpStream> {
    let adapter = *b.adapter.lock().unwrap();
    if let Some(nic) = adapter {
        let (h, port) = dest_of(head[3], addr).ok_or(io::ErrorKind::InvalidData)?;
        let p = nic.tcp(&h, port, timeout)?;
        p.set_nodelay(true)?;
        return Ok(p);
    }
    let mut p = open_socks(b.socks, timeout).inspect_err(|_| b.alive.store(false, Ordering::SeqCst))?;
    p.write_all(&head)?;
    p.write_all(addr)?;
    let mut rh = [0; 4];
    p.read_exact(&mut rh)?;
    if rh[..3] != [5, 0, 0] {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    read_addr(&mut p, rh[3])?;
    Ok(p)
}

/// End-to-end TCP handshake, including the phone hop. Never probe through another source.
pub fn latency(b: &Backend) -> Option<u32> {
    for ip in [[1, 1, 1, 1], [8, 8, 8, 8]] {
        if !b.enabled.load(Ordering::Relaxed) || b.meter.exhausted() {
            break;
        }
        let mut addr = [0, 0, 0, 0, 1, 187];
        addr[..4].copy_from_slice(&ip);
        let now = std::time::Instant::now();
        if dial(b, [5, 1, 0, 1], &addr, Duration::from_millis(2400)).is_ok() {
            return Some(now.elapsed().as_millis().max(1) as u32);
        }
    }
    None
}

fn tcp_connect(mut c: TcpStream, pool: &Pool, head: [u8; 4], addr: &[u8], only: Option<&str>) -> io::Result<()> {
    let dest = dest_of(head[3], addr);
    let pinned = match (&dest, pool.has_pins() && only.is_none()) {
        (Some((h, p)), true) => {
            crate::procmap::lookup(h, *p, Duration::from_millis(500)).and_then(|app| pool.pin_of(&app))
        }
        _ => None,
    };
    let mut skip = Vec::new();
    let since = std::time::Instant::now();
    let (p, lease) = loop {
        let key = &addr[..addr.len().saturating_sub(2)];
        let chosen = if let Some(id) = only {
            pool.pick_pinned(id, false, &skip)
        } else {
            pinned
                .as_deref()
                .and_then(|id| pool.pick_pinned(id, false, &skip))
                .or_else(|| pool.pick(Some(key), false, &skip))
        };
        let Some(lease) = chosen else { return fail(&mut c) };
        match dial(lease.backend(), head, addr, Duration::from_secs(10)) {
            Ok(p) if lease.backend().usable() => break (p, lease),
            _ => {
                skip.push(pool.index_of(lease.backend()).unwrap_or(0));
                if only.is_some() || skip.len() >= pool.len() || since.elapsed() > Duration::from_secs(12) {
                    return fail(&mut c);
                }
            }
        }
    };
    c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    c.set_read_timeout(None)?;
    p.set_read_timeout(None)?;
    let label = dest.map(|(h, pt)| format!("{h}:{pt}")).unwrap_or_default();
    let guard = pool.begin(lease.backend(), label, if only.is_some() { "ShareNet".into() } else { String::new() });
    guard.flow.hold(&c, &p);
    pipe(c, p, &guard.flow);
    Ok(())
}

/// Copy both directions until either side closes, counting the bytes of the connection.
fn pipe(a: TcpStream, b: TcpStream, flow: &Arc<crate::pool::Flow>) {
    let (Ok(mut a2), Ok(mut b2)) = (a.try_clone(), b.try_clone()) else { return };
    let (mut a1, mut b1) = (a, b);
    let f2 = flow.clone();
    let t = std::thread::spawn(move || {
        copy_counting(&mut b2, &mut a2, &f2.down,&f2.backend,true);
        let _ = a2.shutdown(Shutdown::Both);
        let _ = b2.shutdown(Shutdown::Both);
    });
    copy_counting(&mut a1, &mut b1, &flow.up,&flow.backend,false);
    let _ = b1.shutdown(Shutdown::Both);
    let _ = a1.shutdown(Shutdown::Both);
    let _ = t.join();
}

fn copy_counting(
    from: &mut TcpStream,
    to: &mut TcpStream,
    counter: &std::sync::atomic::AtomicU64,
    b: &Backend,
    down: bool,
) {
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if !b.usable() || !b.meter.charge(n, down) || to.write_all(&buf[..n]).is_err() {
            break;
        }
        counter.fetch_add(n as u64, Ordering::Relaxed);
    }
}

fn udp_associate(mut c: TcpStream, pool: &Pool, stop: Arc<AtomicBool>) -> io::Result<()> {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    udp.set_read_timeout(Some(Duration::from_millis(400)))?;
    let port = udp.local_addr()?.port();
    // the whole association stays on one phone (one UDP "flow" per phone)
    let mut skip: Vec<usize> = Vec::new();
    let (gwc, _lease) = loop {
        let Some(lease) = pool.pick(None, true, &skip) else {
            return fail(&mut c);
        };
        let idx = pool.index_of(lease.backend()).unwrap_or(0);
        let nic = *lease.backend().adapter.lock().unwrap();
        if let Some(nic) = nic {
            if let Ok(net) = nic.udp() {
                return native_udp(c, udp, net, lease.backend(), stop);
            }
            skip.push(idx);
            continue;
        }
        match TcpStream::connect_timeout(&local(lease.backend().gw), Duration::from_secs(3)) {
            Ok(g) => break (g, lease),
            Err(_) => {
                skip.push(idx);
                if skip.len() >= pool.len() {
                    return fail(&mut c);
                }
            }
        }
    };
    gwc.set_nodelay(true)?;
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, (port >> 8) as u8, port as u8])?;
    c.set_read_timeout(None)?;

    let alive = Arc::new(AtomicBool::new(true));
    let client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));

    // client -> phone
    let t_up = {
        let b = _lease.backend().clone();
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
                let Some(frame) = socks_to_frame(&buf[..n]) else { continue };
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
                if !b.usable() || !b.meter.charge(payload_len(&buf[..n]), false) || g.write_all(&frame).is_err() {
                    break;
                }
            }
            alive.store(false, Ordering::SeqCst);
            let _ = g.shutdown(Shutdown::Both);
        })
    };

    // phone -> client
    let t_down = {
        let b = _lease.backend().clone();
        let (udp, mut g, alive, client) = (udp.try_clone()?, gwc.try_clone()?, alive.clone(), client.clone());
        std::thread::spawn(move || {
            let mut p = Vec::new();
            loop {
                let mut len = [0u8; 2];
                if g.read_exact(&mut len).is_err() {
                    break;
                }
                let n = u16::from_be_bytes(len) as usize;
                p.resize(n, 0);
                if g.read_exact(&mut p).is_err() {
                    break;
                }
                if let Some(dg) = frame_to_socks(&p) {
                    if let Some(to) = *client.lock().unwrap() {
                        if !b.usable() || !b.meter.charge(payload_len(&dg), true) {
                            break;
                        }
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
        if stop.load(Ordering::SeqCst) || !_lease.backend().usable() || !alive.load(Ordering::SeqCst) {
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

// Length after the validated SOCKS UDP header.
fn payload_len(d: &[u8]) -> usize {
    d.len().saturating_sub(match d[3] {
        1 => 10,
        4 => 22,
        _ => 7 + d[4] as usize,
    })
}

fn native_udp(
    mut c: TcpStream,
    local: UdpSocket,
    net: UdpSocket,
    b: &Backend,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    use std::net::ToSocketAddrs;
    let port = local.local_addr()?.port().to_be_bytes();
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, port[0], port[1]])?;
    c.set_nonblocking(true)?;
    net.set_read_timeout(Some(Duration::from_millis(250)))?;
    local.set_read_timeout(Some(Duration::from_millis(250)))?;
    let running = AtomicBool::new(true);
    let client = Mutex::new(None::<SocketAddr>);
    let peers = Mutex::new(std::collections::VecDeque::<SocketAddr>::new());
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let mut buf = vec![0u8; 65536];
            while running.load(Ordering::Relaxed) && b.usable() && !stop.load(Ordering::Relaxed) {
                let (n, peer) = match net.recv_from(&mut buf[10..]) {
                    Ok(v) => v,
                    Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => continue,
                    Err(_) => break,
                };
                let SocketAddr::V4(ip) = peer else { continue };
                if !peers.lock().unwrap().contains(&peer) {
                    continue;
                }
                let Some(to) = *client.lock().unwrap() else { continue };
                buf[3] = 1;
                buf[4..8].copy_from_slice(&ip.ip().octets());
                buf[8..10].copy_from_slice(&peer.port().to_be_bytes());
                if !b.meter.charge(n, true) {
                    break;
                }
                let _ = local.send_to(&buf[..10 + n], to);
            }
            running.store(false, Ordering::Relaxed);
        });
        let mut buf = vec![0u8; 65536];
        while running.load(Ordering::Relaxed) && b.usable() && !stop.load(Ordering::Relaxed) {
            match c.peek(&mut [0u8; 1]) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                _ => break,
            }
            let (n, from) = match local.recv_from(&mut buf) {
                Ok(v) => v,
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => continue,
                Err(_) => break,
            };
            let d = &buf[..n];
            if !d.starts_with(&[0, 0, 0]) || !valid_datagram(&d[3..]) {
                continue;
            }
            if *client.lock().unwrap().get_or_insert(from) != from {
                continue;
            }
            let len = payload_len(d);
            let Some((host, p)) = dest_of(d[3], &d[4..n - len]) else { continue };
            let Some(dst) = (host.as_str(), p).to_socket_addrs().ok().and_then(|mut a| a.find(SocketAddr::is_ipv4))
            else {
                continue;
            };
            if !b.meter.charge(len, false) {
                break;
            }
            {
                let mut seen = peers.lock().unwrap();
                if !seen.contains(&dst) {
                    if seen.len() >= 256 {
                        seen.pop_front();
                    }
                    seen.push_back(dst);
                }
            }
            let _ = net.send_to(&d[n - len..], dst);
        }
        running.store(false, Ordering::Relaxed);
    });
    Ok(())
}

fn valid_datagram(body: &[u8]) -> bool {
    let len = match body.first() {
        Some(1) => 4,
        Some(4) => 16,
        Some(3) if body.get(1).copied().unwrap_or(0) > 0 => 1 + body[1] as usize,
        _ => return false,
    };
    body.len() >= 1 + len + 2 && body[1 + len..3 + len] != [0, 0]
}

/// SOCKS5 UDP datagram (RSV RSV FRAG ATYP ADDR PORT DATA) -> udpgw frame (LEN FLAGS CONNID ATYP ADDR PORT DATA).
fn socks_to_frame(d: &[u8]) -> Option<Vec<u8>> {
    if !d.starts_with(&[0, 0, 0]) || !valid_datagram(&d[3..]) { return None; }
    let body_start = 3;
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
    if p.len() < 4 || p[0] != FLAG_DATA || p[1..3] != CONN_ID.to_be_bytes() || !valid_datagram(&p[3..]) {
        return None;
    }
    let mut d = Vec::with_capacity(p.len() + 4);
    d.extend_from_slice(&[0, 0, 0]);
    d.extend_from_slice(&p[3..]);
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dl::tests::fake_phone;
    use crate::pool::{Backend, Pool};
    use std::sync::atomic::AtomicU64;

    fn web() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut b = [0u8; 1024];
                    let _ = c.read(&mut b);
                    let _ = c.write_all(b"hello");
                    std::thread::sleep(Duration::from_millis(1500));
                });
            }
        });
        port
    }

    /// Open a SOCKS5 CONNECT to 127.0.0.1:`target` through the relay and keep the socket.
    fn through(relay: u16, target: u16, host: Option<&str>) -> Option<TcpStream> {
        let mut s = TcpStream::connect(("127.0.0.1", relay)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        s.write_all(&[5, 1, 0]).ok()?;
        let mut g = [0u8; 2];
        s.read_exact(&mut g).ok()?;
        let mut req = vec![5, 1, 0];
        match host {
            Some(h) => {
                req.push(3);
                req.push(h.len() as u8);
                req.extend_from_slice(h.as_bytes());
            }
            None => {
                req.push(1);
                req.extend_from_slice(&[127, 0, 0, 1]);
            }
        }
        req.extend_from_slice(&target.to_be_bytes());
        s.write_all(&req).ok()?;
        let mut r = [0u8; 10];
        s.read_exact(&mut r).ok()?;
        if r[1] != 0 {
            return None;
        }
        Some(s)
    }

    fn start(n: usize, sticky: bool) -> (u16, Arc<Pool>, Vec<Arc<AtomicU64>>, Relay) {
        let carried: Vec<Arc<AtomicU64>> = (0..n).map(|_| Arc::new(AtomicU64::new(0))).collect();
        let backends: Vec<Backend> = carried
            .iter()
            .enumerate()
            .map(|(i, c)| Backend::new(&format!("s{i}"), &format!("p{i}"), fake_phone(c.clone()), 0, false))
            .collect();
        let pool = Pool::new(backends, sticky);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let relay = Relay::start(port, pool.clone()).unwrap();
        (port, pool, carried, relay)
    }

    #[test]
    fn rejects_missing_method_and_closes_idle_clients() {
        let (port, _, _, relay) = start(1, false);
        let mut bad = TcpStream::connect(local(port)).unwrap();
        bad.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        bad.write_all(&[5, 1, 2]).unwrap();
        let mut response = [0; 2];
        bad.read_exact(&mut response).unwrap();
        assert_eq!(response, [5, 255]);
        let mut idle = TcpStream::connect(local(port)).unwrap();
        idle.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        idle.write_all(&[5, 1, 0]).unwrap();
        idle.read_exact(&mut response).unwrap();
        relay.stop();
        assert!(matches!(idle.read(&mut response), Ok(0) | Err(_)));
        assert!(TcpListener::bind(local(port)).is_ok());
    }

    #[test]
    fn udp_roundtrip_and_validation() {
        let packet = [0, 0, 0, 1, 127, 0, 0, 1, 0, 53, 42];
        let frame = socks_to_frame(&packet).unwrap();
        assert_eq!(frame_to_socks(&frame[2..]).unwrap(), packet);
        assert!(frame_to_socks(&frame[2..8]).is_none());
        assert!(socks_to_frame(&[0, 0, 0, 3, 0, 0, 53]).is_none());
        assert!(socks_to_frame(&packet[..9]).is_none());
    }

    #[test]
    fn connections_are_spread_evenly() {
        let (rp, pool, _, relay) = start(3, false);
        let w = web();
        let held: Vec<TcpStream> = (0..30).filter_map(|_| through(rp, w, None)).collect();
        assert_eq!(held.len(), 30);
        let loads: Vec<usize> = pool.list().iter().map(|b| b.active.load(Ordering::SeqCst)).collect();
        assert_eq!(loads.iter().sum::<usize>(), 30);
        for l in &loads {
            assert_eq!(*l, 10, "uneven spread: {loads:?}");
        }
        relay.stop();
    }

    #[test]
    fn sticky_keeps_a_site_on_one_phone() {
        let (rp, pool, _, relay) = start(3, true);
        let w = web();
        let held: Vec<TcpStream> = (0..12).filter_map(|_| through(rp, w, Some("localhost"))).collect();
        assert_eq!(held.len(), 12);
        let loads: Vec<usize> = pool.list().iter().map(|b| b.active.load(Ordering::SeqCst)).collect();
        assert_eq!(loads.iter().filter(|l| **l == 12).count(), 1, "not sticky: {loads:?}");
        relay.stop();
    }

    #[test]
    fn a_dead_phone_is_skipped() {
        let (rp, pool, _, relay) = start(3, false);
        // phone 1 stops answering: point it at a closed port
        let dead = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let mut backends: Vec<Backend> = Vec::new();
        for (i, b) in pool.list().iter().enumerate() {
            backends.push(Backend::new(&b.serial, &b.name, if i == 1 { dead } else { b.socks }, 0, false));
        }
        relay.stop();
        let pool2 = Pool::new(backends, false);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = l.local_addr().unwrap().port();
        drop(l);
        let relay2 = Relay::start(port2, pool2.clone()).unwrap();
        let w = web();
        let held: Vec<TcpStream> = (0..12).filter_map(|_| through(port2, w, None)).collect();
        let _ = rp;
        assert_eq!(held.len(), 12, "connections must still work with one dead phone");
        assert!(!pool2.list()[1].alive.load(Ordering::SeqCst), "the dead phone should be marked");
        assert_eq!(pool2.list()[1].active.load(Ordering::SeqCst), 0);
        relay2.stop();
    }
}
