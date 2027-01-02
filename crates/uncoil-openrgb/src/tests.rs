//! Golden bytes for the protocol pieces, and the client against a fake SDK server on 127.0.0.1:0 (never a
//! real OpenRGB).

use super::*;
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

/// Test-only encoder for a controller data block, mirroring OpenRGBSDK.md for `version`.
struct Block(Vec<u8>);

impl Block {
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn text(&mut self, s: &str) -> &mut Self {
        self.u16(s.len() as u16 + 1);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
        self
    }
}

/// `(name, type, leds, matrix (h, w, map))` per zone.
type TestZone<'a> = (&'a str, i32, u32, Option<(u32, u32, Vec<u32>)>);

fn controller_block(version: u32, kind: i32, name: &str, vendor: &str, zones: &[TestZone], flags: u32) -> Vec<u8> {
    let mut b = Block(vec![]);
    b.u32(0).u32(kind as u32).text(name);
    if version >= 1 {
        b.text(vendor);
    }
    b.text("description").text("1.0").text("SERIAL-NOT-KEPT").text("I2C: bus 0");
    // two modes, the second with two colours
    b.u16(2).u32(1);
    for (i, mode) in ["Direct", "Rainbow"].iter().enumerate() {
        b.text(mode).u32(i as u32).u32(0x20).u32(0).u32(0);
        if version >= 3 {
            b.u32(0).u32(100);
        }
        b.u32(0).u32(0).u32(0);
        if version >= 3 {
            b.u32(100);
        }
        b.u32(0).u32(1).u16(i as u16 * 2);
        for _ in 0..i * 2 {
            b.u32(0x00FF_0000);
        }
    }
    b.u16(zones.len() as u16);
    for (zname, ztype, leds, matrix) in zones {
        b.text(zname).u32(*ztype as u32).u32(*leds).u32(*leds).u32(*leds);
        match matrix {
            Some((h, w, map)) => {
                b.u16(8 + 4 * map.len() as u16).u32(*h).u32(*w);
                for m in map {
                    b.u32(*m);
                }
            }
            None => {
                b.u16(0);
            }
        }
        if version >= 4 {
            b.u16(1).text("segment").u32(1).u32(0).u32(*leds);
        }
        if version >= 5 {
            b.u32(0);
        }
    }
    let total: u32 = zones.iter().map(|z| z.2).sum();
    b.u16(total as u16);
    for i in 0..total {
        b.text(&format!("LED {i}")).u32(i);
    }
    b.u16(total as u16);
    for _ in 0..total {
        b.u32(0);
    }
    if version >= 5 {
        b.u16(1).text("alt");
        b.u32(flags);
    }
    let size = b.0.len() as u32;
    b.0[..4].copy_from_slice(&size.to_le_bytes());
    b.0
}

fn board_zones() -> Vec<TestZone<'static>> {
    vec![
        ("Aura Mainboard", 1, 3, None),
        ("Logo", 0, 1, None),
        ("Panel", 2, 4, Some((2, 3, vec![0, 1, u32::MAX, 2, 3, u32::MAX]))),
    ]
}

#[test]
fn header_and_update_leds_golden_bytes() {
    let p = packet(2, id::UPDATE_LEDS, &update_leds_payload(&[[1, 2, 3], [255, 0, 128]]));
    assert_eq!(
        p,
        [
            b'O', b'R', b'G', b'B', 2, 0, 0, 0, 0x1A, 0x04, 0, 0, 14, 0, 0, 0, // header: dev 2, id 1050, size 14
            14, 0, 0, 0, 2, 0, 1, 2, 3, 0, 255, 0, 128, 0, // data_size, count, R G B 0 each
        ]
    );
    let h: [u8; 16] = p[..16].try_into().unwrap();
    assert_eq!(header(&h).unwrap(), (2, 1050, 14));
    let mut wrong = h;
    wrong[0] = b'X';
    assert!(header(&wrong).is_err());
    let mut huge = h;
    huge[12..16].copy_from_slice(&(MAX_PACKET + 1).to_le_bytes());
    assert!(header(&huge).is_err(), "oversized packets are refused before allocating");
}

#[test]
fn controller_data_parses_for_every_version() {
    for version in 0..=MAX_VERSION {
        let block = controller_block(version, device_type::MOTHERBOARD, "ASUS ROG STRIX", "ASUS", &board_zones(), 0);
        let c = parse_controller(&block, version).unwrap_or_else(|e| panic!("v{version}: {e}"));
        assert_eq!(c.kind, 0);
        assert_eq!(c.name, "ASUS ROG STRIX");
        assert_eq!(c.vendor, if version >= 1 { "ASUS" } else { "" });
        assert_eq!(c.zones.len(), 3);
        assert_eq!(c.zones[2].matrix.as_ref().unwrap().map, [0, 1, u32::MAX, 2, 3, u32::MAX]);
        assert_eq!((c.leds.len(), c.colors), (8, 8));
        assert_eq!(c.leds[7], "LED 7");
        assert!(!format!("{c:?}").contains("SERIAL"), "the serial is never kept");
        // cut anywhere: a clean error, never a panic
        for cut in [5, block.len() / 2, block.len() - 1] {
            assert!(parse_controller(&block[..cut], version).is_err(), "v{version} cut at {cut}");
        }
    }
    let hidden = controller_block(5, 2, "GPU", "NVIDIA", &[("GPU", 1, 2, None)], CONTROLLER_FLAG_HIDDEN);
    assert_eq!(parse_controller(&hidden, 5).unwrap().flags, CONTROLLER_FLAG_HIDDEN);
}

/// Overwrite the LED count of the zone called `zone` in a controller block, as a hostile server could.
fn with_zone_leds(mut block: Vec<u8>, zone: &str, leds: u32) -> Vec<u8> {
    let at = block.windows(zone.len() + 1).position(|w| &w[..zone.len()] == zone.as_bytes() && w[zone.len()] == 0);
    let at = at.unwrap() + zone.len() + 1 + 4 + 8; // NUL, type, leds_min, leds_max
    block[at..at + 4].copy_from_slice(&leds.to_le_bytes());
    block
}

#[test]
fn hostile_led_counts_are_refused() {
    let zones: Vec<TestZone> = vec![("Front", 1, 2, None), ("Back", 1, 2, None)];
    let block = controller_block(5, 2, "GPU", "NVIDIA", &zones, 0);
    assert!(parse_controller(&block, 5).is_ok());
    // one zone far past the cap
    assert!(parse_controller(&with_zone_leds(block.clone(), "Front", u32::MAX), 5).is_err());
    // two zones each within the cap that pass it together
    let both = with_zone_leds(with_zone_leds(block, "Front", MAX_LEDS as u32), "Back", 1);
    assert!(parse_controller(&both, 5).is_err());
}

#[test]
fn names_lose_control_characters() {
    let block = controller_block(5, 2, "Ge\u{1b}[31mForce\n", "NVIDIA", &[("GPU", 1, 1, None)], 0);
    assert_eq!(parse_controller(&block, 5).unwrap().name, "Ge[31mForce");
}

#[test]
fn razer_detector_list_is_there() {
    let names: Vec<&str> = razer_detectors().collect();
    assert!(names.len() > 150, "{}", names.len());
    assert!(names.contains(&"Razer Blackwidow V4 Pro 75%") || names.iter().any(|n| n.contains("Blackwidow V4")));
    assert!(names.iter().all(|n| n.contains("Razer") && !n.contains('"') && !n.contains('\\')));
}

/// What the fake server saw.
#[derive(Debug, PartialEq)]
enum Seen {
    Name(String),
    CustomMode(u32),
    Leds(u32, Vec<u8>),
}

/// A fake SDK server speaking `server_version` with these controller blocks. Sends DEVICE_LIST_UPDATED
/// right after the first UpdateLEDs when `push_update` is set.
fn fake_server(
    server_version: Option<u32>,
    controllers: Vec<Vec<u8>>,
    push_update: bool,
) -> (u16, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut pushed = false;
        loop {
            let mut h = [0u8; 16];
            if s.read_exact(&mut h).is_err() {
                return;
            }
            let (dev, id, size) = header(&h).unwrap();
            let mut p = vec![0u8; size as usize];
            s.read_exact(&mut p).unwrap();
            let reply = |s: &mut TcpStream, id: u32, payload: &[u8]| s.write_all(&packet(0, id, payload)).unwrap();
            match id {
                id::REQUEST_PROTOCOL_VERSION => {
                    if let Some(v) = server_version {
                        // unrelated packets first, as newer servers send their name
                        reply(&mut s, 51, b"OpenRGB\0");
                        reply(&mut s, id, &v.to_le_bytes());
                    }
                }
                id::SET_CLIENT_NAME => tx.send(Seen::Name(String::from_utf8_lossy(&p).into())).unwrap(),
                id::REQUEST_CONTROLLER_COUNT => reply(&mut s, id, &(controllers.len() as u32).to_le_bytes()),
                id::REQUEST_CONTROLLER_DATA => {
                    let asked = if p.len() == 4 { u32::from_le_bytes([p[0], p[1], p[2], p[3]]) } else { 0 };
                    assert_eq!(asked, server_version.unwrap_or(0).min(MAX_VERSION));
                    s.write_all(&packet(dev, id, &controllers[dev as usize])).unwrap();
                }
                id::SET_CUSTOM_MODE => tx.send(Seen::CustomMode(dev)).unwrap(),
                id::UPDATE_LEDS => {
                    tx.send(Seen::Leds(dev, p)).unwrap();
                    if push_update && !pushed {
                        pushed = true;
                        reply(&mut s, id::DEVICE_LIST_UPDATED, &[]);
                    }
                }
                other => panic!("unexpected packet {other}"),
            }
        }
    });
    (port, rx)
}

#[test]
fn client_negotiates_lists_and_drives_a_fake_server() {
    let v = 6; // a 1.0 server: the client stays at 5
    let blocks = vec![
        controller_block(5, 0, "ASUS ROG STRIX", "ASUS", &board_zones(), 0),
        controller_block(5, 2, "GeForce RTX", "NVIDIA", &[("GPU", 1, 2, None)], 0),
    ];
    let (port, seen) = fake_server(Some(v), blocks, true);
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    assert_eq!(c.version(), 5);
    let list = c.controllers().unwrap();
    assert_eq!(list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["ASUS ROG STRIX", "GeForce RTX"]);
    c.set_custom_mode(1).unwrap();
    c.update_leds(1, &[[10, 20, 30], [0, 0, 0]]).unwrap();
    assert_eq!(seen.recv().unwrap(), Seen::Name("uncoil\0".into()));
    assert_eq!(seen.recv().unwrap(), Seen::CustomMode(1));
    assert_eq!(seen.recv().unwrap(), Seen::Leds(1, update_leds_payload(&[[10, 20, 30], [0, 0, 0]])));
    // the server's "device list updated" arrives without blocking the sender
    let deadline = Instant::now() + Duration::from_secs(2);
    while !c.poll().unwrap() {
        assert!(Instant::now() < deadline, "the update notice never arrived");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!{
        c.controllers().unwrap();
        c.poll().unwrap()
    });
}

#[test]
fn version_0_and_4_servers() {
    let (port, _seen) =
        fake_server(None, vec![controller_block(0, 1, "Vengeance", "", &[("DRAM", 1, 10, None)], 0)], false);
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    assert_eq!(c.version(), 0, "no answer to the version request means version 0");
    assert_eq!(c.controllers().unwrap()[0].leds.len(), 10);

    let (port, _seen) =
        fake_server(Some(4), vec![controller_block(4, 1, "Vengeance", "Corsair", &[("DRAM", 1, 10, None)], 0)], false);
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    assert_eq!(c.version(), 4);
    assert_eq!(c.controllers().unwrap()[0].vendor, "Corsair");
}

#[test]
fn a_closed_server_is_an_error_not_a_hang() {
    let (port, _seen) = fake_server(Some(5), vec![], false);
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    assert!(c.controllers().unwrap().is_empty());
    drop(_seen);
    // the fake ends when its receiver is gone and the next send fails; then poll reports the close
    let _ = c.update_leds(0, &[[1, 1, 1]]);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match c.poll() {
            Err(_) => break,
            Ok(_) => {
                assert!(Instant::now() < deadline, "a closed connection must surface as an error");
                let _ = c.update_leds(0, &[[1, 1, 1]]);
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    // nothing listening at all: connecting fails fast
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    assert!(Client::connect(free, "uncoil", Duration::from_millis(500)).is_err());
}

fn minimal_raw_controller(zones_count: u16, colors_count: u16, matrix: Option<(u16, u32, u32, &[u32])>) -> Vec<u8> {
    let mut b = Block(vec![]);
    b.u32(0).u32(device_type::GPU as u32).text("GPU").text("Vendor");
    for _ in 0..4 {
        b.text("x");
    }
    b.u16(0).u32(0); // modes, active mode
    if let Some((matrix_len, h, w, map)) = matrix {
        b.u16(1).text("Zone").u32(2).u32(1).u32(1).u32(1);
        b.u16(matrix_len).u32(h).u32(w);
        for &cell in map {
            b.u32(cell);
        }
        // trailing unaligned byte when matrix_len > 8 + 4 * map.len()
        let extra = usize::from(matrix_len).saturating_sub(8 + 4 * map.len());
        b.0.extend(std::iter::repeat_n(0u8, extra));
        b.u16(0).u32(0); // v5 segments, zone flags
    } else {
        b.u16(zones_count);
    }
    b.u16(0); // leds
    b.u16(colors_count);
    b.0.extend(std::iter::repeat_n(0u8, 4 * usize::from(colors_count)));
    b.u16(0).u32(0); // v5 alt names, flags
    let size = b.0.len() as u32;
    b.0[..4].copy_from_slice(&size.to_le_bytes());
    b.0
}

#[test]
fn oversized_zones_colors_and_degenerate_matrices_are_refused() {
    // Reject zones_count > MAX_ZONES immediately, even with no zone data following.
    let mut truncated_zones = Block(vec![]);
    truncated_zones.u32(0).u32(0).text("GPU").text("Vendor");
    for _ in 0..4 {
        truncated_zones.text("x");
    }
    truncated_zones.u16(0).u32(0).u16((MAX_ZONES + 1) as u16);
    assert!(parse_controller(&truncated_zones.0, 5).is_err());
    assert!(parse_controller(&minimal_raw_controller((MAX_ZONES + 1) as u16, 0, None), 5).is_err());

    // Reject colors > MAX_LEDS.
    assert!(parse_controller(&minimal_raw_controller(0, (MAX_LEDS + 1) as u16, None), 5).is_err());

    // Reject degenerate and unaligned matrices.
    for (mlen, h, w, cells) in [
        (8, 0, u32::MAX, &[][..]),
        (8, 0, 0, &[][..]),
        (12, 0, 1, &[0][..]),
        (12, 1, 0, &[0][..]),
        (13, 1, 1, &[0][..]),
    ] {
        let block = minimal_raw_controller(1, 0, Some((mlen, h, w, cells)));
        assert!(parse_controller(&block, 5).is_err(), "mlen={mlen} h={h} w={w}");
    }
}

fn read_client_packet(s: &mut TcpStream) -> (u32, u32, Vec<u8>) {
    let mut h = [0u8; 16];
    s.read_exact(&mut h).unwrap();
    let (dev, pkt_id, size) = header(&h).unwrap();
    let mut payload = vec![0u8; size as usize];
    s.read_exact(&mut payload).unwrap();
    (dev, pkt_id, payload)
}

fn start_v5_server(f: impl FnOnce(TcpStream) + Send + 'static) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let (_, pkt_id, _) = read_client_packet(&mut s);
        assert_eq!(pkt_id, id::REQUEST_PROTOCOL_VERSION);
        s.write_all(&packet(0, id::REQUEST_PROTOCOL_VERSION, &5u32.to_le_bytes())).unwrap();
        let (_, pkt_id, _) = read_client_packet(&mut s);
        assert_eq!(pkt_id, id::SET_CLIENT_NAME);
        f(s);
    });
    (port, handle)
}

#[test]
fn per_packet_id_header_caps_and_eof_without_large_alloc() {
    let raw_hdr = |pkt_id: u32, size: u32| -> [u8; 16] {
        let mut h = [0u8; 16];
        h[..4].copy_from_slice(MAGIC);
        h[8..12].copy_from_slice(&pkt_id.to_le_bytes());
        h[12..16].copy_from_slice(&size.to_le_bytes());
        h
    };
    assert!(header(&raw_hdr(id::REQUEST_PROTOCOL_VERSION, 5)).is_err());
    assert!(header(&raw_hdr(id::REQUEST_CONTROLLER_COUNT, 5)).is_err());
    assert!(header(&raw_hdr(id::DEVICE_LIST_UPDATED, 1)).is_err());
    assert!(header(&raw_hdr(id::REQUEST_PROTOCOL_VERSION, 4)).is_ok());
    assert!(header(&raw_hdr(id::REQUEST_CONTROLLER_COUNT, 4)).is_ok());
    assert!(header(&raw_hdr(id::DEVICE_LIST_UPDATED, 0)).is_ok());

    let (port, server) = start_v5_server(|mut s| {
        let (_, pkt_id, _) = read_client_packet(&mut s);
        assert_eq!(pkt_id, id::REQUEST_CONTROLLER_COUNT);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_COUNT, &1u32.to_le_bytes())).unwrap();
        let (_, pkt_id, _) = read_client_packet(&mut s);
        assert_eq!(pkt_id, id::REQUEST_CONTROLLER_DATA);
        let mut h = [0u8; 16];
        h[..4].copy_from_slice(MAGIC);
        h[8..12].copy_from_slice(&id::REQUEST_CONTROLLER_DATA.to_le_bytes());
        h[12..16].copy_from_slice(&MAX_PACKET.to_le_bytes());
        let _ = s.write_all(&h);
        let _ = s.shutdown(std::net::Shutdown::Write);
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    let err = c.controllers().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "{err}");
    server.join().unwrap();
}

#[test]
fn partial_header_and_unrelated_packet_refuse_v0_fallback() {
    let run_case = |bytes: Vec<u8>| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_client_packet(&mut s);
            let _ = s.write_all(&bytes);
            let _ = done_rx.recv();
        });
        let res = Client::connect(port, "uncoil", Duration::from_secs(1));
        let _ = done_tx.send(());
        handle.join().unwrap();
        res
    };

    let t1 = thread::spawn(move || run_case(b"ORGB".to_vec()));
    let t2 = thread::spawn(move || run_case(packet(0, 51, b"OpenRGB\0")));
    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    assert!(r1.is_err(), "partial header must not fall back to v0");
    assert!(r2.is_err(), "unrelated packet must not fall back to v0");
}

#[test]
fn mid_scan_device_list_updated_retries_and_verifies_dev_index() {
    // Case A: DEVICE_LIST_UPDATED during dev=1 triggers a full restart and returns the fresh snapshot.
    let (port, server) = start_v5_server(|mut s| {
        let first = controller_block(5, 0, "First", "ASUS", &[("Z", 1, 1, None)], 0);
        let old_second = controller_block(5, 2, "OldSecond", "NVIDIA", &[("Z", 1, 1, None)], 0);
        let fresh = controller_block(5, 1, "Fresh", "Corsair", &[("Z", 1, 1, None)], 0);

        // Attempt 1
        assert_eq!(read_client_packet(&mut s).1, id::REQUEST_CONTROLLER_COUNT);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_COUNT, &2u32.to_le_bytes())).unwrap();
        assert_eq!(read_client_packet(&mut s).0, 0);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_DATA, &first)).unwrap();
        assert_eq!(read_client_packet(&mut s).0, 1);
        s.write_all(&packet(0, id::DEVICE_LIST_UPDATED, &[])).unwrap();
        s.write_all(&packet(1, id::REQUEST_CONTROLLER_DATA, &old_second)).unwrap();

        // Attempt 2
        assert_eq!(read_client_packet(&mut s).1, id::REQUEST_CONTROLLER_COUNT);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_COUNT, &1u32.to_le_bytes())).unwrap();
        assert_eq!(read_client_packet(&mut s).0, 0);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_DATA, &fresh)).unwrap();
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    let list = c.controllers().unwrap();
    assert_eq!(list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Fresh"]);
    server.join().unwrap();

    // Case B: constant DEVICE_LIST_UPDATED stops after MAX_LIST_RETRIES attempts.
    let (port, server) = start_v5_server(|mut s| {
        for _ in 0..MAX_LIST_RETRIES {
            assert_eq!(read_client_packet(&mut s).1, id::REQUEST_CONTROLLER_COUNT);
            s.write_all(&packet(0, id::DEVICE_LIST_UPDATED, &[])).unwrap();
            s.write_all(&packet(0, id::REQUEST_CONTROLLER_COUNT, &0u32.to_le_bytes())).unwrap();
        }
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    assert!(c.controllers().is_err());
    server.join().unwrap();

    // Case C: mismatched dev index reply is skipped until the expected index arrives.
    let (port, server) = start_v5_server(|mut s| {
        let board = controller_block(5, 0, "Board", "ASUS", &[("Z", 1, 1, None)], 0);
        let wrong = controller_block(5, 1, "Wrong", "Corsair", &[("Z", 1, 1, None)], 0);
        let right = controller_block(5, 2, "Right", "NVIDIA", &[("Z", 1, 1, None)], 0);
        assert_eq!(read_client_packet(&mut s).1, id::REQUEST_CONTROLLER_COUNT);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_COUNT, &2u32.to_le_bytes())).unwrap();
        assert_eq!(read_client_packet(&mut s).0, 0);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_DATA, &board)).unwrap();
        assert_eq!(read_client_packet(&mut s).0, 1);
        s.write_all(&packet(0, id::REQUEST_CONTROLLER_DATA, &wrong)).unwrap();
        s.write_all(&packet(1, id::REQUEST_CONTROLLER_DATA, &right)).unwrap();
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    let list = c.controllers().unwrap();
    assert_eq!(list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Board", "Right"]);
    server.join().unwrap();
}

#[test]
fn slow_loris_hits_total_deadline() {
    let (port, server) = start_v5_server(|mut s| {
        let p = packet(0, id::REQUEST_CONTROLLER_COUNT, &0u32.to_le_bytes());
        for b in p {
            if s.write_all(&[b]).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    let start = Instant::now();
    let err = c.reply_within(id::REQUEST_CONTROLLER_COUNT, None, Duration::from_millis(200), &mut 0).unwrap_err();
    let elapsed = start.elapsed();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(elapsed < Duration::from_millis(600), "elapsed {elapsed:?} should be bounded by total deadline");
    drop(c);
    server.join().unwrap();
}

#[test]
fn poll_caps_packets_bounds_deadline_and_handles_half_headers() {
    // 1. Packet cap: 64 unrelated packets drained on first poll; 65th (DEVICE_LIST_UPDATED) on second.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let (port, server) = start_v5_server(move |mut s| {
        for _ in 0..MAX_POLL_PACKETS {
            s.write_all(&packet(0, 51, &[])).unwrap();
        }
        s.write_all(&packet(0, id::DEVICE_LIST_UPDATED, &[])).unwrap();
        let _ = ready_tx.send(());
        let _ = done_rx.recv();
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    ready_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(25));
    assert!(!c.poll().unwrap(), "first poll must stop at MAX_POLL_PACKETS");
    assert!(c.poll().unwrap(), "second poll must observe packet #65");
    let _ = done_tx.send(());
    server.join().unwrap();

    // 2. Bounded deadline: stalled payload after header times out at POLL_WAIT (50 ms), not REPLY_WAIT (3 s).
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let (port, server) = start_v5_server(move |mut s| {
        let mut h = [0u8; 16];
        h[..4].copy_from_slice(MAGIC);
        h[8..12].copy_from_slice(&51u32.to_le_bytes());
        h[12..16].copy_from_slice(&64u32.to_le_bytes());
        s.write_all(&h).unwrap();
        let _ = ready_tx.send(());
        let _ = done_rx.recv();
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    ready_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(25));
    let start = Instant::now();
    let err = c.poll().unwrap_err();
    let elapsed = start.elapsed();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    assert!(elapsed < Duration::from_millis(500), "poll took {elapsed:?}");
    let _ = done_tx.send(());
    server.join().unwrap();

    // 3. Split header buffered cleanly across poll() calls.
    let (step1_tx, step1_rx) = mpsc::channel();
    let (go2_tx, go2_rx) = mpsc::channel();
    let (step2_tx, step2_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let (port, server) = start_v5_server(move |mut s| {
        let p = packet(0, id::DEVICE_LIST_UPDATED, &[]);
        s.write_all(&p[..5]).unwrap();
        let _ = step1_tx.send(());
        go2_rx.recv().unwrap();
        s.write_all(&p[5..]).unwrap();
        let _ = step2_tx.send(());
        let _ = done_rx.recv();
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    step1_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(25));
    assert!(!c.poll().unwrap());
    go2_tx.send(()).unwrap();
    step2_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(25));
    assert!(c.poll().unwrap());
    let _ = done_tx.send(());
    server.join().unwrap();

    // 4. Half-header EOF surfaces as ConnectionAborted instead of returning Ok(false) forever.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (port, server) = start_v5_server(move |mut s| {
        let p = packet(0, id::DEVICE_LIST_UPDATED, &[]);
        s.write_all(&p[..5]).unwrap();
        let _ = s.shutdown(std::net::Shutdown::Write);
        let _ = ready_tx.send(());
    });
    let mut c = Client::connect(port, "uncoil", Duration::from_secs(2)).unwrap();
    ready_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(25));
    let err = c.poll().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted, "{err}");
    server.join().unwrap();
}
