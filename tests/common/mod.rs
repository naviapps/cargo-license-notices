use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

#[track_caller]
pub fn write_fixture(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn successful(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

pub fn cargo_command(project: &Path, cargo_home: &Path, git_config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(project)
        .env("CARGO_HOME", cargo_home)
        .env("CARGO_NET_OFFLINE", "false")
        .env("GIT_CONFIG_GLOBAL", git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET");
    command
}

pub fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", root.join(".fixture-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(successful(output))
        .unwrap()
        .trim()
        .to_owned()
}

// Integration test crates compile this shared module separately.
#[allow(dead_code)]
pub fn file_url(path: &Path) -> String {
    // Fixtures interpolate the URL into single-quoted TOML values.
    url::Url::from_file_path(path)
        .unwrap()
        .as_str()
        .replace('\'', "%27")
}
