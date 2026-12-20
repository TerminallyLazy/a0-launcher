//! Keep the existing profile in place. The application ID used for desktop
//! integration is different from the profile name in earlier releases.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

pub fn user_data_dir() -> io::Result<PathBuf> {
    if let Some(value) = env::var_os("A0_LAUNCHER_DATA_DIR") {
        let path = PathBuf::from(value);
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "A0_LAUNCHER_DATA_DIR must be an absolute path",
            ));
        }
        return Ok(path);
    }
    let base = dirs::config_dir()
        .ok_or_else(|| io::Error::other("Could not locate the user configuration directory"))?;
    profile_in(&base)
}

fn profile_in(base: &Path) -> io::Result<PathBuf> {
    let standard = base.join("a0-launcher");
    let product = base.join("Agent Zero Launcher");
    // Prefer a real profile over a directory created by an empty first run.
    // Access errors must not redirect a user to a fresh profile.
    for candidate in [&standard, &product] {
        if candidate.join("docker_manager/state.json").try_exists()? {
            return Ok(candidate.clone());
        }
    }
    if !standard.try_exists()? && product.try_exists()? {
        return Ok(product);
    }
    Ok(standard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn existing_profile_wins_over_empty_directory_without_copying_data() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path();
        let standard = root.join("a0-launcher");
        let product = root.join("Agent Zero Launcher");
        assert_eq!(profile_in(root)?, standard);
        fs::create_dir_all(standard.join("docker_manager"))?;
        fs::create_dir_all(product.join("docker_manager"))?;
        fs::write(product.join("docker_manager/state.json"), "{}")?;
        assert_eq!(profile_in(root)?, product);
        assert!(!standard.join("docker_manager/state.json").exists());
        fs::write(standard.join("docker_manager/state.json"), "{}")?;
        assert_eq!(profile_in(root)?, standard);
        Ok(())
    }
}
