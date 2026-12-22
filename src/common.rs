const QFTP_PROTOCOL: &[u8] = b"qftp";
const MAX_STREAMS: u64 = 1000;
const INITIAL_MAX_DATA: u64 = 16 * 1024 * 1024; // 16 MiB
const INITIAL_MAX_STREAM_DATA: u64 = 4 * 1024 * 1024; // 4 MiB
const MAX_CONNECTION_WINDOW: u64 = 64 * 1024 * 1024; // 64 MiB
const MAX_STREAM_WINDOW: u64 = 32 * 1024 * 1024; // 32 MiB
const MAX_IDLE_TIMEOUT_MS: u64 = 30_000; // 30 s
pub const MAX_DATAGRAM_SIZE: usize = 1350;
pub const QFTP_PORT: u16 = 8080;

pub fn new_quiche_config(
    is_server: bool,
    cert_path: Option<&str>,
    key_path: Option<&str>,
) -> Result<quiche::Config, quiche::Error> {
    let mut config = quiche::Config::new(quiche::PROTOCOL_VERSION)?;

    // Required settings
    config.set_application_protos(&[QFTP_PROTOCOL])?;
    config.set_max_idle_timeout(MAX_IDLE_TIMEOUT_MS);
    config.set_max_recv_udp_payload_size(MAX_DATAGRAM_SIZE);
    config.set_max_send_udp_payload_size(MAX_DATAGRAM_SIZE);
    config.set_initial_max_streams_bidi(MAX_STREAMS);
    config.set_initial_max_streams_uni(MAX_STREAMS);
    config.set_initial_max_data(INITIAL_MAX_DATA);
    config.set_initial_max_stream_data_bidi_local(INITIAL_MAX_STREAM_DATA);
    config.set_initial_max_stream_data_bidi_remote(INITIAL_MAX_STREAM_DATA);
    config.set_initial_max_stream_data_uni(INITIAL_MAX_STREAM_DATA);
    config.set_max_connection_window(MAX_CONNECTION_WINDOW);
    config.set_max_stream_window(MAX_STREAM_WINDOW);
    config.set_disable_active_migration(false);

    // Congestion control
    config.set_cc_algorithm(quiche::CongestionControlAlgorithm::CUBIC);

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
