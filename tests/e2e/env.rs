//! A throwaway home directory holding btrn's config and newsrc.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_HOME: AtomicUsize = AtomicUsize::new(0);

pub struct TestHome {
    path: PathBuf,
}

impl TestHome {
    /// A new home whose config points at the fake server on `port` without
    /// TLS, logs in with `credentials` if given, and starts from `newsrc`.
    pub fn new(port: u16, credentials: Option<(&str, &str)>, newsrc: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "btrn-e2e-{}-{}",
            std::process::id(),
            NEXT_HOME.fetch_add(1, Ordering::Relaxed)
        ));
        let config_dir = path.join(".config/btrn");
        fs::create_dir_all(&config_dir).expect("create test config directory");
        let mut config = format!(
            "server = \"127.0.0.1\"\nport = {port}\nuse_tls = false\nconnect_timeout = 5\nread_timeout = 5\n"
        );
        if let Some((username, password)) = credentials {
            config.push_str(&format!(
                "username = \"{username}\"\npassword = \"{password}\"\n"
            ));
        }
        fs::write(config_dir.join("config.toml"), config).expect("write test config");
        fs::write(config_dir.join("newsrc"), newsrc).expect("write test newsrc");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The newsrc as btrn last saved it.
    pub fn read_newsrc(&self) -> String {
        fs::read_to_string(self.path.join(".config/btrn/newsrc")).expect("read test newsrc")
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
