// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    fs,
    os::unix::{ffi::OsStringExt, fs::PermissionsExt},
    process::Command,
};
#[test]
fn embedded_argv_and_caller_bytes_reach_the_process_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("route");
    let mut elf = fs::read(env!("CARGO_BIN_EXE_doroshell-route")).unwrap();
    let body = serde_json::to_vec(&["/usr/bin/printf", "%s"]).unwrap();
    elf.extend(&body);
    elf.extend(format!("{:08x}", body.len()).bytes());
    fs::write(&path, elf).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let data = std::ffi::OsString::from_vec(b"literal ; $ \xff \\ independent".to_vec());
    let out = Command::new(&path).arg(data.clone()).output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, data.into_vec());
}
#[test]
fn a_damaged_trailer_never_starts_a_command() {
    let out = Command::new(env!("CARGO_BIN_EXE_doroshell-route"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
}
