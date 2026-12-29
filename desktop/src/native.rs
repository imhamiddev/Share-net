//! IPv4 egress on a selected Windows interface. Bind both the interface index and
//! its source address before connecting so the TUN/default route cannot win.
use socket2::{Domain, Socket, Type};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub index: u32,
    pub ip: Ipv4Addr,
}

impl Adapter {
    fn socket(self, kind: Type) -> io::Result<Socket> {
        let socket = Socket::new(Domain::IPV4, kind, None)?;
        #[cfg(windows)]
        if self.index != 0 {
            use std::os::windows::io::AsRawSocket;
            use windows_sys::Win32::Networking::WinSock::{
                setsockopt, WSAGetLastError, IPPROTO_IP, IP_UNICAST_IF, SOCKET_ERROR,
            };
            let bytes = self.index.to_be_bytes();
            // Winsock expects the index in network byte order. No fallback to the default NIC.
            unsafe {
                if setsockopt(socket.as_raw_socket() as _, IPPROTO_IP, IP_UNICAST_IF, bytes.as_ptr(), 4) == SOCKET_ERROR
                {
                    return Err(io::Error::from_raw_os_error(WSAGetLastError()));
                }
            }
        }
        socket.bind(&SocketAddr::from((self.ip, 0)).into())?;
        Ok(socket)
    }

    pub fn tcp(self, host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
        let mut last = io::Error::from(io::ErrorKind::AddrNotAvailable);
        for remote in (host, port).to_socket_addrs()?.filter(SocketAddr::is_ipv4).take(3) {
            let socket = self.socket(Type::STREAM)?;
            match socket.connect_timeout(&remote.into(), timeout) {
                Ok(()) => {
                    socket.set_nonblocking(false)?;
                    return Ok(socket.into());
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    pub fn udp(self) -> io::Result<UdpSocket> {
        Ok(self.socket(Type::DGRAM)?.into())
    }
}

#[cfg(not(windows))]
pub fn discover() -> Vec<crate::Dev> {
    Vec::new()
}

#[cfg(windows)]
pub fn discover() -> Vec<crate::Dev> {
    use windows_sys::Win32::{
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::*,
    };
    let mut out = Vec::new();
    let mut size = 16_384u32;
    for _ in 0..3 {
        if size > 16 * 1024 * 1024 {
            break;
        }
        // Keep the aligned API buffer alive while following its internal pointers.
        let mut memory = vec![0u64; (size as usize).div_ceil(8)];
        let mut ptr = memory.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        unsafe {
            match GetAdaptersAddresses(AF_INET as u32, GAA_FLAG_INCLUDE_GATEWAYS, std::ptr::null(), ptr, &mut size) {
                111 => continue, // ERROR_BUFFER_OVERFLOW after an adapter change
                0 => (),
                _ => break,
            }
            while let Some(a) = ptr.as_ref() {
                ptr = a.Next;
                let kind = match a.IfType {
                    IF_TYPE_IEEE80211 => "Wi-Fi",
                    IF_TYPE_ETHERNET_CSMACD => "Ethernet",
                    IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => "4G/5G",
                    IF_TYPE_PPP => "PPP",
                    _ => continue,
                };
                let index = a.Anonymous1.Anonymous.IfIndex;
                if a.OperStatus != IfOperStatusUp
                    || index == 0
                    || a.AdapterName.is_null()
                    || (a.FirstGatewayAddress.is_null()
                        && matches!(a.IfType, IF_TYPE_IEEE80211 | IF_TYPE_ETHERNET_CSMACD))
                {
                    continue;
                }
                let wide = |p: *const u16| {
                    if p.is_null() {
                        return String::new();
                    }
                    let mut len = 0;
                    while *p.add(len) != 0 {
                        len += 1;
                    }
                    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
                };
                let name = wide(a.FriendlyName);
                let desc = wide(a.Description).to_lowercase();
                if ["wintun", "wireguard", "tap-windows", "sing-box", "tun2proxy"].iter().any(|s| desc.contains(s)) {
                    continue;
                }
                let guid = std::ffi::CStr::from_ptr(a.AdapterName.cast()).to_string_lossy();
                let mut addr = a.FirstUnicastAddress;
                while let Some(u) = addr.as_ref() {
                    addr = u.Next;
                    if u.DadState != IpDadStatePreferred
                        || u.Address.lpSockaddr.is_null()
                        || u.Address.iSockaddrLength < std::mem::size_of::<SOCKADDR_IN>() as i32
                    {
                        continue;
                    }
                    let sin = &*u.Address.lpSockaddr.cast::<SOCKADDR_IN>();
                    if sin.sin_family != AF_INET {
                        continue;
                    }
                    let ip = Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes());
                    if ip.is_loopback()
                        || ip.is_link_local()
                        || ip.is_unspecified()
                        || ip == Ipv4Addr::new(172, 19, 0, 1)
                    {
                        continue;
                    }
                    let name = if name == kind { name.clone() } else { format!("{kind} · {name}") };
                    out.push(crate::Dev { serial: format!("win:{guid}"), name, adapter: Some(Adapter { index, ip }) });
                    break;
                }
            }
        }
        break;
    }
    out
}
