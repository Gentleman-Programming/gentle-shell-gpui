use gentle_core::gentle_state::PermissionMode;

use super::{from_desktop_mode, to_desktop_mode};

#[test]
fn desktop_permission_modes_round_trip() {
    for mode in PermissionMode::ALL {
        assert_eq!(from_desktop_mode(to_desktop_mode(mode)), mode);
    }
}
