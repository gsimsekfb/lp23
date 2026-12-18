//! LEZ Program Registry actor message handler.

use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, SyncMessage},
};
use registry_core::{
    limits::TS_WINDOW_MS,
    seeds::{dep_seed, slot_seed, tp_seed},
    BuildConfig, Entry, Fields, Internal, Kind, Message, RegistryState, SlotState,
};

/// Top-level dispatcher used by the guest entrypoint: routes internal program hops
/// separately from external `Message` calls.
#[must_use]
pub fn handle_raw(input: &ReceiveInput) -> Response {
    if input.from_own_program() {
        let internal: Internal =
            borsh::from_slice(&input.message).expect("internal message must decode");
        handle_internal(input, internal)
    } else {
        let msg: Message = borsh::from_slice(&input.message).expect("message must decode");
        handle_message(input, msg)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_fields(
    name: String,
    version: String,
    author_name: String,
    description: String,
    tags: Vec<String>,
    idl_cid: String,
    idl_sha256: [u8; 32],
    code_cid: String,
    source_url: String,
    commit: String,
    docker_tag: String,
    manifest_path: String,
    bin_name: String,
    claimed_image_id: [u8; 32],
) -> Fields {
    let fields = Fields {
        name,
        version,
        author_name,
        description,
        tags,
        idl_cid,
        idl_sha256,
        code_cid,
        source_url,
        commit,
        build: BuildConfig {
            docker_tag,
            manifest_path,
            bin_name,
        },
        claimed_image_id,
    };
    fields.validate().expect("invalid entry fields");
    fields
}

/// Handles external root calls (`Message::Register`, `Message::Update`).
#[must_use]
pub fn handle_message(input: &ReceiveInput, message: Message) -> Response {
    assert!(
        input.is_authorized() && input.from.is_none(),
        "must be an authorized root call"
    );
    let signer = input.receiver.account_id;
    let prog = input.receiver.program_account_id;

    match message {
        Message::Register {
            program_id,
            slot,
            ts,
            name,
            version,
            author_name,
            description,
            tags,
            idl_cid,
            idl_sha256,
            code_cid,
            source_url,
            commit,
            docker_tag,
            manifest_path,
            bin_name,
            claimed_image_id,
        } => {
            let fields = build_fields(
                name,
                version,
                author_name,
                description,
                tags,
                idl_cid,
                idl_sha256,
                code_cid,
                source_url,
                commit,
                docker_tag,
                manifest_path,
                bin_name,
                claimed_image_id,
            );
            let end = ts.checked_add(TS_WINDOW_MS).expect("timestamp overflow");
            let (kind, entry_seed) = if signer == program_id {
                (Kind::Deployer, dep_seed(&program_id))
            } else {
                (Kind::ThirdParty, tp_seed(&program_id, &signer))
            };
            let entry_pda = AccountId::for_public_pda(&prog, &entry_seed);
            let entry = Entry {
                program_id,
                author: signer,
                kind,
                fields,
                registered_at_ms: ts,
                updated_at_ms: ts,
                slot,
            };
            let sync = SyncMessage::new(Actor::new(entry_pda, prog), &Internal::Create { entry })
                .with_pda_seeds([entry_seed]);
            Response::keep_state()
                .try_timestamp_window(ts..end)
                .expect("valid timestamp window")
                .send(sync)
        }
        Message::Update {
            program_id,
            ts,
            name,
            version,
            author_name,
            description,
            tags,
            idl_cid,
            idl_sha256,
            code_cid,
            source_url,
            commit,
            docker_tag,
            manifest_path,
            bin_name,
            claimed_image_id,
        } => {
            let fields = build_fields(
                name,
                version,
                author_name,
                description,
                tags,
                idl_cid,
                idl_sha256,
                code_cid,
                source_url,
                commit,
                docker_tag,
                manifest_path,
                bin_name,
                claimed_image_id,
            );
            let end = ts.checked_add(TS_WINDOW_MS).expect("timestamp overflow");
            let entry_seed = if signer == program_id {
                dep_seed(&program_id)
            } else {
                tp_seed(&program_id, &signer)
            };
            let entry_pda = AccountId::for_public_pda(&prog, &entry_seed);
            let sync =
                SyncMessage::new(Actor::new(entry_pda, prog), &Internal::Apply { ts, fields })
                    .with_pda_seeds([entry_seed]);
            Response::keep_state()
                .try_timestamp_window(ts..end)
                .expect("valid timestamp window")
                .send(sync)
        }
    }
}

/// Handles internal synchronous hops between registry actors.
#[must_use]
pub fn handle_internal(input: &ReceiveInput, internal: Internal) -> Response {
    assert!(
        input.from_own_program(),
        "internal message must come from own program"
    );
    assert!(
        input.is_authorized(),
        "internal message missing PDA seed grant"
    );
    let prog = input.receiver.program_account_id;

    match internal {
        Internal::Create { entry } => {
            assert!(input.pre_state.is_empty(), "entry already exists");
            assert_eq!(
                input.from,
                Some(Actor::new(entry.author, prog)),
                "Create sender mismatch"
            );
            match entry.kind {
                Kind::Deployer => assert_eq!(entry.author, entry.program_id),
                Kind::ThirdParty => assert_ne!(entry.author, entry.program_id),
            }
            assert_eq!(
                input.receiver.account_id,
                AccountId::for_public_pda(&prog, &entry.pda_seed()),
                "entry PDA mismatch"
            );
            let s_seed = slot_seed(entry.slot);
            let slot_pda = AccountId::for_public_pda(&prog, &s_seed);
            let sync = SyncMessage::new(
                Actor::new(slot_pda, prog),
                &Internal::SetSlot {
                    entry_address: input.receiver.account_id,
                },
            )
            .with_pda_seeds([s_seed]);
            Response::set_state(RegistryState::Entry(entry).encode()).send(sync)
        }
        Internal::SetSlot { entry_address } => {
            assert!(input.pre_state.is_empty(), "slot already occupied");
            assert_eq!(
                input.from,
                Some(Actor::new(entry_address, prog)),
                "SetSlot sender mismatch"
            );
            Response::set_state(RegistryState::Slot(SlotState { entry_address }).encode())
        }
        Internal::Apply { ts, fields } => {
            let Some(RegistryState::Entry(mut entry)) =
                RegistryState::decode(input.pre_state.as_ref())
            else {
                panic!("entry does not exist");
            };
            assert_eq!(
                input.from,
                Some(Actor::new(entry.author, prog)),
                "only the original author may update"
            );
            fields.validate().expect("invalid entry fields");
            entry.fields = fields;
            entry.updated_at_ms = ts;
            Response::set_state(RegistryState::Entry(entry).encode())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lee_core::account::ActorState;
    use registry_core::{
        limits::MAX_NAME,
        seeds::{dep_pda, slot_pda, tp_pda},
    };

    fn sample_fields(version: &str) -> Fields {
        Fields {
            name: "token".into(),
            version: version.into(),
            author_name: "alice".into(),
            description: "Minimal fungible token".into(),
            tags: vec!["defi".into(), "token".into()],
            idl_cid: "z4etP5sampleIdlCid".into(),
            idl_sha256: [0x11; 32],
            code_cid: "z4etP5sampleCodeCid".into(),
            source_url: "https://github.com/logos-co/example".into(),
            commit: "deadbeef".into(),
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "programs/token/guest/Cargo.toml".into(),
                bin_name: "token".into(),
            },
            claimed_image_id: [0x22; 32],
        }
    }

    fn root_input(signer: AccountId, prog: AccountId, msg: &Message) -> ReceiveInput {
        let actor = Actor::new(signer, prog);
        ReceiveInput {
            receiver: actor,
            from: None,
            grants: [actor].into(),
            pre_state: ActorState::empty(),
            message: borsh::to_vec(msg).unwrap(),
        }
    }

    #[test]
    fn register_deployer_full_3_hop() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let ts = 1_700_000_000_000;
        let fields = sample_fields("0.1.0");
        let msg = Message::register(prog_id, 0, ts, fields.clone());

        // Hop 1: root call on (prog_id, reg)
        let in1 = root_input(prog_id, reg, &msg);
        let r1 = handle_raw(&in1);
        assert_eq!(r1.post_state, None);
        assert!(r1.validity.timestamps.is_valid_for(ts));
        assert!(!r1.validity.timestamps.is_valid_for(ts + TS_WINDOW_MS));
        assert_eq!(r1.sync_messages.len(), 1);

        let expected_entry_pda = dep_pda(&reg, &prog_id);
        let sync1 = &r1.sync_messages[0];
        assert_eq!(sync1.to, Actor::new(expected_entry_pda, reg));
        assert!(sync1.pda_seeds.contains(&dep_seed(&prog_id)));

        // Hop 2: Create on entry PDA
        let in2 = ReceiveInput {
            receiver: sync1.to,
            from: Some(Actor::new(prog_id, reg)),
            grants: [sync1.to].into(),
            pre_state: ActorState::empty(),
            message: sync1.message.clone(),
        };
        let r2 = handle_raw(&in2);
        let stored_entry = match RegistryState::decode(r2.post_state.as_ref().unwrap().as_ref()) {
            Some(RegistryState::Entry(e)) => e,
            other => panic!("expected Entry state, got {other:?}"),
        };
        assert_eq!(stored_entry.kind, Kind::Deployer);
        assert_eq!(stored_entry.author, prog_id);
        assert_eq!(stored_entry.program_id, prog_id);
        assert_eq!(stored_entry.fields, fields);
        assert_eq!(stored_entry.registered_at_ms, ts);
        assert_eq!(stored_entry.updated_at_ms, ts);
        assert_eq!(stored_entry.slot, 0);

        // Hop 3: SetSlot on slot PDA
        assert_eq!(r2.sync_messages.len(), 1);
        let sync2 = &r2.sync_messages[0];
        assert_eq!(sync2.to, Actor::new(slot_pda(&reg, 0), reg));
        assert!(sync2.pda_seeds.contains(&slot_seed(0)));

        let in3 = ReceiveInput {
            receiver: sync2.to,
            from: Some(sync1.to),
            grants: [sync2.to].into(),
            pre_state: ActorState::empty(),
            message: sync2.message.clone(),
        };
        let r3 = handle_raw(&in3);
        assert_eq!(
            RegistryState::decode(r3.post_state.as_ref().unwrap().as_ref()),
            Some(RegistryState::Slot(SlotState {
                entry_address: expected_entry_pda
            }))
        );
        assert!(r3.sync_messages.is_empty());
    }

    #[test]
    fn register_third_party_full_3_hop() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let author = AccountId::new([2; 32]);
        let ts = 1_700_000_000_000;
        let msg = Message::register(prog_id, 4, ts, sample_fields("0.1.0"));

        let in1 = root_input(author, reg, &msg);
        let r1 = handle_raw(&in1);
        let expected_entry_pda = tp_pda(&reg, &prog_id, &author);
        let sync1 = &r1.sync_messages[0];
        assert_eq!(sync1.to, Actor::new(expected_entry_pda, reg));
        assert!(sync1.pda_seeds.contains(&tp_seed(&prog_id, &author)));

        let in2 = ReceiveInput {
            receiver: sync1.to,
            from: Some(Actor::new(author, reg)),
            grants: [sync1.to].into(),
            pre_state: ActorState::empty(),
            message: sync1.message.clone(),
        };
        let r2 = handle_raw(&in2);
        let Some(RegistryState::Entry(stored)) =
            RegistryState::decode(r2.post_state.as_ref().unwrap().as_ref())
        else {
            panic!("expected Entry");
        };
        assert_eq!(stored.kind, Kind::ThirdParty);
        assert_eq!(stored.author, author);
        assert_eq!(stored.slot, 4);

        let sync2 = &r2.sync_messages[0];
        let in3 = ReceiveInput {
            receiver: sync2.to,
            from: Some(sync1.to),
            grants: [sync2.to].into(),
            pre_state: ActorState::empty(),
            message: sync2.message.clone(),
        };
        let r3 = handle_raw(&in3);
        assert_eq!(
            RegistryState::decode(r3.post_state.as_ref().unwrap().as_ref()),
            Some(RegistryState::Slot(SlotState {
                entry_address: expected_entry_pda
            }))
        );
    }

    #[test]
    #[should_panic(expected = "must be an authorized root call")]
    fn register_unauthorised_deployer_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let msg = Message::register(prog_id, 0, 1000, sample_fields("0.1.0"));
        let actor = Actor::new(prog_id, reg);
        let input = ReceiveInput {
            receiver: actor,
            from: None,
            grants: Default::default(), // missing signer authorization
            pre_state: ActorState::empty(),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "must be an authorized root call")]
    fn register_non_root_call_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let other_prog = AccountId::new([8; 32]);
        let msg = Message::register(prog_id, 0, 1000, sample_fields("0.1.0"));
        let actor = Actor::new(prog_id, reg);
        let input = ReceiveInput {
            receiver: actor,
            from: Some(Actor::new(prog_id, other_prog)),
            grants: [actor].into(),
            pre_state: ActorState::empty(),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "entry already exists")]
    fn register_duplicate_entry_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let entry = Entry {
            program_id: prog_id,
            author: prog_id,
            kind: Kind::Deployer,
            fields: sample_fields("0.1.0"),
            registered_at_ms: 1000,
            updated_at_ms: 1000,
            slot: 0,
        };
        let pda = Actor::new(dep_pda(&reg, &prog_id), reg);
        let msg = Internal::Create {
            entry: entry.clone(),
        };
        let input = ReceiveInput {
            receiver: pda,
            from: Some(Actor::new(prog_id, reg)),
            grants: [pda].into(),
            pre_state: ActorState::from(RegistryState::Entry(entry).encode()),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "slot already occupied")]
    fn register_occupied_slot_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let entry_addr = dep_pda(&reg, &prog_id);
        let slot_actor = Actor::new(slot_pda(&reg, 0), reg);
        let msg = Internal::SetSlot {
            entry_address: entry_addr,
        };
        let input = ReceiveInput {
            receiver: slot_actor,
            from: Some(Actor::new(entry_addr, reg)),
            grants: [slot_actor].into(),
            pre_state: ActorState::from(
                RegistryState::Slot(SlotState {
                    entry_address: entry_addr,
                })
                .encode(),
            ),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "invalid entry fields")]
    fn register_oversize_fields_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let mut f = sample_fields("0.1.0");
        f.name = "x".repeat(MAX_NAME + 1);
        let msg = Message::register(prog_id, 0, 1000, f);
        let _ = handle_raw(&root_input(prog_id, reg, &msg));
    }

    #[test]
    fn update_deployer_and_third_party_happy_path() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let tp_author = AccountId::new([2; 32]);
        let ts0 = 1_000_000;
        let ts1 = 2_000_000;

        for (signer, kind, entry_pda) in [
            (prog_id, Kind::Deployer, dep_pda(&reg, &prog_id)),
            (
                tp_author,
                Kind::ThirdParty,
                tp_pda(&reg, &prog_id, &tp_author),
            ),
        ] {
            let mut new_fields = sample_fields("0.2.0");
            new_fields.description = "Updated description".into();
            let msg = Message::update(prog_id, ts1, new_fields.clone());
            let in1 = root_input(signer, reg, &msg);
            let r1 = handle_raw(&in1);
            assert!(r1.validity.timestamps.is_valid_for(ts1));
            assert!(!r1.validity.timestamps.is_valid_for(ts1 + TS_WINDOW_MS));
            assert_eq!(r1.sync_messages.len(), 1);
            let sync = &r1.sync_messages[0];
            assert_eq!(sync.to, Actor::new(entry_pda, reg));

            let existing = Entry {
                program_id: prog_id,
                author: signer,
                kind,
                fields: sample_fields("0.1.0"),
                registered_at_ms: ts0,
                updated_at_ms: ts0,
                slot: 3,
            };
            let in2 = ReceiveInput {
                receiver: sync.to,
                from: Some(Actor::new(signer, reg)),
                grants: [sync.to].into(),
                pre_state: ActorState::from(RegistryState::Entry(existing).encode()),
                message: sync.message.clone(),
            };
            let r2 = handle_raw(&in2);
            let Some(RegistryState::Entry(updated)) =
                RegistryState::decode(r2.post_state.as_ref().unwrap().as_ref())
            else {
                panic!("expected Entry");
            };
            assert_eq!(updated.registered_at_ms, ts0);
            assert_eq!(updated.updated_at_ms, ts1);
            assert_eq!(updated.slot, 3);
            assert_eq!(updated.kind, kind);
            assert_eq!(updated.author, signer);
            assert_eq!(updated.program_id, prog_id);
            assert_eq!(updated.fields, new_fields);
        }
    }

    #[test]
    #[should_panic(expected = "only the original author may update")]
    fn update_non_author_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let attacker = AccountId::new([7; 32]);
        let entry = Entry {
            program_id: prog_id,
            author: prog_id,
            kind: Kind::Deployer,
            fields: sample_fields("0.1.0"),
            registered_at_ms: 1000,
            updated_at_ms: 1000,
            slot: 0,
        };
        let pda = Actor::new(dep_pda(&reg, &prog_id), reg);
        let msg = Internal::Apply {
            ts: 2000,
            fields: sample_fields("0.2.0"),
        };
        let input = ReceiveInput {
            receiver: pda,
            from: Some(Actor::new(attacker, reg)),
            grants: [pda].into(),
            pre_state: ActorState::from(RegistryState::Entry(entry).encode()),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "entry does not exist")]
    fn update_nonexistent_entry_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let pda = Actor::new(dep_pda(&reg, &prog_id), reg);
        let msg = Internal::Apply {
            ts: 2000,
            fields: sample_fields("0.2.0"),
        };
        let input = ReceiveInput {
            receiver: pda,
            from: Some(Actor::new(prog_id, reg)),
            grants: [pda].into(),
            pre_state: ActorState::empty(),
            message: borsh::to_vec(&msg).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    #[should_panic(expected = "invalid entry fields")]
    fn update_oversize_fields_refused() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let mut f = sample_fields("0.2.0");
        f.name = "x".repeat(MAX_NAME + 1);
        let msg = Message::update(prog_id, 2000, f);
        let _ = handle_raw(&root_input(prog_id, reg, &msg));
    }

    #[test]
    #[should_panic(expected = "message must decode")]
    fn external_cannot_send_internal_message() {
        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let actor = Actor::new(prog_id, reg);
        // External caller passes Borsh bytes of Internal::SetSlot instead of Message.
        // Either deserialization fails or it cannot match a valid Message variant with valid fields.
        let bad = Internal::SetSlot {
            entry_address: prog_id,
        };
        let input = ReceiveInput {
            receiver: actor,
            from: None,
            grants: [actor].into(),
            pre_state: ActorState::empty(),
            message: borsh::to_vec(&bad).unwrap(),
        };
        let _ = handle_raw(&input);
    }

    #[test]
    fn measure_cycles_register_and_update() {
        use lee_core::to_borsh_frame;
        use risc0_zkvm::{default_executor, ExecutorEnv};

        let bin_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/guest/riscv32im-risc0-zkvm-elf/docker/registry.bin");
        let bin = std::fs::read(&bin_path).unwrap_or_else(|e| {
            panic!(
                "missing compiled guest ELF at {}: {e} (run ./scripts/build-guest.sh first)",
                bin_path.display()
            )
        });

        let exec = |input: &ReceiveInput| -> (u64, usize) {
            let env = ExecutorEnv::builder()
                .write_slice(&to_borsh_frame(input))
                .build()
                .unwrap();
            let session = default_executor().execute(env, &bin).unwrap();
            (session.cycles(), session.segments.len())
        };

        let reg = AccountId::new([9; 32]);
        let prog_id = AccountId::new([1; 32]);
        let ts0 = 1_700_000_000_000;
        let ts1 = 1_700_000_060_000;

        // Register (3 hops)
        let reg_msg = Message::register(prog_id, 0, ts0, sample_fields("0.1.0"));
        let r_in1 = root_input(prog_id, reg, &reg_msg);
        let r1 = handle_raw(&r_in1);
        let (c_reg1, s_reg1) = exec(&r_in1);

        let sync1 = &r1.sync_messages[0];
        let r_in2 = ReceiveInput {
            receiver: sync1.to,
            from: Some(Actor::new(prog_id, reg)),
            grants: [sync1.to].into(),
            pre_state: ActorState::empty(),
            message: sync1.message.clone(),
        };
        let r2 = handle_raw(&r_in2);
        let (c_reg2, s_reg2) = exec(&r_in2);

        let sync2 = &r2.sync_messages[0];
        let r_in3 = ReceiveInput {
            receiver: sync2.to,
            from: Some(sync1.to),
            grants: [sync2.to].into(),
            pre_state: ActorState::empty(),
            message: sync2.message.clone(),
        };
        let (c_reg3, s_reg3) = exec(&r_in3);

        // Update (2 hops)
        let upd_msg = Message::update(prog_id, ts1, sample_fields("0.2.0"));
        let u_in1 = root_input(prog_id, reg, &upd_msg);
        let u1 = handle_raw(&u_in1);
        let (c_upd1, s_upd1) = exec(&u_in1);

        let usync1 = &u1.sync_messages[0];
        let existing_entry_bytes = r2.post_state.as_ref().unwrap().as_ref().to_vec();
        let u_in2 = ReceiveInput {
            receiver: usync1.to,
            from: Some(Actor::new(prog_id, reg)),
            grants: [usync1.to].into(),
            pre_state: ActorState::from(existing_entry_bytes),
            message: usync1.message.clone(),
        };
        let (c_upd2, s_upd2) = exec(&u_in2);

        println!(
            "REGISTER CYCLES: hop1={c_reg1} ({s_reg1} seg), hop2={c_reg2} ({s_reg2} seg), hop3={c_reg3} ({s_reg3} seg), total={}",
            c_reg1 + c_reg2 + c_reg3
        );
        println!(
            "UPDATE CYCLES:   hop1={c_upd1} ({s_upd1} seg), hop2={c_upd2} ({s_upd2} seg), total={}",
            c_upd1 + c_upd2
        );
        assert!(c_reg1 > 0 && c_reg2 > 0 && c_reg3 > 0);
        assert!(c_upd1 > 0 && c_upd2 > 0);
    }
}
