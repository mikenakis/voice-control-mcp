//! [Claude] Makes the program icon of the tray application, `VoiceMcp.ico` in the output folder of the build, from
//! [Claude] `assets/VoiceMcp.svg`, so that the icon is drawn once, as an SVG, instead of by hand at each size.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=assets/VoiceMcp.svg");
    // [Claude] Make the icon only when building for Windows, because only the tray application uses it and it builds
    // [Claude] only there.
    // [Claude] The target is read from CARGO_CFG_TARGET_OS rather than from `cfg(windows)`, because the build script
    // [Claude] runs on the host, which differs from the target when the Windows code is checked from Linux.
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        make_program_icon();
    }
}

fn make_program_icon() {
    let out_dir = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR for build scripts");
    let ico_path = Path::new(&out_dir).join("VoiceMcp.ico");
    // [Claude] The sizes are those that Windows shows small and large icons at under the usual display scalings, so
    // [Claude] that the icon is seldom scaled and blurred.
    svg_to_ico::svg_to_ico(
        Path::new("assets/VoiceMcp.svg"),
        96.0,
        &ico_path,
        &[16, 20, 24, 32, 40, 48, 64, 256],
    )
    .unwrap_or_else(|error| panic!("the program icon can't be made from assets/VoiceMcp.svg: {error}"));
}
