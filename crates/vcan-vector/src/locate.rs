//! Purpose: Find Vector's library on this computer.
//! Constraints: The search path and the current folder are not searched, because another program could have put a file there.
//! Reference: plans/20261227_213230_vector-virtual-channel-link.md

use std::{
    env, fs,
    path::{Path, PathBuf},
};

const LIBRARY: &str = "vxlapi64.dll";

/// The Windows system folder, then the newest CANape.
pub fn library() -> Option<PathBuf> {
    let system = env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32"));
    let programs = env::var_os("ProgramFiles").map(PathBuf::from);
    system
        .map(|folder| folder.join(LIBRARY))
        .filter(|path| path.is_file())
        .or_else(|| newest_canape(&programs?))
}

fn newest_canape(programs: &Path) -> Option<PathBuf> {
    fs::read_dir(programs)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version: u32 = name
                .to_str()?
                .strip_prefix("Vector CANape ")?
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()?;
            let path = entry.path().join("Exec64").join(LIBRARY);
            path.is_file().then_some((version, path))
        })
        .max()
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_canape_with_a_library_is_used() {
        let root = env::temp_dir().join(format!("vcan-vector-{}", std::process::id()));
        for (name, complete) in [
            ("Vector CANape 9", true),
            ("Vector CANape 25", true),
            ("Vector CANape 26", false),
            ("Vector CANdb++ 31", true),
        ] {
            let folder = root.join(name).join("Exec64");
            fs::create_dir_all(&folder).unwrap();
            if complete {
                fs::write(folder.join(LIBRARY), "").unwrap();
            }
        }
        let found = newest_canape(&root);
        fs::remove_dir_all(&root).unwrap();
        let expected = root.join("Vector CANape 25").join("Exec64").join(LIBRARY);
        assert_eq!(found, Some(expected));
        assert_eq!(newest_canape(&root), None);
    }
}
