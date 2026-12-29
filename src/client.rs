use crate::{common, net};
use rand::TryRng;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const STREAM_CHUNK_SIZE: usize = 256 * 1024;
const DOWNLOAD_WRITE_BUF_SIZE: usize = 256 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const ACK_DELAY_CAP: Duration = Duration::from_millis(2);
const ACK_THRESHOLD_STARTUP: usize = 4;
const ACK_THRESHOLD_STEADY: usize = 8;
const ACK_STARTUP_PKTS: u64 = 32;

pub struct ClientOptions {
    pub commands: Option<String>,
    pub parallel_max: usize,
    pub show_stats: bool,
}

pub fn run(opts: ClientOptions) -> Result<(), String> {
    let mut client = Client::new(opts.parallel_max, opts.show_stats);

    if let Some(cmd_str) = opts.commands {
        let result = run_batch(&mut client, &cmd_str);
        client.close();
        return result;
    }

    println!("qftp client - type ? for help");
    loop {
        print!("> ");
        io::stdout().flush().expect("Failed to flush stdout");

        let mut input = String::new();
        let bytes_read = io::stdin()
            .read_line(&mut input)
            .expect("Failed to read stdin");
        if bytes_read == 0 {
            // EOF on stdin (e.g. piped commands)
            break;
        }

        let mut should_quit = false;
        for segment in split_commands(&input) {
            let tokens = tokenize(&segment);
            if tokens.is_empty() {
                continue;
            }
            if tokens[0] == "q" {
                should_quit = true;
                break;
            }
            if let Err(err) = client.execute(&tokens, false) {
                eprintln!("{err}");
            }
        }
        if should_quit {
            break;
        }
    }

    let wait_res = client.wait_all();
    client.close();
    wait_res
}

fn run_batch(client: &mut Client, cmd_str: &str) -> Result<(), String> {
    for segment in split_commands(cmd_str) {
        let tokens = tokenize(&segment);
        if tokens.is_empty() {
            continue;
        }
        if tokens[0] == "q" {
            break;
        }
        client.execute(&tokens, true)?;
    }
    client.wait_all()
}

fn split_commands(input: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;

    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            ';' | '\n' if !in_quotes => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    commands.push(trimmed.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        commands.push(trimmed.to_string());
    }

    commands
}

fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut in_quotes = false;

    for ch in input.trim().chars() {
        match ch {
            ' ' | '\t' if !in_quotes => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            '"' => in_quotes = !in_quotes,
            _ => token.push(ch),
        }
    }

    if !token.is_empty() {
        tokens.push(token);
    }

    tokens
}

fn print_help() {
    println!(
        "open <host> - connect to a qftp server
get <file> - download a file
mget <file1> ... <fileX> - download multiple files in parallel
put <file> - upload a file
q - quit
? - print this information"
    );
}

struct PendingDownload {
    remote_path: String,
    local_save_path: PathBuf,
}

enum SinkState {
    AwaitingHeader,
    Receiving(BufWriter<File>),
    ReceivingError(Vec<u8>),
}

struct ClientSink {
    remote_path: String,
    local_save_path: PathBuf,
    state: SinkState,
}

struct ClientUpload {
    file: File,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    reached_eof: bool,
    fin_sent: bool,
    is_authorized: bool,
    failed: bool,
}

pub enum Command {
    Download {
        remote_path: String,
        local_save_path: PathBuf,
    },
    Upload {
        local_path: PathBuf,
        remote_save_path: String,
    },
    WaitAll(mpsc::Sender<Result<(), String>>),
    Close,
}

struct Client {
    sender: Option<mpsc::Sender<Command>>,
    wakeup: Option<net::WakeupSignal>,
    handle: Option<JoinHandle<()>>,
    parallel_max: usize,
    show_stats: bool,
}

impl Client {
    fn new(parallel_max: usize, show_stats: bool) -> Client {
        Client {
            sender: None,
            wakeup: None,
            handle: None,
            parallel_max,
            show_stats,
        }
    }

    fn send_cmd(&self, cmd: Command) -> Result<(), String> {
        let Some(ref sender) = self.sender else {
            return Err("Start a connection with open <host> first".to_string());
        };
        sender
            .send(cmd)
            .map_err(|e| format!("Connection thread disconnected: {e}"))?;
        if let Some(ref wakeup) = self.wakeup {
            wakeup.notify();
        }
        Ok(())
    }

    fn execute(&mut self, tokens: &[String], batch_mode: bool) -> Result<(), String> {
        let args = &tokens[1..];
        match tokens[0].as_str() {
            "open" => self.open(args, !batch_mode),
            "get" => {
                self.get(args)?;
                if batch_mode {
                    self.wait_all()?;
                }
                Ok(())
            }
            "mget" => {
                self.mget(args)?;
                if batch_mode {
                    self.wait_all()?;
                }
                Ok(())
            }
            "put" => {
                self.put(args)?;
                if batch_mode {
                    self.wait_all()?;
                }
                Ok(())
            }
            "?" => {
                print_help();
                Ok(())
            }
            cmd => Err(format!("Unknown command: {cmd}")),
        }
    }

    fn wait_all(&mut self) -> Result<(), String> {
        if self.sender.is_none() {
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        self.send_cmd(Command::WaitAll(tx))?;
        rx.recv()
            .map_err(|e| format!("Connection thread terminated unexpectedly: {e}"))?
    }

    fn close(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Command::Close);
        }
        if let Some(wakeup) = self.wakeup.take() {
            wakeup.notify();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    /// Open a new connection to a qftp server.
    fn open(&mut self, args: &[String], wait_for_handshake: bool) -> Result<(), String> {
        if args.len() != 1 {
            return Err("Usage: open <host>".to_string());
        }

        // Cleanly close any existing connection before opening a new one.
        self.close();

        let host_arg = args[0].as_str();
        let (server_name, server_addr) = resolve_server_addr(host_arg)?;

        let wakeup = net::WakeupSignal::new()
            .map_err(|e| format!("Failed to create wakeup signal: {e}"))?;
        let loop_wakeup = wakeup.clone();

        let (tx, rx) = mpsc::channel::<Command>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let parallel_max = self.parallel_max;
        let show_stats = self.show_stats;

        let handle = thread::spawn(move || {
            run_quic_client_loop(
                server_name,
                server_addr,
                parallel_max,
                show_stats,
                rx,
                loop_wakeup,
                ready_tx,
            );
        });

        if !wait_for_handshake {
            self.sender = Some(tx);
            self.wakeup = Some(wakeup);
            self.handle = Some(handle);
            return Ok(());
        }

        match ready_rx.recv_timeout(HANDSHAKE_TIMEOUT) {
            Ok(Ok(())) => {
                self.sender = Some(tx);
                self.wakeup = Some(wakeup);
                self.handle = Some(handle);
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = tx.send(Command::Close);
                wakeup.notify();
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = tx.send(Command::Close);
                wakeup.notify();
                let _ = handle.join();
                Err(format!(
                    "Timed out connecting to {host_arg} ({server_addr})"
                ))
            }
        }
    }

    /// Download a single file from the active server connection.
    fn get(&mut self, args: &[String]) -> Result<(), String> {
        if args.len() != 1 {
            return Err("Usage: get <file>".to_string());
        }
        if self.sender.is_none() {
            return Err("Start a connection with open <host> before calling get".to_string());
        }

        let remote_path = args[0].clone();
        let local_save_path = local_basename(&remote_path)?;
        self.send_cmd(Command::Download {
            remote_path,
            local_save_path,
        })
    }

    /// Download multiple files from the active server connection.
    fn mget(&mut self, args: &[String]) -> Result<(), String> {
        if args.is_empty() {
            return Err("Usage: mget <file1> ... <fileX>".to_string());
        }
        if self.sender.is_none() {
            return Err("Start a connection with open <host> before calling mget".to_string());
        }

        for remote_path in args {
            let local_save_path = local_basename(remote_path)?;
            self.send_cmd(Command::Download {
                remote_path: remote_path.clone(),
                local_save_path,
            })?;
        }
        Ok(())
    }

    /// Upload a single file to the active server connection.
    fn put(&mut self, args: &[String]) -> Result<(), String> {
        if args.len() != 1 {
            return Err("Usage: put <file>".to_string());
        }
        if self.sender.is_none() {
            return Err("Start a connection with open <host> before calling put".to_string());
        }

        let local_path = PathBuf::from(&args[0]);
        let remote_save_path = Path::new(&local_path)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("Invalid local file path: {}", args[0]))?
            .to_string();

        self.send_cmd(Command::Upload {
            local_path,
            remote_save_path,
        })
    }
}

fn local_basename(remote_path: &str) -> Result<PathBuf, String> {
    Path::new(remote_path)
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(|| format!("Invalid remote file path: {remote_path}"))
}

fn resolve_server_addr(host_arg: &str) -> Result<(String, SocketAddr), String> {
    if let Ok(addr) = host_arg.parse::<SocketAddr>() {
        return Ok((addr.ip().to_string(), addr));
    }

    let (server_name, target) = if host_arg.contains(':') {
        let name = host_arg.split(':').next().unwrap_or(host_arg).to_string();
        (name, host_arg.to_string())
    } else {
        (
            host_arg.to_string(),
            format!("{host_arg}:{}", common::QFTP_PORT),
        )
    };

    let mut addrs = target
        .to_socket_addrs()
        .map_err(|e| format!("Failed to resolve {host_arg}: {e}"))?;

    let mut fallback = None;
    for addr in addrs.by_ref() {
        if addr.is_ipv4() {
            return Ok((server_name, addr));
        }
        if fallback.is_none() {
            fallback = Some(addr);
        }
    }

    fallback
        .map(|addr| (server_name, addr))
        .ok_or_else(|| format!("No socket address found for {host_arg}"))
}

fn run_quic_client_loop(
    server_name: String,
    server_addr: SocketAddr,
    parallel_max: usize,
    show_stats: bool,
    rx: mpsc::Receiver<Command>,
    wakeup: net::WakeupSignal,
    ready_tx: mpsc::Sender<Result<(), String>>,
) {
    let start_time = Instant::now();

    let mut config = match common::new_quiche_config(false, None, None) {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Failed to create quiche config: {e:?}")));
            return;
        }
    };

    let bind_addr = if server_addr.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = match UdpSocket::bind(bind_addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Failed to bind UDP socket: {e}")));
            return;
        }
    };
    if let Err(e) = net::configure_udp_socket(&socket) {
        let _ = ready_tx.send(Err(format!("Failed to configure UDP socket: {e}")));
        return;
    }
    let local_addr = match socket.local_addr() {
        Ok(a) => a,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Failed to get UDP socket local_addr: {e}")));
            return;
        }
    };

    let mut scid_bytes = vec![0u8; quiche::MAX_CONN_ID_LEN];
    rand::rng()
        .try_fill_bytes(&mut scid_bytes)
        .expect("Failed to generate connection ID");
    let scid = quiche::ConnectionId::from_vec(scid_bytes);

    let mut conn = match quiche::connect(
        Some(&server_name),
        &scid,
        local_addr,
        server_addr,
        &mut config,
    ) {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("Failed to create quiche connection: {e:?}")));
            return;
        }
    };

    let mut receiver = net::UdpBatchReceiver::new();
    let mut sender = net::UdpBatchSender::new();
    let mut chunk_buf = vec![0u8; STREAM_CHUNK_SIZE];

    let mut next_stream_id: u64 = 0;
    let mut pending_downloads: VecDeque<PendingDownload> = VecDeque::new();
    let mut pending_uploads: VecDeque<(PathBuf, String)> = VecDeque::new();
    let mut client_sinks: HashMap<u64, ClientSink> = HashMap::new();
    let mut client_uploads: HashMap<u64, ClientUpload> = HashMap::new();
    let mut waiters: Vec<mpsc::Sender<Result<(), String>>> = Vec::new();
    let mut batch_error: Option<String> = None;
    let mut ready_tx = Some(ready_tx);
    let mut closing = false;
    let mut last_recv_full = false;
    let mut total_downloaded_bytes: u64 = 0;
    let mut total_pkts_recv: u64 = 0;
    let mut ack_pending_pkts: usize = 0;
    let mut ack_deadline: Option<Instant> = None;
    let mut need_immediate_send = false;

    // Immediately transmit the Initial QUIC handshake packet.
    let res = sender.drain_conn(&mut conn, &socket, Instant::now(), None);
    let mut next_send_at: Option<Instant> = res.next_send_at;

    loop {
        // Notify open() caller as soon as the QUIC handshake completes.
        if conn.is_established() {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Ok(()));
            }
            replenish_client_scids(&mut conn);
            while conn.path_event_next().is_some() {}
        }

        // Drain incoming commands from the CLI thread.
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Command::Download {
                    remote_path,
                    local_save_path,
                } => {
                    pending_downloads.push_back(PendingDownload {
                        remote_path,
                        local_save_path,
                    });
                }
                Command::Upload {
                    local_path,
                    remote_save_path,
                } => {
                    pending_uploads.push_back((local_path, remote_save_path));
                }
                Command::WaitAll(tx) => {
                    waiters.push(tx);
                }
                Command::Close => {
                    closing = true;
                    if show_stats {
                        print_connection_stats(&conn, start_time.elapsed(), total_downloaded_bytes);
                    }
                    let _ = conn.close(true, 0x0, b"done");
                    let _ = sender.drain_conn(&mut conn, &socket, Instant::now(), None);
                    break;
                }
            }
        }

        if closing {
            break;
        }

        // Dispatch queued uploads once the QUIC handshake has established.
        if conn.is_established() {
            while let Some((local_path, remote_save_path)) = pending_uploads.pop_front() {
                match File::open(&local_path) {
                    Ok(file) => {
                        net::advise_sequential(&file);
                        let stream_id = next_stream_id;
                        let mut payload = Vec::with_capacity(1 + remote_save_path.len());
                        payload.push(common::CMD_UPLOAD);
                        payload.extend_from_slice(remote_save_path.as_bytes());

                        match conn.stream_send(stream_id, &payload, false) {
                            Ok(written) if written == payload.len() => {
                                next_stream_id += 4;
                                need_immediate_send = true;
                                client_uploads.insert(
                                    stream_id,
                                    ClientUpload {
                                        file,
                                        buf: vec![0u8; STREAM_CHUNK_SIZE],
                                        pos: 0,
                                        len: 0,
                                        reached_eof: false,
                                        fin_sent: false,
                                        is_authorized: false,
                                        failed: false,
                                    },
                                );
                            }
                            Err(quiche::Error::StreamLimit) | Err(quiche::Error::Done) => {
                                pending_uploads.push_front((local_path, remote_save_path));
                                break;
                            }
                            Ok(_) => {
                                record_error(
                                    &mut batch_error,
                                    format!("Partial upload command send for {remote_save_path}"),
                                );
                            }
                            Err(e) => {
                                record_error(
                                    &mut batch_error,
                                    format!("Failed to initiate upload: {e:?}"),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        record_error(
                            &mut batch_error,
                            format!("Local file error ({}): {e}", local_path.display()),
                        );
                    }
                }
            }
        }

        // Dispatch queued downloads up to parallel_max concurrent QUIC streams.
        if conn.is_established() {
            while client_sinks.len() < parallel_max {
                let Some(req) = pending_downloads.pop_front() else {
                    break;
                };

                let stream_id = next_stream_id;
                let mut payload = Vec::with_capacity(1 + req.remote_path.len());
                payload.push(common::CMD_DOWNLOAD);
                payload.extend_from_slice(req.remote_path.as_bytes());

                match conn.stream_send(stream_id, &payload, true) {
                    Ok(written) if written == payload.len() => {
                        next_stream_id += 4;
                        need_immediate_send = true;
                        client_sinks.insert(
                            stream_id,
                            ClientSink {
                                remote_path: req.remote_path,
                                local_save_path: req.local_save_path,
                                state: SinkState::AwaitingHeader,
                            },
                        );
                    }
                    Err(quiche::Error::StreamLimit) | Err(quiche::Error::Done) => {
                        pending_downloads.push_front(req);
                        break;
                    }
                    Ok(_) => {
                        record_error(
                            &mut batch_error,
                            format!("Partial command send for {}", req.remote_path),
                        );
                    }
                    Err(e) => {
                        record_error(
                            &mut batch_error,
                            format!("Failed to request {}: {e:?}", req.remote_path),
                        );
                    }
                }
            }
        }

        // Pump active uploads.
        if conn.is_established() {
            client_uploads.retain(|&stream_id, transfer| {
                if transfer.failed {
                    return false;
                }
                if !transfer.is_authorized || transfer.fin_sent {
                    return true;
                }

                loop {
                    if transfer.pos == transfer.len && !transfer.reached_eof {
                        transfer.pos = 0;
                        match transfer.file.read(&mut transfer.buf) {
                            Ok(0) => {
                                transfer.reached_eof = true;
                                transfer.len = 0;
                            }
                            Ok(n) => transfer.len = n,
                            Err(e) => {
                                record_error(
                                    &mut batch_error,
                                    format!("Upload read error on stream {stream_id}: {e}"),
                                );
                                return false;
                            }
                        }
                    }

                    let remaining = &transfer.buf[transfer.pos..transfer.len];
                    match conn.stream_send(stream_id, remaining, transfer.reached_eof) {
                        Ok(written) => {
                            transfer.pos += written;
                            if written > 0 || transfer.reached_eof {
                                need_immediate_send = true;
                            }
                            if transfer.reached_eof && transfer.pos == transfer.len {
                                transfer.fin_sent = true;
                                return true;
                            }
                            if written == 0 && !transfer.reached_eof {
                                return true;
                            }
                        }
                        Err(quiche::Error::Done) => return true,
                        Err(e) => {
                            record_error(
                                &mut batch_error,
                                format!("Upload send error on stream {stream_id}: {e:?}"),
                            );
                            return false;
                        }
                    }
                }
            });
        }

        // Flush outgoing QUIC packets with RFC 9000 delayed ACK coalescing during pure downloads
        // so the client does not saturate asymmetric uplinks with 1:1 ACKs.
        let now = Instant::now();
        let ack_threshold = if total_pkts_recv <= ACK_STARTUP_PKTS {
            ACK_THRESHOLD_STARTUP
        } else {
            ACK_THRESHOLD_STEADY
        };
        let ack_due = ack_pending_pkts >= ack_threshold
            || ack_deadline.is_some_and(|d| now >= d);
        let should_flush = !conn.is_established()
            || need_immediate_send
            || ack_due
            || sender.has_wouldblock_pending()
            || !client_uploads.is_empty();

        let drain_res = if should_flush {
            need_immediate_send = false;
            ack_pending_pkts = 0;
            ack_deadline = None;
            let res = sender.drain_conn(&mut conn, &socket, now, next_send_at);
            next_send_at = res.next_send_at;
            res
        } else {
            net::DrainResult {
                next_send_at,
                more_immediate: false,
            }
        };

        // Notify waiters once established and all transfers have completed.
        let all_idle = pending_downloads.is_empty()
            && pending_uploads.is_empty()
            && client_sinks.is_empty()
            && client_uploads.is_empty();
        if conn.is_established() && all_idle && !waiters.is_empty() {
            let outcome = match batch_error.take() {
                Some(err) => Err(err),
                None => Ok(()),
            };
            for tx in waiters.drain(..) {
                let _ = tx.send(outcome.clone());
            }
        }

        if conn.is_closed() {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err("QUIC connection closed during handshake".to_string()));
            }
            let incomplete = !conn.is_established() || !all_idle;
            let err_msg = batch_error.take().unwrap_or_else(|| {
                if incomplete {
                    "QUIC connection closed before all transfers completed".to_string()
                } else {
                    "QUIC connection closed".to_string()
                }
            });
            for tx in waiters.drain(..) {
                let _ = tx.send(if incomplete {
                    Err(err_msg.clone())
                } else {
                    Ok(())
                });
            }
            break;
        }

        // Wait for UDP packet, CLI command wakeup, or earliest QUIC/pacing/ACK deadline.
        let conn_timeout = conn.timeout();
        if conn_timeout == Some(Duration::ZERO) {
            conn.on_timeout();
            next_send_at = None;
            need_immediate_send = true;
            continue;
        }

        if !last_recv_full && !drain_res.more_immediate {
            let now = Instant::now();
            let pacing_timeout = next_send_at.map(|t| t.saturating_duration_since(now));
            let ack_timeout = ack_deadline.map(|t| t.saturating_duration_since(now));
            let mut wait_timeout = conn_timeout;
            for cand in [pacing_timeout, ack_timeout].into_iter().flatten() {
                wait_timeout = Some(wait_timeout.map_or(cand, |cur| cur.min(cand)));
            }

            if wait_timeout != Some(Duration::ZERO) {
                if let Err(e) = net::poll_socket(
                    &socket,
                    Some(&wakeup),
                    wait_timeout,
                    sender.has_wouldblock_pending(),
                ) {
                    record_error(&mut batch_error, format!("Socket poll error: {e}"));
                    break;
                }
            }
        }

        // Receive a bounded batch of UDP packets (up to 64) before draining streams and sending ACKs.
        let recv_count = match receiver.recv_batch(&socket) {
            Ok(n) => n,
            Err(e) => {
                record_error(&mut batch_error, format!("Socket read error: {e}"));
                break;
            }
        };
        last_recv_full = recv_count == net::UDP_BATCH_SIZE;
        if recv_count > 0 {
            total_pkts_recv += recv_count as u64;
            ack_pending_pkts += recv_count;
            if ack_deadline.is_none() {
                ack_deadline = Some(Instant::now() + ACK_DELAY_CAP);
            }
        }

        for i in 0..recv_count {
            let (pkt_buf, src) = receiver.packet_mut(i);
            let recv_info = quiche::RecvInfo {
                from: src,
                to: local_addr,
            };
            if let Err(e) = conn.recv(pkt_buf, recv_info) {
                eprintln!("[Client] QUIC recv error: {:?}", e);
            }
        }

        // Fire QUIC timer if expired.
        if conn.timeout() == Some(Duration::ZERO) {
            conn.on_timeout();
            next_send_at = None;
            need_immediate_send = true;
        }

        // Drain all readable streams.
        if conn.is_established() {
            let readable_streams: Vec<u64> = conn.readable().collect();
            for stream_id in readable_streams {
                loop {
                    match conn.stream_recv(stream_id, &mut chunk_buf) {
                        Ok((read_len, fin)) => {
                            if let Some(sink) = client_sinks.get_mut(&stream_id) {
                                let mut remove_sink = false;
                                if read_len > 0 {
                                    let data = &chunk_buf[..read_len];
                                    match &mut sink.state {
                                        SinkState::AwaitingHeader => {
                                            let status = data[0];
                                            let rest = &data[1..];
                                            if status == common::RES_DOWNLOAD_START {
                                                match OpenOptions::new()
                                                    .create(true)
                                                    .write(true)
                                                    .truncate(true)
                                                    .open(&sink.local_save_path)
                                                {
                                                    Ok(file) => {
                                                        let mut writer = BufWriter::with_capacity(
                                                            DOWNLOAD_WRITE_BUF_SIZE,
                                                            file,
                                                        );
                                                        if !rest.is_empty() {
                                                            total_downloaded_bytes +=
                                                                rest.len() as u64;
                                                            if let Err(e) = writer.write_all(rest) {
                                                                record_error(
                                                                    &mut batch_error,
                                                                    format!(
                                                                        "Failed writing {}: {e}",
                                                                        sink.local_save_path
                                                                            .display()
                                                                    ),
                                                                );
                                                                remove_sink = true;
                                                            }
                                                        }
                                                        sink.state = SinkState::Receiving(writer);
                                                    }
                                                    Err(e) => {
                                                        record_error(
                                                            &mut batch_error,
                                                            format!(
                                                                "Failed creating {}: {e}",
                                                                sink.local_save_path.display()
                                                            ),
                                                        );
                                                        remove_sink = true;
                                                    }
                                                }
                                            } else {
                                                let mut err_bytes = Vec::new();
                                                if status == common::RES_ERROR {
                                                    err_bytes.extend_from_slice(rest);
                                                } else {
                                                    err_bytes.extend_from_slice(
                                                        format!(
                                                            "Unexpected status byte: 0x{status:02x}"
                                                        )
                                                        .as_bytes(),
                                                    );
                                                }
                                                sink.state = SinkState::ReceivingError(err_bytes);
                                            }
                                        }
                                        SinkState::Receiving(writer) => {
                                            total_downloaded_bytes += data.len() as u64;
                                            if let Err(e) = writer.write_all(data) {
                                                record_error(
                                                    &mut batch_error,
                                                    format!(
                                                        "Failed writing {}: {e}",
                                                        sink.local_save_path.display()
                                                    ),
                                                );
                                                remove_sink = true;
                                            }
                                        }
                                        SinkState::ReceivingError(err_bytes) => {
                                            err_bytes.extend_from_slice(data);
                                        }
                                    }
                                }

                                if fin {
                                    match &mut sink.state {
                                        SinkState::Receiving(writer) => {
                                            if let Err(e) = writer.flush() {
                                                record_error(
                                                    &mut batch_error,
                                                    format!(
                                                        "Failed flushing {}: {e}",
                                                        sink.local_save_path.display()
                                                    ),
                                                );
                                            }
                                        }
                                        SinkState::ReceivingError(err_bytes) => {
                                            let msg = String::from_utf8_lossy(err_bytes);
                                            record_error(
                                                &mut batch_error,
                                                format!(
                                                    "Download failed for {}: {}",
                                                    sink.remote_path, msg
                                                ),
                                            );
                                        }
                                        SinkState::AwaitingHeader => {
                                            record_error(
                                                &mut batch_error,
                                                format!(
                                                    "Empty response from server for {}",
                                                    sink.remote_path
                                                ),
                                            );
                                        }
                                    }
                                    remove_sink = true;
                                }

                                if remove_sink {
                                    client_sinks.remove(&stream_id);
                                }
                            } else if let Some(upload) = client_uploads.get_mut(&stream_id) {
                                if !upload.is_authorized && read_len > 0 {
                                    match chunk_buf[0] {
                                        common::RES_UPLOAD_START => {
                                            upload.is_authorized = true;
                                        }
                                        common::RES_ERROR => {
                                            let msg = std::str::from_utf8(&chunk_buf[1..read_len])
                                                .unwrap_or("Denied");
                                            record_error(
                                                &mut batch_error,
                                                format!("Server rejected upload: {msg}"),
                                            );
                                            upload.failed = true;
                                        }
                                        _ => {}
                                    }
                                }
                                if fin {
                                    client_uploads.remove(&stream_id);
                                }
                            }

                            if fin {
                                break;
                            }
                        }
                        Err(quiche::Error::Done) => break,
                        Err(e) => {
                            record_error(
                                &mut batch_error,
                                format!("Stream {stream_id} recv error: {e:?}"),
                            );
                            client_sinks.remove(&stream_id);
                            client_uploads.remove(&stream_id);
                            break;
                        }
                    }
                }
            }
        }
    }
}

fn replenish_client_scids(conn: &mut quiche::Connection) {
    while conn.retired_scid_next().is_some() {}
    while conn.scids_left() > 0 {
        let mut scid_bytes = vec![0u8; quiche::MAX_CONN_ID_LEN];
        let mut token_bytes = [0u8; 16];
        if rand::rng().try_fill_bytes(&mut scid_bytes).is_err()
            || rand::rng().try_fill_bytes(&mut token_bytes).is_err()
        {
            break;
        }
        let scid = quiche::ConnectionId::from_vec(scid_bytes);
        let reset_token = u128::from_be_bytes(token_bytes);
        if conn.new_scid(&scid, reset_token, false).is_err() {
            break;
        }
    }
}

fn print_connection_stats(conn: &quiche::Connection, elapsed: Duration, downloaded_bytes: u64) {
    let stats = conn.stats();
    let secs = elapsed.as_secs_f64().max(1e-6);
    let goodput_mbps = (downloaded_bytes as f64 * 8.0) / (secs * 1e6);
    let path_info = conn.path_stats().next().map_or_else(
        || "rtt=n/a cwnd=n/a".to_string(),
        |p| {
            format!(
                "rtt={:.2}ms min_rtt={:?} cwnd={}B",
                p.rtt.as_secs_f64() * 1000.0,
                p.min_rtt,
                p.cwnd
            )
        },
    );
    eprintln!(
        "[Stats] elapsed={:.4}s downloaded={}B goodput={:.2}Mbps pkts_recv={} pkts_sent={} lost={} retrans={} {}",
        secs,
        downloaded_bytes,
        goodput_mbps,
        stats.recv,
        stats.sent,
        stats.lost,
        stats.retrans,
        path_info
    );
}

fn record_error(slot: &mut Option<String>, msg: String) {
    eprintln!("[Client] {msg}");
    if slot.is_none() {
        *slot = Some(msg);
    }
}
