use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use cross_device_mouse_and_keyboard::{
    desktop,
    diagnostics::{self, event},
    link::{self, Link},
    profile::{Profile, Store},
    recovery::Session,
    router::{Command, Edge},
};
use serde::Deserialize;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    time::Duration,
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

#[derive(Parser)]
#[command(version, about = "Windows ↔ KDE Wayland 區網鍵鼠共享")]
struct Args {
    #[command(subcommand)]
    command: Mode,
    /// 可選的本機 TOML 設定檔
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// TCP 與 UDP 共用的連接埠，預設 47832
    #[arg(long, global = true)]
    port: Option<u16>,
    /// 只在兩端傳送模擬資料，不啟用鍵鼠
    #[arg(long, global = true)]
    probe: bool,
    /// 配對確認後將本機的連線設定儲存為指定名稱
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "probe")]
    remember: Option<String>,
    /// 只建立設定檔，這次不取得鍵鼠權限
    #[arg(long, global = true, requires = "remember", conflicts_with = "probe")]
    pair_only: bool,
}
#[derive(Subcommand)]
enum Mode {
    /// 檢查桌面介面及區網位址，不啟動鍵鼠擷取
    Doctor,
    /// 顯示最近 40 筆連線與桌面狀態紀錄（UTC）
    Logs,
    /// 本機回送測試，不需要另一台電腦
    SelfTest,
    /// 尋找有指定 --announce 的主機
    Discover,
    /// 等待一台電腦連入，左右方向以本機為準
    Host {
        /// 本機的區網 IPv4，多張網卡時請指定
        #[arg(long)]
        bind: Option<Ipv4Addr>,
        /// 另一台螢幕在本機的哪一側，預設右邊
        #[arg(long)]
        peer_side: Option<Edge>,
        /// 等待配對時透過 mDNS 宣告服務
        #[arg(long)]
        announce: bool,
    },
    /// 連到另一台電腦
    Join { ip: Ipv4Addr },
    /// 使用指定設定檔重連並共享，加 --probe 可只測試
    Resume { name: String },
    /// 列出已記住的連線
    Profiles,
    /// 移除本機設定檔和信任
    Forget { name: String },
    /// 更新設定檔內等待端的 IP，保留原本的身分驗證
    Address { name: String, ip: Ipv4Addr },
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    speed: Option<f32>,
    port: Option<u16>,
    peer_side: Option<Edge>,
}

fn addresses() -> Result<Vec<Ipv4Addr>> {
    let mut ips = vec![];
    for iface in if_addrs::get_if_addrs()? {
        if let IpAddr::V4(ip) = iface.ip()
            && ip.is_private()
            && !ips.contains(&ip)
        {
            ips.push(ip);
        }
    }
    Ok(ips)
}
fn approve(
    link: &Link,
    probe: bool,
    requested: Option<String>,
    pair_only: bool,
) -> Result<Option<String>> {
    println!("對端 {}\n本次配對碼  {}", link.peer(), link.code()?);
    if probe {
        println!("模擬封包測試，不會取得鍵鼠權限或儲存配對。");
    } else if pair_only {
        println!("只建立設定檔，本次不啟動鍵鼠。");
    } else {
        println!("雙向鍵鼠控制。授權後，另一台電腦可操作本機。");
    }
    if let Some(name) = &requested {
        println!("將記住「{name}」。下次兩台選擇對應的設定檔後即可共享，無須再核對配對碼。");
    }
    let allow_save = !probe && requested.is_none();
    let prompt = if allow_save {
        "完整配對碼相同且信任對方時，兩端同輸入 save 記住並共享，或同輸入 yes 僅限本次。其他輸入取消"
    } else {
        "完整配對碼相同且信任對方才輸入 yes，其他輸入取消"
    };
    match ask(prompt)?.as_str() {
        "yes" => Ok(requested),
        "save" if allow_save => Ok(Some(new_name()?)),
        _ => anyhow::bail!("配對已取消"),
    }
}

fn new_name() -> Result<String> {
    let store = Store::user()?;
    loop {
        let name = ask("本機設定檔名稱（兩台可不同，例如 書桌，直接 Enter 取消）")?;
        ensure!(!name.is_empty(), "配對已取消");
        match store.available(&name) {
            Ok(()) => return Ok(name),
            Err(e) => eprintln!("{e}"),
        }
    }
}

fn show_profiles(store: &Store) -> Result<Vec<String>> {
    let names = store.names()?;
    if names.is_empty() {
        println!("還沒有設定檔。首次共享時，兩端核對配對碼後輸入 save 即可記住。");
    }
    for (i, name) in names.iter().enumerate() {
        let summary = match store.load(name) {
            Ok(p) => p.summary(),
            Err(_) => format!("{name}  ·  無法讀取，可選擇忘記後重新配對"),
        };
        println!("  {}  {summary}", i + 1);
    }
    Ok(names)
}

fn choose_profile(store: &Store) -> Result<String> {
    let names = show_profiles(store)?;
    ensure!(!names.is_empty(), "請先建立設定檔");
    let n: usize = ask("輸入設定檔編號")?.parse()?;
    names
        .into_iter()
        .nth(n.checked_sub(1).context("無效的編號")?)
        .context("無效的編號")
}

fn ask(prompt: &str) -> Result<String> {
    use std::io::Write;
    print!("{prompt} > ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    ensure!(std::io::stdin().read_line(&mut line)? > 0, "輸入已結束");
    Ok(line.trim().to_string())
}

fn guided() -> Result<Args> {
    println!(
        "Cross-Device Mouse and Keyboard {}  ·  Windows ↔ KDE Wayland\n兩端都要選擇相同模式。初次使用建議先測試連線。",
        env!("CARGO_PKG_VERSION")
    );
    let store = Store::user()?;
    let profiles = store.names().unwrap_or_else(|e| {
        eprintln!("無法列出設定檔。{e}");
        Vec::new()
    });
    let resume = if profiles.len() == 1 {
        format!("重連「{}」並共享", profiles[0])
    } else {
        "以設定檔重連並共享".into()
    };
    println!(
        "1  測試連線（預設）\n2  共享鍵鼠，可記住本次連線\n3  {resume}\n4  管理設定檔\n5  只配對並儲存設定檔\n6  查看連線診斷紀錄"
    );
    let choice = ask("選擇功能")?;
    let basic = |command, probe| Args {
        command,
        probe,
        config: None,
        port: None,
        remember: None,
        pair_only: false,
    };
    match choice.as_str() {
        "6" => return Ok(basic(Mode::Logs, false)),
        "3" => {
            let name = if profiles.len() == 1 {
                profiles[0].clone()
            } else {
                choose_profile(&store)?
            };
            return Ok(basic(Mode::Resume { name }, false));
        }
        "4" => {
            let name = choose_profile(&store)?;
            return match ask("1 測試重連  2 更新等待端 IP  3 忘記此設定檔  其他取消")?.as_str()
            {
                "1" => Ok(basic(Mode::Resume { name }, true)),
                "2" => Ok(basic(
                    Mode::Address {
                        name,
                        ip: ask("等待端的新 IPv4")?.parse()?,
                    },
                    false,
                )),
                "3" => Ok(basic(Mode::Forget { name }, false)),
                _ => anyhow::bail!("已取消"),
            };
        }
        "" | "1" | "2" | "5" => {}
        _ => anyhow::bail!("已取消"),
    }
    let probe = matches!(choice.as_str(), "" | "1");
    let pair_only = choice == "5";
    let remember = if pair_only { Some(new_name()?) } else { None };
    let command = match ask("1 等待另一台連入  2 連到另一台")?.as_str() {
        "1" => {
            let ips = addresses()?;
            let bind = if ips.len() == 1 {
                Some(ips[0])
            } else {
                println!("本機區網位址 {ips:?}");
                Some(ask("輸入本機區網 IPv4")?.parse()?)
            };
            let peer_side = if probe {
                None
            } else {
                match ask("另一台螢幕在本機的哪側？  1 左側  2 右側")?.as_str() {
                    "1" => Some(Edge::Left),
                    "2" => Some(Edge::Right),
                    _ => anyhow::bail!("已取消"),
                }
            };
            Mode::Host {
                bind,
                peer_side,
                announce: false,
            }
        }
        "2" => Mode::Join {
            ip: ask("輸入等待連線那台的 IPv4")?.parse()?,
        },
        _ => anyhow::bail!("已取消"),
    };
    Ok(Args {
        command,
        config: None,
        port: None,
        probe,
        remember,
        pair_only,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args_os().len() > 1 {
        return start(Args::parse()).await;
    }
    let result = match guided() {
        Ok(args) => start(args).await,
        Err(e) => Err(e),
    };
    if let Err(e) = &result {
        eprintln!("操作已結束，原因為 {e:#}");
    }
    let _ = ask("按 Enter 關閉");
    result
}

async fn start(args: Args) -> Result<()> {
    use std::io::IsTerminal;
    let new_link = matches!(args.command, Mode::Host { .. } | Mode::Join { .. });
    ensure!(
        new_link || (args.remember.is_none() && !args.pair_only),
        "儲存選項只能搭配 host 或 join"
    );
    ensure!(
        !args.pair_only || args.remember.is_some(),
        "只配對時請指定 --remember 名稱"
    );
    ensure!(
        !args.probe || args.remember.is_none(),
        "測試模式不會建立設定檔"
    );
    if let Some(name) = &args.remember {
        Store::user()?.available(name)?;
    }
    if (new_link || matches!(args.command, Mode::Resume { .. })) && !args.probe {
        ensure!(std::io::stdin().is_terminal(), "配對或共享需要互動式終端");
    }
    let settings: Settings = match &args.config {
        Some(path) => toml::from_str(&std::fs::read_to_string(path)?)?,
        None => Settings::default(),
    };
    let port = args.port.or(settings.port).unwrap_or(47832);
    let gain = settings.speed.unwrap_or(1.);
    ensure!(
        port != 0 && (0.1..=5.).contains(&gain),
        "port 要介於 1 和 65535，speed 要介於 0.1 和 5.0"
    );
    let mut edge = settings.peer_side.unwrap_or(Edge::Right);
    if !args.probe && !args.pair_only && (new_link || matches!(args.command, Mode::Resume { .. })) {
        diagnostics::init();
    }
    let link = match args.command {
        Mode::Logs => return diagnostics::show(),
        Mode::Profiles => {
            show_profiles(&Store::user()?)?;
            return Ok(());
        }
        Mode::Forget { name } => {
            let store = Store::user()?;
            ensure!(store.names()?.contains(&name), "沒有此設定檔");
            ensure!(
                ask(&format!("輸入 forget 移除本機「{name}」及其信任，其他取消"))? == "forget",
                "已取消"
            );
            store.forget(&name)?;
            println!("已忘記「{name}」。若另一台也要清除紀錄，請在該台一併忘記。");
            return Ok(());
        }
        Mode::Address { name, ip } => {
            let store = Store::user()?;
            store.set_address(&name, ip)?;
            println!("已更新等待端位址，配對憑證保持不變。");
            return Ok(());
        }
        Mode::Resume { name } => {
            ensure!(
                args.port.is_none() && args.config.is_none(),
                "重連會使用已儲存的設定，請省略 --port 與 --config"
            );
            let store = Store::user()?;
            let profile = store.load(&name)?;
            println!("{}", profile.summary());
            let link = Link::resume(&profile)
                .await
                .inspect_err(|_| event("profile.initial_connection_failed"))?;
            store.verify_current(&profile)?;
            let channel = link.confirm(profile.edge(), args.probe).await?;
            store.verify_current(&profile)?;
            println!("雙方設定檔身分驗證成功。");
            return run_channel(
                link,
                channel,
                profile.speed(),
                args.probe,
                Some((&store, &profile)),
            )
            .await;
        }
        Mode::Doctor => {
            for ip in addresses()? {
                println!("區網 IPv4  {ip}");
            }
            return desktop::doctor().await;
        }
        Mode::SelfTest => {
            link::self_test().await?;
            println!("本機雙向 QUIC 測試通過，未啟動鍵鼠。");
            return Ok(());
        }
        Mode::Discover => return link::discover().await,
        Mode::Host {
            bind,
            peer_side,
            announce,
        } => {
            edge = peer_side.unwrap_or(edge);
            let ip = if let Some(ip) = bind {
                ip
            } else {
                let ips = addresses()?;
                ensure!(
                    ips.len() == 1,
                    "請用 --bind 指定本機區網 IPv4。候選位址 {ips:?}"
                );
                ips[0]
            };
            Link::host(
                TcpListener::bind((ip, port))
                    .await
                    .context("無法監聽指定 IP")?,
                announce,
            )
            .await?
        }
        Mode::Join { ip } => Link::join(SocketAddrV4::new(ip, port)).await?,
    };
    let save = approve(&link, args.probe, args.remember, args.pair_only)?;
    println!("等待對端確認…");
    if let Some(name) = save {
        let store = Store::user()?;
        let channel = link
            .remember(edge, gain, args.pair_only, &store, &name)
            .await?;
        println!("已記住「{name}」。下次兩端選 3 即可重連。");
        if args.pair_only {
            let result = channel.finish().await;
            link.shutdown().await;
            return result;
        }
        let profile = store.load(&name)?;
        return run_channel(link, channel, gain, false, Some((&store, &profile))).await;
    }
    let channel = link.confirm(edge, args.probe).await?;
    run_channel(link, channel, gain, args.probe, None).await
}

async fn run_channel(
    link: Link,
    channel: link::Channel,
    gain: f32,
    probe: bool,
    trusted: Option<(&Store, &Profile)>,
) -> Result<()> {
    if probe {
        let result = channel.probe().await;
        link.shutdown().await;
        result?;
        println!("雙向配對及模擬事件測試通過，未啟動鍵鼠。");
        return Ok(());
    }
    event(if trusted.is_some() {
        "session.trusted"
    } else {
        "session.once"
    });
    let (events, rx) = mpsc::channel(512);
    let (commands, cmds) = mpsc::channel(512);
    let backend = desktop::run(channel.edge, events, cmds);
    tokio::pin!(backend);
    let mut current = Some(link);
    let mut session = Session::new(gain, rx, commands.clone());
    let mut finished = false;
    let result = tokio::select! {
        biased;
        r=&mut backend=>{
            finished=true;
            event(if r.is_ok() {"desktop.stopped"}else{"desktop.error"});
            r.context("桌面輸入介面已結束")
        }
        r=session.supervise(&mut current,channel,trusted)=>r,
        r=tokio::signal::ctrl_c()=>{event("session.ctrl_c");r.map_err(Into::into)}
    };
    if !finished {
        let _ = commands.try_send(Command::Stop);
        if let Ok(Err(e)) = timeout(Duration::from_millis(900), &mut backend).await {
            eprintln!("停止輸入時發生錯誤 {e}");
        }
    }
    if let Some(link) = current {
        link.shutdown().await;
    }
    event(if result.is_ok() {
        "session.ended"
    } else {
        "session.failed"
    });
    result
}
