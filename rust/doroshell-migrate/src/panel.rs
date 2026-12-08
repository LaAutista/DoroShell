// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::files::{path, Result};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

fn build_name(name: &str) -> bool {
    name.starts_with("panel-")
        && name.len() <= 255
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Early panel rebuilds changed just the final execv target without updating its receipt.
/// Reconstruct the receipted bytes before accepting that one change.
pub fn previous_build(
    home: &Path,
    script: &[u8],
    digest: &str,
    saved: Option<&str>,
) -> Result<Option<String>> {
    let base = path(home, ".local/share/doroshell")?;
    let config = path(home, ".config/doroshell/panel.conf")?;
    let Some((prefix, args)) = std::str::from_utf8(script)
        .ok()
        .and_then(|s| s.rsplit_once("\nos.execv("))
    else {
        return Ok(None);
    };
    let Some((selected, _)) = args
        .strip_prefix(&format!("'{}/", base.display()))
        .and_then(|s| s.split_once("/runtime/bin/lxqt-panel',"))
    else {
        return Ok(None);
    };
    let arguments = |name: &str| {
        let bin = base.join(name).join("runtime/bin/lxqt-panel");
        format!(
            "'{0}',['{0}', '--config', '{1}'])\n",
            bin.display(),
            config.display()
        )
    };
    if !build_name(selected) || arguments(selected) != args {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    hash.update(prefix.as_bytes());
    hash.update(b"\nos.execv(");
    let matches = |name: &str| {
        build_name(name)
            && super::hex(&hash.clone().chain_update(arguments(name)).finalize()) == digest
    };
    // A subsequent update or undo must also work after the older build was pruned.
    if let Some(name) = saved {
        return Ok(matches(name).then(|| name.to_owned()));
    }
    let binary = path(
        home,
        &format!(".local/share/doroshell/{selected}/runtime/bin/lxqt-panel"),
    )?;
    if !doroshell_route::executable(&binary) {
        return Ok(None);
    }
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str() {
            if entry.file_type()?.is_dir() && matches(name) {
                return Ok(Some(name.to_owned()));
            }
        }
    }
    Ok(None)
}
