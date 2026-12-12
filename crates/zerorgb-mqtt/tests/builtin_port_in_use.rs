use std::net::TcpListener;
use zerorgb_mqtt::broker::{self, Launcher};
use zerorgb_mqtt::BuiltinBrokerConfig;

#[test]
fn port_in_use_gives_clear_error() {
    broker::set_launcher(Launcher {
        program: env!("CARGO_BIN_EXE_zerorgb-mqtt-broker").into(),
        args: vec![],
    });
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let cfg = BuiltinBrokerConfig {
        enabled: true,
        port,
        lan: false,
        username: "zerorgb".into(),
        password: Some("secret".into()),
    };
    let err = broker::start(&cfg).unwrap_err();
    assert!(err.contains("already in use"), "{err}");
    assert!(!broker::status("x").listening);
    assert_eq!(broker::status("x").error.as_deref(), Some(err.as_str()));
}
