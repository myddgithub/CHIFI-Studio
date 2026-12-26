//! SMB2/3 session used by the iPhone library.

use anyhow::{anyhow, Context, Result};
use smb2::{ClientConfig, FileReader, SmbClient, Tree};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct NasConfig {
    pub host: String,
    pub share: String,
    pub username: String,
    pub password: String,
    pub root: String,
}

impl NasConfig {
    pub fn source_key(&self) -> String {
        source_key(&self.host, &self.share, &self.username)
    }
}

pub fn source_key(host: &str, share: &str, username: &str) -> String {
    format!(
        "{}\n{}\n{}",
        host.trim(),
        share.trim(),
        username.trim()
    )
}

pub fn same_endpoint(left_host: &str, left_share: &str, right_host: &str, right_share: &str) -> bool {
    left_host.trim().eq_ignore_ascii_case(right_host.trim())
        && left_share.trim().eq_ignore_ascii_case(right_share.trim())
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DirItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

pub struct Nas {
    runtime: Arc<Runtime>,
    client: Arc<Mutex<SmbClient>>,
    share: Arc<Mutex<Tree>>,
    host: String,
    share_name: String,
    username: String,
    root: String,
}

impl Nas {
    pub fn connect(cfg: &NasConfig) -> Result<Self> {
        let runtime = Arc::new(Runtime::new().context("start SMB runtime")?);
        let addr = if cfg.host.contains(':') {
            cfg.host.clone()
        } else {
            format!("{}:445", cfg.host)
        };
        let user = if cfg.username.trim().is_empty() {
            "Guest".to_string()
        } else {
            cfg.username.clone()
        };
        let config = ClientConfig {
            addr,
            timeout: Duration::from_secs(45),
            username: user.clone(),
            password: cfg.password.clone(),
            auto_reconnect: true,
            ..Default::default()
        };
        let share_name = cfg.share.clone();
        let (client, share) = runtime.block_on(async {
            let mut client = SmbClient::connect(config)
                .await
                .map_err(|e| anyhow!("SMB connect: {e}"))?;
            let share = client
                .connect_share(&share_name)
                .await
                .map_err(|e| anyhow!("SMB share {share_name}: {e}"))?;
            Ok::<_, anyhow::Error>((client, share))
        })?;
        Ok(Self {
            runtime,
            client: Arc::new(Mutex::new(client)),
            share: Arc::new(Mutex::new(share)),
            host: cfg.host.trim().to_string(),
            share_name: cfg.share.trim().to_string(),
            username: user,
            root: normalize(&cfg.root),
        })
    }

    pub fn runtime(&self) -> Arc<Runtime> {
        Arc::clone(&self.runtime)
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn share_name(&self) -> &str {
        &self.share_name
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn source_key(&self) -> String {
        source_key(&self.host, &self.share_name, &self.username)
    }

    pub fn resolve(&self, path: &str) -> String {
        let path = normalize(path);
        if self.root.is_empty() {
            path
        } else if path.is_empty() {
            self.root.clone()
        } else {
            format!("{}/{}", self.root, path)
        }
    }

    pub fn list(&self, path: &str) -> Result<Vec<DirItem>> {
        self.list_at(&self.resolve(path), path)
    }

    /// List a path from the share root, ignoring the browse start folder.
    pub fn list_share(&self, path: &str) -> Result<Vec<DirItem>> {
        let path = normalize(path);
        self.list_at(&path, &path)
    }

    fn list_at(&self, remote: &str, path: &str) -> Result<Vec<DirItem>> {
        let remote = remote.to_string();
        let client = Arc::clone(&self.client);
        let share = Arc::clone(&self.share);
        let entries = self.runtime.block_on(async move {
            let mut client = client.lock().await;
            let mut share = share.lock().await;
            client
                .list_directory(&mut share, &remote)
                .await
                .map_err(|e| anyhow!("SMB list: {e}"))
        })?;
        let mut items = Vec::new();
        for entry in entries {
            if entry.name == "." || entry.name == ".." || entry.name.starts_with('.') {
                continue;
            }
            let child = if path.is_empty() {
                entry.name.clone()
            } else {
                format!("{}/{}", path.trim_matches('/'), entry.name)
            };
            items.push(DirItem {
                name: entry.name,
                path: child,
                is_dir: entry.is_directory,
                size: entry.size,
            });
        }
        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(items)
    }

    pub fn read_all(&self, path: &str) -> Result<Vec<u8>> {
        self.read_remote(&self.resolve(path))
    }

    pub fn read_share(&self, path: &str) -> Result<Vec<u8>> {
        self.read_remote(&normalize(path))
    }

    fn read_remote(&self, remote: &str) -> Result<Vec<u8>> {
        let remote = remote.to_string();
        let client = Arc::clone(&self.client);
        let share = Arc::clone(&self.share);
        self.runtime.block_on(async move {
            let mut client = client.lock().await;
            let mut share = share.lock().await;
            client
                .read_file(&mut share, &remote)
                .await
                .map_err(|e| anyhow!("SMB read {remote}: {e}"))
        })
    }

    pub fn open_reader(&self, path: &str) -> Result<FileReader> {
        self.open_remote(&self.resolve(path))
    }

    pub fn open_share_reader(&self, path: &str) -> Result<FileReader> {
        self.open_remote(&normalize(path))
    }

    fn open_remote(&self, remote: &str) -> Result<FileReader> {
        let remote = remote.to_string();
        let client = Arc::clone(&self.client);
        let share = Arc::clone(&self.share);
        self.runtime.block_on(async move {
            let mut client = client.lock().await;
            let share = share.lock().await;
            client
                .open_file_reader(&share, &remote)
                .await
                .map_err(|e| anyhow!("SMB open {remote}: {e}"))
        })
    }
}

fn normalize(path: &str) -> String {
    path.trim().trim_matches('/').replace('\\', "/")
}
