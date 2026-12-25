use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::PluginContext;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    command: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    send_prelude: bool,
}

pub(super) fn execute(ctx: &mut PluginContext<'_>) -> Result<(), String> {
    if !ctx.id.contains("::") {
        return Err("run requires an artifact name (run::name)".into());
    }
    let settings = Settings::deserialize(ctx.settings).map_err(|e| e.to_string())?;
    let (command, args) = settings
        .command
        .split_first()
        .filter(|(s, _)| !s.is_empty())
        .ok_or("missing command")?;
    let input = super::formatted(ctx, settings.send_prelude, false)?;
    let dir = ctx.manifest.base_dir();
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let local = ctx.root.join(command);
    let executable = if is_executable(&local) {
        local.as_path()
    } else {
        Path::new(command)
    };
    // Inherit output streams so a verbose generator cannot block the stdin writer.
    let mut child = Command::new(executable)
        .args(args)
        .current_dir(dir)
        .env("SMITHY_ROOT_DIR", ctx.root)
        .env("SMITHY_PLUGIN_DIR", dir)
        .env("SMITHY_PROJECTION_NAME", ctx.projection_name)
        .env("SMITHY_ARTIFACT_NAME", ctx.artifact_name)
        .env("SMITHY_INCLUDES_PRELUDE", settings.send_prelude.to_string())
        .envs(settings.env)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{command}: {e}"))?;
    let write = child
        .stdin
        .take()
        .ok_or("missing stdin")?
        .write_all(input.as_bytes());
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{command}: {status}"));
    }
    if let Err(e) = write
        && e.kind() != ErrorKind::BrokenPipe
    {
        return Err(e.to_string());
    }
    Ok(())
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}
