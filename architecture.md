# LP-0023 LEZ Program Registry: High-Level Architecture

## Diagram: 

```mermaid
flowchart TB
    subgraph Consumers["Consumers (Logos ecosystem)"]
        W["Wallets (LP-0021/22)"]
        E["Explorers"]
        D["Dev tools / 3rd-party UI Modules (goal: 5)"]
    end

    subgraph Registry["Our deliverable: lez-registry"]
        MOD["Logos Core Module<br/>(mkLogosModule, C++ over registry_ffi)"]
        SDK["Rust SDK<br/>resolve / list / search / register / verify"]
        CLI["CLI: lez-registry<br/>register, update, get, list, search, verify"]
        MOD --> SDK
        CLI --> SDK
    end

    W & E & D -->|"resolve(program_id)"| MOD

    subgraph Logos["Logos stack"]
        CORE["Logos Core / Basecamp<br/>(hosts modules, lgpd package manager)"]
        STM["storage_module"]
        STO[("Logos Storage<br/>IDL JSON + source tarball, by CID")]
        subgraph LEZ["LEZ zone (testnet 0.4)"]
            SEQ["Sequencer / node RPC"]
            REG["Registry program (SPEL / lee_core)<br/>entry PDAs + slot PDAs"]
            LOADER["Program loader headers<br/>(program ID, ImageID, deployer key)"]
            SEQ --- REG
            SEQ --- LOADER
        end
        CAT["Module catalog<br/>(logos-modules-release-base fork)"]
    end

    MOD -.runs inside.-> CORE
    CAT -.install via lgpd.-> CORE
    SDK -->|"read entries / send txs"| SEQ
    SDK -->|"upload / fetch IDL + source"| STM
    STM --> STO
    CLI -->|"REST"| STO

    subgraph Verify["Source verification (local, no trusted party)"]
        V["Fetch source (CID, git fallback)<br/>docker build, pinned tag, no network"]
        V --> CMP{"ImageID == on-chain header?"}
        CMP -->|yes| MARK["Mark 'locally verified'"]
    end
    SDK --> V
    LOADER -.ImageID.-> CMP
```

## How it works
1. **Deploy**: a developer deploys a program to LEZ. Its ID is the loader header account, and the holder of that key is the deployer.
2. **Publish**: the CLI or SDK uploads the IDL and source tarball to Logos Storage and gets CIDs. It then sends `Register` to the registry program.
3. **On-chain**: the registry stores only metadata and pointers (CIDs, hashes, commit, build config). A deployer entry must be signed by the program ID key. Anyone else creates a third-party entry. Entries are stored at deterministic PDAs, and slot PDAs allow enumeration, so no indexer is needed.
4. **Resolve**: a wallet or explorer calls the module, which reads the entry from the sequencer and fetches the IDL from Storage. If the IDL is missing or invalid, it shows the metadata with the IDL marked unavailable.
5. **Verify**: the user rebuilds the source in a pinned Docker container and compares the ImageID with the on-chain header. A match is saved as a local "verified" mark.
6. **Distribute**: the module is published to a catalog and installed in Basecamp via `lgpd`.

Only external dependencies: the configured sequencer and the Logos Storage node. There is no telemetry and no central indexer.
