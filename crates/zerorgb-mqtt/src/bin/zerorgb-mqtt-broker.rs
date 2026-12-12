//! Stand-alone launcher for the built-in broker child process. The app itself uses
//! `zerorgb-app.exe --mqtt-broker`; this binary exists so tests can start the same code.

fn main() {
    std::process::exit(zerorgb_mqtt::broker::run_child());
}
