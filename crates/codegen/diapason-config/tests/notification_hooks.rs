#![allow(
    missing_docs,
    reason = "Intentional compatibility, platform, or test-only suppression."
)]
use diapason_config::HooksConfig;

#[test]
fn validates_notification_hook_groups() {
    let config: HooksConfig = toml::from_str(
        r#"
[lifecycle]

[[lifecycle.notification]]
matcher = "permission_prompt|idle_prompt"

[[lifecycle.notification.hooks]]
type = "command"
command = "echo notification"
"#,
    )
    .expect("hooks should parse");

    config.validate().expect("hooks should validate");
    assert_eq!(config.lifecycle.notification.len(), 1);
}
