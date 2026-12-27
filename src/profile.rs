//! A trust record is local to one pairing. Names never go on the wire.
//! Do not derive Debug: the record contains the local TLS private key.
use crate::router::Edge;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use zeroize::{Zeroize, Zeroizing};

const EXT: &str = "cdmk-profile";
const MAX_BYTES: u64 = 65536;

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    pub(crate) cert: Vec<u8>,
    pub(crate) key: Vec<u8>,
    pub(crate) peer: Vec<u8>,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub(crate) version: u8,
    pub(crate) name: String,
    pub(crate) host: bool,
    /// Address to listen on (host) or connect to (join).
    pub(crate) endpoint: SocketAddrV4,
    pub(crate) edge: Edge,
    pub(crate) speed: f32,
    pub(crate) credentials: Credentials,
}
impl Profile {
    pub fn is_host(&self) -> bool {
        self.host
    }
    pub fn endpoint(&self) -> SocketAddrV4 {
        self.endpoint
    }
    pub fn speed(&self) -> f32 {
        self.speed
    }
    pub fn edge(&self) -> Edge {
        self.edge
    }
    pub fn summary(&self) -> String {
        let role = if self.host { "等待連入" } else { "連到" };
        let side = if self.edge == Edge::Left {
            "左側"
        } else {
            "右側"
        };
        format!(
            "{}  ·  {role} {}  ·  對端在{side}",
            self.name, self.endpoint
        )
    }
    fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            self.version == 1 && self.name == name,
            "設定檔版本或名稱不符"
        );
        ensure!(
            self.endpoint.port() > 0
                && lan(*self.endpoint.ip())
                && (0.1..=5.).contains(&self.speed),
            "設定檔位址、連接埠或速度無效"
        );
        ensure!(
            (128..=4096).contains(&self.credentials.cert.len())
                && (128..=4096).contains(&self.credentials.peer.len())
                && (32..=4096).contains(&self.credentials.key.len())
                && self.credentials.cert != self.credentials.peer,
            "設定檔憑證資料無效"
        );
        Ok(())
    }
}

pub(crate) fn lan(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}
fn valid_name(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name.trim() == name
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        && name.chars().any(char::is_alphanumeric)
}

pub struct Store(PathBuf);
impl Store {
    pub fn user() -> Result<Self> {
        #[cfg(windows)]
        let root = env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(target_os = "linux")]
        let root = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")));
        let base = root
            .filter(|p| p.is_absolute())
            .context("找不到使用者設定目錄")?;
        Ok(Self::at(base.join(env!("CARGO_PKG_NAME")).join("profiles")))
    }
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }
    fn path(&self, name: &str) -> Result<PathBuf> {
        ensure!(
            valid_name(name),
            "名稱可用中英文、數字、空格、底線和連字號，長度上限為 80 位元組"
        );
        Ok(self.0.join(format!("{}.{EXT}", hex::encode(name))))
    }
    fn check_dir(&self, create: bool) -> Result<bool> {
        if !self.0.try_exists()? {
            if !create {
                return Ok(false);
            }
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.recursive(true).create(&self.0)?;
        }
        let meta = fs::symlink_metadata(&self.0)?;
        ensure!(meta.is_dir(), "設定檔目錄必須為實體目錄");
        #[cfg(unix)]
        private(&meta)?;
        Ok(true)
    }
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        if !self.check_dir(false)? {
            return Ok(names);
        }
        for entry in fs::read_dir(&self.0)? {
            let path = entry?.path();
            if path.extension().and_then(|v| v.to_str()) != Some(EXT) {
                continue;
            }
            if let Some(name) = path
                .file_stem()
                .and_then(|v| v.to_str())
                .and_then(|s| hex::decode(s).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                && valid_name(&name)
                && self.path(&name)? == path
            {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
    /// A second instance may have forgotten this device while the listener
    /// waited. Check again before authorizing a new desktop session.
    pub fn verify_current(&self, profile: &Profile) -> Result<()> {
        let current = self
            .load(&profile.name)
            .context("等待期間設定檔已被移除或無法讀取")?;
        ensure!(
            current.credentials.cert == profile.credentials.cert
                && current.credentials.peer == profile.credentials.peer
                && current.endpoint == profile.endpoint
                && current.host == profile.host,
            "等待期間設定檔已變更，請重新選取"
        );
        Ok(())
    }
    pub fn available(&self, name: &str) -> Result<()> {
        let path = self.path(name)?;
        ensure!(
            !self.check_dir(false)? || !path.try_exists()?,
            "已有同名設定檔，請另取名稱或先忘記舊設定"
        );
        Ok(())
    }
    pub fn load(&self, name: &str) -> Result<Profile> {
        let path = self.path(name)?;
        ensure!(self.check_dir(false)?, "沒有已儲存的設定檔");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            );
        }
        let file = options.open(&path).context("無法開啟指定的設定檔")?;
        let meta = file.metadata()?;
        ensure!(meta.is_file() && meta.len() <= MAX_BYTES, "無效的設定檔");
        #[cfg(unix)]
        private(&meta)?;
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_BYTES, "設定檔過大");
        #[cfg(windows)]
        let bytes = dpapi(&bytes, false)?;
        let record: Profile = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("無法解析設定檔，已停止連線"))?;
        record.validate(name)?;
        Ok(record)
    }
    pub(crate) fn stage(&self, p: &Profile) -> Result<NamedTempFile> {
        p.validate(&p.name)?;
        self.check_dir(true)?;
        let data = Zeroizing::new(serde_json::to_vec(p)?);
        #[cfg(windows)]
        let data = dpapi(&data, true)?;
        let mut file = NamedTempFile::new_in(&self.0)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        Ok(file)
    }
    pub(crate) fn commit(&self, name: &str, temp: NamedTempFile) -> Result<()> {
        temp.persist_noclobber(self.path(name)?)
            .context("無法新增設定檔，不會覆蓋現有資料")?;
        sync_dir(&self.0)
    }
    pub fn set_address(&self, name: &str, ip: Ipv4Addr) -> Result<()> {
        ensure!(lan(ip), "限區域網路 IPv4");
        let mut p = self.load(name)?;
        p.endpoint.set_ip(ip);
        let tmp = self.stage(&p)?;
        tmp.persist(self.path(name)?)?;
        sync_dir(&self.0)
    }
    pub fn forget(&self, name: &str) -> Result<()> {
        ensure!(self.check_dir(false)?, "沒有已儲存的設定檔");
        fs::remove_file(self.path(name)?).context("無法移除指定的設定檔")?;
        sync_dir(&self.0)
    }
}
fn sync_dir(_dir: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(_dir)?.sync_all()?;
    Ok(())
}
#[cfg(unix)]
fn private(meta: &fs::Metadata) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "設定檔及目錄需由目前帳號擁有且僅供本人存取（檔案 600、目錄 700）"
    );
    Ok(())
}

#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI reads input only during this call. No machine-scope flag.
    // Its allocated output buffer is copied, wiped, then released via LocalFree.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error())
                .context("Windows 無法保護或解開此帳號的設定檔");
        }
        ensure!(!out.pbData.is_null(), "Windows 未傳回設定檔資料");
        let buf = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = Zeroizing::new(buf.to_vec());
        buf.zeroize();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}
