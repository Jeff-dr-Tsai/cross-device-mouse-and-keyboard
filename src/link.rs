//! A short TCP bootstrap exchanges public certificates only. The bootstrap
//! is untrusted. User verification binds this *live* QUIC session to the two
//! screens on first use. A saved connection uses the pinned TLS identities
//! instead and never accepts new trust material from the network.
use crate::profile::{Credentials, Profile, Store, lan};
use crate::router::{Command, Edge, Local, Packet};
use anyhow::{Context, Result, bail, ensure};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use quinn::{
    Endpoint, RecvStream, SendStream,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer},
};
use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{Instant, timeout},
};

// Preserve the original v3 wire identifiers for peer compatibility.
const NAME: &str = "mwb.local";
const SERVICE: &str = "_mwb-v3._tcp.local.";
const MAGIC: &[u8; 6] = b"MWB03\n";
const RESUME: &[u8; 6] = b"MWBR3\n";
pub(crate) const RETRY_CODE: u32 = 0x4d57;
const PAIR_WAIT: Duration = Duration::from_secs(120);
const MAX_FRAME: usize = 256;

pub async fn discover() -> Result<()> {
    let daemon = ServiceDaemon::new()?;
    let list = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut seen = std::collections::BTreeSet::new();
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, list.recv_async()).await {
        if let ServiceEvent::ServiceResolved(info) = event {
            for ip in info.get_addresses_v4() {
                if lan(ip) && seen.insert((ip, info.port)) {
                    println!("join {ip} --port {}", info.port);
                }
            }
        }
    }
    daemon.shutdown()?;
    if seen.is_empty() {
        println!("找不到裝置，可直接使用對方的區網 IP。");
    }
    Ok(())
}

pub struct Link {
    endpoint: Endpoint,
    conn: quinn::Connection,
    host: bool,
    service: SocketAddrV4,
    fresh: Option<Credentials>,
}
impl Link {
    pub async fn host(listener: TcpListener, announce: bool) -> Result<Self> {
        Self::listen(listener, announce, None).await
    }
    async fn listen(
        listener: TcpListener,
        announce: bool,
        saved: Option<&Profile>,
    ) -> Result<Self> {
        let addr = listener.local_addr()?;
        ensure!(
            matches!(addr,SocketAddr::V4(a) if lan(*a.ip())),
            "請指定本機區網 IPv4 位址"
        );
        let ad = if announce {
            let daemon = ServiceDaemon::new()?;
            let id = format!("cdmk-{}", std::process::id());
            let service = ServiceInfo::new(
                SERVICE,
                &id,
                &format!("{id}.local."),
                addr.ip(),
                addr.port(),
                None,
            )?;
            daemon.register(service)?;
            Some(daemon)
        } else {
            None
        };
        if saved.is_some() {
            println!("在 {addr} 等待已配對的電腦，請在另一台選取對應設定檔。");
        } else {
            println!(
                "等待配對 {addr}，請在另一台執行 join {} --port {}",
                addr.ip(),
                addr.port()
            );
        }
        let (socket, _) = loop {
            let (socket, peer) = listener.accept().await?;
            if matches!(peer,SocketAddr::V4(a) if lan(*a.ip())) {
                break (socket, peer);
            }
        };
        if let Some(ad) = ad {
            let _ = ad.shutdown();
        }
        timeout(
            Duration::from_secs(12),
            Self::bootstrap(socket, true, saved),
        )
        .await
        .context("配對連線逾時")?
    }
    pub async fn join(addr: SocketAddrV4) -> Result<Self> {
        Self::connect(addr, None).await
    }
    async fn connect(addr: SocketAddrV4, saved: Option<&Profile>) -> Result<Self> {
        ensure!(lan(*addr.ip()), "限區域網路 IPv4");
        // A saved profile can be selected on either computer first. Retry
        // only connections that failed *before* the peer answered TCP.
        let wait = if saved.is_some() { 30 } else { 12 };
        let tcp = timeout(Duration::from_secs(wait), async {
            let mut notified = false;
            loop {
                match TcpStream::connect(addr).await {
                    Err(e)
                        if saved.is_some() && e.kind() == std::io::ErrorKind::ConnectionRefused =>
                    {
                        if !notified {
                            println!("請在另一台選擇對應設定檔，將在 30 秒內重試。");
                            notified = true;
                        }
                        tokio::time::sleep(Duration::from_millis(750)).await;
                    }
                    result => return result,
                }
            }
        })
        .await
        .context("未連到等待端，請確認 IP 和連接埠")??;
        timeout(Duration::from_secs(12), Self::bootstrap(tcp, false, saved))
            .await
            .context("連線逾時，請確認 TCP 及 UDP 通訊埠")?
    }

    pub async fn resume(p: &Profile) -> Result<Self> {
        let link = if p.host {
            let listener = TcpListener::bind(p.endpoint)
                .await
                .context("無法監聽，若本機位址已變更請更新設定檔")?;
            Self::listen(listener, false, Some(p)).await
        } else {
            Self::connect(p.endpoint, Some(p)).await
        };
        link.context("設定檔重連失敗。請確認裝置、位址與兩端設定檔是否對應，原有信任未變更")
    }

    async fn bootstrap(mut tcp: TcpStream, host: bool, saved: Option<&Profile>) -> Result<Self> {
        let local = tcp.local_addr()?;
        let peer = tcp.peer_addr()?;
        let SocketAddr::V4(service) = (if host { local } else { peer }) else {
            bail!("需要區網 IPv4")
        };
        tcp.set_nodelay(true)?;
        let magic = if saved.is_some() { RESUME } else { MAGIC };
        tcp.write_all(magic).await?;
        let mut tag = [0; 6];
        tcp.read_exact(&mut tag).await?;
        ensure!(
            &tag == magic,
            "版本或連線模式不符，請兩台都更新到 0.3.0 並選擇同一模式"
        );

        let credentials = if let Some(profile) = saved {
            // No certificate exchange over TCP on a reconnect.
            profile.credentials.clone()
        } else {
            let identity = rcgen::generate_simple_self_signed(vec![NAME.into()])?;
            let cert = identity.cert.der().as_ref().to_vec();
            tcp.write_u16(cert.len().try_into()?).await?;
            tcp.write_all(&cert).await?;
            let n = tcp.read_u16().await? as usize;
            ensure!((128..=4096).contains(&n), "invalid certificate size");
            let mut der = vec![0; n];
            tcp.read_exact(&mut der).await?;
            ensure!(der != cert, "對端與本機憑證相同");
            Credentials {
                cert,
                key: identity.signing_key.serialize_der(),
                peer: der,
            }
        };
        let cert = CertificateDer::from(credentials.cert.clone());
        let key = PrivatePkcs8KeyDer::from(credentials.key.clone());
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(credentials.peer.clone()))?;
        let mut transport = quinn::TransportConfig::default();
        transport
            .keep_alive_interval(Some(Duration::from_secs(3)))
            .max_concurrent_bidi_streams(1u8.into())
            .max_concurrent_uni_streams(0u8.into());
        // Match Quinn’s rustls-ring provider on Linux and Windows GNU.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let (endpoint, conn) = if host {
            let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                Arc::new(roots),
                provider.clone(),
            )
            .build()?;
            let tls = rustls::ServerConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_client_cert_verifier(verifier)
                .with_single_cert(vec![cert], key.into())?;
            let mut cfg =
                quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
            cfg.transport_config(Arc::new(transport)).migration(false);
            // A failed handshake can briefly leave Quinn draining the previous
            // socket. Retry binding this same address, never change peers.
            let deadline = Instant::now() + Duration::from_secs(2);
            let ep = loop {
                match Endpoint::server(cfg.clone(), local) {
                    Ok(ep) => break ep,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::AddrInUse
                            && Instant::now() < deadline =>
                    {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                    Err(err) => return Err(err).context("無法監聽指定的 UDP 連接埠"),
                }
            };
            tcp.write_u8(1).await?;
            let incoming = loop {
                let inc = ep.accept().await.context("listener closed")?;
                if inc.remote_address().ip() == peer.ip() {
                    break inc;
                }
                inc.refuse();
            };
            let conn = incoming.await?;
            ep.set_server_config(None);
            (ep, conn)
        } else {
            let tls = rustls::ClientConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(roots)
                .with_client_auth_cert(vec![cert], key.into())?;
            let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
            cfg.transport_config(Arc::new(transport));
            ensure!(tcp.read_u8().await? == 1, "QUIC not ready");
            let ep = Endpoint::client(SocketAddr::new(local.ip(), 0))?;
            let conn = ep.connect_with(cfg, peer, NAME)?.await?;
            (ep, conn)
        };
        // Verify the actual leaf from the completed mutual TLS handshake,
        // not just the certificate sent over the unauthenticated bootstrap.
        let chain = conn
            .peer_identity()
            .and_then(|id| id.downcast::<Vec<CertificateDer<'static>>>().ok())
            .context("對端未提供憑證")?;
        ensure!(
            chain
                .first()
                .is_some_and(|leaf| leaf.as_ref() == credentials.peer.as_slice()),
            "對端身分不符，已拒絕連線"
        );
        Ok(Self {
            endpoint,
            conn,
            host,
            service,
            fresh: saved.is_none().then_some(credentials),
        })
    }
    pub fn code(&self) -> Result<String> {
        let mut bits = [0u8; 16];
        self.conn
            .export_keying_material(&mut bits, b"EXPORTER-mwb-pair-v1", b"")
            .map_err(|_| anyhow::anyhow!("TLS 確認碼產生失敗"))?;
        Ok(bits
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| format!("{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3]))
            .collect::<Vec<_>>()
            .join("-"))
    }
    /// Keep the runtime alive until the peer gets the final ACK/close packet.
    /// This matters when the two peers run in separate CLI processes.
    pub fn request_retry(&self) {
        self.conn.close(RETRY_CODE.into(), b"interrupted");
    }
    pub fn close_reason(&self) -> Option<quinn::ConnectionError> {
        self.conn.close_reason()
    }
    pub async fn shutdown(&self) {
        self.conn.close(0u32.into(), b"end");
        let _ = timeout(Duration::from_secs(1), self.endpoint.wait_idle()).await;
    }
    pub async fn closed(&self) -> quinn::ConnectionError {
        self.conn.closed().await
    }
    pub fn peer(&self) -> SocketAddr {
        self.conn.remote_address()
    }

    /// The CLI explicitly verifies the code on new links. On reconnect, both
    /// ends selected the profile and the pinned TLS session already succeeded.
    pub async fn confirm(&self, host_edge: Edge, diagnostic: bool) -> Result<Channel> {
        self.negotiate(Packet::Confirm(host_edge, diagnostic)).await
    }

    /// Save only a newly verified link, after both computers opted in. The
    /// profile name and private key never go into the control stream.
    pub async fn remember(
        &self,
        edge: Edge,
        speed: f32,
        pair_only: bool,
        store: &Store,
        name: &str,
    ) -> Result<Channel> {
        let credentials = self
            .fresh
            .as_ref()
            .context("不允許從重連工作階段建立新設定檔")?;
        store.available(name)?;
        let mut ch = self.negotiate(Packet::Enroll(edge, pair_only)).await?;
        let record = Profile {
            version: 1,
            name: name.into(),
            host: self.host,
            endpoint: self.service,
            speed,
            edge: ch.edge,
            credentials: credentials.clone(),
        };
        let temp = store.stage(&record)?;
        ch.exchange(Packet::Prepared).await?;
        store.commit(name, temp)?;
        ch.exchange(Packet::Stored)
            .await
            .context("本機設定檔已建立，但未收到對端寫入確認。請檢查兩端的設定檔清單")?;
        Ok(ch)
    }
    async fn negotiate(&self, request: Packet) -> Result<Channel> {
        timeout(PAIR_WAIT, async {
            let (mut tx, mut rx) = if self.host {
                self.conn.accept_bi().await?
            } else {
                self.conn.open_bi().await?
            };
            // Both sides send their explicit choice before either side
            // opens desktop permissions or writes a record.
            write(&mut tx, request).await?;
            let other = read(&mut rx).await?;
            let (here, there) = match (request, other) {
                (Packet::Confirm(here, a), Packet::Confirm(there, b)) if a == b => (here, there),
                (Packet::Enroll(here, a), Packet::Enroll(there, b)) if a == b => (here, there),
                _ => bail!("兩端須同選單次共享、儲存並共享、只配對或測試模式，未啟動共享"),
            };
            Ok(Channel {
                tx,
                rx,
                edge: if self.host { here } else { there.opposite() },
                host: self.host,
            })
        })
        .await
        .context("等待另一端確認逾時")?
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"end");
    }
}

pub struct Channel {
    pub(crate) tx: SendStream,
    pub(crate) rx: RecvStream,
    pub edge: Edge,
    pub(crate) host: bool,
}
async fn write(tx: &mut SendStream, msg: Packet) -> Result<()> {
    timeout(Duration::from_secs(10), write_frame(tx, msg))
        .await
        .context("送出逾時")?
}
pub(crate) async fn write_frame(tx: &mut SendStream, msg: Packet) -> Result<()> {
    let bytes = serde_json::to_vec(&msg)?;
    ensure!(bytes.len() <= MAX_FRAME, "frame too large");
    let mut frame = Vec::with_capacity(bytes.len() + 2);
    frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    frame.extend_from_slice(&bytes);
    tx.write_all(&frame).await?;
    Ok(())
}
pub(crate) async fn read(rx: &mut RecvStream) -> Result<Packet> {
    let mut length = [0; 2];
    rx.read_exact(&mut length).await?;
    let n = u16::from_be_bytes(length) as usize;
    ensure!((1..=MAX_FRAME).contains(&n), "invalid frame size");
    let mut frame = [0u8; MAX_FRAME];
    rx.read_exact(&mut frame[..n]).await?;
    // Do not surface any raw event contents in diagnostics.
    serde_json::from_slice(&frame[..n]).map_err(|_| anyhow::anyhow!("invalid protocol frame"))
}
impl Channel {
    async fn exchange(&mut self, msg: Packet) -> Result<()> {
        write(&mut self.tx, msg).await?;
        ensure!(
            timeout(Duration::from_secs(10), read(&mut self.rx)).await?? == msg,
            "對端未完成儲存"
        );
        Ok(())
    }
    pub async fn run(
        mut self,
        gain: f32,
        events: mpsc::Receiver<Local>,
        commands: mpsc::Sender<Command>,
    ) -> Result<()> {
        crate::recovery::Session::new(gain, events, commands)
            .drive(&mut self)
            .await
    }
}
impl Channel {
    /// Ensure all outstanding messages reached the peer before process exit.
    pub async fn finish(mut self) -> Result<()> {
        timeout(Duration::from_secs(5), async {
            self.tx.finish()?;
            ensure!(self.rx.read_to_end(0).await?.is_empty(), "unexpected data");
            let _ = self.tx.stopped().await;
            Ok(())
        })
        .await
        .context("等待對端完成連線逾時")?
    }

    /// Exercises both encrypted directions with synthetic events only. Does not
    /// load the desktop backend, even if a peer sends a real-looking input.
    pub async fn probe(mut self) -> Result<()> {
        use crate::router::Input;
        timeout(Duration::from_secs(8), async {
            let sequence = [
                Packet::Ready,
                Packet::Enter(0.25),
                Packet::Input(Input::Motion(12., -4.)),
                Packet::Input(Input::Wheel(0, 120)),
                Packet::Cancel,
            ];
            for p in sequence {
                write(&mut self.tx, p).await?;
                ensure!(read(&mut self.rx).await? == p, "對端測試封包不符");
            }
            self.finish().await
        })
        .await
        .context("連線測試逾時")?
    }
}

pub async fn self_test() -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port());
    let (a, b) = tokio::try_join!(Link::host(listener, false), Link::join(addr))?;
    ensure!(a.code()? == b.code()?, "session codes differ");
    let (ac, bc) = tokio::try_join!(a.confirm(Edge::Left, true), b.confirm(Edge::Right, true))?;
    ensure!(
        ac.edge == Edge::Left && bc.edge == Edge::Right,
        "edge mismatch"
    );
    tokio::try_join!(ac.probe(), bc.probe())?;
    Ok(())
}
