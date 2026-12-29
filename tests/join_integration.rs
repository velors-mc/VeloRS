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
const PK_DEATH_INFO: u64 = 0xBD;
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

#[test]
fn simulated_client_joins_and_receives_chunks() {
    let mut config = Config::default();
    config.port = 0; // ephemeral
    config.view_distance = 4;
    config.join_chunk_budget = 9;
    // Keep terrain and natural mobs out of the packet timing test.
    config.world_type = "flat".into();
    // In-process mob AI: the default bedrock engine needs the
    // external sidecar binary, which `cargo test` does not build.
    config.mobai_engine = pocketrust::config::GenerationEngine::Java;
    config.mob_spawning_enabled = false;
    config.gamemode = 1;
    config.op_all_players = true;
    // Isolate from the repo working tree (worlds/, players/, logs/)
    // and pin the seed so spawn terrain is deterministic.
    config.data_dir = std::env::temp_dir().join(format!(
        "velors-join-integration-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&config.data_dir);
    let pack = install_test_pack(&config.data_dir);
    config.seed_specified = true;
    let handle = pocketrust::start_server(config).expect("server starts");
    let server = SocketAddr::from(([127, 0, 0, 1], handle.local_addr.port()));
    let mut c = Client::new(server);
    let client_guid: i64 = 0x1122_3344_5566_7788;

    // 1. Offline ping -> pong 0x1C with MOTD naming protocol 766.
    let mut ping = vec![0x01];
    ping.extend_from_slice(&12345i64.to_be_bytes());
    ping.extend_from_slice(&MAGIC);
    ping.extend_from_slice(&client_guid.to_be_bytes());
    c.send_raw(&ping);
    let pong = recv_until(&c, 0x1C);
    let pong_text = String::from_utf8_lossy(&pong);
    assert!(pong_text.contains("MCPE;"), "pong: {}", pong_text);
    assert!(pong_text.contains(";766;1.21.50;"), "pong: {}", pong_text);

    // 2. OpenConnectionRequest1 (padded to MTU probe size).
    let mut ocr1 = vec![0x05];
    ocr1.extend_from_slice(&MAGIC);
    ocr1.push(11); // RakNet protocol
    ocr1.resize(1464, 0);
    c.send_raw(&ocr1);
    let reply1 = recv_until(&c, 0x06);
    assert_eq!(reply1[0], 0x06);

    // 3. OpenConnectionRequest2: magic + server address + MTU + GUID.
    let mut ocr2 = vec![0x07];
    ocr2.extend_from_slice(&MAGIC);
    // RakNet IPv4 address: version 4, inverted octets, BE port.
    ocr2.push(4);
    for octet in [127u8, 0, 0, 1] {
        ocr2.push(!octet);
    }
    ocr2.extend_from_slice(&server.port().to_be_bytes());
    ocr2.extend_from_slice(&1492u16.to_be_bytes());
    ocr2.extend_from_slice(&client_guid.to_be_bytes());
    c.send_raw(&ocr2);
    let reply2 = recv_until(&c, 0x08);
    assert_eq!(reply2[0], 0x08);

    // 4. RakNet ConnectionRequest (0x09) reliable-ordered, then
    //    NewIncomingConnection (0x13).
    let mut conn_req = vec![0x09];
    conn_req.extend_from_slice(&client_guid.to_be_bytes());
    conn_req.extend_from_slice(&999i64.to_be_bytes());
    conn_req.push(0); // security off
    c.send_connected(&conn_req, true);
    c.wait_until("connection accepted 0x10", |c| c.raknet_ids.contains(&0x10));

    let mut nic = vec![0x13];
    nic.push(4);
    for octet in [127u8, 0, 0, 1] {
        nic.push(!octet);
    }
    nic.extend_from_slice(&server.port().to_be_bytes());
    nic.extend_from_slice(&0u16.to_be_bytes()); // system addresses count-ish padding
    nic.extend_from_slice(&999i64.to_be_bytes()); // ping time
    nic.extend_from_slice(&1000i64.to_be_bytes()); // pong time
    c.send_connected(&nic, true);

    // 5. RequestNetworkSettings (protocol 766) -> NetworkSettings,
    //    after which compression framing turns on both ways.
    c.send_batch(&[packet(0xC1, &766u32.to_be_bytes())]);
    c.wait_until("NetworkSettings", |c| c.has_packet(PK_NETWORK_SETTINGS));
    // Give the session task a moment to apply the compression toggle
    // queued right behind the NetworkSettings batch.
    std::thread::sleep(Duration::from_millis(100));

    // 6. Login (offline JWT chain) -> PlayStatus 0 + ResourcePacksInfo.
    let auth_claims =
        r#"{"xname":"TestPlayer","xid":"424242","leguuid":"12345678-1234-5678-1234-567812345678"}"#;
    let auth_jwt = format!(
        "{}.{}.sig",
        b64url(br#"{"alg":"none"}"#),
        b64url(auth_claims.as_bytes())
    );
    // Real 1.21.50 clients send {"Token": jwt}, not {"chain": [...]}.
    // Regression: Rust only read "chain", so real players joined as
    // username "Player" with a fallback uuid.
    let auth_json = format!(r#"{{"Token":"{}"}}"#, auth_jwt);
    let client_claims = r#"{"DeviceOS":7,"SkinId":"Standard_Custom","ArmSize":"wide"}"#;
    let client_jwt = format!(
        "{}.{}.sig",
        b64url(br#"{"alg":"none"}"#),
        b64url(client_claims.as_bytes())
    );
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
    assert!(
        c.play_statuses().contains(&0),
        "login success PlayStatus, got {:?}",
        c.play_statuses()
    );

    download_test_pack(&mut c, &pack);
    // 7. Resource pack responses: 3 HAVE_ALL_PACKS -> stack,
    //    4 COMPLETED -> pre-spawn burst with StartGame.
    c.send_batch(&[packet(0x08, &[3, 0, 0])]);
    c.wait_until("ResourcePackStack", |c| c.has_packet(PK_RESOURCE_PACK_STACK));
    let stack = &c.packets[c.first_packet(0x07).unwrap().0].1;
    assert!(stack.windows(PACK_ID.len()).any(|w| w == PACK_ID.as_bytes()));
    assert_eq!(c.packets.iter().filter(|(id, _, _)| *id == 0x53).count(), 2);
    // Compare the remaining join sequence with the ordinary flow.
    c.packets.retain(|(id, _, _)| !matches!(*id, 0x52 | 0x53));
    c.send_batch(&[packet(0x08, &[4, 0, 0])]);
    c.wait_until("StartGame", |c| c.has_packet(PK_START_GAME));

    // 8. RequestChunkRadius (varint 4 -> zigzag 8) -> LevelChunk(s)
    //    and PLAYER_SPAWN PlayStatus (3).
    let mut radius_payload = Vec::new();
    varuint(8, &mut radius_payload);
    c.send_batch(&[packet(0x45, &radius_payload)]);
    c.wait_until("LevelChunk + PLAYER_SPAWN", |c| {
        c.has_packet(PK_LEVEL_CHUNK) && c.play_statuses().contains(&3)
    });

    // 8b. The player's own skin now follows StartGame.
    // The three remaining heavy packets must wait for spawn.
    let expected_prefix: [u64; 26] = [
        0x8F, // NetworkSettings
        0x02, // PlayStatus LOGIN_SUCCESS
        0x06, // ResourcePacksInfo
        0x07, // ResourcePackStack
        0x0B, // StartGame
        PK_PLAYER_LIST, // own skin
        0x77, // AvailableActorIdentifiers
        0x7A, // BiomeDefinitionList
        0x1D, // UpdateAttributes
        0xBB, // UpdateAbilities
        0xBC, // UpdateAdventureSettings
        0x27, // SetActorData
        0x31, 0x31, 0x31, // InventoryContent inv/armor/offhand
        0x32, 0x32, 0x32, 0x32, 0x32, // InventorySlot UI cursor + 2x2
        0x1F, // MobEquipment
        0x30, // PlayerHotbar
        0x0A, // SetTime
        0x2B, // SetSpawnPosition
        0x46, // ChunkRadiusUpdated
        0x79, // NetworkChunkPublisherUpdate
    ];
    let ids: Vec<u64> = c.packets.iter().map(|(id, _, _)| *id).collect();
    assert!(
        ids.len() >= 36,
        "expected prefix + 9 chunks + PLAYER_SPAWN, got {:?}",
        ids
    );
    assert_eq!(&ids[..26], &expected_prefix[..], "pre-spawn prefix");
    assert!(
        ids[26..35].iter().all(|id| *id == PK_LEVEL_CHUNK),
        "9 nearest chunks before PLAYER_SPAWN, got {:?}",
        &ids[26..36]
    );
    assert_eq!(ids[35], PK_PLAY_STATUS, "PLAYER_SPAWN after chunks");
    let world_spawn_block = read_world_spawn_block(&c);
    let spawn_at = c.packets[35].2;
    for heavy in HEAVY_JOIN {
        assert!(
            !ids[..=35].contains(&heavy),
            "heavy packet {:#04x} must not arrive before/at PLAYER_SPAWN; ids: {:?}",
            heavy,
            &ids[..=35]
        );
    }

    // 9. SetLocalPlayerAsInitialized should not break the session
    //    (own-skin PlayerList resend is suppressed while the heavy
    //    steps are pending, so it must not jump the queue either).
    c.send_batch(&[packet(0x71, &1u64.to_le_bytes())]);

    // 10. Heavy packets: scheduled +5/+10/+15 s after
    //     PLAYER_SPAWN, first-seen order exact, each at least 4 s
    //     after the previous one (no re-bursting). The wait/upper
    //     bounds are generous because a debug build on a loaded
    //     machine ticks slowly (observed: only 2 of 3 heavies in
    //     20 s while chunk generation saturated the tick); the
    //     lower bound is the actual black-screen regression guard.
    c.wait_until_timeout(
        "staggered heavy join packets",
        Duration::from_secs(60),
        |c| HEAVY_JOIN.iter().all(|id| c.has_packet(*id)),
    );
    let mut prev_at = spawn_at;
    let mut prev_id = PK_PLAY_STATUS;
    for heavy in HEAVY_JOIN {
        let (idx, at) = c
            .first_packet(heavy)
            .unwrap_or_else(|| panic!("heavy packet {:#04x} never arrived", heavy));
        assert!(
            idx > 35,
            "heavy packet {:#04x} at index {} (before PLAYER_SPAWN)",
            heavy,
            idx
        );
        assert!(
            at >= prev_at,
            "heavy packet {:#04x} arrived before {:#04x}; \
             staggered order must be AvailableCommands -> \
             CreativeContent -> CraftingData",
            heavy,
            prev_id
        );
        let gap = at.duration_since(prev_at);
        assert!(
            gap >= Duration::from_millis(4000),
            "heavy packet {:#04x} arrived only {:?} after {:#04x}; \
             staggered join must space them ~5 s apart",
            heavy,
            gap,
            prev_id
        );
        assert!(
            gap <= Duration::from_secs(25),
            "heavy packet {:#04x} arrived {:?} after {:#04x}; \
             staggered step stalled (expected ~5 s)",
            heavy,
            gap,
            prev_id
        );
        prev_at = at;
        prev_id = heavy;
    }
    // PlayerList (own skin) must carry the real username from the
    // Token JWT, not the fallback "Player".
    let (player_list_idx, _) = c.first_packet(PK_PLAYER_LIST).unwrap();
    let player_list = &c.packets[player_list_idx].1;
    assert!(
        player_list.windows(10).any(|w| w == b"TestPlayer"),
        "PlayerList carries Token username"
    );

    // 11. Chat after the staggered join still gets processed and
    //     echoed back as a Text packet (0x09) containing the
    //     message (the join Text alone must not satisfy this).
    let mut text_payload = vec![1u8]; // type chat
    text_payload.push(0); // needs translation
    // source name string
    varuint("TestPlayer".len() as u64, &mut text_payload);
    text_payload.extend_from_slice(b"TestPlayer");
    varuint("hello".len() as u64, &mut text_payload);
    text_payload.extend_from_slice(b"hello");
    varuint(0, &mut text_payload); // xuid
    varuint(0, &mut text_payload); // platform chat id
    text_payload.push(0); // filtered message present flag-ish
    c.send_batch(&[packet(0x09, &text_payload)]);
    c.wait_until("chat echo Text packet", |c| {
        c.packets.iter().any(|(id, pkt, _)| {
            *id == 0x09 && pkt.windows(5).any(|w| w == b"hello")
        })
    });

    check_item_use(&mut c);
    check_command_feedback(&mut c);
    check_spawn_radius(&mut c, world_spawn_block);
    check_death_messages(&mut c);
    handle.shutdown();
}

fn chat_command(line: &str) -> Vec<u8> {
    let mut payload = vec![1, 0];
    for field in ["TestPlayer", line, "", "", ""] {
        varuint(field.len() as u64, &mut payload);
        payload.extend_from_slice(field.as_bytes());
    }
    packet(PK_TEXT, &payload)
}

fn give(item: &str) -> Vec<u8> {
    let line = format!("/give TestPlayer {item} 1");
    let mut payload = vec![1, 0];
    for field in ["TestPlayer", &line, "", "", ""] {
        varuint(field.len() as u64, &mut payload);
        payload.extend_from_slice(field.as_bytes());
    }
    packet(0x09, &payload)
}

fn click_air(slot: u8, trigger: u8) -> Vec<u8> {
    // No legacy request or inventory actions. The server owns
    // the held item, so use an empty item wrapper on the wire.
    let mut payload = vec![0, 2, 0, 1, trigger, 0, 0, 0, 1, slot * 2, 0];
    payload.extend_from_slice(&[0; 26]); // positions, runtime, prediction
    packet(0x1e, &payload)
}

fn release(slot: u8) -> Vec<u8> {
    let mut payload = vec![0, 4, 0, 0, slot * 2, 0];
    payload.extend_from_slice(&[0; 12]); // head position
    packet(0x1e, &payload)
}

fn check_item_use(c: &mut Client) {
    use pocketrust::packets::{completed_using_item_packet, ItemStack};
    let shot = completed_using_item_packet(
        ItemStack::new("minecraft:crossbow", 1, 0).numeric_id(), 5);
    c.packets.clear();
    c.send_batch(&[give("crossbow"), give("apple")]);
    c.wait_until("both give replies", |c|
        c.packets.iter().filter(|(id, _, _)| *id == 9).count() >= 2);
    for _ in 0..2 {
        c.packets.clear();
        c.send_batch(&[click_air(0, 1)]);
        // Wait for CHARGED_ITEM instead of guessing the server TPS.
        c.wait_until("crossbow charged", |c|
            c.packets.iter().any(|(id, p, _)| {
                let mut pos = 1;
                *id == 0x1b && read_varuint(p, &mut pos).is_some()
                    && p.get(pos) == Some(&74)
            }));
        c.send_batch(&[release(0), click_air(0, 2), release(0),
                        packet(0x21, &[6, 0])]);
        c.wait_until("arrow and inventory after shooting", |c|
            c.has_packet(0x0d) && c.has_packet(0x2e));
        assert_eq!(c.packets.iter().filter(|(_, p, _)| p == &shot).count(), 1);
        assert_eq!(c.packets.iter().filter(|(id, _, _)| *id == 0x0d).count(), 1);
        let window = c.packets[c.first_packet(0x2e).unwrap().0].1[1];
        c.send_batch(&[packet(0x2f, &[window, 0xff, 0])]);
        c.wait_until("close inventory", |c| c.has_packet(0x2f));
    }

    // Interrupt a draw with a slot switch. A late release from
    // slot zero must neither shoot nor stop the apple in slot one.
    c.packets.clear();
    c.send_batch(&[click_air(0, 1), packet(0x30, &[1, 0, 1]),
                    click_air(1, 1), release(0)]);
    c.wait_until("apple eating sound after switching slots", |c|
        c.packets.iter().any(|(id, p, _)| *id == 0x56
            && p.windows(10).any(|w| w == b"random.eat")));
    let eaten = completed_using_item_packet(
        ItemStack::new("minecraft:apple", 1, 0).numeric_id(), 1);
    c.wait_until("apple finished", |c| c.packets.iter().any(|(_, p, _)| p == &eaten));
    assert!(!c.has_packet(0x0d), "slot change fired a stale arrow");
}

fn read_string(data: &[u8], pos: &mut usize) -> Option<String> {
    let len = read_varuint(data, pos)? as usize;
    let end = pos.checked_add(len)?;
    let text = std::str::from_utf8(data.get(*pos..end)?).ok()?.to_string();
    *pos = end;
    Some(text)
}

/// Decode the message of a server Text packet (system type 6 or
/// chat type 1; source is present only for 1/7/8).
fn decode_text_message(pkt: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    if read_varuint(pkt, &mut pos)? != PK_TEXT {
        return None;
    }
    let text_type = *pkt.get(pos)?;
    pos += 1;
    pos += 1; // needs_translation bool
    if matches!(text_type, 1 | 7 | 8) {
        let _source = read_string(pkt, &mut pos)?;
    }
    read_string(pkt, &mut pos)
}

fn decoded_texts(c: &Client) -> Vec<String> {
    c.packets
        .iter()
        .filter(|(id, _, _)| *id == PK_TEXT)
        .filter_map(|(_, pkt, _)| decode_text_message(pkt))
        .collect()
}

fn command_request(line: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    varuint(line.len() as u64, &mut payload);
    payload.extend_from_slice(line.as_bytes());
    // CommandOrigin: Player (0), 16-byte uuid, request id.
    varuint(0, &mut payload);
    payload.extend_from_slice(&[0x11; 16]);
    varuint(6, &mut payload);
    payload.extend_from_slice(b"req-01");
    payload.push(0); // internal bool
    varuint(0, &mut payload); // version varint32
    packet(PK_COMMAND_REQUEST, &payload)
}

#[derive(Debug)]
struct ParsedCommandOutput {
    success_count: u64,
    messages: Vec<(bool, String)>,
}

fn parse_command_output(pkt: &[u8]) -> Option<ParsedCommandOutput> {
    let mut pos = 0usize;
    if read_varuint(pkt, &mut pos)? != PK_COMMAND_OUTPUT {
        return None;
    }
    // Player CommandOrigin: kind 0, uuid, request id (our request).
    let origin = read_varuint(pkt, &mut pos)?;
    if origin != 0 {
        return None;
    }
    pos = pos.checked_add(16)?;
    if pos > pkt.len() {
        return None;
    }
    let _request_id = read_string(pkt, &mut pos)?;
    let output_type = *pkt.get(pos)?;
    pos += 1;
    if output_type != 3 {
        return None;
    }
    let success_count = read_varuint(pkt, &mut pos)?;
    let count = read_varuint(pkt, &mut pos)? as usize;
    let mut messages = Vec::with_capacity(count);
    for _ in 0..count {
        let ok = *pkt.get(pos)? != 0;
        pos += 1;
        let text = read_string(pkt, &mut pos)?;
        let params = read_varuint(pkt, &mut pos)?;
        for _ in 0..params {
            let _param = read_string(pkt, &mut pos)?;
        }
        messages.push((ok, text));
    }
    Some(ParsedCommandOutput { success_count, messages })
}

fn last_command_output(c: &Client) -> Option<ParsedCommandOutput> {
    c.packets
        .iter()
        .rev()
        .filter(|(id, _, _)| *id == PK_COMMAND_OUTPUT)
        .find_map(|(_, pkt, _)| parse_command_output(pkt))
}

/// Keep pumping the socket for a short grace period so a negative
/// assertion sees any trailing packet sent just after the positive
/// packet it waited for.
fn drain_for(c: &mut Client, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if let Some(d) = c.recv_raw() {
            c.process_datagram(&d);
        }
    }
}

fn check_command_feedback(c: &mut Client) {
    // Baseline with sendcommandfeedback=true: chat command
    // success feedback reaches the sender.
    c.packets.clear();
    c.send_batch(&[chat_command("/time set noon")]);
    c.wait_until("time feedback with feedback enabled", |c| {
        decoded_texts(c)
            .iter()
            .any(|m| m.contains("Set the time to"))
    });

    // Turning the rule off updates the gamerule (GameRulesChanged
    // broadcast still goes out) but suppresses the sender's own
    // success feedback because the new value is already false.
    c.packets.clear();
    c.send_batch(&[chat_command("/gamerule sendcommandfeedback false")]);
    c.wait_until("gamerule changed packet for feedback off", |c| {
        c.has_packet(PK_GAME_RULES_CHANGED)
    });
    drain_for(c, Duration::from_millis(300));
    let texts = decoded_texts(c);
    assert!(
        !texts.iter().any(|m| m.contains("Game rule")),
        "gamerule-off confirmation leaked while feedback disabled: {texts:?}"
    );

    // A successful chat command still applies its effect (SetTime
    // broadcast) but sends no success feedback Text.
    c.packets.clear();
    c.send_batch(&[chat_command("/time set day")]);
    c.wait_until("effect still applies with feedback off", |c| {
        c.has_packet(PK_SET_TIME)
    });
    drain_for(c, Duration::from_millis(300));
    let texts = decoded_texts(c);
    assert!(
        !texts.iter().any(|m| m.contains("Set the time to")),
        "success feedback leaked while sendcommandfeedback=false: {texts:?}"
    );

    // /say stays a broadcast effect, not gated by the rule.
    c.packets.clear();
    c.send_batch(&[chat_command("/say still-broadcasts")]);
    c.wait_until("say broadcast while feedback off", |c| {
        decoded_texts(c)
            .iter()
            .any(|m| m.contains("still-broadcasts"))
    });

    // Command errors stay visible so failures never go silent.
    c.packets.clear();
    c.send_batch(&[chat_command("/gamerule sendcommandfeedback banana")]);
    c.wait_until("error feedback while feedback off", |c| {
        decoded_texts(c)
            .iter()
            .any(|m| m.contains("Invalid value for sendcommandfeedback"))
    });

    // CommandRequest path: the CommandOutput packet must still be
    // sent to complete the request, with success_count=1 and zero
    // filtered messages, while the SetTime effect still applies.
    c.packets.clear();
    c.send_batch(&[command_request("/time set noon")]);
    c.wait_until("filtered CommandOutput and time effect", |c| {
        c.has_packet(PK_SET_TIME) && c.has_packet(PK_COMMAND_OUTPUT)
    });
    let out = last_command_output(c).expect("CommandOutput decodes");
    assert_eq!(out.success_count, 1, "filtered output: {out:?}");
    assert!(
        out.messages.is_empty(),
        "filtered CommandOutput still carries feedback: {out:?}"
    );

    // Re-enable: the new value is true before feedback is filtered,
    // so the confirmation shows again and normal feedback returns.
    c.packets.clear();
    c.send_batch(&[chat_command("/gamerule sendcommandfeedback true")]);
    c.wait_until("gamerules changed true and confirmation", |c| {
        c.has_packet(PK_GAME_RULES_CHANGED)
            && decoded_texts(c)
                .iter()
                .any(|m| m.contains("Game rule sendcommandfeedback has been updated to true"))
    });

    c.packets.clear();
    c.send_batch(&[chat_command("/time set day")]);
    c.wait_until("time feedback restored", |c| {
        decoded_texts(c)
            .iter()
            .any(|m| m.contains("Set the time to"))
    });

    // CommandRequest path with feedback enabled carries the success
    // message in CommandOutput again.
    c.packets.clear();
    c.send_batch(&[command_request("/time set noon")]);
    c.wait_until("unfiltered CommandOutput", |c| c.has_packet(PK_COMMAND_OUTPUT));
    let out = last_command_output(c).expect("CommandOutput decodes");
    assert_eq!(out.success_count, 1, "unfiltered output: {out:?}");
    assert_eq!(out.messages.len(), 1, "unfiltered output: {out:?}");
    assert!(out.messages[0].0, "unfiltered output: {out:?}");
    assert!(
        out.messages[0].1.contains("Set the time to"),
        "unfiltered output text: {out:?}"
    );
}

const PACK_ID: &str = "78a12982-b330-47da-9675-7bf59132d24a";

fn install_test_pack(root: &std::path::Path) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored);
    zip.start_file("manifest.json", options).unwrap();
    let manifest = serde_json::json!({
        "format_version": 2,
        "header": {
            "name": "Loopback", "description": "Optional",
            "uuid": PACK_ID, "version": [1, 2, 3],
            "min_engine_version": [1, 21, 50]
        },
        "modules": [{
            "uuid": "8a505e57-e137-4951-9ab5-a76f4c88415a",
            "type": "resources", "version": [1, 2, 3]
        }]
    });
    zip.write_all(manifest.to_string().as_bytes()).unwrap();
    zip.start_file("texts/test.lang", options).unwrap();
    zip.write_all(&vec![b'x'; 40_000]).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let dir = root.join("resource_packs/served");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("server.mcpack"), &bytes).unwrap();
    bytes
}

fn download_test_pack(c: &mut Client, expected: &[u8]) {
    use pocketrust::codec::{Reader, Writer};
    use pocketrust::packets::uuid_to_string;
    use sha2::{Digest, Sha256};

    let info = &c.packets[c.first_packet(0x06).unwrap().0].1;
    let mut r = Reader::new(&info[1..]);
    assert_eq!(r.bytes(3), Some(&[0u8; 3][..]));
    assert_eq!(r.uuid(), Some([0; 16]));
    assert_eq!(r.string().as_deref(), Some(""));
    assert_eq!(r.le16(), Some(1));
    assert_eq!(uuid_to_string(&r.uuid().unwrap()), PACK_ID);
    assert_eq!(r.string().as_deref(), Some("1.2.3"));
    assert_eq!(r.le64(), Some(expected.len() as u64));

    let mut send = Writer::new();
    send.u8(2).le16(1).string(&format!("{PACK_ID}_1.2.3"));
    c.send_batch(&[packet(0x08, &send.finish())]);
    c.wait_until("ResourcePackDataInfo", |c| c.has_packet(0x52));
    let data = &c.packets[c.first_packet(0x52).unwrap().0].1;
    let mut r = Reader::new(&data[1..]);
    assert_eq!(r.string().as_deref(), Some(PACK_ID));
    let size = r.le32().unwrap() as usize;
    let count = r.le32().unwrap();
    assert_eq!(count, 2);
    assert_eq!(r.le64(), Some(expected.len() as u64));
    assert_eq!(r.bytes32().unwrap(), &Sha256::digest(expected)[..]);
    assert_eq!(r.bool(), Some(false));
    assert_eq!(r.u8(), Some(6));
    assert_eq!(r.remaining(), 0);

    let request = |id: &str, index| {
        let mut w = Writer::new();
        w.string(id).le32(index);
        packet(0x54, &w.finish())
    };
    c.send_batch(&[request("unknown", 0), request(PACK_ID, 1)]);
    let mut bytes = Vec::new();
    for index in 0..count {
        c.send_batch(&[request(PACK_ID, index)]);
        c.wait_until("ResourcePackChunkData", |c|
            c.packets.iter().filter(|(id, _, _)| *id == 0x53).count() > index as usize);
        let chunk = &c.packets.iter().filter(|(id, _, _)| *id == 0x53)
            .nth(index as usize).unwrap().1;
        let mut r = Reader::new(&chunk[1..]);
        assert_eq!(r.string().as_deref(), Some(PACK_ID));
        assert_eq!(r.le32(), Some(index));
        assert_eq!(r.le64(), Some(bytes.len() as u64));
        bytes.extend_from_slice(r.bytes32_bounded(size).unwrap());
        assert_eq!(r.remaining(), 0);
    }
    assert_eq!(bytes, expected);
    c.send_batch(&[request(PACK_ID, 1)]); // duplicate
}

fn read_world_spawn_block(c: &Client) -> (i32, i32, i32) {
    use pocketrust::codec::Reader;
    let idx = c
        .first_packet(PK_SET_SPAWN_POSITION)
        .expect("SetSpawnPosition during join")
        .0;
    let pkt = &c.packets[idx].1;
    let mut r = Reader::new(&pkt[1..]);
    assert_eq!(r.varint(), Some(1), "spawn position type");
    r.block_pos().expect("spawn block pos")
}

fn le_f32_at(data: &[u8], pos: &mut usize) -> Option<f32> {
    let end = pos.checked_add(4)?;
    let bytes: [u8; 4] = data.get(*pos..end)?.try_into().ok()?;
    *pos = end;
    Some(f32::from_le_bytes(bytes))
}

/// Parse server Respawn packet: vec3 + state byte + runtime varuint.
fn respawn_state_pos(pkt: &[u8])
    -> Option<(u8, (f32, f32, f32))>
{
    let mut pos = 0usize;
    if read_varuint(pkt, &mut pos)? != PK_RESPAWN {
        return None;
    }
    let x = le_f32_at(pkt, &mut pos)?;
    let y = le_f32_at(pkt, &mut pos)?;
    let z = le_f32_at(pkt, &mut pos)?;
    let state = *pkt.get(pos)?;
    Some((state, (x, y, z)))
}

/// Parse server MovePlayer packet and return feet position (the
/// wire camera position is feet + EYE_HEIGHT).
fn move_player_feet(pkt: &[u8]) -> Option<(f32, f32, f32)> {
    let mut pos = 0usize;
    if read_varuint(pkt, &mut pos)? != PK_MOVE_PLAYER {
        return None;
    }
    let _runtime = read_varuint(pkt, &mut pos)?;
    let x = le_f32_at(pkt, &mut pos)?;
    let y = le_f32_at(pkt, &mut pos)?;
    let z = le_f32_at(pkt, &mut pos)?;
    Some((x, y - pocketrust::packets::EYE_HEIGHT, z))
}

fn server_texts(c: &Client) -> Vec<String> {
    c.packets
        .iter()
        .filter(|(id, _, _)| *id == PK_TEXT)
        .filter_map(|(_, pkt, _)| {
            pocketrust::packets::parse_text(&pkt[1..])
                .ok()
                .map(|text| text.message)
        })
        .collect()
}

/// Kill the player, answer the real death-screen handshake
/// (PlayerAction respawn -> state 1 -> Respawn state 2) and
/// return the respawn target sent in state 1 after asserting
/// the final teleport matches it (state1/state2 consistency).
fn respawn_once(c: &mut Client) -> (f32, f32, f32) {
    use pocketrust::packets::{
        player_action_packet, respawn_raw,
    };
    c.packets.clear();
    c.send_batch(&[chat_command("/kill TestPlayer")]);
    c.wait_until("death Respawn state 0", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            matches!(respawn_state_pos(pkt), Some((0, _)))
        })
    });

    c.packets.clear();
    c.send_batch(&[player_action_packet(0, 7, (0, 0, 0), 0)]);
    c.wait_until("Respawn state 1 target", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            matches!(respawn_state_pos(pkt), Some((1, _)))
        })
    });
    let state1 = c
        .packets
        .iter()
        .find_map(|(_, pkt, _)| match respawn_state_pos(pkt) {
            Some((1, pos)) => Some(pos),
            _ => None,
        })
        .expect("state 1 position");

    c.packets.clear();
    c.send_batch(&[respawn_raw(state1, 2, 0)]);
    c.wait_until("respawn teleport MovePlayer", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            move_player_feet(pkt).is_some()
        })
    });
    let teleported = c
        .packets
        .iter()
        .find_map(|(_, pkt, _)| move_player_feet(pkt))
        .expect("teleport MovePlayer position");
    assert!(
        (teleported.0 - state1.0).abs() < 1e-3
            && (teleported.1 - state1.1).abs() < 1e-3
            && (teleported.2 - state1.2).abs() < 1e-3,
        "state 1 target {state1:?} must equal final respawn \
         teleport {teleported:?}"
    );
    state1
}

fn set_spawnradius(c: &mut Client, value: i32) {
    c.packets.clear();
    c.send_batch(&[chat_command(&format!(
        "/gamerule spawnradius {value}"
    ))]);
    let expected = format!(
        "Game rule spawnradius has been updated to {value}");
    c.wait_until("gamerule spawnradius feedback", |c| {
        server_texts(c)
            .iter()
            .any(|msg| msg.contains(&expected))
    });
}

fn check_spawn_radius(
    c: &mut Client, spawn: (i32, i32, i32),
) {
    let (wx, wy, wz) = spawn;

    // Radius 0: respawn stays on the exact lifted world spawn
    // column, never scattered.
    set_spawnradius(c, 0);
    let exact = respawn_once(c);
    assert_eq!(
        exact.0.floor() as i32, wx,
        "spawnradius 0 must keep world spawn x: {exact:?}"
    );
    assert_eq!(
        exact.1.floor() as i32, wy,
        "spawnradius 0 must keep world spawn y: {exact:?}"
    );
    assert_eq!(
        exact.2.floor() as i32, wz,
        "spawnradius 0 must keep world spawn z: {exact:?}"
    );

    // Live gamerule update to 5: every respawn lands on a
    // block centre inside the floor(world spawn) +/- 5 square,
    // and repeated deaths actually scatter off the centre.
    set_spawnradius(c, 5);
    let mut seen = Vec::new();
    let mut moved = false;
    for _ in 0..6 {
        let pos = respawn_once(c);
        let bx = pos.0.floor() as i32;
        let by = pos.1.floor() as i32;
        let bz = pos.2.floor() as i32;
        assert!(
            (bx - wx).abs() <= 5 && (bz - wz).abs() <= 5,
            "scatter {pos:?} outside world spawn {spawn:?} +/- 5"
        );
        assert_eq!(by, wy, "flat-world scatter keeps surface y");
        assert!(
            (pos.0 - (bx as f32 + 0.5)).abs() < 1e-4
                && (pos.2 - (bz as f32 + 0.5)).abs() < 1e-4,
            "scatter must be a block centre: {pos:?}"
        );
        if (bx, bz) != (wx, wz) {
            moved = true;
        }
        seen.push((bx, bz));
    }
    assert!(
        moved,
        "spawnradius 5 never scattered off the spawn column: \
         {seen:?}"
    );

    // A player spawnpoint (/spawnpoint) stays exact under
    // spawnradius 5: scatter applies only to world spawn.
    let (sx, sy, sz) = (wx + 2, wy, wz - 3);
    c.packets.clear();
    c.send_batch(&[chat_command(&format!(
        "/spawnpoint TestPlayer {sx} {sy} {sz}"
    ))]);
    c.wait_until("spawnpoint set feedback", |c| {
        server_texts(c)
            .iter()
            .any(|msg| msg.contains("spawn point"))
    });
    let fixed = respawn_once(c);
    assert!(
        (fixed.0 - sx as f32).abs() < 1e-3
            && (fixed.1 - sy as f32).abs() < 1e-3
            && (fixed.2 - sz as f32).abs() < 1e-3,
        "spawnpoint respawn must stay exact at \
         ({sx}, {sy}, {sz}), got {fixed:?}"
    );
}

/// Death-cause wire check (protocol 766): every lethal cause
/// must reach the victim as a DeathInfo translation key +
/// parameters (death screen) and everyone as a type-2
/// translation Text with the same key/parameters (chat), never
/// a plain "name died (cause)" string.
fn death_case(c: &mut Client, command: &str, key: &str,
              params: &[&str]) {
    use pocketrust::packets::{player_action_packet, respawn_raw};
    c.packets.clear();
    c.send_batch(&[chat_command(command)]);
    c.wait_until("death Respawn state 0", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            matches!(respawn_state_pos(pkt), Some((0, _)))
        })
    });
    drain_for(c, Duration::from_millis(300));
    let expected: Vec<String> =
        params.iter().map(|p| p.to_string()).collect();
    // Death screen: DeathInfo(key, params).
    let death_info: Vec<(String, Vec<String>)> = c.packets.iter()
        .filter(|(id, _, _)| *id == PK_DEATH_INFO)
        .filter_map(|(_, pkt, _)| {
            let mut pos = 0usize;
            if read_varuint(pkt, &mut pos)? != PK_DEATH_INFO {
                return None;
            }
            let cause = read_string(pkt, &mut pos)?;
            let count = read_varuint(pkt, &mut pos)? as usize;
            let mut messages = Vec::new();
            for _ in 0..count {
                messages.push(read_string(pkt, &mut pos)?);
            }
            Some((cause, messages))
        })
        .collect();
    assert_eq!(
        death_info,
        vec![(key.to_string(), expected.clone())],
        "{command}: DeathInfo must carry the vanilla key/params; \
         texts: {:?}",
        decoded_texts(c)
    );
    // Chat: one translation Text (type 2) with same key/params.
    let translations: Vec<(String, Vec<String>)> = c.packets.iter()
        .filter(|(id, _, _)| *id == PK_TEXT)
        .filter_map(|(_, pkt, _)| {
            let mut pos = 0usize;
            if read_varuint(pkt, &mut pos)? != PK_TEXT {
                return None;
            }
            let text = pocketrust::packets::parse_text(&pkt[pos..])
                .ok()?;
            (text.text_type == 2)
                .then_some((text.message, text.parameters))
        })
        .collect();
    assert_eq!(
        translations,
        vec![(key.to_string(), expected)],
        "{command}: chat death message must be the vanilla \
         translation; texts: {:?}",
        decoded_texts(c)
    );
    // Complete the respawn handshake for the next case.
    c.packets.clear();
    c.send_batch(&[player_action_packet(0, 7, (0, 0, 0), 0)]);
    c.wait_until("Respawn state 1 target", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            matches!(respawn_state_pos(pkt), Some((1, _)))
        })
    });
    let state1 = c.packets.iter()
        .find_map(|(_, pkt, _)| match respawn_state_pos(pkt) {
            Some((1, pos)) => Some(pos),
            _ => None,
        })
        .expect("state 1 position");
    c.packets.clear();
    c.send_batch(&[respawn_raw(state1, 2, 0)]);
    c.wait_until("respawn teleport MovePlayer", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            move_player_feet(pkt).is_some()
        })
    });
    drain_for(c, Duration::from_millis(200));
}

fn check_death_messages(c: &mut Client) {
    c.packets.clear();
    c.send_batch(&[chat_command("/gamemode survival TestPlayer")]);
    drain_for(c, Duration::from_millis(500));
    // (command, vanilla translation key, parameters)
    let cases: &[(&str, &str, &[&str])] = &[
        ("/damage TestPlayer 100 fall",
         "death.fell.accident.generic", &["TestPlayer"]),
        ("/damage TestPlayer 100 drowning",
         "death.attack.drown", &["TestPlayer"]),
        ("/damage TestPlayer 100 fire",
         "death.attack.inFire", &["TestPlayer"]),
        ("/damage TestPlayer 100 fire_tick",
         "death.attack.onFire", &["TestPlayer"]),
        ("/damage TestPlayer 100 lava",
         "death.attack.lava", &["TestPlayer"]),
        ("/damage TestPlayer 100 suffocation",
         "death.attack.inWall", &["TestPlayer"]),
        ("/damage TestPlayer 100 void",
         "death.attack.outOfWorld", &["TestPlayer"]),
        ("/damage TestPlayer 100 block_explosion",
         "death.attack.explosion", &["TestPlayer"]),
        ("/damage TestPlayer 100 projectile",
         "death.attack.mob", &["TestPlayer", "Arrow"]),
        ("/damage TestPlayer 100 contact",
         "death.attack.cactus", &["TestPlayer"]),
        ("/damage TestPlayer 100 starve",
         "death.attack.starve", &["TestPlayer"]),
        ("/damage TestPlayer 100 wither",
         "death.attack.wither", &["TestPlayer"]),
        ("/damage TestPlayer 100 magic",
         "death.attack.magic", &["TestPlayer"]),
        ("/damage TestPlayer 100 freezing",
         "death.attack.freeze", &["TestPlayer"]),
        ("/damage TestPlayer 100 magma",
         "death.attack.magma", &["TestPlayer"]),
        ("/damage TestPlayer 100 fireworks",
         "death.attack.fireworks", &["TestPlayer"]),
        ("/damage TestPlayer 100 lightning",
         "death.attack.lightningBolt", &["TestPlayer"]),
        ("/damage TestPlayer 100 anvil",
         "death.attack.anvil", &["TestPlayer"]),
        ("/damage TestPlayer 100 falling_block",
         "death.attack.fallingBlock", &["TestPlayer"]),
        ("/damage TestPlayer 100 fly_into_wall",
         "death.attack.flyIntoWall", &["TestPlayer"]),
        ("/damage TestPlayer 100 sonic_boom",
         "death.attack.sonicBoom", &["TestPlayer"]),
        ("/damage TestPlayer 100 stalactite",
         "death.attack.stalactite", &["TestPlayer"]),
        ("/damage TestPlayer 100 stalagmite",
         "death.attack.stalagmite", &["TestPlayer"]),
        ("/damage TestPlayer 100 none",
         "death.attack.generic", &["TestPlayer"]),
        ("/kill TestPlayer",
         "death.attack.generic", &["TestPlayer"]),
    ];
    for (command, key, params) in cases {
        death_case(c, command, key, params);
    }
    // showdeathmessages off: chat stays silent, the death
    // screen still gets its DeathInfo.
    c.packets.clear();
    c.send_batch(&[chat_command(
        "/gamerule showdeathmessages false")]);
    drain_for(c, Duration::from_millis(500));
    c.packets.clear();
    c.send_batch(&[chat_command("/damage TestPlayer 100 lava")]);
    c.wait_until("death Respawn state 0 (rule off)", |c| {
        c.packets.iter().any(|(_, pkt, _)| {
            matches!(respawn_state_pos(pkt), Some((0, _)))
        })
    });
    drain_for(c, Duration::from_millis(300));
    assert!(
        c.has_packet(PK_DEATH_INFO),
        "death screen DeathInfo must arrive with the rule off"
    );
    assert!(
        !decoded_texts(c).iter().any(|m| {
            m.contains("death.attack") || m.contains("died")
        }),
        "chat death message leaked with showdeathmessages=false: \
         {:?}",
        decoded_texts(c)
    );
}
