use super::*;

fn run(sim: SimEne, opts: &ProbeOptions) -> (ProbeReport, Vec<Txn>, SimEne) {
    let mut bus = ReadOnlyGuard::new(Trace::new(sim));
    let r = probe(&mut bus, opts);
    let trace = bus.into_inner();
    let log = trace.log.clone();
    (r, log, trace.inner)
}

fn rd(reg: Option<u8>, v: u8) -> Txn {
    Txn::Read {
        reg,
        len: 1,
        result: Ok(vec![v]),
    }
}

fn sel(reg: u16) -> Txn {
    Txn::Write {
        reg: Some(0x00),
        data: reg.to_be_bytes().to_vec(),
        result: Ok(()),
    }
}

fn ene_reads(sim: &SimEne, start: u16, len: u16, out: &mut Vec<Txn>) {
    for a in start..start + len {
        out.push(sel(a));
        out.push(rd(Some(0x81), sim.mem[a as usize]));
    }
}

fn sample_sim() -> SimEne {
    let mut sim = SimEne::new("AUMA0-E6K5-1107");
    sim.set(0x1C00, &[0, 0, 0, 4, 0, 0, 0, 0]);
    sim.set(0x1C1B, &[0x82, 0x88]);
    sim.set(0x8020, &[0, 1, 2, 0]);
    sim.set(0x8100, &[0xFF, 0x00, 0x80]); // R=FF B=00 G=80
    sim
}

#[test]
fn full_probe_exact_sequence() {
    let (r, log, sim) = run(sample_sim(), &ProbeOptions::default());
    assert!(r.passed(), "{}", render_report(&r));

    let mut want = vec![rd(None, 0)];
    for (i, c) in (0xA0u8..=0xAF).enumerate() {
        want.push(rd(Some(c), i as u8));
    }
    for (start, len) in [
        (0x1030, 16),
        (0x1000, 16),
        (0x1C00, 64),
        (0x8020, 4),
        (0x8100, 30),
        (0x8160, 30),
    ] {
        ene_reads(&sim, start, len, &mut want);
    }
    assert_eq!(log, want);
    assert_eq!(log.len(), FULL_PROBE_TRANSACTIONS);
    assert_eq!(sim.other_writes, 0);

    let s = r.state.unwrap();
    assert_eq!((s.direct, s.mode, s.speed), (0, 1, 2));
    assert_eq!(decode_colors(&s.direct_colors)[0], (0xFF, 0x80, 0x00));
    assert_eq!(r.config.unwrap()[3], 4);
    assert_eq!(r.version.as_deref(), Some("AUMA0-E6K5-1107"));
}

#[test]
fn only_writes_are_selects_of_readable_addresses() {
    let (_, log, _) = run(sample_sim(), &ProbeOptions::default());
    for t in log.iter().filter(|t| t.is_write()) {
        let Txn::Write { reg, data, .. } = t else {
            unreachable!()
        };
        assert_eq!(*reg, Some(0x00));
        assert_eq!(data.len(), 2);
        let a = u16::from_be_bytes([data[0], data[1]]);
        assert!(is_readable(a));
        assert!(
            !(0x80A0..=0x80FF).contains(&a),
            "touched commit/address region 0x{a:04X}"
        );
    }
}

#[test]
fn signature_only_issues_no_writes() {
    let (r, log, _) = run(
        sample_sim(),
        &ProbeOptions {
            signature_only: true,
        },
    );
    assert_eq!(log.len(), 17);
    assert!(!log.iter().any(Txn::is_write));
    assert!(r.passed() && r.stopped_by_request);
    assert!(r.config.is_none() && r.version.is_none());
    assert!(render_report(&r).contains("no writes issued"));
}

#[test]
fn presence_fallback_then_continue() {
    let mut sim = sample_sim();
    sim.bare_read_fails = true;
    let (r, log, _) = run(sim, &ProbeOptions::default());
    assert!(r.passed());
    assert!(!log[0].is_ok());
    assert_eq!(log[1], rd(Some(0x00), 0));
    assert_eq!(log.len(), FULL_PROBE_TRANSACTIONS + 1);
}

#[test]
fn absent_device_stops_after_two_reads() {
    let mut sim = sample_sim();
    sim.present = false;
    let (r, log, _) = run(sim, &ProbeOptions::default());
    assert_eq!(log.len(), 2);
    assert!(!r.passed());
    assert!(!r.gates[0].pass);
}

#[test]
fn signature_mismatch_stops_all_io() {
    let mut sim = sample_sim();
    sim.signature[5] = 0x42;
    let (r, log, _) = run(sim, &ProbeOptions::default());
    assert_eq!(log.len(), 1 + 6);
    assert!(!log.iter().any(Txn::is_write));
    assert_eq!(r.gates.last().unwrap().gate, GateName::Signature);
    assert!(!r.gates.last().unwrap().pass);
}

#[test]
fn micron_is_excluded() {
    let mut sim = sample_sim();
    sim.set(0x1030, b"Micron\0");
    let (r, log, _) = run(sim, &ProbeOptions::default());
    assert_eq!(log.len(), 1 + 16 + 32);
    assert!(!r.passed());
    assert_eq!(r.gates.last().unwrap().gate, GateName::VendorExclusion);
}

#[test]
fn unknown_version_stops_before_config() {
    let (r, log, _) = run(SimEne::new("AUMA0-E6K5-9999"), &ProbeOptions::default());
    assert_eq!(log.len(), 1 + 16 + 32 + 32);
    assert!(r.config.is_none() && r.state.is_none());
    assert!(!r.gates.last().unwrap().pass);
}

#[test]
fn motherboard_version_is_rejected() {
    let (r, log, _) = run(SimEne::new("AUMA0-E6K5-0104"), &ProbeOptions::default());
    assert_eq!(log.len(), 1 + 16 + 32 + 32);
    assert!(r.gates.last().unwrap().detail.contains("motherboard"));
}

#[test]
fn version_byte_15_is_forced_to_nul() {
    let mut raw = *b"AUMA0-E6K5-1107X";
    assert_eq!(ene_string(&raw), "AUMA0-E6K5-1107");
    raw[3] = 0;
    assert_eq!(ene_string(&raw), "AUM");
}

#[test]
fn channel_offset_for_0008() {
    let mut sim = SimEne::new("AUMA0-E6K5-0008");
    sim.set(0x1C13, &[0x88]);
    let (r, _, _) = run(sim, &ProbeOptions::default());
    assert_eq!(r.known.unwrap().channel_offset, 0x13);
    assert!(render_report(&r).contains("0x88 backplate"));
}

#[test]
fn io_error_mid_config_stops_immediately() {
    for fail_at in [3, 20, 60, 100, 200, FULL_PROBE_TRANSACTIONS] {
        let mut sim = sample_sim();
        sim.fail_at = Some(fail_at);
        let (r, log, _) = run(sim, &ProbeOptions::default());
        assert_eq!(log.len(), fail_at, "fail_at={fail_at}");
        assert!(!log.last().unwrap().is_ok());
        assert!(!r.passed());
    }
}

#[test]
fn guard_refuses_non_select_writes() {
    let mut g = ReadOnlyGuard::new(Trace::new(sample_sim()));
    assert!(matches!(
        g.write_byte_data(0x01, 0x01),
        Err(Error::Refused(_))
    ));
    assert!(matches!(
        g.write_block_data(0x03, &[1, 2, 3]),
        Err(Error::Refused(_))
    ));
    for a in [
        0x80A0u16, 0x80F8, 0x80F9, 0x8024, 0x811E, 0x817E, 0x1C40, 0x0000,
    ] {
        assert!(
            matches!(ene_select(&mut g, a), Err(Error::Refused(_))),
            "0x{a:04X}"
        );
    }
    let mut b = [0u8; 2];
    assert!(g.i2c_read(Some(0x81), &mut b).is_err());
    assert!(g.i2c_read(Some(0x05), &mut b[..1]).is_err());
    assert!(
        g.inner().log.is_empty(),
        "refused operations must not reach the bus"
    );
}

#[test]
fn pci_gate() {
    let ok = PciIds::from_raw(0x2C05_10DE, 0x8A37_1043, 0xA1);
    assert_eq!(gate(Some(&ok)).unwrap().address, 0x67);
    for bad in [
        PciIds::from_raw(0x2C05_10DE, 0x8A38_1043, 0xA1),
        PciIds::from_raw(0x2C05_10DE, 0x8A37_1044, 0xA1),
        PciIds::from_raw(0x2C06_10DE, 0x8A37_1043, 0xA1),
        PciIds::from_raw(0x2C05_1002, 0x8A37_1043, 0xA1),
    ] {
        assert!(gate(Some(&bad)).is_none());
    }
    assert!(gate(None).is_none());
}

#[test]
fn select_wire_order_is_high_byte_first() {
    let mut t = Trace::new(SimEne::new("x"));
    ene_select(&mut t, 0x8020).unwrap();
    assert_eq!(
        t.log[0],
        Txn::Write {
            reg: Some(0x00),
            data: vec![0x80, 0x20],
            result: Ok(())
        }
    );
}
