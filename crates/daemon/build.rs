//! [Claude] Makes the program icon, `VoiceMcp.ico` in the output folder of the build, from `assets/VoiceMcp.svg`, so
//! [Claude] that the icon is drawn once, as an SVG, instead of by hand at each size.
//! [Claude] The tray application reads the ICO to draw its icons in the notification area, and the ICO is linked into
//! [Claude] every program of the crate as an icon resource, which File Explorer and the taskbar show.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=assets/VoiceMcp.svg");
    // [Claude] Make the icon only when building for Windows, because only Windows programs carry icon resources and
    // [Claude] only the tray application, which builds only there, uses the ICO.
    // [Claude] The target is read from CARGO_CFG_TARGET_OS rather than from `cfg(windows)`, because the build script
    // [Claude] runs on the host, which differs from the target when the Windows code is checked from Linux.
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let out_dir = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR for build scripts");
        let ico_path = Path::new(&out_dir).join("VoiceMcp.ico");
        make_program_icon(&ico_path);
        embed_program_icon(Path::new(&out_dir), &ico_path);
    }
}

fn make_program_icon(ico_path: &Path) {
    // [Claude] The sizes are those that Windows shows small and large icons at under the usual display scalings, so
    // [Claude] that the icon is seldom scaled and blurred.
    svg_to_ico::svg_to_ico(
        Path::new("assets/VoiceMcp.svg"),
        96.0,
        ico_path,
        &[16, 20, 24, 32, 40, 48, 64, 256],
    )
    .unwrap_or_else(|error| panic!("the program icon can't be made from assets/VoiceMcp.svg: {error}"));
}

fn embed_program_icon(out_dir: &Path, ico_path: &Path) {
    // [Claude] Write the resource script into the output folder, because it names the ICO, which is there too.
    // [Claude] Its icon has the lowest ID of the icons of the program, so that Windows shows it as the program icon.
    let rc_path = out_dir.join("VoiceMcp.rc");
    let ico_literal = ico_path.display().to_string().replace('\\', "\\\\");
    fs::write(&rc_path, format!("1 ICON \"{ico_literal}\"\n"))
        .unwrap_or_else(|error| panic!("{} can't be written: {error}", rc_path.display()));
    let result = embed_resource::compile(&rc_path, embed_resource::NONE);
    // [Claude] Require the resource compiler on a Windows host, so that a program without its icon is never built
    // [Claude] unnoticed; when the Windows code is only checked from Linux, there may be no resource compiler, and the
    // [Claude] check needs none.
    if cfg!(windows) {
        result.manifest_required()
    } else {
        result.manifest_optional()
    }
    .unwrap_or_else(|error| panic!("the program icon can't be linked into the programs: {error}"));
}
