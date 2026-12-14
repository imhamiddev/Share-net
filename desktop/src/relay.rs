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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::pool::{Backend, Pool};

const FLAG_KEEPALIVE: u8 = 0x01;
const FLAG_DATA: u8 = 0x02;
/// one UDP flow per association: every destination shares one socket on the phone (full cone)
const CONN_ID: u16 = 1;

pub struct Relay {
    stop: Arc<AtomicBool>,
    pool: Arc<Pool>,
}

impl Relay {
    /// Listen on 127.0.0.1:`listen_port` and spread the connections over the phones of `pool`.
    pub fn start(listen_port: u16, pool: Arc<Pool>) -> io::Result<Relay> {
        let r = Relay { stop: Arc::new(AtomicBool::new(false)), pool };
        r.listen(listen_port, None)?;
        Ok(r)
    }

    /// One more door into the relay. With `forced = Some(i)` everything that comes in here goes to
    /// phone number `i` (used for programs the user moved to a particular phone).
    pub fn listen(&self, port: u16, forced: Option<usize>) -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;
        let st = self.stop.clone();
        let pool = self.pool.clone();
        std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((c, _)) => {
                        let st2 = st.clone();
                        let pool2 = pool.clone();
                        std::thread::spawn(move || {
                            let _ = handle(c, pool2, st2, forced);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(30))
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(())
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

/// The site name of a SOCKS5 destination (without the port), for the per-phone site list.
fn host_of(atyp: u8, addr: &[u8]) -> String {
    let body = &addr[..addr.len().saturating_sub(2)];
    match atyp {
        1 if body.len() == 4 => format!("{}.{}.{}.{}", body[0], body[1], body[2], body[3]),
        3 if !body.is_empty() => String::from_utf8_lossy(&body[1..]).to_lowercase(),
        4 => "IPv6".to_string(),
        _ => String::new(),
    }
}

fn handle(mut c: TcpStream, pool: Arc<Pool>, stop: Arc<AtomicBool>, forced: Option<usize>) -> io::Result<()> {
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
        1 => tcp_connect(c, &pool, head, &addr, forced),
        3 => udp_associate(c, &pool, stop, forced),
        _ => c.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]),
    }
}

/// Connect to one phone's SOCKS5 proxy and finish the greeting.
fn open_socks(port: u16) -> io::Result<TcpStream> {
    let mut p = TcpStream::connect_timeout(&local(port), Duration::from_secs(3))?;
    p.set_nodelay(true)?;
    p.set_read_timeout(Some(Duration::from_secs(20)))?;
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

fn take(pool: &Pool, forced: Option<usize>, key: Option<&[u8]>, need_udp: bool, skip: &[usize]) -> Option<crate::pool::Lease> {
    match forced {
        Some(i) => pool.pick_forced(i, key, need_udp, skip),
        None => pool.pick(key, need_udp, skip),
    }
}

fn tcp_connect(mut c: TcpStream, pool: &Pool, head: [u8; 4], addr: &[u8], forced: Option<usize>) -> io::Result<()> {
    // try the phones one after the other: a phone that does not answer is marked dead and skipped
    let mut skip: Vec<usize> = Vec::new();
    let (mut p, lease) = loop {
        let key = &addr[..addr.len().saturating_sub(2)]; // the site, without the port
        let Some(lease) = take(pool, forced, Some(key), false, &skip) else {
            return fail(&mut c);
        };
        let idx = pool.index_of(lease.backend()).unwrap_or(0);
        let port = lease.backend().socks;
        match open_socks(port) {
            Ok(p) => break (p, lease),
            Err(_) => {
                if pool.backends.len() > 1 {
                    lease.backend().alive.store(false, Ordering::SeqCst);
                }
                skip.push(idx);
                if skip.len() >= pool.backends.len() {
                    return fail(&mut c);
                }
            }
        }
    };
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
    let be = lease.backend().clone();
    let id = be.track(&c);
    pipe(c, p, &be, host_of(head[3], addr));
    be.untrack(id);
    Ok(())
}

/// Copy one direction, adding what passes to the phone's counter and (in big steps) to its site list.
fn copy_count<F: FnMut(u64)>(from: &mut TcpStream, to: &mut TcpStream, total: &AtomicU64, mut flush: F) {
    let mut buf = vec![0u8; 32 * 1024];
    let mut pending = 0u64;
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if to.write_all(&buf[..n]).is_err() {
            break;
        }
        total.fetch_add(n as u64, Ordering::Relaxed);
        pending += n as u64;
        if pending >= 256 * 1024 {
            flush(pending);
            pending = 0;
        }
    }
    if pending > 0 {
        flush(pending);
    }
}

/// Copy both directions until either side closes (`a` = the program, `b` = the phone).
fn pipe(a: TcpStream, b: TcpStream, be: &Arc<Backend>, host: String) {
    let (Ok(mut a2), Ok(mut b2)) = (a.try_clone(), b.try_clone()) else { return };
    let (mut a1, mut b1) = (a, b);
    let (be_down, host_down) = (be.clone(), host.clone());
    let t = std::thread::spawn(move || {
        let be2 = be_down.clone();
        copy_count(&mut b2, &mut a2, &be_down.down, |n| be2.add_host(&host_down, 0, n));
        let _ = a2.shutdown(Shutdown::Both);
        let _ = b2.shutdown(Shutdown::Both);
    });
    copy_count(&mut a1, &mut b1, &be.up, |n| be.add_host(&host, n, 0));
    let _ = b1.shutdown(Shutdown::Both);
    let _ = a1.shutdown(Shutdown::Both);
    let _ = t.join();
}

fn udp_associate(mut c: TcpStream, pool: &Pool, stop: Arc<AtomicBool>, forced: Option<usize>) -> io::Result<()> {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    udp.set_read_timeout(Some(Duration::from_millis(400)))?;
    let port = udp.local_addr()?.port();
    // the whole association stays on one phone (one UDP "flow" per phone)
    let mut skip: Vec<usize> = Vec::new();
    let (gwc, _lease) = loop {
        let Some(lease) = take(pool, forced, None, true, &skip) else {
            return fail(&mut c);
        };
        let idx = pool.index_of(lease.backend()).unwrap_or(0);
        match TcpStream::connect_timeout(&local(lease.backend().gw), Duration::from_secs(3)) {
            Ok(g) => break (g, lease),
            Err(_) => {
                skip.push(idx);
                if skip.len() >= pool.backends.len() {
                    return fail(&mut c);
                }
            }
        }
    };
    gwc.set_nodelay(true)?;
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, (port >> 8) as u8, port as u8])?;
    c.set_read_timeout(None)?;
    let be = _lease.backend().clone();
    let conn_id = be.track(&c);

    let alive = Arc::new(AtomicBool::new(true));
    let client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));

    // client -> phone
    let t_up = {
        let (udp, mut g, alive, client, stop, be) =
            (udp.try_clone()?, gwc.try_clone()?, alive.clone(), client.clone(), stop.clone(), be.clone());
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
                    be.up.fetch_add(frame.len() as u64, Ordering::Relaxed);
                }
            }
            alive.store(false, Ordering::SeqCst);
            let _ = g.shutdown(Shutdown::Both);
        })
    };

    // phone -> client
    let t_down = {
        let (udp, mut g, alive, client, be) =
            (udp.try_clone()?, gwc.try_clone()?, alive.clone(), client.clone(), be.clone());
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
                    be.down.fetch_add(n as u64, Ordering::Relaxed);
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
    be.untrack(conn_id);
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
    fn connections_are_spread_evenly() {
        let (rp, pool, _, relay) = start(3, false);
        let w = web();
        let held: Vec<TcpStream> = (0..30).filter_map(|_| through(rp, w, None)).collect();
        assert_eq!(held.len(), 30);
        let loads: Vec<usize> = pool.backends.iter().map(|b| b.active.load(Ordering::SeqCst)).collect();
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
        let loads: Vec<usize> = pool.backends.iter().map(|b| b.active.load(Ordering::SeqCst)).collect();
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
        for (i, b) in pool.backends.iter().enumerate() {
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
        assert!(!pool2.backends[1].alive.load(Ordering::SeqCst), "the dead phone should be marked");
        assert_eq!(pool2.backends[1].active.load(Ordering::SeqCst), 0);
        relay2.stop();
    }
}
