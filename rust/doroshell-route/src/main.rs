// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    env,
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
    path::Path,
    process::Command,
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut f = File::open("/proc/self/exe")?;
    f.seek(SeekFrom::End(-8))?;
    let mut tail = [0; 8];
    f.read_exact(&mut tail)?;
    if !tail.iter().all(u8::is_ascii_hexdigit) {
        return Err("Invalid launcher trailer".into());
    }
    let length = u32::from_str_radix(std::str::from_utf8(&tail)?, 16)?;
    if !(1..=65536).contains(&length) {
        return Err("Invalid launcher arguments".into());
    }
    f.seek(SeekFrom::End(-8 - i64::from(length)))?;
    let mut payload = vec![0; length as usize];
    f.read_exact(&mut payload)?;
    let args: Vec<String> = serde_json::from_slice(&payload)?;
    if !args.first().is_some_and(|s| Path::new(s).is_absolute())
        || args.iter().any(|s| s.contains('\0'))
    {
        return Err("Invalid launcher command".into());
    }
    let args = doroshell_route::selection(args, Path::new("/usr/bin"));
    Err(Command::new(&args[0])
        .args(&args[1..])
        .args(env::args_os().skip(1))
        .exec()
        .into())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("DoroShell launcher: {e}");
        std::process::exit(126);
    }
}
