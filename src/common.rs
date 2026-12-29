const QFTP_PROTOCOL: &[u8] = b"qftp";
const MAX_STREAMS: u64 = 1000;
const INITIAL_MAX_DATA: u64 = 32 * 1024 * 1024; // 32 MiB
const INITIAL_MAX_STREAM_DATA: u64 = 16 * 1024 * 1024; // 16 MiB (aligned with nginx http3_stream_buffer_size)
const MAX_CONNECTION_WINDOW: u64 = 128 * 1024 * 1024; // 128 MiB (covers 2x BDP at 1 Gbit/s, 500 ms RTT)
const MAX_STREAM_WINDOW: u64 = 64 * 1024 * 1024; // 64 MiB
const MAX_IDLE_TIMEOUT_MS: u64 = 30_000; // 30 s
const ACTIVE_CONNECTION_ID_LIMIT: u64 = 8;
const INITIAL_CONGESTION_WINDOW_PACKETS: usize = 32;
const SEND_CAPACITY_FACTOR: f64 = 2.0;

pub const MAX_RECV_UDP_PAYLOAD_SIZE: usize = 65527;
pub const MAX_DATAGRAM_SIZE: usize = 1452; // Safe IPv4/IPv6 QUIC payload for standard 1500-byte Ethernet MTU
pub const QFTP_PORT: u16 = 8080;

pub fn new_quiche_config(
    is_server: bool,
    cert_path: Option<&str>,
    key_path: Option<&str>,
) -> Result<quiche::Config, quiche::Error> {
    let mut config = quiche::Config::new(quiche::PROTOCOL_VERSION)?;

    // Protocol & transport limits
    config.set_application_protos(&[QFTP_PROTOCOL])?;
    config.set_max_idle_timeout(MAX_IDLE_TIMEOUT_MS);
    config.set_max_recv_udp_payload_size(MAX_RECV_UDP_PAYLOAD_SIZE);
    config.set_max_send_udp_payload_size(MAX_DATAGRAM_SIZE);
    config.set_initial_max_streams_bidi(MAX_STREAMS);
    config.set_initial_max_streams_uni(MAX_STREAMS);

    // High-BDP flow control: ensure quiche uses INITIAL_MAX_* as initial window
    // instead of collapsing to its 48 KiB / 32 KiB defaults after the first window.
    config.set_initial_max_data(INITIAL_MAX_DATA);
    config.set_initial_max_stream_data_bidi_local(INITIAL_MAX_STREAM_DATA);
    config.set_initial_max_stream_data_bidi_remote(INITIAL_MAX_STREAM_DATA);
    config.set_initial_max_stream_data_uni(INITIAL_MAX_STREAM_DATA);
    config.set_max_connection_window(MAX_CONNECTION_WINDOW);
    config.set_max_stream_window(MAX_STREAM_WINDOW);
    config.set_use_initial_max_data_as_flow_control_win(true);
    config.set_send_capacity_factor(SEND_CAPACITY_FACTOR);

    // Connection migration & multi-CID support
    config.set_active_connection_id_limit(ACTIVE_CONNECTION_ID_LIMIT);
    config.set_disable_active_migration(false);

    // Congestion control, pacing & jitter/reordering resilience
    config.set_cc_algorithm(quiche::CongestionControlAlgorithm::Bbr2Gcongestion);
    config.set_initial_congestion_window_packets(INITIAL_CONGESTION_WINDOW_PACKETS);
    config.enable_pacing(true);
    config.set_enable_relaxed_loss_threshold(true);

    // TLS
    if is_server {
        config.load_cert_chain_from_pem_file(cert_path.unwrap_or("cert.crt"))?;
        config.load_priv_key_from_pem_file(key_path.unwrap_or("cert.key"))?;
    } else {
        config.verify_peer(false);
    }

    Ok(config)
}

pub const CMD_DOWNLOAD: u8 = 0x01;
pub const CMD_UPLOAD: u8 = 0x02;

pub const RES_ERROR: u8 = 0x00;
pub const RES_DOWNLOAD_START: u8 = 0x01;
pub const RES_UPLOAD_START: u8 = 0x02;
