//! Purpose: Decide which broker the window controls, and remember the user's choice.
//! Reference: plans/20261226_161353_native-tool-access.md

use std::{
    fs, io,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use vcan_core::config::{BrokerSettings, Settings, user_dir};

/// A broker address, and the configuration for starting a broker there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub address: SocketAddr,
    /// `None` is the default file of the broker.
    pub config: Option<PathBuf>,
}

impl Default for Target {
    fn default() -> Self {
        Self {
            address: BrokerSettings::default().listen,
            config: None,
        }
    }
}

impl Target {
    /// Reads the broker address from a configuration file.
    pub fn open(config: Option<PathBuf>) -> Result<Self, String> {
        let path = match &config {
            Some(path) if !path.is_file() => {
                return Err(format!("{} does not exist", path.display()));
            }
            Some(path) => path.clone(),
            None => user_dir().join("config.toml"),
        };
        let settings = Settings::load(&path).map_err(|error| error.to_string())?;
        Ok(Self {
            address: settings.broker.listen,
            config,
        })
    }

    /// The target at startup, and what is wrong with the chosen configuration.
    pub fn initial(address: Option<SocketAddr>, config: Option<PathBuf>) -> (Self, Option<String>) {
        // An address alone means another broker than the remembered one.
        let config = match (address, config) {
            (None, None) => recall(&memory()),
            (_, config) => config,
        };
        let (mut target, problem) = match Self::open(config.clone()) {
            Ok(target) => (target, None),
            Err(problem) => {
                let target = Self {
                    config,
                    ..Self::default()
                };
                (target, Some(problem))
            }
        };
        if let Some(address) = address {
            target.address = address;
        }
        (target, problem)
    }

    /// Makes this the target of the next start.
    pub fn remember(&self) -> io::Result<()> {
        store(&memory(), self.config.as_deref())
    }
}

fn memory() -> PathBuf {
    user_dir().join("gui.json")
}

fn recall(file: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(file).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value["config"].as_str().map(PathBuf::from)
}

fn store(file: &Path, config: Option<&Path>) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let config = config.map(|path| path.to_string_lossy());
    fs::write(file, serde_json::json!({ "config": config }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("vcan-gui-{}-{name}", std::process::id()))
    }

    #[test]
    fn the_address_comes_from_the_configuration_unless_it_is_given() {
        let path = file("config.toml");
        fs::write(&path, "[broker]\nlisten = \"127.0.0.1:29600\"\n").unwrap();
        let config = Some(path.clone());
        let opened = Target::open(config.clone());
        let given = Target::initial(Some("127.0.0.1:5".parse().unwrap()), config);
        fs::remove_file(&path).unwrap();
        assert_eq!(opened.unwrap().address.port(), 29600);
        assert_eq!((given.0.address.port(), given.1), (5, None));
    }

    #[test]
    fn a_missing_configuration_is_reported_and_not_replaced() {
        let path = file("missing.toml");
        let (target, problem) = Target::initial(None, Some(path.clone()));
        assert_eq!(target.config, Some(path));
        assert!(problem.unwrap().contains("does not exist"));
    }

    #[test]
    fn the_choice_is_remembered() {
        let path = file("gui.json");
        assert_eq!(recall(&path), None);
        for config in [Some(PathBuf::from("C:\\bench\\can.toml")), None] {
            store(&path, config.as_deref()).unwrap();
            assert_eq!(recall(&path), config);
        }
        fs::remove_file(&path).unwrap();
    }
}
