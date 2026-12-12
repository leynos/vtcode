//! Terminal recovery for the remaining interactive commands only.
use diapason_ui::tui::panic_hook;

pub(crate) struct TerminalGuard;

impl TerminalGuard {
    pub(crate) fn install(debug: bool) -> Self {
        panic_hook::set_app_metadata(
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_AUTHORS"),
            Some(env!("CARGO_PKG_REPOSITORY")),
        );
        panic_hook::set_debug_mode(debug);
        panic_hook::set_colour_eyre_enabled(crate::main_helpers::debug_runtime_flag_enabled(
            debug,
            "DIAPASON_COLOR_EYRE",
        ));
        panic_hook::init_panic_hook();
        diapason_ui::tui::log::set_tui_log_capture_enabled(false);
        Self
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _restored = panic_hook::restore_tui();
    }
}
