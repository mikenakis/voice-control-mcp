//! [Claude] Makes the program icon, `VoiceMcp.ico` in the output folder of the build, from `assets/VoiceMcp.svg`, so
//! [Claude] that the icon is drawn once, as an SVG, instead of by hand at each size.
//! [Claude] The program reads the ICO to draw its icons in the notification area, and the ICO is linked into the program
//! [Claude] as an icon resource, which File Explorer and the taskbar show, together with the application manifest
//! [Claude] `assets/voice-control-mcp.manifest`.

use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=assets/VoiceMcp.svg");
    println!("cargo::rerun-if-changed=assets/voice-control-mcp.manifest");
    // [Claude] Make the icon only when building for Windows, because only Windows programs carry icon resources and
    // [Claude] only the notification area icon of Windows uses the ICO.
    // [Claude] The target is read from CARGO_CFG_TARGET_OS rather than from `cfg(windows)`, because the build script
    // [Claude] runs on the host, which differs from the target when the Windows code is checked from Linux.
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let out_dir = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR for build scripts");
        let ico_path = Path::new(&out_dir).join("VoiceMcp.ico");
        make_program_icon(&ico_path);
        embed_resources(Path::new(&out_dir), &ico_path);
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

fn embed_resources(out_dir: &Path, ico_path: &Path) {
    // [Claude] Write the resource script into the output folder, because it names the ICO, which is there too.
    // [Claude] Its icon has the lowest ID of the icons of the program, so that Windows shows it as the program icon.
    // [Claude] The manifest is resource 1 of type 24 (RT_MANIFEST), where Windows looks for the manifest of a program.
    let rc_path = out_dir.join("VoiceMcp.rc");
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("voice-control-mcp.manifest");
    let literal = |path: &Path| path.display().to_string().replace('\\', "\\\\");
    let script = format!("1 ICON \"{}\"\n1 24 \"{}\"\n", literal(ico_path), literal(&manifest_path));
    fs::write(&rc_path, script).unwrap_or_else(|error| panic!("{} can't be written: {error}", rc_path.display()));
    let result = embed_resource::compile(&rc_path, embed_resource::NONE);
    // [Claude] Require the resource compiler on a Windows host, so that a program without its icon and manifest is
    // [Claude] never built unnoticed; when the Windows code is only checked from Linux, there may be no resource
    // [Claude] compiler, and the check needs none.
    if cfg!(windows) {
        result.manifest_required()
    } else {
        result.manifest_optional()
    }
    .unwrap_or_else(|error| panic!("the program icon and manifest can't be linked into the program: {error}"));
}
