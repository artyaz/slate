//! Default-deny tool policy. A skill cannot grant itself tools.

use slate_domain::check_tool_allowed;
use slate_ports::{RoleRunnerError, ToolAllowlist};

/// Every requested tool must be explicitly allowed by the runner policy.
/// Deny wins: the first unlisted tool fails closed with zero handlers run.
pub fn enforce_default_deny(
    policy_tools: &[String],
    requested: &ToolAllowlist,
) -> Result<(), RoleRunnerError> {
    for tool in &requested.tools {
        check_tool_allowed(policy_tools, tool).map_err(|_| RoleRunnerError::Denied {
            tool: Some(tool.clone()),
            reason: "tool is not on the runner allowlist (default-deny)".to_string(),
        })?;
    }
    Ok(())
}

/// Convenience wrapper over the domain default-deny check.
pub fn check_tool_policy(policy_tools: &[String], tool: &str) -> Result<(), RoleRunnerError> {
    check_tool_allowed(policy_tools, tool).map_err(|_| RoleRunnerError::Denied {
        tool: Some(tool.to_string()),
        reason: "tool is not on the runner allowlist (default-deny)".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate_ports::ToolAllowlist;

    #[test]
    fn default_deny_blocks_unlisted_tools() {
        let none = ToolAllowlist { tools: vec![] };
        assert!(enforce_default_deny(&[], &none).is_ok());
        let publish = ToolAllowlist {
            tools: vec!["publish".to_string()],
        };
        assert!(matches!(
            enforce_default_deny(&[], &publish),
            Err(slate_ports::RoleRunnerError::Denied { .. })
        ));
        let read = ToolAllowlist {
            tools: vec!["read".to_string()],
        };
        assert!(enforce_default_deny(&["read".to_string()], &read).is_ok());
        assert!(enforce_default_deny(&[], &read).is_err());
    }
}
