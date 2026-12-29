//! Simulated Bedrock client over UDP loopback: offline ping,
//! OCR1/OCR2, RakNet connection request, RequestNetworkSettings,
//! Login, resource-pack flow, RequestChunkRadius; asserts
//! StartGame + LevelChunk + PLAYER_SPAWN PlayStatus arrive, and
//! that the heavy join packets (AvailableCommands, CreativeContent,
//! CraftingData) are staggered ~5 s apart *after*
//! PLAYER_SPAWN instead of bursting pre-spawn (black-screen fix,
//! EXBY testD/E 2026-12-15).

use std::collections::HashMap;
use std::io::Read;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use pocketrust::config::{Config, MAGIC};

const PK_PLAY_STATUS: u64 = 0x02;
const PK_START_GAME: u64 = 0x0B;
const PK_LEVEL_CHUNK: u64 = 0x3A;
const PK_NETWORK_SETTINGS: u64 = 0x8F;
const PK_RESOURCE_PACKS_INFO: u64 = 0x06;
const PK_RESOURCE_PACK_STACK: u64 = 0x07;
// Heavy join packets, staggered after PLAYER_SPAWN (tick_join_packets).
const PK_AVAILABLE_COMMANDS: u64 = 0x4C;
const PK_CREATIVE_CONTENT: u64 = 0x91;
const PK_PLAYER_LIST: u64 = 0x3F;
const PK_CRAFTING_DATA: u64 = 0x34;
const PK_TEXT: u64 = 0x09;
const PK_SET_TIME: u64 = 0x0A;
const PK_MOVE_PLAYER: u64 = 0x13;
const PK_SET_SPAWN_POSITION: u64 = 0x2B;
const PK_RESPAWN: u64 = 0x2D;
const PK_GAME_RULES_CHANGED: u64 = 0x48;
const PK_COMMAND_REQUEST: u64 = 0x4D;
const PK_COMMAND_OUTPUT: u64 = 0x4F;
const HEAVY_JOIN: [u64; 3] = [
    PK_AVAILABLE_COMMANDS,
    PK_CREATIVE_CONTENT,
    PK_CRAFTING_DATA,
];

fn varuint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn read_varuint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        result |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

fn packet(id: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    varuint(id, &mut out);
    out.extend_from_slice(payload);
    out
}

fn b64url(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[n as usize & 63] as char);
        }
    }
    out
}

struct Client {
    sock: UdpSocket,
    seq: u32,
    msg_index: u32,
    order_index: u32,
    /// Server batches carry a compression type byte after NetworkSettings.
    server_compression: bool,
    /// We must send batches with the 0xFF stored marker after that.
    client_compression: bool,
    splits: HashMap<u16, (u32, HashMap<u32, Vec<u8>>)>,
    /// (packet id, full packet bytes, arrival instant) in arrival order.
    packets: Vec<(u64, Vec<u8>, Instant)>,
    /// RakNet-internal payload ids (e.g. 0x10 connection accepted).
    raknet_ids: Vec<u8>,
}

impl Client {
    fn new(server: SocketAddr) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.connect(server).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(250))).unwrap();
        Self {
            sock,
            seq: 0,
            msg_index: 0,
            order_index: 0,
            server_compression: false,
            client_compression: false,
            splits: HashMap::new(),
            packets: Vec::new(),
            raknet_ids: Vec::new(),
        }
    }

    fn send_raw(&self, data: &[u8]) {
        self.sock.send(data).unwrap();
    }

    fn recv_raw(&self) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; 65536];
        match self.sock.recv(&mut buf) {
            Ok(n) => {
                buf.truncate(n);
                Some(buf)
            }
            Err(_) => None,
        }
    }

    /// Send one connected payload as a reliable-ordered frame-set
    /// (reliability 3), or reliability 0 when `reliable` is false.
    fn send_connected(&mut self, payload: &[u8], reliable: bool) {
        let reliability: u8 = if reliable { 3 } else { 0 };
        let mut enc = Vec::new();
        enc.push(reliability << 5);
        enc.extend_from_slice(&((payload.len() * 8) as u16).to_be_bytes());
        if reliable {
            enc.extend_from_slice(&self.msg_index.to_le_bytes()[..3]);
            self.msg_index += 1;
            enc.extend_from_slice(&self.order_index.to_le_bytes()[..3]);
            self.order_index += 1;
            enc.push(0); // order channel
        }
        enc.extend_from_slice(payload);
        let mut dgram = vec![0x80];
        dgram.extend_from_slice(&self.seq.to_le_bytes()[..3]);
        self.seq += 1;
        dgram.extend_from_slice(&enc);
        self.send_raw(&dgram);
    }

    fn send_batch(&mut self, packets: &[Vec<u8>]) {
        let mut body = Vec::new();
        for p in packets {
            varuint(p.len() as u64, &mut body);
            body.extend_from_slice(p);
        }
        let mut payload = vec![0xFE];
        if self.client_compression {
            payload.push(0xFF); // stored
        }
        payload.extend_from_slice(&body);
        self.send_connected(&payload, true);
    }

    fn send_ack(&self, seq: u32) {
        let mut ack = vec![0xC0];
        ack.extend_from_slice(&1u16.to_be_bytes());
        ack.push(1);
        ack.extend_from_slice(&seq.to_le_bytes()[..3]);
        self.send_raw(&ack);
    }

    fn handle_payload(&mut self, payload: &[u8]) {
        let Some(&first) = payload.first() else { return };
        if first != 0xFE {
            self.raknet_ids.push(first);
            return;
        }
        let mut body: Vec<u8> = payload[1..].to_vec();
        if self.server_compression {
            let Some((&ctype, rest)) = body.split_first() else { return };
            body = match ctype {
                0x00 => {
                    let mut dec = flate2::read::DeflateDecoder::new(rest);
                    let mut out = Vec::new();
                    if dec.read_to_end(&mut out).is_err() {
                        return;
                    }
                    out
                }
                0xFF => rest.to_vec(),
                _ => return,
            };
        }
        let mut pos = 0usize;
        while pos < body.len() {
            let Some(len) = read_varuint(&body, &mut pos) else { break };
            let len = len as usize;
            if pos + len > body.len() {
                break;
            }
            let pkt = body[pos..pos + len].to_vec();
            pos += len;
            let mut p = 0usize;
            if let Some(id) = read_varuint(&pkt, &mut p) {
                let id = id & 0x3FF;
                if id == PK_NETWORK_SETTINGS {
                    // Subsequent server batches are compression-framed,
                    // and ours must be too.
                    self.server_compression = true;
                    self.client_compression = true;
                }
                self.packets.push((id, pkt, Instant::now()));
            }
        }
    }

    fn process_datagram(&mut self, data: &[u8]) {
        let Some(&first) = data.first() else { return };
        if first == 0xC0 || first == 0xA0 {
            return; // ACK/NACK
        }
        if first & 0x80 == 0 {
            return;
        }
        if data.len() < 4 {
            return;
        }
        let seq = data[1] as u32 | (data[2] as u32) << 8 | (data[3] as u32) << 16;
        self.send_ack(seq);
        let mut pos = 4usize;
        while pos < data.len() {
            let flags = data[pos];
            pos += 1;
            if pos + 2 > data.len() {
                break;
            }
            let len_bits = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            let reliability = flags >> 5;
            let has_split = flags & 0x10 != 0;
            if matches!(reliability, 2 | 3 | 4 | 6 | 7) {
                pos += 3; // message index
            }
            if matches!(reliability, 1 | 3 | 4 | 7) {
                pos += 4; // order index + channel
            }
            let mut split = None;
            if has_split {
                if pos + 10 > data.len() {
                    break;
                }
                let total = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap());
                let sid = u16::from_be_bytes(data[pos + 4..pos + 6].try_into().unwrap());
                let idx = u32::from_be_bytes(data[pos + 6..pos + 10].try_into().unwrap());
                pos += 10;
                split = Some((total, sid, idx));
            }
            let len = len_bits / 8;
            if pos + len > data.len() {
                break;
            }
            let part = data[pos..pos + len].to_vec();
            pos += len;
            match split {
                None => self.handle_payload(&part),
                Some((total, sid, idx)) => {
                    let entry = self.splits.entry(sid).or_insert_with(|| (total, HashMap::new()));
                    entry.1.insert(idx, part);
                    if entry.1.len() as u32 >= total {
                        let (_, parts) = self.splits.remove(&sid).unwrap();
                        let mut full = Vec::new();
                        for i in 0..total {
                            if let Some(p) = parts.get(&i) {
                                full.extend_from_slice(p);
                            }
                        }
                        self.handle_payload(&full);
                    }
                }
            }
        }
    }

    /// Pump datagrams until `pred` holds or the deadline passes.
    fn wait_until<F: Fn(&Client) -> bool>(&mut self, what: &str, pred: F) {
        self.wait_until_timeout(what, Duration::from_secs(30), pred)
    }

    fn wait_until_timeout<F: Fn(&Client) -> bool>(
        &mut self,
        what: &str,
        timeout: Duration,
        pred: F,
    ) {
        let deadline = Instant::now() + timeout;
        while !pred(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {}; packets seen: {:?}, raknet: {:?}",
                what,
                self.packets.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
                self.raknet_ids
            );
            if let Some(d) = self.recv_raw() {
                self.process_datagram(&d);
            }
        }
    }

    fn has_packet(&self, id: u64) -> bool {
        self.packets.iter().any(|(p, _, _)| *p == id)
    }

    /// Index + arrival instant of the first packet with this id.
    fn first_packet(&self, id: u64) -> Option<(usize, Instant)> {
        self.packets
            .iter()
            .position(|(p, _, _)| *p == id)
            .map(|i| (i, self.packets[i].2))
    }

    fn play_statuses(&self) -> Vec<i32> {
        self.packets
            .iter()
            .filter(|(id, _, _)| *id == PK_PLAY_STATUS)
            .filter_map(|(_, pkt, _)| {
                let mut pos = 0usize;
                read_varuint(pkt, &mut pos)?;
                let b: [u8; 4] = pkt.get(pos..pos + 4)?.try_into().ok()?;
                Some(i32::from_be_bytes(b))
            })
            .collect()
    }
}

fn recv_until(c: &Client, id: u8) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {:#04x}", id);
        if let Some(d) = c.recv_raw() {
            if d.first() == Some(&id) {
                return d;
            }
        }
    }
}


fn chat_command(line: &str) -> Vec<u8> {
    let mut payload = vec![1, 0];
    for field in ["TestPlayer", line, "", "", ""] {
        varuint(field.len() as u64, &mut payload);
        payload.extend_from_slice(field.as_bytes());
    }
    packet(PK_TEXT, &payload)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Option<i64> {
    let u = read_varuint(data, pos)?;
    Some(((u >> 1) as i64) ^ -((u & 1) as i64))
}

fn drain(c: &mut Client, dur: Duration) {
    let end = Instant::now() + dur;
    while Instant::now() < end {
        if let Some(d) = c.recv_raw() {
            c.process_datagram(&d);
        }
    }
}

fn report(c: &Client, label: &str, t0: Instant)
    -> (Vec<(u64, i64, u128)>, Vec<(i64, i64, u128)>)
{
    let mut hits = Vec::new();
    let mut events = Vec::new();
    println!("=== {label} ===");
    for (id, pkt, at) in &c.packets {
        let ms = at.duration_since(t0).as_millis();
        match *id {
            0x7B => {
                let mut p = 0usize;
                read_varuint(pkt, &mut p);
                let sound = read_varuint(pkt, &mut p).unwrap_or(999);
                let mut xyz = [0f32; 3];
                for v in &mut xyz {
                    *v = f32::from_le_bytes(pkt[p..p+4].try_into().unwrap());
                    p += 4;
                }
                let extra = read_varint(pkt, &mut p).unwrap_or(0);
                println!("  +{ms}ms LevelSoundEvent sound={sound} pos={xyz:?} extra={extra}");
                hits.push((sound, extra, ms));
            }
            0x19 => {
                let mut p = 0usize;
                read_varuint(pkt, &mut p);
                let event = read_varint(pkt, &mut p).unwrap_or(0);
                p += 12;
                let data = read_varint(pkt, &mut p).unwrap_or(0);
                println!("  +{ms}ms LevelEvent event={event} data={data}");
                events.push((event, data, ms));
            }
            0x15 => println!("  +{ms}ms UpdateBlock len={}", pkt.len()),
            _ => {}
        }
    }
    (hits, events)
}

#[test]
fn probe_block_sounds() {
    let mut config = Config::default();
    config.port = 0;
    config.view_distance = 4;
    config.join_chunk_budget = 9;
    config.world_type = "flat".into();
    config.mobai_engine = pocketrust::config::GenerationEngine::Java;
    config.mob_spawning_enabled = false;
    config.gamemode = 0; // survival
    config.op_all_players = true;
    config.data_dir = std::env::temp_dir().join(format!(
        "velors-block-sound-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config.data_dir);
    config.seed_specified = true;
    let handle = pocketrust::start_server(config).expect("server starts");
    let server = SocketAddr::from(([127, 0, 0, 1], handle.local_addr.port()));
    let mut c = Client::new(server);
    let guid: i64 = 0x1122_3344_5566_7788;
    let mut ocr1 = vec![0x05];
    ocr1.extend_from_slice(&MAGIC);
    ocr1.push(11);
    ocr1.resize(1464, 0);
    c.send_raw(&ocr1);
    recv_until(&c, 0x06);
    let mut ocr2 = vec![0x07];
    ocr2.extend_from_slice(&MAGIC);
    ocr2.push(4);
    for o in [127u8, 0, 0, 1] { ocr2.push(!o); }
    ocr2.extend_from_slice(&server.port().to_be_bytes());
    ocr2.extend_from_slice(&1492u16.to_be_bytes());
    ocr2.extend_from_slice(&guid.to_be_bytes());
    c.send_raw(&ocr2);
    recv_until(&c, 0x08);
    let mut conn_req = vec![0x09];
    conn_req.extend_from_slice(&guid.to_be_bytes());
    conn_req.extend_from_slice(&999i64.to_be_bytes());
    conn_req.push(0);
    c.send_connected(&conn_req, true);
    c.wait_until("connection accepted", |c| c.raknet_ids.contains(&0x10));
    let mut nic = vec![0x13];
    nic.push(4);
    for o in [127u8, 0, 0, 1] { nic.push(!o); }
    nic.extend_from_slice(&server.port().to_be_bytes());
    nic.extend_from_slice(&0u16.to_be_bytes());
    nic.extend_from_slice(&999i64.to_be_bytes());
    nic.extend_from_slice(&1000i64.to_be_bytes());
    c.send_connected(&nic, true);
    c.send_batch(&[packet(0xC1, &766u32.to_be_bytes())]);
    c.wait_until("NetworkSettings", |c| c.has_packet(PK_NETWORK_SETTINGS));
    std::thread::sleep(Duration::from_millis(100));
    let auth_claims = r#"{"xname":"TestPlayer","xid":"424242","leguuid":"12345678-1234-5678-1234-567812345678"}"#;
    let auth_jwt = format!("{}.{}.sig", b64url(br#"{"alg":"none"}"#), b64url(auth_claims.as_bytes()));
    let auth_json = format!(r#"{{"Token":"{}"}}"#, auth_jwt);
    let client_claims = r#"{"DeviceOS":7,"SkinId":"Standard_Custom","ArmSize":"wide"}"#;
    let client_jwt = format!("{}.{}.sig", b64url(br#"{"alg":"none"}"#), b64url(client_claims.as_bytes()));
    let mut blob = Vec::new();
    blob.extend_from_slice(&(auth_json.len() as u32).to_le_bytes());
    blob.extend_from_slice(auth_json.as_bytes());
    blob.extend_from_slice(&(client_jwt.len() as u32).to_le_bytes());
    blob.extend_from_slice(client_jwt.as_bytes());
    let mut login_payload = Vec::new();
    login_payload.extend_from_slice(&766u32.to_be_bytes());
    varuint(blob.len() as u64, &mut login_payload);
    login_payload.extend_from_slice(&blob);
    c.send_batch(&[packet(0x01, &login_payload)]);
    c.wait_until("ResourcePacksInfo", |c| c.has_packet(PK_RESOURCE_PACKS_INFO));
    c.send_batch(&[packet(0x08, &[3, 0, 0])]);
    c.wait_until("ResourcePackStack", |c| c.has_packet(PK_RESOURCE_PACK_STACK));
    c.send_batch(&[packet(0x08, &[4, 0, 0])]);
    c.wait_until("StartGame", |c| c.has_packet(PK_START_GAME));
    let mut radius = Vec::new();
    varuint(8, &mut radius);
    c.send_batch(&[packet(0x45, &radius)]);
    c.wait_until("spawn", |c| c.has_packet(PK_LEVEL_CHUNK) && c.play_statuses().contains(&3));
    c.send_batch(&[packet(0x71, &1u64.to_le_bytes())]);
    drain(&mut c, Duration::from_millis(500));

    // Spawn block from SetSpawnPosition.
    let idx = c.first_packet(PK_SET_SPAWN_POSITION).unwrap().0;
    let pkt = c.packets[idx].1.clone();
    let mut r = pocketrust::codec::Reader::new(&pkt[1..]);
    let _ = r.varint();
    let spawn = r.block_pos().unwrap();
    println!("spawn block: {spawn:?}");

    // Runtime id: parse StartGame? PlayerAction runtime is ignored
    // by handle_block_action path (addr-keyed); use 1.
    let families = ["stone", "dirt", "oak_log", "sand", "glass", "oak_leaves", "grass_block", "iron_block"];
    let mut extras: Vec<i64> = Vec::new();
    for (i, fam) in families.iter().enumerate() {
        let pos = (spawn.0 + 2, spawn.1 + 1, spawn.2 + (i as i32) - 3);
        c.send_batch(&[chat_command(&format!("/setblock {} {} {} {fam}", pos.0, pos.1, pos.2))]);
        drain(&mut c, Duration::from_millis(300));
        c.packets.clear();
        let t0 = Instant::now();
        // START_BREAK action 0, face 4 (west?) — face only packs particles.
        c.send_batch(&[pocketrust::packets::player_action_packet(1, 0, pos, 4)]);
        drain(&mut c, Duration::from_millis(1600));
        let (hits, events) = report(&c, &format!("survival dig {fam} at {pos:?}"), t0);
        let dig: Vec<_> = hits.iter().filter(|(s, _, _)| *s == 1).collect();
        assert!(!dig.is_empty(), "{fam}: no digging HIT sound; hits={hits:?} events={events:?}");
        assert!(dig[0].2 <= 600, "{fam}: first digging sound late at {}ms", dig[0].2);
        extras.push(dig[0].1);
        c.send_batch(&[pocketrust::packets::player_action_packet(1, 1, pos, 4)]); // abort
        drain(&mut c, Duration::from_millis(200));
    }

    // Each family carries its own block runtime in the
    // digging sound extra-data (its specific sound).
    let mut uniq = extras.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), extras.len(),
               "digging sound extra must differ per family: {extras:?}");

    // Creative instant break.
    c.send_batch(&[chat_command("/gamemode creative")]);
    drain(&mut c, Duration::from_millis(400));
    for (i, fam) in families.iter().enumerate() {
        let pos = (spawn.0 + 2, spawn.1 + 1, spawn.2 + (i as i32) - 3);
        c.send_batch(&[chat_command(&format!("/setblock {} {} {} {fam}", pos.0, pos.1, pos.2))]);
        drain(&mut c, Duration::from_millis(300));
        c.packets.clear();
        let t0 = Instant::now();
        c.send_batch(&[pocketrust::packets::player_action_packet(1, 0, pos, 4)]); // start
        drain(&mut c, Duration::from_millis(150));
        c.send_batch(&[pocketrust::packets::player_action_packet(1, 13, pos, 4)]); // creative destroy
        drain(&mut c, Duration::from_millis(600));
        let (_hits, events) = report(&c, &format!("creative break {fam}"), t0);
        assert!(events.iter().any(|(e, _, _)| *e == 2001),
                "{fam}: creative break must carry LevelEvent 2001 (break sound+particles); events={events:?}");
    }
    handle.shutdown();
}
