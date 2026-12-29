use crate::common;
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::fd::AsRawFd;

pub const UDP_BATCH_SIZE: usize = 64;
pub const UDP_RECV_BUF_SIZE: usize = 2048;
pub const UDP_OUT_BUF_SIZE: usize = common::MAX_DATAGRAM_SIZE;
pub const TARGET_SOCKET_BUF_SIZE: usize = 8 * 1024 * 1024; // 8 MiB
pub const PACING_BURST_HORIZON: Duration = Duration::from_micros(500);
const MAX_PACKETS_PER_CONN_TURN: usize = 128;

/// Configure UDP socket for high-throughput non-blocking QUIC I/O.
pub fn configure_udp_socket(socket: &UdpSocket) -> io::Result<()> {
    socket.set_nonblocking(true)?;
    #[cfg(unix)]
    {
        let fd = socket.as_raw_fd();
        set_socket_buf_size(fd, libc::SO_RCVBUF, TARGET_SOCKET_BUF_SIZE);
        set_socket_buf_size(fd, libc::SO_SNDBUF, TARGET_SOCKET_BUF_SIZE);
    }
    Ok(())
}

#[cfg(unix)]
fn set_socket_buf_size(fd: libc::c_int, optname: libc::c_int, target: usize) {
    // Request progressively smaller sizes if the kernel rejects larger values.
    // On Linux, setsockopt silently caps to rmem_max/wmem_max, so the first call succeeds.
    for &size in &[target, 4 * 1024 * 1024, 2 * 1024 * 1024, 1024 * 1024] {
        if size > target {
            continue;
        }
        let val = size as libc::c_int;
        let ret = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                optname,
                (&val as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if ret == 0 {
            return;
        }
    }
}

/// Hint to the OS kernel that a file will be read sequentially (read-ahead).
pub fn advise_sequential(file: &std::fs::File) {
    #[cfg(target_os = "linux")]
    unsafe {
        let _ = libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = file;
}

/// Cross-thread wakeup signal backed by Linux `eventfd` so the client QUIC thread
/// wakes immediately on new CLI commands without polling timeouts.
#[derive(Clone)]
pub struct WakeupSignal {
    #[cfg(target_os = "linux")]
    inner: Arc<WakeupFd>,
}

#[cfg(target_os = "linux")]
struct WakeupFd(libc::c_int);

#[cfg(target_os = "linux")]
impl Drop for WakeupFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

impl WakeupSignal {
    pub fn new() -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                inner: Arc::new(WakeupFd(fd)),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Self {})
        }
    }

    pub fn notify(&self) {
        #[cfg(target_os = "linux")]
        {
            let val: u64 = 1;
            let _ = unsafe {
                libc::write(
                    self.inner.0,
                    (&val as *const u64).cast(),
                    std::mem::size_of::<u64>(),
                )
            };
        }
    }

    pub fn drain(&self) {
        #[cfg(target_os = "linux")]
        {
            let mut val: u64 = 0;
            let _ = unsafe {
                libc::read(
                    self.inner.0,
                    (&mut val as *mut u64).cast(),
                    std::mem::size_of::<u64>(),
                )
            };
        }
    }

    #[cfg(target_os = "linux")]
    pub fn raw_fd(&self) -> libc::c_int {
        self.inner.0
    }
}

/// Wait for socket readability (and optionally writability or wakeup signal) with
/// sub-millisecond precision using `ppoll` on Linux.
pub fn poll_socket(
    socket: &UdpSocket,
    wakeup: Option<&WakeupSignal>,
    timeout: Option<Duration>,
    wait_writable: bool,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut events = libc::POLLIN;
        if wait_writable {
            events |= libc::POLLOUT;
        }
        let mut fds = [
            libc::pollfd {
                fd: socket.as_raw_fd(),
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: wakeup.map_or(-1, WakeupSignal::raw_fd),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds: libc::nfds_t = if wakeup.is_some() { 2 } else { 1 };
        let ts = timeout.map(|d| libc::timespec {
            tv_sec: d.as_secs() as libc::time_t,
            tv_nsec: d.subsec_nanos() as libc::c_long,
        });
        let ts_ptr = match ts {
            Some(ref t) => t as *const libc::timespec,
            None => std::ptr::null(),
        };

        let ret = unsafe { libc::ppoll(fds.as_mut_ptr(), nfds, ts_ptr, std::ptr::null()) };
        if ret < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(err);
        }
        if let Some(w) = wakeup {
            if (fds[1].revents & libc::POLLIN) != 0 {
                w.drain();
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (socket, wakeup, wait_writable);
        let sleep_dur = timeout
            .unwrap_or(Duration::from_millis(1))
            .min(Duration::from_millis(1));
        std::thread::sleep(sleep_dur);
        Ok(())
    }
}

/// Pre-allocated batched UDP receiver using `recvmmsg` on Linux.
pub struct UdpBatchReceiver {
    bufs: Vec<[u8; UDP_RECV_BUF_SIZE]>,
    lens: [usize; UDP_BATCH_SIZE],
    addrs: [SocketAddr; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    iovecs: [libc::iovec; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    raw_addrs: [libc::sockaddr_storage; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    msgs: [libc::mmsghdr; UDP_BATCH_SIZE],
}

impl UdpBatchReceiver {
    pub fn new() -> Self {
        let dummy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        Self {
            bufs: vec![[0u8; UDP_RECV_BUF_SIZE]; UDP_BATCH_SIZE],
            lens: [0; UDP_BATCH_SIZE],
            addrs: [dummy_addr; UDP_BATCH_SIZE],
            #[cfg(target_os = "linux")]
            iovecs: unsafe { std::mem::zeroed() },
            #[cfg(target_os = "linux")]
            raw_addrs: unsafe { std::mem::zeroed() },
            #[cfg(target_os = "linux")]
            msgs: unsafe { std::mem::zeroed() },
        }
    }

    /// Receive up to `UDP_BATCH_SIZE` datagrams in a single syscall without blocking.
    /// Returns the number of packets received (0 if `WouldBlock`).
    pub fn recv_batch(&mut self, socket: &UdpSocket) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        {
            for i in 0..UDP_BATCH_SIZE {
                self.iovecs[i].iov_base = self.bufs[i].as_mut_ptr().cast();
                self.iovecs[i].iov_len = UDP_RECV_BUF_SIZE;

                let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
                hdr.msg_name = (&mut self.raw_addrs[i] as *mut libc::sockaddr_storage).cast();
                hdr.msg_namelen = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                hdr.msg_iov = &mut self.iovecs[i];
                hdr.msg_iovlen = 1 as _;

                self.msgs[i].msg_hdr = hdr;
                self.msgs[i].msg_len = 0;
            }

            let ret = unsafe {
                libc::recvmmsg(
                    socket.as_raw_fd(),
                    self.msgs.as_mut_ptr(),
                    UDP_BATCH_SIZE as libc::c_uint,
                    libc::MSG_DONTWAIT,
                    std::ptr::null_mut(),
                )
            };

            if ret < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::Interrupted
                {
                    return Ok(0);
                }
                return Err(err);
            }

            let count = ret as usize;
            let mut valid = 0;
            for i in 0..count {
                if let Some(addr) = sockaddr_to_socket_addr(&self.raw_addrs[i]) {
                    if valid != i {
                        let len = self.msgs[i].msg_len as usize;
                        let (left, right) = self.bufs.split_at_mut(i);
                        left[valid][..len].copy_from_slice(&right[0][..len]);
                    }
                    self.lens[valid] = self.msgs[i].msg_len as usize;
                    self.addrs[valid] = addr;
                    valid += 1;
                }
            }
            Ok(valid)
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut count = 0;
            while count < UDP_BATCH_SIZE {
                match socket.recv_from(&mut self.bufs[count]) {
                    Ok((len, addr)) => {
                        self.lens[count] = len;
                        self.addrs[count] = addr;
                        count += 1;
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(count)
        }
    }

    #[inline]
    pub fn packet_mut(&mut self, index: usize) -> (&mut [u8], SocketAddr) {
        let len = self.lens[index];
        (&mut self.bufs[index][..len], self.addrs[index])
    }
}

struct QueuedPacket {
    data: Vec<u8>,
    to: SocketAddr,
}

/// Result of draining outgoing packets from a QUIC connection.
pub struct DrainResult {
    /// Earliest future pacing release time (if pacing throttled further packet generation).
    pub next_send_at: Option<Instant>,
    /// True if more immediate packets remain to be generated on the next loop turn.
    pub more_immediate: bool,
}

/// Pre-allocated batched UDP sender using `sendmmsg` on Linux, with zero-drop `WouldBlock`
/// retention and exact BBRv2 pacing support (`send_info.at`).
pub struct UdpBatchSender {
    bufs: Vec<[u8; UDP_OUT_BUF_SIZE]>,
    lens: [usize; UDP_BATCH_SIZE],
    addrs: [SocketAddr; UDP_BATCH_SIZE],
    batch_len: usize,
    wouldblock_queue: VecDeque<QueuedPacket>,
    #[cfg(target_os = "linux")]
    iovecs: [libc::iovec; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    raw_addrs: [libc::sockaddr_storage; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    raw_addr_lens: [libc::socklen_t; UDP_BATCH_SIZE],
    #[cfg(target_os = "linux")]
    msgs: [libc::mmsghdr; UDP_BATCH_SIZE],
}

impl UdpBatchSender {
    pub fn new() -> Self {
        let dummy_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        Self {
            bufs: vec![[0u8; UDP_OUT_BUF_SIZE]; UDP_BATCH_SIZE],
            lens: [0; UDP_BATCH_SIZE],
            addrs: [dummy_addr; UDP_BATCH_SIZE],
            batch_len: 0,
            wouldblock_queue: VecDeque::new(),
            #[cfg(target_os = "linux")]
            iovecs: unsafe { std::mem::zeroed() },
            #[cfg(target_os = "linux")]
            raw_addrs: unsafe { std::mem::zeroed() },
            #[cfg(target_os = "linux")]
            raw_addr_lens: [0; UDP_BATCH_SIZE],
            #[cfg(target_os = "linux")]
            msgs: unsafe { std::mem::zeroed() },
        }
    }

    pub fn has_wouldblock_pending(&self) -> bool {
        !self.wouldblock_queue.is_empty()
    }

    /// Retry any packets previously deferred by socket `WouldBlock`.
    /// Returns `true` if all queued packets were flushed, `false` if socket is still full.
    pub fn flush_wouldblock(&mut self, socket: &UdpSocket) -> bool {
        while !self.wouldblock_queue.is_empty() {
            debug_assert_eq!(self.batch_len, 0);
            while self.batch_len < UDP_BATCH_SIZE {
                let Some(pkt) = self.wouldblock_queue.pop_front() else {
                    break;
                };
                let len = pkt.data.len().min(UDP_OUT_BUF_SIZE);
                self.bufs[self.batch_len][..len].copy_from_slice(&pkt.data[..len]);
                self.lens[self.batch_len] = len;
                self.addrs[self.batch_len] = pkt.to;
                self.batch_len += 1;
            }
            if !self.flush_batch_front(socket) {
                return false;
            }
        }
        true
    }

    /// Generate and transmit outgoing QUIC packets for `conn`, honoring BBRv2 pacing
    /// timestamps (`send_info.at`) and batching writes via `sendmmsg`.
    pub fn drain_conn(
        &mut self,
        conn: &mut quiche::Connection,
        socket: &UdpSocket,
        now: Instant,
        conn_next_send_at: Option<Instant>,
    ) -> DrainResult {
        if !self.flush_wouldblock(socket) {
            return DrainResult {
                next_send_at: conn_next_send_at,
                more_immediate: false,
            };
        }

        // If pacing scheduled the next packet beyond our burst horizon, wait unless
        // the connection is still in handshake/closing or has urgent timers.
        if let Some(release_at) = conn_next_send_at {
            if conn.is_established()
                && !conn.is_draining()
                && release_at > now + PACING_BURST_HORIZON
            {
                return DrainResult {
                    next_send_at: Some(release_at),
                    more_immediate: false,
                };
            }
        }

        let mut sent_this_turn = 0usize;
        let mut next_send_at: Option<Instant> = None;
        let mut more_immediate = false;

        loop {
            if sent_this_turn >= MAX_PACKETS_PER_CONN_TURN {
                more_immediate = true;
                break;
            }

            if self.batch_len == UDP_BATCH_SIZE && !self.flush_batch_back(socket) {
                break;
            }

            match conn.send(&mut self.bufs[self.batch_len]) {
                Ok((write_len, send_info)) => {
                    self.lens[self.batch_len] = write_len;
                    self.addrs[self.batch_len] = send_info.to;
                    self.batch_len += 1;
                    sent_this_turn += 1;

                    // `send_info.at` is the pacer's release time for the *next* packet.
                    // Send the packet we just built in the current batch, then pause
                    // further generation on this connection until `send_info.at`.
                    if conn.is_established() && send_info.at > now + PACING_BURST_HORIZON {
                        next_send_at = Some(send_info.at);
                        break;
                    }
                }
                Err(quiche::Error::Done) => break,
                Err(e) => {
                    eprintln!("QUIC send error: {:?}", e);
                    conn.close(false, 0x1, b"fail").ok();
                    break;
                }
            }
        }

        if self.batch_len > 0 {
            let _ = self.flush_batch_back(socket);
        }

        DrainResult {
            next_send_at,
            more_immediate: more_immediate && !self.has_wouldblock_pending(),
        }
    }

    fn flush_batch_front(&mut self, socket: &UdpSocket) -> bool {
        self.flush_batch_impl(socket, true)
    }

    fn flush_batch_back(&mut self, socket: &UdpSocket) -> bool {
        self.flush_batch_impl(socket, false)
    }

    /// Flush buffered packets via `sendmmsg`. Any unsent packets on `WouldBlock` are
    /// retained in `wouldblock_queue` (never dropped).
    fn flush_batch_impl(&mut self, socket: &UdpSocket, prepend_on_block: bool) -> bool {
        if self.batch_len == 0 {
            return true;
        }

        let count = self.batch_len;
        self.batch_len = 0;

        let sent = self.send_slice(socket, count);
        if sent < count {
            if prepend_on_block {
                for i in (sent..count).rev() {
                    self.wouldblock_queue.push_front(QueuedPacket {
                        data: self.bufs[i][..self.lens[i]].to_vec(),
                        to: self.addrs[i],
                    });
                }
            } else {
                for i in sent..count {
                    self.wouldblock_queue.push_back(QueuedPacket {
                        data: self.bufs[i][..self.lens[i]].to_vec(),
                        to: self.addrs[i],
                    });
                }
            }
            return false;
        }
        true
    }

    fn send_slice(&mut self, socket: &UdpSocket, count: usize) -> usize {
        #[cfg(target_os = "linux")]
        {
            for i in 0..count {
                let (storage, addr_len) = socket_addr_to_sockaddr(self.addrs[i]);
                self.raw_addrs[i] = storage;
                self.raw_addr_lens[i] = addr_len;
                self.iovecs[i].iov_base = self.bufs[i].as_mut_ptr().cast();
                self.iovecs[i].iov_len = self.lens[i];

                let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
                hdr.msg_name = (&mut self.raw_addrs[i] as *mut libc::sockaddr_storage).cast();
                hdr.msg_namelen = self.raw_addr_lens[i];
                hdr.msg_iov = &mut self.iovecs[i];
                hdr.msg_iovlen = 1 as _;

                self.msgs[i].msg_hdr = hdr;
                self.msgs[i].msg_len = 0;
            }

            let mut total_sent = 0;
            while total_sent < count {
                let ret = unsafe {
                    libc::sendmmsg(
                        socket.as_raw_fd(),
                        self.msgs[total_sent..].as_mut_ptr(),
                        (count - total_sent) as libc::c_uint,
                        libc::MSG_DONTWAIT,
                    )
                };
                if ret < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::WouldBlock {
                        return total_sent;
                    }
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    // Transient network error (e.g. ENETUNREACH during migration): skip this packet.
                    total_sent += 1;
                } else if ret == 0 {
                    return total_sent;
                } else {
                    total_sent += ret as usize;
                }
            }
            total_sent
        }

        #[cfg(not(target_os = "linux"))]
        {
            for i in 0..count {
                if let Err(e) = socket.send_to(&self.bufs[i][..self.lens[i]], self.addrs[i]) {
                    if e.kind() == io::ErrorKind::WouldBlock {
                        return i;
                    }
                }
            }
            count
        }
    }
}

#[cfg(target_os = "linux")]
fn socket_addr_to_sockaddr(addr: SocketAddr) -> (libc::sockaddr_storage, libc::socklen_t) {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    match addr {
        SocketAddr::V4(v4) => {
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: v4.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            unsafe {
                std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin);
            }
            (
                storage,
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        }
        SocketAddr::V6(v6) => {
            let sin6 = libc::sockaddr_in6 {
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                sin6_addr: libc::in6_addr {
                    s6_addr: v6.ip().octets(),
                },
                sin6_scope_id: v6.scope_id(),
            };
            unsafe {
                std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin6);
            }
            (
                storage,
                std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
            )
        }
    }
}

#[cfg(target_os = "linux")]
fn sockaddr_to_socket_addr(storage: &libc::sockaddr_storage) -> Option<SocketAddr> {
    match storage.ss_family as libc::c_int {
        libc::AF_INET => {
            let sin = unsafe {
                std::ptr::read((storage as *const libc::sockaddr_storage).cast::<libc::sockaddr_in>())
            };
            let ip = Ipv4Addr::from(sin.sin_addr.s_addr.to_ne_bytes());
            Some(SocketAddr::new(IpAddr::V4(ip), u16::from_be(sin.sin_port)))
        }
        libc::AF_INET6 => {
            let sin6 = unsafe {
                std::ptr::read(
                    (storage as *const libc::sockaddr_storage).cast::<libc::sockaddr_in6>(),
                )
            };
            let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
            Some(SocketAddr::new(
                IpAddr::V6(ip),
                u16::from_be(sin6.sin6_port),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batched_udp_loopback_roundtrip() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        configure_udp_socket(&server).unwrap();
        configure_udp_socket(&client).unwrap();

        let server_addr = server.local_addr().unwrap();
        let mut sender = UdpBatchSender::new();
        let mut receiver = UdpBatchReceiver::new();

        for i in 0..8usize {
            let msg = format!("packet-{i}");
            sender.bufs[i][..msg.len()].copy_from_slice(msg.as_bytes());
            sender.lens[i] = msg.len();
            sender.addrs[i] = server_addr;
        }
        sender.batch_len = 8;
        assert!(sender.flush_batch_back(&client));
        assert!(!sender.has_wouldblock_pending());

        let mut received = 0;
        let deadline = Instant::now() + Duration::from_secs(1);
        while received < 8 && Instant::now() < deadline {
            let n = receiver.recv_batch(&server).unwrap();
            for i in 0..n {
                let (data, _) = receiver.packet_mut(i);
                assert_eq!(data, format!("packet-{}", received).as_bytes());
                received += 1;
            }
            if received < 8 {
                poll_socket(&server, None, Some(Duration::from_millis(5)), false).unwrap();
            }
        }
        assert_eq!(received, 8);
    }

    #[test]
    fn wakeup_signal_unblocks_ppoll() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        configure_udp_socket(&sock).unwrap();
        let wakeup = WakeupSignal::new().unwrap();
        let w2 = wakeup.clone();

        let start = Instant::now();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            w2.notify();
        });
        poll_socket(&sock, Some(&wakeup), Some(Duration::from_secs(2)), false).unwrap();
        let elapsed = start.elapsed();
        t.join().unwrap();
        assert!(elapsed < Duration::from_millis(500));
    }
}
