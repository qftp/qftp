use crate::{common, net};
use rand::TryRng;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const STREAM_CHUNK_SIZE: usize = 256 * 1024;
const STREAM_PUMP_QUANTUM: usize = 32 * 1024;
const UPLOAD_WRITE_BUF_SIZE: usize = 256 * 1024;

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

struct ServerConn {
    conn: quiche::Connection,
    cids: Vec<quiche::ConnectionId<'static>>,
    next_send_at: Option<Instant>,
    operations: HashMap<u64, ActiveOperation>,
    download_rr: VecDeque<u64>,
    error_streams: Vec<u64>,
}

pub fn run(opts: ServerOptions) {
    let mut config = common::new_quiche_config(true, Some(&opts.cert), Some(&opts.key))
        .expect("Failed to create quiche config");

    let local_addr: SocketAddr = opts
        .bind
        .parse()
        .expect("Failed to parse --bind socket address");
    let socket = UdpSocket::bind(local_addr).expect("Failed to bind UDP socket");
    net::configure_udp_socket(&socket).expect("Failed to configure server UDP socket");
    let local_addr = socket
        .local_addr()
        .expect("Failed to get UDP socket local_addr");

    let mut receiver = net::UdpBatchReceiver::new();
    let mut sender = net::UdpBatchSender::new();
    let mut stream_buf = vec![0u8; STREAM_CHUNK_SIZE];

    let mut next_conn_id: u64 = 1;
    let mut conns: HashMap<u64, ServerConn> = HashMap::new();
    let mut cid_map: HashMap<quiche::ConnectionId<'static>, u64> = HashMap::new();

    println!(
        "qftp server listening on {} (serving {})...",
        local_addr,
        opts.dir.display()
    );

    loop {
        // 1. Receive a bounded batch of UDP packets (prevents ACK/send starvation under 1G load).
        let recv_count = match receiver.recv_batch(&socket) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("Socket read system error: {:?}", e);
                break;
            }
        };

        for i in 0..recv_count {
            let (pkt_buf, src) = receiver.packet_mut(i);
            handle_udp_packet(
                pkt_buf,
                src,
                local_addr,
                &mut config,
                &mut next_conn_id,
                &mut conns,
                &mut cid_map,
            );
        }

        // 2. Fire expired QUIC loss-detection / PTO / idle / drain timers.
        for sc in conns.values_mut() {
            if sc.conn.timeout() == Some(Duration::ZERO) {
                sc.conn.on_timeout();
                sc.next_send_at = None;
            }
        }

        // 3. Process readable streams and replenish multi-CID state for established connections.
        for (&conn_id, sc) in conns.iter_mut() {
            if !sc.conn.is_established() {
                continue;
            }

            replenish_connection_ids(conn_id, sc, &mut cid_map);
            while sc.conn.path_event_next().is_some() {}

            let readable_streams: Vec<u64> = sc.conn.readable().collect();
            for stream_id in readable_streams {
                loop {
                    match sc.conn.stream_recv(stream_id, &mut stream_buf) {
                        Ok((read_len, fin)) => {
                            let chunk = &stream_buf[..read_len];
                            process_stream_chunk(sc, stream_id, chunk, fin, &opts.dir);
                            if fin {
                                break;
                            }
                        }
                        Err(quiche::Error::Done) => break,
                        Err(_) => {
                            sc.operations.remove(&stream_id);
                            break;
                        }
                    }
                }
            }

            // 4. Pump active downloads fairly round-robin (prevents one stream draining 100% of tx_cap).
            pump_error_streams(sc);
            pump_downloads_round_robin(sc);
        }

        // 5. Flush all outgoing QUIC packets with batched sendmmsg & BBRv2 pacing.
        let now = Instant::now();
        let mut any_more_immediate = false;
        let _ = sender.flush_wouldblock(&socket);
        for sc in conns.values_mut() {
            let res = sender.drain_conn(&mut sc.conn, &socket, now, sc.next_send_at);
            sc.next_send_at = res.next_send_at;
            if res.more_immediate {
                any_more_immediate = true;
            }
        }

        // 6. Prune closed connections and their Connection ID routing entries.
        conns.retain(|_, sc| {
            if sc.conn.is_closed() {
                for cid in &sc.cids {
                    cid_map.remove(cid);
                }
                false
            } else {
                true
            }
        });

        // 7. Skip polling if a full recv batch arrived or more immediate sends remain.
        if recv_count == net::UDP_BATCH_SIZE || any_more_immediate {
            continue;
        }

        let now = Instant::now();
        let mut wait_timeout: Option<Duration> = None;
        for sc in conns.values() {
            if let Some(t) = sc.conn.timeout() {
                wait_timeout = Some(wait_timeout.map_or(t, |cur| cur.min(t)));
            }
            if let Some(send_at) = sc.next_send_at {
                let rem = send_at.saturating_duration_since(now);
                wait_timeout = Some(wait_timeout.map_or(rem, |cur| cur.min(rem)));
            }
        }

        if wait_timeout == Some(Duration::ZERO) {
            continue;
        }

        if let Err(e) = net::poll_socket(
            &socket,
            None,
            wait_timeout,
            sender.has_wouldblock_pending(),
        ) {
            eprintln!("Socket poll error: {:?}", e);
            break;
        }
    }
}

fn replenish_connection_ids(
    conn_id: u64,
    sc: &mut ServerConn,
    cid_map: &mut HashMap<quiche::ConnectionId<'static>, u64>,
) {
    while let Some(retired) = sc.conn.retired_scid_next() {
        cid_map.remove(&retired);
        sc.cids.retain(|c| c != &retired);
    }

    while sc.conn.scids_left() > 0 {
        let mut scid_bytes = vec![0u8; quiche::MAX_CONN_ID_LEN];
        let mut token_bytes = [0u8; 16];
        if rand::rng().try_fill_bytes(&mut scid_bytes).is_err()
            || rand::rng().try_fill_bytes(&mut token_bytes).is_err()
        {
            break;
        }
        let scid = quiche::ConnectionId::from_vec(scid_bytes);
        let reset_token = u128::from_be_bytes(token_bytes);
        if sc.conn.new_scid(&scid, reset_token, false).is_ok() {
            cid_map.insert(scid.clone(), conn_id);
            sc.cids.push(scid);
        } else {
            break;
        }
    }
}

fn handle_udp_packet(
    pkt_buf: &mut [u8],
    src: SocketAddr,
    local_addr: SocketAddr,
    config: &mut quiche::Config,
    next_conn_id: &mut u64,
    conns: &mut HashMap<u64, ServerConn>,
    cid_map: &mut HashMap<quiche::ConnectionId<'static>, u64>,
) {
    let header = match quiche::Header::from_slice(pkt_buf, quiche::MAX_CONN_ID_LEN) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Failed to parse QUIC header: {:?}", e);
            return;
        }
    };

    let dcid = header.dcid.clone().into_owned();

    let conn_id = if let Some(&id) = cid_map.get(&dcid) {
        id
    } else {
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

        let id = *next_conn_id;
        *next_conn_id += 1;
        cid_map.insert(scid.clone(), id);
        conns.insert(
            id,
            ServerConn {
                conn,
                cids: vec![scid],
                next_send_at: None,
                operations: HashMap::new(),
                download_rr: VecDeque::new(),
                error_streams: Vec::new(),
            },
        );
        id
    };

    let Some(sc) = conns.get_mut(&conn_id) else {
        return;
    };

    let recv_info = quiche::RecvInfo {
        from: src,
        to: local_addr,
    };

    if let Err(e) = sc.conn.recv(pkt_buf, recv_info) {
        eprintln!("Connection read error: {:?}", e);
    }
}

fn pump_error_streams(sc: &mut ServerConn) {
    if sc.error_streams.is_empty() {
        return;
    }

    let mut remaining_streams = Vec::new();
    for s_id in sc.error_streams.drain(..) {
        let keep = match sc.operations.get_mut(&s_id) {
            Some(ActiveOperation::SendingError(err_resp)) => {
                let slice = &err_resp.buf[err_resp.pos..];
                match sc.conn.stream_send(s_id, slice, true) {
                    Ok(written) => {
                        err_resp.pos += written;
                        err_resp.pos < err_resp.buf.len()
                    }
                    Err(quiche::Error::Done) => true,
                    Err(_) => false,
                }
            }
            _ => false,
        };
        if keep {
            remaining_streams.push(s_id);
        } else {
            sc.operations.remove(&s_id);
        }
    }
    sc.error_streams = remaining_streams;
}

fn pump_downloads_round_robin(sc: &mut ServerConn) {
    if sc.download_rr.is_empty() || sc.conn.is_closed() {
        return;
    }

    let mut stalled = 0usize;
    while !sc.download_rr.is_empty() && stalled < sc.download_rr.len() {
        let Some(s_id) = sc.download_rr.pop_front() else {
            break;
        };

        let mut finished = false;
        let mut sent_this_quantum = 0usize;

        if let Some(ActiveOperation::Downloading(transfer)) = sc.operations.get_mut(&s_id) {
            while sent_this_quantum < STREAM_PUMP_QUANTUM {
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
                            let _ = sc.conn.stream_shutdown(s_id, quiche::Shutdown::Write, 1);
                            finished = true;
                            break;
                        }
                    }
                }

                let budget = STREAM_PUMP_QUANTUM - sent_this_quantum;
                let slice_end = transfer.len.min(transfer.pos + budget);
                let slice = &transfer.buf[transfer.pos..slice_end];
                let send_fin = transfer.reached_eof && slice_end == transfer.len;

                match sc.conn.stream_send(s_id, slice, send_fin) {
                    Ok(written) => {
                        transfer.pos += written;
                        sent_this_quantum += written;
                        if send_fin && transfer.pos == transfer.len {
                            finished = true;
                            break;
                        }
                        if written == 0 && !send_fin {
                            break;
                        }
                    }
                    Err(quiche::Error::Done) => break,
                    Err(_) => {
                        finished = true;
                        break;
                    }
                }
            }
        } else {
            continue;
        }

        if finished {
            sc.operations.remove(&s_id);
            stalled = 0;
        } else {
            sc.download_rr.push_back(s_id);
            if sent_this_quantum > 0 {
                stalled = 0;
            } else {
                stalled += 1;
            }
        }
    }
}

fn process_stream_chunk(
    sc: &mut ServerConn,
    stream_id: u64,
    chunk: &[u8],
    fin: bool,
    root_dir: &Path,
) {
    if let Some(operation) = sc.operations.get_mut(&stream_id) {
        match operation {
            ActiveOperation::Uploading(receiver) => {
                if !chunk.is_empty() {
                    if let Err(e) = receiver.file.write_all(chunk) {
                        eprintln!("[Server] Upload write error on stream {}: {:?}", stream_id, e);
                        receiver.completed = true;
                        let _ = sc.conn.stream_shutdown(stream_id, quiche::Shutdown::Write, 1);
                        sc.operations.remove(&stream_id);
                        return;
                    }
                }
                if fin {
                    let _ = receiver.file.flush();
                    let _ = sc.conn.stream_send(stream_id, b"", true);
                    receiver.completed = true;
                    sc.operations.remove(&stream_id);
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
                dispatch_command(sc, stream_id, &completed_cmd, fin, root_dir);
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
        sc.operations
            .insert(stream_id, ActiveOperation::PendingCommand(chunk.to_vec()));
        return;
    }

    dispatch_command(sc, stream_id, chunk, fin, root_dir);
}

fn resolve_safe_path(root_dir: &Path, rel_path: &str) -> Result<PathBuf, &'static str> {
    if rel_path.is_empty() {
        return Err("Empty path");
    }
    let candidate = Path::new(rel_path);
    for comp in candidate.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Invalid path");
            }
        }
    }
    Ok(root_dir.join(candidate))
}

fn dispatch_command(
    sc: &mut ServerConn,
    stream_id: u64,
    cmd_bytes: &[u8],
    fin: bool,
    root_dir: &Path,
) {
    if cmd_bytes.len() < 2 {
        queue_error(sc, stream_id, "Malformed command");
        return;
    }

    let command_byte = cmd_bytes[0];
    let payload = &cmd_bytes[1..];

    match command_byte {
        common::CMD_DOWNLOAD => {
            let rel_path = std::str::from_utf8(payload).unwrap_or("").trim();
            let full_path = match resolve_safe_path(root_dir, rel_path) {
                Ok(p) => p,
                Err(msg) => {
                    queue_error(sc, stream_id, msg);
                    return;
                }
            };

            match File::open(&full_path) {
                Ok(mut file) => {
                    net::advise_sequential(&file);

                    // Prepend RES_DOWNLOAD_START and pre-read the first chunk together
                    // so the initial QUIC packet carries full payload immediately.
                    let mut initial_buf = vec![0u8; STREAM_CHUNK_SIZE];
                    initial_buf[0] = common::RES_DOWNLOAD_START;
                    match file.read(&mut initial_buf[1..]) {
                        Ok(n) => {
                            sc.operations.insert(
                                stream_id,
                                ActiveOperation::Downloading(FileTransfer {
                                    file,
                                    buf: initial_buf,
                                    pos: 0,
                                    len: 1 + n,
                                    reached_eof: n == 0,
                                }),
                            );
                            sc.download_rr.push_back(stream_id);
                        }
                        Err(e) => {
                            queue_error(sc, stream_id, &format!("File read error: {e}"));
                        }
                    }
                }
                Err(e) => {
                    queue_error(sc, stream_id, &format!("File missing: {e}"));
                }
            }
        }
        common::CMD_UPLOAD => {
            let rel_path = std::str::from_utf8(payload).unwrap_or("").trim();
            let full_path = match resolve_safe_path(root_dir, rel_path) {
                Ok(p) => p,
                Err(msg) => {
                    queue_error(sc, stream_id, msg);
                    return;
                }
            };

            match OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&full_path)
            {
                Ok(file) => {
                    let _ = sc
                        .conn
                        .stream_send(stream_id, &[common::RES_UPLOAD_START], fin);
                    if !fin {
                        sc.operations.insert(
                            stream_id,
                            ActiveOperation::Uploading(FileReceiver {
                                file: BufWriter::with_capacity(UPLOAD_WRITE_BUF_SIZE, file),
                                completed: false,
                            }),
                        );
                    }
                }
                Err(e) => {
                    queue_error(
                        sc,
                        stream_id,
                        &format!("Failed to create destination file: {e}"),
                    );
                }
            }
        }
        _ => {
            eprintln!("[Server] Unknown command prefix received: {}", command_byte);
            queue_error(sc, stream_id, "Unknown command");
        }
    }
}

fn queue_error(sc: &mut ServerConn, stream_id: u64, msg: &str) {
    let mut buf = Vec::with_capacity(1 + msg.len());
    buf.push(common::RES_ERROR);
    buf.extend_from_slice(msg.as_bytes());
    sc.operations
        .insert(stream_id, ActiveOperation::SendingError(ErrorResponse { buf, pos: 0 }));
    sc.error_streams.push(stream_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_safe_path_rejects_traversal() {
        let root = Path::new("/files");
        assert!(resolve_safe_path(root, "file_1").is_ok());
        assert!(resolve_safe_path(root, "sub/file_1").is_ok());
        assert!(resolve_safe_path(root, "../etc/passwd").is_err());
        assert!(resolve_safe_path(root, "/etc/passwd").is_err());
        assert!(resolve_safe_path(root, "").is_err());
    }
}
