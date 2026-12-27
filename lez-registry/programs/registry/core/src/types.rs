use crate::{error::Error, limits::*, seeds};
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::{account::AccountId, program::PdaSeed};

pub type Hash32 = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Kind {
    Deployer,
    ThirdParty,
}

#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct BuildConfig {
    pub docker_tag: String,
    pub manifest_path: String,
    pub bin_name: String,
}

/// Author-editable fields (shared by Register and Update).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Fields {
    pub name: String,
    pub version: String,
    pub author_name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub idl_cid: String,
    pub idl_sha256: Hash32,
    pub code_cid: String,
    pub source_url: String, // optional: empty = none
    pub commit: String,
    pub build: BuildConfig,
    pub claimed_image_id: Hash32,
}

#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Entry {
    pub program_id: AccountId,
    pub author: AccountId,
    pub kind: Kind,
    pub fields: Fields,
    pub registered_at_ms: u64,
    pub updated_at_ms: u64,
    pub slot: u64,
}

impl Entry {
    /// Returns the deterministic PDA seed for this entry based on its `kind`.
    #[must_use]
    pub fn pda_seed(&self) -> PdaSeed {
        match self.kind {
            Kind::Deployer => seeds::dep_seed(&self.program_id),
            Kind::ThirdParty => seeds::tp_seed(&self.program_id, &self.author),
        }
    }
}

/// Slot PDA state: pointer to the entry address.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SlotState {
    pub entry_address: AccountId,
}

/// State stored on registry PDA actors.
#[cfg_attr(feature = "idl", spel_attrs::state)]
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum RegistryState {
    Entry(Entry),
    Slot(SlotState),
}

impl RegistryState {
    /// Decodes actor state bytes; returns `None` for empty state.
    ///
    /// # Panics
    /// Panics if non-empty bytes fail to deserialize as `RegistryState`.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return None;
        }
        Some(borsh::from_slice(bytes).expect("registry actor state must decode"))
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        borsh::to_vec(self).expect("borsh serialization is infallible")
    }
}

/// External messages accepted by the registry program (append-only).
#[cfg_attr(feature = "idl", spel_attrs::message)]
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Message {
    /// Register a deployed program (deployer entry if signer == program_id, else third-party).
    Register {
        program_id: AccountId,
        slot: u64,
        ts: u64,
        name: String,
        version: String,
        author_name: String,
        description: String,
        tags: Vec<String>,
        idl_cid: String,
        idl_sha256: Hash32,
        code_cid: String,
        source_url: String,
        commit: String,
        docker_tag: String,
        manifest_path: String,
        bin_name: String,
        claimed_image_id: Hash32,
    },
    /// Update an existing registry entry (only the original registering author may update).
    Update {
        program_id: AccountId,
        ts: u64,
        name: String,
        version: String,
        author_name: String,
        description: String,
        tags: Vec<String>,
        idl_cid: String,
        idl_sha256: Hash32,
        code_cid: String,
        source_url: String,
        commit: String,
        docker_tag: String,
        manifest_path: String,
        bin_name: String,
        claimed_image_id: Hash32,
    },
}

impl Message {
    #[must_use]
    pub fn register(program_id: AccountId, slot: u64, ts: u64, fields: Fields) -> Self {
        Self::Register {
            program_id,
            slot,
            ts,
            name: fields.name,
            version: fields.version,
            author_name: fields.author_name,
            description: fields.description,
            tags: fields.tags,
            idl_cid: fields.idl_cid,
            idl_sha256: fields.idl_sha256,
            code_cid: fields.code_cid,
            source_url: fields.source_url,
            commit: fields.commit,
            docker_tag: fields.build.docker_tag,
            manifest_path: fields.build.manifest_path,
            bin_name: fields.build.bin_name,
            claimed_image_id: fields.claimed_image_id,
        }
    }

    #[must_use]
    pub fn update(program_id: AccountId, ts: u64, fields: Fields) -> Self {
        Self::Update {
            program_id,
            ts,
            name: fields.name,
            version: fields.version,
            author_name: fields.author_name,
            description: fields.description,
            tags: fields.tags,
            idl_cid: fields.idl_cid,
            idl_sha256: fields.idl_sha256,
            code_cid: fields.code_cid,
            source_url: fields.source_url,
            commit: fields.commit,
            docker_tag: fields.build.docker_tag,
            manifest_path: fields.build.manifest_path,
            bin_name: fields.build.bin_name,
            claimed_image_id: fields.claimed_image_id,
        }
    }
}

/// Internal synchronous messages sent only between registry actors.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum Internal {
    /// Signer actor -> entry PDA (seed grant).
    Create { entry: Entry },
    /// Entry PDA -> slot PDA (seed grant).
    SetSlot { entry_address: AccountId },
    /// Signer actor -> entry PDA (seed grant).
    Apply { ts: u64, fields: Fields },
}

fn check(name: &'static str, s: &str, max: usize, required: bool) -> Result<(), Error> {
    if required && s.trim().is_empty() {
        return Err(Error::FieldEmpty(name));
    }
    if s.len() > max {
        return Err(Error::FieldTooLong(name));
    }
    Ok(())
}

impl Fields {
    pub fn validate(&self) -> Result<(), Error> {
        check("name", &self.name, MAX_NAME, true)?;
        check("version", &self.version, MAX_VERSION, true)?;
        check("author_name", &self.author_name, MAX_AUTHOR_NAME, false)?;
        check("description", &self.description, MAX_DESCRIPTION, false)?;
        if self.tags.len() > MAX_TAGS {
            return Err(Error::TooManyTags);
        }
        for t in &self.tags {
            check("tag", t, MAX_TAG, true)?;
        }
        check("idl_cid", &self.idl_cid, MAX_CID, false)?;
        check("code_cid", &self.code_cid, MAX_CID, false)?;
        check("source_url", &self.source_url, MAX_SOURCE_URL, false)?;
        check("commit", &self.commit, MAX_COMMIT, false)?;
        check("docker_tag", &self.build.docker_tag, MAX_BUILD_FIELD, false)?;
        check(
            "manifest_path",
            &self.build.manifest_path,
            MAX_BUILD_FIELD,
            false,
        )?;
        check("bin_name", &self.build.bin_name, MAX_BUILD_FIELD, false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seeds::*;

    fn fields() -> Fields {
        Fields {
            name: "token".into(),
            version: "0.1.0".into(),
            author_name: "a".into(),
            description: "d".into(),
            tags: vec!["defi".into()],
            idl_cid: "zdj".into(),
            idl_sha256: [1; 32],
            code_cid: "zdk".into(),
            source_url: String::new(),
            commit: "abc".into(),
            build: BuildConfig {
                docker_tag: "r0.1.91.1".into(),
                manifest_path: "m/Cargo.toml".into(),
                bin_name: "b".into(),
            },
            claimed_image_id: [2; 32],
        }
    }

    #[test]
    fn roundtrip() {
        let p = AccountId::new([3; 32]);
        let a = AccountId::new([4; 32]);
        let m = Message::register(p, 7, 9, fields());
        let b = borsh::to_vec(&m).unwrap();
        assert_eq!(Message::try_from_slice(&b).unwrap(), m);

        let u = Message::update(p, 10, fields());
        let bu = borsh::to_vec(&u).unwrap();
        assert_eq!(Message::try_from_slice(&bu).unwrap(), u);

        let entry = Entry {
            program_id: p,
            author: a,
            kind: Kind::ThirdParty,
            fields: fields(),
            registered_at_ms: 9,
            updated_at_ms: 9,
            slot: 7,
        };
        let int = Internal::Create {
            entry: entry.clone(),
        };
        assert_eq!(
            Internal::try_from_slice(&borsh::to_vec(&int).unwrap()).unwrap(),
            int
        );

        let st = RegistryState::Entry(entry);
        assert_eq!(RegistryState::decode(&st.encode()), Some(st));
        let slot_st = RegistryState::Slot(SlotState { entry_address: a });
        assert_eq!(RegistryState::decode(&slot_st.encode()), Some(slot_st));
        assert_eq!(RegistryState::decode(&[]), None);
    }

    #[test]
    fn entry_size_small() {
        let mut f = fields();
        f.name = "n".repeat(MAX_NAME);
        f.version = "v".repeat(MAX_VERSION);
        f.author_name = "a".repeat(MAX_AUTHOR_NAME);
        f.description = "d".repeat(MAX_DESCRIPTION);
        f.tags = (0..MAX_TAGS)
            .map(|i| format!("{i}{}", "t".repeat(MAX_TAG - 1)))
            .collect();
        f.idl_cid = "i".repeat(MAX_CID);
        f.code_cid = "c".repeat(MAX_CID);
        f.source_url = "u".repeat(MAX_SOURCE_URL);
        f.commit = "c".repeat(MAX_COMMIT);
        f.build = BuildConfig {
            docker_tag: "r".repeat(MAX_BUILD_FIELD),
            manifest_path: "m".repeat(MAX_BUILD_FIELD),
            bin_name: "b".repeat(MAX_BUILD_FIELD),
        };
        f.validate().unwrap();
        let e = Entry {
            program_id: AccountId::new([0; 32]),
            author: AccountId::new([0; 32]),
            kind: Kind::Deployer,
            fields: f,
            registered_at_ms: 0,
            updated_at_ms: 0,
            slot: 0,
        };
        assert!(borsh::to_vec(&e).unwrap().len() < 1800);
    }

    #[test]
    fn validation() {
        let mut f = fields();
        f.name = "x".repeat(MAX_NAME + 1);
        assert_eq!(f.validate(), Err(Error::FieldTooLong("name")));
        let mut f = fields();
        f.name.clear();
        assert_eq!(f.validate(), Err(Error::FieldEmpty("name")));
        let mut f = fields();
        f.name = "   ".into();
        assert_eq!(f.validate(), Err(Error::FieldEmpty("name")));
        let mut f = fields();
        f.version = " \t\n".into();
        assert_eq!(f.validate(), Err(Error::FieldEmpty("version")));
        let mut f = fields();
        f.tags = vec!["  ".into()];
        assert_eq!(f.validate(), Err(Error::FieldEmpty("tag")));
        let mut f = fields();
        f.tags = vec!["a".into(); MAX_TAGS + 1];
        assert_eq!(f.validate(), Err(Error::TooManyTags));
    }

    #[test]
    fn seeds_and_pdas_distinct_and_stable() {
        let reg = AccountId::new([9; 32]);
        let p = AccountId::new([1; 32]);
        let a = AccountId::new([2; 32]);
        let b = AccountId::new([3; 32]);
        assert_ne!(dep_seed(&p), tp_seed(&p, &a));
        assert_ne!(tp_seed(&p, &a), tp_seed(&p, &b));
        assert_ne!(slot_seed(0), slot_seed(1));
        assert_eq!(slot_seed(5), slot_seed(5));
        assert_ne!(dep_pda(&reg, &p), tp_pda(&reg, &p, &a));
        assert_ne!(slot_pda(&reg, 0), slot_pda(&reg, 1));
    }
}
