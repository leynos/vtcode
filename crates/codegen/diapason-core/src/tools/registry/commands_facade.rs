//! Command configuration accessors for ToolRegistry.

use crate::config::CommandsConfig;

use super::ToolRegistry;

impl ToolRegistry {
    pub fn apply_commands_config(&self, commands_config: &CommandsConfig) {
        let mut shell_policy = self.shell_policy.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = shell_policy.commands_config().cloned().unwrap_or_default();
        // Remembering additional positive prefixes only affects future prompts.
        // Preserve the current approval on append-only updates with identical enforcement rules.
        let only_adds_approvals = commands_config.approval_prefixes.starts_with(&previous.approval_prefixes)
            && *commands_config
                == (CommandsConfig {
                    approval_prefixes: commands_config.approval_prefixes.clone(),
                    ..previous
                });
        self.inventory.update_commands_config(commands_config);
        self.pty_sessions.manager().apply_commands_config(commands_config);
        shell_policy.set_commands_config(commands_config);
        if !only_adds_approvals {
            self.policy_gateway.note_policy_change();
        }
    }

    pub fn commands_config(&self) -> CommandsConfig {
        match self.shell_policy.read() {
            Ok(shell_policy) => shell_policy.commands_config().cloned().unwrap_or_default(),
            Err(poisoned) => poisoned.into_inner().commands_config().cloned().unwrap_or_default(),
        }
    }
}
