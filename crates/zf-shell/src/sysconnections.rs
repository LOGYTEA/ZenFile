//! TCP/UDP endpoint snapshots for the Task Manager connections tab.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct ConnectionInfo {
    pub protocol: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    pub state: String,
    pub pid: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub connections: Vec<ConnectionInfo>,
    pub error: Option<String>,
    pub sampled_at: Option<Instant>,
}

#[derive(Default)]
struct State {
    busy: bool,
    last: Option<Instant>,
    snap: Option<Snapshot>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

pub fn snapshot() -> Option<Snapshot> {
    state().lock().ok().and_then(|s| s.snap.clone())
}

pub fn refresh(force: bool) {
    {
        let Ok(mut s) = state().lock() else { return };
        if s.busy { return; }
        if !force && s.last.map(|t| t.elapsed() < Duration::from_secs(2)).unwrap_or(false) {
            return;
        }
        s.busy = true;
        s.last = Some(Instant::now());
    }
    let built = std::thread::Builder::new()
        .name("zenfile-connections".into())
        .stack_size(256 * 1024)
        .spawn(|| {
            let mut snap = collect();
            snap.sampled_at = Some(Instant::now());
            if let Ok(mut s) = state().lock() {
                s.snap = Some(snap);
                s.busy = false;
            }
        });
    if built.is_err() {
        if let Ok(mut s) = state().lock() { s.busy = false; }
    }
}

fn ipv4(addr: u32) -> String {
    let b = addr.to_ne_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

fn ipv6(addr: [u8; 16]) -> String {
    std::net::Ipv6Addr::from(addr).to_string()
}

fn port(v: u32) -> u16 {
    u16::from_be(v as u16)
}

fn tcp_state(v: u32) -> &'static str {
    match v {
        1 => "CLOSED", 2 => "LISTENING", 3 => "SYN_SENT", 4 => "SYN_RECEIVED",
        5 => "ESTABLISHED", 6 => "FIN_WAIT_1", 7 => "FIN_WAIT_2", 8 => "CLOSE_WAIT",
        9 => "CLOSING", 10 => "LAST_ACK", 11 => "TIME_WAIT", 12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

#[cfg(windows)]
fn collect() -> Snapshot {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID,
        MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
    };

    let mut out = Snapshot::default();
    unsafe {
        for af in [2u32, 23u32] {
            let mut size = 0u32;
            let rc = GetExtendedTcpTable(
                std::ptr::null_mut(), &mut size, 0, af, TCP_TABLE_OWNER_PID_ALL, 0,
            );
            if rc == 122 && size > 0 {
                let mut buf = vec![0u8; size as usize];
                if GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut _, &mut size, 0, af,
                    TCP_TABLE_OWNER_PID_ALL, 0,
                ) == 0 {
                    if af == 2 {
                        let n = *(buf.as_ptr() as *const u32) as usize;
                        let base = buf.as_ptr().add(4) as *const MIB_TCPROW_OWNER_PID;
                        for i in 0..n {
                            let r = *base.add(i);
                            out.connections.push(ConnectionInfo {
                                protocol: "TCP".into(), local_addr: ipv4(r.dwLocalAddr),
                                local_port: port(r.dwLocalPort), remote_addr: ipv4(r.dwRemoteAddr),
                                remote_port: port(r.dwRemotePort), state: tcp_state(r.dwState).into(),
                                pid: r.dwOwningPid,
                            });
                        }
                    } else {
                        let n = *(buf.as_ptr() as *const u32) as usize;
                        let base = buf.as_ptr().add(4) as *const MIB_TCP6ROW_OWNER_PID;
                        for i in 0..n {
                            let r = *base.add(i);
                            out.connections.push(ConnectionInfo {
                                protocol: "TCPv6".into(), local_addr: ipv6(r.ucLocalAddr),
                                local_port: port(r.dwLocalPort), remote_addr: ipv6(r.ucRemoteAddr),
                                remote_port: port(r.dwRemotePort), state: tcp_state(r.dwState).into(),
                                pid: r.dwOwningPid,
                            });
                        }
                    }
                }
            }

            let mut size = 0u32;
            let rc = GetExtendedUdpTable(
                std::ptr::null_mut(), &mut size, 0, af, UDP_TABLE_OWNER_PID, 0,
            );
            if rc == 122 && size > 0 {
                let mut buf = vec![0u8; size as usize];
                if GetExtendedUdpTable(
                    buf.as_mut_ptr() as *mut _, &mut size, 0, af, UDP_TABLE_OWNER_PID, 0,
                ) == 0 {
                    if af == 2 {
                        let n = *(buf.as_ptr() as *const u32) as usize;
                        let base = buf.as_ptr().add(4) as *const MIB_UDPROW_OWNER_PID;
                        for i in 0..n {
                            let r = *base.add(i);
                            out.connections.push(ConnectionInfo {
                                protocol: "UDP".into(), local_addr: ipv4(r.dwLocalAddr),
                                local_port: port(r.dwLocalPort), remote_addr: "*".into(),
                                remote_port: 0, state: "LISTENING".into(), pid: r.dwOwningPid,
                            });
                        }
                    } else {
                        let n = *(buf.as_ptr() as *const u32) as usize;
                        let base = buf.as_ptr().add(4) as *const MIB_UDP6ROW_OWNER_PID;
                        for i in 0..n {
                            let r = *base.add(i);
                            out.connections.push(ConnectionInfo {
                                protocol: "UDPv6".into(), local_addr: ipv6(r.ucLocalAddr),
                                local_port: port(r.dwLocalPort), remote_addr: "*".into(),
                                remote_port: 0, state: "LISTENING".into(), pid: r.dwOwningPid,
                            });
                        }
                    }
                }
            }
        }
    }
    out.connections.sort_by(|a, b| {
        a.protocol.cmp(&b.protocol)
            .then(a.local_port.cmp(&b.local_port))
            .then(a.pid.cmp(&b.pid))
    });
    out
}

#[cfg(not(windows))]
fn collect() -> Snapshot {
    Snapshot { error: Some("仅 Windows 支持连接列表".into()), ..Default::default() }
}

/// Close one IPv4 TCP connection. Windows may require administrator rights.
#[cfg(windows)]
pub fn close_tcp(c: &ConnectionInfo) -> Result<(), String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        SetTcpEntry, MIB_TCPROW_LH, MIB_TCP_STATE_DELETE_TCB,
    };
    if c.protocol != "TCP" || c.state == "LISTENING" {
        return Err("只能断开 IPv4 TCP 已连接项".into());
    }
    let parse_ip = |s: &str| -> Result<u32, String> {
        s.parse::<std::net::Ipv4Addr>()
            .map(|ip| u32::from_ne_bytes(ip.octets()))
            .map_err(|_| "本地地址无效".into())
    };
    let local = parse_ip(&c.local_addr)?;
    let remote = parse_ip(&c.remote_addr)?;
    let mut row: MIB_TCPROW_LH = unsafe { std::mem::zeroed() };
    row.Anonymous.dwState = MIB_TCP_STATE_DELETE_TCB as u32;
    row.dwLocalAddr = local;
    row.dwLocalPort = u32::from(c.local_port.to_be());
    row.dwRemoteAddr = remote;
    row.dwRemotePort = u32::from(c.remote_port.to_be());
    let rc = unsafe { SetTcpEntry(&row) };
    if rc == 0 { Ok(()) } else { Err(format!("SetTcpEntry 失败：{rc}；可能需要管理员权限")) }
}

#[cfg(not(windows))]
pub fn close_tcp(_c: &ConnectionInfo) -> Result<(), String> {
    Err("仅 Windows 支持断开连接".into())
}

#[cfg(test)]
mod tests {
    use super::{ipv4, port, tcp_state};

    #[test]
    fn ports_are_network_order() {
        assert_eq!(port(0x5000), 80);
        assert_eq!(port(0), 0);
    }

    #[test]
    fn ipv4_uses_visible_octets() {
        assert_eq!(ipv4(u32::from_ne_bytes([127, 0, 0, 1])), "127.0.0.1");
    }

    #[test]
    fn states_are_stable_labels() {
        assert_eq!(tcp_state(5), "ESTABLISHED");
        assert_eq!(tcp_state(2), "LISTENING");
    }
}
