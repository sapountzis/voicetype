//! Manual: ./cargo.sh test --test x11 -- --ignored

use voicetype::output::x11;

#[test]
#[ignore = "needs the live X11 desktop"]
fn reads_the_active_window_and_activates_it_again() {
    let target = x11::active_window().unwrap();
    assert_ne!(target.window, 0);
    assert!(!target.class.is_empty());
    x11::activate(target.window).unwrap();
}
