fn main() {
    // [Claude] Fix the path of this program before anything else, because Linux shows a replaced program file as
    // [Claude] "(deleted)" once cargo builds a new one, and the hooks of the jobs run this program by its path.
    voice_control::paths::exe();
    std::process::exit(voice_control::cli::main(std::env::args().skip(1).collect()));
}
