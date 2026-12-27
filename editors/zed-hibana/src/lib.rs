use zed_extension_api::{self as zed, LanguageServerId, Result};

struct HibanaExtension;

impl HibanaExtension {
    fn resolve_hibana_binary(worktree: &zed::Worktree) -> Result<String> {
        if let Some(path) = worktree.which("hibana") {
            return Ok(path);
        }
        for (key, val) in worktree.shell_env() {
            if key == "HOME" && !val.is_empty() {
                return Ok(format!("{val}/.local/bin/hibana"));
            }
        }
        Err("hibana binary not found in PATH or ~/.local/bin/hibana".into())
    }
}

impl zed::Extension for HibanaExtension {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let command = Self::resolve_hibana_binary(worktree)?;
        Ok(zed::Command {
            command,
            args: vec!["lsp".to_string()],
            env: worktree.shell_env(),
        })
    }
}

zed::register_extension!(HibanaExtension);
