use crate::common;
use rand::TryRng;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::Duration;

const STREAM_CHUNK_SIZE: usize = 64 * 1024;
const MIN_SOCKET_TIMEOUT: Duration = Duration::from_micros(100);

pub struct ServerOptions {
    pub bind: String,
    pub cert: String,
    pub key: String,
    pub dir: PathBuf,
}

enum ActiveOperation {
    PendingCommand(Vec<u8>),
    Downloading(FileTransfer),
    SendingError(ErrorResponse),
    Uploading(FileReceiver),
}

struct FileTransfer {
    file: File,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    reached_eof: bool,
}

struct ErrorResponse {
    buf: Vec<u8>,
    pos: usize,
}

struct FileReceiver {
    file: BufWriter<File>,
    completed: bool,
}

pub fn run(opts: ServerOptions) {
    let mut config = common::new_quiche_config(true, Some(&opts.cert), Some(&opts.key))
        .expect("Failed to create quiche config");

    let local_addr: SocketAddr = opts
        .bind
        .parse()
        .expect("Failed to parse --bind socket address");
    let socket = UdpSocket::bind(local_addr).expect("Failed to bind UDP socket");
    let local_addr = socket
        .local_addr()
        .expect("Failed to get UDP socket local_addr");

    let mut buf = [0u8; 65535];
    let mut out = [0u8; common::MAX_DATAGRAM_SIZE];
    let mut stream_buf = vec![0u8; STREAM_CHUNK_SIZE];

    let mut conns: HashMap<quiche::ConnectionId<'static>, quiche::Connection> = HashMap::new();
    let mut active_operations: HashMap<(quiche::ConnectionId<'static>, u64), ActiveOperation> =
        HashMap::new();

    println!(
        "qftp server listening on {} (serving {})...",
        local_addr,
        opts.dir.display()
    );

    loop {
        // Compute earliest QUIC timer across all active connections.
        let min_timeout = conns.values().filter_map(|c| c.timeout()).min();

        // Wait for at least one packet (or timer expiration) if no immediate timeout is due.
        let mut received_any = false;
        if min_timeout != Some(Duration::ZERO) {
            socket
                .set_nonblocking(false)
                .expect("Failed to set socket blocking");
            let wait_timeout = min_timeout.map(|d| d.max(MIN_SOCKET_TIMEOUT));
            socket
                .set_read_timeout(wait_timeout)
                .expect("Failed to set socket read timeout");

            match socket.recv_from(&mut buf) {
                Ok((len, src)) => {
                    received_any = true;
                    handle_udp_packet(&mut buf[..len], src, local_addr, &mut config, &mut conns);
                }
                Err(ref e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut => {}
                Err(e) => {
                    eprintln!("Socket read system error: {:?}", e);
                    break;
                }
            }
        }

        // Drain all remaining queued incoming UDP packets in non-blocking mode.
        socket
            .set_nonblocking(true)
            .expect("Failed to make socket nonblocking");
        loop {
            match socket.recv_from(&mut buf) {
                Ok((len, src)) => {
                    received_any = true;
                    handle_udp_packet(&mut buf[..len], src, local_addr, &mut config, &mut conns);
                }
                Err(ref e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    break;
                }
                Err(e) => {
                    eprintln!("Socket read system error: {:?}", e);
                    return;
                }
            }
        }

        // Fire expired QUIC loss-detection / PTO / idle / drain timers.
        for conn in conns.values_mut() {
            if conn.timeout() == Some(Duration::ZERO) {
                conn.on_timeout();
            }
        }

        // Process readable streams across all established connections.
        for (cid, conn) in conns.iter_mut() {
            if !conn.is_established() {
                continue;
            }

            let readable_streams: Vec<u64> = conn.readable().collect();
            for stream_id in readable_streams {
                let key = (cid.clone(), stream_id);
                loop {
                    match conn.stream_recv(stream_id, &mut stream_buf) {
                        Ok((read_len, fin)) => {
                            let chunk = &stream_buf[..read_len];
                            process_stream_chunk(
                                conn,
                                &key,
                                stream_id,
                                chunk,
                                fin,
                                &opts.dir,
                                &mut active_operations,
                            );
                            if fin {
                                break;
                            }
                        }
                        Err(quiche::Error::Done) => break,
                        Err(_) => {
                            active_operations.remove(&key);
                            break;
                        }
                    }
                }
            }
        }

        // Pump active download and error streams until flow-control / cwnd limits are reached.
        active_operations.retain(|(c_key, s_id), operation| {
            let Some(current_conn) = conns.get_mut(c_key) else {
                return false;
            };

            if current_conn.is_closed() {
                return false;
            }

            match operation {
                ActiveOperation::PendingCommand(_) => true,
                ActiveOperation::Downloading(transfer) => loop {
                    if transfer.pos == transfer.len && !transfer.reached_eof {
                        transfer.pos = 0;
                        match transfer.file.read(&mut transfer.buf) {
                            Ok(0) => {
                                transfer.reached_eof = true;
                                transfer.len = 0;
                            }
                            Ok(n) => transfer.len = n,
                            Err(e) => {
                                eprintln!("[Server] Stream {} disk read error: {:?}", s_id, e);
                                let _ = current_conn.stream_shutdown(*s_id, quiche::Shutdown::Write, 1);
                                return false;
                            }
                        }
                    }

                    let remaining = &transfer.buf[transfer.pos..transfer.len];
                    match current_conn.stream_send(*s_id, remaining, transfer.reached_eof) {
                        Ok(written) => {
                            transfer.pos += written;
                            if transfer.reached_eof && transfer.pos == transfer.len {
                                return false;
                            }
                            if written == 0 && !transfer.reached_eof {
                                return true;
                            }
                        }
                        Err(quiche::Error::Done) => return true,
                        Err(_) => return false,
                    }
                },
                ActiveOperation::SendingError(err_resp) => {
                    let remaining = &err_resp.buf[err_resp.pos..];
                    match current_conn.stream_send(*s_id, remaining, true) {
                        Ok(written) => {
                            err_resp.pos += written;
                            err_resp.pos < err_resp.buf.len()
                        }
                        Err(quiche::Error::Done) => true,
                        Err(_) => false,
                    }
                }
                ActiveOperation::Uploading(receiver) => !receiver.completed,
            }
        });

        // Flush all outgoing QUIC packets for all connections.
        for conn in conns.values_mut() {
            loop {
                match conn.send(&mut out) {
                    Ok((write_len, send_info)) => {
                        if let Err(e) = socket.send_to(&out[..write_len], send_info.to) {
                            if e.kind() == io::ErrorKind::WouldBlock {
                                break;
                            }
                            eprintln!("Socket writing system error: {:?}", e);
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
        }

        // Prune closed connections and their operations.
        conns.retain(|_, conn| !conn.is_closed());
        active_operations.retain(|(c_key, _), _| conns.contains_key(c_key));

        let _ = received_any;
    }
}

fn handle_udp_packet(
    pkt_buf: &mut [u8],
    src: SocketAddr,
    local_addr: SocketAddr,
    config: &mut quiche::Config,
    conns: &mut HashMap<quiche::ConnectionId<'static>, quiche::Connection>,
) {
    let header = match quiche::Header::from_slice(pkt_buf, quiche::MAX_CONN_ID_LEN) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Failed to parse QUIC header: {:?}", e);
            return;
        }
    };

    let dcid = header.dcid.clone().into_owned();

    let conn = if !conns.contains_key(&dcid) {
        if header.ty != quiche::Type::Initial {
            return;
        }

        let mut scid_bytes = vec![0u8; quiche::MAX_CONN_ID_LEN];
        rand::rng()
            .try_fill_bytes(&mut scid_bytes)
            .expect("Failed to generate connection ID");
        let scid = quiche::ConnectionId::from_vec(scid_bytes);

        let conn = match quiche::accept(&scid, None, local_addr, src, config) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Failed to accept quiche connection: {:?}", e);
                return;
            }
        };

        conns.insert(scid.clone(), conn);
        conns.get_mut(&scid).unwrap()
    } else {
        conns.get_mut(&dcid).unwrap()
    };

    let recv_info = quiche::RecvInfo {
        from: src,
        to: local_addr,
    };

    if let Err(e) = conn.recv(pkt_buf, recv_info) {
        eprintln!("Connection read error: {:?}", e);
    }
}

fn process_stream_chunk(
    conn: &mut quiche::Connection,
    key: &(quiche::ConnectionId<'static>, u64),
    stream_id: u64,
    chunk: &[u8],
    fin: bool,
    root_dir: &Path,
    active_operations: &mut HashMap<(quiche::ConnectionId<'static>, u64), ActiveOperation>,
) {
    if let Some(operation) = active_operations.get_mut(key) {
        match operation {
            ActiveOperation::Uploading(receiver) => {
                if !chunk.is_empty() {
                    if let Err(e) = receiver.file.write_all(chunk) {
                        eprintln!("[Server] Upload write error on stream {}: {:?}", stream_id, e);
                        receiver.completed = true;
                        let _ = conn.stream_shutdown(stream_id, quiche::Shutdown::Write, 1);
                        return;
                    }
                }
                if fin {
                    let _ = receiver.file.flush();
                    let _ = conn.stream_send(stream_id, b"", true);
                    receiver.completed = true;
                }
                return;
            }
            ActiveOperation::PendingCommand(cmd_buf) => {
                cmd_buf.extend_from_slice(chunk);
                let is_download = cmd_buf.first() == Some(&common::CMD_DOWNLOAD);
                if is_download && !fin {
                    return;
                }
                let completed_cmd = std::mem::take(cmd_buf);
                dispatch_command(
                    conn,
                    key,
                    stream_id,
                    &completed_cmd,
                    fin,
                    root_dir,
                    active_operations,
                );
                return;
            }
            ActiveOperation::Downloading(_) | ActiveOperation::SendingError(_) => {
                return;
            }
        }
    }

    if chunk.is_empty() {
        return;
    }

    // Buffer download commands until FIN in case the path spans multiple packets.
    if chunk[0] == common::CMD_DOWNLOAD && !fin {
        active_operations.insert(key.clone(), ActiveOperation::PendingCommand(chunk.to_vec()));
        return;
    }

    dispatch_command(
        conn,
        key,
        stream_id,
        chunk,
        fin,
        root_dir,
        active_operations,
    );
}

fn dispatch_command(
    conn: &mut quiche::Connection,
    key: &(quiche::ConnectionId<'static>, u64),
    stream_id: u64,
    cmd_bytes: &[u8],
    fin: bool,
    root_dir: &Path,
    active_operations: &mut HashMap<(quiche::ConnectionId<'static>, u64), ActiveOperation>,
) {
    if cmd_bytes.len() < 2 {
        queue_error(active_operations, key, "Malformed command");
        return;
    }

    let command_byte = cmd_bytes[0];
    let payload = &cmd_bytes[1..];

    match command_byte {
        common::CMD_DOWNLOAD => {
            let rel_path = std::str::from_utf8(payload).unwrap_or("").trim();
            let full_path = root_dir.join(rel_path);

            match File::open(&full_path) {
                Ok(file) => {
                    // Prepend RES_DOWNLOAD_START so the initial status byte goes through
                    // the exact same flow-control-aware send path as the file payload.
                    let mut initial_buf = vec![0u8; STREAM_CHUNK_SIZE];
                    initial_buf[0] = common::RES_DOWNLOAD_START;

                    active_operations.insert(
                        key.clone(),
                        ActiveOperation::Downloading(FileTransfer {
                            file,
                            buf: initial_buf,
                            pos: 0,
                            len: 1,
                            reached_eof: false,
                        }),
                    );
                }
                Err(e) => {
                    queue_error(active_operations, key, &format!("File missing: {e}"));
                }
            }
        }
        common::CMD_UPLOAD => {
            let rel_path = std::str::from_utf8(payload).unwrap_or("").trim();
            let full_path = root_dir.join(rel_path);

            match OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&full_path)
            {
                Ok(file) => {
                    let _ = conn.stream_send(stream_id, &[common::RES_UPLOAD_START], fin);
                    active_operations.insert(
                        key.clone(),
                        ActiveOperation::Uploading(FileReceiver {
                            file: BufWriter::with_capacity(256 * 1024, file),
                            completed: fin,
                        }),
                    );
                }
                Err(e) => {
                    queue_error(
                        active_operations,
                        key,
                        &format!("Failed to create destination file: {e}"),
                    );
                }
            }
        }
        _ => {
            eprintln!("[Server] Unknown command prefix received: {}", command_byte);
            queue_error(active_operations, key, "Unknown command");
        }
    }
}

fn queue_error(
    active_operations: &mut HashMap<(quiche::ConnectionId<'static>, u64), ActiveOperation>,
    key: &(quiche::ConnectionId<'static>, u64),
    msg: &str,
) {
    let mut buf = Vec::with_capacity(1 + msg.len());
    buf.push(common::RES_ERROR);
    buf.extend_from_slice(msg.as_bytes());
    active_operations.insert(
        key.clone(),
        ActiveOperation::SendingError(ErrorResponse { buf, pos: 0 }),
    );
}
